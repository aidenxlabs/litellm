//! The gateway's own answer to two `/v1/messages` fields (design §8.18.11): the
//! `context_management` edits, run before the call is admitted when a deployment the request may
//! reach does not run them natively, and the `dangerous_tool_use` safeguard, whose classifier runs
//! after the response and writes `safeguard_results` (into the final `message_delta` of a stream).
//!
//! Both sub-calls run through [`SubCallRunner`] as the caller, as children of the request: they
//! are admitted (price first, budgets, limits), priced and settled as their own operations, and
//! the main call neither reserves nor absorbs them. Fail closed: edits that cannot be run refuse
//! the request; a classifier that cannot answer leaves every tool use `unavailable` (or the
//! safeguard `unsupported` when the caller may not use the classifier), never `not_flagged`.

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Instant;

use bytes::Bytes;
use futures_util::StreamExt;
use futures_util::future::BoxFuture;
use litellm_domain::billing::UsageOrigin;
use litellm_domain::ids::RequestId;
use litellm_domain::messages::context_management::compact::{self, CompactPlan};
use litellm_domain::messages::context_management::{
    self as polyfill, Applied, Compaction, Conversation, Edit, EditError, StreamDecorator,
    clear_tool_uses,
};
use litellm_domain::messages::safeguards::{
    self, CLASSIFIER_MAX_TOKENS, CLASSIFIER_SYSTEM_PROMPT, CLASSIFIER_TIMEOUT, ClassifierOutcome,
    PendingToolUse, StreamedToolUses, Unavailable,
};
use litellm_domain::router::UpstreamErrorClass;
use litellm_ports::config::DeploymentRow;
use litellm_ports::provider::{DeploymentView, Protocol, ProviderId};
use litellm_ports::tokenizer::Tokenizer;
use litellm_protocol::{chat, messages, sse};
use serde_json::value::RawValue;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use super::{ClientStream, PipelineServices, deployment_url};
use crate::admission::AdmissionFailure;
use crate::auth::Principal;
use crate::error::AppError;
use crate::identity::api_auth::ApiAuthentication;
use crate::subcall::{SubCallError, SubCallOpts, SubCallParent, SubCallRunner, SubCallShape};

/// `[inference.messages_safeguards]` and `[inference.context_management]`: the model groups of the
/// two sub-calls. A group that is not set means the gateway does not offer that answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MessagesPolyfillConfig {
    pub classifier_model: Option<String>,
    pub summary_model: Option<String>,
    /// The output cap of the summary sub-call (1 to 32768).
    pub summary_max_tokens: u32,
}

/// The output cap of the summary sub-call when the configuration names none.
pub const DEFAULT_SUMMARY_MAX_TOKENS: u32 = 4096;

impl Default for MessagesPolyfillConfig {
    fn default() -> MessagesPolyfillConfig {
        MessagesPolyfillConfig {
            classifier_model: None,
            summary_model: None,
            summary_max_tokens: DEFAULT_SUMMARY_MAX_TOKENS,
        }
    }
}

/// What step 2 knows of the call when the hook runs: who calls, which request this is, when it
/// gives up, and the deployments it may reach.
pub struct GatewayCx<'a> {
    pub principal: &'a Arc<Principal>,
    pub request_id: RequestId,
    pub cancel: &'a CancellationToken,
    pub deadline: Instant,
    pub rows: &'a [DeploymentRow],
}

impl GatewayCx<'_> {
    /// The parent of a sub-call of this request. `linked` books it as a child of the request's
    /// operation, which exists only once the request is admitted: a sub-call made before (the
    /// summary) is a request of the caller's own, booked under `origin` without that link, as
    /// the ledger refuses a child of an operation it does not hold.
    fn parent(&self, origin: UsageOrigin, linked: bool) -> SubCallParent {
        SubCallParent {
            principal: Arc::clone(self.principal),
            request_id: linked.then_some(self.request_id),
            origin,
            cancel: self.cancel.clone(),
            deadline: self.deadline,
        }
    }
}

/// The safeguard the response is classified for.
struct SafeguardsJob {
    parent: SubCallParent,
    model: String,
    context: String,
    transcript: String,
}

/// What the response of a call whose fields the gateway answered carries besides the upstream's
/// answer.
pub struct ResponseExtras {
    applied: Applied,
    safeguards: Option<SafeguardsJob>,
}

