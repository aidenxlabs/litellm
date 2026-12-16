//! The generateContent endpoint's own answers and chunk reading (design §8.18.3, A.3.13.6): a
//! `mock` control answers one candidate or a stream that closes with `STOP` and the usage, an
//! in-band error chunk is classed by its status, and `countTokens` refuses a nested request it
//! cannot read and counts a function response's text.

use litellm_app::error::AppError;
use litellm_app::inference::count_tokens::CountTokens;
use litellm_app::inference::{CallEndpoint, GenerateContentEndpoint};
use litellm_domain::admission::models::ModelGroupKind;
use litellm_domain::controls::MockControls;
use litellm_domain::router::UpstreamErrorClass;
use litellm_domain::router::commit::EventKind;
use litellm_protocol::generate_content::{Chunk, Invocation};
use serde_json::{Value, json};

use super::count_tokens::limited;
use super::rig::{Rig, TOKENIZING, closed_base};
use super::stream::quick;
use crate::support::bounded;

fn chunk(value: Value) -> Chunk {
    serde_json::from_value(value).unwrap()
}

fn invocation(extra: Value) -> Invocation {
    let mut body = json!({
        "model": "gemini-2.5-flash", "stream": false,
        "contents": [
            { "role": "user", "parts": [{ "text": "first" }] },
            { "role": "model", "parts": [{ "text": "second" }] },
        ],
    });
    body.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    serde_json::from_value(body).unwrap()
}

fn canned(text: &str) -> MockControls {
    MockControls {
        response: Some(text.to_owned()),
        ..MockControls::default()
    }
}

#[test]
fn a_mocked_generate_content_answers_one_stopped_candidate_with_zero_usage() {
    let answered = GenerateContentEndpoint::mock_response(
        &invocation(json!({})),
        "gemini-2.5-flash",
        &canned("canned"),
        "resp-1",
        0,
    )
    .unwrap();
    let body = serde_json::to_value(&answered).unwrap();
    assert_eq!(
        body["candidates"][0]["content"]["parts"][0]["text"],
        "canned"
    );
    assert_eq!(body["candidates"][0]["finishReason"], "STOP");
    assert_eq!(body["usageMetadata"]["totalTokenCount"], 0);
    assert_eq!(answered.model_version.as_deref(), Some("gemini-2.5-flash"));
    assert_eq!(answered.response_id.as_deref(), Some("resp-1"));

    let default = GenerateContentEndpoint::mock_response(
        &invocation(json!({})),
        "m",
        &MockControls::default(),
        "resp-2",
        0,
    )
    .unwrap();
    let mut text = String::new();
    GenerateContentEndpoint::generated_text(&default, &mut text);
    assert_eq!(text, "This is a mock response");
}

#[test]
fn a_mocked_generate_content_stream_stops_and_reports_usage_only_on_its_last_chunk() {
    let chunks = GenerateContentEndpoint::mock_chunks(
        "gemini-2.5-flash",
        &canned("abcdefghijklmnopqrstu"),
        "resp-3",
        0,
    )
    .unwrap();
    assert_eq!(chunks.len(), 3);
    let mut text = String::new();
    for (index, piece) in chunks.iter().enumerate() {
        let closing = index == 2;
        let body = serde_json::to_value(piece).unwrap();
        assert_eq!(
            body["candidates"][0]["finishReason"].as_str(),
            closing.then_some("STOP"),
            "{body}"
        );
        assert_eq!(piece.usage_metadata.is_some(), closing, "{body}");
        assert_eq!(piece.response_id.as_deref(), Some("resp-3"));
        assert_eq!(GenerateContentEndpoint::kind(piece), EventKind::Content);
        GenerateContentEndpoint::generated_text(piece, &mut text);
    }
    assert_eq!(text, "abcdefghijklmnopqrstu");
    assert_eq!(GenerateContentEndpoint::observed_input(&chunks[2]), Some(0));
    assert_eq!(GenerateContentEndpoint::observed_input(&chunks[0]), None);

    let empty = GenerateContentEndpoint::mock_chunks("m", &canned(""), "resp-4", 0).unwrap();
    assert_eq!(empty.len(), 1, "an empty answer is one closing chunk");
    let body = serde_json::to_value(&empty[0]).unwrap();
    assert_eq!(body["candidates"][0]["content"]["parts"][0]["text"], "");
    assert_eq!(body["candidates"][0]["finishReason"], "STOP");
}

#[test]
fn generate_content_error_chunks_are_classed_by_their_status() {
    for (status, class) in [
        (
            json!({ "status": "RESOURCE_EXHAUSTED" }),
            UpstreamErrorClass::RateLimited,
        ),
        (
            json!({ "status": "UNAVAILABLE" }),
            UpstreamErrorClass::Overloaded,
        ),
        (json!({ "status": "INTERNAL" }), UpstreamErrorClass::Server),
        (json!({ "code": 500 }), UpstreamErrorClass::Server),
    ] {
        let failed = chunk(json!({ "error": status.clone() }));
        assert_eq!(
            GenerateContentEndpoint::kind(&failed),
            EventKind::Error,
            "{status}"
        );
        assert_eq!(
            GenerateContentEndpoint::in_band_error_class(&failed),
            class,
            "{status}"
        );
    }
    let text = chunk(json!({ "candidates": [{ "content": { "parts": [{ "text": "x" }] } }] }));
    assert_eq!(
        GenerateContentEndpoint::in_band_error_class(&text),
        UpstreamErrorClass::Server
    );
}

