//! The Bedrock Mantle responses and Anthropic messages routes ([协调方按推荐裁定 2026-12-07：ruling
//! 142]). Reference behaviour, not recorded: `litellm/llms/bedrock_mantle/{responses,messages}/`
//! and `litellm/llms/bedrock/messages/mantle_transformation.py` (git a713ed6bab).

use litellm_infra_providers_compat::BUILTIN_SPECS;
use litellm_infra_providers_compat::spec::SpecProtocol;
use litellm_ports::provider::{
    CostBoundProvider, FrozenBody, MessagesProvider, Outcome, ResponsesProvider,
};
use litellm_protocol::{messages, responses};
use litellm_test_suite::recording_server::{RecordingServer, Reply};
use litellm_util::secret::SecretValue;
use serde_json::{Value, json};

use super::p5_services::{adapter, frozen};
use super::wire::{SECRET, Target, call, price};

const ID: &str = "bedrock_mantle";

fn spec_text() -> &'static str {
    BUILTIN_SPECS
        .iter()
        .find(|(spec, _)| *spec == ID)
        .map(|(_, text)| *text)
        .unwrap()
}

fn with_extra<T: serde::de::DeserializeOwned>(mut body: Value, extra: Value) -> T {
    if let (Some(target), Value::Object(extra)) = (body.as_object_mut(), extra) {
        target.extend(extra);
    }
    serde_json::from_value(body).unwrap()
}

async fn respond(base_path: &str, extra: Value) -> (bool, RecordingServer) {
    let server = RecordingServer::start().await.unwrap();
    server.queue(Reply::json(
        200,
        &json!({
            "id": "resp_1", "object": "response", "model": "gpt-oss-120b", "status": "completed",
            "output": [], "usage": {"input_tokens": 3, "output_tokens": 4, "total_tokens": 7}
        }),
    ));
    let target = Target::new(
        ID,
        &format!("{}{base_path}", server.base_url()),
        "openai.gpt-oss-120b",
    );
    let view = target.view();
    let adapter = adapter(spec_text());
    let creds = adapter
        .credentials_for(Some(SpecProtocol::Responses), &SecretValue::new(SECRET))
        .unwrap();
    let span = tracing::Span::none();
    let request: responses::Request =
        with_extra(json!({"model": "client-name", "input": "hi"}), extra);
    let ok = adapter
        .responses(call(request, &view, &creds, &span))
        .await
        .is_ok();
    (ok, server)
}

#[tokio::test]
async fn responses_post_under_the_prefix_the_deployment_base_names_with_the_bearer_key() {
    for prefix in ["/v1", "/openai/v1"] {
        let (ok, server) = respond(prefix, json!({"max_output_tokens": 16})).await;
        assert!(ok, "{prefix}");
        let sent = server.requests();
        assert_eq!(
            (sent[0].method.as_str(), sent[0].path.as_str()),
            ("POST", format!("{prefix}/responses").as_str())
        );
        assert_eq!(
            sent[0].header("authorization"),
            Some(format!("Bearer {SECRET}").as_str())
        );
        let body = sent[0].json();
        assert_eq!(body["model"], "openai.gpt-oss-120b");
        assert_eq!(body["store"], false);
    }
}

#[tokio::test]
async fn responses_refuse_a_service_tier_before_sending() {
    let (ok, server) = respond("/v1", json!({"service_tier": "flex"})).await;
    assert!(!ok);
    assert!(server.requests().is_empty());
}

#[tokio::test]
async fn messages_post_under_the_anthropic_base_with_the_version_header_and_not_in_the_body() {
    let server = RecordingServer::start().await.unwrap();
    server.queue(Reply::json(
        200,
        &json!({
            "id": "msg_1", "type": "message", "role": "assistant", "model": "anthropic.claude-mythos",
            "content": [{"type": "text", "text": "ok"}],
            "stop_reason": "end_turn", "stop_sequence": null,
            "usage": {"input_tokens": 4, "output_tokens": 2}
        }),
    ));
    let target = Target::new(
        ID,
        &format!("{}/anthropic/v1", server.base_url()),
        "anthropic.claude-mythos",
    );
    let view = target.view();
    let adapter = adapter(spec_text());
    let creds = adapter
        .credentials_for(Some(SpecProtocol::Messages), &SecretValue::new(SECRET))
        .unwrap();
    let span = tracing::Span::none();
    let request: messages::Request = with_extra(
        json!({"model": "client-name", "max_tokens": 8,
            "messages": [{"role": "user", "content": "hi"}]}),
        json!({}),
    );
    let Outcome::Complete(_, usage) = adapter
        .messages(call(request, &view, &creds, &span))
        .await
        .unwrap()
    else {
        panic!("expected a complete outcome");
    };
    assert_eq!((usage.input_uncached, usage.output_text), (4, 2));
    let sent = server.requests();
    assert_eq!(
        (sent[0].method.as_str(), sent[0].path.as_str()),
        ("POST", "/anthropic/v1/messages")
    );
    assert_eq!(
        sent[0].header("authorization"),
        Some(format!("Bearer {SECRET}").as_str())
    );
    assert_eq!(sent[0].header("anthropic-version"), Some("2023-06-01"));
    let body = sent[0].json();
    assert!(body.get("anthropic_version").is_none());
    assert_eq!(body["model"], "anthropic.claude-mythos");
}

#[test]
fn a_mantle_responses_call_on_an_unpriced_model_is_refused_at_admission() {
    let target = Target::new(
        ID,
        "https://bedrock-mantle.us-east-1.api.aws/v1",
        "mantle-unlisted-model",
    );
    let request: responses::Request =
        with_extra(json!({"model": "client-name", "input": "hi"}), json!({}));
    let refused = adapter(spec_text())
        .bound(
            &target.view(),
            &frozen(FrozenBody::Responses(request)),
            &price(),
        )
        .unwrap_err();
    assert_eq!(refused.reason, "price_missing");
}
