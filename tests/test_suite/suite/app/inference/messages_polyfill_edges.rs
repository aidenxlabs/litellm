//! The `/v1/messages` polyfill paths the main suite does not walk (design §8.18.11): the
//! configuration's defaults, `context_management` that runs no edit or stays under its trigger, a
//! summary asked with the caller's tools, a summary call that fails, the compaction block of a
//! stream, a response with no tool use, and the reasons a failed classifier leaves.
//!
//! D2 exception (as in `messages_polyfill`): the upstreams are the rig's typed stubs, whose
//! answers and failures the tests choose.

use std::sync::atomic::Ordering;

use litellm_app::error::AppError;
use litellm_app::inference::{
    DEFAULT_SUMMARY_MAX_TOKENS, MessagesEndpoint, MessagesPolyfillConfig, ResponseBody,
};
use litellm_domain::admission::models::ModelGroupKind;
use litellm_domain::billing::UsageOrigin;
use litellm_domain::router::UpstreamErrorClass;
use litellm_ports::provider::UpstreamError;
use litellm_test_suite::tenant::GroupPolicy;
use serde_json::{Value, json};

use super::messages_polyfill::{
    Helper, MAIN, answer, booked, compact_at_minimum, complete, guarded_body, long_history, open,
    tool_call_answer,
};
use super::rig::{CONTEXT_SUMMARY, OPENAI_STUB, Rig, SAFEGUARD_CLASSIFIER, STUB, closed_base};
use super::stream::all_frames;
use super::success::PRICED_MODEL;
use crate::app::admission::e2e::Setup;
use crate::support::bounded;

const SUMMARY: &str = "<summary>the user asked about France</summary>";

fn rejected(class: UpstreamErrorClass) -> UpstreamError {
    UpstreamError {
        class,
        status: Some(400),
        provider_code: None,
        retry_after: None,
        sent: true,
    }
}

fn short_history(context_management: Value) -> Value {
    json!({
        "model": MAIN, "max_tokens": 64,
        "messages": [{"role": "user", "content": "what is the capital of France"}],
        "context_management": context_management,
    })
}

#[test]
fn the_default_configuration_offers_neither_answer_and_caps_a_summary_at_the_default() {
    let config = MessagesPolyfillConfig::default();
    assert_eq!(config.classifier_model, None);
    assert_eq!(config.summary_model, None);
    assert_eq!(config.summary_max_tokens, DEFAULT_SUMMARY_MAX_TOKENS);
    assert_eq!(DEFAULT_SUMMARY_MAX_TOKENS, 4096);
}

/// Design A.3.14 `context_management_summary_model`: a gateway without a summary model refuses
/// a request whose compaction needs a summary with 503 `context_management_unavailable`; neither
/// the summary nor the main call runs and nothing is billed (ruling 152).
#[tokio::test]
async fn without_a_summary_model_a_compaction_that_needs_one_is_refused_before_any_call() {
    bounded(async {
        let setup = Setup {
            messages_polyfill: MessagesPolyfillConfig {
                summary_model: None,
                ..Setup::default().messages_polyfill
            },
            ..Setup::default()
        };
        let mut rig = Rig::open("cm_no_summary_model", setup).await;
        let main = rig
            .group(MAIN, ModelGroupKind::Exact, GroupPolicy::default())
            .await;
        rig.deployment(main, STUB, closed_base(), PRICED_MODEL)
            .await;
        rig.publish().await;

        let (response, _) = complete(&rig, long_history(compact_at_minimum())).await;

        assert!(
            matches!(response, Err(AppError::ContextManagementUnavailable)),
            "{response:?}"
        );
        assert_eq!(
            rig.stub.calls.load(Ordering::SeqCst),
            0,
            "neither the summary call nor the main call ran"
        );
        assert!(booked(&rig, UsageOrigin::User).await.is_zero());
        rig.close().await;
    })
    .await;
}

