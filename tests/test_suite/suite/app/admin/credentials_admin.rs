//! Credential use cases (plan P10 Task 16; design §8.11.4, §8.13) over real PostgreSQL: metadata
//! only, scoped to the owner, audited, and refused while a deployment uses the credential.

use std::sync::Arc;
use std::time::Duration;

use litellm_app::UlidGen;
use litellm_app::admin::credentials::{CredentialDraft, CredentialsAdmin};
use litellm_app::admin::failure::{AdminFailure, FieldError};
use litellm_app::admin::tenancy::Tenancy;
use litellm_app::secrets::{CredentialService, PlaintextCache};
use litellm_domain::credential::CredentialKind;
use litellm_domain::ids::OrgId;
use litellm_infra_postgres::admin_models::PgModelAdminRepo;
use litellm_infra_postgres::credentials::PgCredentialRepo;
use litellm_infra_postgres::ids::to_uuid;
use litellm_infra_postgres::kek::PgKekStore;
use litellm_infra_postgres::tenancy::PgTenancyRepo;
use litellm_ports::jobs::LeaderLease;
use litellm_ports::secrets::{
    ActivateOutcome, FinishOutcome, KekId, KekState, KekStore, KekStoreError,
};
use litellm_util::secret::SecretValue;

use super::model_rig::{ACTIVE_KEK, Rig, deployment_draft, key_ring_of};

const CANARY: &str = "sk-test-canary-0123456789";

