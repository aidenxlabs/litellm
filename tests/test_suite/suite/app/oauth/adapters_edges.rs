//! The application side of the gateway's upstream OAuth ports (design §8.10.9, §8.10.12): the actor
//! of a signed in user, the user key page over the credential administration, and the connection
//! page over the upstream exchange, with every failure of a collaborator mapped to the answer the
//! caller gets.
//!
//! D2 exception: the role directory, the credential administration, the user directory and the
//! upstream exchange are typed stand-ins answering fixed rows; the real ones are covered over
//! PostgreSQL in `app::mcp` and `infra_mcp`. These cases check the adapters' own decisions.

use std::collections::BTreeMap;
use std::future::Future;
use std::sync::{Arc, Mutex, PoisonError};

use jiff::Timestamp;
use litellm_app::mcp::draft_oauth::UserActor;
use litellm_app::mcp::me::{
    CredentialAdminError, CredentialAdminFlows, CredentialInfo, OwnServerCredential,
    UserCredentialKind, UserCredentialRow, VariableState, VisibleServer,
};
use litellm_app::oauth::OAuthErrorKind;
use litellm_app::oauth::adapters::{
    CredentialByok, UpstreamConnect, UpstreamUserOAuth, UserActors,
};
use litellm_app::oauth::authorize::{
    BridgedGrant, ConnectServer, UpstreamAuthError, UpstreamAuthorizer,
};
use litellm_app::oauth::byok::{ByokServers, ByokTarget};
use litellm_domain::authz::{Caller, Role, RoleGrant, RoleScope};
use litellm_domain::ids::{McpServerId, OrgId, UserId};
use litellm_domain::mcp::session::RouteScope;
use litellm_ports::mcp::{
    CredentialUser, CredentialUsers, DirectoryError, HeldRoles, UserCredentialError,
    UserOAuthError, UserRoles,
};
use litellm_ports::tenancy::Actor;
use litellm_util::secret::SecretValue;
use ulid::Ulid;
use url::Url;

struct Roles(Option<HeldRoles>);

impl UserRoles for Roles {
    fn held(
        &self,
        _users: &[UserId],
    ) -> impl Future<Output = Result<HeldRoles, DirectoryError>> + Send {
        std::future::ready(
            self.0
                .clone()
                .ok_or_else(|| DirectoryError("the directory is down".to_owned())),
        )
    }
}

/// Answers `visible_servers` and `store_key` with fixed results and records the key writes;
/// nothing else of the credential administration is used by the adapters.
struct Servers {
    visible: Result<Vec<VisibleServer>, CredentialAdminError>,
    store: Result<(), CredentialAdminError>,
    stored: Mutex<Vec<(String, McpServerId, String)>>,
}

impl Servers {
    fn new(
        visible: Result<Vec<VisibleServer>, CredentialAdminError>,
        store: Result<(), CredentialAdminError>,
    ) -> Arc<Servers> {
        Arc::new(Servers {
            visible,
            store,
            stored: Mutex::new(Vec::new()),
        })
    }
}

fn unused<T>() -> std::future::Ready<Result<T, CredentialAdminError>> {
    std::future::ready(Err(CredentialAdminError::Forbidden))
}

impl CredentialAdminFlows for Servers {
    fn own_credentials(
        &self,
        _actor: &Actor,
    ) -> impl Future<Output = Result<Vec<OwnServerCredential>, CredentialAdminError>> + Send {
        unused()
    }

    fn visible_servers(
        &self,
        _actor: &Actor,
    ) -> impl Future<Output = Result<Vec<VisibleServer>, CredentialAdminError>> + Send {
        std::future::ready(self.visible.clone())
    }

    fn store_key(
        &self,
        actor: &Actor,
        server: McpServerId,
        key: SecretValue,
    ) -> impl Future<Output = Result<(), CredentialAdminError>> + Send {
        if self.store.is_ok() {
            self.stored
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push((actor.audit_id.clone(), server, key.expose().to_owned()));
        }
        std::future::ready(self.store.clone())
    }

    fn remove_key(
        &self,
        _actor: &Actor,
        _server: McpServerId,
    ) -> impl Future<Output = Result<(), CredentialAdminError>> + Send {
        unused()
    }

    fn remove_authorization(
        &self,
        _actor: &Actor,
        _server: McpServerId,
    ) -> impl Future<Output = Result<(), CredentialAdminError>> + Send {
        unused()
    }

