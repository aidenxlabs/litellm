//! The repository failures of the tenancy store that the management API answers with their own
//! codes: a replayed idempotency key, an unlicensed feature named by its id, a validation reason
//! passed on as the request's fault, and the provider copies that block an organization delete.

use litellm_app::admin::failure::AdminFailure;
use litellm_app::admin::scope::failure;
use litellm_domain::license::feature::FeatureId;
use litellm_ports::tenancy::TenancyError;

#[test]
fn tenancy_refusals_keep_their_own_code_and_reason() {
    assert_eq!(
        failure(TenancyError::IdempotencyMismatch),
        AdminFailure::IdempotencyMismatch
    );
    assert_eq!(
        failure(TenancyError::LicenseRequired {
            feature: FeatureId::UiCustomization,
        }),
        AdminFailure::LicenseRequired {
            feature: "ui_customization".to_owned(),
        }
    );
    assert_eq!(
        failure(TenancyError::Validation("the name is empty".to_owned())),
        AdminFailure::InvalidRequest {
            reason: "the name is empty".to_owned(),
        }
    );
    assert_eq!(
        failure(TenancyError::ResourceBindings {
            count: 2,
            kinds: vec!["vector_store".to_owned(), "file".to_owned()],
        }),
        AdminFailure::ResourceBindings {
            count: 2,
            kinds: vec!["vector_store".to_owned(), "file".to_owned()],
        }
    );
    assert_eq!(
        failure(TenancyError::Conflict("the name is taken".to_owned())),
        AdminFailure::Conflict
    );
    assert_eq!(
        failure(TenancyError::Conflict("stale version 3".to_owned())),
        AdminFailure::VersionConflict
    );
}
