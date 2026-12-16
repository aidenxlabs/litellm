//! anthropic_text ([用户裁定 2026-12-08：ruling 223]): the legacy Text Completions API,
//! `POST /v1/complete`, per the reference `litellm/llms/anthropic/completion/transformation.py` and
//! `anthropic_pt` (git a713ed6bab). The upstream is the parent module's `Upstream` (narrow D2
//! exception). The answers and events follow the Text Completions API reference
//! (https://docs.anthropic.com/en/api/complete and its streaming page, read 2026-12-08): doc
//! example, not recorded. The reference price data prices no `anthropic_text` model, so the priced
//! cases use [`OVERRIDE_PRICES`], an operator price override fixture, not reference price data.

use litellm_domain::cost::bound::PRICE_MISSING;
use litellm_infra_providers_anthropic::text::{
    AnthropicTextAdapter, PROVIDER_ID as TEXT_ID, REFERENCE_DEFAULT_MAX_TOKENS,
};
use litellm_ports::provider::CompletionProvider;
use litellm_protocol::completions;

use super::*;

const TEXT_MODEL: &str = "claude-2.1";
const KEY: &str = "sk-ant-api-text";

/// An operator price override for the text model (not the reference price data, which has no
/// `anthropic_text` row): input and output token prices and the window.
const OVERRIDE_PRICES: &str = r#"{"claude-2.1": {"litellm_provider": "anthropic_text", "mode": "completion", "input_cost_per_token": 8e-06, "output_cost_per_token": 2.4e-05, "max_input_tokens": 100000, "max_output_tokens": 4096}}"#;

/// The same row without its output price.
const INPUT_ONLY_PRICES: &str = r#"{"claude-2.1": {"litellm_provider": "anthropic_text", "mode": "completion", "input_cost_per_token": 8e-06, "max_input_tokens": 100000, "max_output_tokens": 4096}}"#;

/// doc example, not recorded: the Text Completions API reference's response.
fn completed(text: &str, stop: &str) -> Reply {
    Reply::Json(
        200,
        json!({
            "type": "completion",
            "id": "compl_01QmEJsvdSgTUbHJS6pDNcai",
            "completion": text,
            "stop_reason": stop,
            "model": TEXT_MODEL,
        })
        .to_string(),
        Vec::new(),
    )
}

/// doc example, not recorded: the streaming page's completion events, with a ping between them.
const STREAM_COMPLETION: &str = r#"event: completion
data: {"type": "completion", "completion": " Hello", "stop_reason": null, "model": "claude-2.1"}

event: ping
data: {"type": "ping"}

event: completion
data: {"type": "completion", "completion": "!", "stop_reason": null, "model": "claude-2.1"}

event: completion
data: {"type": "completion", "completion": "", "stop_reason": "stop_sequence", "model": "claude-2.1"}

"#;

/// doc example, not recorded: the streaming page's error event after the first text.
const STREAM_ERROR: &str = r#"event: completion
data: {"type": "completion", "completion": " Hello", "stop_reason": null, "model": "claude-2.1"}

event: error
data: {"type": "error", "error": {"type": "overloaded_error", "message": "Overloaded"}}

"#;

/// A stream the upstream closes before the event that stops it.
const STREAM_CUT: &str = r#"event: completion
data: {"type": "completion", "completion": " Hello", "stop_reason": null, "model": "claude-2.1"}

"#;

struct OverrideCatalog(CatalogDocument);

impl PriceLookup for OverrideCatalog {
    fn model(
        &self,
        _: &PriceVersion,
        provider: &ProviderId,
        model: &str,
    ) -> Option<Arc<CatalogEntry>> {
        litellm_app::catalog::lookup(&self.0, &provider.0, model)
            .cloned()
            .map(Arc::new)
    }
}

fn priced(document: &str) -> Arc<dyn PriceLookup> {
    Arc::new(OverrideCatalog(
        parse_document(document.as_bytes()).unwrap(),
    ))
}

