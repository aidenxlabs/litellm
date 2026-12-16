//! Responses → Messages (B6) edges: system and late system messages, unknown roles and items,
//! every user and assistant part kind, function tools, tool choice modes and text options.

use litellm_app::bridge::{
    BridgeCx, BridgeError, EffortTable, Fidelity, LossyReport, ModelCaps, b6,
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
    b6::request(src, cx).map(|(out, report)| (to_json(&out), report))
}

fn run(
    src: &responses::Request,
    caps: ModelCaps,
    policy: UnsupportedPolicy,
) -> Result<(Value, LossyReport), BridgeError> {
    let table = EffortTable::default();
    run_cx(src, &cx(&table, caps, policy))
}

fn user_parts(parts: Value) -> responses::Request {
    resp_src(json!({"input": [{"type": "message", "role": "user", "content": parts}]}))
}

fn media_caps() -> ModelCaps {
    ModelCaps {
        image_url_source: true,
        file_input: true,
        ..ModelCaps::default()
    }
}

fn malformed(field: &str) -> Option<BridgeError> {
    Some(BridgeError::Malformed {
        field: field.to_owned(),
    })
}

#[test]
fn b6_metadata_is_lossy_and_a_request_without_input_has_no_turn_to_send() {
    let (_, report) = run(
        &resp_src(json!({"input": "hi", "metadata": {"k": "v"}})),
        ModelCaps::default(),
        Reject,
    )
    .unwrap();
    assert!(has(&report, "metadata", Fidelity::Lossy));
    assert_eq!(
        run(
            &resp_src(json!({"instructions": "x"})),
            ModelCaps::default(),
            Reject
        )
        .err(),
        malformed("messages")
    );
}

#[test]
fn b6_system_parts_other_than_input_text_follow_the_policy_and_late_system_text_is_kept() {
    let src = resp_src(json!({"input": [
        {"type": "message", "role": "system", "content": [
            {"type": "input_text", "text": "rules"},
            {"type": "input_image", "image_url": "https://example.com/a.png"}
        ]},
        {"type": "message", "role": "user", "content": "hi"},
        {"type": "message", "role": "developer", "content": "later rule"},
        {"type": "message", "role": "user", "content": "again"}
    ]}));
    assert_eq!(
        run(&src, ModelCaps::default(), Reject).err(),
        Some(unsupported("input_image"))
    );
    let (out, report) = run(&src, ModelCaps::default(), Drop).unwrap();
    assert_eq!(out["system"], json!([{"type": "text", "text": "rules"}]));
    assert!(out["messages"].to_string().contains("later rule"));
    assert!(has(&report, "input_image", Fidelity::Unsupported));
}

#[test]
fn b6_unknown_roles_and_items_follow_the_policy() {
    for (item, field) in [
        (
            json!({"type": "message", "role": "critic", "content": "x"}),
            "input.role",
        ),
        (
            json!({"type": "web_search_call", "id": "ws_1", "status": "completed"}),
            "input.web_search_call",
        ),
    ] {
        let src = resp_src(json!({"input": [
            {"type": "message", "role": "user", "content": "hi"},
            item
        ]}));
        assert_eq!(
            run(&src, ModelCaps::default(), Reject).err(),
            Some(unsupported(field)),
            "{field}"
        );
        let (out, report) = run(&src, ModelCaps::default(), Drop).unwrap();
        assert_eq!(out["messages"].as_array().unwrap().len(), 1, "{field}");
        assert!(has(&report, field, Fidelity::Unsupported), "{field}");
    }
}

#[test]
fn b6_function_output_parts_become_tool_result_blocks() {
    let src = resp_src(json!({"input": [
        {"type": "message", "role": "user", "content": "hi"},
        {"type": "function_call", "call_id": "c1", "name": "f", "arguments": "{}"},
        {"type": "function_call_output", "call_id": "c1", "output": [{"type": "input_text", "text": "r"}]}
    ]}));
    let (out, _) = run(&src, ModelCaps::default(), Reject).unwrap();
    let block = &out["messages"][2]["content"][0];
    assert_eq!(block["type"], json!("tool_result"));
    assert_eq!(block["tool_use_id"], json!("c1"));
    assert_eq!(block["content"], json!([{"type": "text", "text": "r"}]));
}

