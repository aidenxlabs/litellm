//! The tool call pipeline (design §8.10.8, §8.10.16): name decoding and the filter chain,
//! admission, the guardrail steps, the upstream credential, the upstream call and settlement.
//! Upstream errors and guardrail refusals come back as an `isError` result the model can read,
//! protocol level failures as [`McpCallError`]. Tool arguments and results are never logged and
//! never enter a span.

use std::sync::Arc;

use futures_util::future::BoxFuture;
use jiff::Timestamp;
use litellm_domain::admission::end_user::RequestIdentities;
use litellm_domain::billing::{
    BillingEvent, ChargePolicy, OperationRole, SettlementBasis, SettlementContract, Slot,
    UsageOrigin,
};
use litellm_domain::cost::apply::CostBreakdown;
use litellm_domain::cost::bound::UpperBound;
use litellm_domain::cost::version::PriceVersion;
use litellm_domain::ids::{EventId, McpServerId, McpToolId, OperationId, RequestId};
use litellm_domain::mcp::auth::UpstreamAuth;
use litellm_domain::mcp::filter::{ParamViolation, check_params};
use litellm_domain::mcp::outcome::ServerOutcome;
use litellm_domain::mcp::price::price_for;
use litellm_domain::mcp::session::RouteScope;
use litellm_domain::money::Money;
use litellm_domain::request_log::{PluginStop, RouteFamily, Surface};
use litellm_domain::resource::ResourceRef;
use litellm_domain::router::UpstreamErrorClass;
use litellm_domain::usage::detail::UsageDetail;
use litellm_domain::usage::event::{ErrorClass, TraceRef, UsageEvent, UsageEventStatus};
use litellm_ports::billing::{BillingRepo, EventMeta, OperationKey, SettleItem};
use litellm_ports::clock::{Clock, IdGen};
use litellm_ports::config::McpServerRow;
use litellm_ports::end_users::EndUserRepo;
use litellm_ports::limits::{ConcurrencyLimiter, RateLimiter};
pub use litellm_ports::mcp::ToolResume;
use litellm_ports::mcp::{
    CallContext, ConnectError, CredentialSource, McpCatalogRepo, ToolUsageEmitter, UpstreamClient,
    UpstreamConnector, UpstreamError,
};
use litellm_ports::mcp_catalog::ToolPolicy;
use litellm_ports::secrets::SubkeySource;
use litellm_ports::telemetry::{
    MCP_FAULT_CREDENTIAL_REJECTED, MCP_FAULT_RUNNER_UNAVAILABLE, MCP_ORG_PRIVATE, McpMetrics,
    NoopMcpMetrics,
};
use moka::future::Cache;
use serde_json::{Map, Value, json};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;
use tracing::Instrument;
use url::Url;

use super::catalog::{AccessIssue, CatalogCredentials, CatalogService, ResolveError, ResolvedTool};
use super::{
    DuringVerdict, FrozenMcpHooks, HookCall, HookGuardrails, HookRefusal, McpCallHooks,
    McpPrincipal, PostVerdict, PreVerdict,
};
use crate::admission::{
    AdmissionFailure, AdmissionService, AdmissionShape, PlannedOp, Ticket, ToolCallPlan,
};
use crate::config::SnapshotHandle;
use crate::inference::settle_with_retries;
use crate::jobs::async_jobs::current_price_version;

const TOOL_ID_CAPACITY: u64 = 10_000;
/// Retries of an unconfirmed settlement of a call that dispatched nothing (a free or refused
/// call); a dispatched call retries until the ledger answers (`settle_with_retries`).
const SETTLE_RETRIES: u32 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallSource {
    JsonRpc,
    Rest,
    VirtualTool,
    Proxy,
    Bridge,
}

impl CallSource {
    fn name(self) -> &'static str {
        match self {
            CallSource::JsonRpc => "jsonrpc",
            CallSource::Rest => "rest",
            CallSource::VirtualTool => "virtual_tool",
            CallSource::Proxy => "proxy",
            CallSource::Bridge => "bridge",
        }
    }
}

/// The `_meta` of a downstream request that the pipeline acts on.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RequestMeta {
    pub trace: Option<TraceRef>,
    /// The `progressToken` the downstream client sent. Upstream progress is forwarded under it
    /// for a server that has a connection of its own for the call.
    pub progress_token: Option<Value>,
    /// The caller asked for diagnostics (`x-litellm-mcp-debug`) and holds `admin:read`; the
    /// transport decides that, the pipeline only honours it.
    pub debug: bool,
}

