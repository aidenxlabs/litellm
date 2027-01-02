//! The per-request context of the request log (design §8.26.3). The edge creates one when a
//! request arrives and the pipeline adds what it learns along the way; when the response has been
//! sent, `finish` turns it into a record, decides whether and how much of it is kept, and hands it
//! to the sink. Nothing here waits, and nothing here can fail a request.

use std::net::IpAddr;
use std::sync::{Arc, Mutex, PoisonError};

use bytes::Bytes;
use jiff::Timestamp;
use litellm_domain::billing::{BillingEvent, BillingOpState, SettlementBasis};
use litellm_domain::ids::{
    AgentId, DeploymentId, EndUserId, McpServerId, ModelGroupId, OperationId, ProjectId, RequestId,
};
use litellm_domain::money::Money;
use litellm_domain::request_log::record::{
    GuardrailDecision, KEY_PREFIX_CHARS, MAX_REQUESTED_MODEL_BYTES, MAX_USER_AGENT_BYTES,
};
use litellm_domain::request_log::redaction::BodyRedactor;
use litellm_domain::request_log::{
    AuthFailureDetailLimiter, BodyDecision, GuardrailEffect, Outcome, OutcomeInput, PluginStop,
    RequestLogRecord, RetentionPolicy, RouteFamily, SampleDecision, Stage, Surface, body_decision,
    classify_outcome, decide_sample, redact_error_message, truncate_body, truncate_text,
};
use litellm_domain::usage::Usage;
use litellm_domain::usage::detail::{EndpointFamily, UsageDetail};
use litellm_ports::billing::{SettleItem, SettleOutcome, Settled};
use litellm_ports::clock::Clock;
use litellm_ports::clock::RandomDraw;
use litellm_ports::request_log::{BodyPayload, RequestLogPolicySource, RequestLogSink};
use litellm_util::redaction::{REDACTED, SecretRedactor};
use tokio::sync::Semaphore;

use crate::auth::Principal;

/// How much of a body is redacted beyond what is kept of it. It is longer than a private key, a
/// service account file or the longest user part of a URL the built-in rules look for, so a secret
/// that runs across the cut is seen whole.
const REDACTION_MARGIN: usize = 64 * 1024;

/// The KiB of bodies that may be held until they are redacted. Redaction is slower than a burst of
/// requests: one that ends while there is no room for its bodies is recorded without them.
const HELD_BODIES_KIB: u32 = 64 * 1024;

/// Facts about a response that only the gateway's own handlers set (a typed response extension,
/// never read from headers: a passthrough upstream controls its response headers).
#[derive(Debug, Clone, Copy, Default)]
pub struct ResponseFacts {
    pub deployment: Option<DeploymentId>,
    pub fallback: bool,
    pub cost: Option<Money>,
}

/// How a response ended.
#[derive(Debug, Clone)]
pub struct ResponseEnd {
    /// The id the service stamped on the response (`x-request-id`); `None` when no handler ran.
    pub request_id: Option<RequestId>,
    pub http_status: u16,
    pub ended_at: Timestamp,
    /// The client went away before the response was complete.
    pub cancelled_by_client: bool,
    /// Time to the first body byte of a streamed response.
    pub ttft_ms: Option<u32>,
}

/// Whether the guardrails that apply to a request are known. A body is kept only once they are:
/// `Free` is the explicit result of a resolution that completed with nothing to run.
#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum GuardrailKnowledge {
    #[default]
    Unknown,
    Free,
    Bound,
}

#[derive(Default)]
struct Facts {
    /// The id the request was given, for a record made without an answer to read it from.
    request_id: Option<RequestId>,
    principal: Option<PrincipalFacts>,
    key_prefix: Option<String>,
    end_user: Option<EndUserId>,
    agent: Option<AgentId>,
    session_id: Option<String>,
    tags: Vec<String>,
    trace_id: Option<String>,
    requested_model: Option<String>,
    requested_group: Option<ModelGroupId>,
    served_group: Option<ModelGroupId>,
    deployment: Option<DeploymentId>,
    provider: Option<String>,
    attempts: u16,
    fallback_used: bool,
    cache_hit: bool,
    stream: bool,
    upstream_status: Option<u16>,
    usage: Option<Usage>,
    /// What the ledger settled of the request.
    cost: Option<Money>,
    /// The ledger was asked to settle something: what it did not settle may still cost something.
    billed: bool,
    /// The request used a tool that is free.
    free_tool: bool,
    /// When the ledger first counts the request.
    billed_at: Option<Timestamp>,
    /// The cost the answer named, shown when the ledger had nothing to settle.
    response_cost: Option<Money>,
    guardrails: Vec<GuardrailDecision>,
    /// Guardrail edits applied to the request so far, and how many of them the body handed over with
    /// `set_bodies` carries: the body is the edited version only while the two are equal.
    edits_applied: u32,
    edits_in_body: u32,
    /// What is known of the guardrails of this request: nothing until resolution completed.
    guardrail_state: GuardrailKnowledge,
    error: Option<(String, String)>,
    /// The plugin or guardrail whose refusal ended the request (§8.20.6).
    plugin_stop: Option<PluginStop>,
    /// The request as it was parsed, before any plugin or guardrail saw it; used only when no
    /// guardrail was bound.
    early_request_body: Option<Bytes>,
    request_body: Option<Bytes>,
    response_body: Option<Bytes>,
    upstream_request: Option<Bytes>,
    /// No body of the request is kept (see [`RequestLogContext::set_redact_bodies`]).
    redact_bodies: bool,
    mcp_server: Option<McpServerId>,
    tool: Option<String>,
    project: Option<ProjectId>,
    class: Option<(Surface, RouteFamily)>,
}

