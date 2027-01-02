//! A user's own upstream credentials and variables, and the administrators' view of them (design
//! §8.10.9, §8.10.15, plan P7 Task 32).
//!
//! A user manages only their own credentials, for servers of the platform or of their own
//! organization. No response carries a key, a token or a variable value: a credential is shown
//! as its kind, expiry and scopes, a variable as set or unset. An administrator lists and revokes
//! the credentials of other users of an organization they manage, judged per user by the roles
//! that user holds now. Every write drops the cached copies on every instance and the token hot
//! cache, through the credential service.

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::sync::Arc;

use jiff::Timestamp;
use litellm_domain::authz::{
    Action, AdminResource, Decision, OwnerReach, RoleScope, Target, authorize, owner_reach,
};
use litellm_domain::ids::{EventId, McpServerId, OrgId, TeamId, UserId};
use litellm_domain::mcp::auth::UpstreamAuth;
use litellm_domain::mcp::server::{ApprovalStatus, Visibility};
use litellm_domain::mcp::variable::{McpVariable, Resolved, VarScope};
use litellm_ports::clock::IdGen;
use litellm_ports::config::{Grantee, McpServerRow};
pub use litellm_ports::mcp::UserCredentialKind;
use litellm_ports::mcp::{
    CredentialInvalidation, CredentialUser, CredentialUsers, McpServerRepo,
    UpstreamCredentialStore, UserCredentialMeta, UserOAuth, UserRoles, UserVariableStore,
};
use litellm_ports::mcp_catalog::GrantAdminRepo;
use litellm_ports::tenancy::{Actor, AuditEntry};
use litellm_util::secret::SecretValue;

use super::credentials::{CredError, ServerCredentials, UserCredentialService};
use crate::admin::tenancy::audit_entry;
use crate::admin::visible_keyset;
use crate::platform::acting_user;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CredentialAdminError {
    #[error("not permitted")]
    Forbidden,
    #[error("not found")]
    NotFound,
    #[error("the server does not take a user supplied key")]
    NotByok,
    #[error("the server does not authorize users with an authorization code")]
    NotOauth,
    #[error("the key is empty, too long or contains control characters")]
    InvalidKey,
    #[error("`{0}` is not a variable the server declares for users")]
    UndeclaredVariable(String),
    #[error("a key rotation is in progress")]
    KekRotating,
    #[error("the service is unavailable")]
    Unavailable,
}

impl From<CredError> for CredentialAdminError {
    fn from(error: CredError) -> CredentialAdminError {
        match error {
            CredError::NotByok => CredentialAdminError::NotByok,
            CredError::InvalidKey => CredentialAdminError::InvalidKey,
            CredError::UndeclaredVariable(name) => CredentialAdminError::UndeclaredVariable(name),
            CredError::KekRotating => CredentialAdminError::KekRotating,
            CredError::PrincipalMismatch
            | CredError::IdentityUnverified
            | CredError::Unavailable => CredentialAdminError::Unavailable,
        }
    }
}

/// What a credential is, never what it holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CredentialInfo {
    pub kind: UserCredentialKind,
    pub expires_at: Option<Timestamp>,
    pub scopes: Vec<String>,
    pub updated_at: Timestamp,
}

/// One server of the user's view: how it authenticates the user, whether the user has authorized
/// it, and the user variables still unset.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnServerCredential {
    pub server: McpServerId,
    pub name: String,
    /// `byok`, `oauth` or `none`.
    pub auth: &'static str,
    pub credential: Option<CredentialInfo>,
    pub missing_variables: Vec<String>,
}

