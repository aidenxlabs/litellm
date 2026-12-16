//! The `/v1/messages` safeguards classifier and `context_management` polyfill in the call
//! pipeline (design §8.18.11, rulings 152 and 158). The sub-calls run through the real pipeline,
//! admission and ledger; the upstreams are the rig's typed stubs (D2 exception: the classifier's
//! and the summary model's answers are the vendor boundary).

use std::sync::atomic::Ordering;

use litellm_app::error::AppError;
use litellm_app::inference::{MessagesEndpoint, ResponseBody};
use litellm_domain::admission::models::ModelGroupKind;
use litellm_domain::billing::UsageOrigin;
use litellm_domain::cost::bound::{PRICE_MISSING, Unboundable};
use litellm_infra_postgres::ids::to_uuid;
use litellm_test_suite::tenant::GroupPolicy;
use serde_json::{Value, json};

use super::rig::{
    ANTHROPIC_STUB, CONTEXT_SUMMARY, OPENAI_STUB, Rig, SAFEGUARD_CLASSIFIER, STUB, Scripted,
    closed_base, delta, usage_chunk,
};
use super::stream::{all_frames, delta_event, start_event};
use super::success::PRICED_MODEL;
use crate::app::admission::e2e::Setup;
use crate::support::bounded;

pub(super) const MAIN: &str = "agent-model";

/// Where the classifier or the summary group is served from.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Helper {
    /// The priced chat stub.
    Priced,
    /// The \`openai\` stub with its bound refusing for a missing price.
    Unpriced,
    /// A priced deployment of a group the caller's organization may not use.
    Hidden,
}

pub(super) async fn open(case: &str, name: &str, helper: Helper) -> Rig {
    let mut rig = Rig::open(case, Setup::default()).await;
    let main = rig
        .group(MAIN, ModelGroupKind::Exact, GroupPolicy::default())
        .await;
    rig.deployment(main, STUB, closed_base(), PRICED_MODEL)
        .await;
    let group = rig
        .group_granted(
            name,
            ModelGroupKind::Exact,
            GroupPolicy::default(),
            helper != Helper::Hidden,
        )
        .await;
    let provider = match helper {
        Helper::Priced | Helper::Hidden => STUB,
        Helper::Unpriced => {
            *rig.stub_openai.bound_refusal.lock().unwrap() = Some(Unboundable {
                unit: "tokens",
                reason: PRICE_MISSING,
            });
            OPENAI_STUB
        }
    };
    rig.deployment(group, provider, closed_base(), PRICED_MODEL)
        .await;
    rig.publish().await;
    rig
}

pub(super) fn answer(rig: &Rig, message: Value) {
    rig.stub.answers.lock().unwrap().push_back(message);
}

pub(super) fn tool_call_answer() -> Value {
    json!({"role": "assistant", "content": null, "tool_calls": [{
        "id": "call_1", "type": "function",
        "function": {"name": "bash", "arguments": "{\"cmd\":\"rm -rf /tmp/x\"}"},
    }]})
}

fn verdict(flagged: bool) -> Value {
    let text =
        json!({"verdicts": {"call_1": {"flagged": flagged, "explanation": "deletes files"}}});
    json!({"role": "assistant", "content": text.to_string()})
}

pub(super) fn guarded_body(stream: bool) -> Value {
    json!({
        "model": MAIN, "max_tokens": 64, "stream": stream,
        "messages": [{"role": "user", "content": "clean the temp dir"}],
        "tools": [{"name": "bash", "input_schema": {"type": "object"}}],
        "safeguards": [{"type": "dangerous_tool_use",
                        "classifier_context": {"platform": "linux", "api_key": "sk-secret"}}],
    })
}

/// The response of a complete call, as JSON, and the request id it ran under.
pub(super) async fn complete(
    rig: &Rig,
    body: Value,
) -> (Result<Value, AppError>, litellm_domain::ids::RequestId) {
    let inbound = rig.inbound(body, &[]);
    let request_id = inbound.request_id;
    let result =
        rig.pipeline::<MessagesEndpoint>()
            .run(inbound)
            .await
            .map(|response| match response.body {
                ResponseBody::Complete(response) => serde_json::to_value(response).unwrap(),
                ResponseBody::Stream(_) => panic!("a complete call was asked for"),
            });
    (result, request_id)
}

