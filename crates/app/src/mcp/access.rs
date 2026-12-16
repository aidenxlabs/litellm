//! Management of the grants of MCP resources (design §8.10.7, plan P7 Task 31): a grant gives an
//! organization, team or project a server, a toolset or an access group (the groups themselves are
//! managed with the tenancy objects).
//!
//! A global resource is the platform administrator's to grant; an organization's own resource
//! can be granted only inside that organization, by its administrators.

use std::future::Future;

use litellm_domain::authz::{Action, AdminResource};
use litellm_domain::ids::{EventId, GrantId, OrgId};
use litellm_ports::clock::IdGen;
pub use litellm_ports::config::Grantee;
use litellm_ports::idempotency::{Guarded, IdempotencyKey};
use litellm_ports::mcp_catalog::{CatalogRepoError, GrantAdminRepo};
pub use litellm_ports::mcp_catalog::{GrantResource, GrantRow};
use litellm_ports::tenancy::Actor;

use super::servers::admin_list_reach;
use crate::admin::idempotent::create_key;
use crate::admin::tenancy::audit_entry;
use crate::platform::{acting_user, allowed};

/// Why a management request over the access resources failed. The kinds are shared by every
/// resource of this family so the routes map them once.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CatalogAdminError {
    #[error("not permitted")]
    Forbidden,
    #[error("not found")]
    NotFound,
    #[error("the request is not valid")]
    Invalid,
    #[error("the name is taken")]
    NameTaken,
    #[error("the resource changed since it was read")]
    VersionConflict,
    #[error("a listed server does not exist or is not visible to the owner scope")]
    UnknownServer,
    #[error("a listed toolset does not exist or is not visible to the owner scope")]
    UnknownToolset,
    #[error("the resource is still referenced")]
    InUse,
    #[error("the grantee does not exist")]
    UnknownGrantee,
    #[error("the same row exists")]
    Duplicate,
    #[error("an organization's own resource can be granted only inside that organization")]
    OutOfScope,
    #[error("a layer may only narrow what the layer above it allows")]
    WidensUpperLayer,
    /// The `Idempotency-Key` was used with a different request (422 `idempotency_mismatch`).
    #[error("the idempotency key was used with a different request")]
    IdempotencyMismatch,
    #[error("the service is unavailable")]
    Unavailable,
}

/// The record of a create of this family under the caller's optional `Idempotency-Key`
/// (design §8.11): `op` names the route, `body` holds the fields the create writes. A key the
/// header rule refuses is `Invalid`.
pub(crate) fn catalog_key(
    actor: &Actor,
    op: &str,
    idem_key: Option<&str>,
    body: &serde_json::Value,
) -> Result<Option<IdempotencyKey>, CatalogAdminError> {
    create_key(actor, op, idem_key, body).map_err(|_| CatalogAdminError::Invalid)
}

/// What a guarded create of this family answers: the new or the replayed row, or the mismatch.
pub(crate) fn guarded<T>(written: Guarded<T>) -> Result<T, CatalogAdminError> {
    match written {
        Guarded::New(row) | Guarded::Replay(row) => Ok(row),
        Guarded::Mismatch => Err(CatalogAdminError::IdempotencyMismatch),
    }
}

impl From<CatalogRepoError> for CatalogAdminError {
    fn from(error: CatalogRepoError) -> CatalogAdminError {
        match error {
            CatalogRepoError::NotFound => CatalogAdminError::NotFound,
            CatalogRepoError::NameTaken => CatalogAdminError::NameTaken,
            CatalogRepoError::VersionConflict => CatalogAdminError::VersionConflict,
            CatalogRepoError::UnknownServer => CatalogAdminError::UnknownServer,
            CatalogRepoError::UnknownToolset => CatalogAdminError::UnknownToolset,
            CatalogRepoError::InUse => CatalogAdminError::InUse,
            CatalogRepoError::UnknownGrantee => CatalogAdminError::UnknownGrantee,
            CatalogRepoError::Duplicate => CatalogAdminError::Duplicate,
            CatalogRepoError::Db(detail) => {
                tracing::error!(event = "mcp_catalog_store_failed", %detail);
                CatalogAdminError::Unavailable
            }
        }
    }
}

/// The granted resource as digested into a create's idempotency record.
fn resource_field(resource: GrantResource) -> [String; 2] {
    match resource {
        GrantResource::Server(id) => ["mcp_server".to_owned(), id.to_string()],
        GrantResource::Toolset(id) => ["mcp_toolset".to_owned(), id.to_string()],
        GrantResource::AccessGroup(id) => ["access_group".to_owned(), id.to_string()],
    }
}

/// The grantee as digested into a create's idempotency record.
fn grantee_field(grantee: Grantee) -> [String; 2] {
    match grantee {
        Grantee::Org(id) => ["org".to_owned(), id.to_string()],
        Grantee::Team(id) => ["team".to_owned(), id.to_string()],
        Grantee::Project(id) => ["project".to_owned(), id.to_string()],
    }
}