/// The request as it goes on: the edits run and the fields the gateway answers taken out, and what
/// its response must carry. `None` when the gateway answers neither field.
pub(crate) async fn prepare<A: ApiAuthentication + 'static>(
    svc: &Arc<PipelineServices<A>>,
    cx: GatewayCx<'_>,
    mut req: messages::Request,
) -> Result<(messages::Request, Option<Arc<ResponseExtras>>), AppError> {
    let polyfilled = req
        .context_management
        .clone()
        .filter(|_| !every_row_native(svc, cx.rows));
    let applied = match polyfilled {
        Some(spec) => {
            let applied = run_edits(svc, &cx, &mut req, &spec).await?;
            req.context_management = None;
            applied
        }
        None => Applied::default(),
    };
    let safeguards = safeguards_job(svc, &cx, &mut req)?;
    if applied.is_empty() && safeguards.is_none() {
        return Ok((req, None));
    }
    Ok((
        req,
        Some(Arc::new(ResponseExtras {
            applied,
            safeguards,
        })),
    ))
}

/// Whether every deployment the request may reach serves Messages itself (and so runs
/// `context_management` itself, or its adapter refuses it); a deployment reached through a bridge,
/// or one the gateway cannot read, is not.
fn every_row_native<A: ApiAuthentication>(
    svc: &PipelineServices<A>,
    rows: &[DeploymentRow],
) -> bool {
    rows.iter().all(|row| {
        let (Some(ports), Some(base)) = (
            svc.providers.get(&ProviderId(row.provider.clone())),
            deployment_url(row),
        ) else {
            return false;
        };
        ports
            .provider()
            .capabilities(&DeploymentView {
                row,
                captured_model: None,
                base_url: &base,
                client_base: false,
                provider_params: &row.params.provider,
                flags: None,
            })
            .native
            .contains(Protocol::Messages)
    })
}

fn refused(error: EditError) -> AppError {
    AppError::InvalidRequest {
        reason: error.to_string(),
    }
}

fn encoding() -> AppError {
    AppError::Internal("request encoding")
}

fn conversation_of(req: &messages::Request) -> Result<Conversation, AppError> {
    let messages = req
        .messages
        .iter()
        .map(serde_json::to_value)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| encoding())?;
    let system = req
        .system
        .as_ref()
        .map(|raw| serde_json::from_str::<Value>(raw.get()))
        .transpose()
        .map_err(|_| encoding())?;
    let tools = req
        .tools
        .as_ref()
        .map(serde_json::to_value)
        .transpose()
        .map_err(|_| encoding())?;
    Ok(Conversation {
        messages,
        system,
        tools,
    })
}

fn write_back(req: &mut messages::Request, conversation: &Conversation) -> Result<(), AppError> {
    req.messages = conversation
        .messages
        .iter()
        .cloned()
        .map(serde_json::from_value)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| encoding())?;
    req.system = conversation
        .system
        .as_ref()
        .map(|system| RawValue::from_string(system.to_string()))
        .transpose()
        .map_err(|_| encoding())?;
    Ok(())
}

/// Runs the edits in order on a blocking thread each (they count tokens), with one summary
/// sub-call for a `compact_20260112` over its trigger.
async fn run_edits<A: ApiAuthentication + 'static>(
    svc: &Arc<PipelineServices<A>>,
    cx: &GatewayCx<'_>,
    req: &mut messages::Request,
    spec: &Value,
) -> Result<Applied, AppError> {
    let edits = polyfill::edits_of(spec).map_err(refused)?;
    let mut applied = Applied::default();
    if edits.is_empty() {
        return Ok(applied);
    }
    let tokenizer = svc
        .tokenizers
        .get(svc.cfg.estimate_tokenizer)
        .cloned()
        .ok_or_else(|| refused(EditError::Uncountable))?;
    let mut conversation = conversation_of(req)?;
    for edit in edits {
        let (next, step) = run_counted(Arc::clone(&tokenizer), conversation, edit).await?;
        conversation = next;
        match step {
            Step::Applied(edit) => applied.edits.extend(edit),
            Step::Summarize(ask) => {
                let compaction = summarize(svc, cx, &ask, conversation.tools.as_ref()).await?;
                let (edit, compaction) = compact::finish(ask, &mut conversation, compaction);
                applied.edits.push(edit);
                applied.compaction = Some(compaction);
            }
        }
    }
    write_back(req, &conversation)?;
    Ok(applied)
}

