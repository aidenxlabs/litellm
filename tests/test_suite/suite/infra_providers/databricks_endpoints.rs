//! The Databricks responses, Anthropic messages and embeddings routes of the built-in spec
//! ([协调方按推荐裁定 2026-12-07：ruling 142]). Reference behaviour, not recorded:
//! `litellm/llms/databricks/{responses,messages,embed}/` and `common_utils.py` (git a713ed6bab).

use std::sync::Arc;

use litellm_infra_providers_compat::BUILTIN_SPECS;
use litellm_infra_providers_compat::adapter::CompatAdapter;
use litellm_infra_providers_compat::quirks::builtin_registry;
use litellm_infra_providers_compat::spec::{KnownIds, ProviderSpec, SpecProtocol, ValidatedSpec};
use litellm_infra_providers_compat::validate::validate;
use litellm_ports::provider::{
    CostBoundProvider, EmbeddingsProvider, FrozenBody, MessagesProvider, Outcome, Protocol,
    ProtocolSet, ResponsesProvider, UpstreamError,
};
use litellm_protocol::{embeddings, messages, responses};
use litellm_test_suite::recording_server::{RecordingServer, Reply};
use litellm_util::secret::SecretValue;
use serde_json::{Value, json};

use super::agent_platforms::prices;
use super::p5_services::{adapter, adapter_priced, frozen};
use super::wire::{SECRET, Target, call, price};

const ID: &str = "databricks";
const CLAUDE: &str = "databricks-claude-sonnet-4-5";
const GPT: &str = "databricks-gpt-5-5";
const EMBEDDING: &str = "databricks-gte-large-en";

fn spec_text() -> &'static str {
    BUILTIN_SPECS
        .iter()
        .find(|(spec, _)| *spec == ID)
        .map(|(_, text)| *text)
        .unwrap()
}

fn validated() -> ValidatedSpec {
    validate(
        ProviderSpec::from_toml(spec_text()).unwrap(),
        &KnownIds::default(),
        &["o200k_base"],
        builtin_registry(),
    )
    .unwrap()
}

fn with_extra<T: serde::de::DeserializeOwned>(mut body: Value, extra: Value) -> T {
    if let (Some(target), Value::Object(extra)) = (body.as_object_mut(), extra) {
        target.extend(extra);
    }
    serde_json::from_value(body).unwrap()
}

struct Workspace {
    server: RecordingServer,
    adapter: CompatAdapter,
}

impl Workspace {
    async fn new(reply: Reply) -> Workspace {
        let server = RecordingServer::start().await.unwrap();
        server.queue(reply);
        Workspace {
            server,
            adapter: adapter(spec_text()),
        }
    }

    fn target(&self, model: &str) -> Target {
        Target::new(
            ID,
            &format!("{}/serving-endpoints", self.server.base_url()),
            model,
        )
    }

    async fn messages(
        &self,
        model: &str,
        extra: Value,
    ) -> Result<Outcome<messages::Response, messages::StreamEvent>, UpstreamError> {
        let target = self.target(model);
        let view = target.view();
        let creds = self
            .adapter
            .credentials_for(Some(SpecProtocol::Messages), &SecretValue::new(SECRET))
            .unwrap();
        let span = tracing::Span::none();
        let request = with_extra(
            json!({"model": "client-name", "max_tokens": 8,
                "messages": [{"role": "user", "content": "hi"}]}),
            extra,
        );
        self.adapter
            .messages(call(request, &view, &creds, &span))
            .await
    }

    async fn respond(&self, model: &str, extra: Value) -> Result<(), UpstreamError> {
        let target = self.target(model);
        let view = target.view();
        let creds = self
            .adapter
            .credentials_for(Some(SpecProtocol::Responses), &SecretValue::new(SECRET))
            .unwrap();
        let span = tracing::Span::none();
        let request: responses::Request =
            with_extra(json!({"model": "client-name", "input": "hi"}), extra);
        self.adapter
            .responses(call(request, &view, &creds, &span))
            .await
            .map(|_| ())
    }

