//! The Gemini and Anthropic adapters against the real APIs (plan P4 Task 21e, E-LIVE-1):
//! generateContent with its stream, the Live API and skills, with the upstream's own bytes.
//! Without the variables the cases are skipped and recorded in `skipped.tsv`; the acceptance rows
//! stay "implementing" until they run.

use litellm_test_suite::live;

#[tokio::test]
async fn gemini_generate_content_stream() {
    let Some(env) = live::require(
        "e2e::p4_native_live::gemini_generate_content_stream",
        &["LITELLM_TEST_GEMINI_API_KEY", "LITELLM_TEST_GEMINI_MODEL"],
    )
    .unwrap() else {
        return;
    };
    assert!(
        env.values().all(|value| !value.is_empty()),
        "e2e::p4_native_live::gemini_generate_content_stream: a variable is set but empty"
    );
    panic!(
        "e2e::p4_native_live::gemini_generate_content_stream: the live provider path is not wired yet (Task 27)"
    );
}

#[tokio::test]
async fn gemini_live_session() {
    let Some(env) = live::require(
        "e2e::p4_native_live::gemini_live_session",
        &[
            "LITELLM_TEST_GEMINI_API_KEY",
            "LITELLM_TEST_GEMINI_LIVE_MODEL",
        ],
    )
    .unwrap() else {
        return;
    };
    assert!(
        env.values().all(|value| !value.is_empty()),
        "e2e::p4_native_live::gemini_live_session: a variable is set but empty"
    );
    panic!(
        "e2e::p4_native_live::gemini_live_session: the live provider path is not wired yet (Task 27)"
    );
}

#[tokio::test]
async fn anthropic_skill_roundtrip() {
    let Some(env) = live::require(
        "e2e::p4_native_live::anthropic_skill_roundtrip",
        &["LITELLM_TEST_ANTHROPIC_API_KEY"],
    )
    .unwrap() else {
        return;
    };
    assert!(
        env.values().all(|value| !value.is_empty()),
        "e2e::p4_native_live::anthropic_skill_roundtrip: a variable is set but empty"
    );
    panic!(
        "e2e::p4_native_live::anthropic_skill_roundtrip: the live provider path is not wired yet (Task 27)"
    );
}