impl Facts {
    /// What the request cost: what the ledger settled. Only a request that asked it for nothing is
    /// free for a free tool, or costs what its answer named.
    fn cost_display(&self) -> Option<Money> {
        if self.billed {
            return self.cost;
        }
        self.free_tool.then_some(Money::ZERO).or(self.response_cost)
    }

    /// The request counts from `at` when nothing of it counts earlier: operations do not settle in
    /// the order they were admitted in.
    fn count_from(&mut self, at: Option<Timestamp>) {
        self.billed_at = match (self.billed_at, at) {
            (Some(known), Some(at)) => Some(known.min(at)),
            (known, at) => known.or(at),
        };
    }
}

#[derive(Clone, Copy)]
struct PrincipalFacts {
    key: Option<litellm_domain::ids::ApiKeyId>,
    org: litellm_domain::ids::OrgId,
    team: litellm_domain::ids::TeamId,
    user: Option<litellm_domain::ids::UserId>,
    service_account: Option<litellm_domain::ids::ServiceAccountId>,
}

/// What every context shares: where records go, the policy, the sampling state, the clocks and the
/// room for bodies that are redacted.
pub struct RequestLogHook {
    sink: Arc<dyn RequestLogSink>,
    policies: Arc<dyn RequestLogPolicySource>,
    redactor: SecretRedactor,
    limiter: Mutex<AuthFailureDetailLimiter>,
    draw: Arc<dyn RandomDraw>,
    clock: Arc<dyn Clock>,
    instance_id: uuid::Uuid,
    /// One permit for each KiB of [`HELD_BODIES_KIB`].
    room: Arc<Semaphore>,
    /// One permit for each redaction that may run at a time: half of the processors, so the
    /// requests being served keep the others.
    redactions: Arc<Semaphore>,
}

impl RequestLogHook {
    pub fn new(
        sink: Arc<dyn RequestLogSink>,
        policies: Arc<dyn RequestLogPolicySource>,
        redactor: SecretRedactor,
        limiter: AuthFailureDetailLimiter,
        draw: Arc<dyn RandomDraw>,
        clock: Arc<dyn Clock>,
        instance_id: uuid::Uuid,
    ) -> Arc<RequestLogHook> {
        Arc::new(RequestLogHook {
            sink,
            policies,
            redactor,
            limiter: Mutex::new(limiter),
            draw,
            clock,
            instance_id,
            room: Arc::new(Semaphore::new(HELD_BODIES_KIB as usize)),
            redactions: Arc::new(Semaphore::new(
                std::thread::available_parallelism()
                    .map_or(1, |processors| processors.get().div_ceil(2)),
            )),
        })
    }

    /// Waits until every record whose bodies are being redacted has gone to the sink. For the stop
    /// of the gateway: a request that ends meanwhile may find no room for its bodies.
    pub async fn settled(&self) {
        // The semaphore is never closed, so this ends when all of it is free.
        drop(self.room.acquire_many(HELD_BODIES_KIB).await);
    }

    /// Opens the context of a request that arrived now.
    pub fn begin(
        self: &Arc<Self>,
        client_ip: impl Into<Option<IpAddr>>,
        user_agent: Option<&str>,
        surface: Surface,
        route_family: RouteFamily,
    ) -> Arc<RequestLogContext> {
        Arc::new(RequestLogContext {
            hook: Arc::clone(self),
            started_at: self.clock.now(),
            client_ip: client_ip.into(),
            user_agent: user_agent.map(|ua| truncate_text(ua, MAX_USER_AGENT_BYTES)),
            surface,
            route_family,
            facts: Mutex::new(Facts::default()),
            deferral: Mutex::new(Deferral::default()),
        })
    }
}

