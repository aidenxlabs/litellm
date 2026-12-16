//! What the complexity router knows of a group and a request (design §8.24.3): the text a request
//! carries, a tokenizer that cannot count, and only what the catalog declares of windows and
//! native compaction.

use std::sync::Arc;

use litellm_app::router::smart::complexity::facts::{
    count_tokens, group_facts, native_compaction_window, prompt_text,
};
use litellm_app::router::smart::hook::resolve_target;
use litellm_ports::tokenizer::{Tokenizer, TokenizerError};
use serde_json::json;

use super::world::{Case, chat, complexity, o200k, started};
use crate::app::router::fixture::World;
use crate::support::bounded;

#[test]
fn the_prompt_text_carries_the_instructions_and_the_tool_definitions() {
    let body = json!({
        "instructions": "answer briefly",
        "tools": [{ "name": "read_file" }],
        "messages": [{ "role": "user", "content": "hello" }]
    });
    let messages = [json!({ "role": "user", "content": "hello" })];

    let text = prompt_text(&body, &messages);

    assert_eq!(text, "hello\nanswer briefly\n[{\"name\":\"read_file\"}]");
}

/// A tokenizer that refuses every text.
struct Refusing;

impl Tokenizer for Refusing {
    fn count(&self, _: &str) -> Result<u64, TokenizerError> {
        Err(TokenizerError::Encode("refused".to_owned()))
    }

    fn name(&self) -> &'static str {
        "refusing"
    }
}

/// A tokenizer whose counting thread dies.
struct Dying;

impl Tokenizer for Dying {
    fn count(&self, _: &str) -> Result<u64, TokenizerError> {
        panic!("the counting thread dies")
    }

    fn name(&self) -> &'static str {
        "dying"
    }
}

#[tokio::test]
async fn a_tokenizer_that_refuses_or_dies_leaves_the_request_uncounted() {
    bounded(async {
        let (counting, _counting_fx) =
            started(World::new(), "complexity_count_real", o200k()).await;
        assert!(
            count_tokens(Some(&counting), "hello world".to_owned())
                .await
                .is_some_and(|tokens| tokens > 0)
        );

        let (refusing, _refusing_fx) =
            started(World::new(), "complexity_count_refused", Arc::new(Refusing)).await;
        assert_eq!(
            count_tokens(Some(&refusing), "hello".to_owned()).await,
            None
        );

        let (dying, _dying_fx) =
            started(World::new(), "complexity_count_dying", Arc::new(Dying)).await;
        assert_eq!(count_tokens(Some(&dying), "hello".to_owned()).await, None);
    })
    .await;
}

/// `claude-plain` is an Anthropic model that does not declare native compaction; `small` holds
/// 100 input tokens; `unlisted` is not in the catalog.
const CATALOG: &str = r#"{
    "claude-plain": {"litellm_provider": "anthropic", "mode": "chat", "max_input_tokens": 200000,
                     "input_cost_per_token": 0.000003, "output_cost_per_token": 0.000015},
    "small": {"litellm_provider": "openai", "mode": "chat", "max_input_tokens": 100,
              "max_output_tokens": 1000,
              "input_cost_per_token": 0.000001, "output_cost_per_token": 0.000002}
}"#;

#[tokio::test]
async fn facts_and_compaction_windows_rely_only_on_what_the_catalog_declares() {
    bounded(async {
        let mut world = World::new();
        world.catalog = Some(CATALOG.as_bytes().to_vec());
        let plain = world.group("plain", Default::default());
        world.deployment_with(plain, "anthropic", |row| {
            row.upstream_model = "claude-plain".to_owned();
        });
        let mixed = world.group("mixed", Default::default());
        world.deployment_with(mixed, "openai", |row| {
            row.upstream_model = "small".to_owned()
        });
        world.deployment_with(mixed, "openai", |row| {
            row.upstream_model = "unlisted".to_owned();
        });
        let case = Case::open(
            &world,
            complexity(json!({"tiers": {
                "SIMPLE": "mixed", "MEDIUM": "plain", "COMPLEX": "plain", "REASONING": "plain"
            }})),
            None,
            chat("hello"),
        )
        .await;

        let resolved = resolve_target(&case.snapshot, &case.principal, "plain").unwrap();
        assert_eq!(
            native_compaction_window(&case.snapshot, &case.principal, &resolved),
            None,
            "an Anthropic model that does not declare native compaction is no compactor"
        );

        let facts = group_facts(None, &case.cx(), "mixed").await.unwrap();
        assert_eq!(
            facts.group.window,
            Some(100),
            "the window the catalog states"
        );
        assert!(
            facts.group.window_unknown,
            "a deployment whose model the catalog does not list leaves the window unknown"
        );
        assert_eq!(
            facts.output_ceiling, None,
            "a deployment without a ceiling leaves the group's unknown"
        );
    })
    .await;
}
