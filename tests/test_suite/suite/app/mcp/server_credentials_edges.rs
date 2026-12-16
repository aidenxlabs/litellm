//! The server credential resolver beyond the per-call cases of `server_credentials`: the probe
//! credentials of an administrator and of the gateway itself, the identity provider of each login
//! method, the remaining subject, exchange and id-jag secret shapes, a user the directory cannot
//! give, an unset user variable, and the signing key set when the key store fails.

use std::time::Duration;

use litellm_app::mcp::catalog::{AccessIssue, CatalogCredentials, CredentialScope};
use litellm_app::mcp::credentials::{SubjectError, TokenOutcome};
use litellm_app::mcp::server_credentials::{ServerCredentialResolver, ServerSecret, SignerJwks};
use litellm_app::mcp::server_ops::{CredentialIssue, ProbeCredentials};
use litellm_app::oauth::UpstreamSigningKeys;
use litellm_domain::authz::AuthMethod;
use litellm_domain::ids::{CredentialId, IdentityProviderId, McpServerId, OrgId, UserId};
use litellm_infra_mcp::McpUpstreamHeaders;
use litellm_ports::mcp::{
    CredentialSource, CredentialUser, CredentialUsers, ResolvedCredential, ServerRepoError,
    SigningKeyRepo, SigningKeyRow, UserCredentialError,
};
use litellm_ports::tenancy::AuditEntry;
use litellm_util::secret::SecretValue;
use ulid::Ulid;
use url::Url;

use super::server_credentials::{
    Secrets, Subjects, Tokens, Users, authorization_code, aws_auth, caller, exchange, header,
    id_jag, jwt_signer_auth, kids, member, pem_key, rig, rsa_pem, server, static_key,
    user_variable,
};
use crate::app::router::fixture::World;
use crate::support::capture_logs;

fn sent(credential: &ResolvedCredential, name: &str) -> Option<String> {
    credential
        .headers
        .iter()
        .find(|(candidate, _)| *candidate == name)
        .map(|(_, value)| value.expose().to_owned())
}

#[test]
fn the_resolver_debug_names_no_part_of_it() {
    let rig = rig();
    assert_eq!(
        format!("{:?}", rig.resolver),
        "ServerCredentialResolver(..)"
    );
}

#[tokio::test]
async fn an_administrator_probe_uses_the_servers_own_key_or_reports_the_missing_credential() {
    let rig = rig();
    let admin = UserId::new(Ulid::new());
    let platform = server(None, static_key());
    rig.secrets.give(
        &platform,
        Ok(ServerSecret::Value(SecretValue::new("platform-key"))),
    );
    let credential = ProbeCredentials::resolve(&rig.resolver, &platform, admin)
        .await
        .unwrap();
    assert_eq!(
        sent(&credential, "x-api-key").as_deref(),
        Some("platform-key")
    );
    assert_eq!(credential.kind, CredentialSource::Platform);

    // A server that needs the administrator's own grant: no grant yet is a missing credential.
    let per_user = server(None, authorization_code());
    rig.users.token_is(|| {
        Ok(TokenOutcome::NeedsAuthorization {
            url: Url::parse("https://gw.example.test/authorize").unwrap(),
        })
    });
    assert_eq!(
        ProbeCredentials::resolve(&rig.resolver, &per_user, admin)
            .await
            .unwrap_err(),
        CredentialIssue::Missing
    );
    // A user store that answers with no token at all is a fault, not a user action.
    rig.users.token_is(|| Ok(TokenOutcome::NoUserCredential));
    assert_eq!(
        ProbeCredentials::resolve(&rig.resolver, &per_user, admin)
            .await
            .unwrap_err(),
        CredentialIssue::Internal
    );
    let org_sigv4 = server(Some(OrgId::new(Ulid::new())), aws_auth());
    assert_eq!(
        ProbeCredentials::resolve(&rig.resolver, &org_sigv4, admin)
            .await
            .unwrap_err(),
        CredentialIssue::Internal
    );
}

