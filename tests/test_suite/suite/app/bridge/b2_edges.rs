//! Chat → Responses (B2) edges: message parts of every kind, assistant history, tools and tool
//! choice, and response formats the target cannot express.

use litellm_app::bridge::{
    BridgeCx, BridgeError, EffortTable, Fidelity, LossyReport, ModelCaps, b2,
};
use litellm_domain::router::policy::UnsupportedPolicy::{self, Drop, Reject};
use litellm_protocol::chat;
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

fn run_cx(src: &chat::Request, cx: &BridgeCx<'_>) -> Result<(Value, LossyReport), BridgeError> {
    b2::request(src, cx).map(|(out, report)| (to_json(&out), report))
}

fn run(
    src: &chat::Request,
    policy: UnsupportedPolicy,
) -> Result<(Value, LossyReport), BridgeError> {
    let table = EffortTable::default();
    run_cx(src, &cx(&table, ModelCaps::default(), policy))
}

#[test]
fn b2_message_name_is_lossy_and_null_user_content_is_an_empty_message() {
    let src = chat_src(
        json!([
            {"role": "user", "content": "hi", "name": "bob"},
            {"role": "user", "content": null}
        ]),
        json!({}),
    );
    let (out, report) = run(&src, Reject).unwrap();
    assert!(has(&report, "messages.name", Fidelity::Lossy));
    assert_eq!(
        out["input"][1],
        json!({"type": "message", "role": "user", "content": []})
    );
}

#[test]
fn b2_unknown_roles_follow_the_policy() {
    let src = chat_src(
        json!([{"role": "user", "content": "hi"}, {"role": "function", "content": "legacy"}]),
        json!({}),
    );
    assert_eq!(run(&src, Reject).err(), Some(unsupported("messages.role")));
    let (out, report) = run(&src, Drop).unwrap();
    assert_eq!(out["input"].as_array().unwrap().len(), 1);
    assert!(has(&report, "messages.role", Fidelity::Unsupported));
}

#[test]
fn b2_user_parts_map_to_input_text_image_and_file() {
    let src = chat_src(
        json!([{"role": "user", "content": [
            {"type": "text", "text": "look", "cache_control": {"type": "ephemeral"}},
            {"type": "image_url", "image_url": "https://example.com/a.png"},
            {"type": "file", "file": {"file_data": "data:application/pdf;base64,JVBE", "filename": "a.pdf"}}
        ]}]),
        json!({}),
    );
    let (out, report) = run(&src, Reject).unwrap();
    assert_eq!(
        out["input"][0]["content"],
        json!([
            {"type": "input_text", "text": "look"},
            {"type": "input_image", "image_url": "https://example.com/a.png", "detail": "auto"},
            {"type": "input_file", "file_data": "data:application/pdf;base64,JVBE", "filename": "a.pdf"}
        ])
    );
    assert!(has(&report, "cache_control", Fidelity::Lossy));
    assert!(has(&report, "file", Fidelity::Mapped));
}

#[test]
fn b2_file_ids_replay_only_to_the_same_family_and_a_file_needs_a_source() {
    let table = EffortTable::default();
    let src = chat_src(
        json!([{"role": "user", "content": [
            {"type": "text", "text": "read"},
            {"type": "file", "file": {"file_id": "file-1"}}
        ]}]),
        json!({}),
    );
    assert_eq!(run(&src, Reject).err(), Some(unsupported("file.file_id")));
    let (out, report) = run(&src, Drop).unwrap();
    assert_eq!(
        out["input"][0]["content"],
        json!([{"type": "input_text", "text": "read"}])
    );
    assert!(has(&report, "file.file_id", Fidelity::Unsupported));
    let family = BridgeCx {
        same_provider_family: true,
        ..cx(&table, ModelCaps::default(), Reject)
    };
    let (out, _) = run_cx(&src, &family).unwrap();
    assert_eq!(
        out["input"][0]["content"][1],
        json!({"type": "input_file", "file_id": "file-1"})
    );
    let sourceless = chat_src(
        json!([{"role": "user", "content": [{"type": "file", "file": {"filename": "a.pdf"}}]}]),
        json!({}),
    );
    assert_eq!(
        run(&sourceless, Reject).err(),
        Some(BridgeError::Malformed {
            field: "file".to_owned()
        })
    );
}

