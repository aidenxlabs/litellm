//! Responses → Chat (B5) edges: absent input, message phase and empty content, unknown items,
//! function call grouping and outputs, every part kind, tool choice and text formats.

use litellm_app::bridge::{
    BridgeCx, BridgeError, EffortTable, Fidelity, LossyReport, ModelCaps, b5,
};
use litellm_domain::router::policy::UnsupportedPolicy::{self, Drop, Reject};
use litellm_protocol::responses;
use serde_json::{Value, json};

use super::{cx, has, json as to_json, parse, unsupported};

fn resp_src(body: Value) -> responses::Request {
    let mut base = json!({"model": "group"});
    base.as_object_mut()
        .unwrap()
        .extend(body.as_object().unwrap().clone());
    parse(base)
}

fn run_cx(
    src: &responses::Request,
    cx: &BridgeCx<'_>,
) -> Result<(Value, LossyReport), BridgeError> {
    b5::request(src, cx).map(|(out, report)| (to_json(&out), report))
}

fn run(
    src: &responses::Request,
    policy: UnsupportedPolicy,
) -> Result<(Value, LossyReport), BridgeError> {
    let table = EffortTable::default();
    run_cx(src, &cx(&table, ModelCaps::default(), policy))
}

fn user_parts(parts: Value) -> responses::Request {
    resp_src(json!({"input": [{"type": "message", "role": "user", "content": parts}]}))
}

#[test]
fn b5_request_without_input_carries_only_the_instructions() {
    let (out, report) = run(&resp_src(json!({"instructions": "be brief"})), Reject).unwrap();
    assert_eq!(
        out["messages"],
        json!([{"role": "system", "content": "be brief"}])
    );
    assert!(has(&report, "instructions", Fidelity::Mapped));
}

#[test]
fn b5_message_phase_is_lossy_and_a_message_without_content_is_empty() {
    let src = resp_src(json!({"input": [
        {"type": "message", "role": "user", "content": "hi", "phase": "commentary"},
        {"type": "message", "role": "user"}
    ]}));
    let (out, report) = run(&src, Reject).unwrap();
    assert!(has(&report, "phase", Fidelity::Lossy));
    assert_eq!(out["messages"][1], json!({"role": "user", "content": []}));
}

#[test]
fn b5_unknown_input_items_follow_the_policy() {
    let src = resp_src(json!({"input": [
        {"type": "message", "role": "user", "content": "hi"},
        {"type": "web_search_call", "id": "ws_1", "status": "completed"}
    ]}));
    assert_eq!(
        run(&src, Reject).err(),
        Some(unsupported("input.web_search_call"))
    );
    let (out, report) = run(&src, Drop).unwrap();
    assert_eq!(out["messages"].as_array().unwrap().len(), 1);
    assert!(has(&report, "input.web_search_call", Fidelity::Unsupported));
}

