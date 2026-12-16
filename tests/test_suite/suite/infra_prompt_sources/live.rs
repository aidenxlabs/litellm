//! Prompt sources against the real services (design §8.23.1, plan P9 Task 9 and Task 56 Step 3):
//! one prompt read through the production `RepositorySource` over the production outbound client
//! and URL policy (public addresses only), from each of the six external source kinds. The source
//! configuration is the JSON an operator stores for the prompt; the token is the credential the
//! source sends. Without the variables a case is skipped and recorded in `skipped.tsv`; each is a
//! debt in `docs/parity/live_debts.toml` until it runs.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use litellm_domain::platform::prompt::source::SourceConfig;
use litellm_domain::platform::prompt::template::SourceKind;
use litellm_infra_http::{HttpAgentOutbound, HttpClients, HttpConfig};
use litellm_infra_prompt_sources::RepositorySource;
use litellm_ports::platform::{FetchLimits, NetworkScope, PromptSource, SourceRequest};
use litellm_test_suite::live;
use litellm_util::secret::SecretValue;
use serde_json::Value;

const LIMITS: FetchLimits = FetchLimits {
    timeout: Duration::from_secs(20),
    max_bytes: 256 * 1024,
};

/// The variables of one source kind: the stored source configuration (JSON) and the token.
struct Vars {
    config: &'static str,
    token: &'static str,
}

const GITLAB: Vars = Vars {
    config: "LITELLM_TEST_PROMPT_GITLAB_CONFIG",
    token: "LITELLM_TEST_PROMPT_GITLAB_TOKEN",
};
const BITBUCKET: Vars = Vars {
    config: "LITELLM_TEST_PROMPT_BITBUCKET_CONFIG",
    token: "LITELLM_TEST_PROMPT_BITBUCKET_TOKEN",
};
const GENERIC_API: Vars = Vars {
    config: "LITELLM_TEST_PROMPT_GENERIC_API_CONFIG",
    token: "LITELLM_TEST_PROMPT_GENERIC_API_TOKEN",
};
const LANGFUSE: Vars = Vars {
    config: "LITELLM_TEST_PROMPT_LANGFUSE_CONFIG",
    token: "LITELLM_TEST_PROMPT_LANGFUSE_TOKEN",
};
const ARIZE_PHOENIX: Vars = Vars {
    config: "LITELLM_TEST_PROMPT_ARIZE_PHOENIX_CONFIG",
    token: "LITELLM_TEST_PROMPT_ARIZE_PHOENIX_TOKEN",
};
const HUMANLOOP: Vars = Vars {
    config: "LITELLM_TEST_PROMPT_HUMANLOOP_CONFIG",
    token: "LITELLM_TEST_PROMPT_HUMANLOOP_TOKEN",
};

/// Reads the prompt the configuration names at its effective ref and asserts that the source
/// answered a template with text; the outbound policy admits public addresses only.
async fn read_from(kind: SourceKind, env: &BTreeMap<String, String>, vars: &Vars) {
    let stored: Value = serde_json::from_str(&env[vars.config]).unwrap();
    let config = SourceConfig::from_value(kind, &stored).unwrap();
    let token = SecretValue::new(env[vars.token].clone());
    let clients = Arc::new(HttpClients::new(HttpConfig::default()).unwrap());
    let source = RepositorySource::new(HttpAgentOutbound::new(clients, Vec::new()));
    let request = SourceRequest {
        config: &config,
        reference: config.effective_ref(None),
        token: Some(&token),
        network: NetworkScope::PublicOnly,
        limits: LIMITS,
    };
    let template = source.fetch(&request).await.unwrap();
    assert!(
        !template.content().trim().is_empty(),
        "{}: the source answered a prompt without text",
        kind.as_str()
    );
}

#[tokio::test]
async fn gitlab_file_reads_as_a_template() {
    let case = litellm_test_suite::test_id!();
    let Some(env) = live::require(&case, &[GITLAB.config, GITLAB.token]).unwrap() else {
        return;
    };
    read_from(SourceKind::Gitlab, &env, &GITLAB).await;
}

#[tokio::test]
async fn bitbucket_file_reads_as_a_template() {
    let case = litellm_test_suite::test_id!();
    let Some(env) = live::require(&case, &[BITBUCKET.config, BITBUCKET.token]).unwrap() else {
        return;
    };
    read_from(SourceKind::Bitbucket, &env, &BITBUCKET).await;
}

#[tokio::test]
async fn generic_api_prompt_reads_as_a_template() {
    let case = litellm_test_suite::test_id!();
    let Some(env) = live::require(&case, &[GENERIC_API.config, GENERIC_API.token]).unwrap() else {
        return;
    };
    read_from(SourceKind::GenericApi, &env, &GENERIC_API).await;
}

#[tokio::test]
async fn langfuse_prompt_reads_as_a_template() {
    let case = litellm_test_suite::test_id!();
    let Some(env) = live::require(&case, &[LANGFUSE.config, LANGFUSE.token]).unwrap() else {
        return;
    };
    read_from(SourceKind::Langfuse, &env, &LANGFUSE).await;
}

#[tokio::test]
async fn arize_phoenix_prompt_reads_as_a_template() {
    let case = litellm_test_suite::test_id!();
    let Some(env) = live::require(&case, &[ARIZE_PHOENIX.config, ARIZE_PHOENIX.token]).unwrap()
    else {
        return;
    };
    read_from(SourceKind::ArizePhoenix, &env, &ARIZE_PHOENIX).await;
}

#[tokio::test]
async fn humanloop_prompt_reads_as_a_template() {
    let case = litellm_test_suite::test_id!();
    let Some(env) = live::require(&case, &[HUMANLOOP.config, HUMANLOOP.token]).unwrap() else {
        return;
    };
    read_from(SourceKind::Humanloop, &env, &HUMANLOOP).await;
}
