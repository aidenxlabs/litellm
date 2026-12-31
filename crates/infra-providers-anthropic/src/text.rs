//! Anthropic's legacy Text Completions API, `POST /v1/complete` ([用户裁定 2026-12-08：ruling 223]),
//! per the Python reference `litellm/llms/anthropic/completion/transformation.py` (AnthropicTextConfig) and
//! the `anthropic_pt` template of `litellm/litellm_core_utils/prompt_templates/factory.py` (git
//! a713ed6bab, read 2026-12-08, not recorded against the vendor).
//!
//! Chat and text completion calls both become one prompt: every message is rendered as
//! `\n\nHuman: ` (user), `\n\nHuman: <admin>…</admin>` (system and developer) or `\n\nAssistant: `
//! (assistant), a conversation opening with the assistant gets a leading human turn, and one that
//! does not end with the assistant gets the `\n\nAssistant: ` cue. A text prompt is one user message. A
//! tool call, a tool result, a part that is not text, a token prompt, several prompts and `n`
//! above one are refused before anything is sent. `max_tokens` / `max_completion_tokens` (else the
//! deployment's `default_max_tokens`, else the reference's default of 4096) is `max_tokens_to_sample`,
//! `stop` is `stop_sequences` (whitespace-only entries are left out under the `drop` policy, as the
//! reference does under `drop_params`), `temperature`, `top_p` and `top_k` pass through and `user` is
//! `metadata.user_id`. The headers are `anthropic-version` and `x-api-key`; no beta is sent.
//!
//! The answer's `completion` is the text and its `stop_reason` the finish (`stop_sequence` reads `stop`,
//! `max_tokens` reads `length`); an `error` key is a failure. A stream is server-sent events:
//! `completion` events carry text and the one with a `stop_reason` ends it, `ping` is skipped and an `error`
//! event fails with its type's class; a stream that closes before the stop is truncated.
//!
//! Usage: the API reports no token counts, so every call settles the gateway's count
//! (`UsageSource::Estimated`, the public `cl100k_base` tokenizer as the reference's default encoding): the
//! admitted prompt tokens and the counted output (§8.7.1 `ContractEstimated`), never zero. The bound
//! needs the catalog's input and output token prices first (ruling 118): the reference price data
//! prices no `anthropic_text` model, so only an operator price override admits a call; every
//! other call is refused at admission as `price_missing`.

use std::collections::BTreeSet;
use std::sync::Arc;

use futures_util::stream::{self, BoxStream};
use futures_util::{Stream, StreamExt};
use http::HeaderName;
use litellm_domain::cost::apply::PricingContext;
use litellm_domain::cost::bound::{
    BilledUnits, BoundInputs, PRICE_MISSING, Unboundable, UpperBound, apply_estimate_margin,
    output_cap, price_upper_bound, require_prices, token_bound_usage,
};
use litellm_domain::cost::version::PriceVersion;
use litellm_domain::router::UpstreamErrorClass;
use litellm_domain::router::policy::UnsupportedPolicy;
use litellm_domain::usage::{Usage, UsageSource};
use litellm_infra_providers_core::agent_chat::{Meta, chat_response, delta_chunk, text_messages};
use litellm_infra_providers_core::deadline::stream_by;
use litellm_infra_providers_core::send::Outbound;
use litellm_infra_providers_core::stream::{Frame, sse_frames};
use litellm_ports::provider::{
    Call, CallResult, Capabilities, ChatProvider, CompletionProvider, CostBoundProvider,
    DeploymentView, FrozenBody, FrozenRequest, Outcome, ParamMatrix, Protocol, ProtocolSet,
    Provider, ProviderId, ProviderOffer, ProviderPorts, ResolvedCredentials, Retirement,
    StreamItem, UpstreamError, upstream_model_of,
};
use litellm_protocol::{Extra, Nullable, chat, completions};
use litellm_util::secret::SecretValue;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::chat::chat_params;
use crate::{
    API_KEY_HEADER, AnthropicAdapter, AnthropicDeps, Attempt, BetaPolicy, MAX_RESPONSE_BYTES,
    PROVEN_ZERO, default_max_tokens, fail, malformed, refused, sent_failure, truncated,
    unexpressible,
};