/// One request's facts. Shared behind an `Arc` in the request's extensions; every setter takes
/// `&self` and holds the lock only to store a value.
pub struct RequestLogContext {
    hook: Arc<RequestLogHook>,
    started_at: Timestamp,
    /// `None` when the caller has no address (a tool call that arrived without one).
    client_ip: Option<IpAddr>,
    user_agent: Option<String>,
    surface: Surface,
    route_family: RouteFamily,
    facts: Mutex<Facts>,
    deferral: Mutex<Deferral>,
}

/// Holds on the end of the record: a response whose work goes on after its last byte (a stream
/// settling, a socket that stays open) is recorded when the last hold is released.
#[derive(Default)]
struct Deferral {
    holds: u32,
    ended: Option<ResponseEnd>,
    client_gone: bool,
    /// The status the work under a hold ended with, when it differs from the response's own (a
    /// socket accepted with 101 and later closed by a limit).
    status: Option<u16>,
}

/// A hold on the end of a request's record, released on drop (see [`RequestLogContext::hold_end`]).
pub struct EndHold {
    ctx: Arc<RequestLogContext>,
}

impl EndHold {
    /// The client went away while the work under this hold was still going.
    pub fn client_gone(&self) {
        self.ctx.with_deferral(|d| d.client_gone = true);
    }

    /// The work under this hold failed with `status` and `code`; this is what the record shows.
    pub fn ended_with(&self, status: u16, code: &str, message: &str) {
        self.ctx.set_error(code, message);
        self.ctx.with_deferral(|d| d.status = Some(status));
    }
}

impl Drop for EndHold {
    fn drop(&mut self) {
        let ready = self.ctx.with_deferral(|d| {
            d.holds = d.holds.saturating_sub(1);
            if d.holds == 0 {
                d.ended.take().map(|end| (end, d.client_gone, d.status))
            } else {
                None
            }
        });
        if let Some((mut end, gone, status)) = ready {
            end.ended_at = self.ctx.hook.clock.now();
            end.cancelled_by_client |= gone;
            end.http_status = status.unwrap_or(end.http_status);
            self.ctx.make_record(end);
        }
    }
}

impl RequestLogContext {
    fn with<T>(&self, f: impl FnOnce(&mut Facts) -> T) -> T {
        let mut facts = self.facts.lock().unwrap_or_else(PoisonError::into_inner);
        f(&mut facts)
    }

    fn with_deferral<T>(&self, f: impl FnOnce(&mut Deferral) -> T) -> T {
        let mut d = self.deferral.lock().unwrap_or_else(PoisonError::into_inner);
        f(&mut d)
    }

    /// Names the surface and family of what actually served the request, when the edge could not
    /// tell from the path (a registered passthrough endpoint, an MCP call).
    pub fn set_class(&self, surface: Surface, family: RouteFamily) {
        self.with(|f| f.class = Some((surface, family)));
    }

    /// Keeps the record open until the returned hold is dropped: the work of a stream settling or a
    /// socket that stays open after the response was handed over is part of the record.
    pub fn hold_end(self: &Arc<Self>) -> EndHold {
        self.with_deferral(|d| d.holds = d.holds.saturating_add(1));
        EndHold {
            ctx: Arc::clone(self),
        }
    }

    /// The response has ended: records now, or when the last hold is released.
    pub fn end_response(self: &Arc<Self>, mut end: ResponseEnd) {
        let ready = self.with_deferral(|d| {
            end.cancelled_by_client |= d.client_gone;
            if d.holds == 0 {
                end.http_status = d.status.unwrap_or(end.http_status);
            }
            if d.holds > 0 {
                d.ended = Some(end);
                None
            } else {
                Some(end)
            }
        });
        if let Some(end) = ready {
            self.make_record(end);
        }
    }

    /// Makes the record. Redacting a body takes longer than an async thread may be held, so the
    /// record of a request whose bodies are kept is made on a thread of the blocking pool, a few at
    /// a time. What waits for its turn holds its bodies, so without room for more (see
    /// [`HELD_BODIES_KIB`]) the record is made at once and without them.
    fn make_record(self: &Arc<Self>, end: ResponseEnd) {
        let runtime = match tokio::runtime::Handle::try_current() {
            Ok(runtime) if self.wants_bodies() => runtime,
            Ok(_) | Err(_) => {
                self.finish(end);
                return;
            }
        };
        let Ok(room) = Arc::clone(&self.hook.room).try_acquire_many_owned(self.held_kib()) else {
            self.hook.sink.bodies_dropped();
            self.set_redact_bodies();
            self.finish(end);
            return;
        };
        let ctx = Arc::clone(self);
        runtime.spawn(async move {
            // The semaphore is never closed, so a turn always comes.
            let turn = Arc::clone(&ctx.hook.redactions).acquire_owned().await;
            tokio::task::spawn_blocking(move || {
                ctx.finish(end);
                drop((turn, room));
            });
        });
    }

