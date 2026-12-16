//! The members of the chat endpoint that need no upstream (design §8.18.3, §8.3 D46): which bridges
//! it serves, the output-cap parameter it keeps, how chunks stand for the commit point, the
//! prefill a continuation extends, and the mock answer with tool calls.

use litellm_app::bridge::Bridge;
use litellm_app::inference::{CallEndpoint, ChatEndpoint};
use litellm_domain::controls::MockControls;
use litellm_domain::router::commit::EventKind;
use litellm_protocol::chat;
use serde_json::{Value, json};

fn request(body: Value) -> chat::Request {
    serde_json::from_value(body).unwrap()
}

fn chunk(body: Value) -> chat::Chunk {
    serde_json::from_value(body).unwrap()
}

#[test]
fn chat_serves_the_messages_and_responses_bridges_only() {
    assert!(ChatEndpoint::serves_bridge(Bridge::B1));
    assert!(ChatEndpoint::serves_bridge(Bridge::B2));
    assert!(!ChatEndpoint::serves_bridge(Bridge::B3));
    assert!(!ChatEndpoint::serves_bridge(Bridge::B7a));
}

#[test]
fn a_request_capped_by_max_completion_tokens_keeps_that_parameter_alone() {
    let mut req = request(json!({
        "model": "m",
        "messages": [{"role": "user", "content": "hi"}],
        "max_completion_tokens": 40
    }));
    let param = ChatEndpoint::output_cap_param(&req);
    assert_eq!(param, "max_completion_tokens");
    ChatEndpoint::set_output_cap(&mut req, 25, param);
    assert_eq!(req.max_completion_tokens, Some(25));
    assert_eq!(
        req.max_tokens, None,
        "a parameter the client did not use is not added"
    );
    ChatEndpoint::top_extra(&mut req)
        .expect("a chat request has a top-level extra map")
        .insert("vendor_flag".to_owned(), json!(true));
    assert_eq!(req.extra.get("vendor_flag"), Some(&json!(true)));
}

#[test]
fn a_chunk_without_choices_is_usage_when_it_carries_usage_and_meta_otherwise() {
    let bare = chunk(json!({"id": "c1", "object": "chat.completion.chunk", "choices": []}));
    assert_eq!(ChatEndpoint::kind(&bare), EventKind::Meta);
    let usage = chunk(json!({
        "id": "c1",
        "choices": [],
        "usage": {"prompt_tokens": 1, "completion_tokens": 2, "total_tokens": 3}
    }));
    assert_eq!(ChatEndpoint::kind(&usage), EventKind::Usage);
}

#[test]
fn a_named_tool_choice_constrains_the_output() {
    let named = request(json!({
        "model": "m",
        "messages": [{"role": "user", "content": "hi"}],
        "tool_choice": {"type": "function", "function": {"name": "lookup"}}
    }));
    assert!(ChatEndpoint::constrains_output(&named));
    let auto = request(json!({
        "model": "m",
        "messages": [{"role": "user", "content": "hi"}],
        "tool_choice": "auto"
    }));
    assert!(!ChatEndpoint::constrains_output(&auto));
}

#[test]
fn a_trailing_prefix_turn_is_extended_with_the_written_text() {
    let req = request(json!({
        "model": "m",
        "messages": [
            {"role": "user", "content": "greet"},
            {"role": "assistant", "content": "Hello", "prefix": true}
        ]
    }));
    let (next, prefill) = ChatEndpoint::with_prefill(&req, " world").expect("a prefill");
    assert_eq!(prefill, "Hello world");
    assert_eq!(
        next.messages.len(),
        2,
        "the trailing prefix is extended, not repeated"
    );
    let last = next.messages.last().unwrap();
    assert!(matches!(
        last.parsed_content().unwrap(),
        Some(chat::Content::Text(text)) if text == "Hello world"
    ));
}

#[test]
fn a_trailing_prefix_turn_of_content_parts_cannot_be_extended() {
    let req = request(json!({
        "model": "m",
        "messages": [
            {"role": "user", "content": "greet"},
            {"role": "assistant", "prefix": true,
             "content": [{"type": "text", "text": "Hello"}]}
        ]
    }));
    assert!(ChatEndpoint::with_prefill(&req, " world").is_none());
}

#[test]
fn a_mock_with_tool_calls_answers_them_on_the_message() {
    let req = request(json!({"model": "m", "messages": [{"role": "user", "content": "hi"}]}));
    let call = json!({
        "id": "call_1",
        "type": "function",
        "function": {"name": "lookup", "arguments": "{}"}
    });
    let mock = MockControls {
        response: Some("calling".to_owned()),
        tool_calls: Some(vec![call]),
        ..MockControls::default()
    };
    let answer = ChatEndpoint::mock_response(&req, "m", &mock, "chatcmpl_1", 3).unwrap();
    let shown = serde_json::to_value(&answer).unwrap();
    assert_eq!(shown["choices"][0]["message"]["content"], "calling");
    assert_eq!(
        shown["choices"][0]["message"]["tool_calls"][0]["function"]["name"],
        "lookup"
    );
}
