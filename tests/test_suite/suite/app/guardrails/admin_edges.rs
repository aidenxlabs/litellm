//! How a failed store reaches the guardrail management caller.

use litellm_app::guardrails::admin::GuardrailAdminError;

#[test]
fn a_store_failure_cause_is_answered_as_unavailable() {
    let error = GuardrailAdminError::from_cause(&"connection reset by peer");
    assert_eq!(error, GuardrailAdminError::Unavailable);
    assert_eq!(error.to_string(), "unavailable");
}