pub const PROVIDER_ID: &str = "anthropic_text";
/// The legacy completion endpoint.
pub const COMPLETE_PATH: &str = "/v1/complete";
/// The output cap a call without one is sent: the reference's `DEFAULT_MAX_TOKENS`
/// (`litellm/constants.py` at a713ed6bab), since the API requires `max_tokens_to_sample`.
pub const REFERENCE_DEFAULT_MAX_TOKENS: u64 = 4096;
/// The public tokenizer the gateway counts the prompt and the answer with (the reference counts
/// both with its default encoding).
pub const TOKENIZER: &str = "cl100k_base";
const HUMAN: &str = "\n\nHuman: ";
const ASSISTANT_CUE: &str = "\n\nAssistant: ";
const ADMIN_OPEN: &str = "<admin>";
const ADMIN_CLOSE: &str = "</admin>";
const OBJECT_TEXT: &str = "text_completion";
const EVENT_COMPLETION: &str = "completion";
const EVENT_ERROR: &str = "error";
/// The parameters a call may set (the reference's supported OpenAI parameters, plus `top_k` of
/// its config); `stream` and `user` are read by the adapter.
const SUPPORTED: [&str; 8] = [
    "temperature",
    "top_p",
    "top_k",
    "max_tokens",
    "max_completion_tokens",
    "stop",
    "stream",
    "user",
];
/// The text completion fields that are gateway-level, not parameters.
const COMPLETION_GATEWAY_LEVEL: [&str; 1] = ["stream_options"];

/// The legacy completion adapter. It shares the Messages adapter's transport, error rules and
/// `anthropic-version` handling, without betas.
pub struct AnthropicTextAdapter {
    inner: AnthropicAdapter,
}

impl AnthropicTextAdapter {
    pub fn new(deps: AnthropicDeps) -> AnthropicTextAdapter {
        let deps = AnthropicDeps {
            betas: BetaPolicy::default(),
            ..deps
        };
        AnthropicTextAdapter {
            inner: AnthropicAdapter::new(deps),
        }
    }

    /// Chat and text completion, both over `/v1/complete`.
    pub fn ports(self) -> ProviderPorts {
        let adapter = Arc::new(self);
        ProviderPorts {
            chat: Some(Arc::clone(&adapter) as Arc<dyn ChatProvider>),
            messages: None,
            responses: None,
            completions: Some(Arc::clone(&adapter) as Arc<dyn CompletionProvider>),
            embeddings: None,
            count_tokens: None,
            models: None,
            families: litellm_ports::provider::FamilyPorts::default(),
            bound: adapter,
        }
    }
}

// ---------------------------------------------------------------------------------------------
// The request direction
// ---------------------------------------------------------------------------------------------

#[derive(Serialize)]
struct Metadata {
    user_id: String,
}

#[derive(Serialize)]
struct CompleteRequest {
    model: String,
    prompt: String,
    max_tokens_to_sample: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    stop_sequences: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    temperature: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    top_p: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    top_k: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    metadata: Option<Metadata>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    stream: bool,
}

/// What a chat or text completion call sets besides its prompt.
struct Sampling<'a> {
    cap: Option<u64>,
    stop: Option<&'a chat::Stop>,
    temperature: Option<f64>,
    top_p: Option<f64>,
    extra: &'a Extra,
    user: Option<&'a str>,
    stream: bool,
}

/// Refuses a parameter outside [`SUPPORTED`] under the `reject` policy (`n` above one under every
/// policy); under `drop` it is never sent, since the request is built from supported fields only.
fn check_params(names: &[String], d: &DeploymentView<'_>) -> Result<(), UpstreamError> {
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    ParamMatrix {
        supported: SUPPORTED.iter().map(|name| (*name).to_owned()).collect(),
    }
    .check(&names, d.row.params.unsupported_params)
    .map(drop)
    .map_err(|unsupported| {
        tracing::debug!(param = %unsupported.name, "anthropic_text_parameter_refused");
        refused(UpstreamErrorClass::BadRequest)
    })
}

