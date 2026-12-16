//! The webhook URL of a Slack or Teams alert channel opened through the destination's credential
//! (design §8.19.3, ruling 147 C1-1), and the credential rows the configuration snapshot holds:
//! the URL is only the destination's own scope's, only on an allowed origin, only from a webhook
//! credential, and an external reference only on a platform destination.

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine;
use litellm_app::SystemClock;
use litellm_app::UlidGen;
use litellm_app::config::{ReloadConfig, Reloader, SnapshotHandle};
use litellm_app::integrations::{
    CredentialRows, IntegrationSecrets, SecretOpenError, SecretOpener,
};
use litellm_app::secrets::{CredentialService, PlaintextCache};
use litellm_domain::cost::catalog::parse_document;
use litellm_domain::credential::{CredentialKind, credential_aad};
use litellm_domain::ids::{CredentialId, IntegrationId, OrgId};
use litellm_domain::integrations::policy::ContentMode;
use litellm_domain::integrations::{IntegrationKind, IntegrationScope};
use litellm_domain::secret_ref::SecretRef;
use litellm_infra_catalog::embedded::EMBEDDED_PRICE_CATALOG;
use litellm_infra_postgres::catalog::PgCatalogStore;
use litellm_infra_postgres::credentials::PgCredentialRepo;
use litellm_infra_postgres::kek::PgKekStore;
use litellm_infra_postgres::snapshot::PgSnapshotSource;
use litellm_infra_secrets::KeyRing;
use litellm_ports::catalog::{CatalogStore, DocKind};
use litellm_ports::config::{ConfigScope, CredentialRow};
use litellm_ports::integration::IntegrationRecord;
use litellm_ports::secrets::{Envelope, KekId, KekStore, SecretError, SecretResolver};
use litellm_util::secret::SecretValue;
use rand::RngCore;
use rand::rngs::OsRng;
use serde_json::json;
use ulid::Ulid;
use zeroize::Zeroizing;

use super::delivery::{Env, setup};
use crate::support::bounded;

const ORIGIN: &str = "https://hooks.example.test";
const HOOK: &str = "https://hooks.example.test/services/T1";

/// `HOOK_REF` resolves to [`HOOK`], `DOWN` is a backend that cannot be reached, anything else
/// does not exist.
struct Resolver;

impl SecretResolver for Resolver {
    fn resolve(
        &self,
        r: &SecretRef,
    ) -> impl Future<Output = Result<SecretValue, SecretError>> + Send {
        let result = match r {
            SecretRef::Env { var } if var == "HOOK_REF" => Ok(SecretValue::new(HOOK)),
            SecretRef::Env { var } if var == "DOWN" => {
                Err(SecretError::Transport("connection refused".to_owned()))
            }
            _ => Err(SecretError::NotFound),
        };
        std::future::ready(result)
    }
}

struct Rows(Vec<CredentialRow>);

impl CredentialRows for Rows {
    fn row(&self, id: CredentialId) -> Option<CredentialRow> {
        self.0.iter().find(|row| row.id == id).cloned()
    }
}

fn kek() -> KekId {
    KekId("kek-1".to_owned())
}

fn key_ring() -> KeyRing {
    let mut material = Zeroizing::new([0u8; 32]);
    OsRng.fill_bytes(&mut *material);
    let encoded = base64::engine::general_purpose::STANDARD.encode(*material);
    KeyRing::from_material(kek(), SecretValue::new(encoded)).unwrap()
}

fn channel(scope: IntegrationScope, credential: Option<CredentialId>) -> IntegrationRecord {
    IntegrationRecord {
        id: IntegrationId::new(Ulid::new()),
        kind: IntegrationKind::GenericApi,
        scope,
        name: "alerts".to_owned(),
        enabled: true,
        config: json!({ "endpoint": HOOK }),
        credential_id: credential,
        event_kinds: vec![],
        suppress_inherited: false,
        content: ContentMode::None,
        version: 1,
        created_by: "tests".to_owned(),
    }
}

