//! The application side of the gateway's upstream OAuth ports (design §8.10.9, §8.10.12): the
//! actor of a signed in user, `ByokServers` over the credential administration and
//! `UpstreamAuthorizer` over the credential administration and the upstream OAuth exchange, and
//! the authorization a user starts for one server of their own.
//!
//! The exchange itself (the authorization code client, the sealed client credentials) is
//! infrastructure and stays behind [`UpstreamUserOAuth`]; everything that decides which servers a
//! user sees, who may write a key and what is shared lives here, where a test can run it over a
//! real database.

use std::future::Future;
use std::sync::Arc;

use litellm_domain::authz::{Caller, Subject};
use litellm_domain::ids::{EventId, McpServerId, UserId};
use litellm_domain::mcp::session::RouteScope;
use litellm_ports::audit::{AuditEntry, AuditSink};
use litellm_ports::mcp::{CredentialUser, CredentialUsers, UserOAuthError, UserRoles};
use litellm_ports::tenancy::Actor;
use litellm_util::secret::SecretValue;
use ulid::Ulid;
use url::Url;

use super::authorize::{BridgedGrant, ConnectServer, UpstreamAuthError, UpstreamAuthorizer};
use super::byok::{ByokServers, ByokTarget};
use super::{OAuthError, OAuthFlows};
use crate::admin::tenancy::audit_entry;
use crate::mcp::draft_oauth::UserActor;
use crate::mcp::me::{CredentialAdminError, CredentialAdminFlows};

/// The actor of a logged in user as the credential administration sees them: the user and the
/// roles the user holds now.
pub struct UserActors<R>(pub R);

impl<R: UserRoles> UserActors<R> {
    pub async fn actor(&self, user: UserId) -> Result<Actor, OAuthError> {
        let held = self.0.held(&[user]).await.map_err(|error| {
            tracing::error!(%error, "oauth_user_roles_unavailable");
            OAuthError::unavailable()
        })?;
        let grants = held
            .get(&user)
            .map(|rows| rows.iter().map(|(grant, _)| *grant).collect())
            .unwrap_or_default();
        Ok(Actor {
            subject: Subject {
                caller: Caller::Session { user },
                grants,
            },
            audit_id: format!("user:{user}"),
        })
    }
}

/// The actor a server draft's callback acts as: the creator, with the roles held now.
impl<R: UserRoles> UserActor for UserActors<R> {
    async fn actor(&self, user: UserId) -> Option<Actor> {
        UserActors::actor(self, user).await.ok()
    }
}

fn credential_failure(error: &CredentialAdminError) -> OAuthError {
    match error {
        CredentialAdminError::Unavailable => OAuthError::unavailable(),
        _ => OAuthError::access_denied("the server does not take a user key"),
    }
}

/// `ByokServers` over the credential administration: the user's own visible servers and the
/// user's own audited key write.
pub struct CredentialByok<C, R> {
    pub credentials: Arc<C>,
    pub actors: UserActors<R>,
}

impl<C, R> ByokServers for CredentialByok<C, R>
where
    C: CredentialAdminFlows,
    R: UserRoles,
{
    async fn target(
        &self,
        user: UserId,
        server: McpServerId,
    ) -> Result<Option<ByokTarget>, OAuthError> {
        let actor = self.actors.actor(user).await?;
        let visible = self
            .credentials
            .visible_servers(&actor)
            .await
            .map_err(|error| credential_failure(&error))?;
        Ok(visible
            .into_iter()
            .find(|row| row.server == server && row.auth == "byok")
            .map(|row| ByokTarget { name: row.name }))
    }

    async fn store_key(
        &self,
        user: UserId,
        server: McpServerId,
        key: SecretValue,
    ) -> Result<(), OAuthError> {
        let actor = self.actors.actor(user).await?;
        self.credentials
            .store_key(&actor, server, key)
            .await
            .map_err(|error| credential_failure(&error))
    }
}