/// One server the user may see: what it is and how the user stands with it. Never a credential.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VisibleServer {
    pub server: McpServerId,
    pub name: String,
    pub transport: &'static str,
    /// `byok`, `oauth` or `none`.
    pub auth: &'static str,
    pub credential: Option<CredentialInfo>,
    pub missing_variables: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VariableState {
    pub name: String,
    pub secret: bool,
    pub description: Option<String>,
    pub set: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserCredentialRow {
    pub user: UserId,
    pub org: OrgId,
    pub info: CredentialInfo,
}

pub trait CredentialAdminFlows: Send + Sync + 'static {
    fn own_credentials(
        &self,
        actor: &Actor,
    ) -> impl Future<Output = Result<Vec<OwnServerCredential>, CredentialAdminError>> + Send;

    /// Every active server the user may see: those of the user's organizations, and the global
    /// ones open to every key or granted to the user's organizations, teams or projects.
    fn visible_servers(
        &self,
        actor: &Actor,
    ) -> impl Future<Output = Result<Vec<VisibleServer>, CredentialAdminError>> + Send;

    /// The active servers the user sees when working in `team` (`None` lists every server the user
    /// sees across their organizations).
    fn visible_servers_in_team(
        &self,
        actor: &Actor,
        team: Option<TeamId>,
    ) -> impl Future<Output = Result<Vec<VisibleServer>, CredentialAdminError>> + Send {
        let _ = team;
        self.visible_servers(actor)
    }

    fn store_key(
        &self,
        actor: &Actor,
        server: McpServerId,
        key: SecretValue,
    ) -> impl Future<Output = Result<(), CredentialAdminError>> + Send;

    fn remove_key(
        &self,
        actor: &Actor,
        server: McpServerId,
    ) -> impl Future<Output = Result<(), CredentialAdminError>> + Send;

    fn remove_authorization(
        &self,
        actor: &Actor,
        server: McpServerId,
    ) -> impl Future<Output = Result<(), CredentialAdminError>> + Send;

    fn authorization_status(
        &self,
        actor: &Actor,
        server: McpServerId,
    ) -> impl Future<Output = Result<Option<CredentialInfo>, CredentialAdminError>> + Send;

    /// The user who may authorize `server` with an authorization code, with the organization the
    /// credential is then stored under; refused as the status of that authorization is.
    fn authorization_user(
        &self,
        actor: &Actor,
        server: McpServerId,
    ) -> impl Future<Output = Result<CredentialUser, CredentialAdminError>> + Send;

    fn variables(
        &self,
        actor: &Actor,
        server: McpServerId,
    ) -> impl Future<Output = Result<Vec<VariableState>, CredentialAdminError>> + Send;

    fn store_variables(
        &self,
        actor: &Actor,
        server: McpServerId,
        values: BTreeMap<String, String>,
    ) -> impl Future<Output = Result<(), CredentialAdminError>> + Send;

    fn clear_variables(
        &self,
        actor: &Actor,
        server: McpServerId,
    ) -> impl Future<Output = Result<(), CredentialAdminError>> + Send;

    /// The servers with user variables the caller has not set, with the names.
    fn variable_status(
        &self,
        actor: &Actor,
    ) -> impl Future<Output = Result<Vec<(McpServerId, Vec<String>)>, CredentialAdminError>> + Send;

    /// At most `want` credentials of `server` the actor reads, after `after` in `(user, kind)`
    /// order (a keyset page, ruling 144 C1).
    fn list_user_credentials(
        &self,
        actor: &Actor,
        server: McpServerId,
        after: Option<(UserId, UserCredentialKind)>,
        want: u32,
    ) -> impl Future<Output = Result<Vec<UserCredentialRow>, CredentialAdminError>> + Send;

    fn revoke_user_credentials(
        &self,
        actor: &Actor,
        server: McpServerId,
        user: UserId,
    ) -> impl Future<Output = Result<(), CredentialAdminError>> + Send;
}

pub struct CredentialAdminService<M, S, V, A, I, U, R, Sv, Gr, G> {
    credentials: Arc<UserCredentialService<S, V, A, I>>,
    meta: M,
    users: U,
    roles: R,
    servers: Sv,
    grants: Gr,
    ids: G,
}

