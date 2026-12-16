//! Chat → Messages (B1) edges: lossy request fields, every user/assistant/tool part kind, tool
//! and response-format choices, and the response direction's sealed thinking and JSON answers.

use litellm_app::bridge::b1::JsonAnswer;
use litellm_app::bridge::b7::{IdRestore, ReplyCx};
use litellm_app::bridge::{
    BridgeCx, BridgeError, EffortTable, Fidelity, LossyReport, ModelCaps, b1,
};
use litellm_domain::router::policy::UnsupportedPolicy::{self, Drop, Reject};
use litellm_protocol::{chat, messages};
use serde_json::{Value, json};

use super::{cx, has, json as to_json, parse, unsupported};

fn chat_src(messages: Value, extra: Value) -> chat::Request {
    let mut body = json!({"model": "group", "messages": messages});
    body.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    parse(body)
}

fn user_hi() -> Value {
    json!([{"role": "user", "content": "hi"}])
}

fn run(
    src: &chat::Request,
    caps: ModelCaps,
    policy: UnsupportedPolicy,
) -> Result<(Value, LossyReport), BridgeError> {
    let table = EffortTable::default();
    b1::request(src, &cx(&table, caps, policy)).map(|(out, report)| (to_json(&out), report))
}

fn rich_caps() -> ModelCaps {
    ModelCaps {
        image_url_source: true,
        file_input: true,
        ..ModelCaps::default()
    }
}

#[test]
fn b1_message_name_metadata_and_store_are_reported_lossy() {
    let src = chat_src(
        json!([{"role": "user", "content": "hi", "name": "bob"}]),
        json!({"metadata": {"k": "v"}, "store": true}),
    );
    let (out, report) = run(&src, ModelCaps::default(), Reject).unwrap();
    for field in ["messages.name", "metadata", "store"] {
        assert!(has(&report, field, Fidelity::Lossy), "{field}: {report:?}");
    }
    assert_eq!(out.get("metadata"), None);
    assert_eq!(out["messages"], json!([{"role": "user", "content": "hi"}]));
}

#[test]
fn b1_non_text_modalities_follow_the_policy() {
    let src = chat_src(user_hi(), json!({"modalities": ["text", "audio"]}));
    assert_eq!(
        run(&src, ModelCaps::default(), Reject).err(),
        Some(unsupported("modalities"))
    );
    let (_, report) = run(&src, ModelCaps::default(), Drop).unwrap();
    assert!(has(&report, "modalities", Fidelity::Unsupported));
}

#[test]
fn b1_unknown_roles_follow_the_policy_and_null_contents_carry_nothing() {
    let src = chat_src(
        json!([
            {"role": "system", "content": null},
            {"role": "user", "content": "hi"},
            {"role": "user", "content": null},
            {"role": "function", "content": "legacy"}
        ]),
        json!({}),
    );
    assert_eq!(
        run(&src, ModelCaps::default(), Reject).err(),
        Some(unsupported("messages.role"))
    );
    let (out, report) = run(&src, ModelCaps::default(), Drop).unwrap();
    assert!(has(&report, "messages.role", Fidelity::Unsupported));
    assert_eq!(out.get("system"), None);
    assert!(!out.to_string().contains("legacy"));
}

#[test]
fn b1_system_parts_other_than_text_follow_the_policy() {
    let src = chat_src(
        json!([
            {"role": "system", "content": [
                {"type": "text", "text": "rules"},
                {"type": "image_url", "image_url": "https://example.com/a.png"}
            ]},
            {"role": "user", "content": "hi"}
        ]),
        json!({}),
    );
    assert_eq!(
        run(&src, rich_caps(), Reject).err(),
        Some(unsupported("image_url"))
    );
    let (out, report) = run(&src, rich_caps(), Drop).unwrap();
    assert_eq!(out["system"], json!([{"type": "text", "text": "rules"}]));
    assert!(has(&report, "image_url", Fidelity::Unsupported));
}