/// The names of the parameters a text completion request sets; `n = 1` is the default.
fn completion_params(req: &completions::Request) -> Vec<String> {
    [
        ("suffix", req.suffix.is_some()),
        ("max_tokens", req.max_tokens.is_some()),
        ("temperature", req.temperature.is_some()),
        ("top_p", req.top_p.is_some()),
        ("stream", req.stream.is_some()),
        ("logprobs", req.logprobs.is_some()),
        ("echo", req.echo.is_some()),
        ("stop", req.stop.is_some()),
        ("presence_penalty", req.presence_penalty.is_some()),
        ("frequency_penalty", req.frequency_penalty.is_some()),
        ("best_of", req.best_of.is_some()),
        ("logit_bias", req.logit_bias.is_some()),
        ("seed", req.seed.is_some()),
        ("user", req.user.is_some()),
    ]
    .into_iter()
    .filter(|(_, set)| *set)
    .map(|(name, _)| name.to_owned())
    .chain(req.extra.keys().cloned())
    .chain(req.n.is_some_and(|n| n != 1).then(|| "n".to_owned()))
    .filter(|name| !COMPLETION_GATEWAY_LEVEL.contains(&name.as_str()))
    .collect()
}

/// The `anthropic_pt` prompt of a conversation of text messages.
fn render(messages: &[chat::Message]) -> Result<String, UpstreamError> {
    let texts = text_messages(messages)?;
    let mut prompt = String::new();
    for (index, message) in texts.iter().enumerate() {
        match message.role.as_str() {
            "user" => {
                prompt.push_str(HUMAN);
                prompt.push_str(&message.text);
            }
            "system" | "developer" => {
                prompt.push_str(HUMAN);
                prompt.push_str(ADMIN_OPEN);
                prompt.push_str(&message.text);
                prompt.push_str(ADMIN_CLOSE);
            }
            "assistant" => {
                if index == 0 {
                    prompt.push_str(HUMAN);
                }
                prompt.push_str(ASSISTANT_CUE);
                prompt.push_str(&message.text);
            }
            _ => return Err(unexpressible("anthropic_text_role")),
        }
    }
    if texts.last().is_some_and(|last| last.role != "assistant") {
        prompt.push_str(ASSISTANT_CUE);
    }
    Ok(prompt)
}

/// The prompt of a text completion: one text, as one user message.
fn completion_prompt(prompt: &completions::Prompt) -> Result<String, UpstreamError> {
    let text = match prompt {
        completions::Prompt::Text(text) => text,
        completions::Prompt::Texts(texts) => match texts.as_slice() {
            [text] => text,
            _ => return Err(unexpressible("anthropic_text_prompt_count")),
        },
        completions::Prompt::Tokens(_) | completions::Prompt::TokenArrays(_) => {
            return Err(unexpressible("anthropic_text_token_prompt"));
        }
    };
    Ok(format!("{HUMAN}{text}{ASSISTANT_CUE}"))
}

/// The stop sequences sent: whitespace-only entries left out under `drop`, none when nothing
/// is left.
fn stop_sequences(stop: Option<&chat::Stop>, policy: UnsupportedPolicy) -> Option<Vec<String>> {
    let all = match stop? {
        chat::Stop::One(one) => vec![one.clone()],
        chat::Stop::Many(many) => many.clone(),
    };
    let kept: Vec<String> = all
        .into_iter()
        .filter(|stop| {
            !(policy == UnsupportedPolicy::Drop
                && !stop.is_empty()
                && stop.chars().all(char::is_whitespace))
        })
        .collect();
    (!kept.is_empty()).then_some(kept)
}

fn top_k(extra: &Extra) -> Result<Option<u64>, UpstreamError> {
    extra
        .get("top_k")
        .map(|value| {
            value
                .as_u64()
                .ok_or_else(|| unexpressible("anthropic_text_top_k"))
        })
        .transpose()
}

/// The output cap a call sends: its own, else the deployment's default, else the reference's.
fn sent_cap(requested: Option<u64>, d: &DeploymentView<'_>) -> u64 {
    requested
        .or_else(|| default_max_tokens(d))
        .unwrap_or(REFERENCE_DEFAULT_MAX_TOKENS)
}

fn request_body(
    d: &DeploymentView<'_>,
    prompt: String,
    sampling: Sampling<'_>,
) -> Result<CompleteRequest, UpstreamError> {
    Ok(CompleteRequest {
        model: upstream_model_of(d.row, d.captured_model).into_owned(),
        prompt,
        max_tokens_to_sample: sent_cap(sampling.cap, d),
        stop_sequences: stop_sequences(sampling.stop, d.row.params.unsupported_params),
        temperature: sampling.temperature,
        top_p: sampling.top_p,
        top_k: top_k(sampling.extra)?,
        metadata: sampling.user.map(|user| Metadata {
            user_id: user.to_owned(),
        }),
        stream: sampling.stream,
    })
}

