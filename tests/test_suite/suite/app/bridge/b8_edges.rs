//! generateContent (B8) edges: labels, system parts, call ids, roles, tools and their schemas,
//! tool config, response formats, thinking settings, and refusals in both response directions.

use litellm_app::bridge::b7::IdRestore;
use litellm_app::bridge::{BridgeError, EffortTable, Fidelity, LossyReport, ModelCaps, b8};
use litellm_domain::router::policy::UnsupportedPolicy::{self, Drop, Reject};
use litellm_protocol::{chat, generate_content as gc};
use serde_json::{Value, json};

use super::recorded_b6_b9::{collect, feed, with_cx};
use super::{cx, has, json as to_json, parse, unsupported};

fn gcr(body: Value) -> gc::Request {
    parse(body)
}

fn with_text(extra: Value) -> gc::Request {
    let mut body = json!({"contents": [{"role": "user", "parts": [{"text": "hi"}]}]});
    body.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    parse(body)
}

fn to_chat(
    src: &gc::Request,
    caps: ModelCaps,
    policy: UnsupportedPolicy,
) -> Result<(Value, LossyReport), BridgeError> {
    let table = EffortTable::default();
    b8::to_chat(src, false, &cx(&table, caps, policy)).map(|(out, report)| (to_json(&out), report))
}

fn malformed(field: &str) -> Option<BridgeError> {
    Some(BridgeError::Malformed {
        field: field.to_owned(),
    })
}

fn reasoning() -> ModelCaps {
    ModelCaps {
        reasoning: true,
        ..ModelCaps::default()
    }
}

#[test]
fn b8_labels_are_lossy() {
    let (out, report) = to_chat(
        &with_text(json!({"labels": {"team": "a"}})),
        ModelCaps::default(),
        Reject,
    )
    .unwrap();
    assert!(has(&report, "labels", Fidelity::Lossy));
    assert!(!out.to_string().contains("team"));
}

#[test]
fn b8_system_parts_other_than_text_follow_the_policy() {
    let src = with_text(json!({"systemInstruction": {"parts": [
        {"text": "rules"},
        {"inlineData": {"mimeType": "image/png", "data": "QUJD"}}
    ]}}));
    assert_eq!(
        to_chat(&src, ModelCaps::default(), Reject).err(),
        Some(unsupported("systemInstruction.parts"))
    );
    let (out, _) = to_chat(&src, ModelCaps::default(), Drop).unwrap();
    assert_eq!(
        out["messages"][0],
        json!({"role": "system", "content": "rules"})
    );
}

