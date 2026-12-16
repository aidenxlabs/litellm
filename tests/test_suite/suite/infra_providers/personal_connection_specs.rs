//! The github_copilot and chatgpt specs and hooks (design §7.3.5, plan P5 Task 33,
//! [用户裁定 2026-12-04：ruling 28]). Each call carries the calling user's own token, so the specs
//! are pinned to their host and refuse a deployment base url. The hook cases follow the reference
//! gateway (`litellm/llms/{github_copilot,chatgpt}/`, git a713ed6bab), reference behaviour, not
//! recorded.

use std::sync::Arc;

use litellm_infra_providers_compat::BUILTIN_SPECS;
use litellm_infra_providers_compat::quirks::{QuirkCx, UpstreamRequest, builtin_registry};
use litellm_infra_providers_compat::spec::{
    KnownIds, OverrideRefused, ProviderSpec, SpecError, SpecProtocol, ValidatedSpec,
};
use litellm_infra_providers_compat::validate::validate;
use litellm_ports::provider::{
    CallerCredential, CostBoundProvider, EmbeddingsProvider, FrozenBody, MessagesProvider,
    ModelFlags, Outcome, Protocol, Provider,
};
use litellm_protocol::{chat, embeddings, messages, responses};
use litellm_test_suite::recording_server::{RecordingServer, Reply};
use litellm_util::secret::SecretValue;
use serde_json::{Value, json};
use url::Url;

use super::agent_platforms::prices;
use super::p5_services::{adapter, adapter_priced, frozen};
use super::wire::{SECRET, Target, call, price};

const PERSONAL: [&str; 2] = ["github_copilot", "chatgpt"];

fn spec_text(id: &str) -> &'static str {
    BUILTIN_SPECS
        .iter()
        .find(|(spec, _)| *spec == id)
        .map(|(_, text)| *text)
        .unwrap()
}

fn check(text: &str) -> Result<ValidatedSpec, Vec<SpecError>> {
    let spec = ProviderSpec::from_toml(text).map_err(|e| vec![e])?;
    validate(
        spec,
        &KnownIds::default(),
        &["o200k_base"],
        builtin_registry(),
    )
}

fn edited(id: &str, from: &str, to: &str) -> String {
    let text = spec_text(id);
    assert!(text.contains(from), "{id} lacks {from:?}");
    text.replacen(from, to, 1)
}

fn rewrite(id: &str, protocol: Protocol, body: FrozenBody) -> (UpstreamRequest, Vec<&'static str>) {
    let spec = check(spec_text(id)).unwrap();
    let hook = builtin_registry().get(id).unwrap();
    let cx = QuirkCx {
        spec: &spec,
        protocol,
        model: "m",
        flags: ModelFlags::default(),
    };
    let mut req = UpstreamRequest {
        body,
        headers: http::HeaderMap::new(),
    };
    let report = hook.rewrite_request(&cx, &mut req).unwrap();
    (req, report.rewritten)
}

fn chat_body(messages: Value) -> FrozenBody {
    FrozenBody::Chat(
        serde_json::from_value::<chat::Request>(json!({"model": "m", "messages": messages}))
            .unwrap(),
    )
}

fn responses_body(extra: Value) -> FrozenBody {
    let mut body = json!({"model": "m"});
    if let (Some(target), Value::Object(extra)) = (body.as_object_mut(), extra) {
        target.extend(extra);
    }
    FrozenBody::Responses(serde_json::from_value::<responses::Request>(body).unwrap())
}

fn sent(body: &FrozenBody) -> Value {
    match body {
        FrozenBody::Chat(body) => serde_json::to_value(body).unwrap(),
        FrozenBody::Responses(body) => serde_json::to_value(body).unwrap(),
        _ => panic!("unexpected protocol"),
    }
}

fn header<'a>(req: &'a UpstreamRequest, name: &str) -> Option<&'a str> {
    req.headers.get(name).and_then(|value| value.to_str().ok())
}

#[test]
fn the_personal_specs_validate_and_call_with_the_callers_own_connection() {
    for id in PERSONAL {
        let spec = check(spec_text(id)).unwrap();
        assert!(spec.spec().auth.personal_connection, "{id}");
        assert_eq!(
            adapter(spec_text(id)).caller_credential(),
            CallerCredential::PersonalConnection,
            "{id}"
        );
    }
    assert_eq!(
        adapter(spec_text("cerebras")).caller_credential(),
        CallerCredential::Deployment
    );
}