    fn authorization_status(
        &self,
        _actor: &Actor,
        _server: McpServerId,
    ) -> impl Future<Output = Result<Option<CredentialInfo>, CredentialAdminError>> + Send {
        unused()
    }

    fn authorization_user(
        &self,
        _actor: &Actor,
        _server: McpServerId,
    ) -> impl Future<Output = Result<CredentialUser, CredentialAdminError>> + Send {
        unused()
    }

    fn variables(
        &self,
        _actor: &Actor,
        _server: McpServerId,
    ) -> impl Future<Output = Result<Vec<VariableState>, CredentialAdminError>> + Send {
        unused()
    }

    fn store_variables(
        &self,
        _actor: &Actor,
        _server: McpServerId,
        _values: BTreeMap<String, String>,
    ) -> impl Future<Output = Result<(), CredentialAdminError>> + Send {
        unused()
    }

    fn clear_variables(
        &self,
        _actor: &Actor,
        _server: McpServerId,
    ) -> impl Future<Output = Result<(), CredentialAdminError>> + Send {
        unused()
    }

    fn variable_status(
        &self,
        _actor: &Actor,
    ) -> impl Future<Output = Result<Vec<(McpServerId, Vec<String>)>, CredentialAdminError>> + Send
    {
        unused()
    }

    fn list_user_credentials(
        &self,
        _actor: &Actor,
        _server: McpServerId,
        _after: Option<(UserId, UserCredentialKind)>,
        _want: u32,
    ) -> impl Future<Output = Result<Vec<UserCredentialRow>, CredentialAdminError>> + Send {
        unused()
    }

    fn revoke_user_credentials(
        &self,
        _actor: &Actor,
        _server: McpServerId,
        _user: UserId,
    ) -> impl Future<Output = Result<(), CredentialAdminError>> + Send {
        unused()
    }
}

/// Resolves every user to `user`, or fails as an unreadable store when `user` is an error.
struct Users(Result<Option<CredentialUser>, UserCredentialError>);

impl CredentialUsers for Users {
    fn resolve(
        &self,
        _user: UserId,
    ) -> impl Future<Output = Result<Option<CredentialUser>, UserCredentialError>> + Send {
        std::future::ready(self.0.clone())
    }
}

/// The upstream exchange: succeeds, or fails every call with `failure`.
struct Upstream {
    failure: Option<UserOAuthError>,
}

impl Upstream {
    fn answer<T>(&self, value: T) -> Result<T, UserOAuthError> {
        self.failure.map_or(Ok(value), Err)
    }

    fn grant(&self) -> Result<BridgedGrant, UpstreamAuthError> {
        match self.failure {
            Some(_) => Err(UpstreamAuthError::Revoked),
            None => Ok(BridgedGrant {
                access: SecretValue::new("upstream-access"),
                refresh: Some(SecretValue::new("upstream-refresh")),
                expires_at: Timestamp::from_second(1_900_000_000).unwrap(),
                scopes: vec!["read".to_owned()],
            }),
        }
    }
}

impl UpstreamUserOAuth for Upstream {
    fn start(
        &self,
        _user: &CredentialUser,
        _server: McpServerId,
        redirect: &Url,
    ) -> impl Future<Output = Result<Url, UserOAuthError>> + Send {
        let mut url = Url::parse("https://idp.example.test/authorize").unwrap();
        url.query_pairs_mut()
            .append_pair("redirect_uri", redirect.as_str());
        std::future::ready(self.answer(url))
    }

    fn complete(
        &self,
        _user: &CredentialUser,
        _server: McpServerId,
        _code: &str,
        _state: &str,
        _issuer: Option<&str>,
    ) -> impl Future<Output = Result<(), UserOAuthError>> + Send {
        std::future::ready(self.answer(()))
    }

    fn redeem(
        &self,
        _user: &CredentialUser,
        _server: McpServerId,
        _code: &str,
        _state: &str,
        _issuer: Option<&str>,
    ) -> impl Future<Output = Result<BridgedGrant, UpstreamAuthError>> + Send {
        std::future::ready(self.grant())
    }

    fn renew(
        &self,
        _user: &CredentialUser,
        _server: McpServerId,
        _refresh: &SecretValue,
    ) -> impl Future<Output = Result<BridgedGrant, UpstreamAuthError>> + Send {
        std::future::ready(self.grant())
    }

