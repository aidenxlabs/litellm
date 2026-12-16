//! The OpenAI resource adapters against the real API (plan P4 Task 21c, 21e, E-LIVE-1): files,
//! vector stores, assistants, containers and evals with the upstream's own bytes. Realtime, media,
//! batches, fine-tuning and video are covered by `p4_realtime_live`, `p4_media_live`,
//! `p4_batches_live` and `p4_jobs_live`. Without the variables the cases are skipped and recorded
//! in `skipped.tsv`; the acceptance rows stay "implementing" until they run.

use litellm_test_suite::live;

#[tokio::test]
async fn files_and_vector_store_roundtrip() {
    let Some(env) = live::require(
        "e2e::p4_openai_live::files_and_vector_store_roundtrip",
        &["LITELLM_TEST_OPENAI_API_KEY"],
    )
    .unwrap() else {
        return;
    };
    assert!(
        env.values().all(|value| !value.is_empty()),
        "e2e::p4_openai_live::files_and_vector_store_roundtrip: a variable is set but empty"
    );
    panic!(
        "e2e::p4_openai_live::files_and_vector_store_roundtrip: the live provider path is not wired yet (Task 27)"
    );
}

#[tokio::test]
async fn assistants_run_roundtrip() {
    let Some(env) = live::require(
        "e2e::p4_openai_live::assistants_run_roundtrip",
        &[
            "LITELLM_TEST_OPENAI_API_KEY",
            "LITELLM_TEST_OPENAI_ASSISTANT_MODEL",
        ],
    )
    .unwrap() else {
        return;
    };
    assert!(
        env.values().all(|value| !value.is_empty()),
        "e2e::p4_openai_live::assistants_run_roundtrip: a variable is set but empty"
    );
    panic!(
        "e2e::p4_openai_live::assistants_run_roundtrip: the live provider path is not wired yet (Task 27)"
    );
}

#[tokio::test]
async fn assistants_run_usage_is_cumulative_across_requires_action() {
    let Some(env) = live::require(
        "e2e::p4_openai_live::assistants_run_usage_is_cumulative_across_requires_action",
        &[
            "LITELLM_TEST_OPENAI_API_KEY",
            "LITELLM_TEST_OPENAI_ASSISTANT_MODEL",
        ],
    )
    .unwrap() else {
        return;
    };
    assert!(
        env.values().all(|value| !value.is_empty()),
        "e2e::p4_openai_live::assistants_run_usage_is_cumulative_across_requires_action: a variable is set but empty"
    );
    panic!(
        "e2e::p4_openai_live::assistants_run_usage_is_cumulative_across_requires_action: the live provider path is not wired yet (UD-44 usage settlement)"
    );
}

#[tokio::test]
async fn containers_roundtrip() {
    let Some(env) = live::require(
        "e2e::p4_openai_live::containers_roundtrip",
        &["LITELLM_TEST_OPENAI_API_KEY"],
    )
    .unwrap() else {
        return;
    };
    assert!(
        env.values().all(|value| !value.is_empty()),
        "e2e::p4_openai_live::containers_roundtrip: a variable is set but empty"
    );
    panic!(
        "e2e::p4_openai_live::containers_roundtrip: the live provider path is not wired yet (Task 27)"
    );
}

// [协调方按推荐裁定 2026-12-07：ruling 174] the multipart form of POST /v1/containers/{id}/files,
// read under the container_files limits and forwarded as multipart to OpenAI.
#[tokio::test]
async fn container_file_multipart_upload_roundtrip() {
    let Some(env) = live::require(
        "e2e::p4_openai_live::container_file_multipart_upload_roundtrip",
        &["LITELLM_TEST_OPENAI_API_KEY"],
    )
    .unwrap() else {
        return;
    };
    assert!(
        env.values().all(|value| !value.is_empty()),
        "e2e::p4_openai_live::container_file_multipart_upload_roundtrip: a variable is set but empty"
    );
    panic!(
        "e2e::p4_openai_live::container_file_multipart_upload_roundtrip: the live provider path is not wired yet (ruling 174 live acceptance)"
    );
}

#[tokio::test]
async fn evals_roundtrip() {
    let Some(env) = live::require(
        "e2e::p4_openai_live::evals_roundtrip",
        &[
            "LITELLM_TEST_OPENAI_API_KEY",
            "LITELLM_TEST_OPENAI_EVAL_MODEL",
        ],
    )
    .unwrap() else {
        return;
    };
    assert!(
        env.values().all(|value| !value.is_empty()),
        "e2e::p4_openai_live::evals_roundtrip: a variable is set but empty"
    );
    panic!(
        "e2e::p4_openai_live::evals_roundtrip: the live provider path is not wired yet (Task 27)"
    );
}

#[tokio::test]
async fn azure_files_roundtrip() {
    let Some(env) = live::require(
        "e2e::p4_openai_live::azure_files_roundtrip",
        &[
            "LITELLM_TEST_AZURE_OPENAI_ENDPOINT",
            "LITELLM_TEST_AZURE_OPENAI_API_KEY",
        ],
    )
    .unwrap() else {
        return;
    };
    assert!(
        env.values().all(|value| !value.is_empty()),
        "e2e::p4_openai_live::azure_files_roundtrip: a variable is set but empty"
    );
    panic!(
        "e2e::p4_openai_live::azure_files_roundtrip: the live provider path is not wired yet (Task 27)"
    );
}
