//! Hand-written stand-ins for the stores the router's selection paths read: the budget window
//! counters and stored budgets, the health store and the priority queue. Each can be told to fail,
//! so the branches a store failure takes are reached through the public API.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use futures_util::StreamExt;
use futures_util::future::BoxFuture;
use futures_util::stream::BoxStream;
use jiff::Timestamp;
use litellm_app::router::budget_window::provider_counter_id;
use litellm_domain::ids::{DeploymentId, ModelGroupId, OrgId, ProviderBudgetId};
use litellm_domain::router::affinity::AffinityKey;
use litellm_domain::router::budget_window::{BudgetKind, BudgetPeriod, CounterKey, RoutingBudget};
use litellm_domain::router::health::HealthState;
use litellm_domain::router::policy::DeploymentParams;
use litellm_domain::router::priority_queue::{QueueLimits, Refusal};
use litellm_ports::budget_window::{
    BudgetWindow, BudgetWindowError, NewProviderBudget, ProviderBudgetRepo,
    ProviderBudgetRepoError, ProviderBudgetSettings, StoredProviderBudget,
};
use litellm_ports::health::{
    CooldownOpened, HealthError, HealthKey, HealthReport, HealthStore, MinuteUsage,
};
use litellm_ports::priority_queue::{PriorityQueue, QueueEntry, QueueError};
use litellm_ports::tenancy::AuditEntry;
use rust_decimal::Decimal;
use ulid::Ulid;

/// `u32::MAX` days: every moment after 1970 falls into the window that starts at the epoch, so a
/// counter key does not depend on when the test runs.
pub(super) fn epoch_window() -> BudgetPeriod {
    "4294967295d".parse().unwrap()
}

pub(super) fn deployment_key(id: DeploymentId) -> CounterKey {
    CounterKey {
        kind: BudgetKind::Deployment,
        id: id.to_string(),
        window_start: 0,
    }
}

pub(super) fn provider_key(owner: Option<OrgId>, provider: &str) -> CounterKey {
    CounterKey {
        kind: BudgetKind::Provider,
        id: provider_counter_id(owner, provider),
        window_start: 0,
    }
}

/// Deployment parameters with a routing budget of `max` over [`epoch_window`].
pub(super) fn own_budget(max: i64) -> DeploymentParams {
    DeploymentParams {
        budget: Some(RoutingBudget {
            max_budget: Decimal::new(max, 0),
            period: epoch_window(),
        }),
        ..DeploymentParams::default()
    }
}

pub(super) fn provider_budget(
    owner_org: Option<OrgId>,
    provider: &str,
    limit: Option<Decimal>,
) -> StoredProviderBudget {
    StoredProviderBudget {
        id: ProviderBudgetId::new(Ulid::new()),
        owner_org,
        provider: provider.to_owned(),
        budget_limit: limit,
        period: epoch_window(),
        created_at: Timestamp::UNIX_EPOCH,
        updated_at: Timestamp::UNIX_EPOCH,
        version: 1,
    }
}

/// The window counters; `fail_add` refuses every addition, `adds` counts the attempts.
#[derive(Default)]
pub(super) struct Counters {
    values: Mutex<HashMap<CounterKey, Decimal>>,
    pub(super) fail_add: AtomicBool,
    pub(super) adds: AtomicUsize,
}

impl Counters {
    pub(super) fn spend(&self, key: CounterKey, amount: Decimal) {
        *self
            .values
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(key)
            .or_default() += amount;
    }

    pub(super) fn value(&self, key: &CounterKey) -> Option<Decimal> {
        self.values
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(key)
            .copied()
    }
}