    fn confidential_client(
        &self,
        _name: &str,
    ) -> impl Future<Output = Result<bool, UserOAuthError>> + Send {
        std::future::ready(self.answer(true))
    }
}

fn server() -> McpServerId {
    McpServerId::new(Ulid::new())
}

fn user() -> UserId {
    UserId::new(Ulid::new())
}

fn visible(id: McpServerId, name: &str, auth: &'static str, connected: bool) -> VisibleServer {
    VisibleServer {
        server: id,
        name: name.to_owned(),
        transport: "http",
        auth,
        credential: connected.then(|| CredentialInfo {
            kind: UserCredentialKind::OAuth,
            expires_at: None,
            scopes: Vec::new(),
            updated_at: Timestamp::from_second(1_800_000_000).unwrap(),
        }),
        missing_variables: Vec::new(),
    }
}

fn admin_of(org: OrgId) -> RoleGrant {
    RoleGrant {
        role: Role::OrgAdmin,
        scope: RoleScope::Org(org),
    }
}

fn roles_of(user: UserId, org: OrgId) -> Roles {
    Roles(Some(BTreeMap::from([(
        user,
        vec![(admin_of(org), Some(org))],
    )])))
}

fn credential_user(id: UserId) -> CredentialUser {
    CredentialUser {
        id,
        org: OrgId::new(Ulid::new()),
        email: None,
    }
}

#[tokio::test]
async fn a_user_actor_holds_the_roles_held_now_and_an_unreadable_directory_is_unavailable() {
    let (member, stranger) = (user(), user());
    let org = OrgId::new(Ulid::new());
    let actors = UserActors(roles_of(member, org));

    let actor = actors.actor(member).await.unwrap();
    assert_eq!(actor.subject.caller, Caller::Session { user: member });
    assert_eq!(actor.subject.grants, [admin_of(org)]);
    assert_eq!(actor.audit_id, format!("user:{member}"));
    let bare = UserActor::actor(&actors, stranger).await.unwrap();
    assert!(
        bare.subject.grants.is_empty(),
        "a user without rows holds no role"
    );

    let down = UserActors(Roles(None));
    assert_eq!(
        down.actor(member).await.unwrap_err().kind,
        OAuthErrorKind::TemporarilyUnavailable
    );
    assert!(
        UserActor::actor(&down, member).await.is_none(),
        "a draft callback gets no actor when the roles cannot be read"
    );
}

#[tokio::test]
async fn the_user_key_page_finds_only_visible_byok_servers_and_maps_credential_failures() {
    let me = user();
    let org = OrgId::new(Ulid::new());
    let (byok, oauth) = (server(), server());
    let byok_ok = CredentialByok {
        credentials: Servers::new(
            Ok(vec![
                visible(byok, "keyed", "byok", false),
                visible(oauth, "authorized", "oauth", false),
            ]),
            Ok(()),
        ),
        actors: UserActors(roles_of(me, org)),
    };
    assert_eq!(
        byok_ok.target(me, byok).await.unwrap(),
        Some(ByokTarget {
            name: "keyed".to_owned()
        })
    );
    assert_eq!(byok_ok.target(me, oauth).await.unwrap(), None);
    byok_ok
        .store_key(me, byok, SecretValue::new("user-key"))
        .await
        .unwrap();
    assert_eq!(
        *byok_ok.credentials.stored.lock().unwrap(),
        [(format!("user:{me}"), byok, "user-key".to_owned())]
    );

    let failing = CredentialByok {
        credentials: Servers::new(
            Err(CredentialAdminError::Unavailable),
            Err(CredentialAdminError::NotByok),
        ),
        actors: UserActors(roles_of(me, org)),
    };
    assert_eq!(
        failing.target(me, byok).await.unwrap_err().kind,
        OAuthErrorKind::TemporarilyUnavailable
    );
    let refused = failing
        .store_key(me, byok, SecretValue::new("user-key"))
        .await
        .unwrap_err();
    assert_eq!(refused.kind, OAuthErrorKind::AccessDenied);
    assert_eq!(refused.description, "the server does not take a user key");

    let no_roles = CredentialByok {
        credentials: Servers::new(Ok(Vec::new()), Ok(())),
        actors: UserActors(Roles(None)),
    };
    assert_eq!(
        no_roles.target(me, byok).await.unwrap_err().kind,
        OAuthErrorKind::TemporarilyUnavailable
    );
}

