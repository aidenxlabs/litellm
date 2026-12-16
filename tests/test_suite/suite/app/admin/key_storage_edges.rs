//! A secret backend failure of the key storage reaches its caller as `Store`.

use litellm_app::admin::key_storage::KeyStorageError;

#[test]
fn key_storage_backend_cause_answers_store() {
    assert_eq!(
        KeyStorageError::from_cause(&"vault sealed"),
        KeyStorageError::Store
    );
}