#[derive(Debug, Clone)]
pub struct ToolCallRequest {
    pub name: String,
    pub arguments: Map<String, Value>,
    pub meta: Option<RequestMeta>,
    pub source: CallSource,
    pub tags: Vec<String>,
    /// Resume fields of a 2026-07-28 continuation. Across the downstream seam (`McpFlows`) the
    /// `request_state` is the client's sealed token; the gateway opens it and the pipeline sees only
    /// the upstream's own state.
    pub resume: Option<ToolResume>,
    pub end_user: RequestIdentities,
    /// The id of the HTTP request that carries this one call, which its answer names: the call is
    /// logged and billed under it. A transport that carries many calls in a request leaves it
    /// empty, and the call gets an id of its own.
    pub request_id: Option<RequestId>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolUsage {
    pub server: McpServerId,
    pub tool: McpToolId,
    pub calls: u32,
    pub cost: Money,
}

/// The result handed back to the caller: the full `CallToolResult` (with `isError` set for an
/// error the model should see) and what the call cost.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolCallOutcome {
    pub content: Value,
    pub is_error: bool,
    pub usage: ToolUsage,
    /// The redacted diagnostics of a call that asked for them (design 8.10.18).
    pub diagnostics: Option<Value>,
    /// The guardrail stop that refused the call, recorded as the outcome of the call's own request
    /// log record (§8.20.6); a tool call inside a logged request leaves that request's outcome alone.
    pub stopped_by: Option<PluginStop>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum McpCallError {
    #[error("unknown tool")]
    UnknownTool,
    #[error("the tool name matches more than one server")]
    Ambiguous,
    #[error(transparent)]
    InvalidParams(#[from] ParamViolation),
    #[error("the server of the tool is unavailable")]
    ServerUnavailable(ServerOutcome),
    #[error(transparent)]
    Admission(#[from] AdmissionFailure),
    #[error("the caller has to authorize at the server of the tool")]
    Unauthorized {
        server: McpServerId,
        reauthorize: Reauthorize,
    },
    #[error("the caller has to set up a credential or variables for the server of the tool")]
    SetupRequired { server: McpServerId },
    #[error("the tool policy denies the call")]
    PolicyDenied,
    #[error("the tool policy requires an approval the gateway cannot collect")]
    ApprovalRequired,
    #[error("the tool policy is unavailable")]
    PolicyUnavailable,
    #[error("the call was cancelled")]
    Cancelled,
    #[error("internal error")]
    Internal,
}

/// Where the caller of a 401 `authorization_required` goes to authorize (design §8.10.19, ruling
/// 226).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reauthorize {
    /// The caller's own grant: the browser authorization starts at this URL.
    At(Url),
    /// A token the client brings (`oauth_delegate`, `oauth_passthrough`): the answer carries the
    /// gateway's protected resource metadata challenge, as the 401 of the connection does.
    Challenge,
    /// The credential resolution named no authorization link.
    Unstated,
}

/// The [`Reauthorize`] of a server with `auth`; `link` is the authorization link the credential
/// resolution gave.
fn reauthorize_of(auth: &UpstreamAuth, link: Option<Url>) -> Reauthorize {
    match (auth, link) {
        (UpstreamAuth::OauthDelegate { .. } | UpstreamAuth::OauthPassthrough, _) => {
            Reauthorize::Challenge
        }
        (_, Some(url)) => Reauthorize::At(url),
        (_, None) => Reauthorize::Unstated,
    }
}

/// How an error is shown on each downstream surface. This is the only place the mapping lives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ErrorMapping {
    pub http_status: u16,
    pub rpc_code: i64,
    pub kind: &'static str,
}

const RPC_INVALID_PARAMS: i64 = -32602;
const RPC_INTERNAL: i64 = -32603;
const RPC_UNAUTHORIZED: i64 = -32001;
const RPC_SETUP_REQUIRED: i64 = -32002;
const RPC_REFUSED: i64 = -32000;
const RPC_CANCELLED: i64 = -32800;

fn admission_status(failure: &AdmissionFailure) -> u16 {
    match failure {
        AdmissionFailure::RateLimited(_) => 429,
        AdmissionFailure::BudgetExceeded { .. } => 402,
        AdmissionFailure::ModelNotAllowed
        | AdmissionFailure::Blocked(_)
        | AdmissionFailure::Expired(_)
        | AdmissionFailure::Forbidden
        | AdmissionFailure::EndUserAutoCreateDisabled => 403,
        AdmissionFailure::TagNotAllowed { .. }
        | AdmissionFailure::EndUserRequired
        | AdmissionFailure::EndUserCapacityExceeded
        | AdmissionFailure::PtuShareExceeded(_)
        | AdmissionFailure::Unboundable(_)
        | AdmissionFailure::PreviousResponseNotFound
        | AdmissionFailure::PreviousResponseNotCompleted
        | AdmissionFailure::BatchInputChanged => 400,
        AdmissionFailure::BacklogBlocked(_)
        | AdmissionFailure::ConcurrencyUnavailable
        | AdmissionFailure::RateLimiterUnavailable
        | AdmissionFailure::PersistenceUnavailable
        | AdmissionFailure::NotReady
        | AdmissionFailure::Maintenance
        | AdmissionFailure::LeaseLost => 503,
        AdmissionFailure::InvalidPlan(_) => 500,
    }
}

impl McpCallError {
    pub fn mapping(&self) -> ErrorMapping {
        let (http_status, rpc_code, kind) = match self {
            McpCallError::UnknownTool => (404, RPC_INVALID_PARAMS, "unknown_tool"),
            McpCallError::Ambiguous => (400, RPC_INVALID_PARAMS, "ambiguous_tool"),
            McpCallError::InvalidParams(_) => (400, RPC_INVALID_PARAMS, "invalid_params"),
            McpCallError::ServerUnavailable(_) => (503, RPC_INTERNAL, "server_unavailable"),
            McpCallError::Admission(failure) => {
                let status = admission_status(failure);
                let rpc = if status == 503 || status == 500 {
                    RPC_INTERNAL
                } else {
                    RPC_REFUSED
                };
                return ErrorMapping {
                    http_status: status,
                    rpc_code: rpc,
                    kind: failure.code(),
                };
            }
            McpCallError::Unauthorized { .. } => (401, RPC_UNAUTHORIZED, "authorization_required"),
            McpCallError::SetupRequired { .. } => (412, RPC_SETUP_REQUIRED, "setup_required"),
            McpCallError::PolicyDenied => (403, RPC_REFUSED, "tool_denied"),
            McpCallError::ApprovalRequired => (403, RPC_REFUSED, "approval_required"),
            McpCallError::PolicyUnavailable => (503, RPC_INTERNAL, "policy_unavailable"),
            McpCallError::Cancelled => (499, RPC_CANCELLED, "cancelled"),
            McpCallError::Internal => (500, RPC_INTERNAL, "internal"),
        };
        ErrorMapping {
            http_status,
            rpc_code,
            kind,
        }
    }
}

struct Target {
    resolved: ResolvedTool,
    tool_id: McpToolId,
    /// The per-call price: the tool's row or its server's `*` row, an explicit 0.0 for a free tool
    /// (§8.10.16, ruling 108).
    price: Money,
    key: OperationKey,
    version: PriceVersion,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fate {
    NotSent,
    Sent,
    SentUnknown,
}

enum Race {
    Upstream(Result<Value, UpstreamError>),
    Aborted(HookRefusal),
    Cancelled,
    TimedOut,
}

enum Connected {
    Client(Arc<dyn UpstreamClient>),
    Failed(ConnectError),
    TimedOut,
    Cancelled,
}

struct Refused {
    text: String,
    error: Option<ErrorClass>,
}

/// `outcome`, refused by a guardrail as `stop`.
fn stopped(outcome: ToolCallOutcome, stop: PluginStop) -> ToolCallOutcome {
    ToolCallOutcome {
        stopped_by: Some(stop),
        ..outcome
    }
}

/// What follows the upstream refusing the credential of a call (design §8.10.19).
enum Rejection {
    /// The caller's own OAuth token was renewed: the call is tried once more with it.
    Retry(super::catalog::ServerAccess),
    /// The caller has to authorize at the server (again): 401 `authorization_required`.
    Unauthorized(Reauthorize),
    Refused(Refused),
}

fn auth_class() -> ErrorClass {
    ErrorClass::Upstream(UpstreamErrorClass::Auth)
}

/// Where a tool call reports an upstream fault that needs an operator (design §8.10.19, ruling
/// 209): a server's own credential the upstream refused, and a stdio server's sandbox runner that
/// cannot be reached. An assembly without it only logs and counts them.
pub trait UpstreamFaults: Send + Sync {
    fn credential_rejected<'a>(&'a self, row: &'a McpServerRow) -> BoxFuture<'a, ()>;

