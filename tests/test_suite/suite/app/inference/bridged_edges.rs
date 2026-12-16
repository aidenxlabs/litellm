//! Bridged calls whose upstream fails or answers in a shape the endpoint cannot take (design
//! §7.5.2, §8.3): a cut stream ends with the error of the upstream's own class, a fault the bridge
//! raises itself ends the stream as an upstream error of its class, and an answer the bridge cannot
//! convert, or of the wrong shape, fails the attempt as a server error.
//!
//! D2 exception (plan E-T21-1 ruling, as in `bridged`): the upstreams are the typed
//! `ChatProvider` and `MessagesProvider` stubs of `rig`, whose chunks and failures the tests
//! choose; they imitate no provider's bytes.

use std::sync::atomic::Ordering;

use litellm_app::error::AppError;
use litellm_domain::admission::models::ModelGroupKind;
use litellm_domain::controls::rules::GroupFlag;
use litellm_domain::router::UpstreamErrorClass;
use litellm_ports::provider::UpstreamError;
use serde_json::{Value, json};

use super::bridged::{
    GROUP, chat, chat_body, event_names, messages, messages_body, payloads, stream_of,
};
use super::rig::{Rig, STUB, STUB_MESSAGES, Scripted, closed_base, delta};
use super::stream::{all_frames, quick};
use super::success::PRICED_MODEL;
use crate::app::admission::e2e::Setup;
use crate::support::bounded;

/// A rig whose group `GROUP` has one deployment of the priced model on the stub `provider`,
/// tried once: no class is retried, so the client sees the first attempt's outcome.
async fn open_once(case: &str, provider: &str) -> Rig {
    let mut rig = Rig::open(case, Setup::default()).await;
    let group = rig
        .group(
            GROUP,
            ModelGroupKind::Exact,
            quick(|routing| {
                routing.flags.insert(GroupFlag::ClientDropParams);
                routing.retry.per_class.clear();
            }),
        )
        .await;
    rig.deployment(group, provider, closed_base(), PRICED_MODEL)
        .await;
    rig.publish().await;
    rig
}

fn failure(class: UpstreamErrorClass, status: Option<u16>) -> UpstreamError {
    UpstreamError {
        class,
        status,
        provider_code: None,
        retry_after: None,
        sent: true,
    }
}

/// The last event of a messages stream through a chat deployment whose upstream fails with
/// `error` after its first text; the stream must end with an `error` event.
async fn cut_messages_stream(case: &str, error: UpstreamError) -> Value {
    let rig = open_once(case, STUB).await;
    rig.stub.scripts.lock().unwrap().push_back(vec![
        delta(json!({"role": "assistant", "content": ""})),
        delta(json!({"content": "hello"})),
        Scripted::Fail(error),
    ]);
    let response = messages(&rig, messages_body(true, json!({})))
        .await
        .unwrap();
    let frames = all_frames(stream_of(response.body)).await;
    let names = event_names(&frames);
    assert_eq!(
        names.last().map(String::as_str),
        Some("error"),
        "{frames:?}"
    );
    assert!(
        !names.iter().any(|name| name == "message_stop"),
        "{frames:?}"
    );
    let last = payloads(&frames)
        .pop()
        .unwrap_or_else(|| panic!("no event: {frames:?}"));
    rig.close().await;
    last
}

#[tokio::test]
async fn a_rate_limited_cut_of_a_bridged_stream_ends_with_a_rate_limit_error() {
    bounded(async {
        let last = cut_messages_stream(
            "bridged_cut_rate_limited",
            failure(UpstreamErrorClass::RateLimited, Some(429)),
        )
        .await;
        assert_eq!(last["type"], "error", "{last}");
        assert_eq!(last["error"]["type"], "rate_limit_error", "{last}");
    })
    .await;
}

#[tokio::test]
async fn a_content_policy_cut_of_a_bridged_stream_ends_with_an_invalid_request_error() {
    bounded(async {
        let last = cut_messages_stream(
            "bridged_cut_content_policy",
            failure(UpstreamErrorClass::ContentPolicy, Some(400)),
        )
        .await;
        assert_eq!(last["error"]["type"], "invalid_request_error", "{last}");
    })
    .await;
}

#[tokio::test]
async fn a_timed_out_cut_of_a_bridged_stream_ends_with_an_api_error() {
    bounded(async {
        let last = cut_messages_stream(
            "bridged_cut_timeout",
            failure(UpstreamErrorClass::Timeout, None),
        )
        .await;
        assert_eq!(last["error"]["type"], "api_error", "{last}");
    })
    .await;
}

#[tokio::test]
async fn a_server_failure_cutting_a_bridged_stream_ends_with_an_api_error() {
    bounded(async {
        let last = cut_messages_stream(
            "bridged_cut_server",
            failure(UpstreamErrorClass::Server, Some(500)),
        )
        .await;
        assert_eq!(last["error"]["type"], "api_error", "{last}");
    })
    .await;
}

