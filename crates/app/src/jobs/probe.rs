//! Active probing (design §8.3, §8.16; plan Task 32, D36): a group whose routing policy sets a
//! `probe_interval_s` has its cooling-down deployments probed, once per interval, with the
//! smallest real call of the endpoint that serves its model: the type the price catalog states for
//! the model says which one. The probe takes the deployment's single probe right
//! (the same one a request would take), so it never races a request for it, and reports its
//! result to the shared health state, which is the only effect it has on routing.
//!
//! A probe is a real call and is billed as one: an operation with `origin = system` attributed
//! to the system team of the deployment's owner (`platform-system` for a gateway-wide deployment,
//! `org-system` for an organization's own), admitted without budget scopes, so no tenant budget
//! constrains it and none pays for it. It goes through the billing ledger directly rather than
//! `AdmissionService`, which is the admission of a key's request: a probe holds no key or team
//! principal and must not take a tenant's rate limit or concurrency permit.
//!
//! A probe holds the probe right only while it is being sent. Everything it needs (adapter,
//! credentials, cost bound, system team) is gathered and its operation admitted and dispatched
//! before the right is taken, so a probe that cannot be prepared or billed is not sent, takes no
//! right and reports nothing; a group whose probe cannot be prepared is tried again after its
//! interval, with one WARN. A probe settles by the rule of every call (§8.7.1, `failed`): a call
//! that never left, or a status the adapter declares as not billed, settles as proven zero. Any
//! other failure after the send settles on `PartialEvidence` at what the endpoint counts for a
//! call that brought nothing, its one-token prompt or units of its own (E-T32-2): a probe is never left `uncertain`, since an uncertain operation does not
//! expire and a failing upstream would otherwise fill the deployment backlog (D9) and block
//! tenants. A deployment whose probe operation could not be settled is not probed again by this
//! leader. An error after the operation is open settles it as not invoked before it returns.

use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use bytes::Bytes;
use futures_util::future::BoxFuture;
use litellm_domain::admission::models::ModelGroupKind;
use litellm_domain::billing::{
    CallEnd, ChargePolicy, OperationRole, PartialEvidence, PartialReason, SettlementContract, Slot,
    UsageOrigin,
};
use litellm_domain::cost::apply::PricingContext;
use litellm_domain::cost::bound::UpperBound;
use litellm_domain::cost::version::{OverridesRevision, PriceVersion};
use litellm_domain::ids::{DeploymentId, InstanceId, ModelGroupId, OperationId, RequestId};
use litellm_domain::resource::ResourceRef;
use litellm_domain::router::cooldown::{FailureClass, MinuteStats, counts_toward_failure_rate};
use litellm_domain::router::health::HealthState;
use litellm_domain::router::{Timeouts, UpstreamErrorClass};
use litellm_domain::usage::Usage;
use litellm_domain::usage::detail::UsageDetail;
use litellm_ports::audit::AuditEntry;
use litellm_ports::billing::{
    AdmissionBatch, Attribution, BillingRepo, Lease, OperationKey, OperationSpec, PeriodAnchor,
    SettleEffect, SettlementBatch, SystemTeam, SystemTeamRepo,
};
use litellm_ports::clock::{Clock, IdGen};
use litellm_ports::health::{HealthKey, HealthReport, HealthStore, ProbeResult};
use litellm_ports::health_log::{
    CheckSource, DeploymentProbe, HealthCheckEntry, HealthCheckLog, ManualCheckError,
};
use litellm_ports::jobs::{JobError, JobName, LeaderLease};
use litellm_ports::media::{Staged, StagedFile};
use litellm_ports::provider::{
    Call, ClientHeaders, DeploymentView, FrozenBody, FrozenRequest, Outcome, Protocol, ProtocolSet,
    ProviderId, ProviderPorts, ProviderRegistry, ResolvedCredentials, UpstreamError,
    upstream_model_of,
};
use rust_decimal::Decimal;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use url::Url;

use super::{Job, RunFailure, Schedule, Target, targets};
use crate::billing::{Pricing, settle_item_for_end, settle_item_partial_usage};
use crate::config::{Snapshot, SnapshotHandle};
use crate::inference::models::catalog_entry;
use crate::inference::{
    CallEndpoint, ChatEndpoint, CompletionsEndpoint, CredentialResolver, EmbeddingsEndpoint,
    ImageGenerationEndpoint, ModerationsEndpoint, OcrEndpoint, RerankEndpoint, ResponsesEndpoint,
    SpeechEndpoint, TranscriptionEndpoint, completed, evidence_usage, failed,
};

const ACTIVE_PROBE: JobName = JobName("active_probe");
const EVENT: &str = "active_probe_failed";