async fn snapshot(env: &Env) -> SnapshotHandle {
    let source = PgSnapshotSource::new(
        &env.pools,
        SecretValue::new(env._db.url()),
        format!("litellm-test-opener-listen-{}", Ulid::new()),
    );
    let catalog = PgCatalogStore::new(&env.pools, Arc::new(UlidGen));
    let document = parse_document(EMBEDDED_PRICE_CATALOG).unwrap();
    catalog
        .upsert_embedded(
            DocKind::PriceCatalog,
            EMBEDDED_PRICE_CATALOG,
            &document,
            &[],
        )
        .await
        .unwrap();
    let (mut reloader, handle) = Reloader::new(
        source,
        catalog,
        SystemClock,
        ReloadConfig {
            check_interval: Duration::from_secs(3600),
            deadline: Duration::from_secs(120),
        },
    );
    reloader.start().await.unwrap();
    handle
}

type Service = CredentialService<PgCredentialRepo, Arc<KeyRing>>;

struct Fixture {
    env: Env,
    service: Arc<Service>,
    ring: Arc<KeyRing>,
    org: OrgId,
}

async fn fixture(case: &str) -> Fixture {
    let env = setup(case).await;
    PgKekStore::new(&env.pools)
        .initialize(&kek())
        .await
        .unwrap();
    let ring = Arc::new(key_ring());
    let service = Arc::new(CredentialService::new(
        PgCredentialRepo::new(&env.pools),
        Arc::clone(&ring),
        Arc::new(PlaintextCache::new(Duration::from_secs(300), 100)),
    ));
    let org = OrgId::new(env.tenant().await.org);
    Fixture {
        env,
        service,
        ring,
        org,
    }
}

impl Fixture {
    async fn stored(&self, name: &str, kind: CredentialKind, payload: &[u8]) -> CredentialId {
        self.service
            .create(
                ConfigScope::Org(self.org),
                None,
                name,
                kind,
                payload,
                vec![ORIGIN.to_owned()],
                &kek(),
            )
            .await
            .unwrap()
    }

    /// A webhook row sealed here, owned by `owner` (the platform when `None`).
    fn row(&self, owner: Option<OrgId>, payload: &[u8], origins: &[&str]) -> CredentialRow {
        let id = CredentialId::new(Ulid::new());
        CredentialRow {
            id,
            owner_org: owner,
            owner_user_id: None,
            name: id.to_string(),
            kind: CredentialKind::WebhookUrl,
            allowed_provider: None,
            allowed_origins: origins.iter().map(|origin| (*origin).to_owned()).collect(),
            sealed: self
                .ring
                .seal(&kek(), &credential_aad(id), payload)
                .unwrap(),
            version: 1,
        }
    }
}

