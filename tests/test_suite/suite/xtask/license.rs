use std::borrow::Cow;
use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};

use ::xtask::deps::{CrateGraph, Violation, cargo_metadata, check as check_deps};
use ::xtask::license_keys::{
    LicenseKeysError, SignArgs, Verified, check, check_key_tables, check_server_closure,
    pin_from_file, sign, verify,
};
use cryptoki::context::{CInitializeArgs, CInitializeFlags, Pkcs11};
use cryptoki::error::{Error as CkError, RvError};
use cryptoki::mechanism::Mechanism;
use cryptoki::object::{Attribute, KeyType as CkKeyType, ObjectClass};
use cryptoki::session::{Session, UserType};
use cryptoki::types::AuthPin;
use jiff::Timestamp;
use litellm_domain::license::document::{KeyPurpose, LICENSE_FORMAT};
use litellm_infra_license::{Ed25519Verifier, KeySetError, TrustedKey, TrustedKeys};
use litellm_license_signer::{Ed25519Signer, Pkcs11Signer, SignError, sign_license, sign_srl};
use litellm_ports::license::{LicenseRejection, LicenseVerifier};
use litellm_test_suite::license_keys::{TestKey, TestKeys, TestSigner};
use litellm_test_suite::{dist_dir, live, workspace_root};
use litellm_util::secret::SecretValue;
use serde_json::{Value, json};

const LICENSE_ID: &str = "01JGZ0000000000000000000AB";

fn keys() -> TestKeys {
    TestKeys::load().unwrap()
}

fn license_payload(issued_at: &str, limits: Value) -> Vec<u8> {
    serde_json::to_vec(&json!({
        "license_id": LICENSE_ID,
        "licensee": {"name": "Example Licensee", "contact": "ops@example.invalid"},
        "issued_at": issued_at,
        "not_before": "2026-01-01T00:00:00Z",
        "expires_at": "2026-12-01T00:00:00Z",
        "features": ["scim"],
        "limits": limits,
    }))
    .unwrap()
}

fn srl_payload(issued_at: &str) -> Vec<u8> {
    serde_json::to_vec(&json!({
        "srl_id": "srl-9",
        "sequence": 9,
        "issued_at": issued_at,
        "revoked": [{"license_id": LICENSE_ID, "revoked_at": "2026-03-01T00:00:00Z", "reason": "test"}],
    }))
    .unwrap()
}

/// Counts signing operations so tests can prove invalid input never reaches the key.
struct Counting<S> {
    inner: S,
    calls: Cell<u32>,
}

impl<S: Ed25519Signer> Counting<S> {
    fn new(inner: S) -> Counting<S> {
        Counting {
            inner,
            calls: Cell::new(0),
        }
    }
}

impl<S: Ed25519Signer> Ed25519Signer for Counting<S> {
    fn key_id(&self) -> &str {
        self.inner.key_id()
    }
    fn purpose(&self) -> KeyPurpose {
        self.inner.purpose()
    }
    fn public_key(&self) -> [u8; 32] {
        self.inner.public_key()
    }
    fn sign(&self, message: &[u8]) -> Result<[u8; 64], SignError> {
        self.calls.set(self.calls.get() + 1);
        self.inner.sign(message)
    }
}

/// A signer whose device returns a corrupted signature.
struct Corrupting(TestSigner);

impl Ed25519Signer for Corrupting {
    fn key_id(&self) -> &str {
        self.0.key_id()
    }
    fn purpose(&self) -> KeyPurpose {
        self.0.purpose()
    }
    fn public_key(&self) -> [u8; 32] {
        self.0.public_key()
    }
    fn sign(&self, message: &[u8]) -> Result<[u8; 64], SignError> {
        let mut signature = self.0.sign(message)?;
        signature[0] ^= 0x01;
        Ok(signature)
    }
}

fn signer(keys: &TestKeys, key_id: &str) -> (TestSigner, TrustedKey) {
    let key: &TestKey = keys.key(key_id).unwrap();
    (key.signer(), key.trusted_key())
}

#[test]
fn signed_license_and_srl_verify_through_the_task_10_verifier() {
    let keys = keys();
    let verifier = Ed25519Verifier::new(keys.trusted().unwrap());

    let (lic, lic_key) = signer(&keys, "lic-test-a");
    let payload = license_payload("2026-01-02T00:00:00Z", json!({"max_users": 10}));
    let envelope = sign_license(&payload, &lic, &lic_key).unwrap();
    let verified = verifier.verify_license(&envelope).unwrap();
    assert_eq!(verified.key_id, "lic-test-a");
    assert_eq!(verified.parsed.license_id.to_string(), LICENSE_ID);
    assert_eq!(verified.parsed.limits.max_users, Some(10));

    let (srl, srl_key) = signer(&keys, "srl-test-a");
    let envelope = sign_srl(&srl_payload("2026-01-02T00:00:00Z"), &srl, &srl_key).unwrap();
    let verified = verifier.verify_srl(&envelope).unwrap();
    assert_eq!(verified.key_id, "srl-test-a");
    assert_eq!(verified.parsed.sequence, 9);
    assert_eq!(
        verifier.verify_license(&envelope),
        Err(LicenseRejection::WrongPurpose)
    );
}

