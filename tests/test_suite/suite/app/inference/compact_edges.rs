//! The members of the compaction endpoint that need no upstream (design §8.18.3, §8.18.4.4): the
//! gateway's own output-cap key, the bound request, the prefix and estimate texts and the mock.

use litellm_app::inference::{CallEndpoint, CompactEndpoint};
use litellm_domain::controls::MockControls;
use litellm_ports::provider::FrozenBody;
use litellm_protocol::responses::CompactRequest;
use serde_json::{Value, json};

const GATEWAY_CAP: &str = "x_litellm_output_cap";

fn request(body: Value) -> CompactRequest {
    serde_json::from_value(body).unwrap()
}

#[test]
fn unknown_keys_name_client_keys_and_never_the_gateway_output_cap() {
    let req = request(json!({
        "model": "m",
        "input": [
            {"role": "user", "content": "hi", "bogus": 1},
            {"type": "item_reference", "id": "ref_1"}
        ],
        "x_litellm_output_cap": 10,
        "surprise": true
    }));
    let mut keys = CompactEndpoint::unknown_keys(&req);
    keys.sort();
    assert_eq!(keys, ["input.bogus", "surprise"]);
}

#[test]
fn the_client_cap_bounds_the_call_and_the_gateway_cap_wins_once_set() {
    let mut req = request(json!({
        "model": "m",
        "input": "compact me",
        "instructions": "keep it short",
        "max_output_tokens": 50,
        "prompt_cache_key": "pck",
        "service_tier": "flex"
    }));
    assert_eq!(CompactEndpoint::model(&req), "m");
    assert_eq!(CompactEndpoint::max_tokens(&req), Some(50));
    assert_eq!(CompactEndpoint::n(&req), 1);
    assert!(!CompactEndpoint::stream(&req));
    assert!(!CompactEndpoint::requested_usage(&req));
    let FrozenBody::Responses(bound) = CompactEndpoint::frozen_body(&req) else {
        panic!("a compaction is bounded as a responses request");
    };
    assert_eq!(
        bound.max_output_tokens,
        Some(50),
        "the client's cap until the gateway sets one"
    );
    assert_eq!(bound.store, Some(false));
    assert_eq!(bound.instructions.as_deref(), Some("keep it short"));
    assert_eq!(bound.prompt_cache_key.as_deref(), Some("pck"));
    assert_eq!(bound.service_tier.as_deref(), Some("flex"));
    assert!(bound.previous_response_id.is_none());

    let param = CompactEndpoint::output_cap_param(&req);
    assert_eq!(param, GATEWAY_CAP);
    CompactEndpoint::set_output_cap(&mut req, 20, param);
    assert_eq!(req.extra.get(GATEWAY_CAP), Some(&json!(20)));
    let FrozenBody::Responses(bound) = CompactEndpoint::frozen_body(&req) else {
        panic!("a compaction is bounded as a responses request");
    };
    assert_eq!(bound.max_output_tokens, Some(20));
    assert_eq!(
        CompactEndpoint::max_tokens(&req),
        Some(50),
        "the client's own cap is still what it asked for"
    );

    let before = serde_json::to_value(&req).unwrap();
    CompactEndpoint::inject_usage(&mut req);
    assert_eq!(
        serde_json::to_value(&req).unwrap(),
        before,
        "a compaction never streams usage"
    );
    CompactEndpoint::top_extra(&mut req)
        .expect("a compaction has a top-level extra map")
        .insert("added".to_owned(), json!(1));
    assert_eq!(req.extra.get("added"), Some(&json!(1)));
    assert!(!CompactEndpoint::cacheable(&json!({"id": "cmp"})));
}

#[test]
fn a_compaction_carries_no_end_user_identity() {
    let req = request(json!({"model": "m", "input": "x", "user": "someone"}));
    let ids = CompactEndpoint::identities(&req);
    assert_eq!(ids.header, None);
    assert_eq!(ids.body_user, None);
    assert_eq!(ids.anthropic_user_id, None);
    assert_eq!(ids.safety_identifier, None);
}

#[test]
fn prefix_messages_are_the_text_input_or_each_item_and_nothing_without_input() {
    let empty = request(json!({"model": "m", "previous_response_id": "resp_1"}));
    assert!(CompactEndpoint::prefix_messages(&empty).is_empty());
    let text = request(json!({"model": "m", "input": "plain history"}));
    assert_eq!(
        CompactEndpoint::prefix_messages(&text),
        vec![b"plain history".to_vec()]
    );
    let items = request(json!({"model": "m", "input": [
        {"role": "user", "content": "one"},
        {"role": "assistant", "content": "two"}
    ]}));
    let prefix = CompactEndpoint::prefix_messages(&items);
    assert_eq!(prefix.len(), 2);
    let first: Value = serde_json::from_slice(&prefix[0]).unwrap();
    assert_eq!(first["content"], "one");
    let estimate = CompactEndpoint::estimate_text(&request(json!({
        "model": "m",
        "instructions": "be terse",
        "input": "the history"
    })));
    assert!(
        estimate.contains("be terse") && estimate.contains("the history"),
        "{estimate}"
    );
}

#[test]
fn a_mock_compaction_answers_the_mock_text_and_streams_nothing() {
    let req = request(json!({"model": "m", "input": "x"}));
    let named = MockControls {
        response: Some("compacted".to_owned()),
        ..MockControls::default()
    };
    let answer = CompactEndpoint::mock_response(&req, "m", &named, "cmp_1", 7).unwrap();
    assert_eq!(answer.id, "cmp_1");
    assert_eq!(answer.object.as_deref(), Some("response.compaction"));
    let shown = serde_json::to_value(&answer).unwrap();
    assert_eq!(shown["output"][0]["content"][0]["text"], "compacted");
    assert_eq!(shown["created_at"], 7);
    assert_eq!(shown["usage"]["total_tokens"], 0);
    let unnamed =
        CompactEndpoint::mock_response(&req, "m", &MockControls::default(), "cmp_2", 8).unwrap();
    assert_eq!(
        serde_json::to_value(&unnamed).unwrap()["output"][0]["content"][0]["text"],
        "This is a mock response"
    );
    assert!(
        CompactEndpoint::mock_chunks("m", &named, "cmp_3", 9)
            .unwrap()
            .is_empty()
    );
}