#[test]
fn b1_user_parts_map_to_text_image_and_document_blocks() {
    let src = chat_src(
        json!([{"role": "user", "content": [
            {"type": "text", "text": "look", "cache_control": {"type": "ephemeral"}},
            {"type": "image_url", "image_url": "https://example.com/a.png"},
            {"type": "image_url", "image_url": {"url": "https://example.com/b.png", "detail": "high"}},
            {"type": "file", "file": {"file_data": "data:application/pdf;base64,JVBE"}},
            {"type": "document", "source": {"type": "base64", "media_type": "application/pdf", "data": "JVBF"}, "title": "spec"}
        ]}]),
        json!({}),
    );
    let (out, report) = run(&src, rich_caps(), Reject).unwrap();
    let content = &out["messages"][0]["content"];
    assert_eq!(
        content[0],
        json!({"type": "text", "text": "look", "cache_control": {"type": "ephemeral"}})
    );
    assert_eq!(
        content[1]["source"],
        json!({"type": "url", "url": "https://example.com/a.png"})
    );
    assert_eq!(
        content[2]["source"],
        json!({"type": "url", "url": "https://example.com/b.png"})
    );
    assert_eq!(content[3]["type"], json!("document"));
    assert_eq!(
        content[3]["source"],
        json!({"type": "base64", "media_type": "application/pdf", "data": "JVBE"})
    );
    assert_eq!(content[4]["type"], json!("document"));
    assert_eq!(content[4]["title"], json!("spec"));
    assert_eq!(content[4]["source"]["data"], json!("JVBF"));
    assert!(has(&report, "image_url.detail", Fidelity::Lossy));
    assert!(has(&report, "file", Fidelity::Mapped));
}

#[test]
fn b1_file_parts_need_file_input_and_a_source() {
    let file = |file: Value| {
        chat_src(
            json!([{"role": "user", "content": [{"type": "text", "text": "read"}, {"type": "file", "file": file}]}]),
            json!({}),
        )
    };
    let inline = file(json!({"file_data": "data:application/pdf;base64,JVBE"}));
    assert_eq!(
        run(&inline, ModelCaps::default(), Reject).err(),
        Some(unsupported("file"))
    );
    let (out, report) = run(&inline, ModelCaps::default(), Drop).unwrap();
    assert_eq!(
        out["messages"][0]["content"],
        json!([{"type": "text", "text": "read"}])
    );
    assert!(has(&report, "file", Fidelity::Unsupported));
    assert_eq!(
        run(&file(json!({"filename": "a.pdf"})), rich_caps(), Reject).err(),
        Some(BridgeError::Malformed {
            field: "file".to_owned()
        })
    );
    let video = chat_src(
        json!([{"role": "user", "content": [{"type": "video_url", "video_url": "https://example.com/v.mp4"}]}]),
        json!({}),
    );
    assert_eq!(
        run(&video, rich_caps(), Reject).err(),
        Some(unsupported("video_url"))
    );
}

#[test]
fn b1_assistant_text_and_refusal_parts_become_text_blocks() {
    let src = chat_src(
        json!([
            {"role": "user", "content": "hi"},
            {"role": "assistant", "content": [
                {"type": "text", "text": "partly"},
                {"type": "refusal", "refusal": "no more"}
            ]},
            {"role": "user", "content": "why"}
        ]),
        json!({}),
    );
    let (out, report) = run(&src, ModelCaps::default(), Reject).unwrap();
    assert_eq!(
        out["messages"][1],
        json!({"role": "assistant", "content": [
            {"type": "text", "text": "partly"},
            {"type": "text", "text": "no more"}
        ]})
    );
    assert!(has(&report, "refusal", Fidelity::Lossy));
}

