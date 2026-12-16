use std::os::unix::fs::PermissionsExt as _;

use litellm_cli::store::{CredentialStore, FileStore, StoreError, StoredCredentials};
use litellm_util::secret::SecretValue;

use super::{Home, run_cli, run_cli_with_key, stdout};
use crate::client::fixture::{Reply, Script};

pub(super) fn creds() -> StoredCredentials {
    StoredCredentials {
        client_id: "cid".into(),
        access_token: SecretValue::new("access-secret-1"),
        refresh_token: Some(SecretValue::new("refresh-secret-1")),
        expires_at: 4_000_000_000,
        subject: "u1".into(),
    }
}

fn mode(path: &std::path::Path) -> u32 {
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

/// Gives a directory a test made read-only its owner's 0700 back when dropped, a panicking test
/// included, so the scratch tree stays removable (`rm -rf`) after the run.
struct RestoreWritable(std::path::PathBuf);

impl Drop for RestoreWritable {
    fn drop(&mut self) {
        if let Err(e) = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o700)) {
            eprintln!("{} left read-only: {e}", self.0.display());
        }
    }
}

#[test]
fn file_store_creates_0600_and_refuses_wider_mode() {
    let home = Home::new("cli_file_store_modes");
    let store = FileStore::new(&home.config_dir());
    store.save("default", &creds()).unwrap();
    assert_eq!(mode(store.path()), 0o600);
    assert_eq!(mode(&home.config_dir()), 0o700);
    assert_eq!(store.load("default").unwrap().unwrap().subject, "u1");

    std::fs::set_permissions(store.path(), std::fs::Permissions::from_mode(0o644)).unwrap();
    assert!(matches!(
        store.load("default"),
        Err(StoreError::InsecurePermissions { mode: 0o644, .. })
    ));
    // The refusal does not repair the mode.
    assert_eq!(mode(store.path()), 0o644);
}