fn text_adapter(prices: Arc<dyn PriceLookup>) -> AnthropicTextAdapter {
    AnthropicTextAdapter::new(AnthropicDeps {
        http: HttpClients::new(HttpConfig::default()).unwrap(),
        global_policy: UrlPolicy::with_allowed(vec!["127.0.0.0/8".parse::<IpNet>().unwrap()]),
        prices,
        clock: Arc::new(FixedClock),
        betas: BetaPolicy::new(["web-search-2025-03-05".to_owned()]),
        estimate_margin_permille: 100,
    })
}

struct TextTarget {
    adapter: AnthropicTextAdapter,
    row: DeploymentRow,
    base: Url,
    credentials: ResolvedCredentials,
}

impl TextTarget {
    fn with(up: &Upstream, params: DeploymentParams, prices: Arc<dyn PriceLookup>) -> TextTarget {
        let adapter = text_adapter(prices);
        let credentials = adapter
            .credentials_for(&SecretValue::new(KEY.to_owned()))
            .unwrap();
        let mut row = row(&up.base, params);
        row.provider = TEXT_ID.to_owned();
        row.upstream_model = TEXT_MODEL.to_owned();
        TextTarget {
            adapter,
            row,
            base: up.base.clone(),
            credentials,
        }
    }

    fn new(up: &Upstream) -> TextTarget {
        TextTarget::with(up, DeploymentParams::default(), Arc::new(RealCatalog))
    }

    fn view(&self) -> DeploymentView<'_> {
        DeploymentView {
            row: &self.row,
            captured_model: None,
            base_url: &self.base,
            client_base: false,
            provider_params: &self.row.params.provider,
            flags: None,
        }
    }

    async fn chat(
        &self,
        body: Value,
    ) -> Result<Outcome<chat::Response, chat::Chunk>, UpstreamError> {
        let view = self.view();
        let span = tracing::Span::none();
        self.adapter
            .chat(call(
                serde_json::from_value(body).unwrap(),
                &view,
                &self.credentials,
                &span,
            ))
            .await
    }

    async fn complete(
        &self,
        body: Value,
    ) -> Result<Outcome<completions::Response, completions::Chunk>, UpstreamError> {
        let view = self.view();
        let span = tracing::Span::none();
        self.adapter
            .complete(call(
                serde_json::from_value(body).unwrap(),
                &view,
                &self.credentials,
                &span,
            ))
            .await
    }

    fn bound(
        &self,
        body: FrozenBody,
        input_tokens: Option<u64>,
    ) -> Result<litellm_domain::money::Money, litellm_domain::cost::bound::Unboundable> {
        let request = FrozenRequest {
            priced_at: jiff::Timestamp::UNIX_EPOCH,
            body,
            raw: bytes::Bytes::new(),
            input_tokens,
            n: 1,
            has_images: false,
            image_count: 0,
            tool_schema_bytes: 0,
            streaming: false,
        };
        self.adapter
            .bound(&self.view(), &request, &price())
            .map(|bound| bound.amount)
    }
}

fn text_chat(messages: Vec<Value>) -> Value {
    json!({ "model": TEXT_MODEL, "messages": messages })
}

fn prompt_of(seen: &Seen) -> &str {
    seen.body["prompt"].as_str().unwrap()
}

fn chat_text(chunks: &[Result<StreamItem<chat::Chunk>, UpstreamError>]) -> String {
    chunks
        .iter()
        .filter_map(|item| match item {
            Ok(StreamItem::Event(chunk)) => chunk.choices[0].delta.content.value().cloned(),
            _ => None,
        })
        .collect()
}

fn chat_frozen(body: Value) -> FrozenBody {
    FrozenBody::Chat(serde_json::from_value(body).unwrap())
}

