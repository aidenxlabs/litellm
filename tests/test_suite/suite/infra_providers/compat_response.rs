//! Task 39: the response side of the six compat hooks (mistral, deepseek, xai, groq, fireworks_ai,
//! together_ai) and the price catalog pin of the built-in specs (D28). Upstream answers come from
//! `DocServer`, a local server that returns the fixed bodies below. Each body names its source.
//! "doc example, not recorded" means the shape and numbers follow the official page named at the
//! constant, read on 2026-11-06. "reference behaviour, not recorded" means the provider's page does
//! not show the case and the body follows the behaviour of the reference implementation
//! (`litellm/llms/<provider>/`). Recordings replace both in `e2e::recorded::compat`.

use std::collections::BTreeSet;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::Body as AxumBody;
use axum::extract::Request;
use axum::http::{Response, header};
use futures_util::StreamExt;
use http::HeaderMap;
use ipnet::IpNet;
use litellm_domain::cost::apply::{PricingContext, apply};
use litellm_domain::cost::catalog::CatalogEntry;
use litellm_domain::cost::version::{OverridesRevision, PriceVersion};
use litellm_domain::ids::{CatalogVersionId, DeploymentId, ModelGroupId};
use litellm_domain::router::policy::{DeploymentParams, Endpoint};
use litellm_domain::router::{Timeouts, UpstreamErrorClass};
use litellm_domain::usage::{ServiceTier, Usage, UsageSource};
use litellm_infra_http::{HttpClients, HttpConfig, UrlPolicy};
use litellm_infra_providers_compat::BUILTIN_SPECS;
use litellm_infra_providers_compat::adapter::{CompatAdapter, CompatDeps};
use litellm_infra_providers_compat::quirks::{
    CompatQuirks, QuirkCx, QuirkError, QuirkRegistry, UpstreamChunk, UpstreamResponse, UsageExtras,
    builtin_registry,
};
use litellm_infra_providers_compat::spec::{KnownIds, ProviderSpec};
use litellm_infra_providers_compat::validate::{SpecSet, validate};
use litellm_ports::clock::Clock;
use litellm_ports::config::DeploymentRow;
use litellm_ports::provider::{
    Call, ChatProvider, DeploymentView, EmbeddingsProvider, MessagesProvider, Outcome, PriceLookup,
    Protocol, ProtocolSet, ProviderId, ResolvedCredentials, ResponsesProvider, StreamItem,
    UpstreamError,
};
use litellm_protocol::{chat, completions, embeddings, messages, responses};
use litellm_util::secret::SecretValue;
use rust_decimal::Decimal;
use serde_json::{Value, json, value::RawValue};
use tokio_util::sync::CancellationToken;
use ulid::Ulid;
use url::Url;

use super::spec::{ARK_AUDIO_PRICED, entry_of};

const KEY: &str = "test-key";
const TOKENIZERS: [&str; 2] = litellm_infra_providers_openai::adapter::TOKENIZERS;
const INTERNAL_HOST: &str = "gpu-node-17.internal.example";

struct NoPrices;

impl PriceLookup for NoPrices {
    fn model(&self, _: &PriceVersion, _: &ProviderId, _: &str) -> Option<Arc<CatalogEntry>> {
        None
    }
}

struct FixedClock;

impl Clock for FixedClock {
    fn now(&self) -> jiff::Timestamp {
        "2026-11-06T02:00:00Z".parse().unwrap()
    }
}

fn specs() -> &'static SpecSet {
    static SET: OnceLock<SpecSet> = OnceLock::new();
    SET.get_or_init(|| {
        SpecSet::builtin(&TOKENIZERS, &litellm_infra_providers_openai::QUIRKS).unwrap()
    })
}

fn adapter(id: &str) -> CompatAdapter {
    adapter_capped(
        id,
        litellm_infra_providers_core::adapter::DEFAULT_MAX_RESPONSE_BYTES,
    )
}

/// The adapter of `id` reading at most `max_response_bytes` of a non-streaming answer.
fn adapter_capped(id: &str, max_response_bytes: usize) -> CompatAdapter {
    let net: IpNet = "127.0.0.0/8".parse().unwrap();
    let deps = CompatDeps {
        http: HttpClients::new(HttpConfig::default()).unwrap(),
        global_policy: UrlPolicy::with_allowed(vec![net]),
        quirks: builtin_registry(),
        prices: Arc::new(NoPrices),
        clock: Arc::new(FixedClock),
        estimate_margin_permille: 100,
        ids: Arc::new(litellm_app::UlidGen),
        max_response_bytes,
    };
    CompatAdapter::new(deps, Arc::clone(specs().get(id).unwrap())).unwrap()
}

fn row(provider: &str, base_url: &str, model: &str) -> DeploymentRow {
    DeploymentRow {
        id: DeploymentId::new(Ulid::new()),
        model_group_id: ModelGroupId::new(Ulid::new()),
        owner_org: None,
        provider: provider.to_owned(),
        endpoint: Endpoint::Url {
            base_url: Url::parse(base_url).unwrap(),
        },
        upstream_model: model.to_owned(),
        protocol: None,
        weight: 1,
        region: None,
        tags: Vec::new(),
        params: DeploymentParams::default(),
        credential_id: None,
        enabled: true,
        version: 1,
        rpm: None,
        tpm: None,
        ptu_count: None,
        cost_per_ptu_per_hour: None,
        subscription_account: None,

        lar1_type: None,
    }
}

struct Seen {
    body: Value,
}

/// A local upstream that records the request bodies and answers every request with one fixed
/// status and body.
struct DocServer {
    addr: SocketAddr,
    seen: Arc<Mutex<Vec<Seen>>>,
    task: tokio::task::JoinHandle<()>,
}

impl DocServer {
    async fn start(status: u16, content_type: &'static str, body: String) -> DocServer {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&seen);
        let app = Router::new().fallback(move |req: Request| {
            let log = Arc::clone(&log);
            let body = body.clone();
            async move {
                let bytes = axum::body::to_bytes(req.into_body(), usize::MAX)
                    .await
                    .unwrap();
                log.lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push(Seen {
                        body: serde_json::from_slice(&bytes).unwrap_or(Value::Null),
                    });
                Response::builder()
                    .status(status)
                    .header(header::CONTENT_TYPE, content_type)
                    .body(AxumBody::from(body))
                    .unwrap()
            }
        });
        let task = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        DocServer { addr, seen, task }
    }

    async fn json(status: u16, body: &Value) -> DocServer {
        DocServer::start(status, "application/json", body.to_string()).await
    }

    async fn sse(frames: &[Value]) -> DocServer {
        let mut body: String = frames.iter().map(|f| format!("data: {f}\n\n")).collect();
        body.push_str("data: [DONE]\n\n");
        DocServer::start(200, "text/event-stream", body).await
    }

    fn base(&self) -> String {
        format!("http://{}", self.addr)
    }

    fn requests(&self) -> Vec<Value> {
        self.seen
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .map(|s| s.body.clone())
            .collect()
    }
}

impl Drop for DocServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn credentials(adapter: &CompatAdapter) -> ResolvedCredentials {
    adapter
        .credentials_for(None, &SecretValue::new(KEY))
        .unwrap()
}

fn call<'a, R>(
    request: R,
    deployment: &'a DeploymentView<'a>,
    credentials: &'a ResolvedCredentials,
    span: &'a tracing::Span,
) -> Call<'a, R> {
    Call {
        request,
        deployment,
        credentials,
        timeouts: Timeouts::default(),
        request_budget: Instant::now() + Duration::from_secs(30),
        cancel: CancellationToken::new(),
        span,
        attempt_index: 0,
        session_id: None,
        client_headers: litellm_ports::provider::ClientHeaders::default(),
    }
}

fn chat_request(model: &str, extra: Value) -> chat::Request {
    let mut body = json!({"model": model, "messages": [{"role": "user", "content": "hi"}]});
    body.as_object_mut()
        .unwrap()
        .extend(extra.as_object().cloned().unwrap_or_default());
    serde_json::from_value(body).unwrap()
}

type ChatOutcome = Result<Outcome<chat::Response, chat::Chunk>, UpstreamError>;

async fn chat_outcome(provider: &str, server: &DocServer, req: chat::Request) -> ChatOutcome {
    chat_with(&adapter(provider), provider, server, req).await
}

async fn chat_with(
    adapter: &CompatAdapter,
    provider: &str,
    server: &DocServer,
    req: chat::Request,
) -> ChatOutcome {
    let row = row(provider, &server.base(), &req.model);
    let base = Url::parse(&server.base()).unwrap();
    let view = DeploymentView {
        row: &row,
        captured_model: None,
        base_url: &base,
        client_base: false,
        provider_params: &row.params.provider,
        flags: None,
    };
    let creds = credentials(adapter);
    let span = tracing::Span::none();
    adapter.chat(call(req, &view, &creds, &span)).await
}

/// The refusal of an answer that is not the protocol's shape: a server failure after the request
/// was sent, with nothing of the upstream's answer carried along.
fn malformed_answer() -> UpstreamError {
    UpstreamError {
        class: UpstreamErrorClass::Server,
        status: None,
        provider_code: None,
        retry_after: None,
        sent: true,
    }
}

async fn complete(provider: &str, server: &DocServer, req: chat::Request) -> (Value, Usage) {
    match chat_outcome(provider, server, req).await.unwrap() {
        Outcome::Complete(resp, usage) => (serde_json::to_value(resp).unwrap(), usage),
        Outcome::Stream(_) => panic!("a stream"),
    }
}

async fn streamed(
    provider: &str,
    server: &DocServer,
    req: chat::Request,
) -> (Vec<Value>, Option<Usage>) {
    let Outcome::Stream(mut stream) = chat_outcome(provider, server, req).await.unwrap() else {
        panic!("not a stream")
    };
    let mut chunks = Vec::new();
    let mut usage = None;
    while let Some(item) = stream.next().await {
        match item.unwrap() {
            StreamItem::Event(chunk) => chunks.push(serde_json::to_value(chunk).unwrap()),
            StreamItem::Usage(u) => usage = Some(u),
        }
    }
    (chunks, usage)
}