    fn runner_unavailable<'a>(&'a self, row: &'a McpServerRow) -> BoxFuture<'a, ()>;
}

fn error_result(text: &str) -> Value {
    json!({ "content": [{ "type": "text", "text": text }], "isError": true })
}

fn upstream_refusal(error: &UpstreamError) -> Refused {
    let (text, class) = match error {
        UpstreamError::Timeout => ("the upstream server timed out", UpstreamErrorClass::Timeout),
        UpstreamError::Unavailable => (
            "the upstream server is unavailable",
            UpstreamErrorClass::Connection,
        ),
        UpstreamError::AuthRejected | UpstreamError::InsufficientScope { .. } => (
            "the upstream server refused the credential",
            UpstreamErrorClass::Auth,
        ),
        UpstreamError::Cancelled
        | UpstreamError::SessionExpired
        | UpstreamError::Rpc { .. }
        | UpstreamError::Protocol(_) => (
            "the upstream server reported an error",
            UpstreamErrorClass::Server,
        ),
    };
    Refused {
        text: text.to_owned(),
        error: Some(ErrorClass::Upstream(class)),
    }
}

fn connect_refusal(error: &ConnectError) -> Refused {
    let (text, class) = match error {
        ConnectError::Timeout => ("the upstream server timed out", UpstreamErrorClass::Timeout),
        ConnectError::Unavailable | ConnectError::Blocked => (
            "the upstream server is unavailable",
            UpstreamErrorClass::Connection,
        ),
        ConnectError::RunnerUnavailable => (
            "the stdio runner is unavailable",
            UpstreamErrorClass::Connection,
        ),
        ConnectError::RunnerBusy { retry_after } => {
            return Refused {
                text: format!(
                    "the stdio runner is at its quota, retry after {} seconds",
                    retry_after.as_secs().max(1)
                ),
                error: Some(ErrorClass::Upstream(UpstreamErrorClass::RateLimited)),
            };
        }
        ConnectError::AuthRejected | ConnectError::InsufficientScope { .. } => (
            "the upstream server refused the credential",
            UpstreamErrorClass::Auth,
        ),
        ConnectError::Protocol(_) => (
            "the upstream server reported an error",
            UpstreamErrorClass::Server,
        ),
    };
    Refused {
        text: text.to_owned(),
        error: Some(ErrorClass::Upstream(class)),
    }
}

fn guardrail_refusal(refusal: &HookRefusal) -> Refused {
    Refused {
        text: format!("blocked by a guardrail: {}", refusal.reason),
        error: None,
    }
}

fn timeout_refusal() -> Refused {
    Refused {
        text: "the upstream server timed out".to_owned(),
        error: Some(ErrorClass::Upstream(UpstreamErrorClass::Timeout)),
    }
}

/// The deepest nesting of a tool's input schema, and of the arguments checked against it, that
/// argument validation accepts (design §8.10.8 step 6, E-P7T20-6; §8.10.11); a scalar leaf counts
/// as a level. A deeper document is refused before it is compiled or walked.
pub const MAX_ARGUMENT_SCHEMA_DEPTH: usize = 32;
/// The most values a tool's input schema, or the arguments checked against it, may hold.
pub const MAX_ARGUMENT_NODES: usize = 10_000;

/// Why tool arguments were refused before anything was sent upstream.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ArgumentError {
    #[error("the arguments are nested deeper than {MAX_ARGUMENT_SCHEMA_DEPTH} levels")]
    TooDeep,
    #[error("the arguments hold more than {MAX_ARGUMENT_NODES} values")]
    TooManyNodes,
    #[error("the tool schema is too deep, too large or cannot be compiled offline")]
    SchemaRefused,
    #[error("the arguments do not match the tool schema")]
    SchemaMismatch,
}

/// Depth and node count of `value` against [`MAX_ARGUMENT_SCHEMA_DEPTH`] and
/// [`MAX_ARGUMENT_NODES`], walked without recursion so a hostile document cannot exhaust the stack.
fn within_limits(value: &Value) -> Result<(), ArgumentError> {
    let mut pending = vec![(value, 1_usize)];
    let mut nodes = 0_usize;
    while let Some((node, depth)) = pending.pop() {
        nodes += 1;
        if nodes > MAX_ARGUMENT_NODES {
            return Err(ArgumentError::TooManyNodes);
        }
        if depth > MAX_ARGUMENT_SCHEMA_DEPTH {
            return Err(ArgumentError::TooDeep);
        }
        match node {
            Value::Object(map) => pending.extend(map.values().map(|inner| (inner, depth + 1))),
            Value::Array(items) => pending.extend(items.iter().map(|inner| (inner, depth + 1))),
            _ => {}
        }
    }
    Ok(())
}

/// The one validation of tool arguments against a tool's input schema, for the pipeline's check
/// of rewritten arguments and for the virtual tools (`mcp_tool_call`, `call_tool` and the
/// registry searches). The schema is held to the depth and node limits before it is compiled, the
/// arguments before they are walked; the validator is offline, so a remote or file `$ref` is never
/// fetched and fails to compile. Every failure refuses: nothing is sent upstream.
pub fn check_arguments(
    schema: &Value,
    arguments: &Map<String, Value>,
) -> Result<(), ArgumentError> {
    within_limits(schema).map_err(|_| ArgumentError::SchemaRefused)?;
    let document = Value::Object(arguments.clone());
    within_limits(&document)?;
    let validator = jsonschema::options()
        .offline()
        .build(schema)
        .map_err(|_| ArgumentError::SchemaRefused)?;
    if validator.is_valid(&document) {
        Ok(())
    } else {
        Err(ArgumentError::SchemaMismatch)
    }
}

fn needs_authorization(auth: &UpstreamAuth) -> bool {
    matches!(
        auth,
        UpstreamAuth::Oauth2AuthorizationCode { .. }
            | UpstreamAuth::Oauth2TokenExchange { .. }
            | UpstreamAuth::Oauth2IdJag { .. }
            | UpstreamAuth::OauthDelegate { .. }
            | UpstreamAuth::OauthPassthrough
    )
}

/// A failed connect is tried once more only when the administrator turned `retry_read_only` on
/// for the server, the upstream declared the tool read only, and the failure left no request in
/// flight (the server was unreachable). A timeout has used the call's budget; a refused
/// credential or a blocked destination would fail again.
fn retries_connect(
    row: &McpServerRow,
    tool: &litellm_domain::mcp::filter::ListedTool,
    connected: &Connected,
) -> bool {
    row.features.retry_read_only
        && tool.read_only
        && matches!(
            connected,
            Connected::Failed(ConnectError::Unavailable | ConnectError::RunnerUnavailable)
        )
}

fn is_error_result(result: &Value) -> bool {
    result.get("isError").and_then(Value::as_bool) == Some(true)
}

/// Tells the request log what the hooks know of the guardrails of this call: bodies are stored
/// only when resolution completed and none applies; a bound or unresolved set stores nothing
/// (the MCP hooks hand over no masked version of a body).
fn note_hook_guardrails(hooks: &dyn FrozenMcpHooks) {
    let knowledge = hooks.guardrails();
    crate::request_log::RequestLogContext::with_current(|log| match knowledge {
        HookGuardrails::None => log.set_guardrails_free(),
        HookGuardrails::Bound => log.set_guardrails_bound(),
        HookGuardrails::Unknown => {}
    });
}

/// The request log record of one tool call, ended when the call is: a call dropped before it
/// ended (the client left) is recorded as cancelled.
struct ToolCallLog {
    context: Arc<crate::request_log::RequestLogContext>,
    request_id: RequestId,
    finished: bool,
}

impl ToolCallLog {
    fn context(&self) -> Arc<crate::request_log::RequestLogContext> {
        Arc::clone(&self.context)
    }

    fn end(&mut self, status: u16, at: Timestamp, cancelled: bool) {
        self.finished = true;
        self.context.end_response(crate::request_log::ResponseEnd {
            request_id: Some(self.request_id),
            http_status: status,
            ended_at: at,
            cancelled_by_client: cancelled,
            ttft_ms: None,
        });
    }

    /// What the call came to: the status and error code its failure maps to or, for a result the
    /// model reads, the body.
    fn finish(mut self, result: &Result<ToolCallOutcome, McpCallError>, at: Timestamp) {
        let status = match result {
            Ok(outcome) if !outcome.is_error => {
                if let Ok(bytes) = serde_json::to_vec(&outcome.content) {
                    self.context
                        .set_bodies(None, Some(bytes::Bytes::from(bytes)));
                }
                200
            }
            Ok(outcome) => {
                // A call that was never sent was refused by the gateway; one that was sent and
                // failed is the upstream's.
                let (status, code) = if outcome.usage.calls == 0 {
                    (403, "tool_refused")
                } else {
                    (502, "upstream_tool_error")
                };
                self.context
                    .set_error(code, "the tool call returned an error result");
                if let Some(stop) = outcome.stopped_by {
                    self.context.set_plugin_stop(stop);
                }
                status
            }
            Err(error) => {
                let mapping = error.mapping();
                self.context.set_error(mapping.kind, &error.to_string());
                mapping.http_status
            }
        };
        self.end(status, at, false);
    }
}

impl Drop for ToolCallLog {
    fn drop(&mut self) {
        if !self.finished {
            self.end(499, Timestamp::now(), true);
        }
    }
}

/// The `server` metric label of a server: a global server's name, and one constant for every
/// organization-private server, whose name is tenant text.
pub fn metric_server_label(def: &litellm_domain::mcp::server::McpServerDef) -> &str {
    match def.owner_org {
        Some(_) => MCP_ORG_PRIVATE,
        None => def.name.as_str(),
    }
}

/// The `tool` metric label of a resolved tool: the upstream name of a global server's tool, and
/// the same constant as the server label for an organization-private server's tool.
fn metric_tool_label(resolved: &ResolvedTool) -> &str {
    match resolved.row.def.owner_org {
        Some(_) => MCP_ORG_PRIVATE,
        None => resolved.tool.original_name.as_str(),
    }
}

fn outcome_label(fate: Fate, error: Option<ErrorClass>) -> &'static str {
    match (error, fate) {
        (Some(ErrorClass::Cancelled), _) => "cancelled",
        (Some(ErrorClass::Upstream(UpstreamErrorClass::Timeout)), _) => "timeout",
        (Some(ErrorClass::Upstream(_)), _) => "error",
        (None, Fate::NotSent) => "refused",
        (None, Fate::Sent | Fate::SentUnknown) => "ok",
    }
}

/// `00-<trace id>-<span id>-01` of the trace context a downstream request carried in `_meta`.
fn traceparent_of(trace: &TraceRef) -> String {
    format!(
        "00-{}-{}-01",
        hex::encode(trace.trace_id),
        hex::encode(trace.span_id)
    )
}

const MASK: &str = "[redacted]";
const DEBUG_BODY_PREFIX: usize = 256;