// ---------------------------------------------------------------------------------------------
// The response direction
// ---------------------------------------------------------------------------------------------

#[derive(Deserialize)]
struct WireError {
    #[serde(rename = "type", default)]
    kind: Option<String>,
}

/// An answer, or one event of a stream.
#[derive(Deserialize)]
struct Wire {
    #[serde(rename = "type", default)]
    kind: Option<String>,
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    completion: Option<String>,
    #[serde(default)]
    stop_reason: Option<String>,
    #[serde(default)]
    error: Option<Value>,
}

/// The class of an error by the type the API names.
fn error_class(kind: &str) -> UpstreamErrorClass {
    match kind {
        "overloaded_error" => UpstreamErrorClass::Overloaded,
        "rate_limit_error" => UpstreamErrorClass::RateLimited,
        "authentication_error" | "permission_error" => UpstreamErrorClass::Auth,
        "not_found_error" => UpstreamErrorClass::NotFound,
        "billing_error" => UpstreamErrorClass::PaymentRequired,
        "timeout_error" => UpstreamErrorClass::Timeout,
        "invalid_request_error" | "request_too_large" => UpstreamErrorClass::BadRequest,
        _ => UpstreamErrorClass::Server,
    }
}

/// The failure an `error` object names, after the request was sent.
fn named_failure(error: &Value) -> UpstreamError {
    let kind = serde_json::from_value::<WireError>(error.clone())
        .ok()
        .and_then(|error| error.kind);
    tracing::warn!(
        kind = kind.as_deref().unwrap_or(""),
        "anthropic_text_error_answer"
    );
    match kind {
        Some(kind) => UpstreamError {
            provider_code: Some(kind.clone()),
            ..sent_failure(error_class(&kind))
        },
        None => sent_failure(UpstreamErrorClass::Server),
    }
}

/// The OpenAI finish reason of a `stop_reason`.
fn finish_reason(stop: Option<&str>) -> &'static str {
    match stop {
        Some("max_tokens") => "length",
        _ => "stop",
    }
}

/// One piece of an answer: text, and on the last piece the finish.
struct Piece {
    id: Option<String>,
    text: String,
    finish: Option<&'static str>,
}

/// The whole answer of a non-streaming call.
fn answer(bytes: &[u8]) -> Result<Piece, UpstreamError> {
    let wire: Wire = serde_json::from_slice(bytes).map_err(|_| malformed())?;
    if let Some(error) = wire.error.as_ref().filter(|error| !error.is_null()) {
        return Err(named_failure(error));
    }
    let text = wire.completion.ok_or_else(malformed)?;
    Ok(Piece {
        id: wire.id,
        text,
        finish: Some(finish_reason(wire.stop_reason.as_deref())),
    })
}

/// The next piece of a stream: `ping` and unknown events are skipped, an `error` event fails, a
/// close before the stop is truncated.
async fn next_piece(
    frames: &mut BoxStream<'static, Result<Frame, UpstreamError>>,
) -> Result<Piece, UpstreamError> {
    loop {
        let frame = match frames.next().await {
            None => return Err(truncated()),
            Some(Err(error)) => return Err(error),
            Some(Ok(Frame::Sse(frame))) => frame,
            Some(Ok(_)) => return Err(malformed()),
        };
        if frame.data.trim().is_empty() {
            continue;
        }
        let wire: Wire = serde_json::from_str(&frame.data).map_err(|_| malformed())?;
        let kind = wire.kind.as_deref().or(frame.event.as_deref());
        match kind {
            Some(EVENT_ERROR) => {
                return Err(named_failure(wire.error.as_ref().unwrap_or(&Value::Null)));
            }
            Some(EVENT_COMPLETION) => {
                return Ok(Piece {
                    id: wire.id,
                    text: wire.completion.unwrap_or_default(),
                    finish: wire
                        .stop_reason
                        .as_deref()
                        .map(|stop| finish_reason(Some(stop))),
                });
            }
            // `ping` and event types this adapter does not know carry no text.
            _ => {}
        }
    }
}