fn completion(message: Value, finish: Value, usage: Value, extra: Value) -> Value {
    let mut body = json!({
        "id": "chatcmpl-1", "object": "chat.completion", "created": 1_793_084_842_u64,
        "model": "m",
        "choices": [{"index": 0, "message": message, "finish_reason": finish}],
        "usage": usage
    });
    body.as_object_mut()
        .unwrap()
        .extend(extra.as_object().cloned().unwrap_or_default());
    body
}

fn chunk_frame(delta: Value, finish: Value, extra: Value) -> Value {
    let mut frame = json!({
        "id": "chatcmpl-1", "object": "chat.completion.chunk", "created": 1_793_084_842_u64,
        "model": "m", "choices": [{"index": 0, "delta": delta, "finish_reason": finish}]
    });
    frame
        .as_object_mut()
        .unwrap()
        .extend(extra.as_object().cloned().unwrap_or_default());
    frame
}

fn plain_usage() -> Value {
    json!({"prompt_tokens": 10, "completion_tokens": 20, "total_tokens": 30})
}

fn hook_cx<'a>(spec: &'a litellm_infra_providers_compat::spec::ValidatedSpec) -> QuirkCx<'a> {
    QuirkCx {
        spec,
        protocol: Protocol::Chat,
        model: "m",
        flags: litellm_ports::provider::ModelFlags::default(),
    }
}

fn chat_response(body: Value) -> chat::Response {
    serde_json::from_value(body).unwrap()
}

fn rewritten(id: &str, resp: chat::Response) -> Value {
    let spec = specs().get(id).unwrap();
    let hook = builtin_registry().get(id).unwrap();
    let mut wrapped = UpstreamResponse::Chat(resp);
    hook.rewrite_response(&hook_cx(spec), &mut wrapped).unwrap();
    let UpstreamResponse::Chat(resp) = wrapped else {
        panic!("protocol changed")
    };
    serde_json::to_value(resp).unwrap()
}

fn rewritten_chunk(id: &str, frame: Value) -> Value {
    let spec = specs().get(id).unwrap();
    let hook = builtin_registry().get(id).unwrap();
    let mut wrapped = UpstreamChunk::Chat(serde_json::from_value::<chat::Chunk>(frame).unwrap());
    hook.rewrite_chunk(&hook_cx(spec), &mut wrapped).unwrap();
    let UpstreamChunk::Chat(chunk) = wrapped else {
        panic!("protocol changed")
    };
    serde_json::to_value(chunk).unwrap()
}

/// xAI reference behaviour, not recorded: a tool call comes back with `finish_reason: ""`
/// (`litellm/llms/xai/chat/transformation.py`, `_fix_choice_finish_reason_for_tool_calls`).
fn xai_tool_call_message() -> Value {
    json!({"role": "assistant", "content": null, "tool_calls": [{
        "id": "call_1", "type": "function",
        "function": {"name": "get_weather", "arguments": "{\"city\":\"Paris\"}"}
    }]})
}

#[tokio::test]
async fn xai_empty_finish_reason_beside_tool_calls_becomes_tool_calls() {
    let server = DocServer::json(
        200,
        &completion(xai_tool_call_message(), json!(""), plain_usage(), json!({})),
    )
    .await;
    let (body, _) = complete("xai", &server, chat_request("grok-4", json!({}))).await;
    assert_eq!(body["choices"][0]["finish_reason"], json!("tool_calls"));
    assert_eq!(
        body["choices"][0]["message"]["tool_calls"][0]["function"]["name"],
        json!("get_weather")
    );
}

#[tokio::test]
async fn xai_finish_reasons_that_are_not_empty_or_have_no_tool_calls_are_kept() {
    let with_text = json!({"role": "assistant", "content": "hello"});
    let server = DocServer::json(
        200,
        &completion(with_text, json!(""), plain_usage(), json!({})),
    )
    .await;
    let (body, _) = complete("xai", &server, chat_request("grok-4", json!({}))).await;
    assert_eq!(body["choices"][0]["finish_reason"], json!(""));

    let server = DocServer::json(
        200,
        &completion(
            xai_tool_call_message(),
            json!("length"),
            plain_usage(),
            json!({}),
        ),
    )
    .await;
    let (body, _) = complete("xai", &server, chat_request("grok-4", json!({}))).await;
    assert_eq!(body["choices"][0]["finish_reason"], json!("length"));
}

#[tokio::test]
async fn a_non_streaming_answer_above_the_configured_response_cap_fails_the_attempt() {
    let padded = json!({"role": "assistant", "content": "x".repeat(4096)});
    let server = DocServer::json(
        200,
        &completion(padded, json!("stop"), plain_usage(), json!({})),
    )
    .await;
    let capped = adapter_capped("xai", 1024);
    let refused = chat_with(&capped, "xai", &server, chat_request("grok-4", json!({}))).await;
    assert!(
        refused.is_err(),
        "a body above the cap is never read whole nor truncated into an answer"
    );
    let roomy = adapter_capped("xai", 64 * 1024);
    let served = chat_with(&roomy, "xai", &server, chat_request("grok-4", json!({}))).await;
    assert!(matches!(served, Ok(Outcome::Complete(..))));
}

#[test]
fn xai_chat_reasoning_tokens_are_folded_into_completion_tokens() {
    let usage = json!({
        "prompt_tokens": 32, "completion_tokens": 9, "total_tokens": 151,
        "completion_tokens_details": {"reasoning_tokens": 110}
    });
    let body = rewritten(
        "xai",
        chat_response(completion(
            json!({"role": "assistant", "content": "x"}),
            json!("stop"),
            usage,
            json!({}),
        )),
    );
    assert_eq!(body["usage"]["completion_tokens"], json!(119));
    assert_eq!(body["usage"]["total_tokens"], json!(151));
    assert_eq!(
        body["usage"]["completion_tokens_details"]["reasoning_tokens"],
        json!(110)
    );
}

#[test]
fn xai_chat_usage_that_already_folds_or_does_not_add_up_is_left_alone() {
    let message = json!({"role": "assistant", "content": "x"});
    for (completion_tokens, total) in [(119, 151), (9, 160)] {
        let usage = json!({
            "prompt_tokens": 32, "completion_tokens": completion_tokens, "total_tokens": total,
            "completion_tokens_details": {"reasoning_tokens": 110}
        });
        let body = rewritten(
            "xai",
            chat_response(completion(message.clone(), json!("stop"), usage, json!({}))),
        );
        assert_eq!(
            body["usage"]["completion_tokens"],
            json!(completion_tokens),
            "total {total}"
        );
    }
}

/// xAI responses reference, https://docs.x.ai/docs/api-reference (Responses example usage),
/// doc example, not recorded, read 2026-11-06: `input_tokens` 32, `output_tokens` 9,
/// `reasoning_tokens` 110 and `total_tokens` 151, so reasoning is counted beside the output.
#[test]
fn xai_responses_reasoning_tokens_are_folded_into_output_tokens() {
    let resp: responses::Response = serde_json::from_value(json!({
        "id": "resp_1", "model": "grok-4", "object": "response", "status": "completed",
        "output": [],
        "usage": {
            "input_tokens": 32, "input_tokens_details": {"cached_tokens": 8},
            "output_tokens": 9, "output_tokens_details": {"reasoning_tokens": 110},
            "total_tokens": 151
        }
    }))
    .unwrap();
    let spec = specs().get("xai").unwrap();
    let hook = builtin_registry().get("xai").unwrap();
    let cx = QuirkCx {
        spec,
        protocol: Protocol::Responses,
        model: "grok-4",
        flags: litellm_ports::provider::ModelFlags::default(),
    };
    let mut wrapped = UpstreamResponse::Responses(resp);
    let report = hook.rewrite_response(&cx, &mut wrapped).unwrap();
    let UpstreamResponse::Responses(resp) = wrapped else {
        panic!("protocol changed")
    };
    let body = serde_json::to_value(resp).unwrap();
    assert_eq!(body["usage"]["output_tokens"], json!(119));
    assert_eq!(body["usage"]["total_tokens"], json!(151));
    assert_eq!(report.rewritten, ["usage.output_tokens"]);
}

#[tokio::test]
async fn xai_stream_usage_is_folded_and_a_finish_with_tool_calls_is_fixed() {
    let usage = json!({
        "prompt_tokens": 32, "completion_tokens": 9, "total_tokens": 151,
        "completion_tokens_details": {"reasoning_tokens": 110}
    });
    let last = rewritten_chunk(
        "xai",
        json!({
            "id": "c", "object": "chat.completion.chunk", "model": "m", "choices": [],
            "usage": usage
        }),
    );
    assert_eq!(last["usage"]["completion_tokens"], json!(119));
    let finish = rewritten_chunk(
        "xai",
        chunk_frame(
            json!({"tool_calls": [{"index": 0, "id": "call_1", "type": "function",
                "function": {"name": "f", "arguments": "{}"}}]}),
            json!(""),
            json!({}),
        ),
    );
    assert_eq!(finish["choices"][0]["finish_reason"], json!("tool_calls"));
    let stop = rewritten_chunk("xai", chunk_frame(json!({}), json!(""), json!({})));
    assert_eq!(stop["choices"][0]["finish_reason"], json!(""));
}

fn json_schema_request(model: &str) -> chat::Request {
    chat_request(
        model,
        json!({
            "stream": true,
            "response_format": {"type": "json_schema", "json_schema": {
                "name": "answer",
                "schema": {"type": "object", "properties": {"city": {"type": "string"}}}
            }}
        }),
    )
}

/// Groq structured outputs, https://console.groq.com/docs/structured-outputs: a model outside the
/// native list answers the forced `litellm_json_response` function. Reference behaviour, not recorded.
fn groq_json_tool_completion() -> Value {
    completion(
        json!({"role": "assistant", "content": null, "tool_calls": [{
            "id": "call_9", "type": "function",
            "function": {"name": "litellm_json_response", "arguments": "{\"city\":\"Paris\"}"}
        }]}),
        json!("tool_calls"),
        json!({"prompt_tokens": 40, "completion_tokens": 8, "total_tokens": 48}),
        json!({}),
    )
}