#[test]
fn signer_refuses_a_document_of_the_other_purpose_without_signing() {
    let keys = keys();
    let (srl, srl_key) = signer(&keys, "srl-test-a");
    let srl = Counting::new(srl);
    let payload = license_payload("2026-01-02T00:00:00Z", json!({}));
    assert!(matches!(
        sign_license(&payload, &srl, &srl_key),
        Err(SignError::WrongPurpose {
            signer: KeyPurpose::Srl,
            declared: KeyPurpose::Srl,
            document: KeyPurpose::License
        })
    ));

    let (lic, lic_key) = signer(&keys, "lic-test-a");
    let lic = Counting::new(lic);
    assert!(matches!(
        sign_srl(&srl_payload("2026-01-02T00:00:00Z"), &lic, &lic_key),
        Err(SignError::WrongPurpose {
            signer: KeyPurpose::License,
            declared: KeyPurpose::License,
            document: KeyPurpose::Srl
        })
    ));
    assert_eq!((srl.calls.get(), lic.calls.get()), (0, 0));
}

#[test]
fn declared_key_of_the_other_purpose_is_refused_before_signing() {
    let keys = keys();
    let (srl_key_signer, srl_key) = signer(&keys, "srl-test-a");
    let lying = Counting::new(TestSigner {
        purpose: KeyPurpose::License,
        ..srl_key_signer
    });
    let payload = license_payload("2026-01-02T00:00:00Z", json!({}));
    assert!(matches!(
        sign_license(&payload, &lying, &srl_key),
        Err(SignError::WrongPurpose {
            signer: KeyPurpose::License,
            declared: KeyPurpose::Srl,
            document: KeyPurpose::License
        })
    ));
    assert_eq!(lying.calls.get(), 0);
}

#[test]
fn self_check_rejects_a_wrong_signature() {
    let keys = keys();
    let (lic, lic_key) = signer(&keys, "lic-test-a");
    let payload = license_payload("2026-01-02T00:00:00Z", json!({}));
    assert!(matches!(
        sign_license(&payload, &Corrupting(lic), &lic_key),
        Err(SignError::SelfCheck(_))
    ));
}

#[test]
fn self_check_enforces_the_half_open_signing_window() {
    let keys = keys();
    let (lic, lic_key) = signer(&keys, "lic-test-b");
    let inside = license_payload("2026-12-31T23:59:59Z", json!({}));
    assert!(sign_license(&inside, &lic, &lic_key).is_ok());
    let at_until = license_payload("2027-01-01T00:00:00Z", json!({}));
    assert!(matches!(
        sign_license(&at_until, &lic, &lic_key),
        Err(SignError::SelfCheck(_))
    ));
    let before_from = license_payload("2025-12-31T23:59:59Z", json!({}));
    assert!(matches!(
        sign_license(&before_from, &lic, &lic_key),
        Err(SignError::SelfCheck(_))
    ));
}

#[test]
fn signer_key_must_match_the_declared_key_before_signing() {
    let keys = keys();
    let (lic_a, _) = signer(&keys, "lic-test-a");
    let (_, key_b) = signer(&keys, "lic-test-b");
    let lic_a = Counting::new(lic_a);
    let payload = license_payload("2026-01-02T00:00:00Z", json!({}));
    assert!(matches!(
        sign_license(&payload, &lic_a, &key_b),
        Err(SignError::KeyMismatch)
    ));
    assert_eq!(lic_a.calls.get(), 0);
}

#[test]
fn null_limits_and_invalid_payloads_are_refused_before_signing() {
    let keys = keys();
    let (lic, lic_key) = signer(&keys, "lic-test-a");
    let lic = Counting::new(lic);
    let null_limit = license_payload("2026-01-02T00:00:00Z", json!({"max_teams": null}));
    assert!(matches!(
        sign_license(&null_limit, &lic, &lic_key),
        Err(SignError::NullLimit(name)) if name == "max_teams"
    ));
    assert!(matches!(
        sign_license(b"{\"license_id\": 1}", &lic, &lic_key),
        Err(SignError::Payload(_))
    ));
    let (srl, srl_key) = signer(&keys, "srl-test-a");
    assert!(matches!(
        sign_srl(b"[]", &Counting::new(srl), &srl_key),
        Err(SignError::Payload(_))
    ));
    assert_eq!(lic.calls.get(), 0);
}

#[test]
fn invalid_declared_key_is_refused() {
    let keys = keys();
    let (lic, lic_key) = signer(&keys, "lic-test-a");
    let empty_window = TrustedKey {
        window_until: Some(lic_key.window_from),
        ..lic_key
    };
    assert!(matches!(
        sign_license(
            &license_payload("2026-01-02T00:00:00Z", json!({})),
            &lic,
            &empty_window
        ),
        Err(SignError::InvalidKey(KeySetError::EmptyWindow(_)))
    ));
}

#[test]
fn pkcs11_errors_never_contain_the_pin() {
    let pin = "pin-7d1e-never-printed";
    let dir = dist_dir("license_pkcs11_pin").unwrap();
    let err = Pkcs11Signer::open(
        &dir.join("missing-module.so"),
        "token",
        SecretValue::new(pin),
        "key",
        "lic-hsm".to_owned(),
        KeyPurpose::License,
    )
    .unwrap_err();
    assert!(matches!(err, SignError::Device(_)), "{err:?}");
    assert!(!err.to_string().contains(pin));
    assert!(!format!("{err:?}").contains(pin));
}

fn sign_flags(extra: &[&str]) -> Vec<String> {
    [
        "--payload",
        "p.json",
        "--module",
        "m.so",
        "--token",
        "tok",
        "--key",
        "kl",
        "--key-id",
        "lic-1",
        "--pin-file",
        "pin.txt",
        "--out",
        "o.json",
    ]
    .iter()
    .chain(extra)
    .map(|s| (*s).to_owned())
    .collect()
}

