//! How the search tool service reads a store failure (design §8.23.9): a database error is an
//! unavailable service, never a detail the caller sees.

use litellm_app::inference::search::SearchToolError;
use litellm_domain::platform::search::FallbacksInvalid;
use litellm_ports::platform::SearchRepoError;

#[test]
fn store_failures_map_onto_the_service_errors() {
    for (stored, expected) in [
        (SearchRepoError::NotFound, SearchToolError::NotFound),
        (
            SearchRepoError::DanglingReference,
            SearchToolError::NotFound,
        ),
        (SearchRepoError::DuplicateName, SearchToolError::Duplicate),
        (
            SearchRepoError::VersionConflict,
            SearchToolError::VersionConflict,
        ),
        (
            SearchRepoError::CredentialNotUsable,
            SearchToolError::CredentialNotUsable,
        ),
        (
            SearchRepoError::Fallbacks(FallbacksInvalid::Cycle),
            SearchToolError::InvalidFallbacks(FallbacksInvalid::Cycle),
        ),
        (
            SearchRepoError::Db("relation does not exist".to_owned()),
            SearchToolError::Unavailable,
        ),
    ] {
        assert_eq!(SearchToolError::from(stored), expected);
    }
}