#[tokio::test]
async fn groq_fake_stream_restores_the_schema_answer_as_content() {
    let server = DocServer::json(200, &groq_json_tool_completion()).await;
    let (chunks, usage) = streamed(
        "groq",
        &server,
        json_schema_request("llama-3.3-70b-versatile"),
    )
    .await;
    let sent = server.requests();
    assert_eq!(
        sent[0]["stream"],
        json!(false),
        "the upstream call is unstreamed"
    );
    assert_eq!(chunks.len(), 1);
    let choice = &chunks[0]["choices"][0];
    assert_eq!(choice["delta"]["content"], json!("{\"city\":\"Paris\"}"));
    assert!(choice["delta"].get("tool_calls").is_none());
    assert_eq!(choice["finish_reason"], json!("stop"));
    let usage = usage.unwrap();
    assert_eq!((usage.input_uncached, usage.output_text), (40, 8));
}

#[tokio::test]
async fn groq_non_stream_schema_answer_is_content_and_real_tool_calls_stay() {
    let server = DocServer::json(200, &groq_json_tool_completion()).await;
    let mut req = json_schema_request("llama-3.3-70b-versatile");
    req.stream = Some(false);
    let (body, _) = complete("groq", &server, req).await;
    assert_eq!(
        body["choices"][0]["message"]["content"],
        json!("{\"city\":\"Paris\"}")
    );
    assert!(body["choices"][0]["message"].get("tool_calls").is_none());

    let real = completion(
        json!({"role": "assistant", "content": null, "tool_calls": [{
            "id": "call_2", "type": "function",
            "function": {"name": "get_weather", "arguments": "{}"}
        }]}),
        json!("tool_calls"),
        plain_usage(),
        json!({}),
    );
    let server = DocServer::json(200, &real).await;
    let (body, _) = complete(
        "groq",
        &server,
        chat_request("llama-3.3-70b-versatile", json!({})),
    )
    .await;
    assert_eq!(
        body["choices"][0]["message"]["tool_calls"][0]["function"]["name"],
        json!("get_weather")
    );
    assert_eq!(body["choices"][0]["finish_reason"], json!("tool_calls"));
}

/// Groq reasoning, https://console.groq.com/docs/reasoning, doc example, not recorded, read
/// 2026-11-06: `parsed` format puts the reasoning in `message.reasoning`. `x_groq` and the unknown
/// service tier are reference behaviour, not recorded.
#[tokio::test]
async fn groq_reasoning_tier_and_envelope_are_normalized_for_the_client() {
    let body = completion(
        json!({"role": "assistant", "content": "answer", "reasoning": "thinking it over"}),
        json!("stop"),
        plain_usage(),
        json!({"service_tier": "on_demand",
            "x_groq": {"id": "req_01", "node": INTERNAL_HOST}}),
    );
    let server = DocServer::json(200, &body).await;
    let (out, _) = complete(
        "groq",
        &server,
        chat_request("openai/gpt-oss-20b", json!({})),
    )
    .await;
    let message = &out["choices"][0]["message"];
    assert_eq!(message["reasoning_content"], json!("thinking it over"));
    assert!(message.get("reasoning").is_none());
    assert_eq!(out["service_tier"], json!("auto"));
    assert_eq!(out["x_groq"], json!({"id": "req_01"}));
    assert!(!out.to_string().contains(INTERNAL_HOST));
}

#[tokio::test]
async fn groq_stream_chunks_carry_reasoning_content_and_only_the_request_id() {
    let frames = [
        chunk_frame(
            json!({"role": "assistant", "reasoning": "step"}),
            json!(null),
            json!({"x_groq": {"id": "req_01", "node": INTERNAL_HOST}}),
        ),
        chunk_frame(json!({"content": "done"}), json!("stop"), json!({})),
    ];
    let server = DocServer::sse(&frames).await;
    let (chunks, _) = streamed(
        "groq",
        &server,
        chat_request("openai/gpt-oss-20b", json!({"stream": true})),
    )
    .await;
    assert_eq!(
        chunks[0]["choices"][0]["delta"]["reasoning_content"],
        json!("step")
    );
    assert!(chunks[0]["choices"][0]["delta"].get("reasoning").is_none());
    assert_eq!(chunks[0]["x_groq"], json!({"id": "req_01"}));
    assert!(
        !serde_json::to_string(&chunks)
            .unwrap()
            .contains(INTERNAL_HOST)
    );
}

/// DeepSeek chat completion, https://api-docs.deepseek.com/api/create-chat-completion, doc
/// example, not recorded, read 2026-11-06: `prompt_cache_hit_tokens + prompt_cache_miss_tokens =
/// prompt_tokens`. The numbers are a cache hit variant of the page's example, without
/// `prompt_tokens_details`.
fn deepseek_cached_usage() -> Value {
    json!({
        "prompt_tokens": 100, "completion_tokens": 11, "total_tokens": 111,
        "prompt_cache_hit_tokens": 64, "prompt_cache_miss_tokens": 36
    })
}

#[tokio::test]
async fn deepseek_cache_hit_and_miss_are_metered_apart() {
    let server = DocServer::json(
        200,
        &completion(
            json!({"role": "assistant", "content": "Hello!"}),
            json!("stop"),
            deepseek_cached_usage(),
            json!({}),
        ),
    )
    .await;
    let (_, usage) = complete(
        "deepseek",
        &server,
        chat_request("deepseek-chat", json!({})),
    )
    .await;
    assert_eq!((usage.cache_read, usage.input_uncached), (64, 36));
    assert_eq!(usage.output_text, 11);
}

#[test]
fn deepseek_usage_extras_name_the_cache_counters() {
    let hook = builtin_registry().get("deepseek").unwrap();
    let raw = RawValue::from_string(deepseek_cached_usage().to_string()).unwrap();
    let extras = hook.usage_extras(&raw).unwrap();
    assert_eq!(
        extras.counts.into_iter().collect::<Vec<_>>(),
        [
            ("cache_read".to_owned(), 64),
            ("input_uncached".to_owned(), 36)
        ]
    );
    let one = RawValue::from_string(json!({"prompt_cache_hit_tokens": 4}).to_string()).unwrap();
    assert!(
        hook.usage_extras(&one).unwrap().counts.is_empty(),
        "hit without miss is not a split"
    );
    let none = RawValue::from_string(plain_usage().to_string()).unwrap();
    assert!(hook.usage_extras(&none).unwrap().counts.is_empty());
    let bad = RawValue::from_string(json!({"prompt_cache_hit_tokens": "x"}).to_string()).unwrap();
    assert!(hook.usage_extras(&bad).is_err());
    let not_object = RawValue::from_string("[1]".to_owned()).unwrap();
    assert!(hook.usage_extras(&not_object).is_err());
    assert_eq!(
        specs().get("deepseek").unwrap().spec().usage.extras,
        ["cache_read", "input_uncached"]
    );
}

/// Fireworks chat completions, https://docs.fireworks.ai/api-reference/post-chatcompletions, doc
/// example, not recorded, read 2026-11-06 (the page builds its example from the schema, values
/// are illustrative): opt-in `perf_metrics`, `prompt_token_ids`, `token_ids`, `raw_output`.
fn fireworks_debug_completion() -> Value {
    completion(
        json!({"role": "assistant", "content": "Hello!"}),
        json!("stop"),
        json!({"prompt_tokens": 3, "total_tokens": 5, "completion_tokens": 2}),
        json!({
            "perf_metrics": {"server-time-to-first-token": 0.21, "node": INTERNAL_HOST},
            "prompt_token_ids": [1, 2, 3]
        }),
    )
    .as_object()
    .cloned()
    .map(|mut body| {
        body["choices"][0]["token_ids"] = json!([9906, 0]);
        body["choices"][0]["raw_output"] = json!({"completion": "Hello!"});
        Value::Object(body)
    })
    .unwrap()
}

#[tokio::test]
async fn fireworks_debug_fields_do_not_reach_the_client() {
    let server = DocServer::json(200, &fireworks_debug_completion()).await;
    let (out, _) = complete(
        "fireworks_ai",
        &server,
        chat_request(
            "accounts/fireworks/models/llama-v3p1-8b-instruct",
            json!({}),
        ),
    )
    .await;
    for name in ["perf_metrics", "prompt_token_ids"] {
        assert!(out.get(name).is_none(), "{name}");
    }
    for name in ["token_ids", "raw_output"] {
        assert!(out["choices"][0].get(name).is_none(), "{name}");
    }
    assert_eq!(out["choices"][0]["message"]["content"], json!("Hello!"));
    assert!(!out.to_string().contains(INTERNAL_HOST));
}

#[tokio::test]
async fn fireworks_stream_chunks_drop_debug_fields() {
    let mut last = chunk_frame(
        json!({"content": "!", "internal_content": {"token_ids": [1]}}),
        json!("stop"),
        json!({"perf_metrics": {"node": INTERNAL_HOST}, "prompt_token_ids": [1]}),
    );
    last["choices"][0]["token_ids"] = json!([1]);
    let server = DocServer::sse(&[last]).await;
    let (chunks, _) = streamed(
        "fireworks_ai",
        &server,
        chat_request("accounts/fireworks/models/m", json!({"stream": true})),
    )
    .await;
    let text = serde_json::to_string(&chunks).unwrap();
    for name in [
        "perf_metrics",
        "prompt_token_ids",
        "token_ids",
        "internal_content",
    ] {
        assert!(!text.contains(name), "{name}");
    }
}

#[tokio::test]
async fn fireworks_schema_sent_as_a_tool_comes_back_as_content() {
    let server = DocServer::json(200, &groq_json_tool_completion()).await;
    let req = chat_request(
        "accounts/fireworks/models/m",
        json!({
            "tools": [{"type": "function", "function": {"name": "get_weather", "parameters": {}}}],
            "response_format": {"type": "json_schema", "json_schema": {
                "name": "answer", "schema": {"type": "object"}
            }}
        }),
    );
    let (out, _) = complete("fireworks_ai", &server, req).await;
    assert_eq!(
        out["choices"][0]["message"]["content"],
        json!("{\"city\":\"Paris\"}")
    );
    assert!(out["choices"][0]["message"].get("tool_calls").is_none());
    assert_eq!(out["choices"][0]["finish_reason"], json!("stop"));
}