/// The pieces of a stream up to the one that stops it, then the gateway's usage estimate.
fn pieces(
    frames: BoxStream<'static, Result<Frame, UpstreamError>>,
) -> impl Stream<Item = Result<StreamItem<Piece>, UpstreamError>> + Send + 'static {
    stream::unfold(Some((frames, false)), |state| async move {
        let (mut frames, stopped) = state?;
        if stopped {
            return Some((Ok(StreamItem::Usage(Usage::estimated())), None));
        }
        match next_piece(&mut frames).await {
            Ok(piece) => {
                let stopped = piece.finish.is_some();
                Some((Ok(StreamItem::Event(piece)), Some((frames, stopped))))
            }
            Err(error) => Some((Err(error), None)),
        }
    })
}

fn chat_chunk(meta: &Meta, first: bool, text: &str, finish: Option<&'static str>) -> chat::Chunk {
    let mut chunk = delta_chunk(meta, first, text, finish.is_some());
    if let (Some(finish), Some(choice)) = (finish, chunk.choices.first_mut()) {
        choice.finish_reason = Nullable::Value(finish.to_owned());
    }
    chunk
}

fn text_response(meta: &Meta, text: String, finish: Option<&'static str>) -> completions::Response {
    completions::Response {
        id: meta.id.clone(),
        object: OBJECT_TEXT.to_owned(),
        created: meta.created,
        model: meta.model.clone(),
        choices: vec![completions::Choice {
            text,
            index: 0,
            logprobs: Nullable::Null,
            finish_reason: finish
                .map_or(Nullable::Null, |finish| Nullable::Value(finish.to_owned())),
            extra: Extra::new(),
        }],
        usage: None,
        system_fingerprint: Nullable::Absent,
        extra: Extra::new(),
    }
}

/// What every chunk and response of one call repeats; the upstream's id when it names one.
fn meta_of(id: Option<String>, created: u64, model: &str) -> Meta {
    Meta {
        id: id.unwrap_or_else(|| format!("compl-{created}")),
        created,
        model: model.to_owned(),
    }
}

// ---------------------------------------------------------------------------------------------
// The calls
// ---------------------------------------------------------------------------------------------

type Pieces = BoxStream<'static, Result<StreamItem<Piece>, UpstreamError>>;

/// How one call's answer comes back.
enum Answer {
    Whole(Piece),
    Streamed(Pieces),
}

impl AnthropicTextAdapter {
    fn created(&self) -> u64 {
        u64::try_from(self.inner.deps.clock.now().as_second()).unwrap_or_default()
    }

    async fn send(
        &self,
        attempt: &Attempt<'_>,
        body: &CompleteRequest,
    ) -> Result<Answer, UpstreamError> {
        let out = self.inner.post(attempt, COMPLETE_PATH, body, body.stream)?;
        if !body.stream {
            let bytes = self
                .inner
                .exchange(out, attempt, MAX_RESPONSE_BYTES)
                .await?;
            return Ok(Answer::Whole(answer(&bytes)?));
        }
        Ok(Answer::Streamed(self.open(attempt, out).await?))
    }

    /// The pieces of a streaming exchange. The first text must arrive within `ttft`, every
    /// later event within `idle`.
    async fn open(&self, attempt: &Attempt<'_>, out: Outbound) -> Result<Pieces, UpstreamError> {
        let timeouts = attempt.timeouts;
        let (response, first_by) = self
            .inner
            .sender
            .open(out, &timeouts, attempt.request_budget)
            .await?;
        let frames = sse_frames(response.into_stream()).boxed();
        Ok(stream_by(
            pieces(frames),
            first_by,
            timeouts.idle,
            |item| matches!(item, StreamItem::Event(piece) if !piece.text.is_empty()),
        )
        .boxed())
    }

