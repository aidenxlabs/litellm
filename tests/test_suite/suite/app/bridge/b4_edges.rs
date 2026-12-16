//! Messages → Responses (B4) edges: system blocks, user and tool-result blocks of every kind,
//! documents by source, custom tools and every tool choice.

use litellm_app::bridge::{
    BridgeCx, BridgeError, EffortTable, Fidelity, LossyReport, ModelCaps, b4,
};
use litellm_domain::router::policy::UnsupportedPolicy::{self, Drop, Reject};
use litellm_protocol::messages;
use serde_json::{Value, json};

use super::{cx, has, json as to_json, parse, unsupported};

fn msgs_src(messages: Value, extra: Value) -> messages::Request {
    let mut body = json!({"model": "group", "max_tokens": 256, "messages": messages});
    body.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    parse(body)
}

fn user_blocks(blocks: Value) -> Value {
    json!([{"role": "user", "content": blocks}])
}

fn run_cx(src: &messages::Request, cx: &BridgeCx<'_>) -> Result<(Value, LossyReport), BridgeError> {
    b4::request(src, cx).map(|(out, report)| (to_json(&out), report))
}

fn run(
    src: &messages::Request,
    policy: UnsupportedPolicy,
) -> Result<(Value, LossyReport), BridgeError> {
    let table = EffortTable::default();
    run_cx(src, &cx(&table, ModelCaps::default(), policy))
}

fn png() -> Value {
    json!({"type": "base64", "media_type": "image/png", "data": "QUJD"})
}

#[test]
fn b4_system_blocks_become_a_system_message_and_cache_breakpoints_are_lossy() {
    let src = msgs_src(
        user_blocks(json!("hi")),
        json!({
            "cache_control": {"type": "ephemeral"},
            "system": [{"type": "text", "text": "rules", "cache_control": {"type": "ephemeral"}},
                       {"type": "text", "text": "more"}]
        }),
    );
    let (out, report) = run(&src, Reject).unwrap();
    assert_eq!(
        out["input"][0],
        json!({"type": "message", "role": "system", "content": [
            {"type": "input_text", "text": "rules"},
            {"type": "input_text", "text": "more"}
        ]})
    );
    assert!(has(&report, "cache_control", Fidelity::Lossy));
}

#[test]
fn b4_assistant_text_content_is_output_text_and_other_roles_follow_the_policy() {
    let src = msgs_src(
        json!([
            {"role": "user", "content": "hi"},
            {"role": "assistant", "content": "hello"},
            {"role": "system", "content": "late"}
        ]),
        json!({}),
    );
    assert_eq!(run(&src, Reject).err(), Some(unsupported("messages.role")));
    let (out, report) = run(&src, Drop).unwrap();
    assert_eq!(
        out["input"][1],
        json!({"type": "message", "role": "assistant", "content": [
            {"type": "output_text", "text": "hello", "annotations": []}
        ]})
    );
    assert_eq!(out["input"].as_array().unwrap().len(), 2);
    assert!(has(&report, "messages.role", Fidelity::Unsupported));
}

#[test]
fn b4_user_images_map_by_source() {
    let table = EffortTable::default();
    let src = msgs_src(
        user_blocks(json!([
            {"type": "image", "source": png(), "cache_control": {"type": "ephemeral"}},
            {"type": "image", "source": {"type": "url", "url": "https://example.com/a.png"}},
            {"type": "image", "source": {"type": "file", "file_id": "file-1"}}
        ])),
        json!({}),
    );
    let family = BridgeCx {
        same_provider_family: true,
        ..cx(&table, ModelCaps::default(), Reject)
    };
    let (out, report) = run_cx(&src, &family).unwrap();
    assert_eq!(
        out["input"][0]["content"],
        json!([
            {"type": "input_image", "image_url": "data:image/png;base64,QUJD", "detail": "auto"},
            {"type": "input_image", "image_url": "https://example.com/a.png", "detail": "auto"},
            {"type": "input_image", "file_id": "file-1", "detail": "auto"}
        ])
    );
    assert!(has(&report, "cache_control", Fidelity::Lossy));
    assert_eq!(run(&src, Reject).err(), Some(unsupported("image.file_id")));
    let text_source = msgs_src(
        user_blocks(json!([
            {"type": "text", "text": "x"},
            {"type": "image", "source": {"type": "text", "media_type": "text/plain", "data": "no"}}
        ])),
        json!({}),
    );
    assert_eq!(
        run(&text_source, Reject).err(),
        Some(unsupported("image.source"))
    );
    let (out, _) = run(&text_source, Drop).unwrap();
    assert_eq!(
        out["input"][0]["content"],
        json!([{"type": "input_text", "text": "x"}])
    );
}