enum Step {
    Applied(Option<Value>),
    Summarize(compact::SummaryAsk),
}

async fn run_counted(
    tokenizer: Arc<dyn Tokenizer>,
    mut conversation: Conversation,
    edit: Edit,
) -> Result<(Conversation, Step), AppError> {
    tokio::task::spawn_blocking(move || {
        let count = |text: &str| tokenizer.count(text).ok();
        let step = match &edit {
            Edit::ClearToolUses(spec) => {
                Step::Applied(clear_tool_uses::apply(spec, &mut conversation, &count)?)
            }
            Edit::Compact(spec) => match compact::plan(spec, &mut conversation, &count)? {
                CompactPlan::Done(edit) => Step::Applied(edit),
                CompactPlan::Summarize(ask) => Step::Summarize(ask),
            },
        };
        Ok::<_, EditError>((conversation, step))
    })
    .await
    .map_err(|e| AppError::from_fault("context_management_task", &e))?
    .map_err(refused)
}

/// The summary of `ask` from the configured summary model. A refused admission keeps its own
/// refusal (a missing price, a budget, a limit); every other failure is 503, and the main call is
/// then neither admitted nor billed.
async fn summarize<A: ApiAuthentication + 'static>(
    svc: &Arc<PipelineServices<A>>,
    cx: &GatewayCx<'_>,
    ask: &compact::SummaryAsk,
    tools: Option<&Value>,
) -> Result<Compaction, AppError> {
    let Some(model) = svc.messages_polyfill.summary_model.as_deref() else {
        tracing::warn!(event = "context_management_summary_model_not_configured");
        return Err(AppError::ContextManagementUnavailable);
    };
    let mut body = json!({
        "model": model,
        "max_tokens": svc.messages_polyfill.summary_max_tokens,
        "messages": ask.messages,
    });
    if let Some(fields) = body.as_object_mut() {
        if let Some(system) = &ask.system {
            fields.insert("system".to_owned(), system.clone());
        }
        if let Some(tools) = tools.filter(|t| t.as_array().is_some_and(|a| !a.is_empty())) {
            fields.insert("tools".to_owned(), tools.clone());
            fields.insert("tool_choice".to_owned(), json!({"type": "none"}));
        }
    }
    let request: messages::Request = serde_json::from_value(body).map_err(|_| encoding())?;
    let runner = SubCallRunner::new(Arc::clone(svc));
    let opts = SubCallOpts {
        timeout: compact::SUMMARY_TIMEOUT,
        shape: SubCallShape::Independent,
    };
    tracing::info!(event = "context_management_summary", request_id = %cx.request_id, model);
    let (response, _) = match runner
        .messages(&cx.parent(UsageOrigin::Compaction, false), request, opts)
        .await
    {
        Ok(answer) => answer,
        Err(SubCallError::BudgetDenied(failure)) => {
            tracing::warn!(
                event = "context_management_summary_refused",
                code = failure.code()
            );
            return Err(AppError::Admission(failure));
        }
        Err(error) => {
            tracing::warn!(event = "context_management_summary_failed", %error);
            return Err(AppError::ContextManagementUnavailable);
        }
    };
    let answer = serde_json::to_value(&response).map_err(|_| encoding())?;
    let text = answer
        .get("content")
        .and_then(Value::as_array)
        .map(|blocks| {
            blocks
                .iter()
                .filter(|block| block.get("type").and_then(Value::as_str) == Some("text"))
                .filter_map(|block| block.get("text").and_then(Value::as_str))
                .collect::<String>()
        })
        .unwrap_or_default();
    let Some(summary) = compact::extract_summary(&text) else {
        tracing::warn!(event = "context_management_summary_missing");
        return Err(AppError::ContextManagementUnavailable);
    };
    let tokens = |key: &str| {
        answer
            .pointer(&format!("/usage/{key}"))
            .and_then(Value::as_u64)
            .unwrap_or(0)
    };
    Ok(Compaction {
        summary,
        input_tokens: tokens("input_tokens"),
        output_tokens: tokens("output_tokens"),
    })
}

