//! A self-lockout risk is answered as `Lockout` with the caller's address and the allowlist that
//! would exclude it.

use litellm_app::admin::failure::AdminFailure;
use litellm_app::admin::lockout::LockoutRisk;

#[test]
fn lockout_risk_names_the_address_and_the_allowlist() {
    let failure = AdminFailure::from(LockoutRisk {
        client_ip: "203.0.113.9".to_owned(),
        allowlist: vec!["198.51.100.0/24".to_owned()],
    });
    assert_eq!(
        failure,
        AdminFailure::Lockout {
            client_ip: "203.0.113.9".to_owned(),
            allowlist: vec!["198.51.100.0/24".to_owned()],
        }
    );
}