#[test]
fn b1_assistant_media_parts_and_non_function_calls_follow_the_policy() {
    for (part, field) in [
        (
            json!({"type": "file", "file": {"file_id": "file-1"}}),
            "file",
        ),
        (
            json!({"type": "document", "source": {"type": "base64", "media_type": "application/pdf", "data": "JVBE"}}),
            "document",
        ),
    ] {
        let src = chat_src(
            json!([
                {"role": "user", "content": "hi"},
                {"role": "assistant", "content": [{"type": "text", "text": "ok"}, part]}
            ]),
            json!({}),
        );
        assert_eq!(
            run(&src, ModelCaps::default(), Reject).err(),
            Some(unsupported(field))
        );
        let (_, report) = run(&src, ModelCaps::default(), Drop).unwrap();
        assert!(has(&report, field, Fidelity::Unsupported));
    }
    let custom_call = chat_src(
        json!([
            {"role": "user", "content": "hi"},
            {"role": "assistant", "content": "calling", "tool_calls": [
                {"id": "call_1", "type": "custom", "function": {"name": "f", "arguments": "{}"}}
            ]}
        ]),
        json!({}),
    );
    assert_eq!(
        run(&custom_call, ModelCaps::default(), Reject).err(),
        Some(unsupported("tool_calls"))
    );
    let (out, _) = run(&custom_call, ModelCaps::default(), Drop).unwrap();
    assert_eq!(
        out["messages"][1]["content"],
        json!([{"type": "text", "text": "calling"}])
    );
}

fn same_family<'a>(table: &'a EffortTable, policy: UnsupportedPolicy) -> BridgeCx<'a> {
    BridgeCx {
        same_provider_family: true,
        ..cx(table, ModelCaps::default(), policy)
    }
}

#[test]
fn b1_reasoning_text_without_thinking_blocks_is_lossy() {
    let src = chat_src(
        json!([
            {"role": "user", "content": "hi"},
            {"role": "assistant", "content": "ok", "reasoning_content": "because"}
        ]),
        json!({}),
    );
    let (out, report) = run(&src, ModelCaps::default(), Reject).unwrap();
    assert!(has(&report, "reasoning_content", Fidelity::Lossy));
    assert!(!out.to_string().contains("because"));
}

#[test]
fn b1_redacted_thinking_replays_to_the_same_family_and_cache_control_on_it_is_lossy() {
    let table = EffortTable::default();
    let src = chat_src(
        json!([
            {"role": "user", "content": "hi"},
            {"role": "assistant", "content": "ok", "thinking_blocks": [
                {"type": "thinking", "thinking": "t", "signature": "c2ln", "cache_control": {"type": "ephemeral"}},
                {"type": "redacted_thinking", "data": "QUJD", "cache_control": {"type": "ephemeral"}}
            ]}
        ]),
        json!({}),
    );
    let (out, report) = b1::request(&src, &same_family(&table, Reject)).unwrap();
    let out = to_json(&out);
    assert_eq!(
        out["messages"][1]["content"][1],
        json!({"type": "redacted_thinking", "data": "QUJD"})
    );
    assert_eq!(out["messages"][1]["content"][0]["signature"], json!("c2ln"));
    assert!(has(&report, "cache_control", Fidelity::Lossy));
    assert!(has(&report, "thinking_blocks", Fidelity::Mapped));
    let without_data = chat_src(
        json!([
            {"role": "user", "content": "hi"},
            {"role": "assistant", "content": "ok", "thinking_blocks": [{"type": "redacted_thinking"}]}
        ]),
        json!({}),
    );
    assert_eq!(
        b1::request(&without_data, &same_family(&table, Reject)).err(),
        Some(BridgeError::Malformed {
            field: "thinking_blocks".to_owned()
        })
    );
}

fn tool_turns(result: Value) -> Value {
    json!([
        {"role": "user", "content": "hi"},
        {"role": "assistant", "content": null, "tool_calls": [
            {"id": "call_1", "type": "function", "function": {"name": "f", "arguments": "{}"}}
        ]},
        result
    ])
}

#[test]
fn b1_tool_results_with_parts_or_no_content_become_tool_result_blocks() {
    let parts = chat_src(
        tool_turns(
            json!({"role": "tool", "tool_call_id": "call_1", "content": [{"type": "text", "text": "r"}]}),
        ),
        json!({}),
    );
    let (out, _) = run(&parts, ModelCaps::default(), Reject).unwrap();
    let block = &out["messages"][2]["content"][0];
    assert_eq!(block["type"], json!("tool_result"));
    assert_eq!(block["tool_use_id"], json!("call_1"));
    assert_eq!(block["content"], json!([{"type": "text", "text": "r"}]));
    let empty = chat_src(
        tool_turns(json!({"role": "tool", "tool_call_id": "call_1", "content": null})),
        json!({}),
    );
    let (out, _) = run(&empty, ModelCaps::default(), Reject).unwrap();
    let block = &out["messages"][2]["content"][0];
    assert_eq!(block["tool_use_id"], json!("call_1"));
    assert_eq!(block.get("content"), None);
}