#[test]
fn sign_cli_accepts_no_pin_argument() {
    let args = SignArgs::parse(&sign_flags(&[])).unwrap();
    assert_eq!(args.key_id, "lic-1");
    assert_eq!(args.pin_file, PathBuf::from("pin.txt"));
    assert_eq!(args.keys, None);
    let with_keys = SignArgs::parse(&sign_flags(&["--keys", "k.toml"])).unwrap();
    assert_eq!(with_keys.keys, Some(PathBuf::from("k.toml")));

    let secret = "pin-0451-from-argv";
    for flag in ["--pin", "--pin-env", "-p"] {
        let err = SignArgs::parse(&sign_flags(&[flag, secret])).unwrap_err();
        assert!(matches!(err, LicenseKeysError::Usage(_)), "{flag}: {err:?}");
        assert!(!err.to_string().contains(secret), "{flag}: {err}");
    }
    assert!(matches!(
        SignArgs::parse(&sign_flags(&[])[2..]),
        Err(LicenseKeysError::Usage(_))
    ));
}

#[test]
fn the_pin_comes_from_its_file_without_the_line_break_and_errors_never_show_it() {
    let dir = dist_dir("license_pin_file").unwrap();
    let file = dir.join("pin");
    std::fs::write(&file, "pin-6c2e-from-file\n").unwrap();
    assert_eq!(pin_from_file(&file).unwrap().expose(), "pin-6c2e-from-file");
    std::fs::write(&file, "\r\n").unwrap();
    let empty = pin_from_file(&file).unwrap_err();
    assert!(
        matches!(empty, LicenseKeysError::EmptyPin { .. }),
        "{empty:?}"
    );
    let missing = pin_from_file(&dir.join("absent")).unwrap_err();
    assert!(
        matches!(missing, LicenseKeysError::Io { .. }),
        "{missing:?}"
    );
    std::fs::write(&file, "pin-6c2e-from-file\n").unwrap();
    std::fs::remove_file(&file).unwrap();
    std::fs::create_dir(&file).unwrap();
    let unreadable = pin_from_file(&file).unwrap_err();
    assert!(!unreadable.to_string().contains("pin-6c2e"), "{unreadable}");
}

fn manifest_entry(key_id: &str, purpose: &str, key: &TestKey) -> String {
    format!(
        "[[key]]\nkey_id = \"{key_id}\"\npurpose = \"{purpose}\"\npublic_key = \"{}\"\nwindow_from = \"{}\"\n",
        hex::encode(key.signing_key.verifying_key().to_bytes()),
        key.window_from
    )
}

#[test]
fn verify_cli_checks_an_envelope_against_a_key_manifest() {
    let keys = keys();
    let dir = dist_dir("license_verify_cli").unwrap();
    let manifest = dir.join("keys.toml");
    std::fs::write(
        &manifest,
        manifest_entry("lic-test-a", "license", keys.key("lic-test-a").unwrap()),
    )
    .unwrap();
    let (lic, lic_key) = signer(&keys, "lic-test-a");
    let envelope = sign_license(
        &license_payload("2026-01-02T00:00:00Z", json!({})),
        &lic,
        &lic_key,
    )
    .unwrap();
    let path = dir.join("license.json");
    std::fs::write(&path, &envelope).unwrap();
    assert_eq!(
        verify(&path, &manifest).unwrap(),
        Verified {
            purpose: KeyPurpose::License,
            key_id: "lic-test-a".to_owned()
        }
    );

    let signed = keys
        .sign_envelope(
            LICENSE_FORMAT,
            "lic-test-a",
            &license_payload("2026-01-03T00:00:00Z", json!({})),
        )
        .unwrap();
    let mut tampered = signed;
    let at = tampered.len() - 5;
    tampered[at] = if tampered[at] == b'A' { b'B' } else { b'A' };
    std::fs::write(&path, &tampered).unwrap();
    assert!(matches!(
        verify(&path, &manifest),
        Err(LicenseKeysError::Rejected(_))
    ));
}

#[test]
fn check_passes_on_clean_tree() {
    check(&workspace_root()).unwrap();
}

/// A minimal tree with the real key manifest and test-key fixture, under `dist/test_suite/<case>`.
fn minimal_tree(case: &str, manifest: &str) -> PathBuf {
    let root = dist_dir(case).unwrap();
    let fixture = Path::new("tests/test_suite/fixtures/license/test_keys.toml");
    std::fs::create_dir_all(root.join(fixture).parent().unwrap()).unwrap();
    std::fs::copy(workspace_root().join(fixture), root.join(fixture)).unwrap();
    std::fs::create_dir_all(root.join("config/license")).unwrap();
    std::fs::write(root.join("config/license/production-keys.toml"), manifest).unwrap();
    std::fs::create_dir_all(root.join("crates/x/src")).unwrap();
    std::fs::write(root.join("crates/x/src/lib.rs"), "pub fn clean() {}\n").unwrap();
    root
}

fn real_manifest() -> String {
    std::fs::read_to_string(workspace_root().join("config/license/production-keys.toml")).unwrap()
}

#[rstest::rstest]
#[case::public_key_in_crates("crates/x/src/keys.rs", "public")]
#[case::seed_in_xtask("xtask/src/leak.rs", "seed")]
#[case::uppercase_public_key("crates/x/data/keys.json", "upper")]
#[case::fixture_path_reference("xtask/src/load.rs", "path")]
fn check_fails_when_test_key_leaks_into_crates(#[case] file: &str, #[case] what: &str) {
    let keys = keys();
    let key = keys.key("srl-test-a").unwrap();
    let public = hex::encode(key.signing_key.verifying_key().to_bytes());
    let needle = match what {
        "public" => public,
        "upper" => public.to_uppercase(),
        "seed" => hex::encode(key.signing_key.to_bytes()),
        _ => "tests/test_suite/fixtures/license/test_keys.toml".to_owned(),
    };
    let root = minimal_tree(&format!("license_leak_{what}"), &real_manifest());
    check(&root).unwrap();

    std::fs::create_dir_all(root.join(file).parent().unwrap()).unwrap();
    std::fs::write(root.join(file), format!("const K: &str = \"{needle}\";\n")).unwrap();
    match check(&root) {
        Err(LicenseKeysError::TestKeyInProductionTree { path }) => {
            assert!(path.ends_with(file), "{}", path.display());
        }
        other => panic!("expected TestKeyInProductionTree, got {other:?}"),
    }
}