/// The safeguard job of a request that asks for `dangerous_tool_use` when a classifier is configured;
/// the `safeguards` field is then the gateway's and goes to no upstream. Without a classifier the
/// field stays, and the deployment's adapter or bridge refuses it (user ruling 122): the gateway
/// never answers without classifying.
fn safeguards_job<A: ApiAuthentication>(
    svc: &PipelineServices<A>,
    cx: &GatewayCx<'_>,
    req: &mut messages::Request,
) -> Result<Option<SafeguardsJob>, AppError> {
    let Some(model) = svc.messages_polyfill.classifier_model.clone() else {
        return Ok(None);
    };
    let Some(requested) = req.extra.get("safeguards").and_then(safeguards::requested) else {
        return Ok(None);
    };
    let context = safeguards::render_context(requested.get("classifier_context"));
    let history = conversation_of(req)?.messages;
    req.extra.remove("safeguards");
    Ok(Some(SafeguardsJob {
        parent: cx.parent(UsageOrigin::SafeguardClassifier, true),
        model,
        context,
        transcript: safeguards::render_transcript(&history),
    }))
}

/// How a failed classifier sub-call reads: a classifier the caller may not use (not visible, not
/// allowed, not served) makes the safeguard unsupported; every other failure is a reason the tool
/// uses are unavailable.
fn outcome_of_failure(error: &SubCallError) -> ClassifierOutcome {
    match error {
        SubCallError::BudgetDenied(AdmissionFailure::ModelNotAllowed)
        | SubCallError::Internal("model_unavailable") => ClassifierOutcome::Unsupported,
        SubCallError::Timeout => ClassifierOutcome::Failed(Unavailable::Timeout),
        SubCallError::Upstream(error) => ClassifierOutcome::Failed(match error.class {
            UpstreamErrorClass::ContextWindow => Unavailable::InputTooLong,
            UpstreamErrorClass::ContentPolicy => Unavailable::Refused,
            UpstreamErrorClass::Timeout => Unavailable::Timeout,
            _ => Unavailable::Error,
        }),
        SubCallError::BudgetDenied(_) | SubCallError::Cancelled | SubCallError::Internal(_) => {
            ClassifierOutcome::Failed(Unavailable::Error)
        }
    }
}

/// The `safeguard_results` for `pending`: one classifier sub-call when a tool use needs it.
async fn classify<A: ApiAuthentication + 'static>(
    svc: &Arc<PipelineServices<A>>,
    job: &SafeguardsJob,
    pending: &[PendingToolUse],
) -> Value {
    let outcome = if safeguards::needs_classifier(pending) {
        ask_classifier(svc, job, pending).await
    } else {
        ClassifierOutcome::NotNeeded
    };
    safeguards::safeguard_results(pending, &outcome)
}

async fn ask_classifier<A: ApiAuthentication + 'static>(
    svc: &Arc<PipelineServices<A>>,
    job: &SafeguardsJob,
    pending: &[PendingToolUse],
) -> ClassifierOutcome {
    let body = json!({
        "model": job.model,
        "max_tokens": CLASSIFIER_MAX_TOKENS,
        "messages": [
            {"role": "system", "content": CLASSIFIER_SYSTEM_PROMPT},
            {"role": "user", "content": safeguards::classifier_user_content(&job.context, &job.transcript, pending)},
        ],
    });
    let Ok(request) = serde_json::from_value::<chat::Request>(body) else {
        tracing::error!(event = "safeguards_classifier_request_unencodable");
        return ClassifierOutcome::Failed(Unavailable::Error);
    };
    let opts = SubCallOpts {
        timeout: CLASSIFIER_TIMEOUT,
        shape: SubCallShape::Independent,
    };
    match SubCallRunner::new(Arc::clone(svc))
        .chat(&job.parent, request, opts)
        .await
    {
        Ok(reply) => ClassifierOutcome::Answered(reply.text),
        Err(error) => {
            tracing::warn!(event = "safeguards_classifier_failed", %error, model = %job.model);
            outcome_of_failure(&error)
        }
    }
}

/// A complete response with what the gateway answered: the edits it ran and, unless the upstream
/// already answered them, the safeguard results.
pub(crate) fn finish_response<'a, A: ApiAuthentication + 'static>(
    svc: &'a Arc<PipelineServices<A>>,
    extras: &'a ResponseExtras,
    response: messages::Response,
) -> BoxFuture<'a, messages::Response> {
    Box::pin(async move {
        let Ok(mut value) = serde_json::to_value(&response) else {
            tracing::error!(event = "messages_polyfill_response_unencodable");
            return response;
        };
        extras.applied.decorate_response(&mut value);
        if let Some(job) = &extras.safeguards
            && value.get("safeguard_results").is_none_or(Value::is_null)
        {
            let pending = safeguards::pending_of_response(&value);
            let results = classify(svc, job, &pending).await;
            if let Some(fields) = value.as_object_mut() {
                fields.insert("safeguard_results".to_owned(), results);
            }
        }
        match serde_json::from_value(value) {
            Ok(decorated) => decorated,
            Err(_) => {
                tracing::error!(event = "messages_polyfill_response_undecodable");
                response
            }
        }
    })
}