/// How often the job looks for groups whose probe interval has passed.
pub const PROBE_TICK: Duration = Duration::from_secs(5);
/// Longest one probe call may take.
const PROBE_TIMEOUT: Duration = Duration::from_secs(30);
/// Longest the probe of an image model may take: a picture takes longer than a word. It has to stay
/// below `PROBE_RIGHT_TTL`.
const IMAGE_TIMEOUT: Duration = Duration::from_secs(90);
/// How long a probe holds the probe right: longer than the call and its ledger writes.
const PROBE_RIGHT_TTL: Duration = Duration::from_secs(120);
const PROBE_PROMPT: &str = "ping";
const PROBE_MAX_TOKENS: u64 = 1;
/// The smallest output cap the responses endpoint takes.
const PROBE_MAX_RESPONSE_TOKENS: u64 = 16;
const PROBE_PICTURE: &str = "A plain blue circle on a white background";
const PROBE_VOICE: &str = "alloy";
/// The providers whose voices have names of their own, `PROBE_VOICE` not among them.
const OWN_VOICES: [&str; 3] = ["dashscope", "groq", "mistral"];
/// A page to read: a PNG of 128 by 64 pixels that says PING.
const OCR_PAGE: &str = "iVBORw0KGgoAAAANSUhEUgAAAIAAAABAAQAAAAD6rULSAAAAUElEQVR42mP4jwYYhrkAA+P/BoYf9h/qHzDYU02A/R//H/kfjB9q5KG2DFoBoNOBAnYMNfIIv1AswP4fJvCD2gL2H6gtgBZzVBAYWRkIFQAAnWkto7n/y4oAAAAASUVORK5CYII=";
/// What the prompt of a probe is estimated at when a failed probe settles, for a model that is
/// given text and bills by tokens.
const PROBE_PROMPT_TOKENS: u64 = 1;

/// The services a probe uses.
pub struct ProbeServices<B, T> {
    pub snapshot: SnapshotHandle,
    pub providers: Arc<ProviderRegistry>,
    pub credentials: Arc<dyn CredentialResolver>,
    pub health: Arc<dyn HealthStore>,
    pub billing: B,
    pub teams: T,
    pub clock: Arc<dyn Clock>,
    pub ids: Arc<dyn IdGen>,
    pub instance: InstanceId,
}

/// Probes the cooling-down deployments of the groups that ask for it (leader-elected, admin
/// only). The time of each group's last probe is kept in memory: a newly elected leader probes
/// at once, which costs at most one extra call.
pub struct ActiveProbe<B, T> {
    services: ProbeServices<B, T>,
    log: Option<Arc<dyn HealthCheckLog>>,
    last: Mutex<HashMap<ModelGroupId, jiff::Timestamp>>,
    unsettled: Mutex<BTreeSet<DeploymentId>>,
}

impl<B, T> ActiveProbe<B, T> {
    pub fn new(services: ProbeServices<B, T>) -> ActiveProbe<B, T> {
        ActiveProbe {
            services,
            log: None,
            last: Mutex::new(HashMap::new()),
            unsettled: Mutex::new(BTreeSet::new()),
        }
    }

    /// Writes a health check row for every probe and manual check this job runs.
    pub fn with_health_log(mut self, log: Arc<dyn HealthCheckLog>) -> ActiveProbe<B, T> {
        self.log = Some(log);
        self
    }

    /// Records that the probe operation of `deployment` could not be settled.
    fn mark_unsettled(&self, deployment: DeploymentId) {
        self.unsettled
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(deployment);
    }

    fn is_unsettled(&self, deployment: DeploymentId) -> bool {
        self.unsettled
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains(&deployment)
    }

    /// Records that a probe of `group` was made at `now`.
    fn mark(&self, group: ModelGroupId, now: jiff::Timestamp) {
        self.last
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(group, now);
    }

    /// The targets of the groups whose interval has passed since their last probe. Groups that
    /// left the snapshot are forgotten.
    fn due<'a>(&self, all: Vec<Target<'a>>, now: jiff::Timestamp) -> Vec<Target<'a>> {
        let mut last = self.last.lock().unwrap_or_else(PoisonError::into_inner);
        let present: BTreeSet<ModelGroupId> = all.iter().map(|target| target.group.id).collect();
        last.retain(|group, _| present.contains(group));
        all.into_iter()
            .filter(|target| target.group.kind == ModelGroupKind::Exact)
            .filter(|target| {
                let Some(interval) = target.settings.routing.probe_interval_s else {
                    return false;
                };
                last.get(&target.group.id).is_none_or(|at| {
                    now.as_second().saturating_sub(at.as_second()) >= i64::from(interval.get())
                })
            })
            .collect()
    }
}

/// The price version the probes are settled under: the active catalog and the newest override
/// revision of the snapshot (the pipeline's rule).
fn price_version(snapshot: &Snapshot) -> Option<PriceVersion> {
    let catalog = snapshot.global.active_catalog.as_ref()?;
    Some(PriceVersion {
        catalog: catalog.id,
        overrides: OverridesRevision(snapshot.global.overrides_revision),
    })
}

/// One request that shows whether a deployment works, whatever endpoint serves its model.
trait Check: Send + Sync {
    fn frozen_body(&self) -> FrozenBody;
    /// The usage the check settles on when it was sent and failed.
    fn failed_usage(&self) -> Result<Usage, String>;
    /// Longest the call may take.
    fn time_limit(&self) -> Duration;
    /// Sends the call; the usage it settles on, `bound` being the most it can come to.
    fn send<'a>(
        self: Box<Self>,
        ports: &'a ProviderPorts,
        cx: &'a CallCx<'a>,
        bound: &'a UpperBound,
    ) -> BoxFuture<'a, Result<Usage, UpstreamError>>;
}

/// The smallest call of endpoint `E`.
struct Ping<E: CallEndpoint> {
    request: E::Req,
    time_limit: Duration,
}