#[test]
fn b4_search_results_become_input_text_and_other_user_blocks_follow_the_policy() {
    let src = msgs_src(
        user_blocks(json!([
            {"type": "search_result", "source": "https://s.example", "title": "T", "content": "body",
             "cache_control": {"type": "ephemeral"}}
        ])),
        json!({}),
    );
    let (out, report) = run(&src, Reject).unwrap();
    assert_eq!(
        out["input"][0]["content"],
        json!([{"type": "input_text", "text": "T (https://s.example)\nbody"}])
    );
    assert!(has(&report, "search_result", Fidelity::Lossy));
    let tool_use = msgs_src(
        user_blocks(json!([
            {"type": "text", "text": "x"},
            {"type": "tool_use", "id": "toolu_1", "name": "f", "input": {}}
        ])),
        json!({}),
    );
    assert_eq!(run(&tool_use, Reject).err(), Some(unsupported("tool_use")));
    let (_, report) = run(&tool_use, Drop).unwrap();
    assert!(has(&report, "tool_use", Fidelity::Unsupported));
}

#[test]
fn b4_documents_map_by_source_and_keep_their_title_as_filename() {
    let src = msgs_src(
        user_blocks(json!([
            {"type": "document", "source": {"type": "base64", "media_type": "application/pdf", "data": "JVBE"},
             "title": "a.pdf", "citations": {"enabled": true}, "context": "background"},
            {"type": "document", "source": {"type": "url", "url": "https://example.com/b.pdf"}},
            {"type": "document", "source": {"type": "text", "media_type": "text/plain", "data": "plain words"}}
        ])),
        json!({}),
    );
    let (out, report) = run(&src, Reject).unwrap();
    assert_eq!(
        out["input"][0]["content"],
        json!([
            {"type": "input_file", "file_data": "data:application/pdf;base64,JVBE", "filename": "a.pdf"},
            {"type": "input_file", "file_url": "https://example.com/b.pdf"},
            {"type": "input_text", "text": "plain words"}
        ])
    );
    for field in ["citations", "document.context", "document"] {
        assert!(has(&report, field, Fidelity::Lossy), "{field}: {report:?}");
    }
    let inline = msgs_src(
        user_blocks(json!([
            {"type": "text", "text": "x"},
            {"type": "document", "source": {"type": "content", "content": "inline"}}
        ])),
        json!({}),
    );
    assert_eq!(run(&inline, Reject).err(), Some(unsupported("document")));
    let (out, _) = run(&inline, Drop).unwrap();
    assert_eq!(
        out["input"][0]["content"],
        json!([{"type": "input_text", "text": "x"}])
    );
}

fn tool_exchange(result: Value) -> Value {
    json!([
        {"role": "user", "content": "hi"},
        {"role": "assistant", "content": [{"type": "tool_use", "id": "toolu_1", "name": "f", "input": {}}]},
        {"role": "user", "content": [result]}
    ])
}

