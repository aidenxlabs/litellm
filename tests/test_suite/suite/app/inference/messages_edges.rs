//! The messages endpoint's reading of its own stream and request (design §8.3, D46): event kinds,
//! names and in-band error classes, the text a chunk carries, how a continuation joins a stream
//! and extends a prefill, and the cache marks the declared tools already hold.

use litellm_app::inference::{CallEndpoint, Carried, Join, MessagesEndpoint, Seam};
use litellm_domain::cache::{BreakpointDialect, CachePolicy};
use litellm_domain::router::UpstreamErrorClass;
use litellm_domain::router::commit::EventKind;
use litellm_protocol::messages::{Request, StreamEvent};
use serde_json::{Value, json};

fn event(value: Value) -> StreamEvent {
    serde_json::from_value(value).unwrap()
}

fn request(messages: Value) -> Request {
    serde_json::from_value(json!({
        "model": "claude-sonnet-4-5", "max_tokens": 64, "system": "be brief",
        "metadata": { "user_id": "end-user-7" }, "messages": messages,
    }))
    .unwrap()
}

fn text_delta(text: &str) -> StreamEvent {
    event(json!({
        "type": "content_block_delta", "index": 0,
        "delta": { "type": "text_delta", "text": text },
    }))
}

fn message_start(input_tokens: u64) -> StreamEvent {
    event(json!({
        "type": "message_start",
        "message": {
            "id": "msg_1", "type": "message", "role": "assistant", "model": "claude",
            "content": [], "stop_reason": null,
            "usage": { "input_tokens": input_tokens, "output_tokens": 0 },
        },
    }))
}

fn error_event(kind: &str) -> StreamEvent {
    event(json!({ "type": "error", "error": { "type": kind, "message": "busy" } }))
}

fn join_after(prefill: &str, prompt: u64, output: u64) -> Join {
    Join {
        seam: Seam::new(prefill),
        identity: None,
        prior: Carried {
            prompt,
            output,
            ..Carried::default()
        },
    }
}

fn delta_text(chunk: &StreamEvent) -> Option<String> {
    MessagesEndpoint::answer_text(chunk).map(str::to_owned)
}

#[test]
fn messages_error_events_are_classed_by_their_error_type() {
    for (kind, class) in [
        ("overloaded_error", UpstreamErrorClass::Overloaded),
        ("rate_limit_error", UpstreamErrorClass::RateLimited),
        ("api_error", UpstreamErrorClass::Server),
    ] {
        let chunk = error_event(kind);
        assert_eq!(MessagesEndpoint::kind(&chunk), EventKind::Error, "{kind}");
        assert_eq!(
            MessagesEndpoint::in_band_error_class(&chunk),
            class,
            "{kind}"
        );
        assert_eq!(
            MessagesEndpoint::event_name(&chunk).as_deref(),
            Some("error")
        );
    }
    assert_eq!(
        MessagesEndpoint::in_band_error_class(&text_delta("x")),
        UpstreamErrorClass::Server,
        "a chunk that is not an error is a server failure if it ever is one"
    );
}

#[test]
fn messages_events_are_named_and_kinded_by_their_type() {
    let rows = [
        (message_start(3), "message_start", EventKind::Meta),
        (
            event(json!({ "type": "content_block_start", "index": 0,
                          "content_block": { "type": "text", "text": "" } })),
            "content_block_start",
            EventKind::Meta,
        ),
        (text_delta("hi"), "content_block_delta", EventKind::Content),
        (
            event(json!({ "type": "content_block_stop", "index": 0 })),
            "content_block_stop",
            EventKind::Meta,
        ),
        (
            event(
                json!({ "type": "message_delta", "delta": { "stop_reason": "end_turn" },
                          "usage": { "output_tokens": 2 } }),
            ),
            "message_delta",
            EventKind::Usage,
        ),
        (
            event(json!({ "type": "message_stop" })),
            "message_stop",
            EventKind::Terminal,
        ),
        (event(json!({ "type": "ping" })), "ping", EventKind::Meta),
        (
            event(json!({ "type": "citation_marker", "index": 0 })),
            "citation_marker",
            EventKind::Meta,
        ),
    ];
    for (chunk, name, kind) in rows {
        assert_eq!(
            MessagesEndpoint::event_name(&chunk).as_deref(),
            Some(name),
            "{name}"
        );
        assert_eq!(MessagesEndpoint::kind(&chunk), kind, "{name}");
        assert!(MessagesEndpoint::strip_usage(chunk).is_some(), "{name}");
    }
}

