//! Storage of the autorouter baseline comparisons (design §8.24.7): what is kept about a
//! comparison is a scope, digests and counts, never message content.

use std::future::Future;

use crate::jobs::{LeaderEpoch, LeaderLease};
use jiff::Timestamp;
use litellm_domain::ids::{ApiKeyId, ModelGroupId, OrgId, TeamId};
use litellm_domain::smart_routing::decision::RoutingDecision;
use litellm_domain::usage::Usage;
use rust_decimal::Decimal;
use ulid::Ulid;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BaselineStoreError {
    /// A newer leader was elected; nothing was removed.
    #[error("leader epoch {mine} is stale, the current epoch is {current}")]
    Fenced {
        mine: LeaderEpoch,
        current: LeaderEpoch,
    },
    #[error("autorouter baseline storage failed: {0}")]
    Db(String),
    #[error("stored autorouter baseline data is unreadable: {0}")]
    Corrupt(String),
}

/// One observation of a request in the comparison scope of its session.
#[derive(Debug, Clone, PartialEq)]
pub struct NewObservation {
    pub request_id: Ulid,
    /// `autorouter-baseline:v3:` and a digest ([`litellm_domain::smart_routing::baseline::scope`]).
    pub scope: String,
    pub team: TeamId,
    pub key: Option<ApiKeyId>,
    pub router_group: ModelGroupId,
    pub session_hash: String,
    /// The baseline would have been the model that served the request.
    pub initial_equivalent: bool,
    pub started_at: Timestamp,
    /// The observation: digests and counts.
    pub data: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecordOutcome {
    /// Stored; the comparison's revision after this observation.
    Recorded { revision: u64 },
    /// The request was observed already (a retry); nothing changed.
    Duplicate,
    /// The comparison is retired and takes no further observation.
    Retired,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Observation {
    pub request_id: Ulid,
    pub started_at: Timestamp,
    pub revision: u64,
    pub data: String,
    pub publication: Option<String>,
    pub conflicted: bool,
}

/// What a purge removed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Purged {
    pub observations: u64,
    pub comparisons: u64,
}

pub trait AutorouterBaselineStore: Send + Sync {
    /// Stores the observation and raises the comparison's revision in one transaction, creating
    /// the comparison on its first observation. A retry of a stored request changes nothing.
    fn record_observation(
        &self,
        observation: &NewObservation,
    ) -> impl Future<Output = Result<RecordOutcome, BaselineStoreError>> + Send;

    /// The observations of `scope`, oldest first, at most `limit`.
    fn observations(
        &self,
        scope: &str,
        limit: u32,
    ) -> impl Future<Output = Result<Vec<Observation>, BaselineStoreError>> + Send;

    /// Removes observations that started before `cutoff` and the comparisons that were last
    /// touched before it and have none left, as the leader holding `lease`.
    fn purge_before(
        &self,
        lease: &LeaderLease,
        cutoff: Timestamp,
    ) -> impl Future<Output = Result<Purged, BaselineStoreError>> + Send;
}

/// Prices the baseline usage of a turn: the catalog the gateway prices calls from.
pub trait BaselinePricer: Send + Sync {
    /// The token cost of `usage` on the savings baseline of `decision`, for a turn of `org`
    /// settled at `at`; `None` when the baseline cannot be priced.
    fn baseline_token_cost(
        &self,
        org: OrgId,
        at: Timestamp,
        decision: &RoutingDecision,
        usage: &Usage,
    ) -> Option<Decimal>;
}

/// What a projection of a comparison did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProjectOutcome {
    /// The observations up to the comparison's revision are published; `changed` is how many
    /// requests' savings changed with it.
    Published { changed: u64 },
    /// Nothing to publish: published already, retired or gone.
    Unchanged,
    /// An observed request has no settled turn yet; the comparison stays dirty.
    Pending,
}

/// The publication of the comparisons (design §8.24.7): the leader replays the observations of a
/// comparison whose revision moved past what was published, estimates every request's baseline,
/// and in one transaction sets the `baseline_cost` and `saved_spend` of its settled turn and
/// corrects by the difference the rollup rows that turn was already folded into.
pub trait BaselinePublicationStore: Send + Sync {
    /// Marks at most `limit` comparisons with unpublished observations as attempted now and
    /// returns their scopes; one attempted less than `retry_after` ago is left alone.
    fn claim_dirty(
        &self,
        lease: &LeaderLease,
        limit: u32,
        retry_after: std::time::Duration,
    ) -> impl Future<Output = Result<Vec<String>, BaselineStoreError>> + Send;

    /// Publishes `scope` up to its current revision, as the leader holding `lease`. A request
    /// still without its settled turn keeps the comparison dirty until `pending_grace` after its
    /// observation was available, then is published as having none.
    fn project(
        &self,
        lease: &LeaderLease,
        scope: &str,
        pricer: &dyn BaselinePricer,
        now: Timestamp,
        pending_grace: std::time::Duration,
    ) -> impl Future<Output = Result<ProjectOutcome, BaselineStoreError>> + Send;
}