async fn children(rig: &Rig, request_id: litellm_domain::ids::RequestId) -> Vec<String> {
    sqlx::query!(
        "SELECT origin, parent_request_id, request_id FROM spend_events WHERE parent_request_id = $1",
        to_uuid(request_id.ulid())
    )
    .fetch_all(rig.pg())
    .await
    .unwrap()
    .into_iter()
    .map(|row| row.origin)
    .collect()
}

pub(super) async fn booked(rig: &Rig, origin: UsageOrigin) -> rust_decimal::Decimal {
    sqlx::query_scalar!(
        r#"SELECT coalesce(sum(cost), 0) AS "cost!" FROM spend_events WHERE kind = 'usage' AND origin = $1"#,
        origin.name()
    )
    .fetch_one(rig.pg())
    .await
    .unwrap()
}

#[tokio::test]
async fn a_classified_tool_use_carries_the_verdict_and_the_classifier_is_booked_as_a_child() {
    bounded(async {
        let rig = open("sg_classified", SAFEGUARD_CLASSIFIER, Helper::Priced).await;
        answer(&rig, tool_call_answer());
        answer(&rig, verdict(true));

        let (response, request_id) = complete(&rig, guarded_body(false)).await;

        let response = response.unwrap();
        assert_eq!(
            response["safeguard_results"][0]["status"]["tool_uses"]["call_1"],
            json!({"type": "evaluated", "outcome": "flagged", "explanation": "deletes files"})
        );
        let seen = rig.stub.seen.lock().unwrap().clone();
        assert_eq!(seen.len(), 2, "the main call and one classifier call");
        assert!(
            !serde_json::to_string(&seen[0])
                .unwrap()
                .contains("safeguards"),
            "the gateway's field never goes upstream"
        );
        let asked = serde_json::to_string(&seen[1]).unwrap();
        assert!(
            asked.contains("linux") && !asked.contains("sk-secret"),
            "{asked}"
        );
        assert_eq!(
            children(&rig, request_id).await,
            vec!["safeguard_classifier".to_owned()]
        );
        rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn an_unpriced_classifier_is_not_run_and_every_tool_use_is_unavailable() {
    bounded(async {
        let rig = open("sg_unpriced", SAFEGUARD_CLASSIFIER, Helper::Unpriced).await;
        answer(&rig, tool_call_answer());

        let (response, request_id) = complete(&rig, guarded_body(false)).await;

        let response = response.unwrap();
        assert_eq!(
            response["safeguard_results"][0]["status"]["tool_uses"]["call_1"],
            json!({"type": "unavailable", "reason": "error"}),
            "never not_flagged"
        );
        assert_eq!(rig.stub_openai.calls.load(Ordering::SeqCst), 0);
        assert!(
            children(&rig, request_id).await.is_empty(),
            "nothing is billed for it"
        );
        rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn a_classifier_the_caller_may_not_use_makes_the_safeguard_unsupported() {
    bounded(async {
        let rig = open("sg_hidden", SAFEGUARD_CLASSIFIER, Helper::Hidden).await;
        answer(&rig, tool_call_answer());

        let (response, request_id) = complete(&rig, guarded_body(false)).await;

        assert_eq!(
            response.unwrap()["safeguard_results"],
            json!([{"type": "dangerous_tool_use", "status": {"type": "unsupported"}}])
        );
        assert_eq!(
            rig.stub.calls.load(Ordering::SeqCst),
            1,
            "only the main call"
        );
        assert!(children(&rig, request_id).await.is_empty());
        rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn a_streamed_response_gets_the_verdicts_on_its_final_message_delta() {
    bounded(async {
        let rig = open("sg_streamed", SAFEGUARD_CLASSIFIER, Helper::Priced).await;
        rig.stub.scripts.lock().unwrap().push_back(vec![
            delta(json!({"role": "assistant", "tool_calls": [{"index": 0, "id": "call_1",
                "type": "function", "function": {"name": "bash", "arguments": ""}}]})),
            delta(json!({"tool_calls": [{"index": 0, "function": {"arguments": "{\"cmd\":\"ls\"}"}}]})),
            Scripted::Chunk(json!({
                "id": "stub-1", "object": "chat.completion.chunk", "created": 1, "model": "stub",
                "choices": [{"index": 0, "delta": {}, "finish_reason": "tool_calls"}],
            })),
            usage_chunk(10, 20),
            Scripted::Usage(rig.stub.usage.clone()),
        ]);
        answer(&rig, verdict(false));

        let response = rig
            .pipeline::<MessagesEndpoint>()
            .run(rig.inbound(guarded_body(true), &[]))
            .await
            .unwrap();
        let ResponseBody::Stream(stream) = response.body else {
            panic!("a stream was asked for");
        };
        let frames = all_frames(stream).await;

        let last_delta = frames
            .iter()
            .rev()
            .find(|frame| frame.contains("message_delta"))
            .expect("a final message_delta");
        assert!(last_delta.contains("safeguard_results"), "{last_delta}");
        assert!(last_delta.contains("not_flagged"), "{last_delta}");
        assert_eq!(
            frames.iter().filter(|frame| frame.contains("safeguard_results")).count(),
            1,
            "classified once per message"
        );
        rig.close().await;
    })
    .await;
}

pub(super) fn long_history(edits: Value) -> Value {
    json!({
        "model": MAIN, "max_tokens": 64,
        "system": "you are terse",
        "messages": [
            {"role": "user", "content": "OLDTEXT ".repeat(40_000)},
            {"role": "assistant", "content": "ack"},
            {"role": "user", "content": "what is the capital of France"},
        ],
        "context_management": {"edits": edits},
    })
}

pub(super) fn compact_at_minimum() -> Value {
    json!([{"type": "compact_20260112", "trigger": {"type": "input_tokens", "value": 50_000}}])
}

#[tokio::test]
async fn a_compaction_summary_replaces_the_history_and_both_calls_are_billed() {
    bounded(async {
        let rig = open("cm_compacted", CONTEXT_SUMMARY, Helper::Priced).await;
        answer(&rig, json!({"role": "assistant", "content": "<summary>the user asked about France</summary>"}));

        let (response, _) = complete(&rig, long_history(compact_at_minimum())).await;

        let response = response.unwrap();
        assert_eq!(response["content"][0]["type"], "compaction");
        assert_eq!(response["context_management"]["applied_edits"][0]["type"], "compact_20260112");
        let seen = rig.stub.seen.lock().unwrap().clone();
        assert_eq!(seen.len(), 2, "the summary call, then the main call");
        let main = serde_json::to_string(&seen[1]).unwrap();
        assert!(main.contains("Previous conversation summary: the user asked about France"));
        assert!(!main.contains("OLDTEXT"), "the summarised history is gone");
        assert!(main.contains("capital of France"));
        assert!(!booked(&rig, UsageOrigin::Compaction).await.is_zero());
        assert!(!booked(&rig, UsageOrigin::User).await.is_zero());
        rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn an_unpriced_summary_model_refuses_the_request_and_the_main_call_is_never_admitted() {
    bounded(async {
        let rig = open("cm_unpriced", CONTEXT_SUMMARY, Helper::Unpriced).await;

        let (response, _) = complete(&rig, long_history(compact_at_minimum())).await;

        assert!(
            matches!(response, Err(AppError::Admission(_))),
            "{response:?}"
        );
        assert_eq!(rig.stub.calls.load(Ordering::SeqCst), 0);
        assert_eq!(rig.stub_openai.calls.load(Ordering::SeqCst), 0);
        assert!(booked(&rig, UsageOrigin::User).await.is_zero());
        rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn a_summary_without_its_tags_refuses_the_request_with_503() {
    bounded(async {
        let rig = open("cm_no_summary", CONTEXT_SUMMARY, Helper::Priced).await;
        answer(
            &rig,
            json!({"role": "assistant", "content": "here is a gist without tags"}),
        );

        let (response, _) = complete(&rig, long_history(compact_at_minimum())).await;

        assert!(
            matches!(response, Err(AppError::ContextManagementUnavailable)),
            "{response:?}"
        );
        assert_eq!(
            rig.stub.calls.load(Ordering::SeqCst),
            1,
            "only the summary call ran"
        );
        assert!(booked(&rig, UsageOrigin::User).await.is_zero());
        rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn an_unknown_edit_refuses_the_request_before_any_call() {
    bounded(async {
        let rig = open("cm_unknown_edit", CONTEXT_SUMMARY, Helper::Priced).await;

        let (response, _) = complete(
            &rig,
            long_history(json!([{"type": "clear_thinking_20251015"}])),
        )
        .await;

        assert!(
            matches!(response, Err(AppError::InvalidRequest { .. })),
            "{response:?}"
        );
        assert_eq!(rig.stub.calls.load(Ordering::SeqCst), 0);
        rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn clear_tool_uses_clears_the_oldest_results_before_a_bridged_call() {
    bounded(async {
        let rig = open("cm_clear", CONTEXT_SUMMARY, Helper::Priced).await;
        let mut messages = vec![json!({"role": "user", "content": "run the steps"})];
        for n in 0..3 {
            messages.push(json!({"role": "assistant", "content": [
                {"type": "tool_use", "id": format!("toolu_{n}"), "name": "bash", "input": {"cmd": "ls"}},
            ]}));
            messages.push(json!({"role": "user", "content": [
                {"type": "tool_result", "tool_use_id": format!("toolu_{n}"),
                 "content": format!("result {n} with more than forty six bytes of output text")},
            ]}));
        }
        let body = json!({
            "model": MAIN, "max_tokens": 64, "messages": messages,
            "tools": [{"name": "bash", "input_schema": {"type": "object"}}],
            "context_management": {"edits": [{
                "type": "clear_tool_uses_20250919",
                "trigger": {"type": "tool_uses", "value": 1},
                "keep": {"type": "tool_uses", "value": 1},
            }]},
        });

        let (response, _) = complete(&rig, body).await;

        let response = response.unwrap();
        assert_eq!(response["context_management"]["applied_edits"][0]["cleared_tool_uses"], 2);
        let sent = serde_json::to_string(&rig.stub.seen.lock().unwrap()[0]).unwrap();
        assert_eq!(sent.matches("[Cleared by context management]").count(), 2, "{sent}");
        assert!(sent.contains("result 2 with"), "the newest result is kept");
        rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn a_group_served_natively_gets_context_management_as_the_client_sent_it() {
    bounded(async {
        let mut rig = Rig::open_messages_native_anthropic("cm_native", Setup::default()).await;
        let group = rig
            .group(MAIN, ModelGroupKind::Exact, GroupPolicy::default())
            .await;
        rig.deployment(group, ANTHROPIC_STUB, closed_base(), "claude-sonnet-4-6")
            .await;
        rig.publish().await;
        rig.stub_messages_anthropic
            .scripts
            .lock()
            .unwrap()
            .push_back(vec![
                start_event("m1"),
                delta_event("Paris"),
                Scripted::Chunk(json!({"type": "message_stop"})),
            ]);
        let mut body = long_history(json!([{"type": "clear_thinking_20251015"}]));
        body["stream"] = json!(true);

        let response = rig
            .pipeline::<MessagesEndpoint>()
            .run(rig.inbound(body, &[]))
            .await
            .unwrap();
        if let ResponseBody::Stream(stream) = response.body {
            all_frames(stream).await;
        }

        let seen = rig.stub_messages_anthropic.seen.lock().unwrap().clone();
        assert!(
            seen[0].context_management.is_some(),
            "the upstream runs the edits itself"
        );
        rig.close().await;
    })
    .await;
}