impl<E: CallEndpoint> Check for Ping<E> {
    fn frozen_body(&self) -> FrozenBody {
        E::frozen_body(&self.request)
    }

    fn failed_usage(&self) -> Result<Usage, String> {
        let own_units = E::partial_usage(&self.request, &PROBE_EVIDENCE, 0).is_some();
        let prompt = if own_units || E::estimate_text(&self.request).is_empty() {
            0
        } else {
            PROBE_PROMPT_TOKENS
        };
        evidence_usage::<E>(&self.request, &PROBE_EVIDENCE, prompt)
            .map_err(|error| format!("the usage of a failed call: {error}"))
    }

    fn time_limit(&self) -> Duration {
        self.time_limit
    }

    fn send<'a>(
        self: Box<Self>,
        ports: &'a ProviderPorts,
        cx: &'a CallCx<'a>,
        bound: &'a UpperBound,
    ) -> BoxFuture<'a, Result<Usage, UpstreamError>> {
        Box::pin(async move {
            let Some(call) = E::invoke(ports, cx.call(self.request)) else {
                return Err(UpstreamError {
                    sent: false,
                    ..upstream_failure(UpstreamErrorClass::Server)
                });
            };
            let usage = match tokio::time::timeout(self.time_limit, call).await {
                Ok(Ok(Outcome::Complete(_, usage))) => usage,
                Ok(Ok(Outcome::Stream(_))) => {
                    return Err(upstream_failure(UpstreamErrorClass::Server));
                }
                Ok(Err(error)) => return Err(error),
                Err(_) => return Err(upstream_failure(UpstreamErrorClass::Timeout)),
            };
            Ok(if E::settles_at_bound(&usage) {
                E::at_bound(usage, bound)
            } else {
                usage
            })
        })
    }
}

/// A check, or why there is none.
type Checked = Result<Box<dyn Check>, String>;

/// The check that sends `request` to endpoint `E`.
fn ping<E: CallEndpoint>(request: &Value, time_limit: Duration) -> Checked {
    // Read from its text: a request can keep a part of the text it was read from.
    let request = serde_json::from_str(&request.to_string())
        .map_err(|error| format!("the request of the check: {error}"))?;
    Ok(Box::new(Ping::<E> {
        request,
        time_limit,
    }))
}

/// The check of a model that is asked with text: one token of chat, else a one-word embedding.
fn text_check(ports: &ProviderPorts, model: &str) -> Checked {
    if ports.chat.is_some() {
        let request = json!({
            "model": model,
            "messages": [{ "role": "user", "content": PROBE_PROMPT }],
            "max_tokens": PROBE_MAX_TOKENS,
            "stream": false,
        });
        ping::<ChatEndpoint>(&request, PROBE_TIMEOUT)
    } else if ports.embeddings.is_some() {
        embedding_check(model)
    } else {
        Err("the provider serves neither chat nor embeddings".to_owned())
    }
}

fn embedding_check(model: &str) -> Checked {
    let request = json!({ "model": model, "input": PROBE_PROMPT });
    ping::<EmbeddingsEndpoint>(&request, PROBE_TIMEOUT)
}

fn responses_check(model: &str) -> Checked {
    let request = json!({
        "model": model,
        "input": PROBE_PROMPT,
        "max_output_tokens": PROBE_MAX_RESPONSE_TOKENS,
        "stream": false,
    });
    ping::<ResponsesEndpoint>(&request, PROBE_TIMEOUT)
}

fn completion_check(model: &str) -> Checked {
    let request = json!({
        "model": model,
        "prompt": PROBE_PROMPT,
        "max_tokens": PROBE_MAX_TOKENS,
        "stream": false,
    });
    ping::<CompletionsEndpoint>(&request, PROBE_TIMEOUT)
}

fn moderation_check(model: &str) -> Checked {
    let request = json!({ "model": model, "input": PROBE_PROMPT });
    ping::<ModerationsEndpoint>(&request, PROBE_TIMEOUT)
}

fn image_check(model: &str) -> Checked {
    let request = json!({ "model": model, "prompt": PROBE_PICTURE, "n": 1 });
    ping::<ImageGenerationEndpoint>(&request, IMAGE_TIMEOUT)
}

fn speech_check(model: &str) -> Checked {
    let request = json!({ "model": model, "input": PROBE_PROMPT, "voice": PROBE_VOICE });
    ping::<SpeechEndpoint>(&request, PROBE_TIMEOUT)
}

fn transcription_check(model: &str) -> Checked {
    let fields = serde_json::from_value(json!({ "model": model }))
        .map_err(|error| format!("the request of the check: {error}"))?;
    let file = StagedFile {
        field: "file".to_owned(),
        filename: Some("ping.wav".to_owned()),
        content_type: Some("audio/wav".to_owned()),
        data: silent_wav(),
        duration_seconds: Some(Decimal::ONE),
        dimensions: None,
    };
    Ok(Box::new(Ping::<TranscriptionEndpoint> {
        request: Staged {
            fields,
            files: vec![file],
        },
        time_limit: PROBE_TIMEOUT,
    }))
}

fn rerank_check(model: &str) -> Checked {
    let request = json!({ "model": model, "query": PROBE_PROMPT, "documents": [PROBE_PROMPT] });
    ping::<RerankEndpoint>(&request, PROBE_TIMEOUT)
}