#[test]
fn directory_is_0700_and_a_wider_directory_is_refused() {
    let home = Home::new("cli_dir_mode");
    let store = FileStore::new(&home.config_dir());
    store.save("default", &creds()).unwrap();
    std::fs::set_permissions(home.config_dir(), std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(matches!(
        store.load("default"),
        Err(StoreError::InsecurePermissions { .. })
    ));
}

#[test]
fn read_only_home_reports_actionable_error_without_panic() {
    let home = Home::new("cli_read_only_home");
    let store = FileStore::new(&home.config_dir());
    store.save("default", &creds()).unwrap();
    let _restore = RestoreWritable(home.config_dir());
    std::fs::set_permissions(home.config_dir(), std::fs::Permissions::from_mode(0o500)).unwrap();
    let error = store.save("other", &creds()).unwrap_err();
    assert!(matches!(error, StoreError::Unwritable { .. }), "{error}");
    assert!(error.to_string().contains("--config-dir"));
}

#[tokio::test]
async fn api_key_file_is_sent_and_never_copied_to_the_store() {
    let script = Script::start(|_| Reply::json(200, r#"{"caller":"key","teams":[],"orgs":[],"grants":[],"permissions":[],"features":{},"roles":[]}"#)).await;
    let home = Home::new("cli_file_key_no_disk");
    let output = run_cli_with_key(
        &home,
        script.url().as_str(),
        "file-key-secret",
        &[],
        None,
        &["whoami"],
    )
    .await;
    assert!(output.status.success(), "{}", super::stderr(&output));
    assert_eq!(
        script.seen()[0].headers["authorization"],
        "Bearer file-key-secret"
    );
    assert!(!home.config_dir().join("credentials.toml").exists());
    assert!(!stdout(&output).contains("file-key-secret"));
}

#[tokio::test]
async fn api_key_variable_is_ignored_and_the_run_is_not_logged_in() {
    let script = Script::start(|_| Reply::json(200, "{}")).await;
    let home = Home::new("cli_env_key_ignored");
    let output = run_cli(
        &home,
        script.url().as_str(),
        &[("LITELLM_API_KEY", "env-key-secret")],
        None,
        &["whoami"],
    )
    .await;
    assert_eq!(output.status.code(), Some(3), "{}", super::stderr(&output));
    assert!(
        script.seen().is_empty(),
        "no request is sent with a key from the environment"
    );
    assert!(!super::stderr(&output).contains("env-key-secret"));
}

#[tokio::test]
async fn api_key_file_readable_by_others_is_refused_before_any_request() {
    let script = Script::start(|_| Reply::json(200, "{}")).await;
    let home = Home::new("cli_file_key_wide_mode");
    let path = home.api_key_file("wide-key-secret");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
    let path = path.to_str().unwrap().to_owned();
    let output = run_cli(
        &home,
        script.url().as_str(),
        &[],
        None,
        &["--api-key-file", &path, "whoami"],
    )
    .await;
    assert_eq!(output.status.code(), Some(1), "{}", super::stderr(&output));
    assert!(super::stderr(&output).contains("wider than 0600"));
    assert!(!super::stderr(&output).contains("wide-key-secret"));
    assert!(script.seen().is_empty());
    assert_eq!(
        mode(std::path::Path::new(&path)),
        0o644,
        "the mode is not repaired"
    );
}

#[tokio::test]
async fn empty_api_key_file_and_a_second_key_source_are_usage_errors() {
    let script = Script::start(|_| Reply::json(200, "{}")).await;
    let home = Home::new("cli_file_key_usage");
    let path = home.api_key_file("  \n").to_str().unwrap().to_owned();
    let empty = run_cli(
        &home,
        script.url().as_str(),
        &[],
        None,
        &["--api-key-file", &path, "whoami"],
    )
    .await;
    assert_eq!(empty.status.code(), Some(2), "{}", super::stderr(&empty));
    assert!(super::stderr(&empty).contains("--api-key-file read an empty key"));
    let both = run_cli(
        &home,
        script.url().as_str(),
        &[],
        Some("stdin-key-secret\n"),
        &["--api-key-stdin", "--api-key-file", &path, "whoami"],
    )
    .await;
    assert_eq!(both.status.code(), Some(2), "{}", super::stderr(&both));
    assert!(script.seen().is_empty());
}

#[tokio::test]
async fn stdin_api_key_is_used_and_not_stored() {
    let script = Script::start(|_| Reply::json(200, "{}")).await;
    let home = Home::new("cli_stdin_key");
    let output = run_cli(
        &home,
        script.url().as_str(),
        &[],
        Some("stdin-key-secret\n"),
        &["--api-key-stdin", "whoami"],
    )
    .await;
    assert!(output.status.success(), "{}", super::stderr(&output));
    assert_eq!(
        script.seen()[0].headers["authorization"],
        "Bearer stdin-key-secret"
    );
    assert!(!home.config_dir().join("credentials.toml").exists());
}

#[tokio::test]
async fn set_rejects_secret_keys_and_get_never_prints_credentials() {
    let home = Home::new("cli_config_set");
    let store = FileStore::new(&home.config_dir());
    store.save("default", &creds()).unwrap();
    let url = "http://127.0.0.1:1";
    let set = run_cli(
        &home,
        url,
        &[],
        None,
        &["config", "set", "access_token", "x"],
    )
    .await;
    assert_eq!(set.status.code(), Some(1));
    let remote = run_cli(
        &home,
        url,
        &[],
        None,
        &["config", "set", "base_url", "http://example.test"],
    )
    .await;
    assert_ne!(remote.status.code(), Some(0));
    let ok = run_cli(
        &home,
        url,
        &[],
        None,
        &["config", "set", "default_model", "m1"],
    )
    .await;
    assert!(ok.status.success(), "{}", super::stderr(&ok));
    let get = run_cli(&home, url, &[], None, &["config", "get"]).await;
    let text = stdout(&get);
    assert!(text.contains("m1"));
    assert!(!text.contains("access-secret-1") && !text.contains("refresh-secret-1"));
}

#[test]
fn file_store_reports_unreadable_and_malformed_files_without_their_contents() {
    let home = Home::new("cli_file_store_bad_files");
    let store = FileStore::new(&home.config_dir());
    store.save("default", &creds()).unwrap();

    std::fs::write(store.path(), "profiles = [not toml").unwrap();
    let malformed = store.load("default").unwrap_err();
    assert!(
        matches!(malformed, StoreError::Invalid { .. }),
        "{malformed}"
    );

    std::fs::remove_file(store.path()).unwrap();
    std::fs::create_dir(store.path()).unwrap();
    std::fs::set_permissions(store.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    assert!(matches!(
        store.load("default"),
        Err(StoreError::Io {
            kind: std::io::ErrorKind::IsADirectory,
            ..
        })
    ));
}

#[test]
fn file_store_under_a_file_is_an_io_error_not_a_missing_store() {
    let home = Home::new("cli_file_store_under_file");
    std::fs::create_dir_all(&home.root).unwrap();
    let blocker = home.root.join("not-a-dir");
    std::fs::write(&blocker, "x").unwrap();
    let store = FileStore::new(&blocker.join("cfg"));
    assert!(matches!(
        store.load("default"),
        Err(StoreError::Io {
            kind: std::io::ErrorKind::NotADirectory,
            ..
        })
    ));
}

#[test]
fn an_expiry_beyond_the_toml_integer_range_is_refused_and_nothing_is_written() {
    let home = Home::new("cli_file_store_expiry_range");
    let store = FileStore::new(&home.config_dir());
    let mut far = creds();
    far.expires_at = u64::MAX;
    let error = store.save("default", &far).unwrap_err();
    assert!(matches!(error, StoreError::Invalid { .. }), "{error}");
    assert!(!store.path().exists());
}

#[test]
fn a_private_write_to_a_path_without_a_directory_fails_with_an_io_error() {
    let error = litellm_cli::store::write_private(std::path::Path::new(""), b"x").unwrap_err();
    assert!(matches!(error, StoreError::Io { .. }), "{error}");
}

#[tokio::test]
async fn config_unset_removes_the_key_from_the_profile() {
    let home = Home::new("cli_config_unset");
    let url = "http://127.0.0.1:1";
    let set = run_cli(
        &home,
        url,
        &[],
        None,
        &["config", "set", "default_model", "m1"],
    )
    .await;
    assert!(set.status.success(), "{}", super::stderr(&set));
    let unset = run_cli(&home, url, &[], None, &["config", "unset", "default_model"]).await;
    assert!(unset.status.success(), "{}", super::stderr(&unset));
    let get = run_cli(&home, url, &[], None, &["config", "get"]).await;
    assert!(!stdout(&get).contains("m1"), "{}", stdout(&get));
}

mod config_store {
    use std::os::unix::ffi::OsStrExt as _;
    use std::os::unix::fs::PermissionsExt as _;

    use litellm_cli::store::{ConfigStore, Profile, StoreError};

    use super::super::Home;

    #[test]
    fn profile_keys_are_read_and_set_and_an_unknown_key_is_refused() {
        let mut profile = Profile::default();
        profile
            .set("base_url", Some("https://gw.example.test"))
            .unwrap();
        assert_eq!(
            profile.get("base_url").unwrap().as_deref(),
            Some("https://gw.example.test/")
        );
        profile.set("base_url", None).unwrap();
        assert_eq!(profile.get("base_url").unwrap(), None);
        assert!(matches!(
            profile.get("access_token"),
            Err(StoreError::UnknownKey(key)) if key == "access_token"
        ));
        assert!(matches!(
            profile.set("access_token", Some("x")),
            Err(StoreError::UnknownKey(_))
        ));
    }

    #[test]
    fn a_malformed_or_unreadable_config_file_is_an_error() {
        let home = Home::new("cli_config_store_bad_files");
        let dir = home.config_dir();
        std::fs::create_dir_all(&dir).unwrap();
        let store = ConfigStore::new(dir.clone());

        std::fs::write(dir.join("config.toml"), "profiles = [").unwrap();
        assert!(matches!(
            store.profile("default"),
            Err(StoreError::Invalid { .. })
        ));

        std::fs::remove_file(dir.join("config.toml")).unwrap();
        std::fs::create_dir(dir.join("config.toml")).unwrap();
        assert!(matches!(
            store.default_profile_name(),
            Err(StoreError::Io {
                kind: std::io::ErrorKind::IsADirectory,
                ..
            })
        ));
    }

    #[test]
    fn a_profile_that_cannot_be_written_as_toml_leaves_the_file_unchanged() {
        let home = Home::new("cli_config_store_unwritable_value");
        let dir = home.config_dir();
        let store = ConfigStore::new(dir.clone());
        store
            .update("default", |p| p.set("default_model", Some("m1")))
            .unwrap();
        let before = std::fs::read_to_string(dir.join("config.toml")).unwrap();
        let error = store
            .update("default", |p| {
                p.ca_bundle = Some(std::ffi::OsStr::from_bytes(b"/ca/\xff.pem").into());
                Ok(())
            })
            .unwrap_err();
        assert!(matches!(error, StoreError::Invalid { .. }), "{error}");
        assert_eq!(
            std::fs::read_to_string(dir.join("config.toml")).unwrap(),
            before
        );
        let mode = std::fs::metadata(dir.join("config.toml"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
    }
}

mod keyring_store {
    use std::cell::RefCell;
    use std::collections::BTreeMap;
    use std::rc::Rc;

    use litellm_cli::store::{
        BackendError, CredentialStore, FileStore, KeyringStore, SavedKey, SecretBackend,
        StoreError, config_dir,
    };
    use litellm_util::secret::SecretValue;

    use super::super::{FixedEnv, Home};
    use super::creds;

    struct Unavailable;

    impl SecretBackend for Unavailable {
        fn get(&self, _: &str) -> Result<Option<String>, BackendError> {
            Err(BackendError::Unavailable)
        }
        fn set(&self, _: &str, _: &str) -> Result<(), BackendError> {
            Err(BackendError::Unavailable)
        }
        fn delete(&self, _: &str) -> Result<(), BackendError> {
            Err(BackendError::Unavailable)
        }
    }

    #[derive(Clone, Default)]
    struct Memory(Rc<RefCell<BTreeMap<String, String>>>);

    impl SecretBackend for Memory {
        fn get(&self, account: &str) -> Result<Option<String>, BackendError> {
            Ok(self.0.borrow().get(account).cloned())
        }
        fn set(&self, account: &str, value: &str) -> Result<(), BackendError> {
            self.0
                .borrow_mut()
                .insert(account.to_owned(), value.to_owned());
            Ok(())
        }
        fn delete(&self, account: &str) -> Result<(), BackendError> {
            self.0.borrow_mut().remove(account);
            Ok(())
        }
    }

    fn store(
        home: &Home,
        backend: impl SecretBackend + 'static,
    ) -> (KeyringStore, Rc<RefCell<Vec<String>>>) {
        let notices = Rc::new(RefCell::new(Vec::new()));
        let sink = Rc::clone(&notices);
        let store = KeyringStore::new(
            Box::new(backend),
            FileStore::new(&home.config_dir()),
            Box::new(move |text| sink.borrow_mut().push(text.to_owned())),
        );
        (store, notices)
    }

    #[test]
    fn keyring_unavailable_falls_back_to_file_with_one_notice() {
        let home = Home::new("cli_keyring_fallback");
        let (store, notices) = store(&home, Unavailable);
        store.save("default", &creds()).unwrap();
        store
            .save_key(
                "default",
                "integration:claude:h",
                &SavedKey {
                    secret: SecretValue::new("k"),
                    expires_at: Some(9),
                },
            )
            .unwrap();
        assert_eq!(store.load("default").unwrap().unwrap().subject, "u1");
        assert_eq!(
            store
                .load_key("default", "integration:claude:h")
                .unwrap()
                .unwrap()
                .expires_at,
            Some(9)
        );
        assert!(home.config_dir().join("credentials.toml").exists());
        assert_eq!(notices.borrow().len(), 1, "{:?}", notices.borrow());
        assert!(notices.borrow()[0].contains("credentials.toml"));
        store.delete("default").unwrap();
        assert!(store.load("default").unwrap().is_none());
    }

    #[test]
    fn keyring_holds_the_credentials_and_leaves_no_file_copy() {
        let home = Home::new("cli_keyring_primary");
        let file = FileStore::new(&home.config_dir());
        // A copy an earlier fallback left behind must not outlive the move into the keyring.
        file.save("default", &creds()).unwrap();
        let memory = Memory::default();
        let (store, notices) = store(&home, memory.clone());
        store.save("default", &creds()).unwrap();
        assert!(file.load("default").unwrap().is_none());
        assert!(notices.borrow().is_empty());
        assert_eq!(
            store
                .load("default")
                .unwrap()
                .unwrap()
                .access_token
                .expose(),
            "access-secret-1"
        );
        assert_eq!(memory.0.borrow().len(), 1);
        store.delete("default").unwrap();
        assert!(memory.0.borrow().is_empty());
    }

    /// A keyring that answers every call with a failure other than "unavailable".
    struct Failing;

    impl SecretBackend for Failing {
        fn get(&self, _: &str) -> Result<Option<String>, BackendError> {
            Err(BackendError::Other("keychain locked".into()))
        }
        fn set(&self, _: &str, _: &str) -> Result<(), BackendError> {
            Err(BackendError::Other("keychain locked".into()))
        }
        fn delete(&self, _: &str) -> Result<(), BackendError> {
            Err(BackendError::Other("keychain locked".into()))
        }
    }

    #[test]
    fn a_keyring_failure_is_an_error_and_never_a_silent_file_fallback() {
        let home = Home::new("cli_keyring_failing");
        let (store, notices) = store(&home, Failing);
        let invalid = |result: Result<(), StoreError>| match result {
            Err(StoreError::Invalid { path, reason }) => {
                assert_eq!(path, std::path::PathBuf::from("default:oauth"));
                assert_eq!(reason, "keychain locked");
            }
            other => panic!("{other:?}"),
        };
        invalid(store.load("default").map(drop));
        invalid(store.save("default", &creds()));
        invalid(store.delete("default"));
        assert!(notices.borrow().is_empty());
        assert!(!home.config_dir().join("credentials.toml").exists());
    }

    #[test]
    fn keyring_holds_saved_keys_and_a_malformed_entry_is_refused() {
        let home = Home::new("cli_keyring_keys");
        let memory = Memory::default();
        let (store, notices) = store(&home, memory.clone());
        store
            .save_key(
                "default",
                "integration:codex:h",
                &SavedKey {
                    secret: SecretValue::new("sk-saved"),
                    expires_at: Some(42),
                },
            )
            .unwrap();
        let loaded = store
            .load_key("default", "integration:codex:h")
            .unwrap()
            .unwrap();
        assert_eq!(loaded.secret.expose(), "sk-saved");
        assert_eq!(loaded.expires_at, Some(42));
        assert!(!home.config_dir().join("credentials.toml").exists());
        assert!(notices.borrow().is_empty());

        memory
            .0
            .borrow_mut()
            .insert("default:key:broken".to_owned(), "not json".to_owned());
        assert!(matches!(
            store.load_key("default", "broken"),
            Err(StoreError::Invalid { path, .. }) if path.as_path() == std::path::Path::new("default:key:broken")
        ));
    }

    #[test]
    fn the_config_dir_flag_wins_and_the_config_dir_variable_is_ignored() {
        let both = FixedEnv::of(&[("LITELLM_CONFIG_DIR", "/x/cfg"), ("HOME", "/h")]);
        assert_eq!(
            config_dir(None, &both).unwrap(),
            std::path::PathBuf::from("/h/.config/litellm")
        );
        assert_eq!(
            config_dir(Some(std::path::Path::new("/flag/cfg")), &both).unwrap(),
            std::path::PathBuf::from("/flag/cfg")
        );
        assert!(matches!(
            config_dir(None, &FixedEnv::of(&[("LITELLM_CONFIG_DIR", "/x/cfg")])),
            Err(StoreError::NoHome)
        ));
        assert_eq!(
            config_dir(Some(std::path::Path::new("/flag/cfg")), &FixedEnv::of(&[])).unwrap(),
            std::path::PathBuf::from("/flag/cfg")
        );
    }
}