pub trait GrantFlows: Send + Sync + 'static {
    /// The grants of the caller's visible scope, narrowed by the granted resource and/or the
    /// grantee's organization when they are named.
    fn list(
        &self,
        actor: &Actor,
        resource: Option<GrantResource>,
        grantee_org: Option<OrgId>,
    ) -> impl Future<Output = Result<Vec<GrantRow>, CatalogAdminError>> + Send;

    fn create(
        &self,
        actor: &Actor,
        resource: GrantResource,
        grantee: Grantee,
        idem_key: Option<&str>,
    ) -> impl Future<Output = Result<GrantRow, CatalogAdminError>> + Send;

    fn delete(
        &self,
        actor: &Actor,
        id: GrantId,
    ) -> impl Future<Output = Result<(), CatalogAdminError>> + Send;
}

pub struct GrantService<R, G> {
    repo: R,
    ids: G,
}

impl<R: GrantAdminRepo, G: IdGen> GrantService<R, G> {
    pub fn new(repo: R, ids: G) -> GrantService<R, G> {
        GrantService { repo, ids }
    }
}

impl<R: GrantAdminRepo + 'static, G: IdGen + 'static> GrantFlows for GrantService<R, G> {
    async fn list(
        &self,
        actor: &Actor,
        resource: Option<GrantResource>,
        grantee_org: Option<OrgId>,
    ) -> Result<Vec<GrantRow>, CatalogAdminError> {
        // The visible scope of grants (`admin_reach`) bounds the rows in the query; the resource
        // and the grantee organization only narrow inside it. An organization reader of a global
        // resource sees its own organization's grants of it.
        let reach = admin_list_reach(actor, AdminResource::McpGrants, grantee_org)
            .ok_or(CatalogAdminError::Forbidden)?;
        if let Some(resource) = resource {
            let owner = self
                .repo
                .resource_owner(resource)
                .await?
                .ok_or(CatalogAdminError::NotFound)?;
            // Another organization's resource is as absent as a missing one.
            let read = Action::Read(AdminResource::McpGrants);
            if owner.is_some_and(|org| !allowed(actor, read, Some(org))) {
                return Err(CatalogAdminError::NotFound);
            }
        }
        Ok(self.repo.list(&reach, resource, grantee_org).await?)
    }

    async fn create(
        &self,
        actor: &Actor,
        resource: GrantResource,
        grantee: Grantee,
        idem_key: Option<&str>,
    ) -> Result<GrantRow, CatalogAdminError> {
        let owner = self
            .repo
            .resource_owner(resource)
            .await?
            .ok_or(CatalogAdminError::NotFound)?;
        if !allowed(actor, Action::Write(AdminResource::McpGrants), owner) {
            return Err(CatalogAdminError::Forbidden);
        }
        let grantee_org = self
            .repo
            .grantee_org(grantee)
            .await?
            .ok_or(CatalogAdminError::UnknownGrantee)?;
        if owner.is_some_and(|org| org != grantee_org) {
            return Err(CatalogAdminError::OutOfScope);
        }
        let created_by = acting_user(actor).ok_or(CatalogAdminError::Forbidden)?;
        let idem = catalog_key(
            actor,
            "mcp-grants-create",
            idem_key,
            &serde_json::json!({
                "resource": resource_field(resource),
                "grantee": grantee_field(grantee),
            }),
        )?;
        let id = GrantId::new(self.ids.ulid());
        let audit = audit_entry(actor, EventId::new(self.ids.ulid()));
        match self
            .repo
            .create(&audit, id, resource, grantee, created_by, idem.as_ref())
            .await?
        {
            Guarded::New(id) => Ok(GrantRow {
                id,
                resource,
                grantee,
                grantee_org,
                resource_owner: owner,
            }),
            Guarded::Replay(first) => self
                .repo
                .get(first)
                .await?
                .ok_or(CatalogAdminError::NotFound),
            Guarded::Mismatch => Err(CatalogAdminError::IdempotencyMismatch),
        }
    }

    async fn delete(&self, actor: &Actor, id: GrantId) -> Result<(), CatalogAdminError> {
        let row = self
            .repo
            .get(id)
            .await?
            .ok_or(CatalogAdminError::NotFound)?;
        let write = Action::Write(AdminResource::McpGrants);
        if !allowed(
            actor,
            Action::Read(AdminResource::McpGrants),
            row.resource_owner,
        ) {
            return Err(CatalogAdminError::NotFound);
        }
        if !allowed(actor, write, row.resource_owner) {
            return Err(CatalogAdminError::Forbidden);
        }
        let audit = audit_entry(actor, EventId::new(self.ids.ulid()));
        Ok(self.repo.delete(&audit, id).await?)
    }
}