/// `text` without any known secret value and without URL userinfo.
pub fn redact_diagnostic(text: &str, secrets: &[String]) -> String {
    let mut out = text.to_owned();
    for secret in secrets.iter().filter(|s| !s.is_empty()) {
        out = out.replace(secret.as_str(), MASK);
    }
    strip_userinfo(&out)
}

fn strip_userinfo(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find("://") {
        let (head, tail) = rest.split_at(at + 3);
        out.push_str(head);
        let end = tail
            .find(|c: char| c == '/' || c.is_whitespace() || c == '"' || c == '\'')
            .unwrap_or(tail.len());
        let (authority, remainder) = tail.split_at(end);
        out.push_str(
            authority
                .rsplit_once('@')
                .map_or(authority, |(_, host)| host),
        );
        rest = remainder;
    }
    out.push_str(rest);
    out
}

/// What a call that asked for diagnostics learned on its way (design 8.10.18): where the
/// credential came from and how the upstream answered. It holds no secret, and the one text it
/// takes from upstream is cut to a prefix and redacted.
struct DebugTrace {
    enabled: bool,
    secrets: Vec<String>,
    server: String,
    credential: &'static str,
    upstream: String,
    connects: u32,
}

impl DebugTrace {
    fn new(
        req: &ToolCallRequest,
        row: &McpServerRow,
        access: &super::catalog::ServerAccess,
    ) -> DebugTrace {
        let enabled = req.meta.as_ref().is_some_and(|meta| meta.debug);
        let mut secrets = Vec::new();
        if enabled {
            for (_, value) in access.credential.headers.iter() {
                let value = value.expose();
                secrets.push(value.to_owned());
                if let Some((_, token)) = value.split_once(' ') {
                    secrets.push(token.to_owned());
                }
            }
        }
        DebugTrace {
            enabled,
            secrets,
            server: metric_server_label(&row.def).to_owned(),
            credential: access.credential.kind.name(),
            upstream: "not_reached".to_owned(),
            connects: 0,
        }
    }

    fn upstream_said(&mut self, state: &str, detail: Option<String>) {
        if !self.enabled {
            return;
        }
        let mut text = state.to_owned();
        if let Some(detail) = detail {
            let prefix: String = detail.chars().take(DEBUG_BODY_PREFIX).collect();
            text.push_str(": ");
            text.push_str(&redact_diagnostic(&prefix, &self.secrets));
        }
        self.upstream = text;
    }

    fn finish(&self) -> Option<Value> {
        self.enabled.then(|| {
            json!({
                "server": self.server,
                "credential_source": self.credential,
                "upstream": self.upstream,
                "connect_attempts": self.connects,
            })
        })
    }
}

/// Reports the time a call spent with its upstream when the call ends, however it ends.
struct UpstreamTimer {
    metrics: Arc<dyn McpMetrics>,
    server: String,
    started: Instant,
}

impl Drop for UpstreamTimer {
    fn drop(&mut self) {
        self.metrics
            .upstream_latency(&self.server, self.started.elapsed());
    }
}

pub struct ToolCallPipeline<K, C, H, R, B, L, E, Ck, G, U>
where
    B: BillingRepo + Clone + 'static,
    L: RateLimiter + ConcurrencyLimiter + 'static,
    E: EndUserRepo,
    Ck: Clock,
    G: IdGen,
{
    catalog: Arc<CatalogService<K, C, H, R>>,
    admission: Arc<AdmissionService<B, L, E, Ck, G>>,
    connector: Arc<dyn UpstreamConnector>,
    emitter: U,
    snapshot: SnapshotHandle,
    clock: Arc<dyn Clock>,
    ids: Arc<dyn IdGen>,
    tool_ids: Cache<(McpServerId, String), McpToolId>,
    request_log: Option<Arc<crate::request_log::RequestLogHook>>,
    metrics: Arc<dyn McpMetrics>,
    hosts: Option<Arc<dyn super::features::ServerRequestHosts>>,
    faults: Option<Arc<dyn UpstreamFaults>>,
}

impl<K, C, H, R, B, L, E, Ck, G, U> std::fmt::Debug
    for ToolCallPipeline<K, C, H, R, B, L, E, Ck, G, U>
where
    B: BillingRepo + Clone + 'static,
    L: RateLimiter + ConcurrencyLimiter + 'static,
    E: EndUserRepo,
    Ck: Clock,
    G: IdGen,
{
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ToolCallPipeline(..)")
    }
}

