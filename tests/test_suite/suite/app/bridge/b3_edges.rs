//! Messages → Chat (B3) edges: system and user blocks of every kind, documents, tool results,
//! assistant history, tools, tool choice and adaptive thinking.

use litellm_app::bridge::{
    BridgeCx, BridgeError, EffortTable, Fidelity, LossyReport, ModelCaps, b3,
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
    b3::request(src, cx).map(|(out, report)| (to_json(&out), report))
}

fn run(
    src: &messages::Request,
    caps: ModelCaps,
    policy: UnsupportedPolicy,
) -> Result<(Value, LossyReport), BridgeError> {
    let table = EffortTable::default();
    run_cx(src, &cx(&table, caps, policy))
}

fn file_caps() -> ModelCaps {
    ModelCaps {
        file_input: true,
        ..ModelCaps::default()
    }
}

fn png() -> Value {
    json!({"type": "base64", "media_type": "image/png", "data": "QUJD"})
}

#[test]
fn b3_system_blocks_other_than_text_follow_the_policy() {
    let src = msgs_src(
        user_blocks(json!("hi")),
        json!({"system": [{"type": "text", "text": "rules"}, {"type": "image", "source": png()}]}),
    );
    assert_eq!(
        run(&src, ModelCaps::default(), Reject).err(),
        Some(unsupported("image"))
    );
    let (out, report) = run(&src, ModelCaps::default(), Drop).unwrap();
    assert_eq!(
        out["messages"][0],
        json!({"role": "system", "content": [{"type": "text", "text": "rules"}]})
    );
    assert!(has(&report, "image", Fidelity::Unsupported));
}

#[test]
fn b3_user_images_become_image_urls_and_unsourced_images_follow_the_policy() {
    let src = msgs_src(
        user_blocks(json!([
            {"type": "text", "text": "look"},
            {"type": "image", "source": {"type": "url", "url": "https://example.com/a.png"}},
            {"type": "image", "source": png()}
        ])),
        json!({}),
    );
    let (out, _) = run(&src, ModelCaps::default(), Reject).unwrap();
    assert_eq!(
        out["messages"][0]["content"],
        json!([
            {"type": "text", "text": "look"},
            {"type": "image_url", "image_url": "https://example.com/a.png"},
            {"type": "image_url", "image_url": "data:image/png;base64,QUJD"}
        ])
    );
    let file_image = msgs_src(
        user_blocks(json!([
            {"type": "text", "text": "look"},
            {"type": "image", "source": {"type": "file", "file_id": "file-1"}}
        ])),
        json!({}),
    );
    assert_eq!(
        run(&file_image, ModelCaps::default(), Reject).err(),
        Some(unsupported("image.source"))
    );
    let (out, _) = run(&file_image, ModelCaps::default(), Drop).unwrap();
    assert_eq!(
        out["messages"][0]["content"],
        json!([{"type": "text", "text": "look"}])
    );
}

#[test]
fn b3_user_blocks_without_a_chat_form_are_named_by_kind() {
    for (block, field) in [
        (
            json!({"type": "tool_use", "id": "toolu_1", "name": "f", "input": {}}),
            "tool_use",
        ),
        (
            json!({"type": "thinking", "thinking": "t", "signature": "s"}),
            "thinking",
        ),
        (
            json!({"type": "redacted_thinking", "data": "QUJD"}),
            "redacted_thinking",
        ),
        (json!({"type": "hologram", "data": 1}), "content.hologram"),
    ] {
        let src = msgs_src(
            user_blocks(json!([{"type": "text", "text": "x"}, block])),
            json!({}),
        );
        assert_eq!(
            run(&src, ModelCaps::default(), Reject).err(),
            Some(unsupported(field)),
            "{field}"
        );
        let (_, report) = run(&src, ModelCaps::default(), Drop).unwrap();
        assert!(has(&report, field, Fidelity::Unsupported), "{field}");
    }
}

