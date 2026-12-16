//! How the memory administration answers the failures of its store.

use litellm_app::platform::memory::MemoryAdminError;
use litellm_ports::platform::MemoryRepoError;

#[test]
fn a_missing_row_is_not_found_and_every_other_store_failure_is_unavailable() {
    assert_eq!(
        MemoryAdminError::from(MemoryRepoError::NotFound),
        MemoryAdminError::NotFound
    );
    for error in [
        MemoryRepoError::Db("connection reset".to_owned()),
        MemoryRepoError::DuplicateKey,
        MemoryRepoError::UnknownScope,
    ] {
        assert_eq!(MemoryAdminError::from(error), MemoryAdminError::Unavailable);
    }
}