fn info_of(meta: &UserCredentialMeta) -> CredentialInfo {
    CredentialInfo {
        kind: meta.kind,
        expires_at: meta.expires_at,
        scopes: meta.scopes.clone(),
        updated_at: meta.updated_at,
    }
}

fn auth_label(auth: &UpstreamAuth) -> &'static str {
    match auth {
        UpstreamAuth::Byok { .. } => "byok",
        UpstreamAuth::Oauth2AuthorizationCode { .. } => "oauth",
        UpstreamAuth::OauthDelegate { dcr_bridge: true } => "bridge",
        _ => "none",
    }
}

fn user_variables(row: &McpServerRow) -> impl Iterator<Item = &McpVariable> {
    row.variables
        .iter()
        .filter(|var| var.scope == VarScope::User)
}

fn decided(actor: &Actor, action: Action, target: Target) -> bool {
    matches!(authorize(&actor.subject, &action, &target), Decision::Allow)
}

impl<M, S, V, A, I, U, R, Sv, Gr, G> CredentialAdminService<M, S, V, A, I, U, R, Sv, Gr, G>
where
    M: UpstreamCredentialStore,
    S: UpstreamCredentialStore,
    V: UserVariableStore,
    A: UserOAuth,
    I: CredentialInvalidation,
    U: CredentialUsers,
    R: UserRoles,
    Sv: McpServerRepo,
    Gr: GrantAdminRepo,
    G: IdGen,
{
    /// `meta` lists credential metadata (it never opens a secret); `credentials` is the service
    /// the gateway resolves tokens with, so a write here drops what that service caches.
    pub fn new(
        credentials: Arc<UserCredentialService<S, V, A, I>>,
        meta: M,
        users: U,
        roles: R,
        servers: Sv,
        grants: Gr,
        ids: G,
    ) -> Self {
        CredentialAdminService {
            credentials,
            meta,
            users,
            roles,
            servers,
            grants,
            ids,
        }
    }

    /// The gateway user behind the caller, who may manage their own credentials.
    async fn own_user(&self, actor: &Actor) -> Result<CredentialUser, CredentialAdminError> {
        let id = acting_user(actor).ok_or(CredentialAdminError::Forbidden)?;
        let user = self
            .users
            .resolve(id)
            .await
            .map_err(|error| {
                tracing::error!(%error, "mcp_credential_user_unavailable");
                CredentialAdminError::Unavailable
            })?
            .ok_or(CredentialAdminError::Forbidden)?;
        let target = Target {
            org: Some(user.org),
            owner_user: Some(user.id),
            ..Target::default()
        };
        if decided(actor, Action::ManageOwnMcpCredential, target) {
            Ok(user)
        } else {
            Err(CredentialAdminError::Forbidden)
        }
    }

    /// The user identity scoped to `row`: an organization's own server seals per-user credentials
    /// and variables under that organization's key, while a global server uses `user.org`.
    fn user_for(user: &CredentialUser, row: &McpServerRow) -> CredentialUser {
        CredentialUser {
            id: user.id,
            org: row.def.owner_org.unwrap_or(user.org),
            email: user.email.clone(),
        }
    }

    /// A server `user` sees (the one reachability rule of [`Self::visible_rows`], the same as
    /// `me/mcp-servers`); any other is as absent as a missing one.
    async fn own_server(
        &self,
        actor: &Actor,
        user: &CredentialUser,
        id: McpServerId,
    ) -> Result<McpServerRow, CredentialAdminError> {
        self.visible_rows(actor, user, None)
            .await?
            .into_iter()
            .find(|row| row.id == id)
            .ok_or(CredentialAdminError::NotFound)
    }

    /// The caller and the server they see under `id`, which authorizes its users with an
    /// authorization code.
    async fn own_oauth_server(
        &self,
        actor: &Actor,
        id: McpServerId,
    ) -> Result<(CredentialUser, McpServerRow), CredentialAdminError> {
        let user = self.own_user(actor).await?;
        let row = self.own_server(actor, &user, id).await?;
        if auth_label(&row.def.auth) != "oauth" {
            return Err(CredentialAdminError::NotOauth);
        }
        Ok((user, row))
    }

    async fn own_servers(
        &self,
        orgs: &BTreeSet<OrgId>,
    ) -> Result<Vec<McpServerRow>, CredentialAdminError> {
        let mut rows = self.servers.list(None).await.map_err(|error| {
            tracing::error!(%error, "mcp_credential_servers_unavailable");
            CredentialAdminError::Unavailable
        })?;
        for org in orgs {
            rows.extend(self.servers.list(Some(*org)).await.map_err(|error| {
                tracing::error!(%error, "mcp_credential_servers_unavailable");
                CredentialAdminError::Unavailable
            })?);
        }
        rows.retain(|row| row.def.approval_status == ApprovalStatus::Active);
        Ok(rows)
    }

    /// A fresh audit entry for a credential write made by `actor`: each write is its own
    /// `audit_log` row.
    fn audit(&self, actor: &Actor) -> AuditEntry {
        audit_entry(actor, EventId::new(self.ids.ulid()))
    }

    /// The organizations and grantees whose grants reach `user` (or `team` alone when requested):
    /// the same grantees the data plane matches against a principal.
    async fn scope(
        &self,
        actor: &Actor,
        user: &CredentialUser,
        team: Option<TeamId>,
    ) -> Result<(BTreeSet<OrgId>, Vec<Grantee>), CredentialAdminError> {
        let held = self.roles.held(&[user.id]).await.map_err(|error| {
            tracing::error!(%error, "mcp_visible_roles_unavailable");
            CredentialAdminError::Unavailable
        })?;
        let role_rows = held.get(&user.id).map(Vec::as_slice).unwrap_or_default();
        if let Some(team_id) = team {
            let team_org = self
                .grants
                .grantee_org(Grantee::Team(team_id))
                .await
                .map_err(|error| {
                    tracing::error!(%error, "mcp_visible_team_unavailable");
                    CredentialAdminError::Unavailable
                })?
                .ok_or(CredentialAdminError::NotFound)?;
            let in_team = role_rows
                .iter()
                .map(|(grant, _)| grant.scope)
                .chain(actor.subject.grants.iter().map(|grant| grant.scope))
                .any(|scope| match scope {
                    RoleScope::Platform => true,
                    RoleScope::Org(org) => org == team_org,
                    RoleScope::Team(held_team) => held_team == team_id,
                    RoleScope::Project(_) => false,
                });
            if !in_team {
                return Err(CredentialAdminError::NotFound);
            }
            return Ok((
                BTreeSet::from([team_org]),
                vec![Grantee::Org(team_org), Grantee::Team(team_id)],
            ));
        }
        let mut orgs = BTreeSet::from([user.org]);
        let mut grantees = Vec::new();
        for (grant, row_org) in role_rows {
            if let Some(org) = row_org {
                orgs.insert(*org);
            }
            match grant.scope {
                RoleScope::Org(org) => {
                    orgs.insert(org);
                }
                RoleScope::Team(team_id) => grantees.push(Grantee::Team(team_id)),
                RoleScope::Project(project) => grantees.push(Grantee::Project(project)),
                RoleScope::Platform => {}
            }
        }
        grantees.extend(orgs.iter().copied().map(Grantee::Org));
        Ok((orgs, grantees))
    }

    /// The active servers `user` sees: their organizations' own, and the global ones open to every
    /// key or granted to one of the user's grantees, directly or through an access group. A global
    /// server that needs a grant and has none is absent, as it is on the data plane.
    async fn visible_rows(
        &self,
        actor: &Actor,
        user: &CredentialUser,
        team: Option<TeamId>,
    ) -> Result<Vec<McpServerRow>, CredentialAdminError> {
        let (orgs, grantees) = self.scope(actor, user, team).await?;
        let granted: BTreeSet<McpServerId> = self
            .grants
            .granted_servers(&orgs)
            .await
            .map_err(|error| {
                tracing::error!(%error, "mcp_visible_grants_unavailable");
                CredentialAdminError::Unavailable
            })?
            .into_iter()
            .filter(|(_, grantee)| grantees.contains(grantee))
            .map(|(server, _)| server)
            .collect();
        Ok(self
            .own_servers(&orgs)
            .await?
            .into_iter()
            .filter(|row| {
                row.def.owner_org.is_some_and(|owner| orgs.contains(&owner))
                    || row.def.visibility == Visibility::AllKeys
                    || granted.contains(&row.id)
            })
            .collect())
    }

    /// At most `limit` credentials of `server`, of `user` alone when given, after `after` in
    /// `(user, kind)` order.
    async fn metas(
        &self,
        server: McpServerId,
        user: Option<UserId>,
        after: Option<(UserId, UserCredentialKind)>,
        limit: u32,
    ) -> Result<Vec<UserCredentialMeta>, CredentialAdminError> {
        self.meta
            .list_for_server(server, user, after, limit)
            .await
            .map_err(|error| {
                tracing::error!(%error, "mcp_credential_listing_unavailable");
                CredentialAdminError::Unavailable
            })
    }

    /// The credentials of one user on `server`: at most one per kind.
    async fn user_metas(
        &self,
        server: McpServerId,
        user: UserId,
    ) -> Result<Vec<UserCredentialMeta>, CredentialAdminError> {
        let kinds = u32::try_from(UserCredentialKind::ALL.len()).unwrap_or(u32::MAX);
        self.metas(server, Some(user), None, kinds).await
    }

    /// The rows of `metas` the actor reads, each judged on its own Target: a credential of
    /// another organization than the server's own is left out, as is one whose owner the actor
    /// does not reach.
    async fn readable_credentials(
        &self,
        actor: &Actor,
        row: &McpServerRow,
        metas: Vec<UserCredentialMeta>,
    ) -> Result<Vec<UserCredentialRow>, CredentialAdminError> {
        let read = Action::Read(AdminResource::McpUserCredentials);
        let confined = |meta: &UserCredentialMeta| row.def.owner_org.is_none_or(|o| o == meta.org);
        let reach_org = |meta: &UserCredentialMeta| row.def.owner_org.unwrap_or(meta.org);
        let mut rows = Vec::new();
        for meta in metas.iter().filter(|meta| confined(meta)) {
            let org = reach_org(meta);
            let reach = self.reaches(org, std::iter::once(meta.user)).await?;
            let target = Target {
                org: row.def.owner_org,
                owner_user: Some(meta.user),
                owner_reach: reach.get(&meta.user).copied(),
                ..Target::default()
            };
            if decided(actor, read, target) {
                rows.push(UserCredentialRow {
                    user: meta.user,
                    org: meta.org,
                    info: info_of(meta),
                });
            }
        }
        Ok(rows)
    }

    async fn own_info(
        &self,
        user: &CredentialUser,
        server: McpServerId,
        kind: UserCredentialKind,
    ) -> Result<Option<CredentialInfo>, CredentialAdminError> {
        Ok(self
            .user_metas(server, user.id)
            .await?
            .iter()
            .find(|meta| meta.user == user.id && meta.kind == kind)
            .map(info_of))
    }

    /// The server as the credential service takes it. Global variable values are not needed here:
    /// only the variables declared for users are read, set or cleared.
    fn creds<'a>(row: &'a McpServerRow, none: &'a Resolved) -> ServerCredentials<'a> {
        ServerCredentials {
            id: row.id,
            auth: &row.def.auth,
            variables: &row.variables,
            global_values: none,
        }
    }

    async fn reaches(
        &self,
        org: OrgId,
        users: impl Iterator<Item = UserId>,
    ) -> Result<BTreeMap<UserId, OwnerReach>, CredentialAdminError> {
        let wanted: Vec<UserId> = users.collect::<BTreeSet<_>>().into_iter().collect();
        if wanted.is_empty() {
            return Ok(BTreeMap::new());
        }
        let held = self.roles.held(&wanted).await.map_err(|error| {
            tracing::error!(%error, "mcp_credential_roles_unavailable");
            CredentialAdminError::Unavailable
        })?;
        Ok(wanted
            .into_iter()
            .map(|user| {
                let reach = held
                    .get(&user)
                    .map_or(OwnerReach::NotInOrg, |grants| owner_reach(grants, org));
                (user, reach)
            })
            .collect())
    }

    async fn managed_server(&self, id: McpServerId) -> Result<McpServerRow, CredentialAdminError> {
        self.servers
            .get(id)
            .await
            .map_err(|error| {
                tracing::error!(%error, "mcp_credential_server_unavailable");
                CredentialAdminError::Unavailable
            })?
            .ok_or(CredentialAdminError::NotFound)
    }
}