#[test]
fn b3_search_results_become_text_with_title_source_and_text_blocks_only() {
    let src = msgs_src(
        user_blocks(json!([
            {"type": "search_result", "source": "https://s.example", "title": "T",
             "content": "body", "citations": {"enabled": true}},
            {"type": "search_result", "source": "https://u.example", "title": "U",
             "content": [{"type": "text", "text": "a"}, {"type": "image", "source": png()}]}
        ])),
        json!({}),
    );
    let (out, report) = run(&src, ModelCaps::default(), Reject).unwrap();
    assert_eq!(
        out["messages"][0]["content"],
        json!([
            {"type": "text", "text": "T (https://s.example)\nbody"},
            {"type": "text", "text": "U (https://u.example)\na"}
        ])
    );
    assert!(has(&report, "search_result", Fidelity::Lossy));
    assert!(has(&report, "citations", Fidelity::Lossy));
}

#[test]
fn b3_documents_map_by_source_and_drop_citations_and_context() {
    let table = EffortTable::default();
    let src = msgs_src(
        user_blocks(json!([
            {"type": "document", "source": {"type": "base64", "media_type": "application/pdf", "data": "JVBE"},
             "title": "a.pdf", "citations": {"enabled": true}, "context": "background"},
            {"type": "document", "source": {"type": "text", "media_type": "text/plain", "data": "plain words"}},
            {"type": "document", "source": {"type": "file", "file_id": "file-1"}, "title": "b.pdf"}
        ])),
        json!({}),
    );
    let family = BridgeCx {
        same_provider_family: true,
        ..cx(&table, file_caps(), Reject)
    };
    let (out, report) = run_cx(&src, &family).unwrap();
    assert_eq!(
        out["messages"][0]["content"],
        json!([
            {"type": "file", "file": {"file_data": "data:application/pdf;base64,JVBE", "filename": "a.pdf"}},
            {"type": "text", "text": "plain words"},
            {"type": "file", "file": {"file_id": "file-1", "filename": "b.pdf"}}
        ])
    );
    for field in ["citations", "document.context", "document"] {
        assert!(has(&report, field, Fidelity::Lossy), "{field}: {report:?}");
    }
}

#[test]
fn b3_roles_other_than_user_and_assistant_follow_the_policy() {
    let src = msgs_src(
        json!([{"role": "user", "content": "hi"}, {"role": "system", "content": "late"}]),
        json!({}),
    );
    assert_eq!(
        run(&src, ModelCaps::default(), Reject).err(),
        Some(unsupported("messages.role"))
    );
    let (out, _) = run(&src, ModelCaps::default(), Drop).unwrap();
    assert_eq!(out["messages"].as_array().unwrap().len(), 1);
}

fn tool_exchange(result: Value) -> Value {
    json!([
        {"role": "user", "content": "hi"},
        {"role": "assistant", "content": [
            {"type": "tool_use", "id": "toolu_1", "name": "f", "input": {}, "cache_control": {"type": "ephemeral"}}
        ]},
        {"role": "user", "content": [result]}
    ])
}

#[test]
fn b3_tool_results_without_content_and_with_error_flags_are_lossy_tool_messages() {
    let src = msgs_src(
        tool_exchange(json!({"type": "tool_result", "tool_use_id": "toolu_1",
            "is_error": true, "cache_control": {"type": "ephemeral"}})),
        json!({}),
    );
    let (out, report) = run(&src, ModelCaps::default(), Reject).unwrap();
    assert_eq!(
        out["messages"][2],
        json!({"role": "tool", "content": "", "tool_call_id": "toolu_1"})
    );
    for field in ["tool_result.is_error", "cache_control"] {
        assert!(has(&report, field, Fidelity::Lossy), "{field}");
    }
    let with_document = msgs_src(
        tool_exchange(
            json!({"type": "tool_result", "tool_use_id": "toolu_1", "content": [
                {"type": "text", "text": "r"},
                {"type": "document", "source": {"type": "base64", "media_type": "application/pdf", "data": "JVBE"}}
            ]}),
        ),
        json!({}),
    );
    assert_eq!(
        run(&with_document, ModelCaps::default(), Reject).err(),
        Some(unsupported("document"))
    );
    let (out, _) = run(&with_document, ModelCaps::default(), Drop).unwrap();
    assert_eq!(
        out["messages"][2]["content"],
        json!([{"type": "text", "text": "r"}])
    );
}

