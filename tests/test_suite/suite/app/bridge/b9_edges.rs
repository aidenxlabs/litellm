//! Interactions (B9) edges: media contents, input shapes, tool choice and format variants, and
//! the response and stream directions for refusals, finishes and function calls.

use litellm_app::bridge::b7::{IdRestore, StreamFault};
use litellm_app::bridge::{BridgeError, EffortTable, Fidelity, ModelCaps, b9};
use litellm_domain::router::policy::UnsupportedPolicy::{Drop, Reject};
use litellm_protocol::{chat, interactions, messages};
use serde_json::{Value, json};

use super::recorded_b6_b9::{collect, feed, with_cx};
use super::{cx, has, json as to_json, parse, unsupported};

fn inter(extra: Value) -> interactions::Request {
    let mut body = json!({"model": "gemini-x", "input": "hi"});
    body.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    parse(body)
}

fn media_caps() -> ModelCaps {
    ModelCaps {
        file_input: true,
        image_url_source: true,
        ..ModelCaps::default()
    }
}

fn media_input() -> interactions::Request {
    inter(json!({"input": [
        {"type": "image", "data": "QUJD", "mime_type": "image/png"},
        {"type": "image", "uri": "https://example.com/a.png", "mime_type": "image/png"},
        {"type": "document", "data": "JVBE", "mime_type": "application/pdf"},
        {"type": "document", "uri": "https://example.com/a.pdf", "mime_type": "application/pdf"}
    ]}))
}

fn malformed(field: &str) -> Option<BridgeError> {
    Some(BridgeError::Malformed {
        field: field.to_owned(),
    })
}

#[test]
fn b9_image_and_pdf_contents_map_to_responses_parts_by_media_type() {
    let table = EffortTable::default();
    let (resp, report) =
        b9::to_responses(&media_input(), &cx(&table, media_caps(), Reject)).unwrap();
    assert_eq!(
        to_json(&resp)["input"][0]["content"],
        json!([
            {"type": "input_image", "image_url": "data:image/png;base64,QUJD", "detail": "auto"},
            {"type": "input_image", "image_url": "https://example.com/a.png", "detail": "auto"},
            {"type": "input_file", "file_data": "data:application/pdf;base64,JVBE", "filename": "document.pdf"},
            {"type": "input_file", "file_url": "https://example.com/a.pdf"}
        ])
    );
    assert!(has(&report, "input.image", Fidelity::Mapped));
    assert!(has(&report, "input.document", Fidelity::Mapped));
}

#[test]
fn b9_image_and_pdf_contents_map_to_messages_blocks_with_their_sources() {
    let table = EffortTable::default();
    let (msgs, report) =
        b9::to_messages(&media_input(), &cx(&table, media_caps(), Reject)).unwrap();
    assert_eq!(
        to_json(&msgs)["messages"][0]["content"],
        json!([
            {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "QUJD"}},
            {"type": "image", "source": {"type": "url", "url": "https://example.com/a.png"}},
            {"type": "document", "source": {"type": "base64", "media_type": "application/pdf", "data": "JVBE"}},
            {"type": "document", "source": {"type": "url", "url": "https://example.com/a.pdf"}}
        ])
    );
    assert!(has(&report, "input.document", Fidelity::Mapped));
}

#[test]
fn b9_pdf_by_url_is_refused_on_chat_and_inline_pdf_becomes_a_file_part() {
    let table = EffortTable::default();
    assert_eq!(
        b9::to_chat(&media_input(), &cx(&table, media_caps(), Reject)).err(),
        Some(unsupported("input.document"))
    );
    let (chat, report) = b9::to_chat(&media_input(), &cx(&table, media_caps(), Drop)).unwrap();
    assert_eq!(
        to_json(&chat)["messages"][0]["content"],
        json!([
            {"type": "image_url", "image_url": "data:image/png;base64,QUJD"},
            {"type": "image_url", "image_url": "https://example.com/a.png"},
            {"type": "file", "file": {"file_data": "data:application/pdf;base64,JVBE"}}
        ])
    );
    assert!(has(&report, "input.document", Fidelity::Mapped));
    assert!(has(&report, "input.document", Fidelity::Unsupported));
}