impl BudgetWindow for Counters {
    fn add<'a>(
        &'a self,
        key: &'a CounterKey,
        amount: Decimal,
        _ttl: Duration,
    ) -> BoxFuture<'a, Result<(), BudgetWindowError>> {
        Box::pin(async move {
            self.adds.fetch_add(1, Ordering::SeqCst);
            if self.fail_add.load(Ordering::SeqCst) {
                return Err(BudgetWindowError::Unavailable);
            }
            self.spend(key.clone(), amount);
            Ok(())
        })
    }

    fn read_many<'a>(
        &'a self,
        keys: &'a [CounterKey],
    ) -> BoxFuture<'a, Result<Vec<Decimal>, BudgetWindowError>> {
        Box::pin(async move {
            let values = self.values.lock().unwrap_or_else(PoisonError::into_inner);
            Ok(keys
                .iter()
                .map(|key| values.get(key).copied().unwrap_or_default())
                .collect())
        })
    }
}

/// The stored provider budgets; `None` is a repository that cannot be read.
pub(super) struct Budgets(pub(super) Option<Vec<StoredProviderBudget>>);

impl ProviderBudgetRepo for Budgets {
    async fn create(
        &self,
        _: &AuditEntry,
        _: &NewProviderBudget,
        _: Option<&litellm_ports::idempotency::IdempotencyKey>,
    ) -> Result<litellm_ports::idempotency::Guarded<StoredProviderBudget>, ProviderBudgetRepoError>
    {
        Err(ProviderBudgetRepoError::Db("read only".to_owned()))
    }

    async fn get(
        &self,
        id: ProviderBudgetId,
    ) -> Result<Option<StoredProviderBudget>, ProviderBudgetRepoError> {
        Ok(self
            .0
            .iter()
            .flatten()
            .find(|budget| budget.id == id)
            .cloned())
    }

    async fn list_all(&self) -> Result<Vec<StoredProviderBudget>, ProviderBudgetRepoError> {
        self.0
            .clone()
            .ok_or_else(|| ProviderBudgetRepoError::Db("budgets unreadable".to_owned()))
    }

    async fn list_in(
        &self,
        _: &litellm_ports::platform::AdminReach,
    ) -> Result<Vec<StoredProviderBudget>, ProviderBudgetRepoError> {
        Err(ProviderBudgetRepoError::Db(
            "the router never lists for an administrator".to_owned(),
        ))
    }

    async fn update(
        &self,
        _: &AuditEntry,
        _: ProviderBudgetId,
        _: u64,
        _: &ProviderBudgetSettings,
    ) -> Result<u64, ProviderBudgetRepoError> {
        Err(ProviderBudgetRepoError::Db("read only".to_owned()))
    }

    async fn delete(
        &self,
        _: &AuditEntry,
        _: ProviderBudgetId,
    ) -> Result<(), ProviderBudgetRepoError> {
        Err(ProviderBudgetRepoError::Db("read only".to_owned()))
    }
}

/// A health store that answers what the test sets: `states` is the answer of every snapshot
/// (`None`: the store refuses), `opened` the answer of every report (`None`: refused).
pub(super) struct ScriptedHealth {
    pub(super) states: Mutex<Option<Vec<HealthState>>>,
    pub(super) opened: Mutex<Option<Vec<CooldownOpened>>>,
    pub(super) snapshots: AtomicUsize,
    pub(super) reports: AtomicUsize,
}

impl ScriptedHealth {
    pub(super) fn answering(states: Option<Vec<HealthState>>) -> ScriptedHealth {
        ScriptedHealth {
            states: Mutex::new(states),
            opened: Mutex::new(Some(Vec::new())),
            snapshots: AtomicUsize::new(0),
            reports: AtomicUsize::new(0),
        }
    }

    pub(super) fn set_states(&self, states: Option<Vec<HealthState>>) {
        *self.states.lock().unwrap_or_else(PoisonError::into_inner) = states;
    }

    pub(super) fn set_opened(&self, opened: Option<Vec<CooldownOpened>>) {
        *self.opened.lock().unwrap_or_else(PoisonError::into_inner) = opened;
    }
}