    /// The KiB of the bodies this request holds: one at least, and never more than there is room for.
    fn held_kib(&self) -> u32 {
        let bytes: usize = self.with(|f| {
            [
                &f.early_request_body,
                &f.request_body,
                &f.response_body,
                &f.upstream_request,
            ]
            .into_iter()
            .flatten()
            .map(Bytes::len)
            .sum()
        });
        u32::try_from(bytes / 1024).map_or(HELD_BODIES_KIB, |kib| kib.clamp(1, HELD_BODIES_KIB))
    }

    /// The id this request goes by, on its answer and in the ledger.
    pub fn set_request_id(&self, request_id: RequestId) {
        self.with(|f| f.request_id = Some(request_id));
    }

    /// The client went away before its answer began: the request ends with `http_status`, once the
    /// work that goes on without the client has ended. A client that was not yet known leaves no
    /// record, or anybody could fill the log with connections it opens and drops.
    pub fn client_left(self: &Arc<Self>, http_status: u16) {
        let known = self.with(|f| f.principal.is_some().then_some(f.request_id));
        if let Some(request_id) = known {
            self.end_response(ResponseEnd {
                request_id,
                http_status,
                ended_at: self.hook.clock.now(),
                cancelled_by_client: true,
                ttft_ms: None,
            });
        }
    }

    pub fn set_principal(&self, p: &Principal) {
        self.with(|f| {
            f.principal = Some(PrincipalFacts {
                key: p.key,
                org: p.org,
                team: p.team,
                user: p.user,
                service_account: p.service_account,
            });
            f.project = p.project;
        });
    }

    /// A failed authentication keeps only the caller-supplied prefix (`sk-<prefix8>`), never the
    /// credential: the first 8 characters after the `sk-` marker.
    pub fn set_presented_key(&self, credential: &str) {
        let Some(rest) = credential.strip_prefix("sk-") else {
            return;
        };
        let prefix: String = rest.chars().take(KEY_PREFIX_CHARS).collect();
        if prefix.chars().count() == KEY_PREFIX_CHARS {
            self.with(|f| f.key_prefix = Some(prefix));
        }
    }

    /// The route of the call: what the client asked for (always set, so a refused call still says
    /// what it asked for) and, when known, what served it. A `None` of the serving side never
    /// erases what an earlier round of the same request or a settlement already recorded.
    pub fn set_route(
        &self,
        requested_model: &str,
        requested: Option<ModelGroupId>,
        served: Option<ModelGroupId>,
        deployment: Option<DeploymentId>,
        provider: Option<&str>,
    ) {
        self.with(|f| {
            f.requested_model = Some(truncate_text(requested_model, MAX_REQUESTED_MODEL_BYTES));
            f.requested_group = requested;
            f.served_group = served.or(f.served_group);
            f.deployment = deployment.or(f.deployment);
            f.provider = provider.map(str::to_owned).or_else(|| f.provider.take());
        });
    }

    /// An attempt is about to call its upstream, a `fallback` one on another group than the request
    /// asked for. What an earlier attempt sent and was answered is not part of this one. Attempts
    /// are counted by their settlements, not here.
    pub fn start_attempt(&self, fallback: bool) {
        self.with(|f| {
            f.fallback_used |= fallback;
            f.upstream_status = None;
            f.upstream_request = None;
        });
    }

    /// The status the upstream failed the attempt with; `None` when it served the call or failed
    /// it without a status.
    pub fn set_upstream_status(&self, status: Option<u16>) {
        self.with(|f| f.upstream_status = status);
    }

    /// The session and the W3C trace the client attached to the call.
    pub fn set_session(&self, session_id: Option<&str>, trace_id: Option<&str>) {
        self.with(|f| {
            f.session_id = session_id.map(|s| truncate_text(s, 256));
            f.trace_id = trace_id.map(str::to_owned);
        });
    }

    /// The agent an A2A call or an `a2a/<agent>` chat resolved to.
    pub fn set_agent(&self, agent: AgentId) {
        self.with(|f| f.agent = Some(agent));
    }

    /// What admission attributed the call to: the end user the request resolved to and the
    /// effective tags (the checked ones, never the raw request values). Calls the gateway makes
    /// for the request (a judge, an embedding) are admitted under the same context, so what they
    /// add is merged: nothing the request's own admission recorded is ever taken away.
    pub fn set_attribution(&self, end_user: Option<EndUserId>, tags: Vec<String>) {
        self.with(|f| {
            f.end_user = end_user.or(f.end_user);
            for tag in tags {
                if !f.tags.contains(&tag) {
                    f.tags.push(tag);
                }
            }
        });
    }

    pub fn set_tool(&self, server: McpServerId, tool: &str) {
        self.with(|f| {
            f.mcp_server = Some(server);
            f.tool = Some(truncate_text(tool, 256));
        });
    }