#[test]
fn b9_pdf_without_file_input_and_other_media_types_follow_the_policy() {
    let table = EffortTable::default();
    let csv = inter(json!({"input": [
        {"type": "text", "text": "read"},
        {"type": "document", "data": "YSxi", "mime_type": "text/csv"}
    ]}));
    let reject = cx(&table, media_caps(), Reject);
    assert_eq!(
        b9::to_messages(&csv, &reject).err(),
        Some(unsupported("input.document"))
    );
    assert_eq!(
        b9::to_responses(&csv, &reject).err(),
        Some(unsupported("input.document"))
    );
    let (msgs, report) = b9::to_messages(&csv, &cx(&table, media_caps(), Drop)).unwrap();
    assert_eq!(
        to_json(&msgs)["messages"][0]["content"],
        json!([{"type": "text", "text": "read"}])
    );
    assert!(has(&report, "input.document", Fidelity::Unsupported));
    let (resp, _) =
        b9::to_responses(&media_input(), &cx(&table, ModelCaps::default(), Drop)).unwrap();
    let parts = to_json(&resp)["input"][0]["content"].clone();
    assert_eq!(
        parts.as_array().unwrap().len(),
        2,
        "only the images remain without file input: {parts}"
    );
}

#[test]
fn b9_media_needs_a_mime_type_and_exactly_one_fetchable_source() {
    let table = EffortTable::default();
    let cx = cx(&table, media_caps(), Reject);
    let one = |content: Value| inter(json!({"input": [content]}));
    assert_eq!(
        b9::to_chat(&one(json!({"type": "image", "data": "QUJD"})), &cx).err(),
        Some(unsupported("input.image"))
    );
    assert_eq!(
        b9::to_chat(
            &one(json!({"type": "image", "uri": "gs://bucket/a.png", "mime_type": "image/png"})),
            &cx
        )
        .err(),
        Some(unsupported("input.image"))
    );
    assert_eq!(
        b9::to_chat(
            &one(json!({"type": "image", "mime_type": "image/png"})),
            &cx
        )
        .err(),
        malformed("input.image")
    );
    assert_eq!(
        b9::to_chat(
            &one(json!({"type": "document", "data": "QUJD", "uri": "https://example.com/a.pdf", "mime_type": "application/pdf"})),
            &cx
        )
        .err(),
        malformed("input.document")
    );
}

#[test]
fn b9_object_and_string_list_inputs_become_one_user_turn() {
    let table = EffortTable::default();
    let cx = cx(&table, ModelCaps::default(), Reject);
    let content = inter(json!({"input": {"type": "text", "text": "solo"}}));
    let (chat, _) = b9::to_chat(&content, &cx).unwrap();
    assert_eq!(
        to_json(&chat)["messages"],
        json!([{"role": "user", "content": "solo"}])
    );
    let turn = inter(json!({"input": {"role": "user", "content": "as a turn"}}));
    let (chat, _) = b9::to_chat(&turn, &cx).unwrap();
    assert_eq!(
        to_json(&chat)["messages"],
        json!([{"role": "user", "content": "as a turn"}])
    );
    let strings = inter(json!({"input": ["a", "b"]}));
    let (chat, _) = b9::to_chat(&strings, &cx).unwrap();
    assert_eq!(
        to_json(&chat)["messages"],
        json!([{"role": "user", "content": [{"type": "text", "text": "a"}, {"type": "text", "text": "b"}]}])
    );
}