#[test]
fn b5_function_calls_join_the_assistant_turn_before_them_and_part_outputs_map() {
    let src = resp_src(json!({"input": [
        {"type": "message", "role": "user", "content": "hi"},
        {"type": "message", "role": "assistant", "content": "calling"},
        {"type": "function_call", "call_id": "c1", "name": "f", "arguments": "{}"},
        {"type": "function_call", "call_id": "c2", "name": "g", "arguments": "{}"},
        {"type": "function_call_output", "call_id": "c1", "output": [{"type": "input_text", "text": "r1"}]},
        {"type": "function_call_output", "call_id": "c2", "output": "r2"}
    ]}));
    let (out, _) = run(&src, Reject).unwrap();
    let assistant = &out["messages"][1];
    assert_eq!(assistant["content"], json!("calling"));
    let ids: Vec<&str> = assistant["tool_calls"]
        .as_array()
        .unwrap()
        .iter()
        .map(|call| call["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["c1", "c2"]);
    assert_eq!(
        out["messages"][2],
        json!({"role": "tool", "content": [{"type": "text", "text": "r1"}], "tool_call_id": "c1"})
    );
    assert_eq!(out["messages"][3]["content"], json!("r2"));
}

#[test]
fn b5_user_text_image_and_inline_file_parts_map_to_chat_parts() {
    let src = user_parts(json!([
        {"type": "input_text", "text": "look"},
        {"type": "input_image", "image_url": "https://example.com/a.png", "detail": "high"},
        {"type": "input_file", "file_data": "data:application/pdf;base64,JVBE", "filename": "a.pdf"}
    ]));
    let (out, _) = run(&src, Reject).unwrap();
    assert_eq!(
        out["messages"][0]["content"],
        json!([
            {"type": "text", "text": "look"},
            {"type": "image_url", "image_url": {"url": "https://example.com/a.png", "detail": "high"}},
            {"type": "file", "file": {"file_data": "data:application/pdf;base64,JVBE", "filename": "a.pdf"}}
        ])
    );
}

#[test]
fn b5_parts_without_a_chat_form_are_named_by_kind() {
    for (part, field) in [
        (
            json!({"type": "input_file", "file_url": "https://example.com/a.pdf"}),
            "input_file",
        ),
        (
            json!({"type": "input_image", "file_id": "file-1"}),
            "input_image",
        ),
        (
            json!({"type": "output_text", "text": "echo"}),
            "output_text",
        ),
        (json!({"type": "refusal", "refusal": "no"}), "refusal"),
        (
            json!({"type": "input_audio", "input_audio": {"data": "UklG"}}),
            "content.input_audio",
        ),
    ] {
        let src = user_parts(json!([{"type": "input_text", "text": "x"}, part]));
        assert_eq!(run(&src, Reject).err(), Some(unsupported(field)), "{field}");
        let (out, report) = run(&src, Drop).unwrap();
        assert_eq!(
            out["messages"][0]["content"],
            json!([{"type": "text", "text": "x"}]),
            "{field}"
        );
        assert!(has(&report, field, Fidelity::Unsupported), "{field}");
    }
}

#[test]
fn b5_assistant_refusal_parts_are_kept_and_input_text_follows_the_policy() {
    let src = resp_src(json!({"input": [
        {"type": "message", "role": "user", "content": "hi"},
        {"type": "message", "role": "assistant", "content": [
            {"type": "output_text", "text": "partly"},
            {"type": "refusal", "refusal": "no more"}
        ]}
    ]}));
    let (out, _) = run(&src, Reject).unwrap();
    assert_eq!(
        out["messages"][1]["content"],
        json!([{"type": "text", "text": "partly"}, {"type": "refusal", "refusal": "no more"}])
    );
    let input_text = resp_src(json!({"input": [
        {"type": "message", "role": "user", "content": "hi"},
        {"type": "message", "role": "assistant", "content": [{"type": "input_text", "text": "odd"}]}
    ]}));
    assert_eq!(
        run(&input_text, Reject).err(),
        Some(unsupported("input_text"))
    );
}

#[test]
fn b5_tool_choice_modes_and_functions_map_and_others_follow_the_policy() {
    let tools = json!([{"type": "function", "name": "f", "parameters": {"type": "object"}}]);
    let choose =
        |choice: Value| resp_src(json!({"input": "hi", "tools": tools, "tool_choice": choice}));
    let (out, _) = run(&choose(json!("required")), Reject).unwrap();
    assert_eq!(out["tool_choice"], json!("required"));
    let (out, report) = run(&choose(json!({"type": "function", "name": "f"})), Reject).unwrap();
    assert_eq!(
        out["tool_choice"],
        json!({"type": "function", "function": {"name": "f"}})
    );
    assert!(has(&report, "tool_choice", Fidelity::Mapped));
    let other = choose(json!({"type": "file_search"}));
    assert_eq!(run(&other, Reject).err(), Some(unsupported("tool_choice")));
    let (out, _) = run(&other, Drop).unwrap();
    assert_eq!(out.get("tool_choice"), None);
}

#[test]
fn b5_text_and_json_object_formats_map_and_a_nameless_schema_follows_the_policy() {
    let format = |format: Value| resp_src(json!({"input": "hi", "text": {"format": format}}));
    let (out, _) = run(&format(json!({"type": "text"})), Reject).unwrap();
    assert_eq!(out["response_format"], json!({"type": "text"}));
    let (out, _) = run(&format(json!({"type": "json_object"})), Reject).unwrap();
    assert_eq!(out["response_format"], json!({"type": "json_object"}));
    let nameless = format(json!({"type": "json_schema", "schema": {"type": "object"}}));
    assert_eq!(
        run(&nameless, Reject).err(),
        Some(unsupported("text.format"))
    );
    let (out, report) = run(&nameless, Drop).unwrap();
    assert_eq!(out.get("response_format"), None);
    assert!(has(&report, "text.format", Fidelity::Unsupported));
}
