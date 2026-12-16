//! The hosted code sandboxes of the runner against the real services (plan P9 Task 24 and Task 56
//! Step 3): e2b and opensandbox with the production configuration defaults, running real Python.
//! Without the variables a case is skipped and recorded in `skipped.tsv`; each is a debt in
//! `docs/parity/live_debts.toml` until it runs.

use std::time::Duration;

use litellm_sandbox_runner::backend::code_sandbox::{CodeRun, CodeSandbox, CodeSandboxSpec};
use litellm_sandbox_runner::backend::e2b::{E2bBackend, E2bConfig};
use litellm_sandbox_runner::backend::opensandbox::{OpenSandboxBackend, OpenSandboxConfig};
use litellm_test_suite::live;
use serde_json::json;

fn python(code: &str) -> CodeRun {
    CodeRun {
        language: "python".to_owned(),
        code: code.to_owned(),
        timeout: Duration::from_secs(60),
    }
}

/// One sandbox: printed output, a raised error with its class, and a delete that finds it once.
async fn runs_python(backend: &dyn CodeSandbox) {
    let handle = backend
        .create(&CodeSandboxSpec {
            template: None,
            timeout: Duration::from_secs(120),
            allow_network: false,
            files: Vec::new(),
        })
        .await
        .unwrap();
    let printed = backend
        .run(&handle, &python("print('hello')"))
        .await
        .unwrap();
    assert_eq!(printed.stdout.trim(), "hello");
    assert_eq!(printed.error, None);
    let failed = backend
        .run(&handle, &python("raise ValueError('boom')"))
        .await
        .unwrap();
    assert_eq!(
        failed.error.as_ref().map(|(class, _)| class.as_str()),
        Some("ValueError")
    );
    assert!(backend.delete(&handle).await.unwrap());
    assert!(
        !backend.delete(&handle).await.unwrap(),
        "a deleted sandbox is gone"
    );
}

#[tokio::test]
async fn e2b_runs_python_and_deletes_the_sandbox() {
    let case = litellm_test_suite::test_id!();
    let Some(env) = live::require(&case, &["LITELLM_TEST_E2B_API_KEY"]).unwrap() else {
        return;
    };
    let config: E2bConfig =
        serde_json::from_value(json!({"api_key": env["LITELLM_TEST_E2B_API_KEY"]})).unwrap();
    runs_python(&E2bBackend::new(config)).await;
}

#[tokio::test]
async fn opensandbox_runs_python_and_deletes_the_sandbox() {
    let case = litellm_test_suite::test_id!();
    let Some(env) = live::require(
        &case,
        &[
            "LITELLM_TEST_OPENSANDBOX_API_BASE",
            "LITELLM_TEST_OPENSANDBOX_API_KEY",
        ],
    )
    .unwrap() else {
        return;
    };
    let config: OpenSandboxConfig = serde_json::from_value(json!({
        "api_base": env["LITELLM_TEST_OPENSANDBOX_API_BASE"],
        "api_key": env["LITELLM_TEST_OPENSANDBOX_API_KEY"],
    }))
    .unwrap();
    runs_python(&OpenSandboxBackend::new(config)).await;
}