#[tokio::test]
async fn webhook_url_is_opened_from_the_snapshot_row_of_the_destinations_own_webhook_credential() {
    bounded(async {
        let fx = fixture("opener_webhook_snapshot").await;
        let hook = fx
            .stored(
                "hook",
                CredentialKind::WebhookUrl,
                br#"{"url":"https://hooks.example.test/services/T1"}"#,
            )
            .await;
        let secret = fx
            .stored(
                "secret",
                CredentialKind::IntegrationSecret,
                br#"{"values":{"token":"t"}}"#,
            )
            .await;
        let handle = snapshot(&fx.env).await;
        assert_eq!(
            handle.row(hook).map(|row| row.kind),
            Some(CredentialKind::WebhookUrl)
        );
        assert_eq!(
            handle.row(secret).map(|row| row.owner_org),
            Some(Some(fx.org))
        );
        assert!(handle.row(CredentialId::new(Ulid::new())).is_none());

        let opener = SecretOpener::new(Arc::clone(&fx.service), Resolver, handle);
        let org = IntegrationScope::Org(fx.org);
        let url = opener
            .open_webhook_url(&channel(org, Some(hook)))
            .await
            .unwrap();
        assert_eq!(url.expose(), HOOK);
        assert_eq!(
            opener.open(&channel(org, Some(hook))).await.unwrap_err(),
            SecretOpenError::NotFound,
            "a webhook credential is never templated into a destination request"
        );
        assert_eq!(
            opener
                .open_webhook_url(&channel(org, Some(secret)))
                .await
                .unwrap_err(),
            SecretOpenError::Invalid,
            "an integration secret is not a webhook URL"
        );
        assert_eq!(
            opener
                .open_webhook_url(&channel(org, None))
                .await
                .unwrap_err(),
            SecretOpenError::NotFound
        );
        assert_eq!(
            opener
                .open_webhook_url(&channel(org, Some(CredentialId::new(Ulid::new()))))
                .await
                .unwrap_err(),
            SecretOpenError::NotFound
        );
        assert_eq!(
            opener
                .open_webhook_url(&channel(IntegrationScope::Global, Some(hook)))
                .await
                .unwrap_err(),
            SecretOpenError::NotFound,
            "a platform channel cannot use an organization's credential"
        );
        fx.env.close().await;
    })
    .await;
}

#[tokio::test]
async fn webhook_url_references_origins_and_unopenable_rows_are_refused_with_their_reason() {
    bounded(async {
        let fx = fixture("opener_webhook_rows").await;
        let platform_ref = fx.row(None, br#"{"url":"secret://env/HOOK_REF"}"#, &[ORIGIN]);
        let platform_down = fx.row(None, br#"{"url":"secret://env/DOWN"}"#, &[ORIGIN]);
        let platform_missing = fx.row(None, br#"{"url":"secret://env/MISSING"}"#, &[ORIGIN]);
        let org_ref = fx.row(
            Some(fx.org),
            br#"{"url":"secret://env/HOOK_REF"}"#,
            &[ORIGIN],
        );
        let org_plain_http = fx.row(
            Some(fx.org),
            br#"{"url":"http://hooks.example.test/services/T1"}"#,
            &[ORIGIN],
        );
        let org_elsewhere = fx.row(
            Some(fx.org),
            br#"{"url":"https://hooks.example.test/services/T1"}"#,
            &["https://other.example.test"],
        );
        let sealed_for_another_id = CredentialRow {
            id: CredentialId::new(Ulid::new()),
            ..fx.row(
                Some(fx.org),
                br#"{"url":"https://hooks.example.test/services/T1"}"#,
                &[ORIGIN],
            )
        };
        let rows = vec![
            platform_ref.clone(),
            platform_down.clone(),
            platform_missing.clone(),
            org_ref.clone(),
            org_plain_http.clone(),
            org_elsewhere.clone(),
            sealed_for_another_id.clone(),
        ];
        let opener = SecretOpener::new(Arc::clone(&fx.service), Resolver, Rows(rows));
        let platform = IntegrationScope::Global;
        let org = IntegrationScope::Org(fx.org);

        let url = opener
            .open_webhook_url(&channel(platform, Some(platform_ref.id)))
            .await
            .unwrap();
        assert_eq!(
            url.expose(),
            HOOK,
            "a platform channel resolves its reference"
        );
        let cases = [
            (platform, &platform_down, SecretOpenError::Unavailable),
            (platform, &platform_missing, SecretOpenError::Invalid),
            (org, &org_ref, SecretOpenError::ReferenceNotAllowed),
            (org, &org_plain_http, SecretOpenError::Invalid),
            (org, &org_elsewhere, SecretOpenError::OriginNotAllowed),
            (org, &sealed_for_another_id, SecretOpenError::Invalid),
        ];
        for (scope, row, expected) in cases {
            assert_eq!(
                opener
                    .open_webhook_url(&channel(scope, Some(row.id)))
                    .await
                    .unwrap_err(),
                expected,
                "{}",
                row.name
            );
        }
        fx.env.close().await;
    })
    .await;
}
