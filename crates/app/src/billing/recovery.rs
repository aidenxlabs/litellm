//! Billing recovery (design §8.7, §8.16; plan D8): a local loop on every data-plane instance (not
//! leader-elected) that takes over expired leases. A reserved operation is cancelled (it was
//! never sent upstream), a dispatched metered one becomes uncertain with its reservation kept
//! (it is never replayed), a dispatched price contract is settled at its price (§8.7.1). While
//! this instance sees PostgreSQL as unavailable, and for one lease TTL after it starts and after
//! it sees PostgreSQL recover, dispatched operations are left alone so in-flight workers can
//! renew and settle first.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::future::BoxFuture;
use jiff::{SignedDuration, Timestamp};
use litellm_domain::ids::InstanceId;
use litellm_ports::billing::{BillingError, BillingRepo, ExpireOutcome, ExpiredOp};
use litellm_ports::billing_ops::WorkerFacts;
use litellm_ports::clock::Clock;
use litellm_ports::ops::{InstanceRegistry, RegistryError};
use litellm_ports::telemetry::{LoopMetrics, LoopName};
use tokio::time::MissedTickBehavior;
use tokio_util::sync::CancellationToken;

use crate::ops::pg_health::PgHealthReceiver;

/// Smallest recovery period; `tokio::time::interval` rejects a zero period.
const MIN_INTERVAL: Duration = Duration::from_millis(1);

/// Recovery settings (`[billing] recovery_interval`, `recovery_batch`, `lease_ttl`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecoveryConfig {
    /// Time between passes (60 s by default).
    pub interval: Duration,
    /// Operations claimed per statement (100 by default).
    pub batch: u32,
    /// The lease TTL: the length of both grace windows.
    pub lease_ttl: Duration,
    /// Maintenance mode: no pass runs, so no operation is moved while a restore is imported.
    pub paused: bool,
}

/// A hook could not apply what an expired operation implies for the state it belongs to.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct RecoveryHookError(pub String);

/// What recovery does besides moving an expired operation: the state that hangs on the operation
/// (a background Response whose executor was lost) is brought to the end the operation reached.
pub trait ExpiredOpHook: Send + Sync {
    /// Called after `op` was moved by recovery to `outcome`; the operation does not come back, so a
    /// hook must leave state that already ended as it is.
    fn on_expired<'a>(
        &'a self,
        op: &'a ExpiredOp,
        outcome: ExpireOutcome,
    ) -> BoxFuture<'a, Result<(), RecoveryHookError>>;
}

/// The per-instance recovery loop.
#[derive(Debug, Clone, Copy)]
pub struct RecoveryLoop;

impl RecoveryLoop {
    /// Runs a pass at once and then every `cfg.interval` until `shutdown`, taking leases over as
    /// `instance`. Each pass claims expired operations batch by batch until a batch comes back
    /// short or nothing in it could be moved. Losing a race to the lease holder or another
    /// instance is normal (DEBUG); any other failure is logged and the row is retried once
    /// `cfg.interval` has passed since its claim, while the rows behind it are claimed meanwhile
    /// (E-FR-1 ⑥). Each operation it moves is then handed to `hooks`. Every pass is reported
    /// to `loops` as `billing_recovery` (§8.9): a failure when a claim, a move other than a lost
    /// race, or a hook failed, a success otherwise; a paused instance runs no pass and reports
    /// none.
    pub async fn run<R: BillingRepo>(
        repo: R,
        instance: InstanceId,
        pg_health: PgHealthReceiver,
        cfg: RecoveryConfig,
        hooks: Arc<[Arc<dyn ExpiredOpHook>]>,
        loops: Arc<dyn LoopMetrics>,
        shutdown: CancellationToken,
    ) {
        let started = Instant::now();
        tracing::info!(event = "billing_recovery_started", %instance, lease_ttl = ?cfg.lease_ttl);
        let mut ticker = tokio::time::interval(cfg.interval.max(MIN_INTERVAL));
        ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut seen_recovery = None;
        loop {
            tokio::select! {
                () = shutdown.cancelled() => return,
                _ = ticker.tick() => {}
            }
            if cfg.paused {
                tracing::info!(event = "billing_recovery_paused", %instance);
                continue;
            }
            let recovered = pg_health.last_recovery();
            if recovered != seen_recovery {
                seen_recovery = recovered;
                tracing::info!(event = "billing_recovery_grace_started", %instance, lease_ttl = ?cfg.lease_ttl);
            }
            let grace = !pg_health.is_healthy() || in_grace(started, recovered, cfg.lease_ttl);
            let clean = pass(&repo, instance, &cfg, &hooks, grace).await;
            loops.pass(LoopName::BillingRecovery, clean);
        }
    }
}

/// Whether dispatched operations are held off after a start or a recovery: within one TTL of
/// `started` or of the last PostgreSQL recovery. While the latest probe is not `Ok` they are held
/// off as well (the caller checks that first).
fn in_grace(started: Instant, recovered: Option<Instant>, ttl: Duration) -> bool {
    started.elapsed() < ttl || recovered.is_some_and(|at| at.elapsed() < ttl)
}

/// One pass; `true` when nothing in it failed (a lost race is not a failure).
async fn pass<R: BillingRepo>(
    repo: &R,
    instance: InstanceId,
    cfg: &RecoveryConfig,
    hooks: &[Arc<dyn ExpiredOpHook>],
    grace: bool,
) -> bool {
    let batch = cfg.batch;
    let mut clean = true;
    loop {
        let claimed = match repo.claim_expired(batch, grace, cfg.interval).await {
            Ok(claimed) => claimed,
            Err(error) => {
                tracing::warn!(event = "billing_recovery_claim_failed", %error);
                return false;
            }
        };
        let mut moved = 0usize;
        for op in &claimed {
            let expired = expire(repo, instance, op, hooks).await;
            if expired.moved {
                moved += 1;
            }
            clean &= !expired.failed;
        }
        let full = u32::try_from(claimed.len()).is_ok_and(|n| n >= batch);
        if !full || moved == 0 {
            return clean;
        }
    }
}