/// A key that is not in the test fixture, standing in for a production key.
fn release_key(key_id: &'static str, purpose: KeyPurpose) -> TrustedKey {
    TrustedKey {
        key_id: Cow::Borrowed(key_id),
        purpose,
        public_key: ed25519_dalek::SigningKey::from_bytes(&[0x5a; 32])
            .verifying_key()
            .to_bytes(),
        window_from: Timestamp::from_str("2027-01-01T00:00:00Z").unwrap(),
        window_until: Some(Timestamp::from_str("2028-01-01T00:00:00Z").unwrap()),
    }
}

fn toml_entry(key: &TrustedKey) -> String {
    let purpose = match key.purpose {
        KeyPurpose::License => "license",
        KeyPurpose::Srl => "srl",
    };
    let until = key
        .window_until
        .map(|until| format!("window_until = \"{until}\"\n"))
        .unwrap_or_default();
    format!(
        "[[key]]\nkey_id = \"{}\"\npurpose = \"{purpose}\"\npublic_key = \"{}\"\nwindow_from = \"{}\"\n{until}",
        key.key_id,
        hex::encode(key.public_key),
        key.window_from
    )
}

fn embedded(keys: &[TrustedKey]) -> Result<TrustedKeys, KeySetError> {
    TrustedKeys::try_from_table(keys, &[])
}

#[test]
fn check_fails_when_manifest_entries_differ_from_embedded_keys() {
    let shipped = release_key("lic-prod-1", KeyPurpose::License);
    let root = minimal_tree("license_entries_equal", &toml_entry(&shipped));
    check_key_tables(&root, embedded(std::slice::from_ref(&shipped))).unwrap();
    match check(&root) {
        Err(LicenseKeysError::EntryMismatch {
            embedded_only,
            manifest_only,
        }) => {
            assert!(embedded_only.is_empty());
            assert_eq!(manifest_only, vec!["lic-prod-1".to_owned()]);
        }
        other => panic!("expected EntryMismatch, got {other:?}"),
    }
}

#[rstest::rstest]
#[case::test_key_next_to_its_duplicate("duplicate")]
#[case::empty_window("window")]
fn invalid_embedded_table_fails_the_check_instead_of_degrading_to_empty(#[case] kind: &str) {
    let keys = keys();
    let test_key = keys.key("lic-test-a").unwrap().trusted_key();
    let table = match kind {
        "duplicate" => vec![
            test_key.clone(),
            TrustedKey {
                key_id: Cow::Borrowed("lic-prod-1"),
                ..test_key
            },
        ],
        _ => {
            let shipped = release_key("lic-prod-1", KeyPurpose::License);
            vec![TrustedKey {
                window_until: Some(shipped.window_from),
                ..shipped
            }]
        }
    };
    assert_eq!(TrustedKeys::from_table(&table, &[]).entries().count(), 0);
    let root = minimal_tree(&format!("license_invalid_table_{kind}"), &real_manifest());
    let expected = TrustedKeys::try_from_table(&table, &[]).unwrap_err();
    match check_key_tables(&root, embedded(&table)) {
        Err(LicenseKeysError::EmbeddedTable(found)) => assert_eq!(found, expected),
        other => panic!("expected EmbeddedTable, got {other:?}"),
    }
}

#[rstest::rstest]
#[case::key_id("id")]
#[case::purpose("purpose")]
#[case::window_from("from")]
#[case::window_until("until")]
fn same_public_key_with_a_different_entry_fails_the_check(#[case] field: &str) {
    let shipped = release_key("lic-prod-1", KeyPurpose::License);
    let listed = match field {
        "id" => TrustedKey {
            key_id: Cow::Borrowed("lic-prod-9"),
            ..shipped.clone()
        },
        "purpose" => TrustedKey {
            purpose: KeyPurpose::Srl,
            ..shipped.clone()
        },
        "from" => TrustedKey {
            window_from: Timestamp::from_str("2026-12-31T00:00:00Z").unwrap(),
            ..shipped.clone()
        },
        _ => TrustedKey {
            window_until: None,
            ..shipped.clone()
        },
    };
    let root = minimal_tree(&format!("license_entry_{field}"), &toml_entry(&listed));
    match check_key_tables(&root, embedded(&[shipped])) {
        Err(LicenseKeysError::EntryMismatch {
            embedded_only,
            manifest_only,
        }) => {
            assert_eq!(embedded_only, vec!["lic-prod-1".to_owned()]);
            assert_eq!(manifest_only, vec![listed.key_id.into_owned()]);
        }
        other => panic!("expected EntryMismatch, got {other:?}"),
    }
}

