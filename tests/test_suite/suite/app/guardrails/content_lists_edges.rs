//! Content filter file validation and the built-in templates at their edges: every malformed
//! blocked-word entry named, the caps on entries, reported errors and size, and who reads the
//! shipped templates.

use std::sync::Arc;

use litellm_app::UlidGen;
use litellm_app::guardrails::admin::GuardrailAdminError;
use litellm_app::guardrails::content_lists::{
    ContentFilterLists, KIND_BLOCKED_WORDS, MAX_CONTENT_BYTES,
};
use litellm_domain::authz::{Role, RoleScope};
use litellm_domain::ids::OrgId;
use litellm_infra_guardrails_local::content_filter::data::BuiltinCatalog;
use litellm_infra_postgres::guardrail_lists::PgContentFilterLists;
use serde_json::json;
use ulid::Ulid;

use crate::app::integrations::admin_lists::{connect, one, session};
use crate::support::bounded;

fn writer() -> litellm_app::integrations::Actor {
    one(Role::OrgAdmin, RoleScope::Org(OrgId::new(Ulid::new())))
}

#[tokio::test]
async fn every_malformed_blocked_word_entry_is_named_with_its_index() {
    bounded(async {
        let (_db, pool, pools) = connect("content_lists_entry_errors").await;
        let lists = ContentFilterLists::new(
            PgContentFilterLists::new(&pools),
            Arc::new(BuiltinCatalog),
            Arc::new(UlidGen),
        );
        let file = json!({ "blocked_words": [
            "just a word",
            { "action": "BLOCK" },
            { "keyword": "  ", "action": "MASK" },
            { "keyword": 7, "action": "BLOCK" },
            { "keyword": "x" },
            { "keyword": "y", "action": "DROP" },
            { "keyword": "z", "action": "BLOCK", "description": 3 },
            { "keyword": "fine", "action": "MASK", "description": "ok" },
        ] })
        .to_string();
        let verdict = lists
            .validate(&writer(), KIND_BLOCKED_WORDS, "words", &file)
            .unwrap();
        assert_eq!(
            verdict.errors,
            [
                "Entry 0: must be an object",
                "Entry 1: missing 'keyword' field",
                "Entry 2: 'keyword' must not be empty",
                "Entry 3: 'keyword' must be a string",
                "Entry 4: missing 'action' field",
                "Entry 5: action must be 'BLOCK' or 'MASK'",
                "Entry 6: 'description' must be a string",
            ]
        );
        assert_eq!(verdict.count, 8);
        assert!(!verdict.valid());
        pool.close().await;
        pools.close().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn blocked_word_files_are_capped_in_shape_entries_errors_and_size() {
    bounded(async {
        let (_db, pool, pools) = connect("content_lists_caps").await;
        let lists = ContentFilterLists::new(
            PgContentFilterLists::new(&pools),
            Arc::new(BuiltinCatalog),
            Arc::new(UlidGen),
        );
        let actor = writer();
        let validate = |text: &str| lists.validate(&actor, KIND_BLOCKED_WORDS, "words", text);
        assert_eq!(
            validate(r#"{"words": []}"#).unwrap().errors,
            ["the file must be an object with a 'blocked_words' list"]
        );
        let too_many: Vec<_> = (0..10_001)
            .map(|i| json!({ "keyword": format!("w{i}"), "action": "BLOCK" }))
            .collect();
        let verdict = validate(&json!({ "blocked_words": too_many }).to_string()).unwrap();
        assert_eq!(verdict.errors, ["the file has too many entries"]);
        assert_eq!(verdict.count, 0);
        let all_bad: Vec<_> = (0..150).map(|_| json!(1)).collect();
        let verdict = validate(&json!({ "blocked_words": all_bad }).to_string()).unwrap();
        assert_eq!(verdict.errors.len(), 100, "at most 100 errors are reported");
        assert_eq!(verdict.count, 150);
        let huge = "x".repeat(MAX_CONTENT_BYTES + 1);
        assert!(matches!(
            validate(&huge),
            Err(GuardrailAdminError::Invalid { ref field, code: "too_large" }) if field == "content"
        ));
        assert!(matches!(
            lists.validate(&actor, "regex", "words", "{}"),
            Err(GuardrailAdminError::Invalid { ref field, code: "kind" }) if field == "kind"
        ));
        pool.close().await;
        pools.close().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn a_builtin_template_is_read_by_name_by_a_reader_only() {
    bounded(async {
        let (_db, pool, pools) = connect("content_lists_templates").await;
        let lists = ContentFilterLists::new(
            PgContentFilterLists::new(&pools),
            Arc::new(BuiltinCatalog),
            Arc::new(UlidGen),
        );
        let reader = one(Role::PlatformAdmin, RoleScope::Platform);
        let names = lists.builtin_templates(&reader).unwrap();
        let first = names.first().copied().unwrap();
        assert!(!lists.builtin_template(&reader, first).unwrap().is_empty());
        assert_eq!(
            lists.builtin_template(&reader, "no-such-template"),
            Err(GuardrailAdminError::NotFound)
        );
        assert_eq!(
            lists.builtin_template(&session(Vec::new()), first),
            Err(GuardrailAdminError::Forbidden)
        );
        pool.close().await;
        pools.close().await.unwrap();
    })
    .await;
}