fn ocr_check(model: &str) -> Checked {
    let page = format!("data:image/png;base64,{OCR_PAGE}");
    let request = json!({
        "model": model,
        "document": { "type": "image_url", "image_url": page },
    });
    ping::<OcrEndpoint>(&request, PROBE_TIMEOUT)
}

/// One second of silence: a WAV file of 16 kHz, one channel and 16 bits a sample.
fn silent_wav() -> Bytes {
    const RATE: u32 = 16_000;
    const BYTES_PER_SECOND: u32 = 32_000;
    const RIFF_BYTES: u32 = 32_036;
    const FILE_BYTES: usize = 32_044;
    let mut wav = Vec::with_capacity(FILE_BYTES);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&RIFF_BYTES.to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16_u32.to_le_bytes());
    // PCM, one channel.
    wav.extend_from_slice(&1_u16.to_le_bytes());
    wav.extend_from_slice(&1_u16.to_le_bytes());
    wav.extend_from_slice(&RATE.to_le_bytes());
    wav.extend_from_slice(&BYTES_PER_SECOND.to_le_bytes());
    // Two bytes, 16 bits a sample.
    wav.extend_from_slice(&2_u16.to_le_bytes());
    wav.extend_from_slice(&16_u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&BYTES_PER_SECOND.to_le_bytes());
    wav.resize(FILE_BYTES, 0);
    Bytes::from(wav)
}

/// The check of a model of type `mode`, as the price catalog calls it, at a provider that has `ports`
/// and serves the protocols `native` for it; or why one request cannot check it. A model the
/// catalog does not know is asked with text, and so is one the gateway serves through chat because
/// its provider has no endpoint for its type.
fn check_of(
    ports: &ProviderPorts,
    native: ProtocolSet,
    provider: &str,
    mode: Option<&str>,
    model: &str,
) -> Checked {
    let families = &ports.families;
    let own: (Protocol, bool, fn(&str) -> Checked) = match mode {
        None | Some("chat") => return text_check(ports, model),
        Some("responses") => (
            Protocol::Responses,
            ports.responses.is_some(),
            responses_check,
        ),
        Some("completion") => (
            Protocol::TextCompletion,
            ports.completions.is_some(),
            completion_check,
        ),
        Some("embedding") => (
            Protocol::Embeddings,
            ports.embeddings.is_some(),
            embedding_check,
        ),
        Some("moderation") => (
            Protocol::Moderations,
            families.moderations.is_some(),
            moderation_check,
        ),
        Some("image_generation") => (
            Protocol::ImageGeneration,
            families.images.is_some(),
            image_check,
        ),
        Some("audio_speech") => (Protocol::Speech, families.audio.is_some(), speech_check),
        Some("audio_transcription") => (
            Protocol::Transcription,
            families.audio.is_some(),
            transcription_check,
        ),
        Some("rerank") => (Protocol::Rerank, families.rerank.is_some(), rerank_check),
        Some("ocr") => (Protocol::Ocr, families.ocr.is_some(), ocr_check),
        Some(other) => {
            return Err(format!(
                "a model of type {other} cannot be checked with one request"
            ));
        }
    };
    let (protocol, has_port, check) = own;
    if !has_port || !native.contains(protocol) {
        return match mode {
            Some("responses" | "completion") => text_check(ports, model),
            other => Err(format!(
                "the provider serves no {} endpoint",
                other.unwrap_or_default()
            )),
        };
    }
    if protocol == Protocol::Speech && OWN_VOICES.contains(&provider) {
        return Err(format!(
            "the provider {provider} has voice names of its own, so its speech models cannot be checked"
        ));
    }
    check(model)
}

fn frozen(body: FrozenBody, priced_at: jiff::Timestamp) -> FrozenRequest {
    FrozenRequest {
        body,
        raw: Bytes::new(),
        input_tokens: None,
        n: 1,
        has_images: false,
        image_count: 0,
        tool_schema_bytes: 0,
        streaming: false,
        priced_at,
    }
}

/// What every call of one probe shares.
struct CallCx<'a> {
    deployment: &'a DeploymentView<'a>,
    credentials: &'a ResolvedCredentials,
    timeouts: Timeouts,
    request_budget: Instant,
    span: &'a tracing::Span,
}

impl<'a> CallCx<'a> {
    fn call<R>(&self, request: R) -> Call<'a, R> {
        Call {
            request,
            deployment: self.deployment,
            credentials: self.credentials,
            timeouts: self.timeouts,
            request_budget: self.request_budget,
            cancel: CancellationToken::new(),
            span: self.span,
            attempt_index: 0,
            session_id: None,
            client_headers: ClientHeaders::default(),
        }
    }
}

fn upstream_failure(class: UpstreamErrorClass) -> UpstreamError {
    UpstreamError {
        class,
        status: None,
        provider_code: None,
        retry_after: None,
        sent: true,
    }
}

/// Everything one probe needs, gathered before the probe right is taken.
struct Prepared<'a> {
    check: Box<dyn Check>,
    ports: &'a ProviderPorts,
    /// The usage the probe settles on when it was sent and failed.
    failed_usage: Usage,
    base: Url,
    bound: UpperBound,
    /// The instant the bound was priced at; the probe's operation records it.
    priced_at: jiff::Timestamp,
    team: SystemTeam,
    credentials: ResolvedCredentials,
    /// The statuses the adapter's contract declares as not billed (§8.7.1).
    proven_zero: BTreeSet<u16>,
}