#[test]
fn test_key_written_as_a_byte_array_into_a_key_table_fails_the_check() {
    let keys = keys();
    let test_key = keys.key("lic-test-a").unwrap().trusted_key();
    let root = minimal_tree("license_byte_array", &toml_entry(&test_key));
    std::fs::write(
        root.join("crates/x/src/keys.rs"),
        format!(
            "const EMBEDDED: &[[u8; 32]] = &[{:?}];\n",
            test_key.public_key
        ),
    )
    .unwrap();
    let fingerprint = embedded(std::slice::from_ref(&test_key))
        .unwrap()
        .fingerprints()
        .into_iter()
        .next()
        .unwrap();

    for (table, embedded_keys, manifest) in [
        ("embedded", vec![test_key.clone()], toml_entry(&test_key)),
        ("embedded", vec![test_key.clone()], String::new()),
        ("manifest", vec![], toml_entry(&test_key)),
    ] {
        std::fs::write(root.join("config/license/production-keys.toml"), &manifest).unwrap();
        match check_key_tables(&root, embedded(&embedded_keys)) {
            Err(LicenseKeysError::TestKeyInKeySet {
                table: found,
                fingerprint: hit,
            }) => assert_eq!((found, hit.as_str()), (table, fingerprint.as_str())),
            other => panic!("expected TestKeyInKeySet in {table}, got {other:?}"),
        }
    }
    assert!(matches!(
        check(&root),
        Err(LicenseKeysError::TestKeyInKeySet {
            table: "manifest",
            ..
        })
    ));
}

#[test]
fn sign_refuses_a_key_the_release_does_not_embed_before_opening_the_token() {
    let dir = dist_dir("license_sign_not_embedded").unwrap();
    let manifest = dir.join("keys.toml");
    std::fs::write(
        &manifest,
        toml_entry(&release_key("lic-prod-1", KeyPurpose::License)),
    )
    .unwrap();
    let args = |key_id: &str| SignArgs {
        payload: dir.join("missing-payload.json"),
        module: dir.join("missing-module.so"),
        token: "tok".to_owned(),
        key_label: "kl".to_owned(),
        key_id: key_id.to_owned(),
        pin_file: dir.join("unused-pin"),
        out: dir.join("out.json"),
        keys: Some(manifest.clone()),
    };
    let pin = || SecretValue::new("pin-unused");
    assert!(matches!(
        sign(&workspace_root(), &args("lic-prod-1"), KeyPurpose::License, pin()),
        Err(LicenseKeysError::NotEmbedded(id)) if id == "lic-prod-1"
    ));
    assert!(matches!(
        sign(&workspace_root(), &args("lic-prod-2"), KeyPurpose::License, pin()),
        Err(LicenseKeysError::UnknownKey(id)) if id == "lic-prod-2"
    ));
    assert!(!dir.join("out.json").exists());
}

#[rstest::rstest]
#[case::same_key_two_ids("lic-prod-2", "license")]
#[case::same_key_two_purposes("srl-prod-1", "srl")]
fn check_fails_on_a_duplicate_manifest_key(#[case] second_id: &str, #[case] purpose: &str) {
    let keys = keys();
    let key = keys.key("lic-test-b").unwrap();
    let manifest = format!(
        "{}\n{}",
        manifest_entry("lic-prod-1", "license", key),
        manifest_entry(second_id, purpose, key)
    );
    let root = minimal_tree(&format!("license_duplicate_{purpose}"), &manifest);
    assert!(matches!(
        check(&root),
        Err(LicenseKeysError::KeySet(KeySetError::DuplicatePublicKey(id))) if id == second_id
    ));
}

#[test]
fn production_manifest_starts_empty_with_format_comments() {
    let text = real_manifest();
    assert!(
        text.lines()
            .any(|l| l.starts_with("# ") && l.contains("public_key"))
    );
    assert!(
        text.lines()
            .all(|l| l.trim().is_empty() || l.starts_with('#'))
    );
}

#[test]
fn server_closure_excludes_signer() {
    let graph = CrateGraph::from_metadata(&cargo_metadata(&workspace_root()).unwrap()).unwrap();
    let closure = graph.closure("litellm-server");
    assert!(closure.contains("litellm-domain"));
    assert!(!closure.contains("litellm-license-signer"));
    check_server_closure(&graph).unwrap();

    let leaking = CrateGraph::from_edges(
        &[],
        &[
            ("litellm-server", "litellm-app"),
            ("litellm-app", "litellm-infra-license"),
            ("litellm-infra-license", "litellm-license-signer"),
        ],
    );
    assert!(matches!(
        check_server_closure(&leaking),
        Err(LicenseKeysError::SignerInServerClosure)
    ));
}

fn forbidden(from: &str, to: &str) -> Violation {
    Violation::Forbidden {
        from: from.into(),
        to: to.into(),
    }
}

#[rstest::rstest]
#[case("litellm-server")]
#[case("litellm-app")]
#[case("litellm-api-http")]
#[case("litellm-domain")]
#[case("litellm-ports")]
#[case("litellm-infra-license")]
#[case("litellm-infra-postgres")]
fn runtime_crates_must_not_depend_on_the_signer(#[case] runtime: &str) {
    let g = CrateGraph::from_edges(&[], &[(runtime, "litellm-license-signer")]);
    assert_eq!(
        check_deps(&g),
        vec![forbidden(runtime, "litellm-license-signer")]
    );
}

#[test]
fn signer_may_only_reach_util_domain_and_infra_license() {
    let allowed = CrateGraph::from_edges(
        &[],
        &[
            ("xtask", "litellm-license-signer"),
            ("litellm-test-suite", "litellm-license-signer"),
            ("litellm-license-signer", "litellm-util"),
            ("litellm-license-signer", "litellm-domain"),
            ("litellm-license-signer", "litellm-infra-license"),
        ],
    );
    assert_eq!(check_deps(&allowed), vec![]);
    let denied = CrateGraph::from_edges(
        &[],
        &[
            ("litellm-license-signer", "litellm-ports"),
            ("litellm-license-signer", "litellm-infra-http"),
        ],
    );
    assert_eq!(
        check_deps(&denied),
        vec![
            forbidden("litellm-license-signer", "litellm-infra-http"),
            forbidden("litellm-license-signer", "litellm-ports"),
        ]
    );
    let real = CrateGraph::from_metadata(&cargo_metadata(&workspace_root()).unwrap()).unwrap();
    assert_eq!(check_deps(&real), vec![]);
}