    async fn embed(&self, model: &str, extra: Value) -> Result<(), UpstreamError> {
        let target = self.target(model);
        let view = target.view();
        let creds = self
            .adapter
            .credentials_for(Some(SpecProtocol::Embeddings), &SecretValue::new(SECRET))
            .unwrap();
        let span = tracing::Span::none();
        let request: embeddings::Request =
            with_extra(json!({"model": "client-name", "input": ["a", "b"]}), extra);
        self.adapter
            .embed(call(request, &view, &creds, &span))
            .await
            .map(|_| ())
    }
}

fn messages_reply() -> Reply {
    Reply::json(
        200,
        &json!({
            "id": "msg_1", "type": "message", "role": "assistant", "model": CLAUDE,
            "content": [{"type": "text", "text": "ok"}],
            "stop_reason": "end_turn", "stop_sequence": null,
            "usage": {"input_tokens": 5, "output_tokens": 2, "cache_read_input_tokens": 1}
        }),
    )
}

fn responses_reply() -> Reply {
    Reply::json(
        200,
        &json!({
            "id": "resp_1", "object": "response", "model": GPT, "status": "completed",
            "output": [], "usage": {"input_tokens": 3, "output_tokens": 4, "total_tokens": 7}
        }),
    )
}

fn embeddings_reply() -> Reply {
    Reply::json(
        200,
        &json!({
            "object": "list", "model": EMBEDDING,
            "data": [
                {"object": "embedding", "index": 0, "embedding": [0.5, 0.25]},
                {"object": "embedding", "index": 1, "embedding": [0.125, 0.75]}
            ],
            "usage": {"prompt_tokens": 4, "total_tokens": 4}
        }),
    )
}

#[test]
fn only_a_claude_serving_endpoint_answers_on_the_anthropic_messages_route() {
    let spec = validated();
    let only = |protocols: &[Protocol]| {
        protocols
            .iter()
            .fold(ProtocolSet::EMPTY, |set, protocol| set.with(*protocol))
    };
    let decisions = spec.services();
    let with_services =
        |set: ProtocolSet| set.iter().chain(decisions.iter()).collect::<ProtocolSet>();
    for claude in [CLAUDE, "system.ai.claude-opus-4-5"] {
        assert_eq!(
            spec.endpoints_for(claude),
            with_services(only(&[Protocol::Chat, Protocol::Messages])),
            "{claude}"
        );
    }
    for other in [GPT, EMBEDDING, "my-endpoint"] {
        assert_eq!(
            spec.endpoints_for(other),
            with_services(only(&[
                Protocol::Chat,
                Protocol::Responses,
                Protocol::Embeddings
            ])),
            "{other}"
        );
    }
}

#[tokio::test]
async fn messages_post_the_anthropic_body_under_the_serving_endpoints_base_with_the_bearer_key() {
    let workspace = Workspace::new(messages_reply()).await;
    let Outcome::Complete(_, usage) = workspace
        .messages(CLAUDE, json!({"temperature": 0.2}))
        .await
        .unwrap()
    else {
        panic!("expected a complete outcome");
    };
    assert_eq!(
        (usage.input_uncached, usage.cache_read, usage.output_text),
        (5, 1, 2)
    );
    let sent = workspace.server.requests();
    assert_eq!(sent.len(), 1);
    assert_eq!(
        (sent[0].method.as_str(), sent[0].path.as_str()),
        ("POST", "/serving-endpoints/anthropic/v1/messages")
    );
    assert_eq!(
        sent[0].header("authorization"),
        Some(format!("Bearer {SECRET}").as_str())
    );
    assert_eq!(sent[0].header("anthropic-version"), Some("2023-06-01"));
    assert_eq!(sent[0].header("x-api-key"), None);
    let body = sent[0].json();
    assert_eq!(body["model"], CLAUDE);
    assert_eq!(body["max_tokens"], 8);
}

#[tokio::test]
async fn a_messages_call_to_a_model_without_the_anthropic_route_is_refused_before_sending() {
    let workspace = Workspace::new(messages_reply()).await;
    assert!(workspace.messages(GPT, json!({})).await.is_err());
    assert!(workspace.server.requests().is_empty());
}