    /// Adds the decisions of one guardrail run. A block takes every body out at once: the early
    /// copy, the handed-over ones and the masked flag.
    pub fn add_guardrails(&self, decisions: Vec<GuardrailDecision>) {
        self.with(|f| {
            let blocked = decisions
                .iter()
                .any(|decision| decision.decision == "block");
            f.guardrails.extend(decisions);
            if blocked {
                f.early_request_body = None;
                f.request_body = None;
                f.response_body = None;
                f.upstream_request = None;
                f.edits_applied = 0;
                f.edits_in_body = 0;
            }
        });
    }

    /// A guardrail edit was applied to the request: the body handed over next is the edited version.
    pub fn note_guardrail_edit(&self) {
        self.with(|f| f.edits_applied = f.edits_applied.saturating_add(1));
    }

    /// A guardrail is bound for this request: its body is kept only in the version the plugin stage
    /// hands over, never the one read before it.
    pub fn set_guardrails_bound(&self) {
        self.with(|f| f.guardrail_state = GuardrailKnowledge::Bound);
    }

    /// Resolution completed and no guardrail applies, so the body read before the plugin stage may be
    /// kept. A request already known to be bound stays bound.
    pub fn set_guardrails_free(&self) {
        self.with(|f| {
            if f.guardrail_state != GuardrailKnowledge::Bound {
                f.guardrail_state = GuardrailKnowledge::Free;
            }
        });
    }

    /// The request as parsed, before the plugin stage; see `early_request_body`.
    pub fn set_early_request(&self, request: Bytes) {
        self.with(|f| f.early_request_body = Some(request));
    }

    pub fn set_stream(&self, stream: bool) {
        self.with(|f| f.stream = stream);
    }

    pub fn set_error(&self, code: &str, message: &str) {
        self.with(|f| f.error = Some((code.to_owned(), message.to_owned())));
    }

    /// A plugin's or guardrail's refusal became the request's result: the record's outcome is
    /// `blocked_by_guardrail` or `aborted_by_plugin` (§8.20.6).
    pub fn set_plugin_stop(&self, stop: PluginStop) {
        self.with(|f| f.plugin_stop = Some(stop));
    }

    /// Whether the policy of this request's team keeps any body, so the edge need not hold
    /// the bytes of requests whose bodies are never stored.
    pub fn wants_bodies(&self) -> bool {
        self.body_budget().is_some()
    }

    /// Whether the policy of this request's team keeps the request sent to the upstream.
    pub fn wants_upstream_request(&self) -> bool {
        self.body_policy()
            .is_some_and(|policy| policy.store_upstream_request)
    }

    /// The largest body the policy of this request keeps, `None` when it keeps none.
    pub fn body_budget(&self) -> Option<usize> {
        self.body_policy()
            .map(|policy| policy.max_body_bytes as usize)
    }

    /// The policy of this request's team, `None` when it keeps no body.
    fn body_policy(&self) -> Option<RetentionPolicy> {
        let p = self.with(|f| f.principal)?;
        let policy = self.hook.policies.resolve(p.org, p.team);
        (policy.body_mode != litellm_domain::request_log::retention::BodyMode::None)
            .then_some(policy)
    }

    /// The request asked for redaction (`litellm.logging.redact = true`, A.3.13.8, which only
    /// tightens), or there is no room to redact its bodies: the record keeps no body of it, whatever
    /// the retention policy allows.
    pub fn set_redact_bodies(&self) {
        self.with(|f| f.redact_bodies = true);
    }

    pub fn set_bodies(&self, request: Option<Bytes>, response: Option<Bytes>) {
        self.with(|f| {
            if request.is_some() {
                f.edits_in_body = f.edits_applied;
            }
            f.request_body = request.or(f.request_body.take());
            f.response_body = response.or(f.response_body.take());
        });
    }

    /// A streamed response body outgrew the policy's bound and was not kept.
    pub fn note_stream_body_over_bound(&self) {
        self.hook.sink.stream_body_over_bound();
    }

    pub fn set_upstream_request(&self, upstream_request: Bytes) {
        self.with(|f| f.upstream_request = Some(upstream_request));
    }