const PKCS11_VARS: [&str; 4] = [
    "LITELLM_TEST_PKCS11_MODULE",
    "LITELLM_TEST_PKCS11_TOKEN_LABEL",
    "LITELLM_TEST_PKCS11_PIN",
    "LITELLM_TEST_PKCS11_KEY_LABEL",
];

type LiveEnv = std::collections::BTreeMap<String, String>;

/// PKCS#11 login state belongs to the process and the token: while one case holds a logged-in
/// session, another case's login answers `CKR_USER_ALREADY_LOGGED_IN` (a wrong PIN included), and
/// a provisioning session's session objects are visible to every session. The token cases run one
/// at a time.
static TOKEN_LOCK: Mutex<()> = Mutex::new(());

/// DER OID 1.3.101.112 (Ed25519) and 1.2.840.10045.3.1.7 (P-256), the `CKA_EC_PARAMS` of the
/// provisioned keys.
const ED25519_PARAMS: [u8; 5] = [0x06, 0x03, 0x2b, 0x65, 0x70];
const P256_PARAMS: [u8; 10] = [0x06, 0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07];

/// The key pairs `provision` keeps on the test token, each labelled `<KEY_LABEL><suffix>`.
#[derive(Clone, Copy)]
enum TokenKey {
    /// Sensitive, non-extractable Ed25519 pair: the signing key of the live cases.
    Protected,
    /// Ed25519 pair whose private key is extractable and not sensitive.
    Exportable,
    /// Sensitive, non-extractable P-256 pair: not an Ed25519 key.
    P256,
    /// Ed25519 private key whose public key was a session object, gone once provisioning ends.
    NoPublic,
    /// Ed25519 private key beside a token public key whose `CKA_EC_POINT` holds 16 bytes.
    BadPoint,
}

impl TokenKey {
    const ALL: [TokenKey; 5] = [
        TokenKey::Protected,
        TokenKey::Exportable,
        TokenKey::P256,
        TokenKey::NoPublic,
        TokenKey::BadPoint,
    ];

    fn label(self, env: &LiveEnv) -> String {
        let suffix = match self {
            TokenKey::Protected => "",
            TokenKey::Exportable => "-exportable",
            TokenKey::P256 => "-p256",
            TokenKey::NoPublic => "-no-public",
            TokenKey::BadPoint => "-bad-point",
        };
        format!("{}{suffix}", env["LITELLM_TEST_PKCS11_KEY_LABEL"])
    }
}

/// The live settings and the token lock of a case, after `provision`; `None` when the settings
/// are missing (skipped in `local` mode).
fn token_case(test: &str) -> Option<(MutexGuard<'static, ()>, LiveEnv)> {
    let env = live::require(test, &PKCS11_VARS).unwrap()?;
    let guard = TOKEN_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    provision(&env);
    Some((guard, env))
}

/// Creates on the test token every `TokenKey` that is missing (idempotent: an existing private key
/// or token public key of a label is kept). The session closes on return, so the session public
/// keys of `NoPublic` and `BadPoint` are gone before any case opens the token.
fn provision(env: &LiveEnv) {
    // Kept for the process like the signer's own contexts: dropping the last context of a module
    // unloads it, and SoftHSM2's thread-exit destructor then faults (see `Pkcs11Signer`).
    static PROVISIONER: OnceLock<Pkcs11> = OnceLock::new();
    let pkcs11 = PROVISIONER
        .get_or_init(|| Pkcs11::new(Path::new(&env["LITELLM_TEST_PKCS11_MODULE"])).unwrap());
    let init = pkcs11.initialize(CInitializeArgs::new(CInitializeFlags::OS_LOCKING_OK));
    assert!(
        matches!(
            init,
            Ok(()) | Err(CkError::Pkcs11(RvError::CryptokiAlreadyInitialized, _))
        ),
        "{init:?}"
    );
    let token_label = &env["LITELLM_TEST_PKCS11_TOKEN_LABEL"];
    let slot = pkcs11
        .get_slots_with_token()
        .unwrap()
        .into_iter()
        .find(|slot| pkcs11.get_token_info(*slot).unwrap().label() == token_label.as_str())
        .unwrap();
    let session = pkcs11.open_rw_session(slot).unwrap();
    let pin = AuthPin::from(env["LITELLM_TEST_PKCS11_PIN"].clone());
    let login = session.login(UserType::User, Some(&pin));
    assert!(
        matches!(
            login,
            Ok(()) | Err(CkError::Pkcs11(RvError::UserAlreadyLoggedIn, _))
        ),
        "{login:?}"
    );
    for key in TokenKey::ALL {
        let label = key.label(env);
        if token_objects(&session, ObjectClass::PRIVATE_KEY, &label) == 0 {
            generate(&session, key, &label);
        }
        if matches!(key, TokenKey::BadPoint)
            && token_objects(&session, ObjectClass::PUBLIC_KEY, &label) == 0
        {
            let mut point = vec![0x04, 0x10];
            point.extend([0xab; 16]);
            session
                .create_object(&[
                    Attribute::Class(ObjectClass::PUBLIC_KEY),
                    Attribute::KeyType(CkKeyType::EC_EDWARDS),
                    Attribute::Token(true),
                    Attribute::Private(false),
                    Attribute::Verify(true),
                    Attribute::EcParams(ED25519_PARAMS.to_vec()),
                    Attribute::EcPoint(point),
                    Attribute::Label(label.into_bytes()),
                ])
                .unwrap();
        }
    }
}