#[tokio::test]
async fn messages_refuse_a_field_outside_the_declared_set_before_sending() {
    let workspace = Workspace::new(messages_reply()).await;
    assert!(
        workspace
            .messages(CLAUDE, json!({"service_tier": "auto"}))
            .await
            .is_err()
    );
    assert!(workspace.server.requests().is_empty());
}

#[tokio::test]
async fn responses_post_the_openai_body_with_store_off_under_the_serving_endpoints_base() {
    let workspace = Workspace::new(responses_reply()).await;
    workspace
        .respond(GPT, json!({"max_output_tokens": 16, "store": true}))
        .await
        .unwrap();
    let sent = workspace.server.requests();
    assert_eq!(sent.len(), 1);
    assert_eq!(
        (sent[0].method.as_str(), sent[0].path.as_str()),
        ("POST", "/serving-endpoints/responses")
    );
    assert_eq!(
        sent[0].header("authorization"),
        Some(format!("Bearer {SECRET}").as_str())
    );
    assert_eq!(sent[0].header("anthropic-version"), None);
    let body = sent[0].json();
    assert_eq!(body["model"], GPT);
    assert_eq!(body["store"], false);
    assert_eq!(body["max_output_tokens"], 16);
}

#[tokio::test]
async fn responses_refuse_a_field_outside_the_declared_set_before_sending() {
    let workspace = Workspace::new(responses_reply()).await;
    assert!(
        workspace
            .respond(GPT, json!({"service_tier": "flex"}))
            .await
            .is_err()
    );
    assert!(workspace.server.requests().is_empty());
}

#[tokio::test]
async fn embeddings_post_model_and_input_only_under_the_serving_endpoints_base() {
    let workspace = Workspace::new(embeddings_reply()).await;
    workspace.embed(EMBEDDING, json!({})).await.unwrap();
    let sent = workspace.server.requests();
    assert_eq!(sent.len(), 1);
    assert_eq!(
        (sent[0].method.as_str(), sent[0].path.as_str()),
        ("POST", "/serving-endpoints/embeddings")
    );
    assert_eq!(
        sent[0].header("authorization"),
        Some(format!("Bearer {SECRET}").as_str())
    );
    let body = sent[0].json();
    assert_eq!(body["model"], EMBEDDING);
    assert_eq!(body["input"], json!(["a", "b"]));
    assert!(body.get("encoding_format").is_none());
}

#[tokio::test]
async fn embeddings_refuse_every_optional_parameter_since_the_reference_supports_none() {
    for extra in [
        json!({"encoding_format": "float"}),
        json!({"dimensions": 256}),
        json!({"user": "u-1"}),
    ] {
        let workspace = Workspace::new(embeddings_reply()).await;
        assert!(
            workspace.embed(EMBEDDING, extra.clone()).await.is_err(),
            "{extra}"
        );
        assert!(workspace.server.requests().is_empty(), "{extra}");
    }
}

#[test]
fn a_new_route_on_an_unpriced_model_is_refused_at_admission_and_a_priced_one_is_bounded() {
    let target = Target::new(
        ID,
        "https://dbc.example.cloud.databricks.com/serving-endpoints",
        "unpriced-endpoint",
    );
    let view = target.view();
    let embed = || {
        frozen(FrozenBody::Embeddings(with_extra(
            json!({"model": "client-name", "input": "hi"}),
            json!({}),
        )))
    };
    let refused = adapter(spec_text())
        .bound(&view, &embed(), &price())
        .unwrap_err();
    assert_eq!(refused.reason, "price_missing");

    let priced_target = Target::new(
        ID,
        "https://dbc.example.cloud.databricks.com/serving-endpoints",
        EMBEDDING,
    );
    let priced_view = priced_target.view();
    let priced = adapter_priced(
        spec_text(),
        Arc::new(prices(json!({
            "databricks/databricks-gte-large-en": {
                "litellm_provider": "databricks", "mode": "embedding",
                "max_input_tokens": 8192, "input_cost_per_token": 0.00000013
            }
        }))),
    );
    assert!(priced.bound(&priced_view, &embed(), &price()).is_ok());
}