/// Why a user's authorization of their own server did not start.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum OwnAuthorizationError {
    #[error(transparent)]
    Credential(#[from] CredentialAdminError),
    #[error(transparent)]
    Upstream(#[from] UpstreamAuthError),
}

/// The authorization of one server by a user who asks for it on the management API, with no client
/// waiting for a code: the user's right to it first, then the upstream's page for that user alone.
pub struct OwnAuthorization<C, O> {
    pub credentials: Arc<C>,
    pub flows: Arc<O>,
    pub audit: Arc<dyn AuditSink>,
}

impl<C: CredentialAdminFlows, O: OAuthFlows> OwnAuthorization<C, O> {
    /// Where to send the browser of the actor's user. A start that succeeded is one audit row
    /// (user ruling 2026-12-04), a refused one none; the upstream's `state` is parked by then, so
    /// a row that cannot be written is logged and the user still goes on.
    pub async fn start(
        &self,
        actor: &Actor,
        server: McpServerId,
    ) -> Result<Url, OwnAuthorizationError> {
        let user = self.credentials.authorization_user(actor, server).await?;
        let url = self.flows.own_start(user.id, server).await?;
        let base = audit_entry(actor, EventId::new(Ulid::new()));
        let row = AuditEntry {
            id: base.id,
            actor_kind: base.actor_kind,
            actor_id: base.actor_id,
            jwt_subject: base.jwt_subject,
            action: "mcp_user_credential_authorize",
            target_kind: "mcp_user_credential",
            target_id: format!("{}:{server}", user.id),
            org: Some(user.org),
            details: serde_json::json!({}),
        };
        if self.audit.record(row).await.is_err() {
            tracing::error!(event = "mcp_user_authorization_audit_failed", %server, user = %user.id);
        }
        Ok(url)
    }
}

/// The exchange with the upstream authorization servers of the platform's servers, for a user
/// already resolved: infrastructure behind the application's `UpstreamAuthorizer`.
pub trait UpstreamUserOAuth: Send + Sync {
    /// The upstream authorization URL `user` is sent to for `server`; the callback is `redirect`.
    fn start(
        &self,
        user: &CredentialUser,
        server: McpServerId,
        redirect: &Url,
    ) -> impl Future<Output = Result<Url, UserOAuthError>> + Send;

    /// Exchanges the callback's code and stores the user's credential.
    fn complete(
        &self,
        user: &CredentialUser,
        server: McpServerId,
        code: &str,
        state: &str,
        issuer: Option<&str>,
    ) -> impl Future<Output = Result<(), UserOAuthError>> + Send;

    /// Redeems the callback's code of a bridged authorization; nothing is stored.
    fn redeem(
        &self,
        user: &CredentialUser,
        server: McpServerId,
        code: &str,
        state: &str,
        issuer: Option<&str>,
    ) -> impl Future<Output = Result<BridgedGrant, UpstreamAuthError>> + Send;

    /// Renews a bridged authorization with the refresh token its holder presents.
    fn renew(
        &self,
        user: &CredentialUser,
        server: McpServerId,
        refresh: &SecretValue,
    ) -> impl Future<Output = Result<BridgedGrant, UpstreamAuthError>> + Send;

    /// Whether the client the platform server `name` is registered as is confidential.
    fn confidential_client(
        &self,
        name: &str,
    ) -> impl Future<Output = Result<bool, UserOAuthError>> + Send;
}

/// `UpstreamAuthorizer` over the credential administration and the upstream OAuth exchange: which
/// visible servers want the user's own authorization, where to send the user, and the callback.
pub struct UpstreamConnect<C, R, U, O> {
    pub credentials: Arc<C>,
    pub actors: UserActors<R>,
    pub users: U,
    pub upstream: Arc<O>,
}

impl<C, R, U: CredentialUsers, O> UpstreamConnect<C, R, U, O> {
    async fn user(&self, user: UserId) -> Result<CredentialUser, UpstreamAuthError> {
        self.users
            .resolve(user)
            .await
            .map_err(|e| UpstreamAuthError::from_cause(&e))?
            .ok_or(UpstreamAuthError::Unknown)
    }
}

fn upstream_failure(error: UserOAuthError) -> UpstreamAuthError {
    match error {
        UserOAuthError::Unavailable => UpstreamAuthError::Unavailable,
        _ => UpstreamAuthError::Failed,
    }
}

impl<C, R, U, O> UpstreamAuthorizer for UpstreamConnect<C, R, U, O>
where
    C: CredentialAdminFlows,
    R: UserRoles,
    U: CredentialUsers,
    O: UpstreamUserOAuth,
{
    async fn pending(
        &self,
        user: UserId,
        scope: &RouteScope,
    ) -> Result<Vec<ConnectServer>, UpstreamAuthError> {
        let actor = self
            .actors
            .actor(user)
            .await
            .map_err(|_| UpstreamAuthError::Unavailable)?;
        let visible = self
            .credentials
            .visible_servers(&actor)
            .await
            .map_err(|e| UpstreamAuthError::from_cause(&e))?;
        Ok(visible
            .into_iter()
            .filter(|row| row.auth == "oauth")
            .filter(|row| match scope {
                RouteScope::Aggregate | RouteScope::Proxy => true,
                RouteScope::Server(name) => *name == row.name,
                RouteScope::Toolset(_) => false,
            })
            .map(|row| ConnectServer {
                id: row.server,
                name: row.name,
                connected: row.credential.is_some(),
            })
            .collect())
    }

    async fn start(
        &self,
        user: UserId,
        server: McpServerId,
        redirect: &Url,
    ) -> Result<Url, UpstreamAuthError> {
        let user = self.user(user).await?;
        self.upstream
            .start(&user, server, redirect)
            .await
            .map_err(upstream_failure)
    }

    async fn complete(
        &self,
        user: UserId,
        server: McpServerId,
        code: &str,
        state: &str,
        issuer: Option<&str>,
    ) -> Result<(), UpstreamAuthError> {
        let user = self.user(user).await?;
        self.upstream
            .complete(&user, server, code, state, issuer)
            .await
            .map_err(upstream_failure)
    }

    async fn bridged(
        &self,
        user: UserId,
        name: &str,
    ) -> Result<Option<McpServerId>, UpstreamAuthError> {
        let actor = self
            .actors
            .actor(user)
            .await
            .map_err(|_| UpstreamAuthError::Unavailable)?;
        let visible = self
            .credentials
            .visible_servers(&actor)
            .await
            .map_err(|e| UpstreamAuthError::from_cause(&e))?;
        Ok(visible
            .into_iter()
            .find(|row| row.auth == "bridge" && row.name == name)
            .map(|row| row.server))
    }

    async fn redeem(
        &self,
        user: UserId,
        server: McpServerId,
        code: &str,
        state: &str,
        issuer: Option<&str>,
    ) -> Result<BridgedGrant, UpstreamAuthError> {
        let user = self.user(user).await?;
        self.upstream
            .redeem(&user, server, code, state, issuer)
            .await
    }

    async fn renew(
        &self,
        user: UserId,
        server: McpServerId,
        refresh: &SecretValue,
    ) -> Result<BridgedGrant, UpstreamAuthError> {
        let user = self.user(user).await?;
        self.upstream.renew(&user, server, refresh).await
    }

    async fn confidential_client(&self, name: &str) -> Result<bool, UpstreamAuthError> {
        self.upstream
            .confidential_client(name)
            .await
            .map_err(upstream_failure)
    }
}
