//! The moderations endpoint's own answer and input gate (design §8.18.3 A table, A.3.13.6): a
//! `mock` control answers one unflagged result for the model, and an input part that is neither
//! text nor an image is refused.

use litellm_app::inference::{CallEndpoint, ModerationsEndpoint};
use litellm_domain::controls::MockControls;
use litellm_protocol::moderations::Request;
use serde_json::{Value, json};

use super::images::config;

fn moderation(body: Value) -> Request {
    serde_json::from_value(body).unwrap()
}

#[test]
fn a_mocked_moderation_answers_one_unflagged_result_for_the_model() {
    let answered = ModerationsEndpoint::mock_response(
        &moderation(json!({ "input": "hello" })),
        "omni-moderation-latest",
        &MockControls::default(),
        "modr-1",
        0,
    )
    .unwrap();
    assert_eq!(answered.id, "modr-1");
    assert_eq!(answered.model, "omni-moderation-latest");
    assert_eq!(answered.results.len(), 1);
    assert!(!answered.results[0].flagged);
    assert!(answered.results[0].categories.is_empty());
    assert!(answered.results[0].category_scores.is_empty());
}

#[test]
fn a_moderation_part_that_is_neither_text_nor_an_image_is_refused() {
    let refused = ModerationsEndpoint::check(
        &moderation(json!({ "input": [{ "type": "audio" }] })),
        &config(),
    );
    assert_eq!(
        refused,
        Err("an input part is neither text nor an image".to_owned())
    );
}

#[test]
fn moderation_accessors_name_the_default_model_and_count_its_text() {
    let mut unnamed = moderation(json!({ "input": ["first", "second"] }));
    assert_eq!(
        ModerationsEndpoint::model(&unnamed),
        "omni-moderation-latest"
    );
    assert_eq!(ModerationsEndpoint::n(&unnamed), 1);
    assert!(ModerationsEndpoint::prefix_messages(&unnamed).is_empty());
    let text = ModerationsEndpoint::estimate_text(&unnamed);
    assert!(text.contains("first") && text.contains("second"), "{text}");
    ModerationsEndpoint::top_extra(&mut unnamed)
        .unwrap()
        .insert("surprise".to_owned(), json!(true));
    assert_eq!(serde_json::to_value(&unnamed).unwrap()["surprise"], true);
    let named = moderation(json!({ "input": "x", "model": "text-moderation-stable" }));
    assert_eq!(ModerationsEndpoint::model(&named), "text-moderation-stable");
}
