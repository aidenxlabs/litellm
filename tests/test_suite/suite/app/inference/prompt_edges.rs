//! The prompt expander of a gateway without a prompt registry (design §8.23.1): a request that
//! names a prompt on an expanding protocol is not found, every other body is left alone.

use litellm_app::error::AppError;
use litellm_app::inference::{NoPrompts, PromptExpander};
use litellm_domain::mcp::permission::TriState;
use litellm_ports::provider::Protocol;
use serde_json::json;

use crate::app::mcp::features::mcp_principal;

#[tokio::test]
async fn a_named_prompt_on_an_expanding_protocol_is_not_found() {
    let principal = mcp_principal(TriState::Inherit).principal;
    for protocol in [
        Protocol::Chat,
        Protocol::TextCompletion,
        Protocol::Responses,
    ] {
        let mut body = json!({"model": "m", "prompt_id": "greeting"});
        let refused = NoPrompts.expand(&principal, protocol, &mut body).await;
        assert!(
            matches!(refused, Err(AppError::NotFound)),
            "{protocol:?}: {refused:?}"
        );
    }
}

#[tokio::test]
async fn a_body_without_a_prompt_or_on_another_protocol_is_left_alone() {
    let principal = mcp_principal(TriState::Inherit).principal;
    let mut plain = json!({"model": "m", "messages": []});
    let expanded = NoPrompts
        .expand(&principal, Protocol::Chat, &mut plain)
        .await
        .unwrap();
    assert_eq!(expanded, None);
    assert_eq!(plain, json!({"model": "m", "messages": []}));
    let mut other = json!({"model": "m", "prompt_id": "greeting"});
    let expanded = NoPrompts
        .expand(&principal, Protocol::Messages, &mut other)
        .await
        .unwrap();
    assert_eq!(expanded, None, "messages bodies are not expanded");
    assert_eq!(other["prompt_id"], "greeting");
}