#[test]
fn anthropic_text_ports_serve_chat_and_text_completion_on_the_gateway_count() {
    let adapter = text_adapter(Arc::new(RealCatalog));
    let row = row(
        &Url::parse("https://api.anthropic.com").unwrap(),
        DeploymentParams::default(),
    );
    let base = Url::parse("https://api.anthropic.com").unwrap();
    let view = DeploymentView {
        row: &row,
        captured_model: None,
        base_url: &base,
        client_base: false,
        provider_params: &row.params.provider,
        flags: None,
    };
    let capabilities = adapter.capabilities(&view);
    assert!(capabilities.native.contains(Protocol::Chat));
    assert!(capabilities.native.contains(Protocol::TextCompletion));
    assert!(!capabilities.native.contains(Protocol::Messages));
    assert_eq!(
        capabilities.usage_source.get(&Protocol::TextCompletion),
        Some(&UsageSource::Estimated)
    );
    assert_eq!(
        capabilities.usage_source.get(&Protocol::Chat),
        Some(&UsageSource::Estimated)
    );
    assert_eq!(capabilities.tokenizer, Some("cl100k_base"));
    assert_eq!(adapter.id(), ProviderId(TEXT_ID.to_owned()));
    let ports = adapter.ports();
    assert!(ports.chat.is_some() && ports.completions.is_some());
    assert!(ports.messages.is_none() && ports.count_tokens.is_none());
}

#[tokio::test]
async fn anthropic_text_chat_sends_the_human_assistant_prompt_and_the_reference_fields() {
    let up = upstream(vec![completed(" Hello!", "stop_sequence")]).await;
    let target = TextTarget::new(&up);
    let body = json!({
        "model": TEXT_MODEL,
        "messages": [
            {"role": "system", "content": "Be brief."},
            user("Hi"),
            {"role": "assistant", "content": "Hello."},
            user("Again"),
        ],
        "max_tokens": 300,
        "stop": ["\n\nHuman:"],
        "temperature": 0.5,
        "top_p": 0.9,
        "top_k": 5,
        "user": "user-1",
    });
    let (response, usage) = complete(target.chat(body).await);
    let seen = up.only();
    assert_eq!(
        (seen.method.as_str(), seen.path.as_str()),
        ("POST", "/v1/complete")
    );
    assert_eq!(seen.headers.get("x-api-key").map(String::as_str), Some(KEY));
    assert_eq!(
        seen.headers.get("anthropic-version").map(String::as_str),
        Some("2023-06-01")
    );
    assert!(
        !seen.headers.contains_key("anthropic-beta"),
        "no beta is sent"
    );
    assert!(!seen.headers.contains_key("authorization"));
    assert_eq!(
        seen.body,
        json!({
            "model": TEXT_MODEL,
            "prompt": "\n\nHuman: <admin>Be brief.</admin>\n\nHuman: Hi\n\nAssistant: Hello.\n\nHuman: Again\n\nAssistant: ",
            "max_tokens_to_sample": 300,
            "stop_sequences": ["\n\nHuman:"],
            "temperature": 0.5,
            "top_p": 0.9,
            "top_k": 5,
            "metadata": {"user_id": "user-1"},
        })
    );
    assert_eq!(response.id, "compl_01QmEJsvdSgTUbHJS6pDNcai");
    assert_eq!(response.object, "chat.completion");
    assert_eq!(
        response.choices[0]
            .message
            .content
            .value()
            .map(String::as_str),
        Some(" Hello!")
    );
    assert_eq!(
        response.choices[0]
            .finish_reason
            .value()
            .map(String::as_str),
        Some("stop")
    );
    assert_eq!(
        usage.usage_source,
        UsageSource::Estimated,
        "never an upstream zero"
    );
    assert_eq!((usage.input_uncached, usage.output_text), (0, 0));
}

#[tokio::test]
async fn anthropic_text_cap_is_the_request_s_else_the_deployment_default_else_4096() {
    let up = upstream(vec![completed("ok", "stop_sequence")]).await;
    let defaulted = TextTarget::with(
        &up,
        params(
            &[(PARAM_DEFAULT_MAX_TOKENS, "777")],
            UnsupportedPolicy::Reject,
        ),
        Arc::new(RealCatalog),
    );
    complete(defaulted.chat(text_chat(vec![user("a")])).await);
    complete(
        defaulted
            .chat(with(
                text_chat(vec![user("a")]),
                "max_completion_tokens",
                json!(12),
            ))
            .await,
    );
    let plain = TextTarget::new(&up);
    complete(plain.chat(text_chat(vec![user("a")])).await);
    let caps: Vec<Value> = up
        .seen()
        .iter()
        .map(|seen| seen.body["max_tokens_to_sample"].clone())
        .collect();
    assert_eq!(
        caps,
        [json!(777), json!(12), json!(REFERENCE_DEFAULT_MAX_TOKENS)]
    );
}