#[test]
fn b6_assistant_string_content_and_refusals_become_text_blocks() {
    let src = resp_src(json!({"input": [
        {"type": "message", "role": "user", "content": "hi"},
        {"type": "message", "role": "assistant", "content": "plain"},
        {"type": "message", "role": "user", "content": "and?"},
        {"type": "message", "role": "assistant", "content": [{"type": "refusal", "refusal": "no more"}]},
        {"type": "message", "role": "user", "content": "why"}
    ]}));
    let (out, report) = run(&src, ModelCaps::default(), Reject).unwrap();
    assert_eq!(
        out["messages"][1]["content"],
        json!([{"type": "text", "text": "plain"}])
    );
    assert_eq!(
        out["messages"][3]["content"],
        json!([{"type": "text", "text": "no more"}])
    );
    assert!(has(&report, "refusal", Fidelity::Lossy));
    let input_text = resp_src(json!({"input": [
        {"type": "message", "role": "user", "content": "hi"},
        {"type": "message", "role": "assistant", "content": [{"type": "input_text", "text": "odd"}]}
    ]}));
    assert_eq!(
        run(&input_text, ModelCaps::default(), Reject).err(),
        Some(unsupported("input_text"))
    );
}

#[test]
fn b6_user_images_map_by_source_and_need_exactly_one() {
    let src = user_parts(json!([
        {"type": "input_text", "text": "look"},
        {"type": "input_image", "image_url": "https://example.com/a.png", "detail": "high"}
    ]));
    let (out, report) = run(&src, media_caps(), Reject).unwrap();
    assert_eq!(
        out["messages"][0]["content"][1],
        json!({"type": "image", "source": {"type": "url", "url": "https://example.com/a.png"}})
    );
    assert!(has(&report, "input_image.detail", Fidelity::Lossy));
    let by_file = user_parts(json!([
        {"type": "input_text", "text": "look"},
        {"type": "input_image", "file_id": "file-1"}
    ]));
    assert_eq!(
        run(&by_file, media_caps(), Reject).err(),
        Some(unsupported("input_image.file_id"))
    );
    let (out, _) = run(&by_file, media_caps(), Drop).unwrap();
    assert_eq!(
        out["messages"][0]["content"],
        json!([{"type": "text", "text": "look"}])
    );
    let both = user_parts(json!([
        {"type": "input_image", "image_url": "https://example.com/a.png", "file_id": "file-1"}
    ]));
    assert_eq!(
        run(&both, media_caps(), Reject).err(),
        malformed("input_image")
    );
}

#[test]
fn b6_user_files_map_by_source_and_need_file_input() {
    let src = user_parts(json!([
        {"type": "input_file", "file_data": "data:application/pdf;base64,JVBE", "filename": "a.pdf"},
        {"type": "input_file", "file_url": "https://example.com/b.pdf"}
    ]));
    let (out, _) = run(&src, media_caps(), Reject).unwrap();
    assert_eq!(
        out["messages"][0]["content"],
        json!([
            {"type": "document", "source": {"type": "base64", "media_type": "application/pdf", "data": "JVBE"}, "title": "a.pdf"},
            {"type": "document", "source": {"type": "url", "url": "https://example.com/b.pdf"}}
        ])
    );
    assert_eq!(
        run(&src, ModelCaps::default(), Reject).err(),
        Some(unsupported("input_file"))
    );
    let by_id = user_parts(json!([
        {"type": "input_text", "text": "read"},
        {"type": "input_file", "file_id": "file-1"}
    ]));
    let (out, report) = run(&by_id, media_caps(), Drop).unwrap();
    assert_eq!(
        out["messages"][0]["content"],
        json!([{"type": "text", "text": "read"}])
    );
    assert!(has(&report, "input_file.file_id", Fidelity::Unsupported));
    let sourceless = user_parts(json!([{"type": "input_file", "filename": "a.pdf"}]));
    assert_eq!(
        run(&sourceless, media_caps(), Reject).err(),
        malformed("input_file")
    );
    let output_text = user_parts(json!([
        {"type": "input_text", "text": "x"},
        {"type": "output_text", "text": "echo"}
    ]));
    assert_eq!(
        run(&output_text, media_caps(), Reject).err(),
        Some(unsupported("output_text"))
    );
}

