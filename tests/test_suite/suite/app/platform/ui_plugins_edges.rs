//! The key of a UI plugin opened through the credential service (design §8.23.21): only a
//! gateway-wide API-key credential is a plugin's key, an external reference is resolved, and a
//! secret backend that cannot be reached is a transient failure, not an unusable key.

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine;
use litellm_app::integrations::CredentialRows;
use litellm_app::platform::ui_plugins::CredentialPluginKeys;
use litellm_app::secrets::{CredentialService, PlaintextCache};
use litellm_domain::credential::{CredentialKind, credential_aad};
use litellm_domain::ids::{CredentialId, OrgId};
use litellm_domain::secret_ref::SecretRef;
use litellm_infra_postgres::credentials::PgCredentialRepo;
use litellm_infra_secrets::KeyRing;
use litellm_ports::config::CredentialRow;
use litellm_ports::secrets::{Envelope, KekId, SecretError, SecretResolver};
use litellm_ports::ui_plugins::{PluginKeyError, PluginKeys};
use litellm_util::secret::SecretValue;
use rand::RngCore;
use rand::rngs::OsRng;
use ulid::Ulid;
use zeroize::Zeroizing;

use crate::app::integrations::delivery::setup;
use crate::support::bounded;

const INLINE: &str = "plugin-key-inline";
const RESOLVED: &str = "plugin-key-resolved";

/// `KEY_REF` resolves to [`RESOLVED`], `DOWN` is a backend that cannot be reached, anything else
/// does not exist.
struct Resolver;

impl SecretResolver for Resolver {
    fn resolve(
        &self,
        r: &SecretRef,
    ) -> impl Future<Output = Result<SecretValue, SecretError>> + Send {
        let result = match r {
            SecretRef::Env { var } if var == "KEY_REF" => Ok(SecretValue::new(RESOLVED)),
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

/// A credential row sealed here, owned by `owner` (the gateway when `None`).
fn row(
    ring: &KeyRing,
    owner: Option<OrgId>,
    kind: CredentialKind,
    payload: &[u8],
) -> CredentialRow {
    let id = CredentialId::new(Ulid::new());
    CredentialRow {
        id,
        owner_org: owner,
        owner_user_id: None,
        name: id.to_string(),
        kind,
        allowed_provider: None,
        allowed_origins: Vec::new(),
        sealed: ring.seal(&kek(), &credential_aad(id), payload).unwrap(),
        version: 1,
    }
}

#[tokio::test]
async fn only_a_gateway_wide_api_key_credential_opens_as_a_plugin_key() {
    bounded(async {
        let env = setup("ui_plugin_credential_keys").await;
        let ring = Arc::new(key_ring());
        let service = Arc::new(CredentialService::new(
            PgCredentialRepo::new(&env.pools),
            Arc::clone(&ring),
            Arc::new(PlaintextCache::new(Duration::from_secs(300), 100)),
        ));
        let inline = row(
            &ring,
            None,
            CredentialKind::ApiKey,
            br#"{"api_key":"plugin-key-inline"}"#,
        );
        let referenced = row(
            &ring,
            None,
            CredentialKind::ApiKey,
            br#"{"api_key":"secret://env/KEY_REF"}"#,
        );
        let unreachable = row(
            &ring,
            None,
            CredentialKind::ApiKey,
            br#"{"api_key":"secret://env/DOWN"}"#,
        );
        let dangling = row(
            &ring,
            None,
            CredentialKind::ApiKey,
            br#"{"api_key":"secret://env/MISSING"}"#,
        );
        let organizations = row(
            &ring,
            Some(OrgId::new(Ulid::new())),
            CredentialKind::ApiKey,
            br#"{"api_key":"plugin-key-inline"}"#,
        );
        let webhook = row(
            &ring,
            None,
            CredentialKind::WebhookUrl,
            br#"{"url":"https://hooks.example.test/services/T1"}"#,
        );
        let sealed_for_another_id = CredentialRow {
            id: CredentialId::new(Ulid::new()),
            ..row(
                &ring,
                None,
                CredentialKind::ApiKey,
                br#"{"api_key":"plugin-key-inline"}"#,
            )
        };
        let keys = CredentialPluginKeys::new(
            Arc::clone(&service),
            Resolver,
            Rows(vec![
                inline.clone(),
                referenced.clone(),
                unreachable.clone(),
                dangling.clone(),
                organizations.clone(),
                webhook.clone(),
                sealed_for_another_id.clone(),
            ]),
        );
        let opened =
            |result: Result<SecretValue, PluginKeyError>| result.map(|key| key.expose().to_owned());
        assert_eq!(opened(keys.open(inline.id).await), Ok(INLINE.to_owned()));
        assert_eq!(
            opened(keys.open(referenced.id).await),
            Ok(RESOLVED.to_owned()),
            "a reference is resolved"
        );
        let refused = [
            (
                "an unreachable secret backend",
                unreachable.id,
                PluginKeyError::Unavailable,
            ),
            (
                "a reference that does not exist",
                dangling.id,
                PluginKeyError::Unusable,
            ),
            (
                "an organization's credential",
                organizations.id,
                PluginKeyError::Unusable,
            ),
            ("a webhook credential", webhook.id, PluginKeyError::Unusable),
            (
                "a row sealed for another id",
                sealed_for_another_id.id,
                PluginKeyError::Unusable,
            ),
            (
                "a credential the rows do not hold",
                CredentialId::new(Ulid::new()),
                PluginKeyError::Unusable,
            ),
        ];
        for (case, id, expected) in refused {
            assert_eq!(opened(keys.open(id).await), Err(expected), "{case}");
        }
        env.close().await;
    })
    .await;
}