#[test]
fn b1_non_function_tools_follow_the_policy_and_strict_follows_structured_output() {
    let src = chat_src(
        user_hi(),
        json!({"tools": [
            {"type": "web_search_preview"},
            {"type": "function", "function": {"name": "f", "strict": true}}
        ]}),
    );
    assert_eq!(
        run(&src, ModelCaps::default(), Reject).err(),
        Some(unsupported("tools.web_search_preview"))
    );
    let (out, report) = run(&src, ModelCaps::default(), Drop).unwrap();
    assert_eq!(out["tools"].as_array().unwrap().len(), 1);
    assert_eq!(out["tools"][0]["name"], json!("f"));
    assert_eq!(
        out["tools"][0]["input_schema"],
        json!({"type": "object", "properties": {}})
    );
    assert_eq!(out["tools"][0].get("strict"), None);
    assert!(has(&report, "tools.strict", Fidelity::Lossy));
    let structured = ModelCaps {
        structured_output: true,
        ..ModelCaps::default()
    };
    let (out, report) = run(&src, structured, Drop).unwrap();
    assert_eq!(out["tools"][0]["strict"], json!(true));
    assert!(has(&report, "tools.strict", Fidelity::Mapped));
}

#[test]
fn b1_unknown_tool_choice_modes_and_named_kinds_follow_the_policy() {
    let tools = json!([{"type": "function", "function": {"name": "f"}}]);
    for choice in [
        json!("sometimes"),
        json!({"type": "custom", "function": {"name": "f"}}),
    ] {
        let src = chat_src(user_hi(), json!({"tools": tools, "tool_choice": choice}));
        assert_eq!(
            run(&src, ModelCaps::default(), Reject).err(),
            Some(unsupported("tool_choice")),
            "{choice}"
        );
        let (out, report) = run(&src, ModelCaps::default(), Drop).unwrap();
        assert_eq!(out.get("tool_choice"), None, "{choice}");
        assert!(has(&report, "tool_choice", Fidelity::Unsupported));
    }
}

#[test]
fn b1_json_object_format_follows_the_policy() {
    let src = chat_src(
        user_hi(),
        json!({"response_format": {"type": "json_object"}}),
    );
    assert_eq!(
        run(&src, ModelCaps::default(), Reject).err(),
        Some(unsupported("response_format"))
    );
    let (out, _) = run(&src, ModelCaps::default(), Drop).unwrap();
    assert_eq!(out.get("output_config"), None);
}

#[test]
fn b1_schema_format_under_a_forced_tool_choice_follows_the_policy() {
    let tools = json!([{"type": "function", "function": {"name": "f"}}]);
    let schema = json!({"type": "json_schema", "json_schema": {"name": "answer"}});
    for choice in [json!("none"), json!("required")] {
        let src = chat_src(
            user_hi(),
            json!({"tools": tools, "tool_choice": choice, "response_format": schema}),
        );
        assert_eq!(
            run(&src, ModelCaps::default(), Reject).err(),
            Some(unsupported("response_format")),
            "{choice}"
        );
    }
}