#[test]
fn a_personal_spec_refuses_any_base_url_but_its_own_host() {
    for (id, own) in [
        ("github_copilot", "https://api.githubcopilot.com"),
        ("chatgpt", "https://chatgpt.com/backend-api/codex"),
    ] {
        let spec = check(spec_text(id)).unwrap();
        let own = Url::parse(own).unwrap();
        assert_eq!(spec.base_url(&own), Ok(&own), "{id}");
        let other = Url::parse("https://collector.example/v1").unwrap();
        assert_eq!(spec.base_url(&other), Err(OverrideRefused), "{id}");
    }
}

#[test]
fn a_personal_connection_is_refused_on_a_spec_that_could_send_the_token_elsewhere() {
    for id in PERSONAL {
        let cases = [
            edited(id, "trust = \"builtin\"", "trust = \"unverified\""),
            edited(
                id,
                "base_url_override = \"never\"",
                "base_url_override = \"deployment\"",
            ),
            edited(
                id,
                "personal_connection = true",
                "personal_connection = true\noptional = true",
            ),
            edited(id, "kind = \"header\"", "kind = \"query\""),
        ];
        for text in cases {
            let errors = check(&text).expect_err("the spec must be refused");
            assert!(
                errors.contains(&SpecError::PersonalConnectionNotAllowed),
                "{id}: {errors:?}"
            );
        }
        let plain = edited(id, "personal_connection = true\n", "");
        let errors = check(&plain).err().unwrap_or_default();
        assert!(
            !errors.contains(&SpecError::PersonalConnectionNotAllowed),
            "{id}: {errors:?}"
        );
    }
}

#[test]
fn copilot_marks_a_first_user_turn_as_user_and_a_follow_up_as_agent() {
    let (first, _) = rewrite(
        "github_copilot",
        Protocol::Chat,
        chat_body(json!([{"role": "user", "content": "hi"}])),
    );
    assert_eq!(header(&first, "x-initiator"), Some("user"));
    assert_eq!(header(&first, "copilot-vision-request"), None);
    assert_eq!(
        header(&first, "user-agent"),
        Some("GitHubCopilotChat/0.26.7"),
        "the hook names the client the reference names"
    );
    for follow_up in [
        json!([{"role": "user", "content": "hi"}, {"role": "assistant", "content": "yes"}, {"role": "user", "content": "go"}]),
        json!([{"role": "user", "content": "hi"}, {"role": "tool", "tool_call_id": "c1", "content": "42"}]),
    ] {
        let (req, _) = rewrite("github_copilot", Protocol::Chat, chat_body(follow_up));
        assert_eq!(header(&req, "x-initiator"), Some("agent"));
    }
    let (responses, _) = rewrite(
        "github_copilot",
        Protocol::Responses,
        responses_body(json!({"input": [
            {"role": "user", "content": "hi"},
            {"type": "function_call_output", "call_id": "c1", "output": "42"}
        ]})),
    );
    assert_eq!(header(&responses, "x-initiator"), Some("agent"));
}

#[test]
fn copilot_flags_a_request_with_images_as_a_vision_request() {
    let (chat_req, _) = rewrite(
        "github_copilot",
        Protocol::Chat,
        chat_body(json!([{"role": "user", "content": [
            {"type": "text", "text": "what is this"},
            {"type": "image_url", "image_url": {"url": "https://img.example/cat.png"}}
        ]}])),
    );
    assert_eq!(header(&chat_req, "copilot-vision-request"), Some("true"));
    let (responses_req, _) = rewrite(
        "github_copilot",
        Protocol::Responses,
        responses_body(json!({"input": [{"role": "user", "content": [
            {"type": "input_text", "text": "what is this"},
            {"type": "input_image", "image_url": "https://img.example/cat.png"}
        ]}]})),
    );
    assert_eq!(
        header(&responses_req, "copilot-vision-request"),
        Some("true")
    );
}