#[test]
fn fireworks_completions_drop_debug_fields() {
    let resp: completions::Response = serde_json::from_value(json!({
        "id": "c", "object": "text_completion", "created": 1, "model": "m",
        "choices": [{"text": "a", "index": 0, "finish_reason": "stop",
            "raw_output": {"completion": "a"}, "token_ids": [1]}],
        "perf_metrics": {"node": INTERNAL_HOST}, "prompt_token_ids": [1]
    }))
    .unwrap();
    let spec = specs().get("fireworks_ai").unwrap();
    let hook = builtin_registry().get("fireworks_ai").unwrap();
    let cx = QuirkCx {
        spec,
        protocol: Protocol::TextCompletion,
        model: "m",
        flags: litellm_ports::provider::ModelFlags::default(),
    };
    let mut wrapped = UpstreamResponse::Completions(resp);
    hook.rewrite_response(&cx, &mut wrapped).unwrap();
    let UpstreamResponse::Completions(resp) = wrapped else {
        panic!("protocol changed")
    };
    let text = serde_json::to_string(&resp).unwrap();
    for name in [
        "perf_metrics",
        "prompt_token_ids",
        "token_ids",
        "raw_output",
    ] {
        assert!(!text.contains(name), "{name}");
    }
}

/// Together reasoning, https://docs.together.ai/docs/inference/chat/reasoning, doc example, not
/// recorded, read 2026-11-06: GPT-OSS and DeepSeek V4 Pro put the text in `message.reasoning`
/// (and `delta.reasoning`), other models in `reasoning_content`.
#[tokio::test]
async fn together_reasoning_becomes_reasoning_content() {
    let server = DocServer::json(
        200,
        &completion(
            json!({"role": "assistant", "content": "9.9 is bigger than 9.11.", "reasoning": "..."}),
            json!("stop"),
            plain_usage(),
            json!({}),
        ),
    )
    .await;
    let (out, _) = complete(
        "together_ai",
        &server,
        chat_request("openai/gpt-oss-20b", json!({})),
    )
    .await;
    assert_eq!(
        out["choices"][0]["message"]["reasoning_content"],
        json!("...")
    );
    assert!(out["choices"][0]["message"].get("reasoning").is_none());

    let frames = [chunk_frame(
        json!({"reasoning": "hm"}),
        json!(null),
        json!({}),
    )];
    let server = DocServer::sse(&frames).await;
    let (chunks, _) = streamed(
        "together_ai",
        &server,
        chat_request("openai/gpt-oss-20b", json!({"stream": true})),
    )
    .await;
    assert_eq!(
        chunks[0]["choices"][0]["delta"]["reasoning_content"],
        json!("hm")
    );
    assert!(chunks[0]["choices"][0]["delta"].get("reasoning").is_none());
}

#[test]
fn together_keeps_reasoning_content_that_is_already_there() {
    let out = rewritten(
        "together_ai",
        chat_response(completion(
            json!({"role": "assistant", "content": "x", "reasoning_content": "own",
                "reasoning": "other"}),
            json!("stop"),
            plain_usage(),
            json!({}),
        )),
    );
    assert_eq!(
        out["choices"][0]["message"]["reasoning_content"],
        json!("own")
    );
    assert!(out["choices"][0]["message"].get("reasoning").is_none());
}

fn classify(id: &str, status: u16, body: &Value) -> Option<UpstreamErrorClass> {
    let spec = specs().get(id).unwrap();
    let hook = builtin_registry().get(id).unwrap();
    hook.classify_error(
        &hook_cx(spec),
        status,
        &HeaderMap::new(),
        body.to_string().as_bytes(),
    )
}

const PART_D_QUIRKS: [&str; 20] = [
    "bigmodel",
    "byteplus",
    "chatgpt",
    "deepinfra",
    "docker_model_runner",
    "friendliai",
    "github_copilot",
    "heroku",
    "hosted_vllm",
    "huggingface",
    "modelscope",
    "moonshot",
    "ovhcloud",
    "perplexity",
    "sambanova",
    "snowflake",
    "tencent",
    "text-completion-codestral",
    "volcengine",
    "zai",
];

const SIX: [&str; 6] = [
    "mistral",
    "deepseek",
    "xai",
    "groq",
    "fireworks_ai",
    "together_ai",
];

/// Reference behaviour, not recorded: the context limit text of the OpenAI-shaped providers
/// (`litellm_core_utils/exception_mapping_utils.py`, `is_error_str_context_window_exceeded`).
#[test]
fn context_window_errors_are_classified_by_code_and_known_phrases() {
    let by_message = json!({"error": {"message":
        "This model's maximum context length is 131072 tokens. However, you requested 200000"}});
    let by_code = json!({"error": {"code": "context_length_exceeded", "message": "too long"}});
    let together = json!({"error": "`inputs` tokens + `max_new_tokens` must be <= 8193."});
    for id in SIX {
        for body in [&by_message, &by_code, &together] {
            assert_eq!(
                classify(id, 400, body),
                Some(UpstreamErrorClass::ContextWindow),
                "{id} {body}"
            );
        }
    }
}

#[test]
fn other_errors_fall_back_to_the_spec_rules() {
    let generic = json!({"error": {"message": "invalid temperature"}});
    let overflow = json!({"error": {"message": "maximum context length is 10"}});
    for id in SIX {
        assert_eq!(classify(id, 400, &generic), None, "{id}");
        assert_eq!(
            classify(id, 500, &overflow),
            None,
            "{id}: only a client error is a limit"
        );
        assert_eq!(classify(id, 429, &overflow), None, "{id}");
        let spec = specs().get(id).unwrap();
        let hook = builtin_registry().get(id).unwrap();
        let raw = hook.classify_error(&hook_cx(spec), 400, &HeaderMap::new(), b"not json");
        assert_eq!(raw, None, "{id}");
    }
    let param = json!({"error": "context_length_exceeded_behavior must be one of"});
    assert_eq!(classify("together_ai", 400, &param), None);
    assert_eq!(
        classify("together_ai", 524, &json!({})),
        Some(UpstreamErrorClass::Timeout)
    );
    assert_eq!(classify("mistral", 524, &json!({})), None);
}

#[tokio::test]
async fn an_upstream_error_reaches_the_gateway_as_a_class_without_its_text() {
    let body = json!({"error": {"message": format!(
        "This model's maximum context length is 8192 tokens, served by {INTERNAL_HOST}")}});
    let server = DocServer::json(400, &body).await;
    let Err(err) = chat_outcome(
        "mistral",
        &server,
        chat_request("mistral-small-latest", json!({})),
    )
    .await
    else {
        panic!("expected an error")
    };
    assert_eq!(err.class, UpstreamErrorClass::ContextWindow);
    assert_eq!(err.status, Some(400));
    assert!(err.sent);
    assert!(!format!("{err:?}").contains(INTERNAL_HOST));
}

/// The hooks a built-in spec is validated with: those of this crate when the `quirks` it names is
/// registered here, else the native adapters' ones.
fn registry_of(spec: &ProviderSpec) -> &'static QuirkRegistry {
    let ours = spec
        .quirks
        .as_deref()
        .is_some_and(|hook| builtin_registry().contains_key(hook));
    if ours {
        builtin_registry()
    } else {
        &litellm_infra_providers_openai::QUIRKS
    }
}

#[test]
fn builtin_specs_pin_every_provider_spec() {
    let ids: BTreeSet<&str> = BUILTIN_SPECS.iter().map(|(id, _)| *id).collect();
    let quirked = [
        "azure",
        "bigmodel",
        "byteplus",
        "chatgpt",
        "deepinfra",
        "docker_model_runner",
        "deepseek",
        "fireworks_ai",
        "friendliai",
        "github_copilot",
        "groq",
        "heroku",
        "hosted_vllm",
        "huggingface",
        "mistral",
        "modelscope",
        "moonshot",
        "openai",
        "ovhcloud",
        "perplexity",
        "sambanova",
        "snowflake",
        "tencent",
        "text-completion-codestral",
        "together_ai",
        "volcengine",
        "xai",
        "zai",
    ];
    assert!(quirked.iter().all(|id| ids.contains(id)));
    let config_only: BTreeSet<&str> = ids
        .iter()
        .copied()
        .filter(|id| !quirked.contains(id))
        .collect();
    for (id, text) in BUILTIN_SPECS
        .iter()
        .filter(|(id, _)| config_only.contains(id))
    {
        assert_eq!(
            ProviderSpec::from_toml(text).unwrap().family,
            litellm_infra_providers_compat::spec::Family::CompatConfig,
            "{id}"
        );
    }
    let stored = specs().stored();
    let stored_ids: BTreeSet<&str> = stored.iter().map(|s| s.spec_id.as_str()).collect();
    assert_eq!(stored_ids, ids);
    let served: BTreeSet<&str> = specs().iter().map(|s| s.spec().id.as_str()).collect();
    let expected: BTreeSet<&str> = SIX
        .iter()
        .copied()
        .chain(PART_D_QUIRKS)
        .chain(config_only.iter().copied())
        .collect();
    assert_eq!(served, expected, "openai and azure have their own adapters");
    for row in &stored {
        let spec = ProviderSpec::from_toml(&row.content).unwrap();
        let registry = registry_of(&spec);
        let valid = validate(spec, &KnownIds::default(), &TOKENIZERS, registry).unwrap();
        assert_eq!(row.spec_hash, valid.hash(), "{}", row.spec_id);
    }
}

#[test]
fn a_spec_change_moves_the_pinned_hash() {
    let stored = specs().stored();
    for (id, from, to) in [
        (
            "openai",
            "display_name = \"OpenAI\"",
            "display_name = \"OpenAI 2\"",
        ),
        (
            "deepseek",
            "proven_zero = [400, 401, 402, 422, 429]",
            "proven_zero = [400, 401, 402, 429]",
        ),
    ] {
        let row = stored.iter().find(|s| s.spec_id == id).unwrap();
        assert!(row.content.contains(from), "{id} lacks {from:?}");
        let spec = ProviderSpec::from_toml(&row.content.replacen(from, to, 1)).unwrap();
        let registry = registry_of(&spec);
        let valid = validate(spec, &KnownIds::default(), &TOKENIZERS, registry).unwrap();
        assert_ne!(valid.hash(), row.spec_hash, "{id}");
    }
}

