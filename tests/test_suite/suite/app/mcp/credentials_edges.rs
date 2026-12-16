//! The per-user credential service beyond `credentials`: a setup base that cannot carry a path,
//! every store failure of the credential and variable stores, the OAuth refusals of a discard, the
//! service behind the resolver's `UserUpstream` seam, and the delegated token of a provider.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use litellm_app::mcp::credentials::{
    CredError, CredentialConfig, DelegatedTokens, InvalidSetupBase, ServerCredentials, SetupLinks,
    TokenOutcome, UserCredentialService, UserDelegatedTokens, UserUpstream,
};
use litellm_domain::ids::{EventId, McpServerId, OrgId, UserId};
use litellm_domain::mcp::auth::{DcrMode, DiscoveryMode, StaticScheme, UpstreamAuth};
use litellm_domain::mcp::variable::{McpVariable, Resolved, VarScope};
use litellm_ports::mcp::{
    CredentialInvalidation, CredentialInvalidationError, CredentialUser, CredentialUsers,
    NewUserCredential, PutOutcome, StoredUserCredential, StoredUserVariables,
    UpstreamCredentialStore, UserCredentialError, UserCredentialKind, UserCredentialMeta,
    UserOAuth, UserOAuthError, UserVariableStore,
};
use litellm_ports::tenancy::{AuditActorKind, AuditEntry};
use litellm_util::secret::SecretValue;
use ulid::Ulid;
use url::Url;

/// A credential store that answers every call with `failure`, or is empty and takes every write.
#[derive(Clone, Default)]
struct Creds {
    failure: Option<UserCredentialError>,
}

impl Creds {
    fn answer<T>(&self, ok: T) -> Result<T, UserCredentialError> {
        match &self.failure {
            Some(failure) => Err(failure.clone()),
            None => Ok(ok),
        }
    }
}

impl UpstreamCredentialStore for Creds {
    async fn get(
        &self,
        _: UserId,
        _: McpServerId,
        _: UserCredentialKind,
    ) -> Result<Option<StoredUserCredential>, UserCredentialError> {
        self.answer(None)
    }

    async fn put(&self, _: &NewUserCredential, _: &AuditEntry) -> Result<u64, UserCredentialError> {
        self.answer(1)
    }

    async fn put_if_version(
        &self,
        _: &NewUserCredential,
        _: u64,
    ) -> Result<PutOutcome, UserCredentialError> {
        self.answer(PutOutcome::Stale)
    }

    async fn delete(
        &self,
        _: UserId,
        _: McpServerId,
        _: UserCredentialKind,
        _: &AuditEntry,
    ) -> Result<bool, UserCredentialError> {
        self.answer(false)
    }

    async fn delete_if_unchanged(
        &self,
        _: &StoredUserCredential,
        _: &AuditEntry,
    ) -> Result<bool, UserCredentialError> {
        self.answer(false)
    }

    async fn list_for_server(
        &self,
        _: McpServerId,
        _: Option<UserId>,
        _: Option<(UserId, UserCredentialKind)>,
        _: u32,
    ) -> Result<Vec<UserCredentialMeta>, UserCredentialError> {
        self.answer(Vec::new())
    }

    async fn delete_for_org(&self, _: OrgId) -> Result<u64, UserCredentialError> {
        self.answer(0)
    }
}

/// A variable store that answers every call with `failure`, or holds `values` for everyone.
#[derive(Clone, Default)]
struct Vars {
    failure: Option<UserCredentialError>,
    values: Option<Resolved>,
}

impl Vars {
    fn answer<T>(&self, ok: T) -> Result<T, UserCredentialError> {
        match &self.failure {
            Some(failure) => Err(failure.clone()),
            None => Ok(ok),
        }
    }
}

impl UserVariableStore for Vars {
    async fn get(
        &self,
        _: UserId,
        _: McpServerId,
    ) -> Result<Option<StoredUserVariables>, UserCredentialError> {
        let stored = self
            .values
            .clone()
            .map(|values| StoredUserVariables { values, version: 1 });
        self.answer(stored)
    }

    async fn put(
        &self,
        _: UserId,
        _: OrgId,
        _: McpServerId,
        _: &Resolved,
        _: &AuditEntry,
    ) -> Result<u64, UserCredentialError> {
        self.answer(1)
    }