#[test]
fn messages_generated_text_takes_text_tool_json_and_thinking_but_not_signatures() {
    let mut out = String::new();
    for chunk in [
        text_delta("a"),
        event(json!({ "type": "content_block_delta", "index": 1,
                      "delta": { "type": "input_json_delta", "partial_json": "{\"k\"" } })),
        event(json!({ "type": "content_block_delta", "index": 2,
                      "delta": { "type": "thinking_delta", "thinking": "hmm" } })),
        event(json!({ "type": "content_block_delta", "index": 2,
                      "delta": { "type": "signature_delta", "signature": "sig" } })),
        message_start(9),
    ] {
        MessagesEndpoint::generated_text(&chunk, &mut out);
    }
    assert_eq!(out, "a{\"k\"hmm");
    assert_eq!(MessagesEndpoint::observed_input(&message_start(9)), Some(9));
    assert_eq!(MessagesEndpoint::observed_input(&text_delta("a")), None);
}

#[test]
fn messages_request_accessors_read_the_fields_the_client_sent() {
    let mut req = request(json!([
        { "role": "user", "content": "first" },
        { "role": "assistant", "content": "second" },
    ]));
    assert_eq!(MessagesEndpoint::model(&req), "claude-sonnet-4-5");
    assert_eq!(MessagesEndpoint::max_tokens(&req), Some(64));
    assert_eq!(MessagesEndpoint::n(&req), 1);
    assert_eq!(MessagesEndpoint::output_cap_param(&req), "max_tokens");
    assert!(MessagesEndpoint::requested_usage(&req));
    assert_eq!(
        MessagesEndpoint::identities(&req)
            .anthropic_user_id
            .as_deref(),
        Some("end-user-7")
    );
    let prefixes = MessagesEndpoint::prefix_messages(&req);
    assert_eq!(prefixes.len(), 2);
    let first: Value = serde_json::from_slice(&prefixes[0]).unwrap();
    assert_eq!(first, json!({ "role": "user", "content": "first" }));
    assert!(MessagesEndpoint::estimate_text(&req).starts_with("\"be brief\""));
    MessagesEndpoint::inject_usage(&mut req);
    MessagesEndpoint::set_output_cap(&mut req, 32, "max_tokens");
    assert_eq!(req.max_tokens, 32);
    let extra = MessagesEndpoint::top_extra(&mut req).unwrap();
    extra.insert("surprise".to_owned(), json!(1));
    assert_eq!(serde_json::to_value(&req).unwrap()["surprise"], 1);
}

#[test]
fn a_messages_continuation_drops_the_opening_and_the_echoed_prefill_and_adds_prior_usage() {
    let mut join = join_after("Hello", 10, 5);
    assert!(MessagesEndpoint::join(message_start(4), &mut join).is_none());
    let opening = event(json!({ "type": "content_block_start", "index": 0,
                                "content_block": { "type": "text", "text": "" } }));
    assert!(MessagesEndpoint::join(opening, &mut join).is_none());
    assert!(
        MessagesEndpoint::join(text_delta("Hel"), &mut join).is_none(),
        "the start of an echo is held"
    );
    let joined = MessagesEndpoint::join(text_delta("lo world"), &mut join).unwrap();
    assert_eq!(delta_text(&joined).as_deref(), Some(" world"));
    let next = MessagesEndpoint::join(text_delta("!"), &mut join).unwrap();
    assert_eq!(delta_text(&next).as_deref(), Some("!"));

    let tool = event(json!({ "type": "content_block_start", "index": 1,
                             "content_block": { "type": "tool_use", "id": "t", "name": "f", "input": {} } }));
    assert!(MessagesEndpoint::join(tool, &mut join).is_some());
    let json_delta = event(json!({ "type": "content_block_delta", "index": 1,
                                   "delta": { "type": "input_json_delta", "partial_json": "{}" } }));
    assert!(
        MessagesEndpoint::join(json_delta, &mut join).is_some(),
        "a delta that is not text passes as it is"
    );

    let usage = event(
        json!({ "type": "message_delta", "delta": { "stop_reason": "end_turn" },
                              "usage": { "input_tokens": 3, "output_tokens": 7 } }),
    );
    let summed = MessagesEndpoint::join(usage, &mut join).unwrap();
    let summed = serde_json::to_value(summed).unwrap();
    assert_eq!(summed["usage"]["output_tokens"], 12);
    assert_eq!(summed["usage"]["input_tokens"], 13);
    let output_only = event(
        json!({ "type": "message_delta", "delta": { "stop_reason": "end_turn" },
                                    "usage": { "output_tokens": 1 } }),
    );
    let summed = MessagesEndpoint::join(output_only, &mut join).unwrap();
    let summed = serde_json::to_value(summed).unwrap();
    assert_eq!(summed["usage"]["output_tokens"], 6);
    assert!(
        summed["usage"].get("input_tokens").is_none(),
        "an absent input count stays absent"
    );
    assert!(MessagesEndpoint::join(event(json!({ "type": "message_stop" })), &mut join).is_some());
}

