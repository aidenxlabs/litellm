//! The rerank endpoint's own answer and input estimate (design §8.18.3 A table, A.3.13.6): a
//! `mock` control answers no results under the call's id, and the estimate reads a document given
//! as a string or a `{text}` object and nothing of any other shape.

use litellm_app::inference::{CallEndpoint, RerankEndpoint};
use litellm_domain::controls::MockControls;
use litellm_protocol::rerank::Request;
use serde_json::json;

fn rerank(documents: serde_json::Value) -> Request {
    serde_json::from_value(json!({
        "model": "rerank-v3.5", "query": "which is red", "documents": documents,
    }))
    .unwrap()
}

#[test]
fn a_mocked_rerank_answers_no_results_under_the_calls_id() {
    let answered = RerankEndpoint::mock_response(
        &rerank(json!(["a"])),
        "rerank-v3.5",
        &MockControls::default(),
        "rr-1",
        0,
    )
    .unwrap();
    assert_eq!(answered.id.as_deref(), Some("rr-1"));
    assert!(answered.results.is_empty());
    assert!(answered.meta.is_none());
}

#[test]
fn the_rerank_estimate_reads_string_and_text_object_documents_only() {
    let req = rerank(json!([
        "a red apple",
        { "text": "a green pear", "id": 2 },
        { "title": "no text here" },
        42,
    ]));
    assert_eq!(
        RerankEndpoint::estimate_text(&req),
        "which is red\na red apple\na green pear\n\n"
    );
    assert_eq!(RerankEndpoint::model(&req), "rerank-v3.5");
    assert_eq!(RerankEndpoint::n(&req), 1);
    assert!(RerankEndpoint::prefix_messages(&req).is_empty());
}