    async fn delete(
        &self,
        _: UserId,
        _: McpServerId,
        _: &AuditEntry,
    ) -> Result<bool, UserCredentialError> {
        self.answer(true)
    }
}

/// The user's OAuth grant: the token it yields (or why not) and how a discard ends.
#[derive(Clone, Copy)]
struct Grant {
    token: Result<&'static str, UserOAuthError>,
    discard: Result<(), UserOAuthError>,
}

impl Default for Grant {
    fn default() -> Grant {
        Grant {
            token: Ok("oauth-token"),
            discard: Ok(()),
        }
    }
}

impl UserOAuth for Grant {
    async fn token(
        &self,
        _: &CredentialUser,
        _: McpServerId,
    ) -> Result<SecretValue, UserOAuthError> {
        self.token.map(SecretValue::new)
    }

    async fn renew(
        &self,
        _: &CredentialUser,
        _: McpServerId,
        _: &SecretValue,
    ) -> Result<SecretValue, UserOAuthError> {
        self.token
            .map(|token| SecretValue::new(format!("{token}-renewed")))
    }

    async fn discard(
        &self,
        _: &CredentialUser,
        _: McpServerId,
        _: &SecretValue,
    ) -> Result<(), UserOAuthError> {
        self.discard
    }
}

/// An invalidation channel that counts what it announced.
#[derive(Clone, Default)]
struct Bus(Arc<AtomicUsize>);

impl CredentialInvalidation for Bus {
    async fn invalidate(
        &self,
        _: UserId,
        _: McpServerId,
    ) -> Result<(), CredentialInvalidationError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

type Service = UserCredentialService<Creds, Vars, Grant, Bus>;

fn service(creds: Creds, vars: Vars, grant: Grant, bus: Bus) -> Service {
    UserCredentialService::new(
        creds,
        vars,
        grant,
        bus,
        SetupLinks::new(Url::parse("https://gw.example.test/base/").unwrap()).unwrap(),
        CredentialConfig {
            variable_ttl: Duration::from_secs(300),
            variable_capacity: 100,
        },
    )
}

fn user() -> CredentialUser {
    CredentialUser {
        id: UserId::new(Ulid::new()),
        org: OrgId::new(Ulid::new()),
        email: None,
    }
}

fn audit() -> AuditEntry {
    AuditEntry {
        id: EventId::new(Ulid::new()),
        actor_kind: AuditActorKind::User,
        actor_id: "credential-test".to_owned(),
        jwt_subject: None,
    }
}

fn byok() -> UpstreamAuth {
    UpstreamAuth::Byok {
        scheme: StaticScheme::Bearer,
    }
}

fn auth_code() -> UpstreamAuth {
    UpstreamAuth::Oauth2AuthorizationCode {
        discovery: DiscoveryMode::PerServer,
        dcr: DcrMode::None,
        identity_binding: Default::default(),
        token_validation: Vec::new(),
    }
}

fn user_var(name: &str) -> McpVariable {
    McpVariable {
        name: name.to_owned(),
        scope: VarScope::User,
        secret: true,
        description: None,
    }
}

fn spec<'a>(
    id: McpServerId,
    auth: &'a UpstreamAuth,
    variables: &'a [McpVariable],
    global: &'a Resolved,
) -> ServerCredentials<'a> {
    ServerCredentials {
        id,
        auth,
        variables,
        global_values: global,
    }
}

/// Every store failure and what the service answers for it.
fn store_failures() -> [(UserCredentialError, CredError); 3] {
    [
        (UserCredentialError::StaleKek, CredError::KekRotating),
        (UserCredentialError::Unreadable, CredError::Unavailable),
        (
            UserCredentialError::Db("connection reset".to_owned()),
            CredError::Unavailable,
        ),
    ]
}

#[test]
fn a_setup_base_that_cannot_carry_a_path_is_refused() {
    for base in ["mailto:ops@example.test", "data:text/plain,setup"] {
        assert_eq!(
            SetupLinks::new(Url::parse(base).unwrap()).unwrap_err(),
            InvalidSetupBase,
            "{base}"
        );
    }
}