fn payload() -> SecretValue {
    SecretValue::new(format!(r#"{{"api_key":"{CANARY}"}}"#))
}

#[tokio::test]
async fn credential_payload_is_never_returned() {
    let rig = Rig::new("credentials_payload", false).await;
    let created = rig
        .credentials
        .create(
            &rig.admin_a,
            CredentialDraft {
                owner_org: Some(rig.org_a),
                name: "openai-key".to_owned(),
                kind: CredentialKind::ApiKey,
                payload: payload(),
                allowed_provider: Some("aiohttp_openai".to_owned()),
                allowed_origins: vec!["https://api.example.com".to_owned()],
                base_url: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(created.allowed_provider.as_deref(), Some("openai"));
    let read = rig.credentials.get(&rig.admin_a, created.id).await.unwrap();
    let listed = rig.credentials.list(&rig.admin_a, None, 10).await.unwrap();
    assert_eq!(listed, std::slice::from_ref(&read));
    // Replacing the payload and renaming return a version and nothing else.
    let replaced = rig
        .credentials
        .update_payload(
            &rig.admin_a,
            created.id,
            created.version,
            SecretValue::new(r#"{"api_key":"sk-test-second-0123456789"}"#),
        )
        .await
        .unwrap();
    assert_eq!(replaced, created.version + 1);
    let renamed = rig
        .credentials
        .rename(&rig.admin_a, created.id, replaced, "openai-key-2")
        .await
        .unwrap();
    assert_eq!(renamed, replaced + 1);
    // Nothing a caller or an auditor can read carries the payload.
    let everything = format!(
        "{created:?} {read:?} {listed:?} {:?}",
        rig.credentials.get(&rig.admin_a, created.id).await.unwrap()
    );
    assert!(!everything.contains(CANARY) && !everything.contains("sk-test-second"));
    let audit = sqlx::query_scalar!(
        r#"SELECT concat_ws(' ', action, target_kind, target_id, details::text) AS "row!" FROM audit_log"#
    )
    .fetch_all(&rig.pool)
    .await
    .unwrap()
    .join("\n");
    assert!(!audit.contains(CANARY) && !audit.contains("sk-test-second"));
    let stored = sqlx::query_scalar!("SELECT ciphertext FROM credentials")
        .fetch_one(&rig.pool)
        .await
        .unwrap();
    assert!(
        !stored
            .windows(CANARY.len())
            .any(|window| window == CANARY.as_bytes()),
        "the payload is stored sealed"
    );
    // Writes are audited, in the transaction of the write.
    let actions = rig.audit_actions().await;
    for expected in [
        "credential.create",
        "credential.update_payload",
        "credential.rename",
    ] {
        assert!(
            actions.iter().any(|a| a == expected),
            "no {expected} in {actions:?}"
        );
    }
    // A payload that does not fit its kind is refused and written nowhere.
    let refused = rig
        .credentials
        .create(
            &rig.admin_a,
            CredentialDraft {
                owner_org: Some(rig.org_a),
                name: "bad".to_owned(),
                kind: CredentialKind::ApiKey,
                payload: SecretValue::new(r#"{"unknown":"sk-test-canary-bad"}"#),
                allowed_provider: None,
                allowed_origins: Vec::new(),
                base_url: None,
            },
        )
        .await
        .unwrap_err();
    assert!(
        matches!(&refused, AdminFailure::Validation { fields } if fields[0].path == "payload.api_key")
    );
    assert!(!format!("{refused:?}").contains("sk-test-canary-bad"));
}

#[tokio::test]
async fn org_admin_cannot_read_or_use_global_credentials() {
    let rig = Rig::new("credentials_global", false).await;
    let global = rig
        .api_key_credential(&rig.root, None, "platform-key", None, &[])
        .await;
    let private = rig
        .api_key_credential(&rig.admin_a, Some(rig.org_a), "org-key", None, &[])
        .await;
    assert_eq!(
        rig.credentials.get(&rig.admin_a, global).await.unwrap_err(),
        AdminFailure::NotFound
    );
    assert_eq!(
        rig.credentials
            .usage(&rig.admin_a, global)
            .await
            .unwrap_err(),
        AdminFailure::NotFound
    );
    let visible: Vec<_> = rig
        .credentials
        .list(&rig.admin_a, None, 10)
        .await
        .unwrap()
        .into_iter()
        .map(|c| c.id)
        .collect();
    assert_eq!(visible, [private]);
    let all = rig.credentials.list(&rig.root, None, 10).await.unwrap();
    assert_eq!(all.len(), 2);
    // Writes to the platform's credentials and to another organization's are refused.
    assert_eq!(
        rig.credentials
            .update_payload(&rig.admin_a, global, 1, payload())
            .await
            .unwrap_err(),
        AdminFailure::Forbidden
    );
    assert_eq!(
        rig.credentials
            .rename(&rig.admin_a, global, 1, "taken")
            .await
            .unwrap_err(),
        AdminFailure::Forbidden
    );
    assert_eq!(
        rig.credentials
            .delete(&rig.admin_a, global)
            .await
            .unwrap_err(),
        AdminFailure::Forbidden
    );
    assert_eq!(
        rig.credentials
            .delete(&rig.admin_b, private)
            .await
            .unwrap_err(),
        AdminFailure::Forbidden
    );
    assert_eq!(
        rig.credentials
            .get(&rig.admin_b, private)
            .await
            .unwrap_err(),
        AdminFailure::NotFound
    );
    for (by, owner) in [
        (&rig.admin_a, None),
        (&rig.admin_a, Some(rig.org_b)),
        (&rig.member, Some(rig.org_a)),
    ] {
        let refused = rig
            .credentials
            .create(
                by,
                CredentialDraft {
                    owner_org: owner,
                    name: "refused".to_owned(),
                    kind: CredentialKind::ApiKey,
                    payload: payload(),
                    allowed_provider: None,
                    allowed_origins: Vec::new(),
                    base_url: None,
                },
            )
            .await
            .unwrap_err();
        assert_eq!(refused, AdminFailure::Forbidden);
    }
    // The kinds that belong to the identity resources are not created here.
    for kind in [
        CredentialKind::SamlSpKeypair,
        CredentialKind::IdentitySecret,
    ] {
        let refused = rig
            .credentials
            .create(
                &rig.root,
                CredentialDraft {
                    owner_org: None,
                    name: "identity".to_owned(),
                    kind,
                    payload: payload(),
                    allowed_provider: None,
                    allowed_origins: Vec::new(),
                    base_url: None,
                },
            )
            .await
            .unwrap_err();
        assert!(
            matches!(&refused, AdminFailure::Validation { fields } if fields[0].path == "kind")
        );
    }
}

/// A store that reports a key encryption key that is no longer the active one: the state a writer
/// holds when a rotation activates between its read and its write.
struct LaggingKekStore {
    inner: PgKekStore,
    reported: KekId,
}

impl KekStore for LaggingKekStore {
    async fn initialize(&self, first: &KekId) -> Result<KekState, KekStoreError> {
        self.inner.initialize(first).await
    }

    async fn state(&self) -> Result<KekState, KekStoreError> {
        let mut state = self.inner.state().await?;
        state.active = self.reported.clone();
        Ok(state)
    }

    async fn request_rotation(&self, target: &KekId) -> Result<KekState, KekStoreError> {
        self.inner.request_rotation(target).await
    }

    async fn activate(
        &self,
        lease: &LeaderLease,
        target: &KekId,
        ttl: Duration,
    ) -> Result<ActivateOutcome, KekStoreError> {
        self.inner.activate(lease, target, ttl).await
    }

    async fn finish(&self, lease: &LeaderLease) -> Result<FinishOutcome, KekStoreError> {
        self.inner.finish(lease).await
    }
}

#[tokio::test]
async fn stale_kek_is_503_kek_rotating() {
    let rig = Rig::new("credentials_stale_kek", false).await;
    let ring = key_ring_of(ACTIVE_KEK)
        .merge(key_ring_of("kek-next"))
        .unwrap();
    let lagging = CredentialsAdmin::new(
        PgModelAdminRepo::new(&rig.pools),
        Arc::new(CredentialService::new(
            PgCredentialRepo::new(&rig.pools),
            ring,
            Arc::new(PlaintextCache::new(Duration::from_secs(60), 100)),
        )),
        LaggingKekStore {
            inner: PgKekStore::new(&rig.pools),
            reported: KekId(ACTIVE_KEK.to_owned()),
        },
        Tenancy::new(PgTenancyRepo::new(&rig.pools), UlidGen),
        UlidGen,
        Arc::new(super::model_rig::Directory),
    );
    // The rotation activated: the database now names another active key.
    sqlx::query!("UPDATE kek_state SET active_kek_id = 'kek-next'")
        .execute(&rig.pool)
        .await
        .unwrap();
    let refused = lagging
        .create(
            &rig.admin_a,
            CredentialDraft {
                owner_org: Some(rig.org_a),
                name: "late".to_owned(),
                kind: CredentialKind::ApiKey,
                payload: payload(),
                allowed_provider: None,
                allowed_origins: Vec::new(),
                base_url: None,
            },
        )
        .await
        .unwrap_err();
    assert_eq!(refused, AdminFailure::KekRotating);
    assert!(
        rig.credentials
            .list(&rig.root, None, 10)
            .await
            .unwrap()
            .is_empty(),
        "nothing was written"
    );
    // A writer that reads the state afresh seals under the new key once its ring holds it; the
    // rig's ring does not, which is a failure of its own, not a rotation.
    let unknown = rig
        .credentials
        .create(
            &rig.admin_a,
            CredentialDraft {
                owner_org: Some(rig.org_a),
                name: "unknown-key".to_owned(),
                kind: CredentialKind::ApiKey,
                payload: payload(),
                allowed_provider: None,
                allowed_origins: Vec::new(),
                base_url: None,
            },
        )
        .await
        .unwrap_err();
    assert_eq!(unknown, AdminFailure::Persistence);
}

#[tokio::test]
async fn usage_lists_referencing_deployments_in_scope_only() {
    let rig = Rig::new("credentials_usage", false).await;
    let credential = rig
        .api_key_credential(&rig.admin_a, Some(rig.org_a), "org-key", None, &[])
        .await;
    let group_a = rig.group(&rig.admin_a, Some(rig.org_a), "group-a").await;
    let mut draft = deployment_draft(group_a.id, "https://api.example.com");
    draft.credential = Some(credential);
    let deployment = rig
        .models
        .create_deployment(&rig.admin_a, draft)
        .await
        .unwrap();
    // A row of another organization that references the credential: not written by the use
    // cases (they refuse it), planted to show the scope of the listing.
    let group_b = rig.group(&rig.admin_b, Some(rig.org_b), "group-b").await;
    sqlx::query!(
        "INSERT INTO deployments (id, model_group_id, owner_org, provider, endpoint, credential_id, upstream_model)
         VALUES ($1, $2, $3, 'openai', '{\"kind\":\"url\",\"base_url\":\"https://api.example.com/\"}', $4, 'gpt-test')",
        to_uuid(ulid::Ulid::new()),
        to_uuid(group_b.id.ulid()),
        to_uuid(rig.org_b.ulid()),
        to_uuid(credential.ulid())
    )
    .execute(&rig.pool)
    .await
    .unwrap();
    let own = rig
        .credentials
        .usage(&rig.admin_a, credential)
        .await
        .unwrap();
    assert_eq!(own.len(), 1);
    assert_eq!(own[0].deployment, deployment.id);
    assert_eq!(
        rig.credentials
            .usage(&rig.root, credential)
            .await
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        rig.credentials
            .usage(&rig.admin_b, credential)
            .await
            .unwrap_err(),
        AdminFailure::NotFound
    );
}

#[tokio::test]
async fn delete_in_use_is_cascade_conflict() {
    let rig = Rig::new("credentials_delete", false).await;
    let credential = rig
        .api_key_credential(&rig.admin_a, Some(rig.org_a), "org-key", None, &[])
        .await;
    let group = rig.group(&rig.admin_a, Some(rig.org_a), "group").await;
    let mut draft = deployment_draft(group.id, "https://api.example.com");
    draft.credential = Some(credential);
    let deployment = rig
        .models
        .create_deployment(&rig.admin_a, draft)
        .await
        .unwrap();
    assert!(matches!(
        rig.credentials
            .delete(&rig.admin_a, credential)
            .await
            .unwrap_err(),
        AdminFailure::CascadeConflict { count: 1, .. }
    ));
    // Once no live deployment uses it the credential goes, and it is audited.
    rig.models
        .delete_deployment(&rig.admin_a, deployment.id, None)
        .await
        .unwrap();
    rig.credentials
        .delete(&rig.admin_a, credential)
        .await
        .unwrap();
    assert_eq!(
        rig.credentials
            .get(&rig.admin_a, credential)
            .await
            .unwrap_err(),
        AdminFailure::NotFound
    );
    assert!(
        rig.audit_actions()
            .await
            .iter()
            .any(|a| a == "credential.delete")
    );
}

#[tokio::test]
async fn deleting_a_group_releases_the_credentials_of_its_deployments() {
    let rig = Rig::new("credentials_group_delete", false).await;
    let credential = rig
        .api_key_credential(&rig.admin_a, Some(rig.org_a), "org-key", None, &[])
        .await;
    let group = rig.group(&rig.admin_a, Some(rig.org_a), "group").await;
    let mut draft = deployment_draft(group.id, "https://api.example.com");
    draft.credential = Some(credential);
    rig.models
        .create_deployment(&rig.admin_a, draft)
        .await
        .unwrap();
    assert!(matches!(
        rig.credentials
            .delete(&rig.admin_a, credential)
            .await
            .unwrap_err(),
        AdminFailure::CascadeConflict { .. }
    ));
    rig.models
        .delete_group(&rig.admin_a, group.id)
        .await
        .unwrap();
    rig.credentials
        .delete(&rig.admin_a, credential)
        .await
        .unwrap();
}

fn refused(failure: &AdminFailure) -> Vec<&str> {
    match failure {
        AdminFailure::Validation { fields } => fields.iter().map(|f| f.path.as_str()).collect(),
        other => panic!("not a validation failure: {other:?}"),
    }
}

fn platform(
    name: &str,
    kind: CredentialKind,
    provider: Option<&str>,
    payload: &str,
) -> CredentialDraft {
    CredentialDraft {
        owner_org: None,
        name: name.to_owned(),
        kind,
        payload: SecretValue::new(payload),
        allowed_provider: provider.map(str::to_owned),
        allowed_origins: Vec::new(),
        base_url: None,
    }
}

const KEY: &str = r#"{"api_key":"sk-test-canary-0123456789"}"#;
const AWS_HOST: &str = "{}";
const ENTRA: &str =
    r#"{"tenant_id":"t","client_id":"c","client_secret":"sk-test-canary-0123456789"}"#;

/// A credential bound to a provider is of a kind the provider takes, under any of its names; one
/// bound to none may be of every kind that is created here.
#[tokio::test]
async fn a_credential_is_created_only_of_a_kind_its_provider_takes() {
    let rig = Rig::of_the_server("credentials_kinds").await;
    for (provider, kind, payload) in [
        ("vertex_ai", CredentialKind::ApiKey, KEY),
        ("vertex", CredentialKind::ApiKey, KEY),
        ("openai", CredentialKind::Aws, AWS_HOST),
        ("petals", CredentialKind::ApiKey, KEY),
        ("github_copilot", CredentialKind::ApiKey, KEY),
        ("microsoft_365_copilot", CredentialKind::ApiKey, KEY),
    ] {
        let draft = platform("refused", kind, Some(provider), payload);
        let failure = rig.credentials.create(&rig.root, draft).await.unwrap_err();
        assert_eq!(refused(&failure), ["kind"], "{provider}");
    }
    for (name, provider, kind, payload) in [
        ("watsonx", Some("watsonx"), CredentialKind::IbmIam, KEY),
        ("bedrock", Some("bedrock"), CredentialKind::Aws, AWS_HOST),
        (
            "azure",
            Some("azure"),
            CredentialKind::AzureClientSecret,
            ENTRA,
        ),
        ("azure-key", Some("azure"), CredentialKind::ApiKey, KEY),
        ("search", None, CredentialKind::ApiKey, KEY),
        ("any-ibm", None, CredentialKind::IbmIam, KEY),
        ("any-aws", None, CredentialKind::Aws, AWS_HOST),
        ("any-entra", None, CredentialKind::AzureClientSecret, ENTRA),
    ] {
        let draft = platform(name, kind, provider, payload);
        let created = rig.credentials.create(&rig.root, draft).await.unwrap();
        assert_eq!(created.allowed_provider.as_deref(), provider, "{name}");
    }
}

/// What a payload lacks is named, and nothing it holds is repeated.
#[tokio::test]
async fn a_required_field_left_out_or_blank_is_named_on_create_and_on_replace() {
    let rig = Rig::of_the_server("credentials_blank").await;
    let ibm = CredentialKind::IbmIam;
    for payload in [
        "{}",
        r#"{"api_key":""}"#,
        r#"{"api_key":"  "}"#,
        r#"{"api_key":null}"#,
    ] {
        let draft = platform("ibm", ibm, Some("watsonx"), payload);
        let failure = rig.credentials.create(&rig.root, draft).await.unwrap_err();
        assert_eq!(refused(&failure), ["payload.api_key"], "{payload}");
    }
    let half = r#"{"tenant_id":" ","client_id":"","client_secret":"sk-test-canary-0123456789"}"#;
    let draft = platform(
        "entra",
        CredentialKind::AzureClientSecret,
        Some("azure"),
        half,
    );
    let failure = rig.credentials.create(&rig.root, draft).await.unwrap_err();
    assert_eq!(
        refused(&failure),
        ["payload.tenant_id", "payload.client_id"]
    );
    assert!(!format!("{failure:?}").contains(CANARY));

    let no_object = platform(
        "ibm",
        ibm,
        Some("watsonx"),
        r#""sk-test-canary-0123456789""#,
    );
    let failure = rig
        .credentials
        .create(&rig.root, no_object)
        .await
        .unwrap_err();
    assert_eq!(refused(&failure), ["payload"]);
    assert!(!format!("{failure:?}").contains(CANARY));

    let created = rig
        .credentials
        .create(&rig.root, platform("ibm", ibm, Some("watsonx"), KEY))
        .await
        .unwrap();
    let failure = rig
        .credentials
        .update_payload(
            &rig.root,
            created.id,
            created.version,
            SecretValue::new("{}"),
        )
        .await
        .unwrap_err();
    assert_eq!(refused(&failure), ["payload.api_key"]);
}

/// A credential saved before its form left the token address out can still be renamed and given
/// another key, with or without the address.
#[tokio::test]
async fn an_ibm_credential_of_no_provider_that_names_the_token_address_stays_editable() {
    let rig = Rig::of_the_server("credentials_ibm").await;
    let stored =
        r#"{"api_key":"sk-old","iam_endpoint":"https://iam.cloud.ibm.com/identity/token"}"#;
    let draft = platform("ibm", CredentialKind::IbmIam, None, stored);
    let created = rig.credentials.create(&rig.root, draft).await.unwrap();
    let version = rig
        .credentials
        .rename(&rig.root, created.id, created.version, "ibm-2")
        .await
        .unwrap();
    for payload in [KEY, stored] {
        let latest = rig.credentials.get(&rig.root, created.id).await.unwrap();
        assert!(latest.version >= version);
        rig.credentials
            .update_payload(
                &rig.root,
                created.id,
                latest.version,
                SecretValue::new(payload),
            )
            .await
            .unwrap();
    }
}

/// Addresses no credential takes, each with the provider and origins it is refused under.
const REFUSED_ADDRESSES: [(&str, Option<&str>, &[&str]); 10] = [
    ("https://h.example.com", None, &[]),
    ("", Some("openai"), &[]),
    ("https://{resource}.openai.azure.com", Some("openai"), &[]),
    ("https://h.example.com/{deployment}", Some("openai"), &[]),
    ("https://u:p-secret@h.example.com", Some("openai"), &[]),
    ("https://h.example.com/?a=1", Some("openai"), &[]),
    ("ftp://h.example.com", Some("openai"), &[]),
    ("http://10.0.0.1", Some("openai"), &[]),
    ("http://localhost", Some("openai"), &[]),
    (
        "https://other.example.com",
        Some("openai"),
        &["https://api.example.com"],
    ),
];

#[tokio::test]
async fn an_address_is_checked_where_it_is_given() {
    let rig = Rig::new("credentials_address", false).await;
    let draft = |name: &str, provider: Option<&str>, origins: &[&str], address: Option<&str>| {
        CredentialDraft {
            owner_org: Some(rig.org_a),
            name: name.to_owned(),
            kind: CredentialKind::ApiKey,
            payload: payload(),
            allowed_provider: provider.map(str::to_owned),
            allowed_origins: origins.iter().map(|o| (*o).to_owned()).collect(),
            base_url: address.map(str::to_owned),
        }
    };
    // On create nothing is written.
    for (address, provider, origins) in REFUSED_ADDRESSES {
        let error = rig
            .credentials
            .create(&rig.admin_a, draft("new", provider, origins, Some(address)))
            .await
            .expect_err(address);
        assert!(!format!("{error:?}").contains("p-secret"));
        assert_eq!(refused(&error), ["base_url"], "create {address:?}");
    }
    assert!(
        rig.credentials
            .list(&rig.root, None, 10)
            .await
            .unwrap()
            .is_empty()
    );
    // On a change neither the row nor the audit log moves.
    for (at, (address, provider, origins)) in REFUSED_ADDRESSES.into_iter().enumerate() {
        let id = rig
            .credentials
            .create(
                &rig.admin_a,
                draft(&format!("stored-{at}"), provider, origins, None),
            )
            .await
            .unwrap()
            .id;
        let error = rig
            .credentials
            .set_base_url(&rig.admin_a, id, 1, Some(address.to_owned()))
            .await
            .expect_err(address);
        assert!(!format!("{error:?}").contains("p-secret"));
        assert_eq!(refused(&error), ["base_url"], "change to {address:?}");
        let kept = rig.credentials.get(&rig.admin_a, id).await.unwrap();
        assert_eq!((kept.version, kept.base_url), (1, None), "{address:?}");
    }
    let actions = rig.audit_actions().await;
    assert!(!actions.iter().any(|a| a == "credential.set_base_url"));
    // An accepted address is stored as the URL it parses to, changed and cleared.
    let created = rig
        .credentials
        .create(
            &rig.admin_a,
            draft(
                "kept",
                Some("openai"),
                &[".example.com"],
                Some("https://One.Example.com"),
            ),
        )
        .await
        .unwrap();
    assert_eq!(
        created.base_url.as_deref(),
        Some("https://one.example.com/")
    );
    for (version, address) in [(1, Some("https://two.example.com/v1")), (2, None)] {
        let next = rig
            .credentials
            .set_base_url(
                &rig.admin_a,
                created.id,
                version,
                address.map(str::to_owned),
            )
            .await
            .unwrap();
        assert_eq!(next, version + 1);
        let read = rig.credentials.get(&rig.admin_a, created.id).await.unwrap();
        assert_eq!(read.base_url.as_deref(), address);
    }
    assert_eq!(
        rig.credentials
            .set_base_url(&rig.admin_a, created.id, 1, None)
            .await
            .unwrap_err(),
        AdminFailure::VersionConflict
    );
    // A platform credential may name an internal address, on create and on change.
    let internal = rig
        .credentials
        .create(
            &rig.root,
            CredentialDraft {
                owner_org: None,
                ..draft("internal", Some("openai"), &[], Some("http://10.0.0.1"))
            },
        )
        .await
        .unwrap();
    assert_eq!(internal.base_url.as_deref(), Some("http://10.0.0.1/"));
    rig.credentials
        .set_base_url(
            &rig.root,
            internal.id,
            1,
            Some("http://localhost:11434".to_owned()),
        )
        .await
        .unwrap();
}

/// A credential of the organization bound to `provider`, with an address.
fn addressed(
    owner: OrgId,
    name: &str,
    provider: &str,
    origins: &[&str],
    address: &str,
) -> CredentialDraft {
    CredentialDraft {
        owner_org: Some(owner),
        name: name.to_owned(),
        kind: CredentialKind::ApiKey,
        payload: payload(),
        allowed_provider: Some(provider.to_owned()),
        allowed_origins: origins.iter().map(|o| (*o).to_owned()).collect(),
        base_url: Some(address.to_owned()),
    }
}

/// Origins that are wrong themselves are what the caller has to correct first; the address is not
/// blamed for standing outside them, and one that is wrong on its own is still named.
#[tokio::test]
async fn origins_that_are_wrong_are_named_before_the_address() {
    let rig = Rig::of_the_server("credentials_origins_first").await;
    let cases: [(&str, &[&str]); 2] = [
        ("https://api.example.com/v1", &["allowed_origins"]),
        ("ftp://api.example.com", &["allowed_origins", "base_url"]),
    ];
    for (address, named) in cases {
        let failure = rig
            .credentials
            .create(
                &rig.admin_a,
                addressed(
                    rig.org_a,
                    "refused",
                    "openai",
                    &["https://api.example.com/v1"],
                    address,
                ),
            )
            .await
            .expect_err(address);
        assert_eq!(refused(&failure), named, "{address}");
    }
}

#[tokio::test]
async fn an_internal_address_is_refused_in_the_words_of_an_organization() {
    let rig = Rig::of_the_server("credentials_internal_address").await;
    let failure = rig
        .credentials
        .create(
            &rig.admin_a,
            addressed(rig.org_a, "internal", "openai", &[], "http://10.0.0.1"),
        )
        .await
        .unwrap_err();
    assert_eq!(
        failure,
        AdminFailure::Validation {
            fields: vec![FieldError {
                path: "base_url".to_owned(),
                reason: "an organization must not target an internal address or localhost"
                    .to_owned(),
            }]
        }
    );
}

#[tokio::test]
async fn a_scheme_belongs_to_its_provider() {
    let rig = Rig::of_the_server("credentials_scheme").await;
    for (provider, address) in [
        ("openai", "rediss://cache.example.com:6379"),
        ("valkey", "https://cache.example.com"),
    ] {
        let failure = rig
            .credentials
            .create(
                &rig.admin_a,
                addressed(rig.org_a, "refused", provider, &[], address),
            )
            .await
            .expect_err(address);
        assert_eq!(refused(&failure), ["base_url"], "{provider} {address}");
    }
    let cache = rig
        .credentials
        .create(
            &rig.admin_a,
            addressed(
                rig.org_a,
                "cache",
                "valkey",
                &[],
                "rediss://cache.example.com:6379",
            ),
        )
        .await
        .unwrap();
    assert_eq!(
        cache.base_url.as_deref(),
        Some("rediss://cache.example.com:6379")
    );
    let failure = rig
        .credentials
        .set_base_url(
            &rig.admin_a,
            cache.id,
            cache.version,
            Some("https://cache.example.com".to_owned()),
        )
        .await
        .unwrap_err();
    assert_eq!(refused(&failure), ["base_url"]);
    rig.credentials
        .set_base_url(
            &rig.admin_a,
            cache.id,
            cache.version,
            Some("redis://cache.example.com".to_owned()),
        )
        .await
        .unwrap();
}

/// The `url` crate gives `redis` and `rediss` no origin, so a full one never matches, on a write as
/// on a call; a host suffix does.
#[tokio::test]
async fn an_allowed_origin_of_a_cache_is_a_host_suffix() {
    let rig = Rig::of_the_server("credentials_cache_origin").await;
    let address = "rediss://cache.example.com:6379";
    let failure = rig
        .credentials
        .create(
            &rig.admin_a,
            addressed(rig.org_a, "full", "valkey", &[address], address),
        )
        .await
        .unwrap_err();
    assert_eq!(
        failure,
        AdminFailure::Validation {
            fields: vec![FieldError {
                path: "base_url".to_owned(),
                reason: "the address is outside the origins the credential allows".to_owned(),
            }]
        }
    );
    rig.credentials
        .create(
            &rig.admin_a,
            addressed(rig.org_a, "suffix", "valkey", &[".example.com"], address),
        )
        .await
        .unwrap();
}