    /// Builds the record and enqueues it, after the response has been sent. Returns the
    /// rollup-only decision as `false` (nothing written in detail) so tests can observe it.
    pub fn finish(&self, end: ResponseEnd) -> bool {
        let facts = self.with(std::mem::take);
        let Some(request_id) = end.request_id else {
            return false;
        };
        let outcome = classify_outcome(&OutcomeInput {
            http_status: end.http_status,
            error_code: facts.error.as_ref().map(|(code, _)| code.as_str()),
            cancelled_by_client: end.cancelled_by_client,
            stage: stage_of(&facts, end.http_status),
            plugin_stop: facts.plugin_stop,
        });
        let policy = match facts.principal {
            Some(p) => self.hook.policies.resolve(p.org, p.team),
            None => self.hook.policies.platform(),
        };
        let draw = self.hook.draw.draw();
        let decision = {
            let mut limiter = self
                .hook
                .limiter
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            decide_sample(
                outcome,
                policy.success_sample_rate,
                draw,
                &mut limiter,
                // Only the per-address limit of failed authentications reads it; a call without an
                // address shares the unspecified one.
                self.client_ip
                    .unwrap_or(IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED)),
                end.ended_at,
            )
        };
        let SampleDecision::Keep { weight } = decision else {
            // The rollup still counts it: the writer folds every record, kept or not, so the
            // record goes on with a zero weight and the writer skips its detail row.
            let record = address_kept(
                self.record(request_id, &end, outcome, &facts, 0, false),
                &policy,
            );
            self.hook.sink.try_record(record, None);
            return false;
        };
        let (stored, payload) = self.body_of(&facts, &policy, outcome);
        let record = address_kept(
            self.record(request_id, &end, outcome, &facts, weight, stored),
            &policy,
        );
        self.hook.sink.try_record(record, payload);
        true
    }

    fn body_of(
        &self,
        facts: &Facts,
        policy: &RetentionPolicy,
        outcome: Outcome,
    ) -> (bool, Option<BodyPayload>) {
        let Some(principal) = facts.principal else {
            return (false, None);
        };
        if facts.redact_bodies {
            return (false, None);
        }
        let effect = guardrail_effect(&facts.guardrails);
        let BodyDecision::Store {
            masked_only,
            include_upstream,
        } = body_decision(policy, outcome, true, effect)
        else {
            return (false, None);
        };
        // A body a guardrail masked is kept only in the version the guardrail produced; when the
        // pipeline did not hand that version over, nothing is kept (fail closed).
        // The body carries every edit applied so far, and one kept as masked carries at least one.
        let current = facts.edits_in_body == facts.edits_applied;
        if !current || (masked_only && facts.edits_applied == 0) {
            return (false, None);
        }
        let Ok(redactor) = BodyRedactor::new(&self.hook.redactor, policy) else {
            tracing::warn!(event = "request_log_policy_pattern_invalid");
            return (false, None);
        };
        let max = policy.max_body_bytes as usize;
        let mut hits = 0u32;
        let mut truncated = false;
        let mut part = |bytes: Option<&Bytes>| -> Vec<u8> {
            let (kept, n, was_cut) = kept_part(bytes.map_or(&[][..], |b| &b[..]), max, &redactor);
            truncated |= was_cut;
            hits = hits.saturating_add(n);
            kept
        };
        // Unknown guardrails keep nothing; bound ones keep only the version the plugin stage handed
        // over; the copy read before it is for requests whose resolution completed with none.
        let request_source = match facts.guardrail_state {
            GuardrailKnowledge::Unknown => return (false, None),
            GuardrailKnowledge::Bound => facts.request_body.as_ref(),
            GuardrailKnowledge::Free => facts
                .request_body
                .as_ref()
                .or(facts.early_request_body.as_ref()),
        };
        let request = part(request_source);
        let response = part(facts.response_body.as_ref());
        let upstream = include_upstream
            .then_some(facts.upstream_request.as_ref())
            .flatten()
            .map(|b| part(Some(b)));
        if request.is_empty() && response.is_empty() {
            return (false, None);
        }
        (
            true,
            Some(BodyPayload {
                team_id: principal.team,
                request,
                response,
                upstream_request: upstream,
                truncated,
                redactions: serde_json::json!({ "hits": hits }),
            }),
        )
    }

    fn record(
        &self,
        request_id: RequestId,
        end: &ResponseEnd,
        outcome: Outcome,
        facts: &Facts,
        weight: u32,
        body_stored: bool,
    ) -> RequestLogRecord {
        let auth_failed = outcome == Outcome::RejectedAuth;
        let p = facts.principal.filter(|_| !auth_failed);
        let (surface, route_family) = facts
            .class
            .clone()
            .unwrap_or_else(|| (self.surface, self.route_family.clone()));
        RequestLogRecord {
            request_id,
            started_at: self.started_at,
            ended_at: end.ended_at,
            ttft_ms: end.ttft_ms,
            instance_id: Some(self.hook.instance_id),
            surface,
            route_family,
            http_status: end.http_status,
            outcome,
            error_code: facts.error.as_ref().map(|(code, _)| code.clone()),
            error_message: facts
                .error
                .as_ref()
                .map(|(_, message)| redact_error_message(&self.hook.redactor, message)),
            upstream_status: facts.upstream_status,
            key_id: p.and_then(|p| p.key),
            key_prefix: auth_failed.then(|| facts.key_prefix.clone()).flatten(),
            org_id: p.map(|p| p.org),
            team_id: p.map(|p| p.team),
            project_id: facts.project.filter(|_| p.is_some()),
            user_id: p.and_then(|p| p.user),
            service_account_id: p.and_then(|p| p.service_account),
            end_user_id: facts.end_user.filter(|_| p.is_some()),
            agent_id: facts.agent.filter(|_| p.is_some()),
            client_ip: self.client_ip,
            user_agent: self.user_agent.clone(),
            session_id: facts.session_id.clone().filter(|_| p.is_some()),
            tags: facts.tags.clone(),
            requested_model: facts.requested_model.clone(),
            requested_group_id: facts.requested_group,
            served_group_id: facts.served_group,
            deployment_id: facts.deployment,
            provider: facts.provider.clone(),
            attempts: facts.attempts,
            fallback_used: facts.fallback_used,
            cache_hit: facts.cache_hit,
            stream: facts.stream,
            usage_summary: facts.usage.clone(),
            cost_display: facts.cost_display(),
            billed_at: facts.billed_at,
            trace_id: facts.trace_id.clone(),
            mcp_server_id: facts.mcp_server,
            tool_name: facts.tool.clone(),
            guardrails: facts.guardrails.clone(),
            body_stored,
            sample_weight: weight,
        }
    }
}

