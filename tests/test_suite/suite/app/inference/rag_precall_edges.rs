//! The vector store pre-call read of a body that is not a JSON object (design §8.23.8): it names
//! no store and keeps no field.

use litellm_app::inference::rag::{RagQueryLimits, consumed, parse_ask};
use serde_json::json;

#[test]
fn a_body_that_is_not_an_object_asks_for_no_search_and_consumes_to_nothing() {
    for body in [json!([1, 2]), json!("text"), json!(null)] {
        assert!(
            matches!(parse_ask(&body, &RagQueryLimits::default()), Ok(None)),
            "{body}"
        );
        assert!(consumed(&body).is_empty(), "{body}");
    }
}