/// The opening of a messages answer: its start and the first text of one block.
fn messages_opening() -> Vec<Scripted> {
    vec![
        Scripted::Chunk(json!({
            "type": "message_start",
            "message": {"id": "msg_up", "type": "message", "role": "assistant", "model": "claude",
                        "content": [], "stop_reason": null,
                        "usage": {"input_tokens": 11, "output_tokens": 1}},
        })),
        Scripted::Chunk(json!({
            "type": "content_block_start", "index": 0,
            "content_block": {"type": "text", "text": ""},
        })),
        Scripted::Chunk(json!({
            "type": "content_block_delta", "index": 0,
            "delta": {"type": "text_delta", "text": "hello"},
        })),
    ]
}

/// The last payload of a chat stream through a messages deployment that answers the opening and
/// then `tail`; a stream that did not finish never sends `[DONE]`.
async fn chat_stream_through_messages(case: &str, tail: Vec<Scripted>) -> Value {
    let rig = open_once(case, STUB_MESSAGES).await;
    let mut script = messages_opening();
    script.extend(tail);
    rig.stub_messages.scripts.lock().unwrap().push_back(script);
    let response = chat(&rig, chat_body(true, json!({}))).await.unwrap();
    let frames = all_frames(stream_of(response.body)).await;
    assert!(
        !frames.iter().any(|frame| frame.contains("[DONE]")),
        "{frames:?}"
    );
    let last = payloads(&frames)
        .pop()
        .unwrap_or_else(|| panic!("no chunk: {frames:?}"));
    rig.close().await;
    last
}

fn error_event(kind: &str) -> Scripted {
    Scripted::Chunk(json!({
        "type": "error",
        "error": {"type": kind, "message": "the upstream gave up"},
    }))
}

#[tokio::test]
async fn a_rate_limit_error_event_of_a_messages_upstream_ends_a_chat_stream_with_a_rate_limit_error()
 {
    bounded(async {
        let last = chat_stream_through_messages(
            "bridged_event_rate_limited",
            vec![error_event("rate_limit_error")],
        )
        .await;
        assert_eq!(last["error"]["type"], "rate_limit_error", "{last}");
    })
    .await;
}

#[tokio::test]
async fn an_invalid_request_error_event_of_a_messages_upstream_ends_a_chat_stream_as_invalid() {
    bounded(async {
        let last = chat_stream_through_messages(
            "bridged_event_invalid",
            vec![error_event("invalid_request_error")],
        )
        .await;
        assert_eq!(last["error"]["type"], "invalid_request_error", "{last}");
    })
    .await;
}

#[tokio::test]
async fn an_overloaded_error_event_of_a_messages_upstream_ends_a_chat_stream_with_a_server_error() {
    bounded(async {
        let last = chat_stream_through_messages(
            "bridged_event_overloaded",
            vec![error_event("overloaded_error")],
        )
        .await;
        assert_eq!(last["error"]["type"], "server_error", "{last}");
    })
    .await;
}

#[tokio::test]
async fn a_messages_upstream_that_stops_before_its_end_ends_a_chat_stream_with_a_server_error() {
    bounded(async {
        let last = chat_stream_through_messages("bridged_event_truncated", Vec::new()).await;
        assert_eq!(last["error"]["type"], "server_error", "{last}");
    })
    .await;
}

#[tokio::test]
async fn a_chat_answer_the_messages_bridge_cannot_read_fails_the_call_as_a_server_error() {
    bounded(async {
        let rig = open_once("bridged_unreadable_answer", STUB).await;
        rig.stub
            .answers
            .lock()
            .unwrap()
            .push_back(json!({"role": "user", "content": "not an assistant turn"}));
        let error = messages(&rig, messages_body(false, json!({})))
            .await
            .expect_err("an answer that is not the assistant's cannot be bridged");
        assert!(
            matches!(&error, AppError::Upstream(e) if e.class == UpstreamErrorClass::Server),
            "{error:?}"
        );
        assert_eq!(rig.stub.calls.load(Ordering::SeqCst), 1, "one attempt");
        rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn a_stream_answering_a_call_that_did_not_stream_fails_the_call_as_a_server_error() {
    bounded(async {
        let rig = open_once("bridged_stream_for_complete", STUB_MESSAGES).await;
        let error = chat(&rig, chat_body(false, json!({})))
            .await
            .expect_err("the messages stub only streams");
        assert!(
            matches!(&error, AppError::Upstream(e) if e.class == UpstreamErrorClass::Server),
            "{error:?}"
        );
        assert_eq!(
            rig.stub_messages.calls.load(Ordering::SeqCst),
            1,
            "one attempt"
        );
        rig.close().await;
    })
    .await;
}