#[test]
fn b8_calls_with_ids_pair_by_id_and_generated_ids_skip_taken_ones() {
    let src = gcr(json!({"contents": [
        {"role": "user", "parts": [{"text": "go"}]},
        {"role": "model", "parts": [
            {"functionCall": {"id": "call_0", "name": "a", "args": {}}},
            {"functionCall": {"name": "b", "args": {"x": 1}}}
        ]},
        {"role": "user", "parts": [
            {"functionResponse": {"id": "call_0", "name": "a", "response": null}},
            {"functionResponse": {"name": "b", "response": {"ok": true}}}
        ]}
    ]}));
    let (out, _) = to_chat(&src, ModelCaps::default(), Reject).unwrap();
    let calls = &out["messages"][1]["tool_calls"];
    assert_eq!(calls[0]["id"], json!("call_0"));
    assert_eq!(calls[1]["id"], json!("call_1"));
    assert_eq!(out["messages"][2]["tool_call_id"], json!("call_0"));
    assert_eq!(out["messages"][2]["content"], json!("{}"));
    assert_eq!(out["messages"][3]["tool_call_id"], json!("call_1"));
    assert_eq!(out["messages"][3]["content"], json!(r#"{"ok":true}"#));
}

#[test]
fn b8_unknown_content_roles_follow_the_policy_and_mixed_parts_are_malformed() {
    let src = gcr(json!({"contents": [
        {"role": "user", "parts": [{"text": "hi"}]},
        {"role": "system", "parts": [{"text": "late"}]}
    ]}));
    assert_eq!(
        to_chat(&src, ModelCaps::default(), Reject).err(),
        Some(unsupported("contents.role"))
    );
    let (out, _) = to_chat(&src, ModelCaps::default(), Drop).unwrap();
    assert_eq!(out["messages"], json!([{"role": "user", "content": "hi"}]));
    let mixed = gcr(json!({"contents": [{"role": "user", "parts": [
        {"text": "hi", "inlineData": {"mimeType": "image/png", "data": "QUJD"}}
    ]}]}));
    assert_eq!(
        to_chat(&mixed, ModelCaps::default(), Reject).err(),
        malformed("contents.parts")
    );
}

#[test]
fn b8_declaration_schemas_prefer_json_schema_and_lower_openapi_types_in_arrays() {
    let src = with_text(json!({"tools": [{"functionDeclarations": [
        {"name": "a", "parametersJsonSchema": {"type": "object", "properties": {}}},
        {"name": "b"},
        {"name": "c", "parameters": {"type": "OBJECT",
            "properties": {"x": {"type": "ARRAY", "items": {"type": "STRING"}}},
            "required": ["x"]}}
    ]}]}));
    let (out, _) = to_chat(&src, ModelCaps::default(), Reject).unwrap();
    let tools = &out["tools"];
    assert_eq!(
        tools[0]["function"]["parameters"],
        json!({"type": "object", "properties": {}})
    );
    assert_eq!(tools[1]["function"].get("parameters"), None);
    assert_eq!(
        tools[2]["function"]["parameters"],
        json!({"type": "object", "properties": {"x": {"type": "array", "items": {"type": "string"}}}, "required": ["x"]})
    );
}

fn with_tools(config: Value) -> gc::Request {
    with_text(json!({
        "tools": [{"functionDeclarations": [{"name": "f"}, {"name": "g"}]}],
        "toolConfig": config
    }))
}

#[test]
fn b8_tool_config_narrows_tools_and_forces_a_single_allowed_name() {
    let (out, _) = to_chat(&with_tools(json!({})), ModelCaps::default(), Reject).unwrap();
    assert_eq!(out.get("tool_choice"), None);
    assert_eq!(out["tools"].as_array().unwrap().len(), 2);
    let forced = with_tools(
        json!({"functionCallingConfig": {"mode": "ANY", "allowedFunctionNames": ["g"]}}),
    );
    let (out, _) = to_chat(&forced, ModelCaps::default(), Reject).unwrap();
    assert_eq!(out["tools"].as_array().unwrap().len(), 1);
    assert_eq!(out["tools"][0]["function"]["name"], json!("g"));
    assert_eq!(
        out["tool_choice"],
        json!({"type": "function", "function": {"name": "g"}})
    );
    assert_eq!(
        to_chat(
            &with_tools(json!({"functionCallingConfig": {"allowedFunctionNames": ["zzz"]}})),
            ModelCaps::default(),
            Reject
        )
        .err(),
        malformed("toolConfig.functionCallingConfig.allowedFunctionNames")
    );
}

#[test]
fn b8_validated_mode_is_lossy_auto_and_unknown_modes_are_malformed() {
    let (out, report) = to_chat(
        &with_tools(json!({"functionCallingConfig": {"mode": "VALIDATED"}})),
        ModelCaps::default(),
        Reject,
    )
    .unwrap();
    assert_eq!(out["tool_choice"], json!("auto"));
    assert!(has(
        &report,
        "toolConfig.functionCallingConfig",
        Fidelity::Lossy
    ));
    assert_eq!(
        to_chat(
            &with_tools(json!({"functionCallingConfig": {"mode": "SOMETIMES"}})),
            ModelCaps::default(),
            Reject
        )
        .err(),
        malformed("toolConfig.functionCallingConfig")
    );
}

#[test]
fn b8_response_json_schema_maps_and_schema_or_mime_type_alone_follow_the_policy() {
    let (out, _) = to_chat(
        &with_text(json!({"generationConfig": {
            "responseMimeType": "application/json",
            "responseJsonSchema": {"type": "object"}
        }})),
        ModelCaps::default(),
        Reject,
    )
    .unwrap();
    assert_eq!(
        out["response_format"],
        json!({"type": "json_schema", "json_schema": {"name": "response", "schema": {"type": "object"}}})
    );
    for (config, field) in [
        (
            json!({"responseSchema": {"type": "OBJECT"}}),
            "generationConfig.responseSchema",
        ),
        (
            json!({"responseMimeType": "text/x.enum"}),
            "generationConfig.responseMimeType",
        ),
    ] {
        let src = with_text(json!({"generationConfig": config}));
        assert_eq!(
            to_chat(&src, ModelCaps::default(), Reject).err(),
            Some(unsupported(field))
        );
        let (out, report) = to_chat(&src, ModelCaps::default(), Drop).unwrap();
        assert_eq!(out.get("response_format"), None);
        assert!(has(&report, field, Fidelity::Unsupported));
    }
}

#[test]
fn b8_penalties_must_be_numbers() {
    for (key, field) in [
        ("presencePenalty", "generationConfig.presencePenalty"),
        ("frequency_penalty", "generationConfig.frequencyPenalty"),
    ] {
        let mut config = serde_json::Map::new();
        config.insert(key.to_owned(), json!("high"));
        let src = with_text(json!({"generationConfig": config}));
        assert_eq!(
            to_chat(&src, ModelCaps::default(), Reject).err(),
            malformed(field)
        );
    }
}

#[test]
fn b8_thinking_budget_and_level_together_are_malformed() {
    let src = with_text(json!({"generationConfig": {
        "thinkingConfig": {"thinkingBudget": 1024, "thinkingLevel": "LOW"}
    }}));
    assert_eq!(
        to_chat(&src, reasoning(), Reject).err(),
        malformed("generationConfig.thinkingConfig")
    );
}

#[test]
fn b8_dynamic_budget_is_the_medium_tier_and_thinking_level_is_an_effort() {
    let table = EffortTable::default();
    let dynamic =
        with_text(json!({"generationConfig": {"thinkingConfig": {"thinkingBudget": -1}}}));
    let (out, _) = to_chat(&dynamic, reasoning(), Reject).unwrap();
    assert_eq!(out["reasoning_effort"], json!("medium"));
    let (msgs, _) = b8::to_messages(&dynamic, false, &cx(&table, reasoning(), Reject)).unwrap();
    assert_eq!(to_json(&msgs)["thinking"]["budget_tokens"], json!(2048));
    let level =
        with_text(json!({"generationConfig": {"thinkingConfig": {"thinkingLevel": "LOW"}}}));
    let (out, report) = to_chat(&level, reasoning(), Reject).unwrap();
    assert_eq!(out["reasoning_effort"], json!("low"));
    assert!(has(
        &report,
        "generationConfig.thinkingConfig.thinkingLevel",
        Fidelity::Mapped
    ));
}

fn chat_reply(message: Value, finish: &str) -> chat::Response {
    parse(json!({
        "id": "chatcmpl-9", "object": "chat.completion", "created": 1, "model": "m",
        "choices": [{"index": 0, "message": message, "finish_reason": finish}],
        "usage": {"prompt_tokens": 3, "completion_tokens": 2, "total_tokens": 5}
    }))
}

#[test]
fn b8_unknown_finish_is_other_and_refusal_is_text_reported_lossy() {
    let ids = IdRestore::default();
    let dst = chat_reply(
        json!({"role": "assistant", "content": null, "refusal": "I cannot"}),
        "weird",
    );
    let (resp, report) = with_cx(Reject, &ids, |cx| b8::from_chat(dst, cx)).unwrap();
    let candidate = &to_json(&resp)["candidates"][0];
    assert_eq!(candidate["finishReason"], json!("OTHER"));
    assert_eq!(candidate["content"]["parts"], json!([{"text": "I cannot"}]));
    assert!(has(&report, "refusal", Fidelity::Lossy));
    assert!(has(&report, "finish_reason", Fidelity::Lossy));
}

#[tokio::test]
async fn b8_streamed_refusal_is_text_reported_lossy() {
    let ids = IdRestore::default();
    let chunks = vec![
        json!({"id": "c", "object": "chat.completion.chunk", "created": 1, "model": "m",
            "choices": [{"index": 0, "delta": {"role": "assistant", "refusal": "no"}, "finish_reason": null}]}),
        json!({"id": "c", "object": "chat.completion.chunk", "created": 1, "model": "m",
            "choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}]}),
    ];
    let out = with_cx(Reject, &ids, |cx| {
        collect(b8::stream_from_chat(feed::<chat::Chunk>(chunks), cx))
    })
    .await;
    assert!(out.fault.is_none());
    let text = serde_json::to_string(&out.events).unwrap();
    assert!(text.contains(r#"{"text":"no"}"#), "{text}");
    assert!(has(&out.report.unwrap(), "refusal", Fidelity::Lossy));
}
