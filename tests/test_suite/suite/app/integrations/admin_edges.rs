//! The fixed public codes and messages of the integration management errors (design §8.19.3):
//! every invalid-field and conflict reason maps to one code and one message, and an export store
//! failure is answered as unavailable.

use std::collections::BTreeSet;

use litellm_app::integrations::{ConflictReason, ExportRunError, InvalidReason};

#[test]
fn every_invalid_reason_has_its_own_code_and_message() {
    let cases = [
        (
            InvalidReason::Name,
            "invalid_name",
            "the name must be 1 to 128 printable characters",
        ),
        (
            InvalidReason::Kind,
            "unknown_kind",
            "the integration kind is not known",
        ),
        (
            InvalidReason::ScopeNotAllowed,
            "scope_not_allowed",
            "this integration kind cannot be created at that scope",
        ),
        (
            InvalidReason::Config,
            "invalid_config",
            "the configuration does not match the kind's schema",
        ),
        (
            InvalidReason::InlineSecret,
            "inline_secret",
            "secrets belong in a credential, not in the configuration",
        ),
        (
            InvalidReason::SecretReference,
            "secret_reference_not_allowed",
            "external secret references are not allowed here",
        ),
        (
            InvalidReason::EndpointMissing,
            "endpoint_missing",
            "the configuration has no valid endpoint",
        ),
        (
            InvalidReason::EndpointRefused,
            "endpoint_refused",
            "the endpoint is not allowed",
        ),
        (
            InvalidReason::HostNotAllowed,
            "host_not_allowed",
            "the endpoint host is not on the platform allow-list",
        ),
        (
            InvalidReason::Credential,
            "credential_unavailable",
            "the credential is not available to this integration",
        ),
        (
            InvalidReason::CredentialOrigin,
            "credential_origin_not_allowed",
            "the endpoint is not an allowed origin of the credential",
        ),
        (
            InvalidReason::EventKind,
            "unknown_event_kind",
            "the event kind is not known",
        ),
        (
            InvalidReason::SuppressInheritedScope,
            "suppress_inherited_needs_key_scope",
            "suppress_inherited applies to key-level integrations only",
        ),
        (
            InvalidReason::IdempotencyKey,
            "invalid_idempotency_key",
            "the idempotency key must be 1 to 255 visible characters",
        ),
        (
            InvalidReason::Policy,
            "invalid_logging_policy",
            "the logging policy is not valid",
        ),
        (
            InvalidReason::Categories,
            "invalid_data_categories",
            "the data categories are not valid",
        ),
        (
            InvalidReason::RewindAhead,
            "rewind_ahead_of_cursor",
            "the target is ahead of the cursor",
        ),
        (
            InvalidReason::Limit,
            "invalid_limit",
            "the page size is outside the allowed range",
        ),
    ];
    for (reason, code, message) in cases {
        assert_eq!(reason.code(), code, "{reason:?}");
        assert_eq!(reason.message(), message, "{reason:?}");
    }
    let codes: BTreeSet<&str> = cases.iter().map(|(reason, _, _)| reason.code()).collect();
    assert_eq!(codes.len(), cases.len(), "no two reasons share a code");
}

#[test]
fn every_conflict_reason_has_its_own_code_and_message() {
    let cases = [
        (
            ConflictReason::NameTaken,
            "name_taken",
            "an integration with this name already exists",
        ),
        (
            ConflictReason::Changed,
            "changed_concurrently",
            "the integration changed while the request was handled",
        ),
        (
            ConflictReason::RewindBeyondRetention,
            "rewind_beyond_retention",
            "the target is older than the retained event log",
        ),
        (
            ConflictReason::NoDriver,
            "no_driver",
            "no driver serves this integration",
        ),
        (
            ConflictReason::NotScheduled,
            "not_scheduled",
            "this integration is not a scheduled export",
        ),
        (
            ConflictReason::ExportRunning,
            "export_running",
            "an export of this integration is running",
        ),
        (
            ConflictReason::ExportPaused,
            "export_paused",
            "this export is paused, resume the integration first",
        ),
    ];
    for (reason, code, message) in cases {
        assert_eq!(reason.code(), code, "{reason:?}");
        assert_eq!(reason.message(), message, "{reason:?}");
    }
}

#[test]
fn an_export_store_failure_is_answered_as_unavailable() {
    assert_eq!(
        ExportRunError::from_cause(&"the export table is locked"),
        ExportRunError::Unavailable
    );
    assert_eq!(
        ExportRunError::Unavailable.to_string(),
        "the export store is unavailable"
    );
}