#[test]
fn b2_user_parts_without_a_responses_form_are_named_by_kind() {
    for (part, field) in [
        (
            json!({"type": "video_url", "video_url": "https://example.com/v.mp4"}),
            "video_url",
        ),
        (
            json!({"type": "input_audio", "input_audio": {"data": "UklG", "format": "wav"}}),
            "input_audio",
        ),
        (
            json!({"type": "document", "source": {"type": "base64", "media_type": "application/pdf", "data": "JVBE"}}),
            "document",
        ),
        (json!({"type": "refusal", "refusal": "no"}), "refusal"),
        (json!({"type": "hologram", "data": 1}), "content.hologram"),
    ] {
        let src = chat_src(
            json!([{"role": "user", "content": [{"type": "text", "text": "x"}, part]}]),
            json!({}),
        );
        assert_eq!(run(&src, Reject).err(), Some(unsupported(field)), "{field}");
        let (_, report) = run(&src, Drop).unwrap();
        assert!(has(&report, field, Fidelity::Unsupported), "{field}");
    }
}

#[test]
fn b2_assistant_reasoning_history_is_lossy_and_parts_become_output_text_and_refusal() {
    let src = chat_src(
        json!([
            {"role": "user", "content": "hi"},
            {"role": "assistant", "reasoning_content": "because",
             "thinking_blocks": [{"type": "thinking", "thinking": "t", "signature": "c2ln"}],
             "content": [
                {"type": "text", "text": "partly"},
                {"type": "refusal", "refusal": "no more"}
            ]}
        ]),
        json!({}),
    );
    let (out, report) = run(&src, Reject).unwrap();
    assert_eq!(
        out["input"][1],
        json!({"type": "message", "role": "assistant", "content": [
            {"type": "output_text", "text": "partly", "annotations": []},
            {"type": "refusal", "refusal": "no more"}
        ]})
    );
    assert!(has(&report, "thinking_blocks", Fidelity::Lossy));
    assert!(has(&report, "reasoning_content", Fidelity::Lossy));
    assert!(!out.to_string().contains("because"));
}

#[test]
fn b2_assistant_media_parts_and_non_function_calls_follow_the_policy() {
    let image = chat_src(
        json!([
            {"role": "user", "content": "hi"},
            {"role": "assistant", "content": [
                {"type": "text", "text": "ok"},
                {"type": "image_url", "image_url": "https://example.com/a.png"}
            ]}
        ]),
        json!({}),
    );
    assert_eq!(run(&image, Reject).err(), Some(unsupported("image_url")));
    let (out, _) = run(&image, Drop).unwrap();
    assert_eq!(
        out["input"][1]["content"],
        json!([{"type": "output_text", "text": "ok", "annotations": []}])
    );
    let custom_call = chat_src(
        json!([
            {"role": "user", "content": "hi"},
            {"role": "assistant", "content": "", "tool_calls": [
                {"id": "call_1", "type": "custom", "function": {"name": "f", "arguments": "{}"}}
            ]}
        ]),
        json!({}),
    );
    assert_eq!(
        run(&custom_call, Reject).err(),
        Some(unsupported("tool_calls"))
    );
    let (out, report) = run(&custom_call, Drop).unwrap();
    assert_eq!(
        out["input"].as_array().unwrap().len(),
        1,
        "empty text and the dropped call leave no item: {out}"
    );
    assert!(has(&report, "tool_calls", Fidelity::Unsupported));
}