impl<K, C, H, R, B, L, E, Ck, G, U> ToolCallPipeline<K, C, H, R, B, L, E, Ck, G, U>
where
    K: SubkeySource,
    C: CatalogCredentials,
    H: McpCallHooks,
    R: McpCatalogRepo,
    B: BillingRepo + Clone + 'static,
    L: RateLimiter + ConcurrencyLimiter + 'static,
    E: EndUserRepo,
    Ck: Clock,
    G: IdGen,
    U: ToolUsageEmitter,
{
    #[allow(
        clippy::too_many_arguments,
        reason = "one constructor wires the pipeline once"
    )]
    pub fn new(
        catalog: Arc<CatalogService<K, C, H, R>>,
        admission: Arc<AdmissionService<B, L, E, Ck, G>>,
        connector: Arc<dyn UpstreamConnector>,
        emitter: U,
        snapshot: SnapshotHandle,
        clock: Arc<dyn Clock>,
        ids: Arc<dyn IdGen>,
    ) -> Self {
        Self {
            catalog,
            admission,
            connector,
            emitter,
            snapshot,
            clock,
            ids,
            tool_ids: Cache::new(TOOL_ID_CAPACITY),
            request_log: None,
            metrics: Arc::new(NoopMcpMetrics),
            hosts: None,
            faults: None,
        }
    }

    /// Writes one request log record per tool call that no request log context already covers.
    #[must_use]
    pub fn with_request_log(mut self, hook: Arc<crate::request_log::RequestLogHook>) -> Self {
        self.request_log = Some(hook);
        self
    }

    /// Reports tool calls and upstream latency to `metrics` (the assembly without it discards
    /// them).
    pub fn with_metrics(mut self, metrics: Arc<dyn McpMetrics>) -> Self {
        self.metrics = metrics;
        self
    }

    /// Reports the upstream faults of tool calls that need an operator to `faults` (design
    /// §8.10.19).
    #[must_use]
    pub fn with_faults(mut self, faults: Arc<dyn UpstreamFaults>) -> Self {
        self.faults = Some(faults);
        self
    }

    /// Lets servers that may ask for sampling or elicitation do so: such a server gets a connection
    /// of its own for each call, answered by a handler built by `hosts` for that call.
    pub fn with_server_requests(
        mut self,
        hosts: Arc<dyn super::features::ServerRequestHosts>,
    ) -> Self {
        self.hosts = Some(hosts);
        self
    }

    pub async fn call(
        &self,
        p: &McpPrincipal,
        scope: &RouteScope,
        req: ToolCallRequest,
        cancel: CancellationToken,
    ) -> Result<ToolCallOutcome, McpCallError> {
        let span = tracing::info_span!(
            "mcp.request",
            method = "tools/call",
            scope = scope.kind(),
            source = req.source.name(),
            traceparent = tracing::field::Empty,
        );
        if let Some(trace) = req.meta.as_ref().and_then(|meta| meta.trace) {
            span.record("traceparent", traceparent_of(&trace).as_str());
        }
        let request_id = req
            .request_id
            .unwrap_or_else(|| RequestId::from_ulid(self.ids.ulid()));
        let work = self
            .call_in_scope(p, scope, req, cancel, request_id)
            .instrument(span);
        let Some(log) = self.tool_log(p, request_id) else {
            return work.await;
        };
        let result = log.context().scope(work).await;
        log.finish(&result, self.clock.now());
        result
    }

    /// The request log record of this tool call, unless the call is part of the record of the
    /// request around it (a tool of a chat). A caller without a client address is recorded with the
    /// address left empty.
    /// One call is one record whatever carried it: a batch of calls writes one each, and the other
    /// methods of the protocol write none.
    fn tool_log(&self, p: &McpPrincipal, request_id: RequestId) -> Option<ToolCallLog> {
        let hook = self.request_log.as_ref()?;
        if crate::request_log::RequestLogContext::current().is_some_and(|log| log.covers_tools()) {
            return None;
        }
        let user_agent = p
            .headers
            .get(http::header::USER_AGENT)
            .and_then(|value| value.to_str().ok());
        let context = hook.begin(
            p.client_ip,
            user_agent,
            Surface::Mcp,
            RouteFamily::new("mcp")?,
        );
        Some(ToolCallLog {
            context,
            request_id,
            finished: false,
        })
    }

    async fn call_in_scope(
        &self,
        p: &McpPrincipal,
        scope: &RouteScope,
        req: ToolCallRequest,
        cancel: CancellationToken,
        request_id: RequestId,
    ) -> Result<ToolCallOutcome, McpCallError> {
        crate::request_log::RequestLogContext::with_current(|log| {
            log.set_principal(&p.principal);
            if log.wants_bodies()
                && let Ok(arguments) = serde_json::to_vec(&req.arguments)
            {
                log.set_early_request(bytes::Bytes::from(arguments));
            }
        });
        let target = self.target(p, scope, &req, request_id).await?;
        // Named before the policy runs, so a call the policy refuses is recorded with its tool.
        crate::request_log::RequestLogContext::with_current(|log| {
            log.set_tool(target.resolved.server, &target.resolved.tool.original_name);
        });
        self.enforce_policy(p, &target)?;
        let hooks = self.catalog.hooks().freeze(p, target.resolved.server);
        let ticket = self
            .admission
            .admit_tool(
                &p.principal,
                AdmissionShape::TOOL_CALL_BILLED,
                self.plan(&target, &req),
            )
            .await?;
        self.run(p, &target, hooks.as_ref(), req, cancel, ticket)
            .await
    }

    async fn target(
        &self,
        p: &McpPrincipal,
        scope: &RouteScope,
        req: &ToolCallRequest,
        request_id: RequestId,
    ) -> Result<Target, McpCallError> {
        let resolved = self
            .catalog
            .resolve_tool(p, scope, &req.name)
            .await
            .map_err(|error| match error {
                ResolveError::UnknownTool => McpCallError::UnknownTool,
                ResolveError::Ambiguous => McpCallError::Ambiguous,
                ResolveError::Unavailable(ServerOutcome::AuthRequired) => {
                    self.credential_gap(p, scope, &req.name)
                }
                ResolveError::Authorize { server, link } => McpCallError::Unauthorized {
                    server,
                    reauthorize: Reauthorize::At(link),
                },
                ResolveError::Unavailable(outcome) => McpCallError::ServerUnavailable(outcome),
            })?;
        let original = &resolved.tool.original_name;
        if let Some(allowed) = resolved.row.filter.allowed_params.get(original) {
            check_params(allowed, &Value::Object(req.arguments.clone()))?;
        }
        let tool_id = self.tool_id(resolved.server, original).await?;
        let snapshot = self.snapshot.load();
        let version = current_price_version(&snapshot)
            .map_err(|_| McpCallError::Admission(AdmissionFailure::NotReady))?;
        let prices = match resolved.row.def.owner_org {
            Some(org) => snapshot
                .orgs
                .get(&org)
                .map(|config| config.mcp.prices.as_slice()),
            None => Some(snapshot.global.mcp.prices.as_slice()),
        }
        .unwrap_or_default();
        // A tool its server prices with no row, not even the server's `*` default, is refused
        // before anything is admitted or sent (user ruling 71, coordinator ruling 108).
        let price = price_for(prices, resolved.server, original).map_err(|reason| {
            tracing::warn!(server = %resolved.server, tool = %tool_id, "mcp_tool_price_missing");
            crate::request_log::RequestLogContext::with_current(|log| {
                log.set_tool(resolved.server, original);
            });
            McpCallError::Admission(AdmissionFailure::Unboundable(reason))
        })?;
        Ok(Target {
            resolved,
            tool_id,
            price,
            key: OperationKey {
                request_id,
                attempt_index: 0,
                part_index: 0,
                slot: Slot::PRIMARY,
            },
            version,
        })
    }

    /// The tool policy of the call (design §8.11.5): a key override, else the team override, else
    /// the tool's own policy; a tool with no policy row is allowed. `require_approval` is refused
    /// because a direct MCP call has no approval channel (a client approves before it calls), and an
    /// unreadable policy refuses the call: nothing is sent upstream and nothing is admitted.
    fn enforce_policy(&self, p: &McpPrincipal, target: &Target) -> Result<(), McpCallError> {
        let snapshot = self.snapshot.load();
        let policy = super::catalog::tool_policy(
            &snapshot,
            target.resolved.row.def.owner_org,
            target.resolved.server,
            &target.resolved.tool.original_name,
            &p.principal,
        )
        .map_err(|_| {
            tracing::error!(tool = %target.tool_id, "mcp_tool_policy_unavailable");
            McpCallError::PolicyUnavailable
        })?;
        match policy {
            None | Some(ToolPolicy::Allow) => Ok(()),
            Some(ToolPolicy::Deny) => {
                tracing::warn!(tool = %target.tool_id, "mcp_tool_denied_by_policy");
                Err(McpCallError::PolicyDenied)
            }
            Some(ToolPolicy::RequireApproval) => {
                tracing::warn!(tool = %target.tool_id, "mcp_tool_requires_approval");
                Err(McpCallError::ApprovalRequired)
            }
        }
    }

    async fn tool_id(&self, server: McpServerId, name: &str) -> Result<McpToolId, McpCallError> {
        self.tool_ids
            .try_get_with((server, name.to_owned()), async {
                match self.catalog.tool_id(server, name).await {
                    Ok(Some(id)) => Ok(id),
                    Ok(None) => {
                        tracing::error!(%server, "mcp_tool_identity_missing");
                        Err(McpCallError::Internal)
                    }
                    Err(error) => {
                        tracing::error!(%error, %server, "mcp_tool_identity_lookup_failed");
                        Err(McpCallError::Internal)
                    }
                }
            })
            .await
            .map_err(|error| (*error).clone())
    }

    fn plan(&self, target: &Target, req: &ToolCallRequest) -> ToolCallPlan {
        ToolCallPlan {
            server: target.resolved.server,
            tool: target.tool_id,
            tags: req.tags.clone(),
            end_user: req.end_user.clone(),
            price: target.price,
            ops: vec![PlannedOp {
                key: target.key,
                role: OperationRole::Primary,
                parent: None,
                origin: UsageOrigin::User,
                resource: ResourceRef::McpTool(target.tool_id),
                contract: SettlementContract::PriceContract,
                charge: ChargePolicy::Billable,
                bound: UpperBound {
                    amount: target.price,
                    units: Default::default(),
                    price_version: target.version,
                },
                // A tool's price is a flat contract: no cost adjustment applies to it.
                priced_at: jiff::Timestamp::now(),
            }],
        }
    }

    async fn run(
        &self,
        p: &McpPrincipal,
        target: &Target,
        hooks: &dyn FrozenMcpHooks,
        req: ToolCallRequest,
        cancel: CancellationToken,
        ticket: Ticket,
    ) -> Result<ToolCallOutcome, McpCallError> {
        let original = target.resolved.tool.original_name.as_str();
        let server = target.resolved.server;
        let verdict = hooks
            .pre_call(&HookCall {
                server,
                tool: original,
                arguments: &req.arguments,
            })
            .await;
        note_hook_guardrails(hooks);
        let arguments = match verdict {
            PreVerdict::Proceed => req.arguments.clone(),
            PreVerdict::Rewrite(rewritten) => match self.revalidate(target, &rewritten) {
                Ok(()) => rewritten,
                Err(refused) => {
                    return Ok(self
                        .refuse(p, target, &req, ticket, Fate::NotSent, refused)
                        .await);
                }
            },
            PreVerdict::Reject(refusal) => {
                let refused = guardrail_refusal(&refusal);
                let outcome = self
                    .refuse(p, target, &req, ticket, Fate::NotSent, refused)
                    .await;
                return Ok(stopped(outcome, PluginStop::of(true, refusal.blocked)));
            }
        };
        let access = match self.catalog.access(p, &target.resolved.row).await {
            Ok(access) => access,
            Err(issue) => {
                self.conclude(p, target, &req, ticket, Fate::NotSent, None)
                    .await;
                return Err(self.access_error(target, issue));
            }
        };
        self.dispatch(p, target, hooks, req, arguments, access, cancel, ticket)
            .await
    }

    fn revalidate(&self, target: &Target, arguments: &Map<String, Value>) -> Result<(), Refused> {
        let original = &target.resolved.tool.original_name;
        let violates_params = target
            .resolved
            .row
            .filter
            .allowed_params
            .get(original)
            .is_some_and(|allowed| {
                check_params(allowed, &Value::Object(arguments.clone())).is_err()
            });
        if violates_params
            || check_arguments(&target.resolved.tool.input_schema, arguments).is_err()
        {
            return Err(Refused {
                text: "the arguments a guardrail produced are not valid for this tool".to_owned(),
                error: None,
            });
        }
        Ok(())
    }

    fn credential_gap(&self, p: &McpPrincipal, scope: &RouteScope, name: &str) -> McpCallError {
        match self.catalog.resolve(p, scope, name) {
            Ok(resolved) if needs_authorization(&resolved.def.auth) => McpCallError::Unauthorized {
                server: resolved.server,
                reauthorize: reauthorize_of(&resolved.def.auth, None),
            },
            Ok(resolved) => McpCallError::SetupRequired {
                server: resolved.server,
            },
            Err(_) => McpCallError::UnknownTool,
        }
    }

    fn access_error(&self, target: &Target, issue: AccessIssue) -> McpCallError {
        let server = target.resolved.server;
        let auth = &target.resolved.row.def.auth;
        match issue {
            AccessIssue::Authorize(url) => McpCallError::Unauthorized {
                server,
                reauthorize: reauthorize_of(auth, Some(url)),
            },
            AccessIssue::AuthRequired if needs_authorization(auth) => McpCallError::Unauthorized {
                server,
                reauthorize: reauthorize_of(auth, None),
            },
            AccessIssue::AuthRequired => McpCallError::SetupRequired { server },
            AccessIssue::Internal => McpCallError::Internal,
        }
    }

    /// The handler of a call whose server may ask for sampling or elicitation, with the ledger
    /// request id of the call, or `None` for a server that asks nothing (it keeps the pool).
    fn server_requests(
        &self,
        p: &McpPrincipal,
        target: &Target,
        cancel: &CancellationToken,
        progress: Option<Arc<super::features::ProgressMap>>,
    ) -> Option<litellm_ports::mcp::ServerRequests> {
        let row = &target.resolved.row;
        let features = &row.features;
        if !(features.allow_sampling || features.allow_elicitation) {
            return None;
        }
        let hosts = self.hosts.as_ref()?;
        let handler = hosts.handler(super::features::UpstreamCall {
            principal: p.clone(),
            features: features.clone(),
            parent: target.key.request_id,
            cancel: cancel.clone(),
            deadline: std::time::Instant::now() + row.timeout,
            progress,
        });
        Some(litellm_ports::mcp::ServerRequests {
            ledger_request: target.key.request_id,
            capabilities: litellm_ports::mcp::ServerRequestCaps {
                sampling: features.allow_sampling,
                elicitation: features.allow_elicitation,
                roots: false,
            },
            handler,
        })
    }

    /// One attempt to open the upstream connection, bounded by the call's deadline and its
    /// cancellation.
    async fn connect(
        &self,
        row: &McpServerRow,
        access: &super::catalog::ServerAccess,
        ctx: &CallContext,
        deadline: Instant,
        cancel: &CancellationToken,
        trace: &mut DebugTrace,
    ) -> Connected {
        trace.connects += 1;
        tokio::select! {
            biased;
            () = cancel.cancelled() => Connected::Cancelled,
            result = tokio::time::timeout_at(
                deadline,
                self.connector.connect(&row.def, &access.credential, None, ctx),
            ) => match result {
                Ok(Ok(client)) => Connected::Client(client),
                Ok(Err(error)) => Connected::Failed(error),
                Err(_) => Connected::TimedOut,
            },
        }
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "the dispatch phase needs everything the earlier steps produced"
    )]
    async fn dispatch(
        &self,
        p: &McpPrincipal,
        target: &Target,
        hooks: &dyn FrozenMcpHooks,
        req: ToolCallRequest,
        arguments: Map<String, Value>,
        access: super::catalog::ServerAccess,
        cancel: CancellationToken,
        ticket: Ticket,
    ) -> Result<ToolCallOutcome, McpCallError> {
        let _timer = UpstreamTimer {
            metrics: Arc::clone(&self.metrics),
            server: metric_server_label(&target.resolved.row.def).to_owned(),
            started: Instant::now(),
        };
        let mut trace = DebugTrace::new(&req, &target.resolved.row, &access);
        let mut result = self
            .dispatch_upstream(
                p, target, hooks, req, arguments, access, cancel, ticket, &mut trace,
            )
            .await;
        if let Ok(outcome) = &mut result {
            outcome.diagnostics = trace.finish();
        }
        result
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "the dispatch phase needs everything the earlier steps produced"
    )]
    async fn dispatch_upstream(
        &self,
        p: &McpPrincipal,
        target: &Target,
        hooks: &dyn FrozenMcpHooks,
        req: ToolCallRequest,
        arguments: Map<String, Value>,
        access: super::catalog::ServerAccess,
        cancel: CancellationToken,
        mut ticket: Ticket,
        trace: &mut DebugTrace,
    ) -> Result<ToolCallOutcome, McpCallError> {
        let row = &target.resolved.row;
        let original = target.resolved.tool.original_name.as_str();
        let span = tracing::info_span!(
            "mcp.server_call",
            server = %target.resolved.server,
            tool = original,
            transport = row.def.transport.name(),
            source = req.source.name(),
            outcome = tracing::field::Empty,
        );
        let deadline = Instant::now() + row.timeout;
        let upstream_cancel = cancel.child_token();
        let mut ctx = CallContext {
            request_id: self.ids.ulid().to_string(),
            principal_ref: None,
            deadline: row.timeout,
            cancel: upstream_cancel.clone(),
            caller: p.caller_scope(),
            server_requests: None,
        };
        let progress = req
            .meta
            .as_ref()
            .and_then(|meta| meta.progress_token.clone())
            .map(|token| {
                let map = Arc::new(super::features::ProgressMap::default());
                let issued = map.issue(token);
                (map, issued)
            });
        ctx.server_requests = self.server_requests(
            p,
            target,
            &upstream_cancel,
            progress.as_ref().map(|(map, _)| Arc::clone(map)),
        );
        // The token goes upstream only on a connection of the call's own: a pooled connection
        // cannot tell whose progress a notification is.
        let upstream_meta = progress
            .filter(|_| ctx.server_requests.is_some())
            .map(|(_, issued)| json!({ "progressToken": issued }));
        // The access of the attempt: replaced once by the renewed credential of a caller whose own
        // OAuth token the upstream refused (design §8.10.19).
        let mut access = access;
        let mut renewed = false;
        // The call's upstream work ends when the call does, however it ends; each attempt has a
        // token of its own under it.
        let _call_over = upstream_cancel.clone().drop_guard();
        // Whether the ticket was dispatched: a call that went upstream and is tried again with a
        // renewed token is dispatched once.
        let mut dispatched = false;
        loop {
            let fate = if dispatched {
                Fate::Sent
            } else {
                Fate::NotSent
            };
            let attempt_cancel = upstream_cancel.child_token();
            ctx.cancel = attempt_cancel.clone();
            let mut connected = self
                .connect(row, &access, &ctx, deadline, &cancel, trace)
                .await;
            if retries_connect(row, &target.resolved.tool, &connected) {
                tracing::info!(server = %target.resolved.server, "mcp_read_only_connect_retried");
                connected = self
                    .connect(row, &access, &ctx, deadline, &cancel, trace)
                    .await;
            }
            let client = match connected {
                Connected::Client(client) => client,
                Connected::Failed(ConnectError::AuthRejected) => {
                    span.record("outcome", "connect_failed");
                    trace.upstream_said(
                        "connect_failed",
                        Some(ConnectError::AuthRejected.to_string()),
                    );
                    match self.credential_rejected(p, row, &access, renewed).await {
                        Rejection::Retry(next) => {
                            access = next;
                            renewed = true;
                            continue;
                        }
                        Rejection::Unauthorized(reauthorize) => {
                            self.conclude(p, target, &req, ticket, fate, Some(auth_class()))
                                .await;
                            return Err(McpCallError::Unauthorized {
                                server: target.resolved.server,
                                reauthorize,
                            });
                        }
                        Rejection::Refused(refused) => {
                            return Ok(self.refuse(p, target, &req, ticket, fate, refused).await);
                        }
                    }
                }
                Connected::Failed(error) => {
                    span.record("outcome", "connect_failed");
                    trace.upstream_said("connect_failed", Some(error.to_string()));
                    if matches!(error, ConnectError::RunnerUnavailable) {
                        self.runner_unavailable(row).await;
                    }
                    let refused = connect_refusal(&error);
                    return Ok(self.refuse(p, target, &req, ticket, fate, refused).await);
                }
                Connected::TimedOut => {
                    span.record("outcome", "connect_timeout");
                    trace.upstream_said("connect_timeout", None);
                    return Ok(self
                        .refuse(p, target, &req, ticket, fate, timeout_refusal())
                        .await);
                }
                Connected::Cancelled => {
                    span.record("outcome", "cancelled");
                    self.conclude(p, target, &req, ticket, fate, Some(ErrorClass::Cancelled))
                        .await;
                    return Err(McpCallError::Cancelled);
                }
            };
            if !dispatched {
                if ticket.operation(&target.key).is_some()
                    && let Err(failure) = self.admission.dispatch(&mut ticket, &[target.key]).await
                {
                    self.admission.abandon(ticket).await;
                    return Err(McpCallError::Admission(failure));
                }
                dispatched = true;
            }
            let call = HookCall {
                server: target.resolved.server,
                tool: original,
                arguments: &arguments,
            };
            let race = async {
                let upstream = client.call_tool_with_meta(
                    original,
                    Some(Value::Object(arguments.clone())),
                    req.resume.as_ref(),
                    upstream_meta.clone(),
                    &attempt_cancel,
                );
                let during = async {
                    match hooks.during_call(&call).await {
                        DuringVerdict::Abort(refusal) => refusal,
                        DuringVerdict::Pass => std::future::pending().await,
                    }
                };
                tokio::select! {
                    biased;
                    () = cancel.cancelled() => Race::Cancelled,
                    result = upstream => Race::Upstream(result),
                    refusal = during => Race::Aborted(refusal),
                    () = tokio::time::sleep_until(deadline) => Race::TimedOut,
                }
            }
            .instrument(span.clone())
            .await;
            attempt_cancel.cancel();
            return match race {
                Race::Upstream(Ok(result)) => {
                    span.record("outcome", "ok");
                    trace.upstream_said("ok", None);
                    self.finish_result(p, target, hooks, &req, &call, ticket, result)
                        .await
                }
                Race::Upstream(Err(UpstreamError::AuthRejected)) => {
                    span.record("outcome", "upstream_error");
                    trace.upstream_said(
                        "upstream_error",
                        Some(UpstreamError::AuthRejected.to_string()),
                    );
                    match self.credential_rejected(p, row, &access, renewed).await {
                        Rejection::Retry(next) => {
                            access = next;
                            renewed = true;
                            continue;
                        }
                        Rejection::Unauthorized(reauthorize) => {
                            self.conclude(p, target, &req, ticket, Fate::Sent, Some(auth_class()))
                                .await;
                            Err(McpCallError::Unauthorized {
                                server: target.resolved.server,
                                reauthorize,
                            })
                        }
                        Rejection::Refused(refused) => Ok(self
                            .refuse(p, target, &req, ticket, Fate::Sent, refused)
                            .await),
                    }
                }
                Race::Upstream(Err(error)) => {
                    span.record("outcome", "upstream_error");
                    trace.upstream_said("upstream_error", Some(error.to_string()));
                    let refused = upstream_refusal(&error);
                    Ok(self
                        .refuse(p, target, &req, ticket, Fate::Sent, refused)
                        .await)
                }
                Race::Aborted(refusal) => {
                    span.record("outcome", "aborted");
                    let refused = guardrail_refusal(&refusal);
                    let outcome = self
                        .refuse(p, target, &req, ticket, Fate::Sent, refused)
                        .await;
                    Ok(stopped(outcome, PluginStop::of(false, true)))
                }
                Race::TimedOut => {
                    span.record("outcome", "timeout");
                    trace.upstream_said("timeout", None);
                    Ok(self
                        .refuse(
                            p,
                            target,
                            &req,
                            ticket,
                            Fate::SentUnknown,
                            timeout_refusal(),
                        )
                        .await)
                }
                Race::Cancelled => {
                    span.record("outcome", "cancelled");
                    self.conclude(
                        p,
                        target,
                        &req,
                        ticket,
                        Fate::SentUnknown,
                        Some(ErrorClass::Cancelled),
                    )
                    .await;
                    Err(McpCallError::Cancelled)
                }
            };
        }
    }

    /// The upstream refused the credential of a call (design §8.10.19, ruling 209). The caller's
    /// own OAuth token is refreshed once and the call tried again; refused again, or not
    /// refreshable, the credential is deleted and the caller has to authorize again (401). A token
    /// the caller forwarded is answered with 401 too. A server's own credential marks the server
    /// unhealthy and alerts the platform; the model reads an `isError`.
    async fn credential_rejected(
        &self,
        p: &McpPrincipal,
        row: &McpServerRow,
        access: &super::catalog::ServerAccess,
        renewed: bool,
    ) -> Rejection {
        match access.credential.kind {
            CredentialSource::User(_) if access.user_token.is_some() => {
                let mut link = None;
                if !renewed {
                    match self.catalog.renew_access(p, row, access).await {
                        Ok(next) => {
                            tracing::info!(
                                server = %row.id,
                                "mcp_user_token_renewed_after_rejection"
                            );
                            return Rejection::Retry(next);
                        }
                        Err(AccessIssue::Internal) => {
                            return Rejection::Refused(Refused {
                                text: "the upstream server refused the credential and it could \
                                       not be renewed now"
                                    .to_owned(),
                                error: Some(auth_class()),
                            });
                        }
                        Err(AccessIssue::Authorize(url)) => link = Some(url),
                        Err(AccessIssue::AuthRequired) => {}
                    }
                }
                match self.catalog.discard_access(p, row, access).await {
                    Ok(discarded) => link = discarded.or(link),
                    Err(issue) => {
                        tracing::error!(server = %row.id, ?issue, "mcp_rejected_user_credential_kept");
                    }
                }
                tracing::warn!(server = %row.id, "mcp_user_credential_rejected");
                Rejection::Unauthorized(reauthorize_of(&row.def.auth, link))
            }
            CredentialSource::Passthrough if needs_authorization(&row.def.auth) => {
                Rejection::Unauthorized(reauthorize_of(&row.def.auth, None))
            }
            CredentialSource::Platform | CredentialSource::Org(_) => {
                tracing::warn!(server = %row.id, "mcp_server_credential_rejected");
                self.metrics.upstream_fault(MCP_FAULT_CREDENTIAL_REJECTED);
                if let Some(faults) = &self.faults {
                    faults.credential_rejected(row).await;
                }
                Rejection::Refused(connect_refusal(&ConnectError::AuthRejected))
            }
            CredentialSource::None | CredentialSource::User(_) | CredentialSource::Passthrough => {
                Rejection::Refused(connect_refusal(&ConnectError::AuthRejected))
            }
        }
    }

    /// The sandbox runner of a stdio server could not be reached (design §8.10.19, ruling 209).
    async fn runner_unavailable(&self, row: &McpServerRow) {
        tracing::error!(server = %row.id, "mcp_sandbox_runner_unavailable");
        self.metrics.upstream_fault(MCP_FAULT_RUNNER_UNAVAILABLE);
        if let Some(faults) = &self.faults {
            faults.runner_unavailable(row).await;
        }
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "the post step needs everything the dispatch phase produced"
    )]
    async fn finish_result(
        &self,
        p: &McpPrincipal,
        target: &Target,
        hooks: &dyn FrozenMcpHooks,
        req: &ToolCallRequest,
        call: &HookCall<'_>,
        ticket: Ticket,
        result: Value,
    ) -> Result<ToolCallOutcome, McpCallError> {
        let content = match hooks.post_call(call, &result).await {
            PostVerdict::Pass => result,
            PostVerdict::Replace(replaced) => replaced,
            PostVerdict::Reject(refusal) => {
                let refused = guardrail_refusal(&refusal);
                let outcome = self
                    .refuse(p, target, req, ticket, Fate::Sent, refused)
                    .await;
                return Ok(stopped(outcome, PluginStop::of(false, true)));
            }
        };
        let override_cost = hooks.cost_override(call, &content).await;
        let error =
            is_error_result(&content).then_some(ErrorClass::Upstream(UpstreamErrorClass::Server));
        let usage = self
            .conclude_at(p, target, req, ticket, Fate::Sent, error, override_cost)
            .await;
        Ok(ToolCallOutcome {
            is_error: is_error_result(&content),
            content,
            usage,
            diagnostics: None,
            stopped_by: None,
        })
    }

    async fn refuse(
        &self,
        p: &McpPrincipal,
        target: &Target,
        req: &ToolCallRequest,
        ticket: Ticket,
        fate: Fate,
        refused: Refused,
    ) -> ToolCallOutcome {
        let usage = self
            .conclude(p, target, req, ticket, fate, refused.error)
            .await;
        ToolCallOutcome {
            content: error_result(&refused.text),
            is_error: true,
            usage,
            diagnostics: None,
            stopped_by: None,
        }
    }

    async fn conclude(
        &self,
        p: &McpPrincipal,
        target: &Target,
        req: &ToolCallRequest,
        ticket: Ticket,
        fate: Fate,
        error: Option<ErrorClass>,
    ) -> ToolUsage {
        self.conclude_at(p, target, req, ticket, fate, error, None)
            .await
    }

    /// Settles the call. `override_cost` is what a guardrail put on a call that ran; it counts
    /// only up to the reservation (the tool's price) and never below zero, and the excess is
    /// recorded as a warning with its difference.
    #[allow(
        clippy::too_many_arguments,
        reason = "settlement needs the call, its ticket, the fate and the override"
    )]
    async fn conclude_at(
        &self,
        p: &McpPrincipal,
        target: &Target,
        req: &ToolCallRequest,
        ticket: Ticket,
        fate: Fate,
        error: Option<ErrorClass>,
        override_cost: Option<Money>,
    ) -> ToolUsage {
        let reserved = target.price;
        let cost = match (fate, override_cost) {
            (Fate::NotSent, _) => Money::ZERO,
            (Fate::Sent | Fate::SentUnknown, None) => reserved,
            (Fate::Sent | Fate::SentUnknown, Some(asked)) => {
                if asked > reserved {
                    let excess = asked.checked_sub(reserved).unwrap_or(asked);
                    tracing::warn!(
                        server = %target.resolved.server,
                        tool = %target.tool_id,
                        asked = %asked.amount(),
                        reserved = %reserved.amount(),
                        excess = %excess.amount(),
                        "mcp_cost_override_clamped_to_reservation"
                    );
                }
                asked.max(Money::ZERO).min(reserved)
            }
        };
        let usage = ToolUsage {
            server: target.resolved.server,
            tool: target.tool_id,
            calls: u32::from(fate != Fate::NotSent),
            cost,
        };
        let server_label = metric_server_label(&target.resolved.row.def);
        self.metrics
            .tool_call(server_label, outcome_label(fate, error));
        self.metrics.tool_call_spend(
            server_label,
            metric_tool_label(&target.resolved),
            cost.amount(),
        );
        let meta = EventMeta {
            trace: req.meta.as_ref().and_then(|meta| meta.trace),
            error,
            ..EventMeta::default()
        };
        match ticket.operation(&target.key) {
            Some(op) => {
                let item = self.item(target, op, fate, &usage, meta);
                self.settle(ticket, vec![item]).await;
            }
            None => {
                self.settle(ticket, Vec::new()).await;
                self.emit_free(p, target, req, fate, &usage, meta).await;
            }
        }
        usage
    }

    fn item(
        &self,
        target: &Target,
        op: OperationId,
        fate: Fate,
        usage: &ToolUsage,
        meta: EventMeta,
    ) -> SettleItem {
        let event = match fate {
            Fate::NotSent => BillingEvent::CacheHitSettle,
            Fate::Sent => BillingEvent::Settle {
                basis: SettlementBasis::Authoritative,
            },
            Fate::SentUnknown => BillingEvent::Settle {
                basis: SettlementBasis::Unknown,
            },
        };
        SettleItem {
            op,
            event,
            usage_detail: UsageDetail::Tool {
                mcp_server: usage.server,
                tool: usage.tool,
                calls: usage.calls,
            },
            cost: CostBreakdown {
                total: usage.cost,
                lines: Vec::new(),
                price_missing: Default::default(),
                price_tier_fallback: Default::default(),
                price_version: target.version,
            },
            evidence: None,
            meta,
            free_quota: None,
            settle_at_reservation: None,
        }
    }

    async fn settle(&self, ticket: Ticket, items: Vec<SettleItem>) {
        if let Err(error) =
            settle_with_retries(&*self.admission, SETTLE_RETRIES, ticket, items, 0).await
        {
            tracing::error!(%error, "mcp_tool_settlement_failed");
        }
    }

    /// The zero-cost usage event of a free call (its price an explicit 0.0) that has no billing
    /// operation (§8.10.16): written through the outbox, outside the admission transaction.
    async fn emit_free(
        &self,
        p: &McpPrincipal,
        target: &Target,
        req: &ToolCallRequest,
        fate: Fate,
        usage: &ToolUsage,
        meta: EventMeta,
    ) {
        let principal = &p.principal;
        let event = UsageEvent {
            event_id: EventId::new(self.ids.ulid()),
            operation_id: OperationId::new(self.ids.ulid()),
            request_id: target.key.request_id,
            attempt_index: target.key.attempt_index,
            part_index: target.key.part_index,
            slot: target.key.slot,
            role: OperationRole::Primary,
            origin: UsageOrigin::User,
            parent_operation_id: None,
            parent_request_id: None,
            org: principal.org,
            team: principal.team,
            project: principal.project,
            key: principal.key,
            user: principal.user,
            end_user: None,
            tags: req.tags.clone(),
            resource: ResourceRef::McpTool(target.tool_id),
            charge: ChargePolicy::Billable,
            settlement_basis: Some(match fate {
                Fate::NotSent => SettlementBasis::ProvenZero,
                Fate::Sent | Fate::SentUnknown => SettlementBasis::Authoritative,
            }),
            price_version: target.version,
            cost: Money::ZERO,
            price_missing: false,
            status: UsageEventStatus::Settled,
            detail: UsageDetail::Tool {
                mcp_server: usage.server,
                tool: usage.tool,
                calls: usage.calls,
            },
            session_id: None,
            credential_source: None,
            event_at: self.now(),
            trace: meta.trace,
            timeline: None,
            error: meta.error,
            adjusts_event_id: None,
            agent_actor_id: None,
            agent_target_id: None,
            agent_billing_id: None,
            controls: None,
            imported: false,
        };
        crate::request_log::RequestLogContext::with_current(|log| {
            log.note_free_tool(event.event_at);
        });
        if let Err(error) = self.emitter.emit(&event).await {
            tracing::error!(%error, server = %usage.server, "mcp_tool_usage_not_recorded");
        }
    }

    fn now(&self) -> Timestamp {
        self.clock.now()
    }
}
