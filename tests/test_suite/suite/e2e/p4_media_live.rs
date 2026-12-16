//! The media families against real providers (plan P4 Task 21, E-LIVE-1): images, audio,
//! moderations, rerank and OCR settled on the upstream's own usage bytes. Without the variables
//! the cases are skipped and recorded in `skipped.tsv`; the acceptance rows stay "implementing"
//! until they run.

use litellm_test_suite::live;

#[tokio::test]
async fn image_generation_openai() {
    let Some(env) = live::require(
        "e2e::p4_media_live::image_generation_openai",
        &[
            "LITELLM_TEST_OPENAI_API_KEY",
            "LITELLM_TEST_OPENAI_IMAGE_MODEL",
        ],
    )
    .unwrap() else {
        return;
    };
    assert!(
        env.values().all(|value| !value.is_empty()),
        "e2e::p4_media_live::image_generation_openai: a variable is set but empty"
    );
    panic!(
        "e2e::p4_media_live::image_generation_openai: the live provider path is not wired yet (Task 21d, Task 27)"
    );
}

#[tokio::test]
async fn transcription_openai() {
    let Some(env) = live::require(
        "e2e::p4_media_live::transcription_openai",
        &[
            "LITELLM_TEST_OPENAI_API_KEY",
            "LITELLM_TEST_OPENAI_TRANSCRIPTION_MODEL",
            "LITELLM_TEST_OPENAI_AUDIO_FILE",
        ],
    )
    .unwrap() else {
        return;
    };
    assert!(
        env.values().all(|value| !value.is_empty()),
        "e2e::p4_media_live::transcription_openai: a variable is set but empty"
    );
    panic!(
        "e2e::p4_media_live::transcription_openai: the live provider path is not wired yet (Task 21d, Task 27)"
    );
}

#[tokio::test]
async fn speech_openai() {
    let Some(env) = live::require(
        "e2e::p4_media_live::speech_openai",
        &[
            "LITELLM_TEST_OPENAI_API_KEY",
            "LITELLM_TEST_OPENAI_SPEECH_MODEL",
        ],
    )
    .unwrap() else {
        return;
    };
    assert!(
        env.values().all(|value| !value.is_empty()),
        "e2e::p4_media_live::speech_openai: a variable is set but empty"
    );
    panic!(
        "e2e::p4_media_live::speech_openai: the live provider path is not wired yet (Task 21d, Task 27)"
    );
}

#[tokio::test]
async fn moderations_openai() {
    let Some(env) = live::require(
        "e2e::p4_media_live::moderations_openai",
        &[
            "LITELLM_TEST_OPENAI_API_KEY",
            "LITELLM_TEST_OPENAI_MODERATION_MODEL",
        ],
    )
    .unwrap() else {
        return;
    };
    assert!(
        env.values().all(|value| !value.is_empty()),
        "e2e::p4_media_live::moderations_openai: a variable is set but empty"
    );
    panic!(
        "e2e::p4_media_live::moderations_openai: the live provider path is not wired yet (Task 21d, Task 27)"
    );
}

#[tokio::test]
async fn rerank_cohere() {
    let Some(env) = live::require(
        "e2e::p4_media_live::rerank_cohere",
        &[
            "LITELLM_TEST_COHERE_API_KEY",
            "LITELLM_TEST_COHERE_RERANK_MODEL",
        ],
    )
    .unwrap() else {
        return;
    };
    assert!(
        env.values().all(|value| !value.is_empty()),
        "e2e::p4_media_live::rerank_cohere: a variable is set but empty"
    );
    panic!("e2e::p4_media_live::rerank_cohere: the live provider path is not wired yet (Task 27)");
}

#[tokio::test]
async fn ocr_mistral() {
    let Some(env) = live::require(
        "e2e::p4_media_live::ocr_mistral",
        &[
            "LITELLM_TEST_MISTRAL_API_KEY",
            "LITELLM_TEST_MISTRAL_OCR_MODEL",
        ],
    )
    .unwrap() else {
        return;
    };
    assert!(
        env.values().all(|value| !value.is_empty()),
        "e2e::p4_media_live::ocr_mistral: a variable is set but empty"
    );
    panic!("e2e::p4_media_live::ocr_mistral: the live provider path is not wired yet (Task 27)");
}
