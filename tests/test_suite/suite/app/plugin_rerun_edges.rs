//! The wire shape a request body proves, for the shapes only Anthropic Messages writes.

use litellm_app::plugins::rerun::{Shape, proven_shape};
use serde_json::json;

#[test]
fn tools_with_an_input_schema_prove_a_messages_request() {
    let request = json!({ "model": "claude", "messages": [{ "role": "user", "content": "hi" }],
        "tools": [{ "name": "calc", "input_schema": { "type": "object" } }] });
    assert_eq!(proven_shape(&request), Some(Shape::Messages));
}

#[test]
fn a_tool_use_or_tool_result_block_proves_a_messages_request() {
    for block in ["tool_use", "tool_result"] {
        let request = json!({ "model": "claude", "messages": [
            { "role": "user", "content": "hi" },
            { "role": "assistant", "content": [{ "type": "text", "text": "x" }, { "type": block }] },
        ] });
        assert_eq!(proven_shape(&request), Some(Shape::Messages), "{block}");
    }
}

#[test]
fn plain_text_turns_and_content_blocks_of_text_prove_no_shape() {
    let request = json!({ "model": "m", "messages": [
        { "role": "user", "content": [{ "type": "text", "text": "hi" }] },
        { "role": "assistant", "content": "hello" },
    ], "tools": [{ "name": "calc" }] });
    assert_eq!(proven_shape(&request), None);
    assert_eq!(proven_shape(&json!({ "model": "m", "input": "hi" })), None);
}

#[test]
fn a_function_tool_proves_a_chat_request_before_any_messages_hint() {
    let request = json!({ "model": "m", "system": "rules",
        "messages": [{ "role": "user", "content": "hi" }],
        "tools": [{ "type": "function", "function": { "name": "calc" } }] });
    assert_eq!(proven_shape(&request), Some(Shape::Chat));
}