#[tokio::test]
async fn a_service_probe_has_no_user_so_only_the_servers_own_credential_resolves() {
    let rig = rig();
    let org = OrgId::new(Ulid::new());
    let own = server(Some(org), static_key());
    rig.secrets
        .give(&own, Ok(ServerSecret::Value(SecretValue::new("org-key"))));
    let credential = ProbeCredentials::resolve_service(&rig.resolver, &own)
        .await
        .unwrap();
    assert_eq!(sent(&credential, "x-api-key").as_deref(), Some("org-key"));
    assert_eq!(credential.kind, CredentialSource::Org(org));

    // A token exchange needs a user to exchange for; the gateway itself has none.
    let exchanged = server(None, exchange());
    assert_eq!(
        ProbeCredentials::resolve_service(&rig.resolver, &exchanged)
            .await
            .unwrap_err(),
        CredentialIssue::Missing
    );
    assert!(
        rig.subjects.asks().is_empty(),
        "no subject is asked for nobody"
    );
    let org_sigv4 = server(Some(org), aws_auth());
    assert_eq!(
        ProbeCredentials::resolve_service(&rig.resolver, &org_sigv4)
            .await
            .unwrap_err(),
        CredentialIssue::Internal
    );
}

#[tokio::test]
async fn every_identity_provider_login_names_its_provider_for_the_subject_token() {
    let rig = rig();
    let row = server(None, exchange());
    let user = UserId::new(Ulid::new());
    let provider = IdentityProviderId::new(Ulid::new());
    for via in [
        AuthMethod::Introspection { provider },
        AuthMethod::Webhook { provider },
        AuthMethod::TrustedHeader { provider },
    ] {
        let principal = caller(Some(user), via, &[], &[]);
        let access = CatalogCredentials::resolve(&rig.resolver, &principal, &row)
            .await
            .unwrap();
        assert_eq!(access.scope, CredentialScope::User(user), "{via:?}");
        let asked = rig.subjects.asks();
        assert_eq!(asked.last().unwrap().idp, Some(provider), "{via:?}");
    }
    assert_eq!(rig.subjects.asks().len(), 3);
}

#[tokio::test]
async fn an_unavailable_or_refused_subject_token_is_a_server_fault() {
    let rig = rig();
    let row = server(None, exchange());
    for error in [SubjectError::Unavailable, SubjectError::NotExchange] {
        *rig.subjects.result.lock().unwrap() = Err(error.clone());
        assert_eq!(
            CatalogCredentials::resolve(&rig.resolver, &member(), &row)
                .await
                .unwrap_err(),
            AccessIssue::Internal,
            "{error:?}"
        );
    }
}

#[tokio::test]
async fn token_exchange_presents_its_client_and_refuses_a_credential_of_another_kind() {
    let rig = rig();
    let with_client = server(None, exchange());
    rig.secrets.give(
        &with_client,
        Ok(ServerSecret::Client {
            client_id: "exchange-client".to_owned(),
            secret: SecretValue::new("exchange-secret"),
        }),
    );
    let access = CatalogCredentials::resolve(&rig.resolver, &member(), &with_client)
        .await
        .unwrap();
    assert_eq!(
        header(&access, "authorization").as_deref(),
        Some("Bearer upstream-token")
    );

    let with_key = server(None, exchange());
    rig.secrets.give(
        &with_key,
        Ok(ServerSecret::Value(SecretValue::new("not-a-client"))),
    );
    let asked = rig.subjects.asks().len();
    assert_eq!(
        CatalogCredentials::resolve(&rig.resolver, &member(), &with_key)
            .await
            .unwrap_err(),
        AccessIssue::Internal
    );
    assert_eq!(
        rig.subjects.asks().len(),
        asked,
        "a misfit credential stops before the subject is asked for"
    );
}

#[tokio::test]
async fn id_jag_with_a_client_secret_credential_signs_for_the_user() {
    let rig = rig();
    let row = server(Some(OrgId::new(Ulid::new())), id_jag());
    rig.secrets.give(
        &row,
        Ok(ServerSecret::Client {
            client_id: "jag-client".to_owned(),
            secret: SecretValue::new("jag-secret"),
        }),
    );
    let user = UserId::new(Ulid::new());
    let principal = caller(Some(user), AuthMethod::VirtualKey, &[], &[]);
    let access = CatalogCredentials::resolve(&rig.resolver, &principal, &row)
        .await
        .unwrap();
    assert_eq!(access.scope, CredentialScope::User(user));
    assert_eq!(
        header(&access, "authorization").as_deref(),
        Some("Bearer upstream-token")
    );
}