#[tokio::test]
async fn anthropic_text_prompt_opening_with_the_assistant_gets_a_human_turn_and_no_closing_cue() {
    let up = upstream(vec![completed(" more", "max_tokens")]).await;
    let target = TextTarget::new(&up);
    let (response, _) = complete(
        target
            .chat(text_chat(vec![
                json!({"role": "assistant", "content": "Once upon"}),
            ]))
            .await,
    );
    assert_eq!(prompt_of(&up.only()), "\n\nHuman: \n\nAssistant: Once upon");
    assert_eq!(
        response.choices[0]
            .finish_reason
            .value()
            .map(String::as_str),
        Some("length")
    );
}

#[tokio::test]
async fn anthropic_text_completion_sends_one_user_turn_and_answers_the_text_completion_shape() {
    let up = upstream(vec![completed(" Paris.", "max_tokens")]).await;
    let target = TextTarget::new(&up);
    let (response, usage) = complete(
        target
            .complete(json!({
                "model": TEXT_MODEL,
                "prompt": "The capital of France is",
                "max_tokens": 20,
                "stop": "\n",
            }))
            .await,
    );
    let seen = up.only();
    assert_eq!(seen.path, "/v1/complete");
    assert_eq!(
        seen.body,
        json!({
            "model": TEXT_MODEL,
            "prompt": "\n\nHuman: The capital of France is\n\nAssistant: ",
            "max_tokens_to_sample": 20,
            "stop_sequences": ["\n"],
        }),
        "a whitespace stop is kept under the reject policy, as the reference keeps it without drop_params"
    );
    assert_eq!(response.object, "text_completion");
    assert_eq!(response.choices[0].text, " Paris.");
    assert_eq!(
        response.choices[0]
            .finish_reason
            .value()
            .map(String::as_str),
        Some("length")
    );
    assert_eq!(usage.usage_source, UsageSource::Estimated);
}

#[tokio::test]
async fn anthropic_text_refuses_what_the_prompt_cannot_carry_before_sending() {
    let up = upstream(vec![completed("never", "stop_sequence")]).await;
    let target = TextTarget::new(&up);
    let tool_call = text_chat(vec![
        user("weather?"),
        json!({"role": "assistant", "content": null, "tool_calls": [{"id": "call_1", "type": "function", "function": {"name": "w", "arguments": "{}"}}]}),
    ]);
    let image = text_chat(vec![json!({"role": "user", "content": [
        {"type": "image_url", "image_url": {"url": "data:image/png;base64,iVBORw0KGgo="}}
    ]})]);
    let many = with(text_chat(vec![user("a")]), "n", json!(2));
    let penalty = with(text_chat(vec![user("a")]), "presence_penalty", json!(0.5));
    let tools = with(
        text_chat(vec![user("a")]),
        "tools",
        json!([{"type": "function", "function": {"name": "w", "parameters": {"type": "object"}}}]),
    );
    for body in [tool_call, image, many, penalty, tools] {
        let error = failure(target.chat(body.clone()).await);
        assert_eq!(
            (error.class, error.sent),
            (UpstreamErrorClass::BadRequest, false),
            "{body}"
        );
    }
    for prompt in [json!([1, 2, 3]), json!(["a", "b"]), json!([[1], [2]])] {
        let error = failure(
            target
                .complete(json!({"model": TEXT_MODEL, "prompt": prompt}))
                .await,
        );
        assert_eq!(
            (error.class, error.sent),
            (UpstreamErrorClass::BadRequest, false)
        );
    }
    let echo = failure(
        target
            .complete(json!({"model": TEXT_MODEL, "prompt": "a", "echo": true}))
            .await,
    );
    assert_eq!(
        (echo.class, echo.sent),
        (UpstreamErrorClass::BadRequest, false)
    );
    assert!(up.seen().is_empty(), "nothing reached the upstream");
}