#[test]
fn b9_input_that_is_neither_text_contents_nor_turns_is_malformed() {
    let table = EffortTable::default();
    let cx = cx(&table, ModelCaps::default(), Reject);
    assert_eq!(
        b9::to_chat(&inter(json!({"input": 5})), &cx).err(),
        malformed("input")
    );
    let mixed =
        inter(json!({"input": [{"role": "user", "content": "x"}, {"type": "text", "text": "y"}]}));
    assert_eq!(b9::to_chat(&mixed, &cx).err(), malformed("input"));
    let numeric = inter(json!({"input": [{"role": "user", "content": 7}]}));
    assert_eq!(b9::to_chat(&numeric, &cx).err(), malformed("input.content"));
}

#[test]
fn b9_turn_content_forms_and_unknown_roles() {
    let table = EffortTable::default();
    let reject = cx(&table, ModelCaps::default(), Reject);
    let src = inter(json!({"input": [
        {"role": "system", "content": "rules"},
        {"role": "user", "content": null},
        {"role": "user", "content": {"type": "text", "text": "object content"}}
    ]}));
    assert_eq!(
        b9::to_chat(&src, &reject).err(),
        Some(unsupported("input.role"))
    );
    let (chat, report) = b9::to_chat(&src, &cx(&table, ModelCaps::default(), Drop)).unwrap();
    assert_eq!(
        to_json(&chat)["messages"],
        json!([{"role": "user", "content": "object content"}])
    );
    assert!(has(&report, "input.role", Fidelity::Unsupported));
}

#[test]
fn b9_unknown_content_types_follow_the_policy() {
    let table = EffortTable::default();
    let src = inter(json!({"input": [
        {"type": "text", "text": "listen"},
        {"type": "audio", "data": "QUJD", "mime_type": "audio/wav"}
    ]}));
    assert_eq!(
        b9::to_chat(&src, &cx(&table, ModelCaps::default(), Reject)).err(),
        Some(unsupported("input.audio"))
    );
    let (chat, report) = b9::to_chat(&src, &cx(&table, ModelCaps::default(), Drop)).unwrap();
    assert_eq!(
        to_json(&chat)["messages"],
        json!([{"role": "user", "content": "listen"}])
    );
    assert!(has(&report, "input.audio", Fidelity::Unsupported));
}

