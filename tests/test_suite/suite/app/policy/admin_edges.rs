//! A store or dry-run failure of the policy admin reaches its caller as `Unavailable`.

use litellm_app::policy::admin::PolicyError;

#[test]
fn policy_store_cause_answers_unavailable_without_its_text() {
    let error = PolicyError::from_cause(&"relation policies is locked");
    assert_eq!(error, PolicyError::Unavailable);
    assert_eq!(error.to_string(), "the service is unavailable");
}