#[test]
fn generate_content_chunks_without_parts_are_usage_or_meta() {
    let usage_only = chunk(json!({ "usageMetadata": { "promptTokenCount": 12 } }));
    assert_eq!(GenerateContentEndpoint::kind(&usage_only), EventKind::Usage);
    assert_eq!(
        GenerateContentEndpoint::observed_input(&usage_only),
        Some(12)
    );
    let empty_candidate = chunk(json!({
        "candidates": [{ "content": { "role": "model", "parts": [] }, "finishReason": "STOP" }],
        "usageMetadata": { "promptTokenCount": 12 },
    }));
    assert_eq!(
        GenerateContentEndpoint::kind(&empty_candidate),
        EventKind::Meta
    );
    assert_eq!(GenerateContentEndpoint::event_name(&usage_only), None);
    assert!(GenerateContentEndpoint::strip_usage(usage_only).is_some());
}

#[test]
fn generate_content_generated_text_includes_function_calls_with_their_arguments() {
    let called = chunk(
        json!({ "candidates": [{ "content": { "role": "model", "parts": [
        { "text": "calling " },
        { "functionCall": { "name": "lookup", "args": { "q": "x" } } },
        { "functionCall": { "name": "now" } },
    ] } }] }),
    );
    let mut text = String::new();
    GenerateContentEndpoint::generated_text(&called, &mut text);
    assert_eq!(text, r#"calling lookup{"q":"x"}now"#);
}

#[test]
fn generate_content_request_accessors_read_the_fields_the_client_sent() {
    let mut req = invocation(json!({
        "systemInstruction": { "parts": [{ "text": "be brief" }] },
        "generationConfig": { "candidateCount": 2, "maxOutputTokens": 50 },
        "tools": [{ "functionDeclarations": [{ "name": "lookup" }] }],
    }));
    assert_eq!(GenerateContentEndpoint::model(&req), "gemini-2.5-flash");
    assert_eq!(GenerateContentEndpoint::n(&req), 2);
    assert_eq!(GenerateContentEndpoint::max_tokens(&req), Some(50));
    assert!(!GenerateContentEndpoint::stream(&req));
    assert_eq!(
        GenerateContentEndpoint::output_cap_param(&req),
        "maxOutputTokens"
    );
    assert!(GenerateContentEndpoint::requested_usage(&req));
    GenerateContentEndpoint::inject_usage(&mut req);
    assert_eq!(GenerateContentEndpoint::prefix_messages(&req).len(), 2);
    assert_eq!(
        GenerateContentEndpoint::estimate_text(&req),
        r#"firstsecondbe brief[{"name":"lookup"}]"#
    );
    assert!(GenerateContentEndpoint::unknown_keys(&req).is_empty());
    assert!(
        GenerateContentEndpoint::top_extra(&mut req).is_none(),
        "the Gemini gate refuses unknown keys instead of dropping them"
    );

    let plain = invocation(json!({}));
    assert_eq!(GenerateContentEndpoint::n(&plain), 1);
    assert_eq!(GenerateContentEndpoint::max_tokens(&plain), None);
}

#[tokio::test]
async fn gemini_count_tokens_refuses_an_unreadable_nested_request_and_counts_function_responses() {
    bounded(async {
        let mut rig = Rig::open("gc_count_nested", limited(100)).await;
        let group = rig
            .group("counted", ModelGroupKind::Exact, quick(|_| {}))
            .await;
        rig.deployment(group, TOKENIZING, closed_base(), "mistral-small-latest")
            .await;
        rig.publish().await;
        let counting = CountTokens::new(rig.services());

        let nested = json!({
            "model": "counted", "generateContentRequest": { "contents": "not a list" },
        });
        let refused = counting
            .run_gemini(rig.inbound(nested, &[]))
            .await
            .unwrap_err();
        assert!(
            matches!(&refused, AppError::InvalidRequest { reason }
                if reason == "`generateContentRequest` is not a valid generateContent request"),
            "{refused:?}"
        );

        let with_response = json!({ "model": "counted", "contents": [
            { "role": "user", "parts": [{ "text": "what time is it" }] },
            { "role": "user", "parts": [
                { "functionResponse": { "name": "now", "response": { "time": "noon and a long answer" } } }] },
        ] });
        let without_response = json!({ "model": "counted", "contents": [
            { "role": "user", "parts": [{ "text": "what time is it" }] },
        ] });
        let longer = counting
            .run_gemini(rig.inbound(with_response, &[]))
            .await
            .unwrap();
        let shorter = counting
            .run_gemini(rig.inbound(without_response, &[]))
            .await
            .unwrap();
        assert!(
            longer.response.input_tokens > shorter.response.input_tokens,
            "the function response's text is counted: {} vs {}",
            longer.response.input_tokens,
            shorter.response.input_tokens
        );
        assert_eq!(rig.stack.operations().await, 0);
        rig.close().await;
    })
    .await;
}