/// xAI Responses usage, https://docs.x.ai/docs/api-reference (Responses example), doc example,
/// not recorded, read 2026-11-06: input 32 (8 cached), output 9, reasoning 110, total 151.
fn xai_responses_body() -> Value {
    json!({
        "id": "resp_1", "model": "grok-4", "object": "response", "status": "completed",
        "output": [],
        "usage": {
            "input_tokens": 32, "input_tokens_details": {"cached_tokens": 8},
            "output_tokens": 9, "output_tokens_details": {"reasoning_tokens": 110},
            "total_tokens": 151
        }
    })
}

#[tokio::test]
async fn xai_responses_bill_reasoning_beside_the_output() {
    let server = DocServer::json(200, &xai_responses_body()).await;
    let adapter = adapter("xai");
    let row = row("xai", &server.base(), "grok-4");
    let base = Url::parse(&server.base()).unwrap();
    let view = DeploymentView {
        row: &row,
        captured_model: None,
        base_url: &base,
        client_base: false,
        provider_params: &row.params.provider,
        flags: None,
    };
    let creds = credentials(&adapter);
    let span = tracing::Span::none();
    let req: responses::Request =
        serde_json::from_value(json!({"model": "grok-4", "input": "hi"})).unwrap();
    let Ok(Outcome::Complete(resp, usage)) =
        adapter.responses(call(req, &view, &creds, &span)).await
    else {
        panic!("expected a complete response")
    };
    assert_eq!(
        (
            usage.input_uncached,
            usage.cache_read,
            usage.output_text,
            usage.output_reasoning
        ),
        (24, 8, 9, 110)
    );
    assert_eq!(
        serde_json::to_value(resp).unwrap()["usage"]["output_tokens"],
        json!(119)
    );
}

#[tokio::test]
async fn xai_chat_bills_reasoning_beside_the_output_and_refuses_an_unfitting_total() {
    let usage = json!({
        "prompt_tokens": 32, "completion_tokens": 9, "total_tokens": 151,
        "completion_tokens_details": {"reasoning_tokens": 110}
    });
    let body = completion(
        json!({"role": "assistant", "content": "x"}),
        json!("stop"),
        usage,
        json!({}),
    );
    let server = DocServer::json(200, &body).await;
    let (_, usage) = complete("xai", &server, chat_request("grok-4", json!({}))).await;
    assert_eq!(
        (
            usage.input_uncached,
            usage.output_text,
            usage.output_reasoning
        ),
        (32, 9, 110)
    );

    let odd = json!({
        "prompt_tokens": 32, "completion_tokens": 9, "total_tokens": 7,
        "completion_tokens_details": {"reasoning_tokens": 110}
    });
    let server = DocServer::json(
        200,
        &completion(
            json!({"role": "assistant", "content": "x"}),
            json!("stop"),
            odd,
            json!({}),
        ),
    )
    .await;
    assert!(
        chat_outcome("xai", &server, chat_request("grok-4", json!({})))
            .await
            .is_err()
    );
}

struct Probe;

impl CompatQuirks for Probe {
    fn id(&self) -> &'static str {
        "probe"
    }

    fn protocols(&self) -> ProtocolSet {
        ProtocolSet::EMPTY
            .with(Protocol::Chat)
            .with(Protocol::Embeddings)
    }

    fn usage_extras(&self, raw: &RawValue) -> Result<UsageExtras, QuirkError> {
        let value: Value = serde_json::from_str(raw.get()).unwrap();
        let counts = value["probe"]
            .as_object()
            .map(|meters| {
                meters
                    .iter()
                    .map(|(name, count)| (name.clone(), count.as_u64().unwrap()))
                    .collect()
            })
            .unwrap_or_default();
        Ok(UsageExtras { counts })
    }
}

static PROBE: Probe = Probe;

static PROBE_QUIRKS: QuirkRegistry = phf::phf_map! { "probe" => &PROBE };

fn probe_adapter(extras: &str) -> CompatAdapter {
    let text = BUILTIN_SPECS
        .iter()
        .find(|(id, _)| *id == "mistral")
        .map(|(_, text)| {
            text.replace("id = \"mistral\"", "id = \"probe\"")
                .replace("quirks = \"mistral\"", "quirks = \"probe\"")
                .replace(
                    "mapping = \"openai_chat\"",
                    &format!("mapping = \"openai_chat\"\nextras = {extras}"),
                )
        })
        .unwrap();
    let spec = validate(
        ProviderSpec::from_toml(&text).unwrap(),
        &KnownIds::default(),
        &[],
        &PROBE_QUIRKS,
    )
    .unwrap();
    let net: IpNet = "127.0.0.0/8".parse().unwrap();
    let deps = CompatDeps {
        http: HttpClients::new(HttpConfig::default()).unwrap(),
        global_policy: UrlPolicy::with_allowed(vec![net]),
        quirks: &PROBE_QUIRKS,
        prices: Arc::new(NoPrices),
        clock: Arc::new(FixedClock),
        estimate_margin_permille: 100,
        ids: Arc::new(litellm_app::UlidGen),
        max_response_bytes: litellm_infra_providers_core::adapter::DEFAULT_MAX_RESPONSE_BYTES,
    };
    CompatAdapter::new(deps, Arc::new(spec)).unwrap()
}

fn probe_body(probe: Value) -> Value {
    completion(
        json!({"role": "assistant", "content": "x"}),
        json!("stop"),
        json!({"prompt_tokens": 10, "completion_tokens": 20, "total_tokens": 30, "probe": probe}),
        json!({}),
    )
}

#[tokio::test]
async fn usage_extras_of_the_hook_replace_the_meters_they_name() {
    let adapter = probe_adapter("[\"output_reasoning\", \"cache_read\"]");
    let server = DocServer::json(
        200,
        &probe_body(json!({"output_reasoning": 7, "cache_read": 3})),
    )
    .await;
    let Ok(Outcome::Complete(_, usage)) =
        chat_with(&adapter, "probe", &server, chat_request("m", json!({}))).await
    else {
        panic!("expected a complete response")
    };
    assert_eq!(
        (
            usage.input_uncached,
            usage.cache_read,
            usage.output_text,
            usage.output_reasoning
        ),
        (10, 3, 20, 7)
    );
}

#[tokio::test]
async fn usage_extras_the_spec_does_not_list_fail_closed() {
    let adapter = probe_adapter("[\"output_reasoning\"]");
    let server = DocServer::json(200, &probe_body(json!({"cache_read": 3}))).await;
    assert_eq!(
        chat_with(&adapter, "probe", &server, chat_request("m", json!({})))
            .await
            .err(),
        Some(malformed_answer())
    );
    let server = DocServer::json(200, &probe_body(json!({"image_in": 3}))).await;
    assert_eq!(
        chat_with(&adapter, "probe", &server, chat_request("m", json!({})))
            .await
            .err(),
        Some(malformed_answer())
    );
}

#[test]
fn a_spec_extra_that_is_not_a_meter_is_invalid() {
    let text = BUILTIN_SPECS
        .iter()
        .find(|(id, _)| *id == "mistral")
        .map(|(_, text)| {
            text.replace(
                "mapping = \"openai_chat\"",
                "mapping = \"openai_chat\"\nextras = [\"image_in\"]",
            )
        })
        .unwrap();
    let errors = validate(
        ProviderSpec::from_toml(&text).unwrap(),
        &KnownIds::default(),
        &[],
        builtin_registry(),
    )
    .unwrap_err();
    assert!(
        errors.iter().any(|e| e.to_string().contains("image_in")),
        "{errors:?}"
    );
}

/// Chat and Responses, each answered whole and streamed.
const ARK_ANSWERS: [(Protocol, bool); 4] = [
    (Protocol::Chat, false),
    (Protocol::Chat, true),
    (Protocol::Responses, false),
    (Protocol::Responses, true),
];

async fn usage_of<R, C>(
    outcome: Result<Outcome<R, C>, UpstreamError>,
) -> Result<Usage, UpstreamError> {
    let mut stream = match outcome? {
        Outcome::Complete(_, usage) => return Ok(usage),
        Outcome::Stream(stream) => stream,
    };
    while let Some(item) = stream.next().await {
        if let StreamItem::Usage(usage) = item? {
            return Ok(usage);
        }
    }
    panic!("a stream without a usage")
}

/// What `provider` is metered at when Ark reports `input` tokens with `details`, and 20 output
/// tokens of which 7 are reasoning. The names are those of
/// https://ai.byteplus.com/ark/region:ap-southeast-1/docs/chat-api and
/// https://ai.byteplus.com/ark/region:ap-southeast-1/docs/create-model-responses-api (read
/// 2026-12-31, doc, not recorded). The chat page calls `cached_tokens` the cached input "including
/// all types such as text, audio"; the Responses page says only that it hit the cache.
async fn ark_usage(
    provider: &str,
    (protocol, stream): (Protocol, bool),
    input: u64,
    details: &Value,
) -> Result<Usage, UpstreamError> {
    if protocol == Protocol::Chat {
        let usage = json!({
            "prompt_tokens": input, "prompt_tokens_details": details,
            "completion_tokens": 20, "completion_tokens_details": {"reasoning_tokens": 7},
            "total_tokens": input + 20
        });
        let server = if stream {
            let text = chunk_frame(json!({"content": "ok"}), json!("stop"), json!({}));
            let last = json!({
                "id": "chatcmpl-1", "object": "chat.completion.chunk",
                "created": 1_793_084_842_u64, "model": "m", "choices": [], "usage": usage
            });
            DocServer::sse(&[text, last]).await
        } else {
            let message = json!({"role": "assistant", "content": "ok"});
            DocServer::json(200, &completion(message, json!("stop"), usage, json!({}))).await
        };
        let req = chat_request("seed", json!({"stream": stream}));
        return usage_of(chat_outcome(provider, &server, req).await).await;
    }
    let response = json!({
        "id": "resp_1", "object": "response", "created_at": 1_793_084_842_u64, "model": "seed",
        "status": "completed", "output": [],
        "usage": {
            "input_tokens": input, "input_tokens_details": details,
            "output_tokens": 20, "output_tokens_details": {"reasoning_tokens": 7},
            "total_tokens": input + 20
        }
    });
    let server = if stream {
        DocServer::sse(&[json!({"type": "response.completed", "response": response})]).await
    } else {
        DocServer::json(200, &response).await
    };
    responses_usage(provider, &server, stream).await
}