/// What a probe sent and how its ledger write went.
struct Ran {
    upstream: Result<(), UpstreamError>,
    ledger: Result<(), String>,
    latency_ms: u32,
}

/// What looking at one deployment came to.
enum Looked {
    /// Nothing to probe: healthy, cooling still, or the probe right was not ours.
    Idle,
    Probed,
    /// What a probe needs is missing; the reason.
    Unprepared(String),
}

/// The result a probe reports: an error the request itself earns (a 4xx) shows the deployment
/// up.
fn probe_result(error: &UpstreamError, cooldown_ms: u64) -> ProbeResult {
    if counts_toward_failure_rate(FailureClass::from(error.class)) {
        ProbeResult::Failed { cooldown_ms }
    } else {
        ProbeResult::Succeeded
    }
}

/// How a probe operation is closed.
#[derive(Debug)]
enum Closing {
    End(CallEnd),
    /// Sent and failed with no declared no-charge status: the usage the probe is estimated at.
    Estimated(Box<Usage>),
}

impl Closing {
    fn of(
        sent: &Result<Usage, UpstreamError>,
        proven_zero: &BTreeSet<u16>,
        failed_usage: Usage,
    ) -> Closing {
        match sent {
            Ok(usage) => Closing::End(completed(usage)),
            Err(error) => match failed(error, proven_zero) {
                CallEnd::ErrorBeforeCommit {
                    no_charge_declared: false,
                }
                | CallEnd::Partial { .. } => Closing::Estimated(Box::new(failed_usage)),
                end => Closing::End(end),
            },
        }
    }
}

/// The evidence a failed probe settles on: nothing generated.
const PROBE_EVIDENCE: PartialEvidence = PartialEvidence::unanswered(PartialReason::ProbeFailed);

/// How an open probe operation settles: its closing, its usage and the effects that commit with
/// it.
struct Settling {
    closing: Closing,
    detail: UsageDetail,
    effects: Vec<SettleEffect>,
}

/// `healthy` when the call answered, `unhealthy` otherwise: the status of a health check row
/// and of a manual check's audit row.
fn check_status(answered: bool) -> &'static str {
    if answered { "healthy" } else { "unhealthy" }
}

/// The dispatched probe operation: what its settlement needs.
#[derive(Clone, Copy)]
struct Dispatch {
    op: OperationId,
    event_at: jiff::Timestamp,
    priced_at: jiff::Timestamp,
    lease: Lease,
}