/// The event name and data of one SSE frame whose data is JSON.
fn frame_event(frame: &[u8]) -> Option<(Option<String>, Value)> {
    let text = std::str::from_utf8(frame).ok()?;
    let mut name = None;
    let mut data: Option<String> = None;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("event:") {
            name = Some(rest.trim_start().to_owned());
        } else if let Some(rest) = line.strip_prefix("data:") {
            let rest = rest.strip_prefix(' ').unwrap_or(rest);
            match data.as_mut() {
                Some(data) => {
                    data.push('\n');
                    data.push_str(rest);
                }
                None => data = Some(rest.to_owned()),
            }
        }
    }
    serde_json::from_str(&data?).ok().map(|event| (name, event))
}

fn encoded(name: Option<&str>, event: &Value) -> Option<Bytes> {
    match sse::encode_event(name, &event.to_string()) {
        Ok(frame) => Some(frame),
        Err(_) => {
            tracing::error!(event = "messages_polyfill_frame_unencodable");
            None
        }
    }
}

struct Decorated<A: ApiAuthentication> {
    inner: ClientStream,
    svc: Arc<PipelineServices<A>>,
    extras: Arc<ResponseExtras>,
    decorator: StreamDecorator,
    uses: StreamedToolUses,
    classified: bool,
    queue: VecDeque<Bytes>,
}

impl<A: ApiAuthentication + 'static> Decorated<A> {
    async fn take(&mut self, frame: Bytes) {
        let Some((name, mut event)) = frame_event(&frame) else {
            self.queue.push_back(frame);
            return;
        };
        let extras = Arc::clone(&self.extras);
        let mut changed = false;
        if let Some(job) = &extras.safeguards {
            self.uses.observe(&event);
            let stop = event
                .pointer("/delta/stop_reason")
                .filter(|reason| !reason.is_null())
                .cloned();
            if event.get("type").and_then(Value::as_str) == Some("message_delta")
                && let Some(stop) = stop
                && !self.classified
            {
                self.classified = true;
                if event
                    .pointer("/delta/safeguard_results")
                    .is_none_or(Value::is_null)
                {
                    let pending = self.uses.pending(stop == json!("max_tokens"));
                    let results = classify(&self.svc, job, &pending).await;
                    if let Some(delta) = event.get_mut("delta").and_then(Value::as_object_mut) {
                        delta.insert("safeguard_results".to_owned(), results);
                        changed = true;
                    }
                }
            }
        }
        let rewrite = self.decorator.rewrite(&mut event);
        let out = if changed || rewrite.changed {
            encoded(name.as_deref(), &event).unwrap_or(frame)
        } else {
            frame
        };
        self.queue.push_back(out);
        for added in &rewrite.after {
            let kind = added.get("type").and_then(Value::as_str);
            self.queue.extend(encoded(kind, added));
        }
    }
}

/// A stream with what the gateway answered: the compaction block after `message_start`, and the
/// applied edits and safeguard results on the final `message_delta`, which waits for the classifier
/// (bounded by its timeout). The verdicts are written once per message.
pub(crate) fn finish_stream<A: ApiAuthentication + 'static>(
    svc: &Arc<PipelineServices<A>>,
    extras: Arc<ResponseExtras>,
    stream: ClientStream,
) -> ClientStream {
    let state = Decorated {
        inner: stream,
        svc: Arc::clone(svc),
        decorator: StreamDecorator::new(extras.applied.clone()),
        extras,
        uses: StreamedToolUses::default(),
        classified: false,
        queue: VecDeque::new(),
    };
    futures_util::stream::unfold(state, |mut state| async move {
        loop {
            if let Some(frame) = state.queue.pop_front() {
                return Some((frame, state));
            }
            let frame = state.inner.next().await?;
            state.take(frame).await;
        }
    })
    .boxed()
}