/// Uncached text, cached text, uncached audio and cached audio.
fn input_meters(usage: &Usage) -> (u64, u64, u64, u64) {
    (
        usage.input_uncached,
        usage.cache_read,
        usage.audio_in,
        usage.cache_read_audio,
    )
}

/// Details of 1200 input tokens whose audio counts cannot all be true, or are no counts.
fn contradictory_audio() -> Vec<Value> {
    vec![
        json!({"cached_tokens": 1100, "audio_tokens": 1000, "audio_cached_tokens": 1001}),
        json!({"cached_tokens": 100, "audio_tokens": 1000, "audio_cached_tokens": 200}),
        json!({"audio_tokens": 1000, "audio_cached_tokens": 200}),
        json!({"cached_tokens": 300, "audio_cached_tokens": 200}),
        json!({"cached_tokens": 300, "audio_tokens": 1101, "audio_cached_tokens": 200}),
        json!({"audio_tokens": 1201}),
        json!({"cached_tokens": 300, "audio_tokens": 1000, "audio_cached_tokens": 200.5}),
        json!({"cached_tokens": 300, "audio_tokens": 1000, "audio_cached_tokens": "200"}),
        json!({"cached_tokens": 300, "audio_tokens": 1000, "audio_cached_tokens": -1}),
    ]
}

#[tokio::test]
async fn byteplus_meters_audio_tokens_once() {
    let cases = [
        (
            json!({"cached_tokens": 300, "audio_tokens": 1000, "audio_cached_tokens": 200}),
            (100, 100, 800, 200),
        ),
        (
            json!({"cached_tokens": 300, "audio_tokens": 1100, "audio_cached_tokens": 200}),
            (0, 100, 900, 200),
        ),
        (
            json!({"cached_tokens": 200, "audio_tokens": 1000, "audio_cached_tokens": 200}),
            (200, 0, 800, 200),
        ),
        (
            json!({"cached_tokens": 1200, "audio_tokens": 1200, "audio_cached_tokens": 1200}),
            (0, 0, 0, 1200),
        ),
        (
            json!({"cached_tokens": 100, "audio_tokens": 1000}),
            (100, 100, 1000, 0),
        ),
        (json!({"audio_tokens": 1200}), (0, 0, 1200, 0)),
        (json!({"cached_tokens": 300}), (900, 300, 0, 0)),
        (
            json!({"cached_tokens": 300, "audio_tokens": 0, "audio_cached_tokens": 0}),
            (900, 300, 0, 0),
        ),
        (
            json!({"cached_tokens": 300, "audio_tokens": null, "audio_cached_tokens": null}),
            (900, 300, 0, 0),
        ),
        (json!(null), (1200, 0, 0, 0)),
    ];
    for (details, expected) in &cases {
        for answer in ARK_ANSWERS {
            let u = ark_usage("byteplus", answer, 1200, details).await.unwrap();
            assert_eq!(input_meters(&u), *expected, "{answer:?} {details}");
            assert_eq!(u.prompt_total().unwrap(), 1200, "{answer:?} {details}");
            assert_eq!((u.output_text, u.output_reasoning), (13, 7));
            assert_eq!(u.usage_source, UsageSource::Upstream);
        }
    }
}

#[tokio::test]
async fn byteplus_refuses_audio_counts_that_contradict_each_other() {
    let no_count = [
        json!({"audio_tokens": 1000.5}),
        json!({"audio_tokens": "1000"}),
    ];
    for details in contradictory_audio().into_iter().chain(no_count) {
        for answer in ARK_ANSWERS {
            assert_eq!(
                ark_usage("byteplus", answer, 1200, &details).await,
                Err(malformed_answer()),
                "{answer:?} {details}"
            );
        }
    }
}

/// `volcengine` shares the hook and declares no audio meter: its audio stays in the text figures,
/// whatever the audio counts say.
#[tokio::test]
async fn volcengine_meters_an_answer_with_audio_as_text() {
    let audio = json!({"cached_tokens": 300, "audio_tokens": 1000, "audio_cached_tokens": 200});
    for details in contradictory_audio().into_iter().chain([audio]) {
        let cached = details["cached_tokens"].as_u64().unwrap_or(0);
        for answer in ARK_ANSWERS {
            let u = ark_usage("volcengine", answer, 1200, &details)
                .await
                .unwrap();
            assert_eq!(
                input_meters(&u),
                (1200 - cached, cached, 0, 0),
                "{answer:?} {details}"
            );
        }
    }
}

/// What `provider` is metered at for the answer of `server` to a Messages request.
async fn messages_usage(
    provider: &str,
    server: &DocServer,
    stream: bool,
) -> Result<Usage, UpstreamError> {
    let adapter = adapter(provider);
    let row = row(provider, &server.base(), "m");
    let base = Url::parse(&server.base()).unwrap();
    let view = DeploymentView {
        row: &row,
        captured_model: None,
        base_url: &base,
        client_base: false,
        provider_params: &row.params.provider,
        flags: None,
    };
    let creds = credentials(&adapter);
    let span = tracing::Span::none();
    let req: messages::Request = serde_json::from_value(json!({
        "model": "m", "max_tokens": 64, "stream": stream,
        "messages": [{"role": "user", "content": "hi"}]
    }))
    .unwrap();
    usage_of(adapter.messages(call(req, &view, &creds, &span)).await).await
}

/// What `provider` is metered at for a Messages stream of `events`.
async fn messages_stream_usage(provider: &str, events: &[Value]) -> Result<Usage, UpstreamError> {
    let body = events
        .iter()
        .map(|event| {
            let name = event["type"].as_str().unwrap();
            format!("event: {name}\ndata: {event}\n\n")
        })
        .collect();
    let server = DocServer::start(200, "text/event-stream", body).await;
    messages_usage(provider, &server, true).await
}

/// A Messages stream whose `message_start` holds the usage `start` and whose `message_delta` holds
/// `delta`; an event given none has no `usage` field.
fn messages_stream(start: Option<&Value>, delta: Option<&Value>) -> Vec<Value> {
    let mut message = json!({
        "id": "msg_0217", "type": "message", "role": "assistant", "content": [], "model": "m",
        "stop_reason": null, "stop_sequence": null
    });
    if let Some(usage) = start {
        message["usage"] = usage.clone();
    }
    let mut end = json!({
        "type": "message_delta", "delta": {"stop_reason": "end_turn", "stop_sequence": null}
    });
    if let Some(usage) = delta {
        end["usage"] = usage.clone();
    }
    vec![
        json!({"type": "message_start", "message": message}),
        json!({
            "type": "content_block_start", "index": 0,
            "content_block": {"type": "text", "text": ""}
        }),
        json!({
            "type": "content_block_delta", "index": 0,
            "delta": {"type": "text_delta", "text": "A vector database"}
        }),
        json!({"type": "content_block_stop", "index": 0}),
        end,
        json!({"type": "message_stop"}),
    ]
}

/// The usage each vendor documents for a Messages stream (read 2026-12-31, doc, not recorded).
/// `byteplus` (https://ai.byteplus.com/ark/region:ap-southeast-1/docs/messages-api, its example)
/// holds the whole input in both events. `tencent`
/// (https://www.tencentcloud.com/document/product/1300/82347, prose with no example, so the numbers
/// are made up) holds the input and the cache tokens in `message_start` and the final output in
/// `message_delta`. `dashscope`
/// (https://www.alibabacloud.com/help/en/model-studio/anthropic-api-messages, its example, then one
/// with a made-up cache hit) repeats the input in `message_delta` and holds the cache tokens there
/// alone. Adding the two events up would meter a repeated input twice.
#[tokio::test]
async fn a_messages_stream_is_metered_at_the_usage_its_two_events_report() {
    let cases = [
        (
            "byteplus",
            json!({
                "input_tokens": 31, "output_tokens": 0,
                "cache_creation_input_tokens": 0, "cache_read_input_tokens": 139
            }),
            json!({
                "input_tokens": 31, "output_tokens": 30,
                "cache_creation_input_tokens": 0, "cache_read_input_tokens": 139
            }),
            (31, 139, 0, 30),
        ),
        (
            "tencent",
            json!({
                "input_tokens": 31, "cache_creation_input_tokens": 12,
                "cache_read_input_tokens": 139
            }),
            json!({"output_tokens": 30}),
            (31, 139, 12, 30),
        ),
        (
            "dashscope",
            json!({"input_tokens": 15, "output_tokens": 0}),
            json!({
                "input_tokens": 15, "output_tokens": 1078,
                "cache_creation_input_tokens": 0, "cache_read_input_tokens": 0
            }),
            (15, 0, 0, 1078),
        ),
        (
            "dashscope",
            json!({"input_tokens": 15, "output_tokens": 0}),
            json!({
                "input_tokens": 15, "output_tokens": 1078,
                "cache_creation_input_tokens": 0, "cache_read_input_tokens": 2048
            }),
            (15, 2048, 0, 1078),
        ),
    ];
    for (provider, start, delta, meters) in cases {
        let usage = messages_stream_usage(provider, &messages_stream(Some(&start), Some(&delta)))
            .await
            .unwrap();
        assert_eq!(
            (
                usage.input_uncached,
                usage.cache_read,
                usage.cache_write_5m,
                usage.output_text
            ),
            meters,
            "{provider} {delta}"
        );
        assert_eq!(usage.usage_source, UsageSource::Upstream, "{provider}");
    }
}

/// A vendor that leaves the usage out of a stream still has it end normally, on the estimate.
#[tokio::test]
async fn a_messages_stream_without_a_usage_ends_on_the_estimate() {
    for provider in ["byteplus", "tencent", "dashscope"] {
        let usage = messages_stream_usage(provider, &messages_stream(None, None))
            .await
            .unwrap();
        assert_eq!(usage.usage_source, UsageSource::Estimated, "{provider}");
    }
}