impl<B: BillingRepo, T: SystemTeamRepo> ActiveProbe<B, T> {
    /// The adapter, the call, its cost bound, the system team and the credentials of `target`;
    /// the reason when any is missing.
    async fn prepare(
        &self,
        snapshot: &Snapshot,
        target: &Target<'_>,
        price: PriceVersion,
    ) -> Result<Prepared<'_>, String> {
        let services = &self.services;
        let row = target.deployment;
        let base = target.base_url().ok_or("the deployment has no URL")?;
        let ports = services
            .providers
            .get(&ProviderId(row.provider.clone()))
            .ok_or("no adapter serves the provider")?;
        let view = DeploymentView {
            row,
            captured_model: None,
            base_url: &base,
            client_base: false,
            provider_params: &row.params.provider,
            flags: None,
        };
        let check = check_of(
            ports,
            ports.provider().capabilities(&view).native,
            &row.provider,
            catalog_entry(snapshot, row, None).and_then(|entry| entry.capabilities.mode.as_deref()),
            &upstream_model_of(row, None),
        )?;
        let priced_at = services.clock.now();
        let bound = ports
            .bound
            .bound(&view, &frozen(check.frozen_body(), priced_at), &price)
            .map_err(|unboundable| format!("the call cannot be bounded: {unboundable}"))?;
        let team = services
            .teams
            .system_team(row.owner_org)
            .await
            .map_err(|error| format!("system team: {error}"))?
            .ok_or("the owner has no system team")?;
        let credentials = services
            .credentials
            .resolve(row, None)
            .await
            .map_err(|error| format!("credentials: {error}"))?;
        let proven_zero = ports.provider().proven_zero_statuses(&view);
        Ok(Prepared {
            failed_usage: check.failed_usage()?,
            check,
            ports,
            base,
            bound,
            priced_at,
            team,
            credentials,
            proven_zero,
        })
    }

    /// The admission of one probe: no budget scope, so no tenant limit applies.
    fn batch(&self, p: &Prepared<'_>, target: &Target<'_>, key: OperationKey) -> AdmissionBatch {
        AdmissionBatch {
            effects: Vec::new(),
            request_id: key.request_id,
            anchor: PeriodAnchor::Transaction,
            attribution: Attribution {
                org: p.team.org,
                team: p.team.team,
                project: None,
                key: None,
                user: None,
                membership: None,
                end_user: None,
                tags: Vec::new(),
            },
            budgets: Vec::new(),
            ops: vec![OperationSpec {
                key,
                role: OperationRole::Primary,
                parent: None,
                origin: UsageOrigin::System,
                resource: ResourceRef::ModelGroup(target.group.id),
                deployment: Some(target.deployment.id),
                provider: Some(target.deployment.provider.clone()),
                captured_model: None,
                parent_resource: None,
                contract: SettlementContract::Metered,
                charge: ChargePolicy::Billable,
                bound: p.bound.clone(),
                priced_at: p.priced_at,
            }],
        }
    }

    /// Admits and dispatches the probe operation.
    async fn open(&self, p: &Prepared<'_>, target: &Target<'_>) -> Result<Dispatch, String> {
        let services = &self.services;
        let key = OperationKey {
            request_id: RequestId::from_ulid(services.ids.ulid()),
            attempt_index: 0,
            part_index: 0,
            slot: Slot::PRIMARY,
        };
        let admitted = services
            .billing
            .admit(self.batch(p, target, key))
            .await
            .map_err(|error| format!("admission: {error}"))?;
        let op = admitted
            .ops
            .into_iter()
            .find(|op| op.key == key)
            .ok_or("the probe operation was not admitted")?;
        let dispatched = services
            .billing
            .dispatch(&[op.id], services.instance, &[])
            .await
            .map_err(|error| format!("dispatch: {error}"))?;
        Ok(Dispatch {
            op: op.id,
            event_at: op.event_at,
            priced_at: op.pricing_instant(),
            lease: dispatched.lease,
        })
    }

    fn detail(target: &Target<'_>, usage: Usage) -> UsageDetail {
        UsageDetail::Llm {
            requested_group: target.group.id,
            served_group: target.group.id,
            deployment: target.deployment.id,
            provider: target.deployment.provider.clone(),
            captured_model: None,
            usage,
            cache_hit: false,
        }
    }

    /// Sends the probe of a deployment whose probe right is held and settles it: a failure
    /// settles by the rule of every call (§8.7.1), a status the adapter declares as not billed, or
    /// a call that never left, as proven zero.
    async fn execute(
        &self,
        snapshot: &Snapshot,
        target: &Target<'_>,
        price: PriceVersion,
        p: Prepared<'_>,
        dispatch: Dispatch,
        audit: Option<AuditEntry>,
    ) -> Ran {
        let row = target.deployment;
        let view = DeploymentView {
            row,
            captured_model: None,
            base_url: &p.base,
            client_base: false,
            provider_params: &row.params.provider,
            flags: None,
        };
        let limit = p.check.time_limit();
        let span = tracing::info_span!("active_probe_call", deployment = %row.id);
        let started = Instant::now();
        let cx = CallCx {
            deployment: &view,
            credentials: &p.credentials,
            timeouts: probe_timeouts(target.settings.routing.timeouts.timeouts, limit),
            request_budget: started.checked_add(limit).unwrap_or(started),
            span: &span,
        };
        let sent = p.check.send(p.ports, &cx, &p.bound).await;
        let latency_ms = u32::try_from(started.elapsed().as_millis()).unwrap_or(u32::MAX);
        let closing = Closing::of(&sent, &p.proven_zero, p.failed_usage);
        let usage = sent
            .as_ref()
            .map_or_else(|_| Usage::estimated(), Usage::clone);
        // The audit row of a manual check commits with the check's settlement (ruling 145 C3).
        let effects = audit
            .map(|mut audit| {
                if let Value::Object(details) = &mut audit.details {
                    details.insert("status".to_owned(), json!(check_status(sent.is_ok())));
                }
                vec![SettleEffect::RecordAudit {
                    op: dispatch.op,
                    audit: Box::new(audit),
                }]
            })
            .unwrap_or_default();
        let ledger = self
            .settle(
                snapshot,
                target,
                price,
                dispatch,
                Settling {
                    closing,
                    detail: Self::detail(target, usage),
                    effects,
                },
            )
            .await;
        Ran {
            upstream: sent.map(drop),
            ledger,
            latency_ms,
        }
    }

    async fn settle(
        &self,
        snapshot: &Snapshot,
        target: &Target<'_>,
        price: PriceVersion,
        dispatch: Dispatch,
        settling: Settling,
    ) -> Result<(), String> {
        let Settling {
            closing,
            detail,
            effects,
        } = settling;
        let row = target.deployment;
        let model = upstream_model_of(row, None);
        let entry = snapshot.priced_entry(row, &model, dispatch.priced_at);
        let (prices, adjustments) = entry
            .map(|entry| {
                (
                    entry.lowered.prices.clone(),
                    entry.lowered.adjustments.clone(),
                )
            })
            .unwrap_or_default();
        let pricing = Pricing {
            prices: &prices,
            adjustments: &adjustments,
            ctx: PricingContext {
                at: dispatch.event_at,
                explicit_cache: false,
                price_version: price,
            },
        };
        let item = match closing {
            Closing::End(end) => settle_item_for_end(dispatch.op, end, detail, &pricing),
            Closing::Estimated(usage) => {
                settle_item_partial_usage(dispatch.op, PROBE_EVIDENCE, *usage, detail, &pricing)
            }
        }
        .map_err(|error| format!("settlement item: {error}"));
        let settled = match item {
            Ok(item) => self
                .services
                .billing
                .settle(SettlementBatch {
                    effects,
                    lease: Some(dispatch.lease),
                    items: vec![item],
                    release: Vec::new(),
                })
                .await
                .map(drop)
                .map_err(|error| format!("settlement: {error}")),
            Err(reason) => Err(reason),
        };
        if settled.is_err() {
            self.mark_unsettled(row.id);
        }
        settled
    }

    /// Settles an open probe operation that will not be sent.
    async fn abandon(
        &self,
        snapshot: &Snapshot,
        target: &Target<'_>,
        price: PriceVersion,
        dispatch: Dispatch,
    ) -> Result<(), String> {
        let detail = Self::detail(target, Usage::estimated());
        self.settle(
            snapshot,
            target,
            price,
            dispatch,
            Settling {
                closing: Closing::End(CallEnd::NotInvoked),
                detail,
                effects: Vec::new(),
            },
        )
        .await
    }

    /// When `key`'s deployment stops cooling down (epoch milliseconds); `None` when it is not
    /// cooling down. Reads the state without taking the probe right.
    async fn cooling_until(&self, key: &HealthKey) -> Result<Option<u64>, String> {
        let states = self
            .services
            .health
            .snapshot(std::slice::from_ref(key))
            .await
            .map_err(|error| format!("health state: {error}"))?;
        Ok(match states.first() {
            Some(HealthState::CoolingDown { until_ms }) => Some(*until_ms),
            _ => None,
        })
    }

    /// Takes the probe right; `false` when its cooldown still runs or another holds it.
    async fn take_right(&self, key: &HealthKey) -> Result<bool, String> {
        self.services
            .health
            .try_probe(key, PROBE_RIGHT_TTL)
            .await
            .map_err(|error| format!("probe right: {error}"))
    }

    /// One deployment: when its cooldown has ended, everything is prepared and the probe operation
    /// is open, the probe right is taken, the probe is sent and its result goes to the shared
    /// health state. Nothing is reported unless a probe was sent, so a failure before the right
    /// is taken holds nothing; if the right is lost to another, the operation settles as not
    /// invoked.
    async fn probe(
        &self,
        snapshot: &Snapshot,
        target: &Target<'_>,
        price: PriceVersion,
    ) -> Result<Looked, String> {
        let key = HealthKey {
            deployment: target.deployment.id,
            captured: None,
            org: target.deployment.owner_org,
        };
        if self.is_unsettled(target.deployment.id) {
            return Ok(Looked::Idle);
        }
        let Some(until_ms) = self.cooling_until(&key).await? else {
            return Ok(Looked::Idle);
        };
        let now_ms = u64::try_from(self.services.clock.now().as_millisecond()).unwrap_or(0);
        if now_ms < until_ms {
            return Ok(Looked::Idle);
        }
        let prepared = match self.prepare(snapshot, target, price).await {
            Ok(prepared) => prepared,
            Err(reason) => return Ok(Looked::Unprepared(reason)),
        };
        let dispatch = self.open(&prepared, target).await?;
        let held = match self.take_right(&key).await {
            Ok(held) => held,
            Err(reason) => {
                if let Err(settle) = self.abandon(snapshot, target, price, dispatch).await {
                    tracing::error!(event = EVENT, deployment = %target.deployment.id, reason = %settle);
                }
                return Err(reason);
            }
        };
        if !held {
            self.abandon(snapshot, target, price, dispatch).await?;
            return Ok(Looked::Idle);
        }
        self.record_circuit(target, "half_open").await;
        let ran = self
            .execute(snapshot, target, price, prepared, dispatch, None)
            .await;
        let cooldown_ms = target.settings.routing.cooldown.cooldown_ms.get();
        let result = match &ran.upstream {
            Ok(()) => ProbeResult::Succeeded,
            Err(error) => probe_result(error, cooldown_ms),
        };
        tracing::info!(
            event = "active_probe_result",
            deployment = %target.deployment.id,
            succeeded = matches!(result, ProbeResult::Succeeded),
            ledger_ok = ran.ledger.is_ok()
        );
        self.record(target, &ran, CheckSource::Probe, None).await;
        let report = HealthReport {
            key,
            delta: MinuteStats {
                requests: 0,
                failures: 0,
            },
            tokens: 0,
            failures: Vec::new(),
            probe: Some(result),
        };
        self.services
            .health
            .report(std::slice::from_ref(&report))
            .await
            .map_err(|error| format!("health report: {error}"))?;
        ran.ledger.map(|()| Looked::Probed)
    }
}

