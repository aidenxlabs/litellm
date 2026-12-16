//! The members of a streamed assistants run that need no provider (design §8.18.3 D table,
//! §8.18.6.8 item 6): what a run request must carry, the fields the pipeline reads and writes,
//! that a run cannot be mocked, and how step events show their details.

use std::num::NonZeroUsize;
use std::time::Duration;

use litellm_app::inference::{
    AssistantsRunCreate, CallEndpoint, InferenceConfig, RunShown, RunStart,
};
use litellm_domain::controls::MockControls;
use litellm_domain::managed::ManagedId;
use litellm_domain::router::commit::EventKind;
use litellm_protocol::assistants::RunEvent;
use serde_json::{Value, json};
use ulid::Ulid;

fn config() -> InferenceConfig {
    InferenceConfig {
        allow_fault_injection: false,
        estimate_tokenizer: "o200k_base",
        plugin_policy_version: 1,
        stream_write_timeout: Duration::from_secs(5),
        embeddings_max_inputs: 2048,
        part_concurrency: NonZeroUsize::MIN,
        part_buffer: NonZeroUsize::MIN,
        settle_retries: 3,
    }
}

fn start(body: Value) -> RunStart {
    serde_json::from_value(json!({"model": "assistants", "thread": "thread-lgw_X", "body": body}))
        .unwrap()
}

fn event(name: &str, data: Value) -> RunEvent {
    RunEvent {
        event: name.to_owned(),
        data,
    }
}

#[test]
fn a_streamed_run_needs_stream_an_existing_thread_and_an_output_cap() {
    let cfg = config();
    let cases = [
        (
            json!({"assistant_id": "a", "max_completion_tokens": 10}),
            "created as a job",
        ),
        (
            json!({"assistant_id": "a", "stream": true, "max_completion_tokens": 10,
                   "thread": {"messages": []}}),
            "thread that already exists",
        ),
        (
            json!({"assistant_id": "a", "stream": true}),
            "needs max_completion_tokens",
        ),
    ];
    for (body, expected) in cases {
        let refused = AssistantsRunCreate::check(&start(body), &cfg).unwrap_err();
        assert!(refused.contains(expected), "{refused}");
    }
    let accepted = start(json!({"assistant_id": "a", "stream": true, "max_completion_tokens": 10}));
    assert_eq!(AssistantsRunCreate::check(&accepted, &cfg), Ok(()));
}

#[test]
fn the_run_members_read_and_write_the_run_body() {
    let mut req = start(json!({
        "assistant_id": "a",
        "stream": true,
        "max_completion_tokens": 64,
        "additional_messages": [{"role": "user", "content": "hi"}]
    }));
    assert_eq!(AssistantsRunCreate::model(&req), "assistants");
    assert_eq!(AssistantsRunCreate::max_tokens(&req), Some(64));
    let param = AssistantsRunCreate::output_cap_param(&req);
    assert_eq!(param, "max_completion_tokens");
    AssistantsRunCreate::set_output_cap(&mut req, 32, param);
    assert_eq!(req.body.max_completion_tokens, Some(32));
    assert!(
        AssistantsRunCreate::prefix_messages(&req).is_empty(),
        "a run has no prompt prefix the gateway can see"
    );
    let ids = AssistantsRunCreate::identities(&req);
    assert_eq!(
        (
            ids.header,
            ids.body_user,
            ids.anthropic_user_id,
            ids.safety_identifier
        ),
        (None, None, None, None)
    );
    assert!(
        AssistantsRunCreate::requested_usage(&req),
        "a run always reports its usage"
    );
    let before = serde_json::to_value(&req).unwrap();
    AssistantsRunCreate::inject_usage(&mut req);
    assert_eq!(serde_json::to_value(&req).unwrap(), before);
    AssistantsRunCreate::top_extra(&mut req)
        .expect("a run body has a top-level extra map")
        .insert("vendor".to_owned(), json!(1));
    assert_eq!(req.body.extra.get("vendor"), Some(&json!(1)));
    let kept = AssistantsRunCreate::strip_usage(event("thread.run.completed", json!({"id": "r"})))
        .expect("a run event is never stripped");
    assert_eq!(kept.event, "thread.run.completed");
    assert_eq!(kept.data, json!({"id": "r"}));
}

#[test]
fn a_step_event_without_delta_text_stands_for_meta() {
    let step = event(
        "thread.run.step.created",
        json!({"id": "step_1", "object": "thread.run.step"}),
    );
    assert_eq!(AssistantsRunCreate::kind(&step), EventKind::Meta);
}

#[test]
fn a_run_cannot_be_mocked_as_a_response_or_a_stream() {
    let req = start(json!({"assistant_id": "a", "stream": true, "max_completion_tokens": 8}));
    let mock = MockControls {
        response: Some("x".to_owned()),
        ..MockControls::default()
    };
    let answer = AssistantsRunCreate::mock_response(&req, "m", &mock, "id", 1).unwrap_err();
    assert!(answer.to_string().contains("cannot be mocked"), "{answer}");
    let chunks = AssistantsRunCreate::mock_chunks("m", &mock, "id", 1).unwrap_err();
    assert!(chunks.to_string().contains("cannot be mocked"), "{chunks}");
}

#[test]
fn step_details_show_their_type_and_a_delta_shows_its_rebuilt_details() {
    let job = ManagedId::generate("run", Ulid::new()).unwrap();
    let shown = RunShown::new(&job, "thread-lgw_X", "asst-lgw_Y");
    let mut delta = event(
        "thread.run.step.delta",
        json!({
            "id": "step_PROV",
            "object": "thread.run.step.delta",
            "delta": {"step_details": {"type": "tool_calls", "tool_calls": [
                {"id": "call_1", "type": "function", "index": 0,
                 "function": {"name": "f", "arguments": "{}", "secret": "x"}}
            ]}}
        }),
    );
    shown.restamp(&mut delta);
    let details = &delta.data["delta"]["step_details"];
    assert_eq!(details["type"], "tool_calls");
    assert_eq!(details["tool_calls"][0]["function"]["name"], "f");
    let text = delta.data.to_string();
    assert!(!text.contains("PROV") && !text.contains("secret"), "{text}");

    let mut no_message = event(
        "thread.run.step.created",
        json!({"id": "step_2", "step_details": {"type": "message_creation"}}),
    );
    shown.restamp(&mut no_message);
    assert_eq!(
        no_message.data["step_details"],
        json!({"type": "message_creation"}),
        "a message creation without a message id shows its type only"
    );

    let mut untyped = event(
        "thread.run.step.created",
        json!({"id": "step_3", "step_details": {"surprise": {"file_id": "file_PROV"}}}),
    );
    shown.restamp(&mut untyped);
    assert_eq!(
        untyped.data["step_details"],
        json!({}),
        "details of no known kind show nothing"
    );
}