/// Tencent says that some cache details, the count of one-hour writes among them, "are generally
/// incomplete" (https://www.tencentcloud.com/document/product/1300/82347, read 2026-12-31). That a
/// breakdown may therefore add up to less than the total is our inference: the page does not say it
/// and no such answer was recorded, so the numbers are made up. What the breakdown leaves out is
/// billed as a five-minute write, a rule the user approved on 2026-12-31, and the answer is not
/// taken for a malformed one.
#[tokio::test]
async fn tencent_cache_writes_left_out_of_the_breakdown_are_metered() {
    for (breakdown, written) in [
        (json!({"ephemeral_1h_input_tokens": 5}), (7, 5)),
        (json!({"ephemeral_5m_input_tokens": 5}), (12, 0)),
    ] {
        let start = json!({
            "input_tokens": 31, "cache_creation_input_tokens": 12, "cache_read_input_tokens": 139,
            "cache_creation": breakdown
        });
        let events = messages_stream(Some(&start), Some(&json!({"output_tokens": 30})));
        let streamed = messages_stream_usage("tencent", &events).await.unwrap();

        let mut whole = start;
        whole["output_tokens"] = json!(30);
        let answer = json!({
            "id": "msg_0217", "type": "message", "role": "assistant", "model": "m",
            "content": [{"type": "text", "text": "A vector database"}],
            "stop_reason": "end_turn", "stop_sequence": null, "usage": whole
        });
        let server = DocServer::json(200, &answer).await;
        let answered = messages_usage("tencent", &server, false).await.unwrap();

        for (shape, usage) in [("streamed", streamed), ("whole", answered)] {
            assert_eq!(
                (usage.cache_write_5m, usage.cache_write_1h),
                written,
                "{shape} {breakdown}"
            );
            assert_eq!(
                (usage.input_uncached, usage.cache_read, usage.output_text),
                (31, 139, 30),
                "{shape}"
            );
            assert_eq!(usage.usage_source, UsageSource::Upstream, "{shape}");
        }
    }
}

#[tokio::test]
async fn byteplus_audio_is_billed_at_the_band_of_the_whole_input() {
    let entry = entry_of(ARK_AUDIO_PRICED).unwrap();
    let ctx = PricingContext {
        at: FixedClock.now(),
        explicit_cache: false,
        price_version: PriceVersion {
            catalog: CatalogVersionId::new(Ulid::new()),
            overrides: OverridesRevision(1),
        },
    };
    // Dollars of the input alone: text 0.25, audio 3.75 and cached audio 0.75 a million up to 128K,
    // doubled above.
    let cases = [
        (1_000, 1_000, 0, "0.00375"),
        (128_000, 28_000, 0, "0.13"),
        (128_001, 28_001, 0, "0.2600075"),
        (200_000, 200_000, 0, "1.5"),
        (100_000, 100_000, 40_000, "0.255"),
        (200_000, 200_000, 80_000, "1.02"),
    ];
    for (input, audio, cached, dollars) in cases {
        let details = json!({
            "audio_tokens": audio, "cached_tokens": cached, "audio_cached_tokens": cached
        });
        for answer in ARK_ANSWERS {
            let usage = ark_usage("byteplus", answer, input, &details)
                .await
                .unwrap();
            let usage = Usage {
                output_text: 0,
                output_reasoning: 0,
                ..usage
            };
            let cost = apply(
                &entry.lowered.prices,
                &entry.lowered.adjustments,
                &usage,
                &ctx,
            )
            .unwrap();
            assert!(cost.is_complete(), "{:?}", cost.price_missing);
            assert_eq!(
                cost.total.amount(),
                dollars.parse::<Decimal>().unwrap(),
                "{answer:?} {input} {details}"
            );
        }
    }
}

#[tokio::test]
async fn upstream_error_codes_are_bounded_tokens_or_the_class_name() {
    let long = "a".repeat(65);
    let cases: [(Value, &str); 10] = [
        (json!("context_length_exceeded"), "context_length_exceeded"),
        (json!("rate-limit.exceeded_2"), "rate-limit.exceeded_2"),
        (json!(429), "429"),
        (json!(long), "bad_request"),
        (
            json!("https://gpu-node-17.internal.example/v1"),
            "bad_request",
        ),
        (json!("10.0.0.7:8080"), "bad_request"),
        (json!("line1\nline2"), "bad_request"),
        (json!("bad\u{7}code"), "bad_request"),
        (json!("caf\u{e9}"), "bad_request"),
        (json!(""), "bad_request"),
    ];
    for (code, expected) in cases {
        let server = DocServer::json(400, &json!({"error": {"code": code, "message": "x"}})).await;
        let Err(err) = chat_outcome(
            "mistral",
            &server,
            chat_request("mistral-small-latest", json!({})),
        )
        .await
        else {
            panic!("expected an error")
        };
        assert_eq!(err.provider_code.as_deref(), Some(expected), "{code}");
    }
    let server = DocServer::json(400, &json!({"error": {"message": "no code"}})).await;
    let Err(err) = chat_outcome(
        "mistral",
        &server,
        chat_request("mistral-small-latest", json!({})),
    )
    .await
    else {
        panic!("expected an error")
    };
    assert_eq!(err.provider_code, None);
}

/// Mistral reasoning, https://docs.mistral.ai/capabilities/reasoning/, doc example (reconstructed
/// from the page's prose, which describes `content` as a list of `thinking` and `text` chunks),
/// not recorded, read 2026-11-06.
fn magistral_message() -> Value {
    json!({"role": "assistant", "content": [
        {"type": "thinking", "thinking": [{"type": "text", "text": "let me "}, {"type": "text", "text": "think"}]},
        {"type": "text", "text": "The answer"}, {"type": "text", "text": " is 4."}
    ]})
}

#[tokio::test]
async fn mistral_content_parts_become_text_and_reasoning_content() {
    let server = DocServer::json(
        200,
        &completion(magistral_message(), json!("stop"), plain_usage(), json!({})),
    )
    .await;
    let (out, _) = complete(
        "mistral",
        &server,
        chat_request("magistral-medium-latest", json!({})),
    )
    .await;
    let message = &out["choices"][0]["message"];
    assert_eq!(message["content"], json!("The answer is 4."));
    assert_eq!(message["reasoning_content"], json!("let me think"));
}

#[tokio::test]
async fn mistral_stream_content_parts_follow_the_three_phases() {
    let frames = [
        chunk_frame(
            json!({"role": "assistant", "content": [
                {"type": "thinking", "thinking": [{"type": "text", "text": "hm"}]}]}),
            json!(null),
            json!({}),
        ),
        chunk_frame(
            json!({"content": [
                {"type": "thinking", "thinking": [{"type": "text", "text": "!"}]},
                {"type": "text", "text": "Four"}]}),
            json!(null),
            json!({}),
        ),
        chunk_frame(json!({"content": " it is"}), json!("stop"), json!({})),
    ];
    let server = DocServer::sse(&frames).await;
    let (chunks, _) = streamed(
        "mistral",
        &server,
        chat_request("magistral-medium-latest", json!({"stream": true})),
    )
    .await;
    let delta = |i: usize, key: &str| chunks[i]["choices"][0]["delta"][key].clone();
    assert_eq!(delta(0, "reasoning_content"), json!("hm"));
    assert_eq!(delta(1, "reasoning_content"), json!("!"));
    assert_eq!(delta(1, "content"), json!("Four"));
    assert_eq!(delta(2, "content"), json!(" it is"));
}

#[tokio::test]
async fn mistral_content_part_types_outside_the_allow_list_are_refused() {
    for part in [
        json!({"type": "reference", "reference_ids": [1]}),
        json!({"type": "text"}),
        json!({"type": "thinking", "thinking": "plain"}),
        json!({"type": "thinking", "thinking": [{"type": "image_url"}]}),
        json!("bare string"),
    ] {
        let message = json!({"role": "assistant", "content": [part]});
        let server = DocServer::json(
            200,
            &completion(message, json!("stop"), plain_usage(), json!({})),
        )
        .await;
        assert_eq!(
            chat_outcome(
                "mistral",
                &server,
                chat_request("magistral-medium-latest", json!({}))
            )
            .await
            .err(),
            Some(malformed_answer()),
            "{part}"
        );
    }
}

#[tokio::test]
async fn other_providers_do_not_read_content_parts() {
    let server = DocServer::json(
        200,
        &completion(magistral_message(), json!("stop"), plain_usage(), json!({})),
    )
    .await;
    assert_eq!(
        chat_outcome(
            "groq",
            &server,
            chat_request("openai/gpt-oss-20b", json!({}))
        )
        .await
        .err(),
        Some(malformed_answer())
    );
}

#[tokio::test]
async fn a_tenant_tool_with_the_reserved_name_is_refused_before_any_request() {
    let tools = json!([{"type": "function", "function": {"name": "litellm_json_response", "parameters": {}}}]);
    for provider in ["groq", "fireworks_ai"] {
        let server = DocServer::json(200, &groq_json_tool_completion()).await;
        let result = chat_outcome(
            provider,
            &server,
            chat_request("accounts/fireworks/models/m", json!({"tools": tools})),
        )
        .await;
        let Err(err) = result else {
            panic!("{provider}: expected a refusal")
        };
        assert_eq!(err.class, UpstreamErrorClass::BadRequest, "{provider}");
        assert!(!err.sent, "{provider}");
        assert!(server.requests().is_empty(), "{provider}");
    }
}

#[tokio::test]
async fn fireworks_streamed_schema_tool_is_sent_unstreamed_and_restored_as_content() {
    let server = DocServer::json(200, &groq_json_tool_completion()).await;
    let req = chat_request(
        "accounts/fireworks/models/m",
        json!({
            "stream": true,
            "tools": [{"type": "function", "function": {"name": "get_weather", "parameters": {}}}],
            "response_format": {"type": "json_schema", "json_schema": {
                "name": "answer", "schema": {"type": "object"}}}
        }),
    );
    let (chunks, usage) = streamed("fireworks_ai", &server, req).await;
    assert_eq!(server.requests()[0]["stream"], json!(false));
    assert_eq!(chunks.len(), 1);
    let choice = &chunks[0]["choices"][0];
    assert_eq!(choice["delta"]["content"], json!("{\"city\":\"Paris\"}"));
    assert!(choice["delta"].get("tool_calls").is_none());
    assert_eq!(choice["finish_reason"], json!("stop"));
    assert_eq!(usage.unwrap().output_text, 8);
}