#[test]
fn b4_tool_results_map_text_and_images_and_report_errors_and_other_blocks() {
    let empty = msgs_src(
        tool_exchange(json!({"type": "tool_result", "tool_use_id": "toolu_1", "is_error": true})),
        json!({}),
    );
    let (out, report) = run(&empty, Reject).unwrap();
    assert_eq!(
        out["input"][2],
        json!({"type": "function_call_output", "call_id": "toolu_1", "output": ""})
    );
    assert!(has(&report, "tool_result.is_error", Fidelity::Lossy));
    let blocks = msgs_src(
        tool_exchange(
            json!({"type": "tool_result", "tool_use_id": "toolu_1", "content": [
                {"type": "text", "text": "r", "cache_control": {"type": "ephemeral"}},
                {"type": "image", "source": png()}
            ]}),
        ),
        json!({}),
    );
    let (out, _) = run(&blocks, Reject).unwrap();
    assert_eq!(
        out["input"][2]["output"],
        json!([
            {"type": "input_text", "text": "r"},
            {"type": "input_image", "image_url": "data:image/png;base64,QUJD", "detail": "auto"}
        ])
    );
    let document = msgs_src(
        tool_exchange(
            json!({"type": "tool_result", "tool_use_id": "toolu_1", "content": [
                {"type": "document", "source": {"type": "base64", "media_type": "application/pdf", "data": "JVBE"}}
            ]}),
        ),
        json!({}),
    );
    assert_eq!(run(&document, Reject).err(), Some(unsupported("document")));
    let (out, _) = run(&document, Drop).unwrap();
    assert_eq!(out["input"][2]["output"], json!([]));
}

#[test]
fn b4_assistant_media_blocks_follow_the_policy() {
    let src = msgs_src(
        json!([
            {"role": "user", "content": "hi"},
            {"role": "assistant", "content": [{"type": "text", "text": "ok"}, {"type": "image", "source": png()}]}
        ]),
        json!({}),
    );
    assert_eq!(run(&src, Reject).err(), Some(unsupported("image")));
    let (out, report) = run(&src, Drop).unwrap();
    assert_eq!(
        out["input"][1]["content"],
        json!([{"type": "output_text", "text": "ok", "annotations": []}])
    );
    assert!(has(&report, "image", Fidelity::Unsupported));
}

#[test]
fn b4_custom_tools_become_function_tools() {
    let src = msgs_src(
        user_blocks(json!("hi")),
        json!({"tools": [
            {"name": "f", "description": "does f", "input_schema": {"type": "object"}, "strict": true},
            {"type": "custom", "name": "g", "input_schema": {"type": "object"}}
        ]}),
    );
    let (out, _) = run(&src, Reject).unwrap();
    assert_eq!(
        out["tools"],
        json!([
            {"type": "function", "name": "f", "description": "does f",
             "parameters": {"type": "object"}, "strict": true},
            {"type": "function", "name": "g", "parameters": {"type": "object"}}
        ])
    );
}

#[test]
fn b4_tool_choices_map_and_parallel_use_off_is_carried() {
    let tools = json!([{"name": "f", "input_schema": {"type": "object"}}]);
    let choose = |choice: Value| {
        msgs_src(
            user_blocks(json!("hi")),
            json!({"tools": tools, "tool_choice": choice}),
        )
    };
    for (choice, expected) in [
        (json!({"type": "auto"}), json!("auto")),
        (json!({"type": "none"}), json!("none")),
        (json!({"type": "any"}), json!("required")),
        (
            json!({"type": "tool", "name": "f"}),
            json!({"type": "function", "name": "f"}),
        ),
    ] {
        let (out, _) = run(&choose(choice.clone()), Reject).unwrap();
        assert_eq!(out["tool_choice"], expected, "{choice}");
    }
    let (out, report) = run(
        &choose(json!({"type": "auto", "disable_parallel_tool_use": true})),
        Reject,
    )
    .unwrap();
    assert_eq!(out["parallel_tool_calls"], json!(false));
    assert!(has(&report, "disable_parallel_tool_use", Fidelity::Mapped));
    let nameless = choose(json!({"type": "tool"}));
    assert_eq!(
        run(&nameless, Reject).err(),
        Some(unsupported("tool_choice"))
    );
    let (out, _) = run(&nameless, Drop).unwrap();
    assert_eq!(out.get("tool_choice"), None);
}
