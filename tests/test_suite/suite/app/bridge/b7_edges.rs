//! Text completion (B7) and shared dialog/response edges: single-entry prompt lists, response
//! directions from every target with refusals, foreign roles and items, usage arithmetic, fan-out
//! detail sums, and stream readers for chat, Messages and Responses.

use litellm_app::bridge::b7::{IdRestore, ResponseError, merge_fan_out};
use litellm_app::bridge::{BridgeError, EffortTable, Fidelity, ModelCaps, b7, b9};
use litellm_domain::router::policy::UnsupportedPolicy::{Drop, Reject};
use litellm_protocol::{chat, completions, messages, responses};
use serde_json::{Value, json};

use super::recorded_b6_b9::{collect, feed, with_cx};
use super::{cx, has, json as to_json, parse};

fn chat_reply(message: Value, usage: Option<Value>, extra: Value) -> chat::Response {
    let mut body = json!({
        "id": "chatcmpl-9", "object": "chat.completion", "created": 1, "model": "m",
        "choices": [{"index": 0, "message": message, "finish_reason": "stop"}]
    });
    let map = body.as_object_mut().unwrap();
    if let Some(usage) = usage {
        map.insert("usage".to_owned(), usage);
    }
    map.extend(extra.as_object().unwrap().clone());
    parse(body)
}

fn text_message(text: &str) -> Value {
    json!({"role": "assistant", "content": text})
}

fn malformed(field: &str) -> ResponseError {
    ResponseError::Bridge(BridgeError::Malformed {
        field: field.to_owned(),
    })
}

#[test]
fn b7_prompt_list_with_one_string_is_that_prompt() {
    let table = EffortTable::default();
    let src: completions::Request = parse(json!({"model": "group", "prompt": ["only"]}));
    let (chat, _) = b7::to_chat(&src, &cx(&table, ModelCaps::default(), Reject)).unwrap();
    assert_eq!(
        to_json(&chat)["messages"],
        json!([{"role": "user", "content": "only"}])
    );
}

#[test]
fn b7_completion_keeps_refusal_text_and_reports_it_lossy() {
    let ids = IdRestore::default();
    let dst = chat_reply(
        json!({"role": "assistant", "content": null, "refusal": "no"}),
        None,
        json!({}),
    );
    let (resp, report) = with_cx(Reject, &ids, |cx| b7::from_chat(dst, cx)).unwrap();
    assert_eq!(to_json(&resp)["choices"][0]["text"], json!("no"));
    assert!(has(&report, "refusal", Fidelity::Lossy));
}

#[test]
fn b7_chat_reply_from_a_non_assistant_role_is_malformed() {
    let ids = IdRestore::default();
    let dst = chat_reply(json!({"role": "user", "content": "x"}), None, json!({}));
    assert_eq!(
        with_cx(Reject, &ids, |cx| b7::from_chat(dst, cx)).err(),
        Some(malformed("choices.message.role"))
    );
}

#[test]
fn b7_non_function_tool_calls_in_a_reply_follow_the_policy() {
    let ids = IdRestore::default();
    let dst = || {
        chat_reply(
            json!({"role": "assistant", "content": "ok", "tool_calls": [
                {"id": "x", "type": "custom", "function": {"name": "f", "arguments": "{}"}}
            ]}),
            None,
            json!({}),
        )
    };
    assert_eq!(
        with_cx(Reject, &ids, |cx| b7::from_chat(dst(), cx)).err(),
        Some(ResponseError::Bridge(BridgeError::Unsupported {
            field: "tool_calls.type".to_owned()
        }))
    );
    let (resp, report) = with_cx(Drop, &ids, |cx| b7::from_chat(dst(), cx)).unwrap();
    assert_eq!(to_json(&resp)["choices"][0]["text"], json!("ok"));
    assert!(has(&report, "tool_calls.type", Fidelity::Lossy));
}

#[test]
fn b7_service_tier_without_usage_is_reported_lossy() {
    let ids = IdRestore::default();
    let dst = chat_reply(text_message("ok"), None, json!({"service_tier": "flex"}));
    let (resp, report) = with_cx(Reject, &ids, |cx| b7::from_chat(dst, cx)).unwrap();
    assert_eq!(to_json(&resp).get("usage"), None);
    assert!(has(&report, "service_tier", Fidelity::Lossy));
}