/// The group's timeouts, none longer than the probe may take.
fn probe_timeouts(group: Timeouts, longest: Duration) -> Timeouts {
    Timeouts {
        connect: group.connect.min(longest),
        ttft: group.ttft.min(longest),
        idle: group.idle.min(longest),
        total_non_stream: group.total_non_stream.min(longest),
    }
}

impl<B: BillingRepo, T: SystemTeamRepo> Job for ActiveProbe<B, T> {
    fn name(&self) -> JobName {
        ACTIVE_PROBE
    }

    fn schedule(&self) -> Schedule {
        Schedule::Every(PROBE_TICK)
    }

    fn admin_only(&self) -> bool {
        true
    }

    async fn run_once(&self, _lease: &LeaderLease) -> Result<(), JobError> {
        let snapshot = self.services.snapshot.load();
        let Some(price) = price_version(&snapshot) else {
            return Err(RunFailure::failed("no active price catalog").into_job_error(EVENT));
        };
        let now = self.services.clock.now();
        let due = self.due(targets(&snapshot), now);
        let mut failures = 0usize;
        for target in &due {
            match self.probe(&snapshot, target, price).await {
                Ok(Looked::Probed) => self.mark(target.group.id, now),
                Ok(Looked::Idle) => {}
                Ok(Looked::Unprepared(reason)) => {
                    self.mark(target.group.id, now);
                    tracing::warn!(
                        event = "active_probe_unprepared",
                        deployment = %target.deployment.id,
                        %reason
                    );
                }
                Err(reason) => {
                    failures += 1;
                    tracing::error!(event = EVENT, deployment = %target.deployment.id, %reason);
                }
            }
        }
        if failures == 0 {
            return Ok(());
        }
        let reason = format!("{failures} of {} probes could not be accounted", due.len());
        Err(RunFailure::failed(reason).into_job_error(EVENT))
    }
}