    async fn chat_call(
        &self,
        call: Call<'_, chat::Request>,
    ) -> Result<Outcome<chat::Response, chat::Chunk>, UpstreamError> {
        let d = call.deployment;
        check_params(&chat_params(&call.request), d)?;
        let prompt = render(&call.request.messages)?;
        let req = &call.request;
        let sampling = Sampling {
            cap: req.max_completion_tokens.or(req.max_tokens),
            stop: req.stop.as_ref(),
            temperature: req.temperature,
            top_p: req.top_p,
            extra: &req.extra,
            user: req.user.as_deref(),
            stream: req.stream == Some(true),
        };
        let body = request_body(d, prompt, sampling)?;
        let attempt = Attempt::of(&call);
        let created = self.created();
        match self.send(&attempt, &body).await? {
            Answer::Whole(piece) => {
                let meta = meta_of(piece.id, created, &body.model);
                let mut response = chat_response(piece.text, &meta);
                if let (Some(finish), Some(choice)) = (piece.finish, response.choices.first_mut()) {
                    choice.finish_reason = Nullable::Value(finish.to_owned());
                }
                Ok(Outcome::Complete(response, Usage::estimated()))
            }
            Answer::Streamed(pieces) => {
                let model = body.model.clone();
                let chunks = pieces.scan(None::<Meta>, move |meta, item| {
                    let item = item.map(|item| match item {
                        StreamItem::Usage(usage) => StreamItem::Usage(usage),
                        StreamItem::Event(piece) => {
                            let first = meta.is_none();
                            let meta = meta
                                .get_or_insert_with(|| meta_of(piece.id.clone(), created, &model));
                            StreamItem::Event(chat_chunk(meta, first, &piece.text, piece.finish))
                        }
                    });
                    std::future::ready(Some(item))
                });
                Ok(Outcome::Stream(chunks.boxed()))
            }
        }
    }

    async fn completion_call(
        &self,
        call: Call<'_, completions::Request>,
    ) -> Result<Outcome<completions::Response, completions::Chunk>, UpstreamError> {
        let d = call.deployment;
        check_params(&completion_params(&call.request), d)?;
        let req = &call.request;
        let prompt = completion_prompt(&req.prompt)?;
        let sampling = Sampling {
            cap: req.max_tokens,
            stop: req.stop.as_ref(),
            temperature: req.temperature,
            top_p: req.top_p,
            extra: &req.extra,
            user: req.user.as_deref(),
            stream: req.stream == Some(true),
        };
        let body = request_body(d, prompt, sampling)?;
        let attempt = Attempt::of(&call);
        let created = self.created();
        match self.send(&attempt, &body).await? {
            Answer::Whole(piece) => {
                let meta = meta_of(piece.id, created, &body.model);
                Ok(Outcome::Complete(
                    text_response(&meta, piece.text, piece.finish),
                    Usage::estimated(),
                ))
            }
            Answer::Streamed(pieces) => {
                let model = body.model.clone();
                let chunks = pieces.scan(None::<Meta>, move |meta, item| {
                    let item = item.map(|item| match item {
                        StreamItem::Usage(usage) => StreamItem::Usage(usage),
                        StreamItem::Event(piece) => {
                            let meta = meta
                                .get_or_insert_with(|| meta_of(piece.id.clone(), created, &model));
                            StreamItem::Event(text_response(meta, piece.text, piece.finish))
                        }
                    });
                    std::future::ready(Some(item))
                });
                Ok(Outcome::Stream(chunks.boxed()))
            }
        }
    }
}

impl Provider for AnthropicTextAdapter {
    /// The key travels as `x-api-key` (the reference's only credential).
    fn credentials_for(&self, key: &SecretValue) -> Option<ResolvedCredentials> {
        let raw = key.expose().trim();
        if raw.is_empty() {
            return None;
        }
        Some(ResolvedCredentials::Header {
            name: HeaderName::from_static(API_KEY_HEADER),
            value: SecretValue::new(raw.to_owned()),
        })
    }

    fn id(&self) -> ProviderId {
        ProviderId(PROVIDER_ID.to_owned())
    }

    fn offer(&self) -> ProviderOffer {
        ProviderOffer {
            display_name: "Anthropic text completions".to_owned(),
            base_url: Some(crate::API_BASE.to_owned()),
        }
    }

    /// The path of the endpoint was not found on that day, on a host that serves its successor.
    fn retirement(&self) -> Option<Retirement> {
        Some(Retirement::Unreachable {
            checked: jiff::civil::date(2026, 12, 30),
        })
    }