#[test]
fn b1_schema_format_without_a_schema_forces_an_object_answer_tool() {
    let tools = json!([{"type": "function", "function": {"name": "f"}}]);
    let src = chat_src(
        user_hi(),
        json!({"tools": tools, "tool_choice": "auto",
               "response_format": {"type": "json_schema", "json_schema": {"name": "answer"}}}),
    );
    let (out, report) = run(&src, ModelCaps::default(), Reject).unwrap();
    let forced = out["tool_choice"]["name"].clone();
    assert_eq!(out["tool_choice"]["type"], json!("tool"));
    let answer_tool = out["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| tool["name"] == forced)
        .unwrap()
        .clone();
    assert_eq!(answer_tool["input_schema"], json!({"type": "object"}));
    assert!(has(&report, "response_format", Fidelity::Lossy));
}

#[test]
fn b1_parallel_tool_calls_off_changes_nothing_without_tools_or_with_tools_off() {
    let (out, report) = run(
        &chat_src(user_hi(), json!({"parallel_tool_calls": false})),
        ModelCaps::default(),
        Reject,
    )
    .unwrap();
    assert_eq!(out.get("tool_choice"), None);
    assert!(!has(&report, "parallel_tool_calls", Fidelity::Mapped));
    let tools_off = chat_src(
        user_hi(),
        json!({"tools": [{"type": "function", "function": {"name": "f"}}],
               "tool_choice": "none", "parallel_tool_calls": false}),
    );
    let (out, report) = run(&tools_off, ModelCaps::default(), Reject).unwrap();
    assert_eq!(out.get("tools"), None);
    assert_eq!(out.get("tool_choice"), None);
    assert!(!has(&report, "parallel_tool_calls", Fidelity::Mapped));
}

fn reply_cx<'a>(bridge: &'a BridgeCx<'a>, ids: &'a IdRestore) -> ReplyCx<'a> {
    ReplyCx {
        bridge,
        ids,
        created: 1_700_000_000,
        reasoning_requested: true,
        json_answer: JsonAnswer::default(),
    }
}

fn messages_reply(content: Value, stop: &str) -> messages::Response {
    parse(json!({
        "id": "msg_1", "type": "message", "role": "assistant", "model": "claude-x",
        "content": content, "stop_reason": stop, "stop_sequence": null,
        "usage": {"input_tokens": 10, "output_tokens": 20}
    }))
}

#[test]
fn b1_redacted_thinking_reply_is_a_redacted_block_and_an_empty_signature_is_dropped() {
    let table = EffortTable::default();
    let bridge = cx(&table, ModelCaps::default(), Reject);
    let ids = IdRestore::default();
    let dst = messages_reply(
        json!([
            {"type": "thinking", "thinking": "t", "signature": ""},
            {"type": "redacted_thinking", "data": "QUJD"},
            {"type": "text", "text": "ok"}
        ]),
        "end_turn",
    );
    let (resp, _) = b1::response(dst, &reply_cx(&bridge, &ids), JsonAnswer::default()).unwrap();
    let message = &to_json(&resp)["choices"][0]["message"];
    assert_eq!(message["content"], json!("ok"));
    assert_eq!(
        message["thinking_blocks"],
        json!([{"type": "redacted_thinking", "data": "QUJD"}])
    );
}

#[test]
fn b1_json_answer_turns_only_the_answer_tool_call_into_text() {
    let table = EffortTable::default();
    let bridge = cx(&table, ModelCaps::default(), Reject);
    let ids = IdRestore::default();
    let src = chat_src(
        user_hi(),
        json!({"response_format": {"type": "json_schema", "json_schema": {"name": "answer", "schema": {"type": "object"}}}}),
    );
    let (sent, _) = b1::request(&src, &bridge).unwrap();
    let answer_tool = sent
        .tool_choice
        .as_ref()
        .and_then(|choice| choice.name.clone())
        .unwrap();
    let answer = JsonAnswer::of(&src, &sent);
    let hit = messages_reply(
        json!([
            {"type": "text", "text": "here: "},
            {"type": "tool_use", "id": "toolu_1", "name": answer_tool, "input": {"a": 1}}
        ]),
        "end_turn",
    );
    let (resp, report) = b1::response(hit, &reply_cx(&bridge, &ids), answer).unwrap();
    let choice = &to_json(&resp)["choices"][0];
    assert_eq!(choice["message"]["content"], json!(r#"here: {"a":1}"#));
    assert_eq!(choice["message"].get("tool_calls"), None);
    assert_eq!(choice["finish_reason"], json!("stop"));
    assert!(has(&report, "response_format", Fidelity::Lossy));
    let miss = messages_reply(json!([{"type": "text", "text": "plain"}]), "end_turn");
    let (resp, report) = b1::response(miss, &reply_cx(&bridge, &ids), answer).unwrap();
    assert_eq!(
        to_json(&resp)["choices"][0]["message"]["content"],
        json!("plain")
    );
    assert!(!has(&report, "response_format", Fidelity::Lossy));
}
