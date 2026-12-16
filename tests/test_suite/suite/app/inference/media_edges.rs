//! The members the media families share for a call that never streams and has no output cap
//! (design §8.18.2), seen through the moderations endpoint that takes them.

use litellm_app::inference::{CallEndpoint, ModerationsEndpoint};
use litellm_domain::controls::MockControls;
use litellm_protocol::moderations;
use serde_json::json;

#[test]
fn a_call_without_output_cap_or_stream_leaves_its_request_alone() {
    let mut req: moderations::Request =
        serde_json::from_value(json!({"input": "hello", "model": "omni"})).unwrap();
    let before = serde_json::to_value(&req).unwrap();
    assert_eq!(ModerationsEndpoint::max_tokens(&req), None);
    let param = ModerationsEndpoint::output_cap_param(&req);
    assert_eq!(param, "max_tokens");
    ModerationsEndpoint::set_output_cap(&mut req, 10, param);
    ModerationsEndpoint::inject_usage(&mut req);
    assert_eq!(
        serde_json::to_value(&req).unwrap(),
        before,
        "neither a cap nor a usage request is added"
    );
    assert!(!ModerationsEndpoint::stream(&req));
    assert!(!ModerationsEndpoint::requested_usage(&req));
    let mock = MockControls {
        response: Some("x".to_owned()),
        ..MockControls::default()
    };
    assert!(
        ModerationsEndpoint::mock_chunks("omni", &mock, "modr_1", 1)
            .unwrap()
            .is_empty(),
        "a call that never streams has no mock chunks"
    );
}