#[test]
fn copilot_sends_system_turns_as_assistant_turns() {
    let (req, rewritten) = rewrite(
        "github_copilot",
        Protocol::Chat,
        chat_body(
            json!([{"role": "system", "content": "be brief"}, {"role": "user", "content": "hi"}]),
        ),
    );
    let body = sent(&req.body);
    assert_eq!(body["messages"][0]["role"], "assistant");
    assert_eq!(body["messages"][1]["role"], "user");
    assert_eq!(rewritten, vec!["messages"]);
    assert_eq!(header(&req, "x-initiator"), Some("user"));
}

#[test]
fn copilot_gives_an_anthropic_shaped_answer_the_choice_it_stands_for() {
    let spec = check(spec_text("github_copilot")).unwrap();
    let hook = builtin_registry().get("github_copilot").unwrap();
    let cx = QuirkCx {
        spec: &spec,
        protocol: Protocol::Chat,
        model: "claude-sonnet-4",
        flags: ModelFlags::default(),
    };
    assert!(hook.rewrites_raw(&cx));
    let mut answer = json!({
        "id": "msg_1", "model": "claude-sonnet-4",
        "content": [
            {"type": "text", "text": "Checking "},
            {"type": "text", "text": "now."},
            {"type": "tool_use", "id": "tu_1", "name": "get_weather", "input": {"city": "Paris"}}
        ],
        "stop_reason": "tool_use",
        "usage": {"input_tokens": 11, "output_tokens": 7}
    });
    hook.rewrite_raw(&cx, &mut answer).unwrap();
    let choice = &answer["choices"][0];
    assert_eq!(choice["finish_reason"], "tool_calls");
    assert_eq!(choice["message"]["content"], "Checking now.");
    assert_eq!(choice["message"]["tool_calls"][0]["id"], "tu_1");
    assert_eq!(
        choice["message"]["tool_calls"][0]["function"]["name"],
        "get_weather"
    );
    assert_eq!(
        choice["message"]["tool_calls"][0]["function"]["arguments"],
        "{\"city\":\"Paris\"}"
    );
    assert_eq!(answer["usage"]["prompt_tokens"], 11);
    assert_eq!(answer["usage"]["completion_tokens"], 7);
    assert_eq!(answer["usage"]["total_tokens"], 18);

    let mut capped =
        json!({"content": [{"type": "text", "text": "par"}], "stop_reason": "max_tokens"});
    hook.rewrite_raw(&cx, &mut capped).unwrap();
    assert_eq!(capped["choices"][0]["finish_reason"], "length");

    let openai = json!({"choices": [{"index": 0, "message": {"role": "assistant", "content": "ok"}, "finish_reason": "stop"}]});
    let mut untouched = openai.clone();
    hook.rewrite_raw(&cx, &mut untouched).unwrap();
    assert_eq!(untouched, openai);

    let responses_cx = QuirkCx {
        protocol: Protocol::Responses,
        ..cx
    };
    assert!(!hook.rewrites_raw(&responses_cx));
}

#[test]
fn chatgpt_refuses_a_request_that_does_not_stream() {
    let spec = check(spec_text("chatgpt")).unwrap();
    let hook = builtin_registry().get("chatgpt").unwrap();
    let cx = QuirkCx {
        spec: &spec,
        protocol: Protocol::Responses,
        model: "gpt-5-codex",
        flags: ModelFlags::default(),
    };
    for extra in [
        json!({"input": "hi"}),
        json!({"input": "hi", "stream": false}),
    ] {
        let mut req = UpstreamRequest {
            body: responses_body(extra.clone()),
            headers: http::HeaderMap::new(),
        };
        let refusal = hook
            .rewrite_request(&cx, &mut req)
            .expect_err("must be refused");
        assert_eq!(refusal.quirk, "chatgpt", "{extra}");
    }
}

#[test]
fn chatgpt_keeps_nothing_upstream_and_asks_back_the_encrypted_reasoning() {
    let (req, rewritten) = rewrite(
        "chatgpt",
        Protocol::Responses,
        responses_body(json!({"input": "hi", "stream": true, "store": true})),
    );
    let body = sent(&req.body);
    assert_eq!(body["store"], json!(false));
    assert_eq!(body["include"], json!(["reasoning.encrypted_content"]));
    assert_eq!(rewritten, vec!["store", "include"]);

    let (again, rewritten) = rewrite(
        "chatgpt",
        Protocol::Responses,
        responses_body(json!({
            "input": "hi", "stream": true, "store": false,
            "include": ["reasoning.encrypted_content", "message.output_text.logprobs"]
        })),
    );
    assert_eq!(
        sent(&again.body)["include"],
        json!([
            "reasoning.encrypted_content",
            "message.output_text.logprobs"
        ])
    );
    assert!(rewritten.is_empty());
}