#[tokio::test]
async fn anthropic_text_drop_policy_leaves_out_whitespace_stops_and_unsupported_parameters() {
    let up = upstream(vec![completed("ok", "stop_sequence")]).await;
    let target = TextTarget::with(
        &up,
        params(&[], UnsupportedPolicy::Drop),
        Arc::new(RealCatalog),
    );
    let body = json!({
        "model": TEXT_MODEL,
        "messages": [user("a")],
        "stop": ["\n", "END"],
        "presence_penalty": 0.5,
        "seed": 3,
    });
    complete(target.chat(body).await);
    let sent = up.only().body;
    assert_eq!(sent["stop_sequences"], json!(["END"]));
    assert!(sent.get("presence_penalty").is_none() && sent.get("seed").is_none());
    let error = failure(
        target
            .chat(with(text_chat(vec![user("a")]), "n", json!(2)))
            .await,
    );
    assert_eq!(
        (error.class, error.sent),
        (UpstreamErrorClass::BadRequest, false),
        "n above one is refused under drop too"
    );
}

#[tokio::test]
async fn anthropic_text_stream_relays_completion_events_skips_pings_and_ends_with_the_estimate() {
    let up = upstream(vec![Reply::Sse(STREAM_COMPLETION.to_owned())]).await;
    let target = TextTarget::new(&up);
    let chunks = items(
        target
            .chat(with(text_chat(vec![user("Hi")]), "stream", json!(true)))
            .await,
    )
    .await;
    assert_eq!(up.only().body["stream"], json!(true));
    assert_eq!(chat_text(&chunks), " Hello!");
    let events: Vec<&chat::Chunk> = chunks
        .iter()
        .filter_map(|item| match item {
            Ok(StreamItem::Event(chunk)) => Some(chunk),
            _ => None,
        })
        .collect();
    assert_eq!(
        events[0].choices[0].delta.role.value().map(String::as_str),
        Some("assistant")
    );
    assert!(
        events[1..]
            .iter()
            .all(|chunk| chunk.choices[0].delta.role.is_absent())
    );
    let last = events.last().unwrap();
    assert_eq!(
        last.choices[0].finish_reason.value().map(String::as_str),
        Some("stop")
    );
    assert!(
        matches!(
            chunks.last(),
            Some(Ok(StreamItem::Usage(usage))) if usage.usage_source == UsageSource::Estimated
        ),
        "the stream ends with the gateway's estimate"
    );
    assert!(chunks.iter().all(Result::is_ok));

    let up = upstream(vec![Reply::Sse(STREAM_COMPLETION.to_owned())]).await;
    let target = TextTarget::new(&up);
    let chunks = items(
        target
            .complete(json!({"model": TEXT_MODEL, "prompt": "Hi", "stream": true}))
            .await,
    )
    .await;
    let text: String = chunks
        .iter()
        .filter_map(|item| match item {
            Ok(StreamItem::Event(chunk)) => Some(chunk.choices[0].text.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(text, " Hello!");
    assert!(matches!(chunks.last(), Some(Ok(StreamItem::Usage(_)))));
}

#[tokio::test]
async fn anthropic_text_stream_error_event_fails_with_its_type_and_a_cut_stream_is_truncated() {
    let up = upstream(vec![Reply::Sse(STREAM_ERROR.to_owned())]).await;
    let target = TextTarget::new(&up);
    let chunks = items(
        target
            .chat(with(text_chat(vec![user("Hi")]), "stream", json!(true)))
            .await,
    )
    .await;
    let error = chunks.last().unwrap().as_ref().err().unwrap().clone();
    assert_eq!(
        (error.class, error.sent),
        (UpstreamErrorClass::Overloaded, true)
    );
    assert_eq!(error.provider_code.as_deref(), Some("overloaded_error"));

    let up = upstream(vec![Reply::Sse(STREAM_CUT.to_owned())]).await;
    let target = TextTarget::new(&up);
    let chunks = items(
        target
            .complete(json!({"model": TEXT_MODEL, "prompt": "Hi", "stream": true}))
            .await,
    )
    .await;
    let error = chunks.last().unwrap().as_ref().err().unwrap().clone();
    assert_eq!(
        (error.class, error.sent),
        (UpstreamErrorClass::Connection, true)
    );
    assert!(
        !chunks
            .iter()
            .any(|item| matches!(item, Ok(StreamItem::Usage(_)))),
        "a truncated stream yields no usage of its own"
    );
}

#[tokio::test]
async fn anthropic_text_error_answers_are_classified_by_status_and_type() {
    let up = upstream(vec![
        Reply::Json(429, error_body("rate_limit_error", "slow down"), Vec::new()),
        Reply::Json(
            400,
            error_body("invalid_request_error", "prompt is too long"),
            Vec::new(),
        ),
        Reply::Json(
            200,
            error_body("overloaded_error", "Overloaded"),
            Vec::new(),
        ),
        Reply::Json(200, json!({"type": "completion"}).to_string(), Vec::new()),
    ])
    .await;
    let target = TextTarget::new(&up);
    let mut classes = Vec::new();
    for _ in 0..4 {
        let error = failure(target.chat(text_chat(vec![user("a")])).await);
        classes.push((error.class, error.sent));
    }
    assert_eq!(
        classes,
        [
            (UpstreamErrorClass::RateLimited, true),
            (UpstreamErrorClass::ContextWindow, true),
            (UpstreamErrorClass::Overloaded, true),
            (UpstreamErrorClass::Server, true),
        ]
    );
}

#[tokio::test]
async fn anthropic_text_bound_refuses_a_model_the_reference_price_data_does_not_price() {
    let up = upstream(vec![completed("never", "stop_sequence")]).await;
    let target = TextTarget::new(&up);
    let refused = target
        .bound(chat_frozen(text_chat(vec![user("a")])), Some(10))
        .unwrap_err();
    assert_eq!(refused.reason, PRICE_MISSING);
    assert!(refused.refused_under_every_scope());
    let output_unpriced =
        TextTarget::with(&up, DeploymentParams::default(), priced(INPUT_ONLY_PRICES))
            .bound(chat_frozen(text_chat(vec![user("a")])), Some(10))
            .unwrap_err();
    assert!(
        output_unpriced.refused_under_every_scope(),
        "an unpriced output token is refused at admission: {output_unpriced:?}"
    );
    assert!(up.seen().is_empty());
}

#[tokio::test]
async fn anthropic_text_bound_with_an_operator_price_takes_the_counted_input_and_the_sent_cap() {
    let up = upstream(vec![completed("ok", "stop_sequence")]).await;
    let target = TextTarget::with(&up, DeploymentParams::default(), priced(OVERRIDE_PRICES));
    let chat = |cap: Option<u64>| {
        let body = text_chat(vec![user("a")]);
        chat_frozen(match cap {
            Some(cap) => with(body, "max_tokens", json!(cap)),
            None => body,
        })
    };
    let small = target.bound(chat(Some(100)), Some(1000)).unwrap();
    let large = target.bound(chat(Some(2000)), Some(1000)).unwrap();
    let defaulted = target.bound(chat(None), Some(1000)).unwrap();
    let window = target.bound(chat(Some(100)), None).unwrap();
    assert!(small < large, "the sent cap bounds the output");
    assert!(
        large < defaulted,
        "a call without a cap is bounded at the 4096 it sends"
    );
    assert!(
        small < window,
        "the counted input is tighter than the window"
    );
    let completion = target
        .bound(
            FrozenBody::Completions(
                serde_json::from_value(
                    json!({"model": TEXT_MODEL, "prompt": "a", "max_tokens": 100}),
                )
                .unwrap(),
            ),
            Some(1000),
        )
        .unwrap();
    assert_eq!(
        completion, small,
        "a text completion is bounded as the chat call"
    );
}