#[test]
fn b9_structured_function_result_is_sent_as_json_text_and_its_error_flag_is_lossy() {
    let table = EffortTable::default();
    let cx = cx(&table, ModelCaps::default(), Reject);
    let src = inter(json!({"input": [
        {"role": "model", "content": [{"type": "function_call", "id": "c1", "name": "f", "arguments": {}}]},
        {"role": "user", "content": [{"type": "function_result", "call_id": "c1", "name": "f",
            "result": {"ok": false}, "is_error": true}]}
    ]}));
    let (chat, report) = b9::to_chat(&src, &cx).unwrap();
    let chat = to_json(&chat);
    assert_eq!(chat["messages"][1]["role"], json!("tool"));
    assert_eq!(chat["messages"][1]["tool_call_id"], json!("c1"));
    assert_eq!(chat["messages"][1]["content"], json!(r#"{"ok":false}"#));
    assert!(has(
        &report,
        "input.function_result.is_error",
        Fidelity::Lossy
    ));
    let (resp, report) = b9::to_responses(&src, &cx).unwrap();
    assert_eq!(
        to_json(&resp)["input"][1],
        json!({"type": "function_call_output", "call_id": "c1", "output": r#"{"ok":false}"#})
    );
    assert!(has(
        &report,
        "input.function_result.is_error",
        Fidelity::Lossy
    ));
    let (msgs, _) = b9::to_messages(&src, &cx).unwrap();
    assert_eq!(
        to_json(&msgs)["messages"][1]["content"][0]["is_error"],
        json!(true)
    );
}

#[test]
fn b9_thinking_level_is_an_effort_tier_on_every_target() {
    let table = EffortTable::default();
    let reasoning = ModelCaps {
        reasoning: true,
        ..ModelCaps::default()
    };
    let cx = cx(&table, reasoning, Reject);
    let src = inter(json!({"generation_config": {"thinking_level": "HIGH"}}));
    let (chat, report) = b9::to_chat(&src, &cx).unwrap();
    assert_eq!(to_json(&chat)["reasoning_effort"], json!("high"));
    assert!(has(
        &report,
        "generation_config.thinking_level",
        Fidelity::Mapped
    ));
    let (resp, _) = b9::to_responses(&src, &cx).unwrap();
    assert_eq!(to_json(&resp)["reasoning"]["effort"], json!("high"));
    let (msgs, _) = b9::to_messages(&src, &cx).unwrap();
    assert_eq!(to_json(&msgs)["thinking"]["budget_tokens"], json!(4096));
}

#[test]
fn b9_tool_choice_none_and_validated_map_on_every_target() {
    let table = EffortTable::default();
    let cx = cx(&table, ModelCaps::default(), Reject);
    let with_choice = |choice: Value| {
        inter(json!({
            "tools": [{"type": "function", "name": "f"}],
            "generation_config": {"tool_choice": choice}
        }))
    };
    let none = with_choice(json!("none"));
    let (chat, _) = b9::to_chat(&none, &cx).unwrap();
    assert_eq!(to_json(&chat)["tool_choice"], json!("none"));
    let (resp, _) = b9::to_responses(&none, &cx).unwrap();
    assert_eq!(to_json(&resp)["tool_choice"], json!("none"));
    let (msgs, _) = b9::to_messages(&none, &cx).unwrap();
    let msgs = to_json(&msgs);
    assert_eq!(msgs.get("tools"), None, "none leaves the tools out");
    assert_eq!(msgs.get("tool_choice"), None);

    let validated = with_choice(json!("validated"));
    let (chat, report) = b9::to_chat(&validated, &cx).unwrap();
    assert_eq!(to_json(&chat)["tool_choice"], json!("auto"));
    assert!(has(
        &report,
        "generation_config.tool_choice",
        Fidelity::Lossy
    ));
    let (resp, _) = b9::to_responses(&validated, &cx).unwrap();
    assert_eq!(to_json(&resp)["tool_choice"], json!("auto"));
    let (msgs, _) = b9::to_messages(&validated, &cx).unwrap();
    assert_eq!(to_json(&msgs)["tool_choice"]["type"], json!("auto"));

    assert_eq!(
        b9::to_chat(&with_choice(json!("sometimes")), &cx).err(),
        malformed("generation_config.tool_choice")
    );
}

#[test]
fn b9_allowed_tools_outside_a_single_any_follow_the_policy() {
    let table = EffortTable::default();
    let src = inter(json!({
        "tools": [{"type": "function", "name": "f"}, {"type": "function", "name": "g"}],
        "generation_config": {"tool_choice": {"allowed_tools": {"mode": "auto", "tools": ["f"]}}}
    }));
    assert_eq!(
        b9::to_chat(&src, &cx(&table, ModelCaps::default(), Reject)).err(),
        Some(unsupported("generation_config.tool_choice.allowed_tools"))
    );
    let (chat, report) = b9::to_chat(&src, &cx(&table, ModelCaps::default(), Drop)).unwrap();
    assert_eq!(to_json(&chat)["tool_choice"], json!("auto"));
    assert!(has(
        &report,
        "generation_config.tool_choice.allowed_tools",
        Fidelity::Unsupported
    ));
}

#[test]
fn b9_response_format_schema_and_json_mime_type_map_to_each_target() {
    let table = EffortTable::default();
    let structured = ModelCaps {
        structured_output: true,
        ..ModelCaps::default()
    };
    let cx_reject = cx(&table, structured, Reject);
    let schema = json!({"type": "object", "properties": {"a": {"type": "string"}}});
    let src = inter(json!({"response_format": schema}));
    let (chat, report) = b9::to_chat(&src, &cx_reject).unwrap();
    assert_eq!(
        to_json(&chat)["response_format"],
        json!({"type": "json_schema", "json_schema": {"name": "response", "schema": schema}})
    );
    assert!(has(&report, "response_format", Fidelity::Mapped));
    let (msgs, _) = b9::to_messages(&src, &cx_reject).unwrap();
    assert_eq!(
        to_json(&msgs)["output_config"],
        json!({"format": {"type": "json_schema", "schema": schema}})
    );
    let (resp, _) = b9::to_responses(&src, &cx_reject).unwrap();
    assert_eq!(
        to_json(&resp)["text"]["format"]["type"],
        json!("json_schema")
    );

    let json_text = inter(json!({"response_mime_type": "application/json"}));
    let (chat, report) = b9::to_chat(&json_text, &cx_reject).unwrap();
    assert_eq!(
        to_json(&chat)["response_format"],
        json!({"type": "json_object"})
    );
    assert!(has(&report, "response_mime_type", Fidelity::Mapped));
    let (resp, _) = b9::to_responses(&json_text, &cx_reject).unwrap();
    assert_eq!(
        to_json(&resp)["text"],
        json!({"format": {"type": "json_object"}})
    );
    assert_eq!(
        b9::to_messages(&json_text, &cx_reject).err(),
        Some(unsupported("response_mime_type"))
    );
    let (msgs, report) = b9::to_messages(&json_text, &cx(&table, structured, Drop)).unwrap();
    assert_eq!(to_json(&msgs).get("output_config"), None);
    assert!(has(&report, "response_mime_type", Fidelity::Unsupported));
}

#[test]
fn b9_other_response_mime_types_follow_the_policy() {
    let table = EffortTable::default();
    let src = inter(json!({"response_mime_type": "text/x.enum"}));
    assert_eq!(
        b9::to_chat(&src, &cx(&table, ModelCaps::default(), Reject)).err(),
        Some(unsupported("response_mime_type"))
    );
    let (chat, report) = b9::to_chat(&src, &cx(&table, ModelCaps::default(), Drop)).unwrap();
    assert_eq!(to_json(&chat).get("response_format"), None);
    assert!(has(&report, "response_mime_type", Fidelity::Unsupported));
}

fn chat_reply(message: Value, finish: &str) -> chat::Response {
    parse(json!({
        "id": "chatcmpl-9", "object": "chat.completion", "created": 1, "model": "m",
        "choices": [{"index": 0, "message": message, "finish_reason": finish}],
        "usage": {"prompt_tokens": 3, "completion_tokens": 2, "total_tokens": 5}
    }))
}

#[test]
fn b9_length_and_content_filter_finishes_map_to_incomplete_and_failed() {
    let ids = IdRestore::default();
    for (finish, status) in [("length", "incomplete"), ("content_filter", "failed")] {
        let dst = chat_reply(json!({"role": "assistant", "content": "partial"}), finish);
        let (resp, _) = with_cx(Reject, &ids, |cx| b9::from_chat(dst, cx)).unwrap();
        assert_eq!(resp.status, status, "{finish}");
    }
}

#[test]
fn b9_refusal_becomes_text_output_and_is_reported_lossy() {
    let ids = IdRestore::default();
    let dst = chat_reply(
        json!({"role": "assistant", "content": null, "refusal": "I cannot help"}),
        "stop",
    );
    let (resp, report) = with_cx(Reject, &ids, |cx| b9::from_chat(dst, cx)).unwrap();
    assert_eq!(
        to_json(&resp)["outputs"],
        json!([{"type": "text", "text": "I cannot help"}])
    );
    assert!(has(&report, "refusal", Fidelity::Lossy));
}

#[test]
fn b9_cache_writes_are_reported_lossy_in_interaction_usage() {
    let ids = IdRestore::default();
    let dst: messages::Response = parse(json!({
        "id": "msg_1", "type": "message", "role": "assistant", "model": "claude-x",
        "content": [{"type": "text", "text": "ok"}], "stop_reason": "end_turn", "stop_sequence": null,
        "usage": {"input_tokens": 10, "cache_creation_input_tokens": 4, "output_tokens": 2}
    }));
    let (resp, report) = with_cx(Reject, &ids, |cx| b9::from_messages(dst, cx)).unwrap();
    assert_eq!(resp.status, "completed");
    assert!(resp.usage.is_some());
    assert!(has(
        &report,
        "usage.cache_creation_input_tokens",
        Fidelity::Lossy
    ));
}

#[tokio::test]
async fn b9_stream_refusal_is_a_text_step_and_tool_calls_close_the_interaction() {
    let ids = IdRestore::default();
    let chunk = |delta: Value, finish: Value| {
        json!({"id": "c", "object": "chat.completion.chunk", "created": 1, "model": "m",
            "choices": [{"index": 0, "delta": delta, "finish_reason": finish}]})
    };
    let chunks = vec![
        chunk(json!({"role": "assistant", "refusal": "no"}), Value::Null),
        chunk(
            json!({"tool_calls": [{"index": 0, "id": "call_1", "type": "function",
                "function": {"name": "f", "arguments": "{\"a\":"}}]}),
            Value::Null,
        ),
        chunk(
            json!({"tool_calls": [{"index": 0, "function": {"arguments": "1}"}}]}),
            Value::Null,
        ),
        chunk(json!({}), json!("tool_calls")),
    ];
    let out = with_cx(Reject, &ids, |cx| {
        collect(b9::stream_from_chat(feed::<chat::Chunk>(chunks), cx))
    })
    .await;
    assert!(out.fault.is_none());
    let kinds: Vec<&str> = out.events.iter().map(|e| e.kind.as_str()).collect();
    assert_eq!(
        kinds,
        [
            "interaction.created",
            "step.start",
            "step.delta",
            "step.stop",
            "step.start",
            "step.stop",
            "interaction.completed"
        ]
    );
    let events: Vec<Value> = out.events.iter().map(to_json).collect();
    assert_eq!(events[2]["delta"], json!({"type": "text", "text": "no"}));
    assert_eq!(
        events[4]["step"],
        json!({"type": "function_call", "id": "call_1", "name": "f", "arguments": {"a": 1}})
    );
    assert_eq!(out.events[6].status.as_deref(), Some("requires_action"));
    assert!(has(&out.report.unwrap(), "refusal", Fidelity::Lossy));
}

#[tokio::test]
async fn b9_stream_call_with_invalid_arguments_ends_in_a_malformed_fault() {
    let ids = IdRestore::default();
    let events = vec![
        json!({"type": "message_start", "message": {"id": "msg_1", "type": "message", "role": "assistant",
            "model": "claude-x", "content": [], "stop_reason": null, "stop_sequence": null,
            "usage": {"input_tokens": 1, "output_tokens": 1}}}),
        json!({"type": "content_block_start", "index": 0, "content_block": {"type": "tool_use", "id": "toolu_1", "name": "f", "input": {}}}),
        json!({"type": "content_block_delta", "index": 0, "delta": {"type": "input_json_delta", "partial_json": "not json"}}),
        json!({"type": "content_block_stop", "index": 0}),
        json!({"type": "message_delta", "delta": {"stop_reason": "tool_use", "stop_sequence": null},
            "usage": {"output_tokens": 3}}),
        json!({"type": "message_stop"}),
    ];
    let out = with_cx(Reject, &ids, |cx| {
        collect(b9::stream_from_messages(
            feed::<messages::StreamEvent>(events),
            cx,
        ))
    })
    .await;
    assert_eq!(out.fault, Some(StreamFault::Malformed));
}