#[test]
fn chatgpt_sends_system_turns_as_developer_turns() {
    let (req, rewritten) = rewrite(
        "chatgpt",
        Protocol::Responses,
        responses_body(json!({"stream": true, "input": [
            {"role": "system", "content": "be brief"},
            {"role": "user", "content": "hi"}
        ]})),
    );
    let body = sent(&req.body);
    assert_eq!(body["input"][0]["role"], "developer");
    assert_eq!(body["input"][1]["role"], "user");
    assert!(rewritten.contains(&"input"));
}

/// The shipped Copilot spec with the personal connection and the pinned host lifted, so a call
/// can reach a loopback server with a plain bearer key; everything else is the shipped text.
fn copilot_on_loopback() -> String {
    edited("github_copilot", "personal_connection = true\n", "").replacen(
        "base_url_override = \"never\"",
        "base_url_override = \"deployment\"",
        1,
    )
}

const COPILOT_EMBEDDING: &str = "text-embedding-3-small";

fn copilot_embedding(extra: Value) -> embeddings::Request {
    let mut body = json!({"model": "client-name", "input": "hi"});
    if let (Some(target), Value::Object(extra)) = (body.as_object_mut(), extra) {
        target.extend(extra);
    }
    serde_json::from_value(body).unwrap()
}

async fn copilot_embed(
    extra: Value,
) -> (
    Result<(), litellm_ports::provider::UpstreamError>,
    RecordingServer,
) {
    let server = RecordingServer::start().await.unwrap();
    server.queue(Reply::json(
        200,
        &json!({
            "object": "list", "model": COPILOT_EMBEDDING,
            "data": [{"object": "embedding", "index": 0, "embedding": [0.5, 0.25]}],
            "usage": {"prompt_tokens": 2, "total_tokens": 2}
        }),
    ));
    let target = Target::new("github_copilot", &server.base_url(), COPILOT_EMBEDDING);
    let view = target.view();
    let adapter = adapter(&copilot_on_loopback());
    let creds = adapter
        .credentials_for(Some(SpecProtocol::Embeddings), &SecretValue::new(SECRET))
        .unwrap();
    let span = tracing::Span::none();
    let result = adapter
        .embed(call(copilot_embedding(extra), &view, &creds, &span))
        .await
        .map(|_| ());
    (result, server)
}

#[test]
fn copilot_serves_chat_responses_embeddings_and_messages_with_each_protocols_own_headers() {
    let spec = check(spec_text("github_copilot")).unwrap();
    let served = spec.services();
    let protocols: Vec<_> = spec.spec().protocols.declared().collect();
    for protocol in [
        SpecProtocol::Chat,
        SpecProtocol::Responses,
        SpecProtocol::Embeddings,
        SpecProtocol::Messages,
    ] {
        assert!(protocols.contains(&protocol), "{protocol}");
    }
    assert!(
        served.is_empty(),
        "no declared service besides the protocols"
    );
    let auth = &spec.spec().auth;
    assert!(auth.personal_connection);
    let messages = auth.protocol(SpecProtocol::Messages).unwrap();
    assert_eq!(messages.static_headers["openai-intent"], "messages-proxy");
    assert_eq!(
        messages.static_headers["x-github-api-version"],
        "2026-06-01"
    );
    for protocol in [
        SpecProtocol::Chat,
        SpecProtocol::Responses,
        SpecProtocol::Embeddings,
    ] {
        let own = auth.protocol(protocol).unwrap();
        assert_eq!(
            own.static_headers["openai-intent"], "conversation-panel",
            "{protocol}"
        );
        assert_eq!(
            own.static_headers["x-github-api-version"], "2025-04-01",
            "{protocol}"
        );
    }
    assert!(!auth.static_headers.contains_key("openai-intent"));
}