#[tokio::test]
async fn a_real_tool_call_survives_beside_a_response_format_tool_request() {
    let real = completion(
        json!({"role": "assistant", "content": null, "tool_calls": [{
            "id": "call_2", "type": "function",
            "function": {"name": "get_weather", "arguments": "{}"}}]}),
        json!("tool_calls"),
        plain_usage(),
        json!({}),
    );
    let server = DocServer::json(200, &real).await;
    let req = chat_request(
        "accounts/fireworks/models/m",
        json!({
            "tools": [{"type": "function", "function": {"name": "get_weather", "parameters": {}}}],
            "response_format": {"type": "json_schema", "json_schema": {
                "name": "answer", "schema": {"type": "object"}}}
        }),
    );
    let (out, _) = complete("fireworks_ai", &server, req).await;
    assert_eq!(
        out["choices"][0]["message"]["tool_calls"][0]["function"]["name"],
        json!("get_weather")
    );
    assert_eq!(out["choices"][0]["finish_reason"], json!("tool_calls"));
}

fn tier_of_completion(extra: Value, usage: Value) -> Value {
    completion(
        json!({"role": "assistant", "content": "hi"}),
        json!("stop"),
        usage,
        extra,
    )
}

async fn billed_json(body: Value) -> Usage {
    let server = DocServer::start(200, "application/json", body.to_string()).await;
    complete("mistral", &server, chat_request("m", json!({})))
        .await
        .1
}

#[tokio::test]
async fn unknown_tier_in_a_billed_response_settles_estimated_at_the_highest_tier_not_malformed() {
    let usage = billed_json(tier_of_completion(
        json!({"service_tier": "scale"}),
        plain_usage(),
    ))
    .await;
    assert_eq!(usage.service_tier, ServiceTier::Priority);
    assert_eq!(usage.usage_source, UsageSource::Estimated);
    assert_eq!((usage.input_uncached, usage.output_text), (10, 20));
}

#[tokio::test]
async fn tier_is_read_from_the_response_top_level_not_usage() {
    let mut inside = plain_usage();
    inside["service_tier"] = json!("priority");
    for (top, expected) in [
        ("default", ServiceTier::Standard),
        ("flex", ServiceTier::Flex),
    ] {
        let usage = billed_json(tier_of_completion(
            json!({"service_tier": top}),
            inside.clone(),
        ))
        .await;
        assert_eq!(usage.service_tier, expected, "{top}");
        assert_eq!(usage.usage_source, UsageSource::Upstream);
    }
}

/// A request for `priority` that the upstream served at its default tier settles at Standard: the
/// tier billed is the one the response reports, not the one the request asked for (the bound
/// still reserved at the priority rate, `bound_prices_the_highest_tier_the_request_may_resolve_to`).
/// Cerebras declares `service_tier`, so the request carries it upstream.
#[tokio::test]
async fn request_priority_with_response_default_bills_standard() {
    let server = DocServer::json(
        200,
        &tier_of_completion(json!({"service_tier": "default"}), plain_usage()),
    )
    .await;
    let (_, usage) = complete(
        "cerebras",
        &server,
        chat_request("m", json!({"service_tier": "priority"})),
    )
    .await;
    assert_eq!(server.requests()[0]["service_tier"], json!("priority"));
    assert_eq!(usage.service_tier, ServiceTier::Standard);
    assert_eq!(usage.usage_source, UsageSource::Upstream);
    assert_eq!((usage.input_uncached, usage.output_text), (10, 20));
}

#[tokio::test]
async fn stream_takes_the_first_non_null_chunk_tier() {
    let frames = [
        chunk_frame(
            json!({"role": "assistant"}),
            Value::Null,
            json!({"service_tier": null}),
        ),
        chunk_frame(
            json!({"content": "hi"}),
            Value::Null,
            json!({"service_tier": "flex"}),
        ),
        chunk_frame(
            json!({}),
            json!("stop"),
            json!({"service_tier": "priority"}),
        ),
        json!({
            "id": "chatcmpl-1", "object": "chat.completion.chunk", "created": 1_793_084_842_u64,
            "model": "m", "choices": [], "usage": plain_usage()
        }),
    ];
    let mut body: String = frames
        .iter()
        .map(|frame| format!("data: {frame}\n\n"))
        .collect();
    body.push_str("data: [DONE]\n\n");
    let server = DocServer::start(200, "text/event-stream", body).await;
    let (_, usage) = streamed(
        "fireworks_ai",
        &server,
        chat_request("m", json!({"stream": true})),
    )
    .await;
    assert_eq!(usage.unwrap().service_tier, ServiceTier::Flex);
}

async fn responses_usage(
    provider: &str,
    server: &DocServer,
    stream: bool,
) -> Result<Usage, UpstreamError> {
    let adapter = adapter(provider);
    let row = row(provider, &server.base(), "m");
    let base = Url::parse(&server.base()).unwrap();
    let view = DeploymentView {
        row: &row,
        captured_model: None,
        base_url: &base,
        client_base: false,
        provider_params: &row.params.provider,
        flags: None,
    };
    let creds = credentials(&adapter);
    let span = tracing::Span::none();
    let req: responses::Request =
        serde_json::from_value(json!({"model": "m", "input": "hi", "stream": stream})).unwrap();
    match adapter.responses(call(req, &view, &creds, &span)).await? {
        Outcome::Complete(_, usage) => Ok(usage),
        Outcome::Stream(mut events) => {
            let mut usage = None;
            while let Some(item) = events.next().await {
                if let StreamItem::Usage(u) = item? {
                    usage = Some(u);
                }
            }
            Ok(usage.expect("a stream ends with its usage"))
        }
    }
}

fn responses_body_with(usage: &Value) -> Value {
    json!({
        "id": "resp_1", "model": "m", "object": "response", "status": "completed",
        "output": [], "usage": usage
    })
}

async fn responses_server(usage: &Value, stream: bool) -> DocServer {
    let body = responses_body_with(usage);
    if stream {
        DocServer::sse(&[json!({"type": "response.completed", "response": body})]).await
    } else {
        DocServer::json(200, &body).await
    }
}

fn doc_named_usage() -> Value {
    json!({"prompt_tokens": 10, "completion_tokens": 20, "total_tokens": 30})
}

fn responses_named_usage() -> Value {
    json!({"input_tokens": 10, "output_tokens": 20, "total_tokens": 30})
}

#[tokio::test]
async fn fireworks_responses_usage_under_other_field_names_settles_estimated() {
    for stream in [false, true] {
        let server = responses_server(&doc_named_usage(), stream).await;
        let usage = responses_usage("fireworks_ai", &server, stream)
            .await
            .unwrap();
        assert_eq!(
            usage.usage_source,
            UsageSource::Estimated,
            "stream {stream}"
        );
        assert_eq!(usage.input_uncached, 0, "stream {stream}");
    }
}

#[tokio::test]
async fn fireworks_responses_usage_in_the_responses_shape_is_read() {
    for stream in [false, true] {
        let server = responses_server(&responses_named_usage(), stream).await;
        let usage = responses_usage("fireworks_ai", &server, stream)
            .await
            .unwrap();
        assert_eq!(
            (usage.usage_source, usage.input_uncached, usage.output_text),
            (UsageSource::Upstream, 10, 20),
            "stream {stream}"
        );
    }
}

#[tokio::test]
async fn a_spec_without_the_estimated_opt_in_refuses_unreadable_responses_usage() {
    for stream in [false, true] {
        let server = responses_server(&doc_named_usage(), stream).await;
        let err = responses_usage("xai", &server, stream).await.unwrap_err();
        assert_eq!(err.class, UpstreamErrorClass::Server, "stream {stream}");
    }
}

#[tokio::test]
async fn fireworks_unreadable_chat_usage_settles_estimated_and_other_specs_refuse() {
    let body = completion(
        json!({"role": "assistant", "content": "x"}),
        json!("stop"),
        json!({"prompt_tokens": 10, "completion_tokens": 20, "prompt_tokens_details": {"cached_tokens": 99}}),
        json!({}),
    );
    let server = DocServer::json(200, &body).await;
    let (_, usage) = complete("fireworks_ai", &server, chat_request("m", json!({}))).await;
    assert_eq!(usage.usage_source, UsageSource::Estimated);
    let err = chat_outcome("groq", &server, chat_request("m", json!({})))
        .await
        .expect_err("groq keeps refusing unreadable usage");
    assert_eq!(err.class, UpstreamErrorClass::Server);
}

async fn embeddings_usage(provider: &str, server: &DocServer) -> Result<Usage, UpstreamError> {
    let adapter = adapter(provider);
    let row = row(provider, &server.base(), "m");
    let base = Url::parse(&server.base()).unwrap();
    let view = DeploymentView {
        row: &row,
        captured_model: None,
        base_url: &base,
        client_base: false,
        provider_params: &row.params.provider,
        flags: None,
    };
    let creds = credentials(&adapter);
    let span = tracing::Span::none();
    let req: embeddings::Request =
        serde_json::from_value(json!({"model": "m", "input": "hi"})).unwrap();
    let (_, usage) = adapter.embed(call(req, &view, &creds, &span)).await?;
    Ok(usage)
}

fn embeddings_body(usage: &Value) -> Value {
    json!({
        "object": "list", "model": "m",
        "data": [{"object": "embedding", "index": 0, "embedding": [0.5, 0.25]}],
        "usage": usage
    })
}

#[tokio::test]
async fn fireworks_embeddings_usage_without_prompt_tokens_settles_estimated_and_mistral_refuses() {
    let unreadable = embeddings_body(&json!({"total_tokens": 5}));
    let server = DocServer::json(200, &unreadable).await;
    let usage = embeddings_usage("fireworks_ai", &server).await.unwrap();
    assert_eq!(usage.usage_source, UsageSource::Estimated);
    let err = embeddings_usage("mistral", &server).await.unwrap_err();
    assert_eq!(err.class, UpstreamErrorClass::Server);
    let readable = embeddings_body(&json!({"prompt_tokens": 5, "total_tokens": 5}));
    let server = DocServer::json(200, &readable).await;
    let usage = embeddings_usage("fireworks_ai", &server).await.unwrap();
    assert_eq!(
        (usage.usage_source, usage.input_uncached),
        (UsageSource::Upstream, 5)
    );
}
