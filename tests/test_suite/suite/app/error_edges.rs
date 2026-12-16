//! The pipeline error of the application layer (design §6.5): a fault answered with its fixed
//! reason, the guardrail binding errors it takes over, and the client side of a binding error.

use litellm_app::auth::AuthError;
use litellm_app::error::AppError;
use litellm_app::guardrails::resolver::GuardrailBindError;
use litellm_app::guardrails::view::GuardrailProtocolUnsupported;
use litellm_domain::ids::GuardrailId;
use litellm_domain::license::feature::FeatureId;
use litellm_ports::provider::Protocol;
use ulid::Ulid;

#[test]
fn a_fault_is_answered_as_an_internal_error_with_its_fixed_reason() {
    let error = AppError::from_fault("the job store failed", &"connection reset by peer");
    assert!(
        matches!(error, AppError::Internal("the job store failed")),
        "{error:?}"
    );
    assert!(!error.is_client_fault());
    assert!(!error.client_message().contains("connection reset"));
}

#[test]
fn a_license_or_protocol_binding_error_becomes_its_own_application_error() {
    let licensed = AppError::from(GuardrailBindError::LicenseRequired {
        feature: FeatureId::EmailEvents,
    });
    assert!(
        matches!(
            licensed,
            AppError::Auth(AuthError::LicenseRequired {
                feature: FeatureId::EmailEvents
            })
        ),
        "{licensed:?}"
    );
    let unsupported = AppError::from(GuardrailBindError::ProtocolUnsupported(
        GuardrailProtocolUnsupported(Protocol::Embeddings),
    ));
    assert!(
        matches!(
            unsupported,
            AppError::GuardrailProtocolUnsupported(GuardrailProtocolUnsupported(
                Protocol::Embeddings
            ))
        ),
        "{unsupported:?}"
    );
}

#[test]
fn a_binding_error_is_the_callers_fault_only_below_500_and_only_then_shows_its_text() {
    let unknown = AppError::from(GuardrailBindError::UnknownGuardrail {
        name: "pii-check".to_owned(),
    });
    assert!(matches!(unknown, AppError::GuardrailBind(_)), "{unknown:?}");
    assert!(unknown.is_client_fault());
    assert_eq!(unknown.client_message(), "no such guardrail `pii-check`");

    let invalid = AppError::from(GuardrailBindError::InvalidInstance {
        guardrail: GuardrailId::new(Ulid::new()),
    });
    assert!(matches!(invalid, AppError::GuardrailBind(_)), "{invalid:?}");
    assert!(!invalid.is_client_fault());
    assert_eq!(
        invalid.client_message(),
        "the guardrail check is temporarily unavailable"
    );
}