fn token_objects(session: &Session, class: ObjectClass, label: &str) -> usize {
    session
        .find_objects(&[
            Attribute::Class(class),
            Attribute::Token(true),
            Attribute::Label(label.as_bytes().to_vec()),
        ])
        .unwrap()
        .len()
}

fn generate(session: &Session, key: TokenKey, label: &str) {
    let (mechanism, params) = match key {
        TokenKey::P256 => (Mechanism::EccKeyPairGen, P256_PARAMS.to_vec()),
        TokenKey::Protected | TokenKey::Exportable | TokenKey::NoPublic | TokenKey::BadPoint => {
            (Mechanism::EccEdwardsKeyPairGen, ED25519_PARAMS.to_vec())
        }
    };
    let public_on_token = matches!(
        key,
        TokenKey::Protected | TokenKey::Exportable | TokenKey::P256
    );
    let protected = !matches!(key, TokenKey::Exportable);
    session
        .generate_key_pair(
            &mechanism,
            &[
                Attribute::Token(public_on_token),
                Attribute::Private(false),
                Attribute::Verify(true),
                Attribute::EcParams(params),
                Attribute::Label(label.as_bytes().to_vec()),
            ],
            &[
                Attribute::Token(true),
                Attribute::Private(true),
                Attribute::Sign(true),
                Attribute::Sensitive(protected),
                Attribute::Extractable(!protected),
                Attribute::Label(label.as_bytes().to_vec()),
            ],
        )
        .unwrap();
}

fn token_key(signer: &Pkcs11Signer, purpose: KeyPurpose) -> TrustedKey {
    TrustedKey {
        key_id: Cow::Borrowed("hsm-live"),
        purpose,
        public_key: signer.public_key(),
        window_from: Timestamp::from_str("2020-01-01T00:00:00Z").unwrap(),
        window_until: None,
    }
}

fn open_with(
    env: &LiveEnv,
    token_label: &str,
    pin: &str,
    key_label: &str,
    purpose: KeyPurpose,
) -> Result<Pkcs11Signer, SignError> {
    Pkcs11Signer::open(
        Path::new(&env["LITELLM_TEST_PKCS11_MODULE"]),
        token_label,
        SecretValue::new(pin.to_owned()),
        key_label,
        "hsm-live".to_owned(),
        purpose,
    )
}

/// Opens `key` on the test token with the configured PIN.
fn open_key(env: &LiveEnv, key: TokenKey) -> Result<Pkcs11Signer, SignError> {
    open_with(
        env,
        &env["LITELLM_TEST_PKCS11_TOKEN_LABEL"],
        &env["LITELLM_TEST_PKCS11_PIN"],
        &key.label(env),
        KeyPurpose::License,
    )
}

fn open_token(env: &LiveEnv, purpose: KeyPurpose) -> Pkcs11Signer {
    open_with(
        env,
        &env["LITELLM_TEST_PKCS11_TOKEN_LABEL"],
        &env["LITELLM_TEST_PKCS11_PIN"],
        &env["LITELLM_TEST_PKCS11_KEY_LABEL"],
        purpose,
    )
    .unwrap()
}

#[test]
fn pkcs11_sign_roundtrip() {
    let Some((_lock, env)) = token_case("xtask::license::pkcs11_sign_roundtrip") else {
        return;
    };
    let lic = open_token(&env, KeyPurpose::License);
    let lic_key = token_key(&lic, KeyPurpose::License);
    let envelope = sign_license(
        &license_payload("2026-01-02T00:00:00Z", json!({"max_orgs": 3})),
        &lic,
        &lic_key,
    )
    .unwrap();
    let verifier = Ed25519Verifier::new(TrustedKeys::new(vec![lic_key.clone()], vec![]).unwrap());
    assert_eq!(
        verifier.verify_license(&envelope).unwrap().key_id,
        "hsm-live"
    );

    let srl = open_token(&env, KeyPurpose::Srl);
    let srl_key = token_key(&srl, KeyPurpose::Srl);
    let envelope = sign_srl(&srl_payload("2026-01-02T00:00:00Z"), &srl, &srl_key).unwrap();
    let verifier = Ed25519Verifier::new(TrustedKeys::new(vec![srl_key], vec![]).unwrap());
    assert_eq!(verifier.verify_srl(&envelope).unwrap().parsed.sequence, 9);

    assert!(matches!(
        sign_license(
            &license_payload("2026-01-02T00:00:00Z", json!({})),
            &srl,
            &lic_key
        ),
        Err(SignError::WrongPurpose { .. })
    ));
}

#[test]
fn pkcs11_signature_verifies_under_the_token_public_key() {
    let Some((_lock, env)) =
        token_case("xtask::license::pkcs11_signature_verifies_under_the_token_public_key")
    else {
        return;
    };
    let signer = open_token(&env, KeyPurpose::License);
    let message = b"litellm pkcs11 signature";
    let signature = signer.sign(message).unwrap();
    let public = ed25519_dalek::VerifyingKey::from_bytes(&signer.public_key()).unwrap();
    public
        .verify_strict(message, &ed25519_dalek::Signature::from_bytes(&signature))
        .unwrap();
}

#[test]
fn pkcs11_wrong_pin_is_refused_by_the_token() {
    let Some((_lock, env)) = token_case("xtask::license::pkcs11_wrong_pin_is_refused_by_the_token")
    else {
        return;
    };
    let wrong = format!("wrong-{}", env["LITELLM_TEST_PKCS11_PIN"]);
    let opened = open_with(
        &env,
        &env["LITELLM_TEST_PKCS11_TOKEN_LABEL"],
        &wrong,
        &env["LITELLM_TEST_PKCS11_KEY_LABEL"],
        KeyPurpose::License,
    );
    assert!(
        matches!(&opened, Err(SignError::Device(message)) if message.contains("PIN is incorrect")),
        "{opened:?}"
    );
    // The refusal leaves the token usable with the right PIN.
    open_token(&env, KeyPurpose::License);
}

