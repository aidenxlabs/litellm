//! The decisions family endpoints as the call pipeline reads them, at their edges: the request
//! accessors, the body frozen for a request that does not read, and the answers of a `mock`
//! control.

use litellm_app::inference::CallEndpoint;
use litellm_app::platform::decisions::{DecisionsEndpoint, ExtractionEndpoint, SystemOneEndpoint};
use litellm_domain::controls::MockControls;
use litellm_ports::media::MediaBody;
use litellm_ports::provider::FrozenBody;
use litellm_protocol::decisions::{DecisionsRequest, ExtractionRequest, SystemOneRequest};
use serde_json::{Value, json};

fn decisions_request(body: Value) -> DecisionsRequest {
    serde_json::from_value(body).unwrap()
}

fn decisions() -> Value {
    json!({
        "model": "dec",
        "input": "the ticket",
        "questions": [
            { "type": "predicate", "name": "z", "instructions": "Urgent?" },
            { "type": "choice", "name": "a", "instructions": "Which?",
              "choices": [{ "value": "bug" }, { "value": "feature" }] },
        ],
    })
}

fn systemone() -> Value {
    json!({
        "model": "dec",
        "state": "the ticket",
        "questions": { "urgent": { "type": "noul", "instructions": "Is it urgent?" } },
    })
}

#[test]
fn decisions_requests_are_one_part_with_no_prefix_and_no_unknown_keys_of_their_own() {
    let req = decisions_request(decisions());
    assert!(DecisionsEndpoint::unknown_keys(&req).is_empty());
    assert_eq!(DecisionsEndpoint::n(&req), 1);
    assert!(DecisionsEndpoint::prefix_messages(&req).is_empty());
    let req: SystemOneRequest = serde_json::from_value(systemone()).unwrap();
    assert!(SystemOneEndpoint::unknown_keys(&req).is_empty());
    assert!(SystemOneEndpoint::prefix_messages(&req).is_empty());
    let req: ExtractionRequest = serde_json::from_value(json!({ "model": "ex", "state": "s",
        "fields": { "total": { "type": "number" } } }))
    .unwrap();
    assert!(ExtractionEndpoint::unknown_keys(&req).is_empty());
    assert_eq!(ExtractionEndpoint::n(&req), 1);
    assert!(ExtractionEndpoint::prefix_messages(&req).is_empty());
}

#[test]
fn a_decisions_body_that_does_not_read_freezes_as_a_request_without_questions() {
    let req = decisions_request(json!({ "model": "dec", "questions": "not a list" }));
    match DecisionsEndpoint::frozen_body(&req) {
        FrozenBody::Media(MediaBody::Decisions(call)) => {
            assert!(call.request.questions.is_empty());
            assert!(call.request.assets.is_empty());
        }
        _ => panic!("a decisions request freezes as a decisions body"),
    }
    assert_eq!(DecisionsEndpoint::estimate_text(&req), "");
}

#[test]
fn an_extraction_body_that_does_not_read_freezes_as_an_empty_extraction() {
    let req: ExtractionRequest =
        serde_json::from_value(json!({ "model": "ex", "fields": 7 })).unwrap();
    match ExtractionEndpoint::frozen_body(&req) {
        FrozenBody::Media(MediaBody::Extraction(call)) => {
            assert!(call.request.state.is_empty());
            assert!(call.request.fields.is_empty());
            assert!(call.request.images.is_empty());
        }
        _ => panic!("an extraction request freezes as an extraction body"),
    }
    assert_eq!(ExtractionEndpoint::estimate_text(&req), "");
}

#[test]
fn a_mock_decisions_answer_refuses_every_question_at_no_cost() {
    let req = decisions_request(decisions());
    let response =
        DecisionsEndpoint::mock_response(&req, "dec", &MockControls::default(), "", 0).unwrap();
    assert_eq!(response.0["model"], "dec");
    assert_eq!(response.0["answers"].as_array().unwrap().len(), 2);
    assert_eq!(response.0["usage"]["input_tokens"], 0);
    assert_eq!(response.0["usage"]["total_tokens"], 0);
}

#[test]
fn a_mock_systemone_answer_names_the_model_and_costs_nothing() {
    let req: SystemOneRequest = serde_json::from_value(systemone()).unwrap();
    let response =
        SystemOneEndpoint::mock_response(&req, "dec", &MockControls::default(), "", 0).unwrap();
    assert_eq!(response.0["model"], "dec");
    assert!(response.0["answers"].is_object());
    assert_eq!(response.0["usage"]["input_tokens"], 0);
    assert_eq!(response.0["usage"]["output_tokens"], 0);
}

#[test]
fn a_mock_answer_to_a_body_that_does_not_read_is_an_error() {
    let req = decisions_request(json!({ "model": "dec", "questions": "not a list" }));
    let error =
        DecisionsEndpoint::mock_response(&req, "dec", &MockControls::default(), "", 0).unwrap_err();
    assert!(error.is_data(), "{error}");
}

#[test]
fn a_mock_extraction_answer_is_empty_and_names_the_model() {
    let req: ExtractionRequest = serde_json::from_value(json!({ "model": "ex", "state": "s",
        "fields": { "total": { "type": "number" } } }))
    .unwrap();
    let response =
        ExtractionEndpoint::mock_response(&req, "ex", &MockControls::default(), "", 0).unwrap();
    assert_eq!(
        response.0,
        json!({ "model": "ex", "answers": {}, "truncated": false,
            "usage": { "input_tokens": 0, "output_tokens": 0 } })
    );
}