#[test]
fn b6_function_tools_become_custom_tools_and_need_a_name() {
    let src = resp_src(json!({"input": "hi", "tools": [
        {"type": "function", "name": "f", "description": "does f", "parameters": {"type": "object"}}
    ]}));
    let (out, _) = run(&src, ModelCaps::default(), Reject).unwrap();
    assert_eq!(
        out["tools"],
        json!([{"name": "f", "description": "does f", "input_schema": {"type": "object"}}])
    );
    let nameless = resp_src(json!({"input": "hi", "tools": [{"type": "function"}]}));
    assert_eq!(
        run(&nameless, ModelCaps::default(), Reject).err(),
        malformed("tools.name")
    );
}

#[test]
fn b6_tool_choice_modes_and_functions_map_to_messages_choices() {
    let tools = json!([{"type": "function", "name": "f", "parameters": {"type": "object"}}]);
    let choose =
        |choice: Value| resp_src(json!({"input": "hi", "tools": tools, "tool_choice": choice}));
    let (out, _) = run(&choose(json!("required")), ModelCaps::default(), Reject).unwrap();
    assert_eq!(out["tool_choice"], json!({"type": "any"}));
    let (out, _) = run(&choose(json!("auto")), ModelCaps::default(), Reject).unwrap();
    assert_eq!(out["tool_choice"], json!({"type": "auto"}));
    let (out, _) = run(&choose(json!("none")), ModelCaps::default(), Reject).unwrap();
    assert_eq!(out.get("tools"), None);
    assert_eq!(out.get("tool_choice"), None);
    let (out, _) = run(
        &choose(json!({"type": "function", "name": "f"})),
        ModelCaps::default(),
        Reject,
    )
    .unwrap();
    assert_eq!(out["tool_choice"], json!({"type": "tool", "name": "f"}));
    let serial = resp_src(json!({"input": "hi", "tools": tools, "parallel_tool_calls": false}));
    let (out, report) = run(&serial, ModelCaps::default(), Reject).unwrap();
    assert_eq!(
        out["tool_choice"],
        json!({"type": "auto", "disable_parallel_tool_use": true})
    );
    assert!(has(&report, "parallel_tool_calls", Fidelity::Mapped));
}

#[test]
fn b6_text_verbosity_is_lossy_and_json_object_follows_the_policy() {
    let (out, report) = run(
        &resp_src(json!({"input": "hi", "text": {"verbosity": "low"}})),
        ModelCaps::default(),
        Reject,
    )
    .unwrap();
    assert_eq!(out.get("output_config"), None);
    assert!(has(&report, "text.verbosity", Fidelity::Lossy));
    let (out, _) = run(
        &resp_src(json!({"input": "hi", "text": {"format": {"type": "text"}}})),
        ModelCaps::default(),
        Reject,
    )
    .unwrap();
    assert_eq!(out.get("output_config"), None);
    let json_object = resp_src(json!({"input": "hi", "text": {"format": {"type": "json_object"}}}));
    assert_eq!(
        run(&json_object, ModelCaps::default(), Reject).err(),
        Some(unsupported("text.format"))
    );
    let (out, report) = run(&json_object, ModelCaps::default(), Drop).unwrap();
    assert_eq!(out.get("output_config"), None);
    assert!(has(&report, "text.format", Fidelity::Unsupported));
}