#[test]
fn pkcs11_unknown_token_label_finds_no_token() {
    let Some((_lock, env)) =
        token_case("xtask::license::pkcs11_unknown_token_label_finds_no_token")
    else {
        return;
    };
    let opened = open_with(
        &env,
        "litellm-no-such-token",
        &env["LITELLM_TEST_PKCS11_PIN"],
        &env["LITELLM_TEST_PKCS11_KEY_LABEL"],
        KeyPurpose::License,
    );
    assert!(
        matches!(&opened, Err(SignError::TokenLookup { label, found: 0 }) if label == "litellm-no-such-token"),
        "{opened:?}"
    );
}

#[test]
fn pkcs11_unknown_key_label_finds_no_private_key() {
    let Some((_lock, env)) =
        token_case("xtask::license::pkcs11_unknown_key_label_finds_no_private_key")
    else {
        return;
    };
    let opened = open_with(
        &env,
        &env["LITELLM_TEST_PKCS11_TOKEN_LABEL"],
        &env["LITELLM_TEST_PKCS11_PIN"],
        "litellm-no-such-key",
        KeyPurpose::License,
    );
    assert!(
        matches!(
            &opened,
            Err(SignError::KeyLookup { class: "private key", label, found: 0 }) if label == "litellm-no-such-key"
        ),
        "{opened:?}"
    );
}

#[test]
fn pkcs11_extractable_private_key_is_refused() {
    let Some((_lock, env)) =
        token_case("xtask::license::pkcs11_extractable_private_key_is_refused")
    else {
        return;
    };
    let opened = open_key(&env, TokenKey::Exportable);
    let label = TokenKey::Exportable.label(&env);
    assert!(
        matches!(&opened, Err(SignError::ExportableKey(refused)) if *refused == label),
        "{opened:?}"
    );
}

#[test]
fn pkcs11_non_ed25519_key_is_not_found() {
    let Some((_lock, env)) = token_case("xtask::license::pkcs11_non_ed25519_key_is_not_found")
    else {
        return;
    };
    let opened = open_key(&env, TokenKey::P256);
    let label = TokenKey::P256.label(&env);
    assert!(
        matches!(
            &opened,
            Err(SignError::KeyLookup { class: "private key", label: missing, found: 0 }) if *missing == label
        ),
        "{opened:?}"
    );
}

#[test]
fn pkcs11_private_key_without_public_key_is_refused() {
    let Some((_lock, env)) =
        token_case("xtask::license::pkcs11_private_key_without_public_key_is_refused")
    else {
        return;
    };
    let opened = open_key(&env, TokenKey::NoPublic);
    let label = TokenKey::NoPublic.label(&env);
    assert!(
        matches!(
            &opened,
            Err(SignError::KeyLookup { class: "public key", label: missing, found: 0 }) if *missing == label
        ),
        "{opened:?}"
    );
}

#[test]
fn pkcs11_public_key_that_is_not_32_bytes_is_refused() {
    let Some((_lock, env)) =
        token_case("xtask::license::pkcs11_public_key_that_is_not_32_bytes_is_refused")
    else {
        return;
    };
    let opened = open_key(&env, TokenKey::BadPoint);
    let label = TokenKey::BadPoint.label(&env);
    assert!(
        matches!(&opened, Err(SignError::BadPublicKey(refused)) if *refused == label),
        "{opened:?}"
    );
}

#[test]
fn pkcs11_signer_debug_names_the_key_not_the_pin() {
    let Some((_lock, env)) =
        token_case("xtask::license::pkcs11_signer_debug_names_the_key_not_the_pin")
    else {
        return;
    };
    let signer = open_token(&env, KeyPurpose::Srl);
    let debug = format!("{signer:?}");
    assert_eq!(
        debug,
        r#"Pkcs11Signer { key_id: "hsm-live", purpose: Srl, .. }"#
    );
    assert!(!debug.contains(env["LITELLM_TEST_PKCS11_PIN"].as_str()));
}

/// A thread that signed through the token exits after its signer is dropped, and the module still
/// serves the next signer: the module stays loaded, so its thread-exit destructor stays mapped
/// (unloading it crashed the whole test process with SIGSEGV in `_pthread_tsd_cleanup`).
#[test]
fn pkcs11_thread_exit_after_the_signer_is_dropped_keeps_the_module_usable() {
    let Some((_lock, env)) = token_case(
        "xtask::license::pkcs11_thread_exit_after_the_signer_is_dropped_keeps_the_module_usable",
    ) else {
        return;
    };
    let message = b"litellm pkcs11 thread exit";
    let first = std::thread::scope(|scope| {
        scope
            .spawn(|| {
                let signer = open_token(&env, KeyPurpose::License);
                (signer.public_key(), signer.sign(message).unwrap())
            })
            .join()
            .unwrap()
    });
    let again = open_token(&env, KeyPurpose::License);
    assert_eq!(again.public_key(), first.0);
    let public = ed25519_dalek::VerifyingKey::from_bytes(&first.0).unwrap();
    public
        .verify_strict(message, &ed25519_dalek::Signature::from_bytes(&first.1))
        .unwrap();
    public
        .verify_strict(
            message,
            &ed25519_dalek::Signature::from_bytes(&again.sign(message).unwrap()),
        )
        .unwrap();
}