#[test]
fn b7_usage_fills_a_missing_count_from_the_total_and_refuses_an_impossible_total() {
    let ids = IdRestore::default();
    let usage_of = |usage: Value| {
        let dst = chat_reply(text_message("ok"), Some(usage), json!({}));
        with_cx(Reject, &ids, |cx| b7::from_chat(dst, cx))
    };
    let (resp, _) = usage_of(json!({"prompt_tokens": 4, "total_tokens": 10})).unwrap();
    let usage = to_json(&resp)["usage"].clone();
    assert_eq!(
        (
            usage["prompt_tokens"].clone(),
            usage["completion_tokens"].clone()
        ),
        (json!(4), json!(6))
    );
    let (resp, _) = usage_of(json!({"completion_tokens": 3, "total_tokens": 10})).unwrap();
    let usage = to_json(&resp)["usage"].clone();
    assert_eq!(
        (
            usage["prompt_tokens"].clone(),
            usage["completion_tokens"].clone()
        ),
        (json!(7), json!(3))
    );
    let (resp, _) = usage_of(json!({"total_tokens": 5})).unwrap();
    let usage = to_json(&resp)["usage"].clone();
    assert_eq!(
        (
            usage["prompt_tokens"].clone(),
            usage["completion_tokens"].clone()
        ),
        (json!(0), json!(0))
    );
    assert_eq!(
        usage_of(json!({"prompt_tokens": 12, "total_tokens": 10})).err(),
        Some(malformed("usage.total_tokens"))
    );
    let (_, report) = usage_of(
        json!({"prompt_tokens": 1, "completion_tokens": 2, "total_tokens": 3,
        "completion_tokens_details": {"accepted_prediction_tokens": 1}}),
    )
    .unwrap();
    assert!(has(&report, "usage.prediction_tokens", Fidelity::Lossy));
}

#[test]
fn b7_messages_reply_with_an_image_block_follows_the_policy() {
    let ids = IdRestore::default();
    let dst = || -> messages::Response {
        parse(json!({
            "id": "msg_1", "type": "message", "role": "assistant", "model": "claude-x",
            "content": [{"type": "text", "text": "see"},
                        {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "QUJD"}}],
            "stop_reason": "end_turn", "stop_sequence": null,
            "usage": {"input_tokens": 1, "output_tokens": 1}
        }))
    };
    assert_eq!(
        with_cx(Reject, &ids, |cx| b7::from_messages(dst(), cx)).err(),
        Some(ResponseError::Bridge(BridgeError::Unsupported {
            field: "content_block".to_owned()
        }))
    );
    let (resp, report) = with_cx(Drop, &ids, |cx| b7::from_messages(dst(), cx)).unwrap();
    assert_eq!(to_json(&resp)["choices"][0]["text"], json!("see"));
    assert!(has(&report, "content_block", Fidelity::Lossy));
}

fn responses_reply(output: Value, extra: Value) -> responses::Response {
    let mut body = json!({
        "id": "resp_1", "object": "response", "created_at": 1, "status": "completed",
        "model": "m", "output": output,
        "usage": {"input_tokens": 3, "output_tokens": 2, "total_tokens": 5}
    });
    body.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    parse(body)
}

#[test]
fn b7_responses_reply_items_without_a_completion_form_follow_the_policy() {
    let ids = IdRestore::default();
    let dst = || {
        responses_reply(
            json!([
                {"type": "message", "id": "m0", "role": "assistant"},
                {"type": "message", "id": "m1", "role": "assistant", "content": [
                    {"type": "output_text", "text": "a", "logprobs": [{"token": "a", "logprob": -0.1}]},
                    {"type": "output_audio", "data": "UklG"}
                ]},
                {"type": "function_call_output", "call_id": "c1", "output": "r"}
            ]),
            json!({}),
        )
    };
    assert_eq!(
        with_cx(Reject, &ids, |cx| b7::from_responses(dst(), cx)).err(),
        Some(ResponseError::Bridge(BridgeError::Unsupported {
            field: "output.content.output_audio".to_owned()
        }))
    );
    let (resp, report) = with_cx(Drop, &ids, |cx| b7::from_responses(dst(), cx)).unwrap();
    assert_eq!(to_json(&resp)["choices"][0]["text"], json!("a"));
    for field in [
        "logprobs",
        "output.content.output_audio",
        "function_call_output",
    ] {
        assert!(has(&report, field, Fidelity::Lossy), "{field}: {report:?}");
    }
}