#[test]
fn b2_tool_outputs_with_parts_or_no_content_become_function_call_outputs() {
    let with_result = |result: Value| {
        chat_src(
            json!([
                {"role": "user", "content": "hi"},
                {"role": "assistant", "content": null, "tool_calls": [
                    {"id": "call_1", "type": "function", "function": {"name": "f", "arguments": "{}"}}
                ]},
                result
            ]),
            json!({}),
        )
    };
    let (out, _) = run(
        &with_result(json!({"role": "tool", "tool_call_id": "call_1", "content": [{"type": "text", "text": "r"}]})),
        Reject,
    )
    .unwrap();
    assert_eq!(
        out["input"][2],
        json!({"type": "function_call_output", "call_id": "call_1",
               "output": [{"type": "input_text", "text": "r"}]})
    );
    let (out, _) = run(
        &with_result(json!({"role": "tool", "tool_call_id": "call_1", "content": null})),
        Reject,
    )
    .unwrap();
    assert_eq!(
        out["input"][2],
        json!({"type": "function_call_output", "call_id": "call_1", "output": ""})
    );
}

#[test]
fn b2_function_tools_are_flattened_and_other_tools_follow_the_policy() {
    let src = chat_src(
        user_hi(),
        json!({"tools": [
            {"type": "function", "function": {"name": "f", "description": "does f",
                "parameters": {"type": "object"}, "strict": true}},
            {"type": "web_search_preview"}
        ]}),
    );
    assert_eq!(
        run(&src, Reject).err(),
        Some(unsupported("tools.web_search_preview"))
    );
    let (out, report) = run(&src, Drop).unwrap();
    assert_eq!(
        out["tools"],
        json!([{"type": "function", "name": "f", "description": "does f",
                "parameters": {"type": "object"}, "strict": true}])
    );
    assert!(has(&report, "tools", Fidelity::Mapped));
    let missing = chat_src(user_hi(), json!({"tools": [{"type": "function"}]}));
    assert_eq!(
        run(&missing, Reject).err(),
        Some(BridgeError::Malformed {
            field: "tools.function".to_owned()
        })
    );
}

#[test]
fn b2_tool_choice_modes_and_named_functions_map_and_others_follow_the_policy() {
    let tools = json!([{"type": "function", "function": {"name": "f"}}]);
    for mode in ["auto", "none", "required"] {
        let (out, _) = run(
            &chat_src(user_hi(), json!({"tools": tools, "tool_choice": mode})),
            Reject,
        )
        .unwrap();
        assert_eq!(out["tool_choice"], json!(mode));
    }
    let named = chat_src(
        user_hi(),
        json!({"tools": tools, "tool_choice": {"type": "function", "function": {"name": "f"}}}),
    );
    let (out, report) = run(&named, Reject).unwrap();
    assert_eq!(out["tool_choice"], json!({"type": "function", "name": "f"}));
    assert!(has(&report, "tool_choice", Fidelity::Mapped));
    for choice in [
        json!("sometimes"),
        json!({"type": "custom", "function": {"name": "f"}}),
    ] {
        let src = chat_src(user_hi(), json!({"tools": tools, "tool_choice": choice}));
        assert_eq!(run(&src, Reject).err(), Some(unsupported("tool_choice")));
        let (out, _) = run(&src, Drop).unwrap();
        assert_eq!(out.get("tool_choice"), None);
    }
}

#[test]
fn b2_schema_format_keeps_its_description_and_a_schema_less_one_has_no_schema() {
    let described = chat_src(
        user_hi(),
        json!({"response_format": {"type": "json_schema", "json_schema": {
            "name": "answer", "description": "the answer", "strict": true}}}),
    );
    let (out, _) = run(&described, Reject).unwrap();
    assert_eq!(
        out["text"],
        json!({"format": {"type": "json_schema", "name": "answer",
                          "description": "the answer", "strict": true}})
    );
    let schema_less = chat_src(
        user_hi(),
        json!({"response_format": {"type": "json_schema"}}),
    );
    assert_eq!(
        run(&schema_less, Reject).err(),
        Some(unsupported("response_format"))
    );
    let (out, report) = run(&schema_less, Drop).unwrap();
    assert_eq!(out.get("text"), None);
    assert!(has(&report, "response_format", Fidelity::Unsupported));
}