/// The record as the policy lets it be stored: without the caller's address when a layer turned
/// `store_client_ip` off.
fn address_kept(mut record: RequestLogRecord, policy: &RetentionPolicy) -> RequestLogRecord {
    if !policy.store_client_ip {
        record.client_ip = None;
    }
    record
}

/// `held` and `added` together. The tier and the region are those of `added`, the newest, and the sum
/// is an estimate as soon as one part of it is. What does not fit is left out.
fn usage_sum(held: Option<Usage>, added: &Usage) -> Usage {
    let mut sum = added.clone();
    let Some(held) = held else {
        return sum;
    };
    sum.usage_source = sum.usage_source.max(held.usage_source);
    if sum.checked_add(&held).is_err() {
        return held;
    }
    sum
}

fn guardrail_effect(decisions: &[GuardrailDecision]) -> GuardrailEffect {
    if decisions.iter().any(|d| d.decision == "block") {
        GuardrailEffect::Blocked
    } else if decisions.iter().any(|d| d.decision == "mask") {
        GuardrailEffect::Masked
    } else {
        GuardrailEffect::None
    }
}

/// The first `max` bytes of `body` with its secrets redacted, the number of rule hits and whether
/// anything was cut off. The redactor reads [`REDACTION_MARGIN`] bytes more than are kept. When
/// that is not the whole body, the last margin of the redacted text is left out: a secret may run
/// across the end of what was read and then stands there in part, and every secret replaced before
/// it moves it closer to what is kept.
fn kept_part(body: &[u8], max: usize, redactor: &BodyRedactor<'_>) -> (Vec<u8>, u32, bool) {
    let (read, more) = truncate_body(body, max.saturating_add(REDACTION_MARGIN));
    let (redacted, hits) = redactor.redact(&String::from_utf8_lossy(&read));
    // A body that was replaced whole has nothing of its own left at its end.
    let limit = if more && redacted != REDACTED {
        max.min(redacted.len().saturating_sub(REDACTION_MARGIN))
    } else {
        max
    };
    let (kept, cut) = truncate_body(redacted.as_bytes(), limit);
    (kept, hits, more || cut)
}

/// Where the request ended, from what was learned: without a principal it never got past
/// authentication, without a served deployment it never reached dispatch.
fn stage_of(facts: &Facts, status: u16) -> Stage {
    if facts.principal.is_none() {
        Stage::Auth
    } else if facts.attempts == 0 {
        Stage::Admission
    } else if status < 400 {
        Stage::Settlement
    } else {
        Stage::Dispatch
    }
}

tokio::task_local! {
    /// The context of the request the current task serves, set around the pipeline's run so the
    /// pipeline can add facts without every function carrying the context.
    static CURRENT: Arc<RequestLogContext>;
}

/// The log of the current request for work that goes on in a task of its own: the work adds its
/// facts to that log, and the record stays open until it has ended or this is dropped. Taken while
/// the request is served, since a record that was made is not opened again.
#[derive(Default)]
pub struct CarriedLog(Option<(Arc<RequestLogContext>, EndHold)>);

impl CarriedLog {
    /// The log of the request the current task serves; empty outside a request that is logged.
    pub fn current() -> CarriedLog {
        CarriedLog(RequestLogContext::current().map(|log| {
            let hold = log.hold_end();
            (log, hold)
        }))
    }

    /// Runs `work` with the log it carries as the current one.
    pub async fn run<F: std::future::Future>(self, work: F) -> F::Output {
        match self.0 {
            Some((log, _hold)) => log.scope(work).await,
            None => work.await,
        }
    }
}