#[tokio::test]
async fn a_declared_user_variable_without_a_value_asks_the_user_to_set_it_up() {
    let rig = rig();
    let mut row = server(None, litellm_domain::mcp::auth::UpstreamAuth::None);
    row.def
        .static_headers
        .insert("x-tenant".to_owned(), "${TENANT}".to_owned());
    row.variables = vec![user_variable("TENANT")];
    assert_eq!(
        CatalogCredentials::resolve(&rig.resolver, &member(), &row)
            .await
            .unwrap_err(),
        AccessIssue::AuthRequired
    );
}

/// A user directory that does not know the caller, or cannot be read.
struct Directory(Result<(), UserCredentialError>);

impl CredentialUsers for Directory {
    async fn resolve(&self, _: UserId) -> Result<Option<CredentialUser>, UserCredentialError> {
        self.0.clone().map(|()| None)
    }
}

#[tokio::test]
async fn a_caller_the_user_directory_cannot_give_is_a_server_fault() {
    let row = server(None, authorization_code());
    for answer in [Ok(()), Err(UserCredentialError::Db("down".to_owned()))] {
        let users = Users::new();
        let resolver = ServerCredentialResolver::new(
            Secrets::default(),
            McpUpstreamHeaders::new(),
            Tokens::new(),
            users.clone(),
            Subjects::new(),
            Directory(answer.clone()),
        );
        assert_eq!(
            CatalogCredentials::resolve(&resolver, &member(), &row)
                .await
                .unwrap_err(),
            AccessIssue::Internal,
            "{answer:?}"
        );
        assert_eq!(users.asked(), 0, "the user store is never asked for nobody");
    }
}

/// A signing key store that cannot be read, and counts how often it was asked.
#[derive(Clone, Default)]
struct BrokenKeys {
    asked: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

impl BrokenKeys {
    fn asked(&self) -> usize {
        self.asked.load(std::sync::atomic::Ordering::SeqCst)
    }

    fn refuse<T>(&self) -> Result<T, ServerRepoError> {
        self.asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Err(ServerRepoError::Db("the key store is down".to_owned()))
    }
}

impl SigningKeyRepo for BrokenKeys {
    async fn signing_keys(&self, _: McpServerId) -> Result<Vec<SigningKeyRow>, ServerRepoError> {
        self.refuse()
    }

    async fn published_signing_keys(
        &self,
        _: &[McpServerId],
    ) -> Result<Vec<SigningKeyRow>, ServerRepoError> {
        self.refuse()
    }

    async fn add_next_signing_key(
        &self,
        _: &AuditEntry,
        _: McpServerId,
        _: CredentialId,
        _: UserId,
        _: Option<&litellm_ports::idempotency::IdempotencyKey>,
    ) -> Result<litellm_ports::idempotency::Guarded<SigningKeyRow>, ServerRepoError> {
        self.refuse()
    }

    async fn promote_signing_key(
        &self,
        _: &AuditEntry,
        _: McpServerId,
        _: CredentialId,
        _: UserId,
        _: Duration,
    ) -> Result<litellm_ports::config::McpServerRow, ServerRepoError> {
        self.refuse()
    }
}

#[tokio::test]
async fn a_failing_key_store_publishes_the_current_keys_only_and_is_logged() {
    let (logs, _guard) = capture_logs();
    let secrets = Secrets::default();
    let signer = server(None, jwt_signer_auth());
    secrets.give(&signer, Ok(pem_key(&rsa_pem(), Some("current"))));
    let mut world = World::new();
    world.mcp_global.servers = vec![signer];
    let store = BrokenKeys::default();
    let jwks = SignerJwks::new(secrets, store.clone(), world.publish().await);
    let keys = jwks.keys().await;
    assert_eq!(kids(&keys), ["current"]);
    assert_eq!(store.asked(), 1);
    let text = logs.text();
    assert!(
        text.contains("mcp_jwt_signer_rotated_keys_unreadable"),
        "{text}"
    );
}

#[tokio::test]
async fn without_a_platform_signer_the_shared_set_is_empty_and_the_key_store_is_not_asked() {
    let secrets = Secrets::default();
    let plain = server(None, static_key());
    secrets.give(&plain, Ok(ServerSecret::Value(SecretValue::new("key"))));
    let mut world = World::new();
    world.mcp_global.servers = vec![plain];
    let store = BrokenKeys::default();
    let jwks = SignerJwks::new(secrets, store.clone(), world.publish().await);
    assert!(jwks.keys().await.is_empty());
    assert_eq!(store.asked(), 0);
}