#[test]
fn b7_incomplete_reply_with_an_unknown_reason_is_reported_lossy() {
    let ids = IdRestore::default();
    let dst = responses_reply(
        json!([{"type": "message", "id": "m1", "role": "assistant",
                "content": [{"type": "output_text", "text": "cut"}]}]),
        json!({"status": "incomplete", "incomplete_details": {"reason": "weird"}}),
    );
    let (resp, report) = with_cx(Reject, &ids, |cx| b7::from_responses(dst, cx)).unwrap();
    assert_eq!(to_json(&resp)["choices"][0]["text"], json!("cut"));
    assert!(has(&report, "incomplete_details", Fidelity::Lossy));
}

fn completion_with_usage(text: &str, usage: Value) -> completions::Response {
    parse(json!({
        "id": "cmpl-1", "object": "text_completion", "created": 1, "model": "m",
        "choices": [{"text": text, "index": 0, "finish_reason": "stop"}],
        "usage": usage
    }))
}

#[test]
fn b7_fan_out_sums_completion_token_details() {
    let usage = |reasoning: u64| {
        json!({"prompt_tokens": 2, "completion_tokens": 3, "total_tokens": 5,
               "completion_tokens_details": {"reasoning_tokens": reasoning}})
    };
    let (merged, _) = merge_fan_out(vec![
        (0, completion_with_usage("a", usage(1))),
        (1, completion_with_usage("b", usage(2))),
    ])
    .unwrap();
    let usage = &to_json(&merged)["usage"];
    assert_eq!(usage["completion_tokens"], json!(6));
    assert_eq!(
        usage["completion_tokens_details"]["reasoning_tokens"],
        json!(3)
    );
}

fn chunk(delta: Value, finish: Value) -> Value {
    json!({"id": "c", "object": "chat.completion.chunk", "created": 1, "model": "m",
        "choices": [{"index": 0, "delta": delta, "finish_reason": finish}]})
}

#[tokio::test]
async fn b7_stream_from_chat_carries_refusals_and_reports_what_a_completion_cannot_hold() {
    let ids = IdRestore::default();
    let mut first = chunk(json!({"role": "assistant", "content": "He"}), Value::Null);
    first["choices"][0]["logprobs"] = json!({"content": []});
    let chunks = vec![
        first,
        chunk(json!({"refusal": "no"}), Value::Null),
        chunk(
            json!({"thinking_blocks": [{"type": "thinking", "thinking": "", "signature": "c2ln"}]}),
            Value::Null,
        ),
        chunk(
            json!({"tool_calls": [{"index": 0, "id": "x", "type": "custom", "function": {"name": "f", "arguments": "{"}}]}),
            Value::Null,
        ),
        chunk(
            json!({"tool_calls": [{"index": 0, "function": {"arguments": "}"}}]}),
            Value::Null,
        ),
        chunk(
            json!({"tool_calls": [{"index": 1, "id": "y", "type": "function", "function": {"name": "g", "arguments": "{}"}}]}),
            Value::Null,
        ),
        chunk(json!({}), json!("stop")),
    ];
    let out = with_cx(Drop, &ids, |cx| {
        collect(b7::stream_from_chat(feed::<chat::Chunk>(chunks), cx))
    })
    .await;
    assert!(out.fault.is_none());
    let text: String = out
        .events
        .iter()
        .filter_map(|e| to_json(e)["choices"][0]["text"].as_str().map(str::to_owned))
        .collect();
    assert_eq!(text, "Heno");
    let report = out.report.unwrap();
    for field in [
        "logprobs",
        "refusal",
        "reasoning.signature",
        "tool_calls.type",
        "tool_calls",
    ] {
        assert!(has(&report, field, Fidelity::Lossy), "{field}: {report:?}");
    }
}

#[tokio::test]
async fn b7_stream_tool_call_without_an_id_gets_one_from_its_position() {
    let ids = IdRestore::default();
    let chunks = vec![
        chunk(
            json!({"role": "assistant", "tool_calls": [{"index": 0, "type": "function",
                "function": {"name": "f", "arguments": "{}"}}]}),
            Value::Null,
        ),
        chunk(json!({}), json!("tool_calls")),
    ];
    let out = with_cx(Reject, &ids, |cx| {
        collect(b9::stream_from_chat(feed::<chat::Chunk>(chunks), cx))
    })
    .await;
    assert!(out.fault.is_none());
    let call = out
        .events
        .iter()
        .map(to_json)
        .find(|event| event["step"]["type"] == json!("function_call"))
        .unwrap();
    assert_eq!(call["step"]["id"], json!("call_0_0"));
    assert!(has(&out.report.unwrap(), "tool_calls.id", Fidelity::Mapped));
}