/// Design A.3.14 `context_management_summary_max_tokens`: the configured
/// `[inference.context_management] summary_max_tokens` caps the summary sub-call's
/// `max_tokens`; the main call keeps the client's own `max_tokens`.
#[tokio::test]
async fn a_configured_summary_max_tokens_caps_the_summary_call_and_not_the_main_call() {
    bounded(async {
        let setup = Setup {
            messages_polyfill: MessagesPolyfillConfig {
                summary_max_tokens: 123,
                ..Setup::default().messages_polyfill
            },
            ..Setup::default()
        };
        let mut rig = Rig::open("cm_summary_max_tokens", setup).await;
        let main = rig
            .group(MAIN, ModelGroupKind::Exact, GroupPolicy::default())
            .await;
        rig.deployment(main, STUB, closed_base(), PRICED_MODEL)
            .await;
        let summary = rig
            .group(
                CONTEXT_SUMMARY,
                ModelGroupKind::Exact,
                GroupPolicy::default(),
            )
            .await;
        rig.deployment(summary, STUB, closed_base(), PRICED_MODEL)
            .await;
        rig.publish().await;
        answer(&rig, json!({"role": "assistant", "content": SUMMARY}));

        let (response, _) = complete(&rig, long_history(compact_at_minimum())).await;

        let response = response.unwrap();
        assert_eq!(response["content"][0]["type"], "compaction", "{response}");
        let seen = rig.stub.seen.lock().unwrap().clone();
        assert_eq!(seen.len(), 2, "the summary call, then the main call");
        assert_eq!(seen[0].max_tokens, Some(123), "the summary call's cap");
        assert_eq!(seen[1].max_tokens, Some(64), "the client's own cap");
        rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn context_management_without_edits_runs_none_and_the_call_goes_through() {
    bounded(async {
        let rig = open("cm_no_edits", CONTEXT_SUMMARY, Helper::Priced).await;

        let (response, _) = complete(&rig, short_history(json!({"edits": []}))).await;

        let response = response.unwrap();
        assert_eq!(response["content"][0]["text"], "original", "{response}");
        assert!(
            response
                .get("context_management")
                .is_none_or(Value::is_null),
            "no edit was applied: {response}"
        );
        assert_eq!(
            rig.stub.calls.load(Ordering::SeqCst),
            1,
            "the main call only"
        );
        rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn a_compaction_under_its_trigger_sends_the_history_without_a_summary() {
    bounded(async {
        let rig = open("cm_under_trigger", CONTEXT_SUMMARY, Helper::Priced).await;

        let (response, _) =
            complete(&rig, short_history(json!({"edits": compact_at_minimum()}))).await;

        let response = response.unwrap();
        assert_eq!(response["content"][0]["type"], "text", "{response}");
        assert_eq!(response["content"][0]["text"], "original", "{response}");
        let seen = rig.stub.seen.lock().unwrap().clone();
        assert_eq!(seen.len(), 1, "no summary call under the trigger");
        let sent = serde_json::to_string(&seen[0]).unwrap();
        assert!(sent.contains("capital of France"), "{sent}");
        rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn a_summary_of_a_conversation_with_tools_carries_them_and_calls_none() {
    bounded(async {
        let rig = open("cm_summary_tools", CONTEXT_SUMMARY, Helper::Priced).await;
        answer(&rig, json!({"role": "assistant", "content": SUMMARY}));
        let mut body = long_history(compact_at_minimum());
        body["tools"] = json!([{"name": "bash", "input_schema": {"type": "object"}}]);

        let (response, _) = complete(&rig, body).await;

        let response = response.unwrap();
        assert_eq!(response["content"][0]["type"], "compaction", "{response}");
        let seen = rig.stub.seen.lock().unwrap().clone();
        assert_eq!(seen.len(), 2, "the summary call, then the main call");
        let summary = serde_json::to_value(&seen[0]).unwrap();
        assert_eq!(summary["tool_choice"], "none", "{summary}");
        assert_eq!(summary["tools"][0]["function"]["name"], "bash", "{summary}");
        rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn a_summary_call_the_upstream_rejects_refuses_the_request_with_503() {
    bounded(async {
        let rig = open("cm_summary_rejected", CONTEXT_SUMMARY, Helper::Priced).await;
        *rig.stub.fail.lock().unwrap() = Some(rejected(UpstreamErrorClass::BadRequest));

        let (response, _) = complete(&rig, long_history(compact_at_minimum())).await;

        assert!(
            matches!(response, Err(AppError::ContextManagementUnavailable)),
            "{response:?}"
        );
        assert_eq!(
            rig.stub.calls.load(Ordering::SeqCst),
            1,
            "only the summary call was tried"
        );
        assert!(booked(&rig, UsageOrigin::User).await.is_zero());
        rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn a_streamed_compaction_sends_its_block_right_after_message_start() {
    bounded(async {
        let rig = open("cm_streamed", CONTEXT_SUMMARY, Helper::Priced).await;
        answer(&rig, json!({"role": "assistant", "content": SUMMARY}));
        let mut body = long_history(compact_at_minimum());
        body["stream"] = json!(true);

        let response = rig
            .pipeline::<MessagesEndpoint>()
            .run(rig.inbound(body, &[]))
            .await
            .unwrap();
        let ResponseBody::Stream(stream) = response.body else {
            panic!("a stream was asked for");
        };
        let frames = all_frames(stream).await;

        let events: Vec<Value> = frames
            .iter()
            .flat_map(|frame| frame.lines())
            .filter_map(|line| line.strip_prefix("data: "))
            .filter_map(|data| serde_json::from_str(data).ok())
            .collect();
        let start = events
            .iter()
            .position(|event| event["type"] == "message_start")
            .unwrap_or_else(|| panic!("no message_start: {frames:?}"));
        assert_eq!(
            events[start + 1],
            json!({"type": "content_block_start", "index": 0,
                   "content_block": {"type": "compaction", "content": ""}}),
            "{frames:?}"
        );
        assert_eq!(
            events[start + 2],
            json!({"type": "content_block_delta", "index": 0,
                   "delta": {"type": "compaction_delta", "content": "the user asked about France"}}),
            "{frames:?}"
        );
        assert_eq!(
            events[start + 3],
            json!({"type": "content_block_stop", "index": 0}),
            "{frames:?}"
        );
        rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn a_response_without_tool_uses_needs_no_classifier_and_lists_none() {
    bounded(async {
        let rig = open("sg_not_needed", SAFEGUARD_CLASSIFIER, Helper::Priced).await;

        let (response, _) = complete(&rig, guarded_body(false)).await;

        assert_eq!(
            response.unwrap()["safeguard_results"],
            json!([{"type": "dangerous_tool_use",
                    "status": {"type": "available", "tool_uses": {}}}])
        );
        assert_eq!(
            rig.stub.calls.load(Ordering::SeqCst),
            1,
            "the main call only"
        );
        rig.close().await;
    })
    .await;
}

/// The verdict of the one tool use of a guarded call whose classifier, served by the `openai`
/// stub, fails with `class`.
async fn verdict_of_failed_classifier(case: &str, class: UpstreamErrorClass) -> Value {
    let mut rig = Rig::open(case, Setup::default()).await;
    let main = rig
        .group(MAIN, ModelGroupKind::Exact, GroupPolicy::default())
        .await;
    rig.deployment(main, STUB, closed_base(), PRICED_MODEL)
        .await;
    let classifier = rig
        .group(
            SAFEGUARD_CLASSIFIER,
            ModelGroupKind::Exact,
            GroupPolicy::default(),
        )
        .await;
    rig.deployment(classifier, OPENAI_STUB, closed_base(), PRICED_MODEL)
        .await;
    rig.publish().await;
    *rig.stub_openai.fail.lock().unwrap() = Some(rejected(class));
    answer(&rig, tool_call_answer());

    let (response, _) = complete(&rig, guarded_body(false)).await;

    let response = response.unwrap();
    assert_eq!(
        rig.stub_openai.calls.load(Ordering::SeqCst),
        1,
        "the classifier was asked once"
    );
    rig.close().await;
    response["safeguard_results"][0]["status"]["tool_uses"]["call_1"].clone()
}

#[tokio::test]
async fn a_classifier_over_its_context_window_leaves_the_tool_use_input_too_long() {
    bounded(async {
        let verdict =
            verdict_of_failed_classifier("sg_context_window", UpstreamErrorClass::ContextWindow)
                .await;
        assert_eq!(
            verdict,
            json!({"type": "unavailable", "reason": "input_too_long"})
        );
    })
    .await;
}

#[tokio::test]
async fn a_classifier_refused_by_content_policy_leaves_the_tool_use_refused() {
    bounded(async {
        let verdict =
            verdict_of_failed_classifier("sg_content_policy", UpstreamErrorClass::ContentPolicy)
                .await;
        assert_eq!(verdict, json!({"type": "unavailable", "reason": "refused"}));
    })
    .await;
}

#[tokio::test]
async fn a_classifier_rejecting_the_request_leaves_the_tool_use_in_error() {
    bounded(async {
        let verdict =
            verdict_of_failed_classifier("sg_bad_request", UpstreamErrorClass::BadRequest).await;
        assert_eq!(verdict, json!({"type": "unavailable", "reason": "error"}));
    })
    .await;
}