fn connect(
    users: Users,
    failure: Option<UserOAuthError>,
    rows: Vec<VisibleServer>,
) -> UpstreamConnect<Servers, Roles, Users, Upstream> {
    let me = user();
    UpstreamConnect {
        credentials: Servers::new(Ok(rows), Ok(())),
        actors: UserActors(roles_of(me, OrgId::new(Ulid::new()))),
        users,
        upstream: Arc::new(Upstream { failure }),
    }
}

#[tokio::test]
async fn pending_servers_follow_the_route_scope_and_a_toolset_lists_none() {
    let (alpha, beta) = (server(), server());
    let rows = vec![
        visible(alpha, "alpha", "oauth", true),
        visible(beta, "beta", "oauth", false),
        visible(server(), "gamma", "byok", false),
    ];
    let me = user();
    let upstream = connect(Users(Ok(Some(credential_user(me)))), None, rows);
    let all = upstream.pending(me, &RouteScope::Aggregate).await.unwrap();
    assert_eq!(
        all,
        [
            ConnectServer {
                id: alpha,
                name: "alpha".to_owned(),
                connected: true,
            },
            ConnectServer {
                id: beta,
                name: "beta".to_owned(),
                connected: false,
            },
        ]
    );
    let one = upstream
        .pending(me, &RouteScope::Server("beta".to_owned()))
        .await
        .unwrap();
    assert_eq!(one.len(), 1);
    assert_eq!(one[0].id, beta);
    assert!(
        upstream
            .pending(me, &RouteScope::Toolset("tools".to_owned()))
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn the_upstream_exchange_runs_for_a_known_user_and_its_failures_are_mapped() {
    let me = user();
    let target = server();
    let redirect = Url::parse("https://gw.example.test/callback").unwrap();
    let known = || Users(Ok(Some(credential_user(me))));

    let working = connect(known(), None, Vec::new());
    let sent_to = working.start(me, target, &redirect).await.unwrap();
    assert_eq!(sent_to.host_str(), Some("idp.example.test"));
    working
        .complete(
            me,
            target,
            "code",
            "state",
            Some("https://idp.example.test"),
        )
        .await
        .unwrap();
    let grant = working
        .redeem(me, target, "code", "state", None)
        .await
        .unwrap();
    assert_eq!(grant.access.expose(), "upstream-access");
    let renewed = working
        .renew(me, target, &SecretValue::new("upstream-refresh"))
        .await
        .unwrap();
    assert_eq!(renewed.scopes, ["read"]);

    let unavailable = connect(known(), Some(UserOAuthError::Unavailable), Vec::new());
    assert_eq!(
        unavailable
            .complete(me, target, "code", "state", None)
            .await
            .unwrap_err(),
        UpstreamAuthError::Unavailable
    );
    let rejected = connect(
        known(),
        Some(UserOAuthError::ReauthorizationRequired),
        Vec::new(),
    );
    assert_eq!(
        rejected.start(me, target, &redirect).await.unwrap_err(),
        UpstreamAuthError::Failed
    );
    assert_eq!(
        rejected
            .complete(me, target, "code", "state", None)
            .await
            .unwrap_err(),
        UpstreamAuthError::Failed
    );
    assert_eq!(
        rejected
            .renew(me, target, &SecretValue::new("old"))
            .await
            .unwrap_err(),
        UpstreamAuthError::Revoked
    );

    let gone = connect(Users(Ok(None)), None, Vec::new());
    assert_eq!(
        gone.redeem(me, target, "code", "state", None)
            .await
            .unwrap_err(),
        UpstreamAuthError::Unknown,
        "a user that is gone redeems nothing"
    );
    assert_eq!(
        gone.renew(me, target, &SecretValue::new("refresh"))
            .await
            .unwrap_err(),
        UpstreamAuthError::Unknown
    );
    let unreadable = connect(
        Users(Err(UserCredentialError::Db("connection reset".to_owned()))),
        None,
        Vec::new(),
    );
    assert_eq!(
        unreadable
            .complete(me, target, "code", "state", None)
            .await
            .unwrap_err(),
        UpstreamAuthError::Unavailable
    );
}
