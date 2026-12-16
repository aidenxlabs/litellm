//! The debug form of a search reply (design §8.23.9): it never shows what the vendor answered.

use litellm_app::inference::search::SearchReply;
use litellm_protocol::search::Response;
use serde_json::json;

#[test]
fn a_search_reply_debug_form_hides_the_results() {
    let response: Response = serde_json::from_value(json!({
        "id": "search_1",
        "results": [{"title": "secret result", "url": "https://example.com"}]
    }))
    .unwrap();
    let reply = SearchReply {
        ratelimit: None,
        response,
    };
    let shown = format!("{reply:?}");
    assert!(shown.starts_with("SearchReply"), "{shown}");
    assert!(!shown.contains("secret result"), "{shown}");
}