impl RequestLogContext {
    /// Runs `work` with this context as the current one.
    pub async fn scope<F: std::future::Future>(self: &Arc<Self>, work: F) -> F::Output {
        CURRENT.scope(Arc::clone(self), work).await
    }

    /// The current context, for work that is moved to a task of its own.
    pub fn current() -> Option<Arc<RequestLogContext>> {
        CURRENT.try_with(Arc::clone).ok()
    }

    /// Calls `f` with the current context; nothing happens outside a request that is logged.
    pub fn with_current(f: impl FnOnce(&RequestLogContext)) {
        CURRENT.try_with(|current| f(current)).ok();
    }

    /// Whether the tools this request runs are part of its own record. Those of a model call are;
    /// a tool that an agent or a realtime session runs is recorded on its own.
    pub fn covers_tools(&self) -> bool {
        let surface = self.with(|f| f.class.as_ref().map(|(surface, _)| *surface));
        surface.unwrap_or(self.surface) == Surface::Inference
    }

    /// Notes on the current context which plugin stop ended the request (see
    /// [`RequestLogContext::set_plugin_stop`]).
    pub fn note_plugin_stop(stop: PluginStop) {
        RequestLogContext::with_current(|log| log.set_plugin_stop(stop));
    }

    /// What a settlement says about the call: the groups, the deployment and provider, one attempt
    /// per model operation, and the usage of the model and agent calls. A request that settles more
    /// than once, as one that is tried again or a session of many turns, uses the sum; an item whose
    /// usage is not known adds none. What it cost is what the ledger answers
    /// ([`RequestLogContext::note_ledger`]). What was recorded on the ticket beside the call
    /// ([`crate::admission::Ticket::record`]) is not among the items.
    pub fn note_settlement(&self, items: &[SettleItem]) {
        self.with(|f| {
            f.billed |= !items.is_empty();
            for item in items {
                let unknown = item.event
                    == BillingEvent::Settle {
                        basis: SettlementBasis::Unknown,
                    };
                if let UsageDetail::Llm { usage, .. }
                | UsageDetail::Service {
                    family: EndpointFamily::A2a,
                    usage,
                    ..
                } = &item.usage_detail
                    && !unknown
                {
                    f.usage = Some(usage_sum(f.usage.take(), usage));
                }
                if let UsageDetail::Llm {
                    requested_group,
                    served_group,
                    deployment,
                    provider,
                    cache_hit,
                    ..
                } = &item.usage_detail
                {
                    f.attempts = f.attempts.saturating_add(1);
                    f.requested_group = Some(*requested_group);
                    f.served_group = Some(*served_group);
                    f.deployment = Some(*deployment);
                    f.provider = Some(provider.clone());
                    f.cache_hit |= *cache_hit;
                }
            }
        });
    }

    /// What the ledger made of a settlement: the cost is the sum of what it settled, with everything
    /// recorded beside the call, at the amounts it settled them at. An operation it cancelled or
    /// left `uncertain` costs nothing yet. The request counts on the day of the earliest `event_at`,
    /// the instant of the first operation of a settlement, that did not have all of them cancelled.
    pub fn note_ledger(
        &self,
        event_at: Option<Timestamp>,
        settled: &Settled,
        uncertain: &[OperationId],
    ) {
        self.with(|f| {
            f.billed = true;
            let mut counted = !uncertain.is_empty();
            for item in &settled.items {
                let (state, amount) = match item.outcome {
                    SettleOutcome::Applied { state, amount } => (state, Some(amount)),
                    SettleOutcome::Existing { state, amount } => (state, amount),
                };
                counted |= state != BillingOpState::Cancelled;
                if state == BillingOpState::Settled {
                    f.cost = match (f.cost, amount) {
                        (Some(sum), Some(added)) => sum.checked_add(added).ok().or(Some(sum)),
                        (sum, added) => sum.or(added),
                    };
                }
            }
            if counted {
                f.count_from(event_at);
            }
        });
    }

    /// A tool that is free has no operation the ledger could settle: it adds nothing to the cost.
    pub fn note_free_tool(&self, event_at: Timestamp) {
        self.with(|f| {
            f.free_tool = true;
            f.count_from(Some(event_at));
        });
    }

    /// What the gateway's own handler says of the response: the deployment that served the call,
    /// whether a fallback did, and the cost of a call that was not streamed. What the settlement
    /// already recorded wins: the ledger's figures are never replaced by these.
    pub fn note_response(&self, facts: ResponseFacts) {
        self.with(|f| {
            f.deployment = f.deployment.or(facts.deployment);
            f.fallback_used |= facts.fallback;
            f.response_cost = facts.cost;
        });
    }
}