/// What expiring one claimed operation came to.
struct Expired {
    /// This call moved it.
    moved: bool,
    /// The move, or a hook after it, failed (a lost race is not a failure).
    failed: bool,
}

/// Expires one claimed operation.
async fn expire<R: BillingRepo>(
    repo: &R,
    instance: InstanceId,
    op: &ExpiredOp,
    hooks: &[Arc<dyn ExpiredOpHook>],
) -> Expired {
    match repo.expire(op.id, op.generation, instance).await {
        Ok(outcome) => {
            tracing::info!(
                event = "billing_lease_expired",
                operation = %op.id,
                from = op.state.name(),
                ?outcome,
                previous_owner = ?op.lease_owner,
                org = %op.org,
                deployment = ?op.deployment
            );
            let hooks_ok = run_hooks(hooks, op, outcome).await;
            Expired {
                moved: true,
                failed: !hooks_ok,
            }
        }
        // The holder renewed or settled it, or another instance got there first.
        Err(
            error @ (BillingError::StaleGeneration { .. }
            | BillingError::InvalidTransition { .. }
            | BillingError::NotFound(_)),
        ) => {
            tracing::debug!(event = "billing_recovery_lost_race", operation = %op.id, %error);
            Expired {
                moved: false,
                failed: false,
            }
        }
        Err(error) => {
            tracing::error!(event = "billing_recovery_failed", operation = %op.id, %error);
            Expired {
                moved: false,
                failed: true,
            }
        }
    }
}

/// Hands a moved operation to every hook; a failing hook is logged and does not stop the others.
/// `true` when every hook succeeded.
async fn run_hooks(
    hooks: &[Arc<dyn ExpiredOpHook>],
    op: &ExpiredOp,
    outcome: ExpireOutcome,
) -> bool {
    let mut all_ok = true;
    for hook in hooks {
        if let Err(error) = hook.on_expired(op, outcome).await {
            tracing::error!(event = "billing_recovery_hook_failed", operation = %op.id, %error);
            all_ok = false;
        }
    }
    all_ok
}

/// Whether the worker that held an operation's lease has certainly stopped (D8, the precondition
/// of a manual release, §8.7). Never while a write of the generation that was taken over was seen
/// within one full lease TTL before `now` (`last_stale_write_at`, ruling 211: that worker was
/// running then, whatever its heartbeat says). Otherwise: its instance is not among the live
/// heartbeats, or its lease was taken over (`taken_over_at`) more than one full lease TTL
/// (`billing.lease_ttl`, not the heartbeat TTL: a worker renews and settles on the lease's clock)
/// before `now`. An operation no instance ever held has no worker to wait for. A lease TTL too
/// long to compare is never "gone".
pub fn worker_is_gone(
    facts: &WorkerFacts,
    live: &BTreeSet<InstanceId>,
    now: Timestamp,
    lease_ttl: Duration,
) -> bool {
    let Ok(lease_ttl) = SignedDuration::try_from(lease_ttl) else {
        return false;
    };
    let quiet_since = |at: Timestamp| now.duration_since(at) > lease_ttl;
    if facts.last_stale_write_at.is_some_and(|at| !quiet_since(at)) {
        return false;
    }
    let owner_live = facts.owner.is_some_and(|owner| live.contains(&owner));
    !owner_live || facts.taken_over_at.is_some_and(quiet_since)
}

/// The check a manual resolution makes before it takes an uncertain operation over: is the worker
/// that held its lease gone (§8.7), judged on the operation's [`WorkerFacts`]? A heartbeat
/// registry that cannot be read is an error, never "gone".
pub trait WorkerCheck: Send + Sync {
    fn is_gone(&self, facts: WorkerFacts) -> BoxFuture<'_, Result<bool, RegistryError>>;
}

/// [`WorkerCheck`] over the instance heartbeats: an instance is live while its heartbeat is
/// younger than `heartbeat_ttl` (`heartbeat.ttl`); a take-over proves the worker gone once one
/// full `lease_ttl` (`billing.lease_ttl`) has passed since it (ruling 211).
pub struct HeartbeatWorkerCheck<R, C> {
    registry: R,
    clock: C,
    heartbeat_ttl: Duration,
    lease_ttl: Duration,
}

impl<R, C> HeartbeatWorkerCheck<R, C> {
    pub fn new(
        registry: R,
        clock: C,
        heartbeat_ttl: Duration,
        lease_ttl: Duration,
    ) -> HeartbeatWorkerCheck<R, C> {
        HeartbeatWorkerCheck {
            registry,
            clock,
            heartbeat_ttl,
            lease_ttl,
        }
    }
}

impl<R: InstanceRegistry, C: Clock> WorkerCheck for HeartbeatWorkerCheck<R, C> {
    fn is_gone(&self, facts: WorkerFacts) -> BoxFuture<'_, Result<bool, RegistryError>> {
        Box::pin(async move {
            let live: BTreeSet<InstanceId> = self
                .registry
                .live_instances(self.heartbeat_ttl)
                .await?
                .into_iter()
                .map(|heartbeat| heartbeat.instance)
                .collect();
            Ok(worker_is_gone(
                &facts,
                &live,
                self.clock.now(),
                self.lease_ttl,
            ))
        })
    }
}
