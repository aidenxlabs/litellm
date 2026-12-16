//! The names of the checks a search tool probe reports (design §8.23.9).

use litellm_app::inference::search::ProbeCheck;

#[test]
fn every_probe_check_has_its_wire_name() {
    assert_eq!(ProbeCheck::Provider.name(), "provider");
    assert_eq!(ProbeCheck::BaseUrl.name(), "base_url");
    assert_eq!(ProbeCheck::Price.name(), "price");
    assert_eq!(ProbeCheck::Credential.name(), "credential");
}