    fn capabilities(&self, _: &DeploymentView<'_>) -> Capabilities {
        let native = ProtocolSet::EMPTY
            .with(Protocol::Chat)
            .with(Protocol::TextCompletion);
        Capabilities {
            native,
            params: ParamMatrix {
                supported: SUPPORTED.iter().map(|name| (*name).to_owned()).collect(),
            },
            usage_source: native
                .iter()
                .map(|protocol| (protocol, UsageSource::Estimated))
                .collect(),
            max_batch: None,
            tokenizer: Some(TOKENIZER),
            count_tokens_native: false,
            assistant_prefill: true,
        }
    }

    /// `top_k` is the one field beyond the OpenAI request that is sent.
    fn accepted_extra(&self, protocol: Protocol, _: &DeploymentView<'_>) -> BTreeSet<String> {
        match protocol {
            Protocol::Chat | Protocol::TextCompletion => BTreeSet::from(["top_k".to_owned()]),
            _ => BTreeSet::new(),
        }
    }

    fn proven_zero_statuses(&self, _: &DeploymentView<'_>) -> BTreeSet<u16> {
        PROVEN_ZERO.into_iter().collect()
    }
}

impl CostBoundProvider for AnthropicTextAdapter {
    /// The input and output token prices first (ruling 118), then input = the counted prompt with
    /// the safety margin (else the context window) and output = the cap the call sends.
    ///
    /// Evidence (2026-12-11): the `/v1/complete` reference page is withdrawn
    /// (https://platform.claude.com/docs/en/api/complete redirects to the Messages guide). The last
    /// official SDK source that carried it,
    /// https://github.com/anthropics/anthropic-sdk-python/blob/5849d19d232842f2b11164d4974b0224a0d8268a/src/anthropic/types/completion_create_params.py,
    /// states `max_tokens_to_sample`: "The maximum number of tokens to generate before stopping.
    /// Note that our models may stop _before_ reaching this maximum. This parameter only specifies
    /// the absolute maximum number of tokens to generate."
    fn bound(
        &self,
        d: &DeploymentView<'_>,
        req: &FrozenRequest,
        price: &PriceVersion,
    ) -> Result<UpperBound, Unboundable> {
        let model = upstream_model_of(d.row, d.captured_model);
        let deps = &self.inner.deps;
        let entry = deps
            .prices
            .model_for(price, d.row, &self.id(), &model, req.priced_at)
            .ok_or(fail("cost", PRICE_MISSING))?;
        let ctx = PricingContext {
            at: deps.clock.now(),
            explicit_cache: false,
            price_version: *price,
        };
        let prices = &entry.lowered.prices;
        let adjustments = &entry.lowered.adjustments;
        let billed = BilledUnits::of(&Usage::estimated())
            .input_tokens()
            .output_tokens();
        require_prices(prices, adjustments, &billed, &ctx)?;
        let requested = match &req.body {
            FrozenBody::Chat(request) => request.max_completion_tokens.or(request.max_tokens),
            FrozenBody::Completions(request) => request.max_tokens,
            _ => return Err(fail("output_text", "protocol_not_served")),
        };
        let caps = &entry.capabilities;
        let output = output_cap(Some(sent_cap(requested, d)), None, caps.max_output_tokens)?;
        let counted = req
            .input_tokens
            .map(|tokens| apply_estimate_margin(tokens, deps.estimate_margin_permille))
            .transpose()?;
        let input = match (counted, caps.max_input_tokens) {
            (Some(counted), Some(window)) => counted.min(window),
            (Some(counted), None) => counted,
            (None, Some(window)) => window,
            (None, None) => return Err(fail("input_uncached", "missing_input")),
        };
        let inputs = BoundInputs {
            input_tokens: Some(input),
            output_cap: Some(output),
            n: 1,
            streaming: req.streaming,
            ..BoundInputs::default()
        };
        let usage = token_bound_usage(prices, adjustments, &inputs, &Usage::estimated(), &ctx)?;
        price_upper_bound(prices, adjustments, &usage, &ctx)
    }
}

impl ChatProvider for AnthropicTextAdapter {
    fn chat<'a>(
        &'a self,
        call: Call<'a, chat::Request>,
    ) -> CallResult<'a, chat::Response, chat::Chunk> {
        Box::pin(self.chat_call(call))
    }
}

impl CompletionProvider for AnthropicTextAdapter {
    fn complete<'a>(
        &'a self,
        call: Call<'a, completions::Request>,
    ) -> CallResult<'a, completions::Response, completions::Chunk> {
        Box::pin(self.completion_call(call))
    }
}
