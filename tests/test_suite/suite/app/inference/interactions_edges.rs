//! The interactions endpoint's own answers and stream reading (design §8.18.3 A table,
//! A.3.13.6): a `mock` control answers a completed interaction or a stream of text steps that
//! ends in `interaction.completed`, and the request accessors the pipeline reads.

use litellm_app::inference::{CallEndpoint, InteractionsEndpoint};
use litellm_domain::cache::{BreakpointDialect, CachePolicy};
use litellm_domain::controls::MockControls;
use litellm_domain::router::commit::EventKind;
use litellm_protocol::interactions::{CreateRequest, StreamEvent};
use serde_json::{Value, json};

use super::images::config;

fn create(extra: Value) -> CreateRequest {
    let mut body = json!({ "model": "gemini-2.5-flash", "input": "hello there" });
    body.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    serde_json::from_value(body).unwrap()
}

fn canned(text: &str) -> MockControls {
    MockControls {
        response: Some(text.to_owned()),
        ..MockControls::default()
    }
}

#[test]
fn a_mocked_interaction_is_completed_with_the_canned_text_and_zero_usage() {
    let answered = InteractionsEndpoint::mock_response(
        &create(json!({})),
        "gemini-2.5-flash",
        &canned("canned"),
        "int-1",
        0,
    )
    .unwrap();
    assert_eq!(answered.id, "int-1");
    assert_eq!(answered.status, "completed");
    assert_eq!(answered.object.as_deref(), Some("interaction"));
    assert_eq!(answered.model.as_deref(), Some("gemini-2.5-flash"));
    let outputs: Value = serde_json::from_str(answered.outputs.as_ref().unwrap().get()).unwrap();
    assert_eq!(outputs, json!([{ "type": "text", "text": "canned" }]));
    let usage = answered.usage.unwrap();
    assert_eq!(
        (
            usage.total_input_tokens,
            usage.total_output_tokens,
            usage.total_tokens
        ),
        (Some(0), Some(0), Some(0))
    );

    let default = InteractionsEndpoint::mock_response(
        &create(json!({})),
        "m",
        &MockControls::default(),
        "int-2",
        0,
    )
    .unwrap();
    let outputs: Value = serde_json::from_str(default.outputs.as_ref().unwrap().get()).unwrap();
    assert_eq!(outputs[0]["text"], "This is a mock response");
}

#[test]
fn a_mocked_interaction_stream_is_text_steps_then_the_completed_event() {
    let events = InteractionsEndpoint::mock_chunks(
        "gemini-2.5-flash",
        &canned("abcdefghijklmnopqrstu"),
        "int-3",
        0,
    )
    .unwrap();
    assert_eq!(events.len(), 4, "three eight-character steps and the end");
    let (last, steps) = events.split_last().unwrap();
    let mut text = String::new();
    for step in steps {
        assert_eq!(step.kind, "step.delta");
        assert_eq!(step.interaction_id.as_deref(), Some("int-3"));
        assert_eq!(InteractionsEndpoint::kind(step), EventKind::Content);
        assert_eq!(InteractionsEndpoint::observed_input(step), None);
        InteractionsEndpoint::generated_text(step, &mut text);
    }
    assert_eq!(text, "abcdefghijklmnopqrstu");
    assert_eq!(last.kind, "interaction.completed");
    assert_eq!(last.status.as_deref(), Some("completed"));
    assert_eq!(InteractionsEndpoint::kind(last), EventKind::Terminal);
    assert_eq!(InteractionsEndpoint::observed_input(last), Some(0));
    assert_eq!(InteractionsEndpoint::event_name(last), None);
    assert!(
        InteractionsEndpoint::strip_usage(last.clone()).is_some_and(|kept| kept.usage.is_some())
    );

    let default =
        InteractionsEndpoint::mock_chunks("m", &MockControls::default(), "int-4", 0).unwrap();
    let mut text = String::new();
    for event in &default {
        InteractionsEndpoint::generated_text(event, &mut text);
    }
    assert_eq!(text, "This is a mock response");
}

#[test]
fn interaction_stream_events_without_text_are_meta_and_errors_are_errors() {
    let event = |value: Value| -> StreamEvent { serde_json::from_value(value).unwrap() };
    assert_eq!(
        InteractionsEndpoint::kind(&event(json!({ "event_type": "error" }))),
        EventKind::Error
    );
    assert_eq!(
        InteractionsEndpoint::kind(&event(json!({ "event_type": "interaction.created" }))),
        EventKind::Meta
    );
    assert_eq!(
        InteractionsEndpoint::kind(&event(
            json!({ "event_type": "step.delta", "delta": { "type": "thought" } })
        )),
        EventKind::Meta,
        "a step without text carries no content"
    );
}

#[test]
fn interaction_request_accessors_read_the_fields_the_client_sent() {
    let mut req = create(json!({
        "stream": true, "system_instruction": "be brief",
        "tools": [{ "type": "function", "name": "f" }],
    }));
    assert_eq!(InteractionsEndpoint::model(&req), "gemini-2.5-flash");
    assert_eq!(InteractionsEndpoint::n(&req), 1);
    assert!(InteractionsEndpoint::stream(&req));
    assert_eq!(
        InteractionsEndpoint::output_cap_param(&req),
        "max_output_tokens"
    );
    assert_eq!(InteractionsEndpoint::max_tokens(&req), None);
    InteractionsEndpoint::set_output_cap(&mut req, 256, "max_output_tokens");
    assert_eq!(InteractionsEndpoint::max_tokens(&req), Some(256));
    assert!(InteractionsEndpoint::requested_usage(&req));
    InteractionsEndpoint::inject_usage(&mut req);
    assert_eq!(
        InteractionsEndpoint::prefix_messages(&req),
        vec![b"\"hello there\"".to_vec()]
    );
    let estimated = InteractionsEndpoint::estimate_text(&req);
    assert!(
        estimated.starts_with("\"hello there\"be brief") && estimated.contains("\"f\""),
        "{estimated}"
    );
    let identities = InteractionsEndpoint::identities(&req);
    assert!(identities.header.is_none() && identities.body_user.is_none());
    assert!(InteractionsEndpoint::unknown_keys(&req).is_empty());
    assert!(
        InteractionsEndpoint::top_extra(&mut req).is_none(),
        "the interactions gate refuses unknown keys instead of dropping them"
    );
    let policy: CachePolicy = serde_json::from_value(json!({
        "cache_control_injection_points": [{ "location": "message", "role": "user" }],
    }))
    .unwrap();
    let before = serde_json::to_value(&req).unwrap();
    let added =
        InteractionsEndpoint::inject_cache_control(&mut req, &policy, BreakpointDialect::Anthropic)
            .unwrap();
    assert_eq!(added, 0, "an endpoint without messages takes no breakpoint");
    assert_eq!(serde_json::to_value(&req).unwrap(), before);
}

#[test]
fn interactions_refuse_an_unknown_generation_config_field() {
    let refused = InteractionsEndpoint::check(
        &create(json!({ "generation_config": { "temperature": 0.2, "candidate_count": 2 } })),
        &config(),
    );
    assert_eq!(
        refused,
        Err("the request has a generation_config field that is not accepted".to_owned())
    );
    assert_eq!(
        InteractionsEndpoint::check(
            &create(json!({ "generation_config": { "temperature": 0.2 } })),
            &config()
        ),
        Ok(())
    );
}