impl<B: BillingRepo, T: SystemTeamRepo> ActiveProbe<B, T> {
    /// Writes the health check row of a call this job made. Best effort: a failed write is a WARN
    /// and changes neither the probe result nor the breaker.
    async fn record(
        &self,
        target: &Target<'_>,
        ran: &Ran,
        source: CheckSource,
        checked_by: Option<String>,
    ) -> HealthCheckEntry {
        let (status, error_class, error_message) = match &ran.upstream {
            Ok(()) => (check_status(true), None, None),
            Err(error) => (
                check_status(false),
                Some(error.class.name().to_owned()),
                Some(match error.status {
                    Some(status) => {
                        format!("upstream error: {} (status {status})", error.class.name())
                    }
                    None => format!("upstream error: {}", error.class.name()),
                }),
            ),
        };
        let entry = HealthCheckEntry {
            deployment_id: target.deployment.id,
            model_group_id: Some(target.group.id),
            checked_at: self.services.clock.now(),
            source,
            status: status.to_owned(),
            latency_ms: Some(ran.latency_ms),
            error_class,
            error_message,
            checked_by,
            instance_id: Some(self.services.instance),
        };
        if let Some(log) = &self.log
            && let Err(error) = log.record(entry.clone()).await
        {
            tracing::warn!(%error, deployment = %target.deployment.id, "a health check row was not written");
        }
        entry
    }

    /// One real call against `deployment` now, outside the cooldown schedule: it takes no probe
    /// right and reports nothing to the breaker, so a manual check never changes routing. The
    /// call is billed like a probe, to the system team of the deployment's owner, and `audit`
    /// commits with that settlement. A check whose settlement failed keeps its health check row
    /// but has no audit row, and answers `Failed` (it was not accounted).
    pub async fn check_now(
        &self,
        deployment: DeploymentId,
        audit: AuditEntry,
    ) -> Result<HealthCheckEntry, ManualCheckError> {
        let requested_by = audit.actor_id.clone();
        let snapshot = self.services.snapshot.load();
        let price = price_version(&snapshot)
            .ok_or_else(|| ManualCheckError::Unprepared("no active price catalog".to_owned()))?;
        let target = targets(&snapshot)
            .into_iter()
            .find(|t| t.deployment.id == deployment && t.group.kind == ModelGroupKind::Exact)
            .ok_or(ManualCheckError::NotFound)?;
        let prepared = self
            .prepare(&snapshot, &target, price)
            .await
            .map_err(ManualCheckError::Unprepared)?;
        let dispatch = self
            .open(&prepared, &target)
            .await
            .map_err(ManualCheckError::Failed)?;
        let ran = self
            .execute(&snapshot, &target, price, prepared, dispatch, Some(audit))
            .await;
        let entry = self
            .record(&target, &ran, CheckSource::Manual, Some(requested_by))
            .await;
        if let Err(reason) = ran.ledger {
            tracing::error!(event = EVENT, deployment = %deployment, %reason, "a manual check was not settled");
            return Err(ManualCheckError::Failed(reason));
        }
        Ok(entry)
    }
}

impl<B: BillingRepo, T: SystemTeamRepo> DeploymentProbe for ActiveProbe<B, T> {
    fn check(
        &self,
        deployment: DeploymentId,
        audit: AuditEntry,
    ) -> futures_util::future::BoxFuture<'_, Result<HealthCheckEntry, ManualCheckError>> {
        Box::pin(self.check_now(deployment, audit))
    }
}

impl<B: BillingRepo, T: SystemTeamRepo> ActiveProbe<B, T> {
    /// Writes a `circuit` row for a breaker transition this job performed (best effort).
    async fn record_circuit(&self, target: &Target<'_>, status: &str) {
        let Some(log) = &self.log else {
            return;
        };
        let entry = HealthCheckEntry {
            deployment_id: target.deployment.id,
            model_group_id: Some(target.group.id),
            checked_at: self.services.clock.now(),
            source: CheckSource::Circuit,
            status: status.to_owned(),
            latency_ms: None,
            error_class: None,
            error_message: None,
            checked_by: None,
            instance_id: Some(self.services.instance),
        };
        if let Err(error) = log.record(entry).await {
            tracing::warn!(%error, deployment = %target.deployment.id, "a circuit transition row was not written");
        }
    }
}