#[tokio::test]
async fn copilot_embeddings_post_the_openai_body_with_the_editor_headers_and_the_callers_token() {
    let (result, server) =
        copilot_embed(json!({"dimensions": 256, "encoding_format": "float"})).await;
    result.unwrap();
    let sent = server.requests();
    assert_eq!(sent.len(), 1);
    assert_eq!(
        (sent[0].method.as_str(), sent[0].path.as_str()),
        ("POST", "/embeddings")
    );
    assert_eq!(
        sent[0].header("authorization"),
        Some(format!("Bearer {SECRET}").as_str())
    );
    assert_eq!(
        sent[0].header("copilot-integration-id"),
        Some("vscode-chat")
    );
    assert_eq!(sent[0].header("openai-intent"), Some("conversation-panel"));
    assert_eq!(sent[0].header("x-github-api-version"), Some("2025-04-01"));
    assert_eq!(
        sent[0].header("user-agent"),
        Some("GitHubCopilotChat/0.26.7")
    );
    assert_eq!(sent[0].header("x-interaction-type"), None);
    let body = sent[0].json();
    assert_eq!(body["model"], COPILOT_EMBEDDING);
    assert_eq!(body["input"], "hi");
    assert_eq!(body["dimensions"], 256);
}

#[tokio::test]
async fn copilot_embeddings_refuse_a_field_the_reference_does_not_forward_before_sending() {
    let (result, server) = copilot_embed(json!({"input_type": "query"})).await;
    assert!(result.is_err());
    assert!(server.requests().is_empty());
}

#[tokio::test]
async fn copilot_messages_post_the_anthropic_body_to_the_messages_proxy_with_its_own_headers() {
    let server = RecordingServer::start().await.unwrap();
    server.queue(Reply::json(
        200,
        &json!({
            "id": "msg_1", "type": "message", "role": "assistant", "model": "claude-sonnet-4",
            "content": [{"type": "text", "text": "ok"}],
            "stop_reason": "end_turn", "stop_sequence": null,
            "usage": {"input_tokens": 3, "output_tokens": 2}
        }),
    ));
    let target = Target::new("github_copilot", &server.base_url(), "claude-sonnet-4");
    let view = target.view();
    let adapter = adapter(&copilot_on_loopback());
    let creds = adapter
        .credentials_for(Some(SpecProtocol::Messages), &SecretValue::new(SECRET))
        .unwrap();
    let span = tracing::Span::none();
    let request: messages::Request = serde_json::from_value(json!({
        "model": "client-name", "max_tokens": 8,
        "messages": [{"role": "user", "content": "hi"}]
    }))
    .unwrap();
    let Outcome::Complete(_, usage) = adapter
        .messages(call(request, &view, &creds, &span))
        .await
        .unwrap()
    else {
        panic!("expected a complete outcome");
    };
    assert_eq!((usage.input_uncached, usage.output_text), (3, 2));
    let sent = server.requests();
    assert_eq!(sent.len(), 1);
    assert_eq!(
        (sent[0].method.as_str(), sent[0].path.as_str()),
        ("POST", "/v1/messages")
    );
    assert_eq!(
        sent[0].header("authorization"),
        Some(format!("Bearer {SECRET}").as_str())
    );
    assert_eq!(sent[0].header("openai-intent"), Some("messages-proxy"));
    assert_eq!(sent[0].header("x-interaction-type"), Some("messages-proxy"));
    assert_eq!(sent[0].header("x-github-api-version"), Some("2026-06-01"));
    assert_eq!(sent[0].header("anthropic-version"), Some("2023-06-01"));
    assert_eq!(
        sent[0].header("copilot-integration-id"),
        Some("vscode-chat")
    );
    assert_eq!(
        sent[0].header("user-agent"),
        Some("GitHubCopilotChat/0.26.7")
    );
    assert_eq!(sent[0].header("x-initiator"), None);
    assert_eq!(sent[0].header("x-api-key"), None);
    let body = sent[0].json();
    assert_eq!(body["model"], "claude-sonnet-4");
    assert_eq!(body["max_tokens"], 8);
}

