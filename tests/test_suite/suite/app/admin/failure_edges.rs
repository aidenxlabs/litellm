//! A store or seal failure reaches the management API as `Persistence`, whatever its cause says.

use litellm_app::admin::failure::AdminFailure;

#[test]
fn store_and_seal_causes_answer_persistence_without_their_text() {
    let cause = "connection reset by 10.0.0.7";
    let transient = AdminFailure::from_cause(&cause);
    let fault = AdminFailure::from_fault(&cause);
    assert_eq!(transient, AdminFailure::Persistence);
    assert_eq!(fault, AdminFailure::Persistence);
    assert!(!transient.to_string().contains("10.0.0.7"));
}