#[test]
fn messages_text_ends_at_a_block_stop_a_message_delta_or_the_message_stop() {
    for (chunk, ends) in [
        (
            event(json!({ "type": "content_block_stop", "index": 0 })),
            true,
        ),
        (
            event(json!({ "type": "message_delta", "delta": { "stop_reason": "end_turn" } })),
            true,
        ),
        (event(json!({ "type": "message_stop" })), true),
        (text_delta("x"), false),
        (event(json!({ "type": "ping" })), false),
    ] {
        assert_eq!(MessagesEndpoint::ends_text(&chunk), ends);
    }
    let carried = MessagesEndpoint::text_chunk(None, "held text").unwrap();
    assert_eq!(delta_text(&carried).as_deref(), Some("held text"));
    assert_eq!(MessagesEndpoint::kind(&carried), EventKind::Content);
}

#[test]
fn a_messages_prefill_appends_a_turn_or_extends_a_trailing_assistant_text() {
    let after_user = request(json!([{ "role": "user", "content": "q" }]));
    let (next, prefill) = MessagesEndpoint::with_prefill(&after_user, "Once upon ").unwrap();
    assert_eq!(prefill, "Once upon ");
    assert_eq!(next.messages.len(), 2);
    assert_eq!(next.messages[1].role, "assistant");
    assert_eq!(
        next.messages[1].content.get(),
        "\"Once upon\"",
        "the upstream is given the prefill without trailing whitespace"
    );

    let trailing_text = request(json!([
        { "role": "user", "content": "q" },
        { "role": "assistant", "content": "Once" },
    ]));
    let (next, prefill) = MessagesEndpoint::with_prefill(&trailing_text, " upon").unwrap();
    assert_eq!(prefill, "Once upon");
    assert_eq!(next.messages.len(), 2);
    assert_eq!(next.messages[1].content.get(), "\"Once upon\"");

    let trailing_block = request(json!([
        { "role": "user", "content": "q" },
        { "role": "assistant", "content": [{ "type": "text", "text": "Once" }] },
    ]));
    let (_, prefill) = MessagesEndpoint::with_prefill(&trailing_block, " upon").unwrap();
    assert_eq!(prefill, "Once upon");

    let trailing_blocks = request(json!([
        { "role": "user", "content": "q" },
        { "role": "assistant", "content": [
            { "type": "text", "text": "Once" }, { "type": "text", "text": " more" }] },
    ]));
    assert!(
        MessagesEndpoint::with_prefill(&trailing_blocks, " upon").is_none(),
        "a prefill of several blocks has no one text to extend"
    );
    let unreadable = request(json!([
        { "role": "user", "content": "q" },
        { "role": "assistant", "content": 5 },
    ]));
    assert!(MessagesEndpoint::with_prefill(&unreadable, " upon").is_none());
    assert!(
        MessagesEndpoint::with_prefill(&after_user, "   ").is_none(),
        "nothing but whitespace is no prefill"
    );
}

#[test]
fn messages_tools_that_hold_every_cache_slot_leave_no_breakpoint_to_place() {
    let policy: CachePolicy = serde_json::from_value(json!({
        "cache_control_injection_points": [{ "location": "message", "role": "user" }],
    }))
    .unwrap();
    let marked = |name: &str| {
        json!({ "name": name, "input_schema": { "type": "object" },
                "cache_control": { "type": "ephemeral" } })
    };
    let mut req: Request = serde_json::from_value(json!({
        "model": "claude", "max_tokens": 10,
        "messages": [{ "role": "user", "content": "q" }],
        "tools": [marked("a"), marked("b"), marked("c"), marked("d")],
    }))
    .unwrap();
    let before = serde_json::to_value(&req).unwrap();
    let added =
        MessagesEndpoint::inject_cache_control(&mut req, &policy, BreakpointDialect::Anthropic)
            .unwrap();
    assert_eq!(added, 0, "four marked tools hold all four slots");
    assert_eq!(serde_json::to_value(&req).unwrap(), before);
    assert!(MessagesEndpoint::prompt_cache_body(&req).is_some());
}