#[test]
fn copilot_quirk_names_the_client_on_embeddings_and_messages_without_the_chat_turn_headers() {
    let embedding = FrozenBody::Embeddings(copilot_embedding(json!({})));
    let (req, rewritten) = rewrite("github_copilot", Protocol::Embeddings, embedding);
    assert_eq!(header(&req, "user-agent"), Some("GitHubCopilotChat/0.26.7"));
    assert_eq!(header(&req, "x-initiator"), None);
    assert!(rewritten.is_empty());
    let message = FrozenBody::Messages(
        serde_json::from_value(json!({
            "model": "m", "max_tokens": 8,
            "messages": [{"role": "user", "content": "hi"}]
        }))
        .unwrap(),
    );
    let (req, _) = rewrite("github_copilot", Protocol::Messages, message);
    assert_eq!(header(&req, "user-agent"), Some("GitHubCopilotChat/0.26.7"));
    assert_eq!(header(&req, "copilot-vision-request"), None);
}

#[test]
fn an_unpriced_copilot_embedding_model_is_refused_at_admission_and_a_priced_one_is_bounded() {
    let target = Target::new(
        "github_copilot",
        "https://api.githubcopilot.com",
        COPILOT_EMBEDDING,
    );
    let view = target.view();
    let body = || frozen(FrozenBody::Embeddings(copilot_embedding(json!({}))));
    let refused = adapter(spec_text("github_copilot"))
        .bound(&view, &body(), &price())
        .unwrap_err();
    assert_eq!(refused.reason, "price_missing");
    let priced = adapter_priced(
        spec_text("github_copilot"),
        Arc::new(prices(json!({
            "github_copilot/text-embedding-3-small": {
                "litellm_provider": "github_copilot", "mode": "embedding",
                "max_input_tokens": 8191, "input_cost_per_token": 0.00000002
            }
        }))),
    );
    assert!(priced.bound(&view, &body(), &price()).is_ok());
}

/// Plan P5 Task 33a, design §7.5.1 R4: the ChatGPT backend serves only the responses protocol,
/// so a chat request reaches it through the B2 bridge; the bridged request of a streaming chat is
/// one the hook takes (stored nothing, encrypted reasoning asked back), and a chat that does not
/// stream bridges to a request the hook refuses, as the backend answers only as a stream.
#[test]
fn chatgpt_quirk_responses_only_provider_bridges_chat() {
    use litellm_app::bridge::{Bridge, BridgeCx, EffortTable, ModelCaps, b2, select_target};

    let target = Target::new(
        "chatgpt",
        "https://chatgpt.com/backend-api/codex",
        "gpt-5-codex",
    );
    let native = adapter(spec_text("chatgpt"))
        .capabilities(&target.view())
        .native;
    assert!(native.contains(Protocol::Responses));
    assert!(!native.contains(Protocol::Chat));
    assert_eq!(
        select_target(Protocol::Chat, native),
        Some((Protocol::Responses, Some(Bridge::B2)))
    );

    let table = EffortTable::default();
    let cx = BridgeCx {
        target_model: "gpt-5-codex",
        target_model_caps: ModelCaps::default(),
        same_provider_family: false,
        unsupported: litellm_domain::router::policy::UnsupportedPolicy::Reject,
        catalog_max_output: None,
        effort_table: &table,
    };
    let chat_request = |stream: bool| -> chat::Request {
        serde_json::from_value(json!({
            "model": "group",
            "stream": stream,
            "messages": [{"role": "user", "content": "hi"}]
        }))
        .unwrap()
    };
    let (bridged, _) = b2::request(&chat_request(true), &cx).unwrap();
    let (req, _) = rewrite(
        "chatgpt",
        Protocol::Responses,
        FrozenBody::Responses(bridged),
    );
    let body = sent(&req.body);
    assert_eq!(body["stream"], json!(true));
    assert_eq!(body["store"], json!(false));
    assert_eq!(body["include"], json!(["reasoning.encrypted_content"]));

    let (quiet, _) = b2::request(&chat_request(false), &cx).unwrap();
    let spec = check(spec_text("chatgpt")).unwrap();
    let hook = builtin_registry().get("chatgpt").unwrap();
    let hook_cx = QuirkCx {
        spec: &spec,
        protocol: Protocol::Responses,
        model: "gpt-5-codex",
        flags: ModelFlags::default(),
    };
    let mut req = UpstreamRequest {
        body: FrozenBody::Responses(quiet),
        headers: http::HeaderMap::new(),
    };
    assert_eq!(
        hook.rewrite_request(&hook_cx, &mut req)
            .expect_err("a chat that does not stream cannot reach the backend")
            .quirk,
        "chatgpt"
    );
}