#[test]
fn b3_assistant_redacted_thinking_replays_to_the_same_family_and_media_follow_the_policy() {
    let table = EffortTable::default();
    let src = msgs_src(
        json!([
            {"role": "user", "content": "hi"},
            {"role": "assistant", "content": [
                {"type": "redacted_thinking", "data": "QUJD"},
                {"type": "text", "text": "ok"}
            ]}
        ]),
        json!({}),
    );
    let family = BridgeCx {
        same_provider_family: true,
        ..cx(&table, ModelCaps::default(), Reject)
    };
    let (out, report) = run_cx(&src, &family).unwrap();
    assert_eq!(
        out["messages"][1]["thinking_blocks"],
        json!([{"type": "redacted_thinking", "data": "QUJD"}])
    );
    assert!(has(&report, "thinking", Fidelity::Mapped));
    let image = msgs_src(
        json!([
            {"role": "user", "content": "hi"},
            {"role": "assistant", "content": [{"type": "text", "text": "ok"}, {"type": "image", "source": png()}]}
        ]),
        json!({}),
    );
    assert_eq!(
        run(&image, ModelCaps::default(), Reject).err(),
        Some(unsupported("image"))
    );
    let tool_use = msgs_src(
        tool_exchange(json!({"type": "tool_result", "tool_use_id": "toolu_1", "content": "r"})),
        json!({}),
    );
    let (_, report) = run(&tool_use, ModelCaps::default(), Reject).unwrap();
    assert!(has(&report, "cache_control", Fidelity::Lossy));
}

#[test]
fn b3_tool_strict_flag_must_be_a_boolean() {
    let strict = msgs_src(
        user_blocks(json!("hi")),
        json!({"tools": [{"name": "f", "input_schema": {"type": "object"}, "strict": true}]}),
    );
    let (out, _) = run(&strict, ModelCaps::default(), Reject).unwrap();
    assert_eq!(out["tools"][0]["function"]["strict"], json!(true));
    let wrong = msgs_src(
        user_blocks(json!("hi")),
        json!({"tools": [{"name": "f", "input_schema": {"type": "object"}, "strict": "yes"}]}),
    );
    assert_eq!(
        run(&wrong, ModelCaps::default(), Reject).err(),
        Some(BridgeError::Malformed {
            field: "tools.strict".to_owned()
        })
    );
}

#[test]
fn b3_named_tool_choice_maps_and_a_nameless_tool_choice_follows_the_policy() {
    let tools = json!([{"name": "f", "input_schema": {"type": "object"}}]);
    let named = msgs_src(
        user_blocks(json!("hi")),
        json!({"tools": tools, "tool_choice": {"type": "tool", "name": "f"}}),
    );
    let (out, report) = run(&named, ModelCaps::default(), Reject).unwrap();
    assert_eq!(
        out["tool_choice"],
        json!({"type": "function", "function": {"name": "f"}})
    );
    assert!(has(&report, "tool_choice", Fidelity::Mapped));
    let nameless = msgs_src(
        user_blocks(json!("hi")),
        json!({"tools": tools, "tool_choice": {"type": "tool"}}),
    );
    assert_eq!(
        run(&nameless, ModelCaps::default(), Reject).err(),
        Some(unsupported("tool_choice"))
    );
    let (out, _) = run(&nameless, ModelCaps::default(), Drop).unwrap();
    assert_eq!(out.get("tool_choice"), None);
}

#[test]
fn b3_adaptive_thinking_is_the_medium_tier_on_a_reasoning_model() {
    let reasoning = ModelCaps {
        reasoning: true,
        ..ModelCaps::default()
    };
    let src = msgs_src(
        user_blocks(json!("hi")),
        json!({"thinking": {"type": "adaptive"}}),
    );
    let (out, report) = run(&src, reasoning, Reject).unwrap();
    assert_eq!(out["reasoning_effort"], json!("medium"));
    assert!(has(&report, "thinking", Fidelity::Mapped));
    assert_eq!(
        run(&src, ModelCaps::default(), Reject).err(),
        Some(unsupported("thinking"))
    );
}
