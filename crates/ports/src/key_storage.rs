//! Destinations of issued virtual keys and the opt-in of organizations (plan Task 71).

use std::future::Future;

use litellm_domain::ids::{CredentialId, KeyStorageTargetId, OrgId};
use litellm_domain::key_storage::{BackendSettings, PathTemplate};
use url::Url;

use crate::tenancy::AuditEntry;

/// A configured destination. `credential` is a platform-owned `integration_secret` credential.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TargetRow {
    pub id: KeyStorageTargetId,
    pub name: String,
    pub settings: BackendSettings,
    pub endpoint: Url,
    pub credential: CredentialId,
    pub path_template: PathTemplate,
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum KeyStorageRepoError {
    #[error("not found")]
    NotFound,
    #[error("a target with that name exists")]
    Conflict,
    #[error("stored row is corrupt: {0}")]
    Corrupt(String),
    #[error("database error: {0}")]
    Db(String),
}

pub trait KeyStorageRepo: Send + Sync {
    /// The target `org` opted in to, whether or not it is enabled.
    fn target_of_org(
        &self,
        org: OrgId,
    ) -> impl Future<Output = Result<Option<TargetRow>, KeyStorageRepoError>> + Send;

    /// Inserts the target or replaces the one with the same id. The `audit` row and its
    /// `admin_audit` outbox event are written in the same transaction (design §8.7:
    /// 管理写操作审计也写入各自业务事务).
    fn upsert_target(
        &self,
        audit: &AuditEntry,
        row: &TargetRow,
    ) -> impl Future<Output = Result<(), KeyStorageRepoError>> + Send;

    /// Opts `org` in to `target`, replacing an earlier choice; audited in the same transaction.
    fn enable_org(
        &self,
        audit: &AuditEntry,
        org: OrgId,
        target: KeyStorageTargetId,
    ) -> impl Future<Output = Result<(), KeyStorageRepoError>> + Send;

    /// Opts `org` out; `false` when it was not opted in (nothing is written, not even the audit
    /// row). A removal is audited in the same transaction.
    fn disable_org(
        &self,
        audit: &AuditEntry,
        org: OrgId,
    ) -> impl Future<Output = Result<bool, KeyStorageRepoError>> + Send;
}