#[tokio::test]
async fn a_credential_store_failure_fails_a_key_write_and_a_revoke_without_announcing_anything() {
    let (auth, global) = (byok(), Resolved::new());
    let server = spec(McpServerId::new(Ulid::new()), &auth, &[], &global);
    for (failure, expected) in store_failures() {
        let bus = Bus::default();
        let service = service(
            Creds {
                failure: Some(failure.clone()),
            },
            Vars::default(),
            Grant::default(),
            bus.clone(),
        );
        let alice = user();
        let stored = service
            .store_byok(&alice, &server, SecretValue::new("sk-user-key"), &audit())
            .await;
        assert_eq!(stored.unwrap_err(), expected, "{failure:?}");
        let revoked = service.revoke(&alice, server.id, &audit).await;
        assert_eq!(revoked.unwrap_err(), expected, "{failure:?}");
        assert_eq!(bus.0.load(Ordering::SeqCst), 0, "{failure:?}");
    }
}

#[tokio::test]
async fn a_variable_store_failure_fails_a_write_and_a_clear() {
    let (auth, global) = (UpstreamAuth::None, Resolved::new());
    let declared = [user_var("TENANT")];
    let server = spec(McpServerId::new(Ulid::new()), &auth, &declared, &global);
    for (failure, expected) in store_failures() {
        let service = service(
            Creds::default(),
            Vars {
                failure: Some(failure.clone()),
                values: None,
            },
            Grant::default(),
            Bus::default(),
        );
        let alice = user();
        let written = service
            .store_variables(
                &alice,
                &server,
                Resolved::from([("TENANT".to_owned(), SecretValue::new("acme"))]),
                &audit(),
            )
            .await;
        assert_eq!(written.unwrap_err(), expected, "{failure:?}");
        // Only empty values: the stored row is deleted, and that write fails alike.
        let emptied = service
            .store_variables(
                &alice,
                &server,
                Resolved::from([("TENANT".to_owned(), SecretValue::new(""))]),
                &audit(),
            )
            .await;
        assert_eq!(emptied.unwrap_err(), expected, "{failure:?}");
        let cleared = service.clear_variables(&alice, server.id, &audit()).await;
        assert_eq!(cleared.unwrap_err(), expected, "{failure:?}");
    }
}

#[tokio::test]
async fn an_unreadable_variable_row_is_unset_and_other_read_failures_are_errors() {
    let (auth, global) = (UpstreamAuth::None, Resolved::new());
    let declared = [user_var("TENANT")];
    let server = spec(McpServerId::new(Ulid::new()), &auth, &declared, &global);
    let unreadable = service(
        Creds::default(),
        Vars {
            failure: Some(UserCredentialError::Unreadable),
            values: None,
        },
        Grant::default(),
        Bus::default(),
    );
    let TokenOutcome::NeedsVariables { names, setup_url } =
        unreadable.get_token(&user(), &server).await.unwrap()
    else {
        panic!("an unreadable row leaves the variable unset");
    };
    assert_eq!(names, ["TENANT"]);
    assert_eq!(setup_url.path(), "/base/connect");

    for (failure, expected) in [
        (UserCredentialError::StaleKek, CredError::KekRotating),
        (
            UserCredentialError::Db("timeout".to_owned()),
            CredError::Unavailable,
        ),
    ] {
        let service = service(
            Creds::default(),
            Vars {
                failure: Some(failure.clone()),
                values: None,
            },
            Grant::default(),
            Bus::default(),
        );
        assert_eq!(
            service
                .resolve_variables(&user(), &server)
                .await
                .unwrap_err(),
            expected,
            "{failure:?}"
        );
    }
}

#[tokio::test]
async fn a_key_store_that_cannot_be_read_fails_the_byok_token() {
    let (auth, global) = (byok(), Resolved::new());
    let server = spec(McpServerId::new(Ulid::new()), &auth, &[], &global);
    for (failure, expected) in [
        (UserCredentialError::StaleKek, CredError::KekRotating),
        (
            UserCredentialError::Db("timeout".to_owned()),
            CredError::Unavailable,
        ),
    ] {
        let service = service(
            Creds {
                failure: Some(failure.clone()),
            },
            Vars::default(),
            Grant::default(),
            Bus::default(),
        );
        assert_eq!(
            service.get_token(&user(), &server).await.unwrap_err(),
            expected,
            "{failure:?}"
        );
    }
}

