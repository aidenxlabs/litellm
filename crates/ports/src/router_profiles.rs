//! Contracts of router profile management (design §8.24.1, §8.11.4).

use std::future::Future;

use litellm_domain::admission::models::ModelGroupKind;
use litellm_domain::ids::{ModelGroupId, OrgId, RouterProfileId};
use litellm_domain::smart_routing::profile::{RouterKind, RouterProfileConfig};

use crate::admin::GroupRecord;
use crate::idempotency::{Guarded, IdempotencyKey};
use crate::tenancy::AuditEntry;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RouterProfileStoreError {
    #[error("router profile storage failed: {0}")]
    Db(String),
    #[error("stored router profile data is unreadable: {0}")]
    Corrupt(String),
    /// The owner already has a profile of this name, or a model group that answers to it.
    #[error("the owner already has a profile or a model group of this name")]
    Duplicate,
    #[error("the profile changed since it was read")]
    Conflict,
    /// No profile of that id in the owner scope: missing and another owner's are one answer.
    #[error("no such profile")]
    NotFound,
    /// Live model groups still point at the profile.
    #[error("{0} model groups use the profile")]
    InUse(u64),
}

/// The fields a profile is written with. `kind` is the kind of `config` and never changes.
#[derive(Debug, Clone, PartialEq)]
pub struct ProfileDraft {
    /// `None`: a gateway-wide profile.
    pub org: Option<OrgId>,
    pub name: String,
    pub config: RouterProfileConfig,
    pub default_target: Option<String>,
    pub tags: Vec<String>,
}

impl ProfileDraft {
    pub fn kind(&self) -> RouterKind {
        self.config.kind()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ProfileRow {
    pub id: RouterProfileId,
    pub version: u64,
    pub draft: ProfileDraft,
}

/// What a create made: the profile, and the model group a request names to go through it.
#[derive(Debug, Clone, PartialEq)]
pub struct CreatedProfile {
    pub profile: ProfileRow,
    /// `None` only for the replay of a create that made no group.
    pub group: Option<ModelGroupId>,
}

/// A model group a profile may point at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsableGroup {
    pub name: String,
    pub kind: ModelGroupKind,
    /// Whether the owner of the profile owns the group too, and is not granted it.
    pub own: bool,
}

/// Which profiles a read may return: every one, or only those of these organizations (a
/// gateway-wide profile is then out of reach).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProfileVisibility {
    All,
    Orgs(Vec<OrgId>),
}

/// Management reads and writes of the profiles. Every write records its `audit_log` row and bumps
/// the owner scope's configuration revision in the same transaction.
pub trait RouterProfileAdminRepo: Send + Sync {
    /// The live profile `id`; `NotFound` for a missing or deleted one.
    fn get(
        &self,
        id: RouterProfileId,
    ) -> impl Future<Output = Result<ProfileRow, RouterProfileStoreError>> + Send;

    /// The live profiles `visible` allows, ordered by id after `after`; the visibility is part of
    /// the query.
    fn list(
        &self,
        visible: &ProfileVisibility,
        after: Option<RouterProfileId>,
        limit: u32,
    ) -> impl Future<Output = Result<Vec<ProfileRow>, RouterProfileStoreError>> + Send;

    /// The model groups a profile of `owner` may point at, one for each name: the owner's own
    /// groups and, for an organization, the gateway-wide groups granted to the whole organization
    /// whose name none of its own has. A gateway-wide profile sees the gateway-wide groups only.
    fn usable_groups(
        &self,
        owner: Option<OrgId>,
    ) -> impl Future<Output = Result<Vec<UsableGroup>, RouterProfileStoreError>> + Send;

    /// Creates the profile and `group`, the smart router group that points at it, under the
    /// caller's idempotency key: the claim, both rows with their audit rows and the completed
    /// record are one transaction; a retry of the same request reads the first rows again. A name
    /// another group of the owner answers to is `Duplicate` and leaves nothing behind.
    fn create(
        &self,
        audit: &AuditEntry,
        id: RouterProfileId,
        draft: &ProfileDraft,
        group_audit: &AuditEntry,
        group: &GroupRecord,
        idem: &IdempotencyKey,
    ) -> impl Future<Output = Result<Guarded<CreatedProfile>, RouterProfileStoreError>> + Send;

    /// Replaces the profile while it is at `expected_version`; the owner and the kind never
    /// change.
    fn update(
        &self,
        audit: &AuditEntry,
        id: RouterProfileId,
        expected_version: u64,
        draft: &ProfileDraft,
    ) -> impl Future<Output = Result<ProfileRow, RouterProfileStoreError>> + Send;

    /// Soft-deletes the profile of the owner scope `scope` while it is at `expected_version` and
    /// no live model group uses it.
    fn delete(
        &self,
        audit: &AuditEntry,
        id: RouterProfileId,
        scope: Option<OrgId>,
        expected_version: u64,
    ) -> impl Future<Output = Result<(), RouterProfileStoreError>> + Send;
}
