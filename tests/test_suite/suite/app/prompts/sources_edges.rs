//! The fixed words of prompt source failures and how store failures become them.

use litellm_app::prompts::PromptSourceError;
use litellm_ports::platform::PromptRepoError;

#[test]
fn each_prompt_source_failure_has_its_fixed_status_word() {
    for (error, code) in [
        (PromptSourceError::NoSource, "invalid_source_config"),
        (PromptSourceError::InvalidRef, "invalid_ref"),
        (PromptSourceError::Unavailable, "source_unavailable"),
        (PromptSourceError::InvalidContent, "invalid_content"),
        (PromptSourceError::Store, "store_failed"),
    ] {
        assert_eq!(error.code(), code);
    }
}

#[test]
fn a_failing_credential_store_is_an_unavailable_source() {
    assert_eq!(
        PromptSourceError::from_cause(&"credential store timed out"),
        PromptSourceError::Unavailable
    );
}

#[test]
fn a_missing_prompt_has_no_source_and_other_store_failures_are_store_failures() {
    assert_eq!(
        PromptSourceError::from(PromptRepoError::NotFound),
        PromptSourceError::NoSource
    );
    for error in [
        PromptRepoError::Db("connection reset".to_owned()),
        PromptRepoError::VersionConflict,
        PromptRepoError::DuplicateName,
    ] {
        assert_eq!(PromptSourceError::from(error), PromptSourceError::Store);
    }
}