#[tokio::test]
async fn a_discard_the_identity_check_refuses_keeps_the_credential_and_announces_nothing() {
    for (failure, expected) in [
        (
            UserOAuthError::PrincipalMismatch,
            CredError::PrincipalMismatch,
        ),
        (
            UserOAuthError::IdentityUnverified,
            CredError::IdentityUnverified,
        ),
        (UserOAuthError::Unavailable, CredError::Unavailable),
    ] {
        let bus = Bus::default();
        let service = service(
            Creds::default(),
            Vars::default(),
            Grant {
                token: Ok("oauth-token"),
                discard: Err(failure),
            },
            bus.clone(),
        );
        let discarded = service
            .discard_token(
                &user(),
                McpServerId::new(Ulid::new()),
                &SecretValue::new("refused"),
            )
            .await;
        assert_eq!(discarded.unwrap_err(), expected, "{failure:?}");
        assert_eq!(bus.0.load(Ordering::SeqCst), 0, "{failure:?}");
    }
}

#[tokio::test]
async fn the_user_upstream_seam_is_the_service_itself() {
    let bus = Bus::default();
    let service = service(
        Creds::default(),
        Vars {
            failure: None,
            values: Some(Resolved::from([(
                "TENANT".to_owned(),
                SecretValue::new("acme"),
            )])),
        },
        Grant::default(),
        bus.clone(),
    );
    let (auth, global) = (auth_code(), Resolved::new());
    let declared = [user_var("TENANT")];
    let id = McpServerId::new(Ulid::new());
    let server = spec(id, &auth, &declared, &global);
    let alice = user();

    let TokenOutcome::Token(token) = UserUpstream::token(&service, &alice, &server)
        .await
        .unwrap()
    else {
        panic!("a granted server yields the user's token");
    };
    assert_eq!(token.expose(), "oauth-token");
    let values = UserUpstream::variables(&service, &alice, &server)
        .await
        .unwrap();
    assert_eq!(values["TENANT"].expose(), "acme");
    let TokenOutcome::Token(renewed) =
        UserUpstream::renew(&service, &alice, &server, &SecretValue::new("oauth-token"))
            .await
            .unwrap()
    else {
        panic!("a renewable grant yields a new token");
    };
    assert_eq!(renewed.expose(), "oauth-token-renewed");
    let again = UserUpstream::discard(
        &service,
        &alice,
        id,
        &SecretValue::new("oauth-token-renewed"),
    )
    .await
    .unwrap();
    assert_eq!(again.path(), "/base/authorize/flow");
    assert_eq!(bus.0.load(Ordering::SeqCst), 1, "the discard is announced");
}

/// The user directory: the user it knows, none, or a failure.
struct Directory(Result<Option<CredentialUser>, UserCredentialError>);

impl CredentialUsers for Directory {
    async fn resolve(&self, _: UserId) -> Result<Option<CredentialUser>, UserCredentialError> {
        self.0.clone()
    }
}

#[tokio::test]
async fn a_delegated_token_is_the_users_own_grant_and_nothing_without_one() {
    let server = McpServerId::new(Ulid::new());
    let granted = UserDelegatedTokens::new(
        Arc::new(service(
            Creds::default(),
            Vars::default(),
            Grant::default(),
            Bus::default(),
        )),
        Directory(Ok(Some(user()))),
    );
    let token = granted
        .delegated(UserId::new(Ulid::new()), server)
        .await
        .unwrap()
        .expect("a granted user has a token");
    assert_eq!(token.expose(), "oauth-token");

    let ungranted = UserDelegatedTokens::new(
        Arc::new(service(
            Creds::default(),
            Vars::default(),
            Grant {
                token: Err(UserOAuthError::ReauthorizationRequired),
                discard: Ok(()),
            },
            Bus::default(),
        )),
        Directory(Ok(Some(user()))),
    );
    assert!(
        ungranted
            .delegated(UserId::new(Ulid::new()), server)
            .await
            .unwrap()
            .is_none()
    );

    let unknown = UserDelegatedTokens::new(
        Arc::new(service(
            Creds::default(),
            Vars::default(),
            Grant::default(),
            Bus::default(),
        )),
        Directory(Ok(None)),
    );
    assert!(
        unknown
            .delegated(UserId::new(Ulid::new()), server)
            .await
            .unwrap()
            .is_none()
    );

    let unreadable = UserDelegatedTokens::new(
        Arc::new(service(
            Creds::default(),
            Vars::default(),
            Grant::default(),
            Bus::default(),
        )),
        Directory(Err(UserCredentialError::Db("down".to_owned()))),
    );
    assert_eq!(
        unreadable
            .delegated(UserId::new(Ulid::new()), server)
            .await
            .unwrap_err(),
        CredError::Unavailable
    );
}