impl<M, S, V, A, I, U, R, Sv, Gr, G> CredentialAdminFlows
    for CredentialAdminService<M, S, V, A, I, U, R, Sv, Gr, G>
where
    M: UpstreamCredentialStore + 'static,
    S: UpstreamCredentialStore + 'static,
    V: UserVariableStore + 'static,
    A: UserOAuth + 'static,
    I: CredentialInvalidation + 'static,
    U: CredentialUsers + 'static,
    R: UserRoles + 'static,
    Sv: McpServerRepo + 'static,
    Gr: GrantAdminRepo + 'static,
    G: IdGen + 'static,
{
    async fn own_credentials(
        &self,
        actor: &Actor,
    ) -> Result<Vec<OwnServerCredential>, CredentialAdminError> {
        let user = self.own_user(actor).await?;
        let none = Resolved::new();
        let mut out = Vec::new();
        for row in self.visible_rows(actor, &user, None).await? {
            let label = auth_label(&row.def.auth);
            if label == "none" && user_variables(&row).next().is_none() {
                continue;
            }
            let kind = match label {
                "oauth" => UserCredentialKind::OAuth,
                _ => UserCredentialKind::ApiKey,
            };
            let credential = if label == "none" {
                None
            } else {
                self.own_info(&user, row.id, kind).await?
            };
            let scoped = Self::user_for(&user, &row);
            let missing = self
                .credentials
                .variable_status(&scoped, &[Self::creds(&row, &none)])
                .await?
                .into_iter()
                .flat_map(|status| status.names)
                .collect();
            out.push(OwnServerCredential {
                server: row.id,
                name: row.def.name.clone(),
                auth: label,
                credential,
                missing_variables: missing,
            });
        }
        Ok(out)
    }

    async fn visible_servers(
        &self,
        actor: &Actor,
    ) -> Result<Vec<VisibleServer>, CredentialAdminError> {
        self.visible_servers_in_team(actor, None).await
    }

    async fn visible_servers_in_team(
        &self,
        actor: &Actor,
        team: Option<TeamId>,
    ) -> Result<Vec<VisibleServer>, CredentialAdminError> {
        let user = self.own_user(actor).await?;
        let none = Resolved::new();
        let mut out = Vec::new();
        for row in self.visible_rows(actor, &user, team).await? {
            let label = auth_label(&row.def.auth);
            let kind = match label {
                "oauth" => UserCredentialKind::OAuth,
                _ => UserCredentialKind::ApiKey,
            };
            let credential = if label == "none" {
                None
            } else {
                self.own_info(&user, row.id, kind).await?
            };
            let scoped = Self::user_for(&user, &row);
            let missing_variables = self
                .credentials
                .variable_status(&scoped, &[Self::creds(&row, &none)])
                .await?
                .into_iter()
                .flat_map(|status| status.names)
                .collect();
            out.push(VisibleServer {
                server: row.id,
                name: row.def.name.clone(),
                transport: row.def.transport.name(),
                auth: label,
                credential,
                missing_variables,
            });
        }
        Ok(out)
    }

    async fn store_key(
        &self,
        actor: &Actor,
        server: McpServerId,
        key: SecretValue,
    ) -> Result<(), CredentialAdminError> {
        let user = self.own_user(actor).await?;
        let row = self.own_server(actor, &user, server).await?;
        let scoped = Self::user_for(&user, &row);
        let none = Resolved::new();
        self.credentials
            .store_byok(&scoped, &Self::creds(&row, &none), key, &self.audit(actor))
            .await?;
        tracing::info!(event = "mcp_user_key_stored", %server, user = %user.id, audit_id = %actor.audit_id);
        Ok(())
    }

    async fn remove_key(
        &self,
        actor: &Actor,
        server: McpServerId,
    ) -> Result<(), CredentialAdminError> {
        let user = self.own_user(actor).await?;
        let row = self.own_server(actor, &user, server).await?;
        if auth_label(&row.def.auth) != "byok" {
            return Err(CredentialAdminError::NotByok);
        }
        let scoped = Self::user_for(&user, &row);
        self.credentials
            .revoke(&scoped, server, &|| self.audit(actor))
            .await?;
        tracing::info!(event = "mcp_user_key_removed", %server, user = %user.id, audit_id = %actor.audit_id);
        Ok(())
    }

    async fn remove_authorization(
        &self,
        actor: &Actor,
        server: McpServerId,
    ) -> Result<(), CredentialAdminError> {
        let (user, row) = self.own_oauth_server(actor, server).await?;
        let scoped = Self::user_for(&user, &row);
        self.credentials
            .revoke(&scoped, server, &|| self.audit(actor))
            .await?;
        tracing::info!(event = "mcp_user_authorization_removed", %server, user = %user.id, audit_id = %actor.audit_id);
        Ok(())
    }

    async fn authorization_status(
        &self,
        actor: &Actor,
        server: McpServerId,
    ) -> Result<Option<CredentialInfo>, CredentialAdminError> {
        let (user, _) = self.own_oauth_server(actor, server).await?;
        self.own_info(&user, server, UserCredentialKind::OAuth)
            .await
    }

    async fn authorization_user(
        &self,
        actor: &Actor,
        server: McpServerId,
    ) -> Result<CredentialUser, CredentialAdminError> {
        let (user, row) = self.own_oauth_server(actor, server).await?;
        Ok(Self::user_for(&user, &row))
    }

    async fn variables(
        &self,
        actor: &Actor,
        server: McpServerId,
    ) -> Result<Vec<VariableState>, CredentialAdminError> {
        let user = self.own_user(actor).await?;
        let row = self.own_server(actor, &user, server).await?;
        let scoped = Self::user_for(&user, &row);
        let none = Resolved::new();
        let missing: BTreeSet<String> = self
            .credentials
            .variable_status(&scoped, &[Self::creds(&row, &none)])
            .await?
            .into_iter()
            .flat_map(|status| status.names)
            .collect();
        Ok(user_variables(&row)
            .map(|var| VariableState {
                name: var.name.clone(),
                secret: var.secret,
                description: var.description.clone(),
                set: !missing.contains(&var.name),
            })
            .collect())
    }

    async fn store_variables(
        &self,
        actor: &Actor,
        server: McpServerId,
        values: BTreeMap<String, String>,
    ) -> Result<(), CredentialAdminError> {
        let user = self.own_user(actor).await?;
        let row = self.own_server(actor, &user, server).await?;
        let scoped = Self::user_for(&user, &row);
        let none = Resolved::new();
        let resolved: Resolved = values
            .into_iter()
            .map(|(name, value)| (name, SecretValue::new(value)))
            .collect();
        self.credentials
            .store_variables(
                &scoped,
                &Self::creds(&row, &none),
                resolved,
                &self.audit(actor),
            )
            .await?;
        tracing::info!(event = "mcp_user_variables_stored", %server, user = %user.id, audit_id = %actor.audit_id);
        Ok(())
    }

    async fn clear_variables(
        &self,
        actor: &Actor,
        server: McpServerId,
    ) -> Result<(), CredentialAdminError> {
        let user = self.own_user(actor).await?;
        let row = self.own_server(actor, &user, server).await?;
        let scoped = Self::user_for(&user, &row);
        self.credentials
            .clear_variables(&scoped, server, &self.audit(actor))
            .await?;
        tracing::info!(event = "mcp_user_variables_cleared", %server, user = %user.id, audit_id = %actor.audit_id);
        Ok(())
    }

    async fn variable_status(
        &self,
        actor: &Actor,
    ) -> Result<Vec<(McpServerId, Vec<String>)>, CredentialAdminError> {
        let user = self.own_user(actor).await?;
        let rows = self.visible_rows(actor, &user, None).await?;
        let none = Resolved::new();
        let creds: Vec<ServerCredentials<'_>> =
            rows.iter().map(|row| Self::creds(row, &none)).collect();
        Ok(self
            .credentials
            .variable_status(&user, &creds)
            .await?
            .into_iter()
            .map(|status| (status.server, status.names))
            .collect())
    }

    async fn list_user_credentials(
        &self,
        actor: &Actor,
        server: McpServerId,
        after: Option<(UserId, UserCredentialKind)>,
        want: u32,
    ) -> Result<Vec<UserCredentialRow>, CredentialAdminError> {
        let row = self.managed_server(server).await?;
        let read = Action::Read(AdminResource::McpUserCredentials);
        let list_level = Target {
            org: row.def.owner_org,
            owner_reach: Some(OwnerReach::OrgOnly),
            ..Target::default()
        };
        if !decided(actor, read, list_level) {
            return Err(CredentialAdminError::Forbidden);
        }
        let row = &row;
        visible_keyset(
            after,
            want,
            |meta: &UserCredentialMeta| (meta.user, meta.kind),
            move |after, want| self.metas(server, None, after, want),
            move |metas: Vec<UserCredentialMeta>| self.readable_credentials(actor, row, metas),
        )
        .await
    }

    async fn revoke_user_credentials(
        &self,
        actor: &Actor,
        server: McpServerId,
        user: UserId,
    ) -> Result<(), CredentialAdminError> {
        let row = self.managed_server(server).await?;
        let metas = self.user_metas(server, user).await?;
        // A credential of another organization is as absent as a missing one: the organization of
        // an organization server confines the revocation.
        let held: Vec<&UserCredentialMeta> = metas
            .iter()
            .filter(|meta| {
                meta.user == user && row.def.owner_org.is_none_or(|owner| owner == meta.org)
            })
            .collect();
        let Some(first) = held.first() else {
            return Err(CredentialAdminError::NotFound);
        };
        let org = row.def.owner_org.unwrap_or(first.org);
        let reach = self.reaches(org, std::iter::once(user)).await?;
        let target = Target {
            org: row.def.owner_org,
            owner_user: Some(user),
            owner_reach: reach.get(&user).copied(),
            ..Target::default()
        };
        if !decided(actor, Action::McpRevokeUserCredential, target) {
            return Err(CredentialAdminError::Forbidden);
        }
        let target_user = CredentialUser {
            id: user,
            org: first.org,
            email: None,
        };
        self.credentials
            .revoke(&target_user, server, &|| self.audit(actor))
            .await?;
        tracing::info!(
            event = "mcp_user_credential_revoked",
            %server,
            %user,
            audit_id = %actor.audit_id,
            "an administrator removed a user's upstream credential"
        );
        Ok(())
    }
}
