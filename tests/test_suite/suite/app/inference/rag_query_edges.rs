//! The shapes of a RAG query body that the parser refuses or reads as absent (design §8.23.8):
//! a last message with no text, and `rerank` settings of the wrong type.

use litellm_app::error::AppError;
use litellm_app::inference::rag::query::{RagQueryLimits, parse_query};
use serde_json::{Value, json};

fn body(extra: Value) -> Vec<u8> {
    let mut base = json!({
        "model": "chat",
        "messages": [{"role": "user", "content": "what is a vector store?"}],
        "retrieval_config": {"vector_store_id": "vs_1"}
    });
    if let (Some(base), Some(extra)) = (base.as_object_mut(), extra.as_object()) {
        base.extend(extra.clone());
    }
    serde_json::to_vec(&base).unwrap()
}

fn refusal(raw: &[u8]) -> String {
    match parse_query(raw, &RagQueryLimits::default()) {
        Err(AppError::InvalidRequest { reason }) => reason,
        Err(other) => panic!("expected an invalid request, got {other:?}"),
        Ok(_) => panic!("expected the body to be refused"),
    }
}

#[test]
fn a_last_user_message_whose_content_is_not_text_has_nothing_to_search_for() {
    let raw = body(json!({"messages": [{"role": "user", "content": {"text": "hidden"}}]}));
    assert!(refusal(&raw).contains("no text to search for"));
}

#[test]
fn rerank_settings_must_be_an_object_with_a_boolean_switch() {
    assert!(refusal(&body(json!({"rerank": "on"}))).contains("`rerank` must be an object"));
    assert!(
        refusal(&body(json!({"rerank": {"enabled": "yes", "model": "r"}})))
            .contains("`rerank.enabled` must be a boolean")
    );
    assert!(
        refusal(&body(
            json!({"rerank": {"enabled": true, "model": "r", "top_n": 0}})
        ))
        .contains("`rerank.top_n` must be a whole number")
    );
}

#[test]
fn a_rerank_section_without_the_switch_is_off() {
    let parsed = parse_query(
        &body(json!({"rerank": {"model": "r", "top_n": 2}})),
        &RagQueryLimits::default(),
    )
    .unwrap();
    assert!(parsed.rerank.is_none());
    assert_eq!(parsed.store, "vs_1");
}