#[tokio::test]
async fn b7_stream_from_responses_maps_text_and_an_incomplete_finish() {
    let ids = IdRestore::default();
    let events = vec![
        json!({"type": "response.created", "response": {"id": "r", "model": "m"}}),
        json!({"type": "response.output_item.added", "output_index": 0, "item": {"type": "message", "id": "m0"}}),
        json!({"type": "response.output_text.delta", "output_index": 0, "delta": "Hi"}),
        json!({"type": "response.output_text.annotation.added", "output_index": 0, "annotation": {"type": "url_citation"}}),
        json!({"type": "response.incomplete", "response": {"id": "r", "status": "incomplete",
            "incomplete_details": {"reason": "max_output_tokens"}}}),
    ];
    let out = with_cx(Reject, &ids, |cx| {
        collect(b7::stream_from_responses(
            feed::<responses::StreamEvent>(events),
            cx,
        ))
    })
    .await;
    assert!(out.fault.is_none());
    let events: Vec<Value> = out.events.iter().map(to_json).collect();
    let text: String = events
        .iter()
        .filter_map(|e| e["choices"][0]["text"].as_str())
        .collect();
    assert_eq!(text, "Hi");
    assert!(
        events
            .iter()
            .any(|e| e["choices"][0]["finish_reason"] == json!("length"))
    );
    assert!(has(&out.report.unwrap(), "annotations", Fidelity::Lossy));
}

#[tokio::test]
async fn b7_responses_stream_call_arguments_may_arrive_only_on_the_done_item() {
    let ids = IdRestore::default();
    let events = vec![
        json!({"type": "response.created", "response": {"id": "r", "model": "m"}}),
        json!({"type": "response.output_item.added", "output_index": 0,
            "item": {"type": "function_call", "call_id": "c1", "name": "f"}}),
        json!({"type": "response.output_item.done", "output_index": 0,
            "item": {"type": "function_call", "call_id": "c1", "name": "f", "arguments": "{\"a\":1}"}}),
        json!({"type": "response.completed", "response": {"id": "r", "status": "completed"}}),
    ];
    let out = with_cx(Reject, &ids, |cx| {
        collect(b9::stream_from_responses(
            feed::<responses::StreamEvent>(events),
            cx,
        ))
    })
    .await;
    assert!(out.fault.is_none());
    let call = out
        .events
        .iter()
        .map(to_json)
        .find(|event| event["step"]["type"] == json!("function_call"))
        .unwrap();
    assert_eq!(call["step"]["arguments"], json!({"a": 1}));
    assert_eq!(
        out.events.last().unwrap().status.as_deref(),
        Some("requires_action")
    );
}

#[tokio::test]
async fn b7_messages_stream_reports_citations_stop_sequences_and_unknown_blocks_and_deltas() {
    let ids = IdRestore::default();
    let events = vec![
        json!({"type": "message_start", "message": {"id": "msg_1", "type": "message", "role": "assistant",
            "model": "claude-x", "content": [], "stop_reason": null, "stop_sequence": null,
            "usage": {"input_tokens": 3, "output_tokens": 1}}}),
        json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}}),
        json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "Hi"}}),
        json!({"type": "content_block_delta", "index": 0, "delta": {"type": "citations_delta",
            "citation": {"type": "char_location", "cited_text": "x"}}}),
        json!({"type": "content_block_delta", "index": 0, "delta": {"type": "sparkle_delta", "sparkle": 1}}),
        json!({"type": "content_block_stop", "index": 0}),
        json!({"type": "content_block_start", "index": 1, "content_block": {"type": "container_upload", "file_id": "f"}}),
        json!({"type": "content_block_delta", "index": 1, "delta": {"type": "text_delta", "text": "hidden"}}),
        json!({"type": "content_block_stop", "index": 1}),
        json!({"type": "message_delta", "delta": {"stop_reason": "stop_sequence", "stop_sequence": "END"},
            "usage": {"output_tokens": 2}}),
        json!({"type": "message_stop"}),
        json!({"type": "ping"}),
    ];
    let out = with_cx(Drop, &ids, |cx| {
        collect(b7::stream_from_messages(
            feed::<messages::StreamEvent>(events),
            cx,
        ))
    })
    .await;
    assert!(out.fault.is_none());
    let text: String = out
        .events
        .iter()
        .filter_map(|e| to_json(e)["choices"][0]["text"].as_str().map(str::to_owned))
        .collect();
    assert_eq!(text, "Hi");
    let report = out.report.unwrap();
    for field in ["citations", "delta", "container_upload", "stop_sequence"] {
        assert!(has(&report, field, Fidelity::Lossy), "{field}: {report:?}");
    }
}