impl HealthStore for ScriptedHealth {
    fn snapshot<'a>(
        &'a self,
        _keys: &'a [HealthKey],
    ) -> BoxFuture<'a, Result<Vec<HealthState>, HealthError>> {
        self.snapshots.fetch_add(1, Ordering::SeqCst);
        let answer = self
            .states
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        Box::pin(async move { answer.ok_or(HealthError::Unavailable) })
    }

    fn report<'a>(
        &'a self,
        _batch: &'a [HealthReport],
    ) -> BoxFuture<'a, Result<Vec<CooldownOpened>, HealthError>> {
        self.reports.fetch_add(1, Ordering::SeqCst);
        let answer = self
            .opened
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        Box::pin(async move { answer.ok_or(HealthError::Unavailable) })
    }

    fn usage<'a>(
        &'a self,
        keys: &'a [HealthKey],
    ) -> BoxFuture<'a, Result<Vec<MinuteUsage>, HealthError>> {
        Box::pin(async move { Ok(vec![MinuteUsage::default(); keys.len()]) })
    }

    fn try_probe<'a>(
        &'a self,
        _k: &'a HealthKey,
        _ttl: Duration,
    ) -> BoxFuture<'a, Result<bool, HealthError>> {
        Box::pin(async { Err(HealthError::Unavailable) })
    }

    fn affinity_get<'a>(
        &'a self,
        _key: &'a AffinityKey,
        _group: ModelGroupId,
    ) -> BoxFuture<'a, Result<Option<DeploymentId>, HealthError>> {
        Box::pin(async { Err(HealthError::Unavailable) })
    }

    fn affinity_set<'a>(
        &'a self,
        _key: &'a AffinityKey,
        _group: ModelGroupId,
        _deployment: DeploymentId,
        _ttl: Duration,
    ) -> BoxFuture<'a, Result<(), HealthError>> {
        Box::pin(async { Err(HealthError::Unavailable) })
    }
}

/// The place [`ScriptedQueue`] reports for every waiter.
pub(super) const AT_HEAD: u8 = 0;
pub(super) const BEHIND: u8 = 1;
pub(super) const LOST: u8 = 2;
pub(super) const UNREADABLE: u8 = 3;

/// A priority queue whose answers the test sets; wake-ups never arrive, so waiters poll.
#[derive(Default)]
pub(super) struct ScriptedQueue {
    pub(super) fail_enqueue: AtomicBool,
    pub(super) rank: AtomicU8,
    pub(super) fail_remove: AtomicBool,
    pub(super) enqueued: AtomicUsize,
    pub(super) removes: AtomicUsize,
}

impl PriorityQueue for ScriptedQueue {
    fn enqueue<'a>(
        &'a self,
        _entry: &'a QueueEntry,
        _score: u64,
        _limits: &'a QueueLimits,
    ) -> BoxFuture<'a, Result<Result<(), Refusal>, QueueError>> {
        Box::pin(async move {
            self.enqueued.fetch_add(1, Ordering::SeqCst);
            if self.fail_enqueue.load(Ordering::SeqCst) {
                return Err(QueueError::Unavailable);
            }
            Ok(Ok(()))
        })
    }

    fn rank<'a>(
        &'a self,
        _entry: &'a QueueEntry,
    ) -> BoxFuture<'a, Result<Option<u64>, QueueError>> {
        Box::pin(async move {
            match self.rank.load(Ordering::SeqCst) {
                AT_HEAD => Ok(Some(0)),
                BEHIND => Ok(Some(1)),
                LOST => Ok(None),
                _ => Err(QueueError::Unavailable),
            }
        })
    }

    fn remove<'a>(&'a self, _entry: &'a QueueEntry) -> BoxFuture<'a, Result<(), QueueError>> {
        Box::pin(async move {
            self.removes.fetch_add(1, Ordering::SeqCst);
            if self.fail_remove.load(Ordering::SeqCst) {
                return Err(QueueError::Unavailable);
            }
            Ok(())
        })
    }

    fn notify<'a>(&'a self, _group: ModelGroupId) -> BoxFuture<'a, ()> {
        Box::pin(async {})
    }

    fn subscribe<'a>(&'a self, _group: ModelGroupId) -> BoxFuture<'a, BoxStream<'static, ()>> {
        Box::pin(async { futures_util::stream::pending().boxed() })
    }
}
