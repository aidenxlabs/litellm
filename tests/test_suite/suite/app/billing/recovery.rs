//! Billing leases and recovery over the real ledger (§8.7, §11; plan D7–D9, Review Focus 2):
//! ACK-loss replay, cross-month replay, connection loss during a stream, take-over and late
//! evidence, the PostgreSQL-recovery grace, parallel recovery, the worker-gone rule, the recovery
//! statement budgets and the uncertain backlog across recovery cycles.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::future::join_all;
use jiff::Timestamp;
use litellm_app::UlidGen;
use litellm_app::billing::{
    ExpiredOpHook, LeaseKeeper, ManualResolution, RecoveryConfig, RecoveryHookError, RecoveryLoop,
    worker_is_gone,
};
use litellm_app::ops::{PgHealthFeed, PgHealthReceiver, PostgresHealth};
use litellm_domain::authz::{Role, RoleScope};
use litellm_domain::billing::{
    AttachedRole, BillingOpState, ChargePolicy, OperationRole, SettlementBasis, SettlementContract,
    Slot,
};
use litellm_domain::ids::{
    DeploymentId, GuardrailId, InstanceId, McpToolId, OperationId, OrgId, UserId,
};
use litellm_domain::limits::ScopeKind;
use litellm_domain::money::Money;
use litellm_domain::resource::ResourceRef;
use litellm_domain::usage::Usage;
use litellm_domain::usage::detail::UsageDetail;
use litellm_infra_postgres::billing::{BillingConfig, PgBillingRepo};
use litellm_infra_postgres::ids::{from_uuid, to_uuid, ts_from_micros};
use litellm_ports::billing::{
    AdmissionBatch, BillingError, BillingRepo, ExpireOutcome, ExpiredOp, Lease, SettleOutcome,
    SettlementBatch,
};
use litellm_ports::billing_ops::WorkerFacts;
use litellm_ports::telemetry::LoopName;
use litellm_test_suite::billing::backdate_admitted_operation;
use litellm_test_suite::pg::terminate_own_backends;
use litellm_test_suite::spans::SpanCapture;
use litellm_test_suite::wait;
use rust_decimal::Decimal;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use ulid::Ulid;

use super::subject;
use crate::infra_postgres::billing::{
    LEDGER_APP, Ledger, counted, dec, gpt4o_cost, llm_detail, money, monthly, settlement,
    statement_counts,
};
use crate::support::{RecordedLoops, bounded, capture_logs, logged_times, wait_for_lock_waiters};

/// The lease TTL of the recovery cases (plan Task 11: 3 s, failover RTO 1 s).
pub(super) const TTL: Duration = Duration::from_secs(3);
/// The recovery interval of the recovery cases.
pub(super) const INTERVAL: Duration = Duration::from_millis(200);
/// How long a case waits for recovery to move an operation: a liveness limit only, never the
/// window a case asserts (a loaded machine delays a pass, so an upper bound on when it lands is
/// not a property of recovery).
const RECOVERY_DEADLINE: Duration = Duration::from_secs(10);

/// A repository over the ledger's pools granting leases of `ttl`.
pub(super) fn repo_with(l: &Ledger, ttl: Duration) -> PgBillingRepo {
    PgBillingRepo::new(
        &l.pools,
        BillingConfig {
            lease_ttl: ttl,
            accrual_lookback_days: 7,
        },
        Arc::new(UlidGen),
    )
}

/// A running recovery loop, the passes it reported and how to stop it.
pub(super) struct Recovery {
    pub(super) loops: Arc<RecordedLoops>,
    stop: CancellationToken,
    task: JoinHandle<()>,
}

impl Recovery {
    /// Starts a loop as a new instance with `ttl` grace windows, batch `batch` and `interval`.
    pub(super) fn start(
        repo: PgBillingRepo,
        health: PgHealthReceiver,
        ttl: Duration,
        batch: u32,
        interval: Duration,
    ) -> Recovery {
        Recovery::start_with_hooks(repo, health, ttl, batch, interval, Vec::new())
    }

    /// [`Recovery::start`] with `hooks` registered on the loop.
    pub(super) fn start_with_hooks(
        repo: PgBillingRepo,
        health: PgHealthReceiver,
        ttl: Duration,
        batch: u32,
        interval: Duration,
        hooks: Vec<Arc<dyn ExpiredOpHook>>,
    ) -> Recovery {
        let stop = CancellationToken::new();
        let loops = Arc::new(RecordedLoops::default());
        let task = tokio::spawn(RecoveryLoop::run(
            repo,
            InstanceId::new(Ulid::new()),
            health,
            RecoveryConfig {
                interval,
                batch,
                lease_ttl: ttl,
                paused: false,
            },
            Arc::from(hooks),
            Arc::clone(&loops) as Arc<dyn litellm_ports::telemetry::LoopMetrics>,
            stop.clone(),
        ));
        Recovery { loops, stop, task }
    }

    pub(super) async fn stop(self) {
        self.stop.cancel();
        self.task.await.unwrap();
    }
}

/// Polls until `op` is in `state`, for at most `limit`; returns how long it took.
pub(super) async fn wait_state(
    l: &Ledger,
    op: OperationId,
    state: &str,
    limit: Duration,
) -> Duration {
    let start = Instant::now();
    loop {
        if l.state(op).await == state {
            return start.elapsed();
        }
        assert!(
            start.elapsed() < limit,
            "{op} not {state} within {limit:?}: {}",
            l.state(op).await
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Polls until the lease of every operation in `ops` is past `clock_timestamp()`.
async fn wait_leases_expired(l: &Ledger, ops: &[OperationId]) {
    wait::until(
        "the leases expiring",
        Duration::from_secs(10),
        move || async move {
            for op in ops {
                let expired = sqlx::query_scalar!(
                    r#"SELECT lease_until < clock_timestamp() AS "expired!" FROM billing_operations
                WHERE id = $1"#,
                    to_uuid(op.ulid())
                )
                .fetch_one(&l.pool)
                .await
                .unwrap();
                if !expired {
                    return false;
                }
            }
            true
        },
    )
    .await;
}

/// `(lease_generation, dispatched_at in µs)` of `op`.
pub(super) async fn lease_row(l: &Ledger, op: OperationId) -> (i64, Option<i64>) {
    let row = sqlx::query!(
        r#"SELECT lease_generation,
                  (extract(epoch FROM dispatched_at) * 1000000)::bigint AS dispatched_us
             FROM billing_operations WHERE id = $1"#,
        to_uuid(op.ulid())
    )
    .fetch_one(&l.pool)
    .await
    .unwrap();
    (row.lease_generation, row.dispatched_us)
}

/// `billing_backlog.uncertain_count` of the fixture org on `deployment`.
pub(super) async fn backlog_count(l: &Ledger, deployment: DeploymentId) -> Option<i64> {
    sqlx::query_scalar!(
        "SELECT uncertain_count FROM billing_backlog WHERE org_id = $1 AND deployment_id = $2",
        to_uuid(l.tenant.org),
        to_uuid(deployment.ulid())
    )
    .fetch_optional(&l.pool)
    .await
    .unwrap()
}

/// `(reserved, settled)` of the fixture team's current-period account.
pub(super) async fn team_account(l: &Ledger) -> (Decimal, Decimal) {
    let scope = l.scope(ScopeKind::Team);
    let accounts = l.accounts(ScopeKind::Team, &scope.id).await;
    assert_eq!(accounts.len(), 1, "{accounts:?}");
    (accounts[0].1, accounts[0].2)
}

/// A one-operation batch of `deployment` on a monthly team budget of 10.00.
fn batch_on(l: &Ledger, bound: &str, deployment: DeploymentId) -> AdmissionBatch {
    let mut batch = l.batch(vec![l.budget(ScopeKind::Team, monthly("10.00"))], bound);
    batch.ops[0].deployment = Some(deployment);
    batch
}

/// Admits and dispatches one operation of `deployment` through `repo`.
async fn dispatched_on(
    repo: &PgBillingRepo,
    l: &Ledger,
    bound: &str,
    deployment: DeploymentId,
) -> (OperationId, Timestamp, Lease) {
    let op = repo
        .admit(batch_on(l, bound, deployment))
        .await
        .unwrap()
        .ops[0]
        .clone();
    let lease = repo
        .dispatch(&[op.id], InstanceId::new(Ulid::new()), &[])
        .await
        .unwrap()
        .lease;
    (op.id, op.event_at, lease)
}

fn gpt4o_usage() -> Usage {
    Usage {
        input_uncached: 1000,
        output_text: 100,
        ..Usage::default()
    }
}

/// Rows of `spend_events` and `event_outbox(kind = usage)` of `op`.
async fn events_of(l: &Ledger, op: OperationId) -> (i64, i64) {
    let id = to_uuid(op.ulid());
    let spend = sqlx::query_scalar!(
        r#"SELECT count(*) AS "n!" FROM spend_events WHERE operation_id = $1"#,
        id
    )
    .fetch_one(&l.pool)
    .await
    .unwrap();
    let usage = sqlx::query_scalar!(
        r#"SELECT count(*) AS "n!" FROM event_outbox
            WHERE kind = 'usage' AND metadata->>'operation_id' = $1"#,
        op.to_string()
    )
    .fetch_one(&l.pool)
    .await
    .unwrap();
    (spend, usage)
}

/// `cost` of the fixture org's monthly rollup row(s).
async fn org_month_cost(l: &Ledger) -> Decimal {
    sqlx::query_scalar!(
        r#"SELECT COALESCE(sum(cost), 0) AS "cost!" FROM spend_rollups
            WHERE scope_type = 'org' AND scope_id = $1 AND period_type = 'month'"#,
        l.tenant.org.to_string()
    )
    .fetch_one(&l.pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn ack_loss_replay_and_recovery_race_settle_once() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    bounded(async {
        let l = Ledger::open("app_recovery_ack_loss", 4).await;
        let deployment = l.deployment().await;
        // "Commit result unknown": the operation is uncertain.
        let (op, at, lease) = dispatched_on(&l.repo, &l, "0.50", deployment).await;
        let mut unknown = settlement(&l, op, Money::ZERO, SettlementBasis::Unknown);
        unknown.usage_detail = llm_detail(&l, deployment, Usage::default());
        l.repo
            .settle(SettlementBatch {
                effects: Vec::new(),
                release: Vec::new(),
                lease: Some(lease),
                items: vec![unknown],
            })
            .await
            .unwrap();
        assert_eq!(backlog_count(&l, deployment).await, Some(1));
        let usage = gpt4o_usage();
        let cost = gpt4o_cost(&l, &usage, at);
        // 8 retries of the original worker race 8 recovery submissions of the same evidence.
        let evidence = serde_json::json!({ "upstream_usage": usage.clone() });
        let submissions = (0..16).map(|_| {
            l.repo.submit_evidence(
                op,
                SettlementBasis::Authoritative,
                llm_detail(&l, deployment, usage.clone()),
                cost.clone(),
                evidence.clone(),
                None,
            )
        });
        let outcomes: Vec<SettleOutcome> = join_all(submissions)
            .await
            .into_iter()
            .map(Result::unwrap)
            .collect();
        let applied = outcomes
            .iter()
            .filter(|o| matches!(o, SettleOutcome::Applied { .. }))
            .count();
        assert_eq!(applied, 1, "{outcomes:?}");
        for outcome in &outcomes {
            if let SettleOutcome::Existing { state, amount } = outcome {
                assert_eq!(*state, BillingOpState::Settled);
                assert_eq!(*amount, Some(cost.total));
            }
        }
        assert_eq!(events_of(&l, op).await, (1, 1));
        assert_eq!(backlog_count(&l, deployment).await, Some(0));

        // A dispatched settlement whose result was lost: the worker retries with its lease.
        let (op2, at2, lease2) = dispatched_on(&l.repo, &l, "0.50", deployment).await;
        let cost2 = gpt4o_cost(&l, &usage, at2);
        let item = || {
            let mut item = settlement(&l, op2, cost2.total, SettlementBasis::Authoritative);
            item.usage_detail = llm_detail(&l, deployment, usage.clone());
            item.cost = cost2.clone();
            item
        };
        let _lost_ack = l
            .repo
            .settle(SettlementBatch {
                effects: Vec::new(),
                release: Vec::new(),
                lease: Some(lease2),
                items: vec![item()],
            })
            .await
            .unwrap();
        for _ in 0..3 {
            let settled = l
                .repo
                .settle(SettlementBatch {
                    effects: Vec::new(),
                    release: Vec::new(),
                    lease: Some(lease2),
                    items: vec![item()],
                })
                .await
                .unwrap();
            assert_eq!(
                settled.items[0].outcome,
                SettleOutcome::Existing {
                    state: BillingOpState::Settled,
                    amount: Some(cost2.total)
                }
            );
        }
        assert_eq!(events_of(&l, op2).await, (1, 1));
        // Each amount reached the accounts and the rollups exactly once.
        let total = cost.total.amount() + cost2.total.amount();
        assert_eq!(team_account(&l).await, (dec("0"), total));
        assert_eq!(org_month_cost(&l).await, total);
        l.close().await;
    })
    .await;
}

#[tokio::test]
async fn cross_month_replay_keeps_event_at() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    bounded(async {
        let l = Ledger::open("app_recovery_cross_month", 2).await;
        let deployment = l.deployment().await;
        let (op, _, lease) = dispatched_on(&l.repo, &l, "0.50", deployment).await;
        let last_us = sqlx::query_scalar!(
            r#"SELECT (extract(epoch FROM date_trunc('month', now() AT TIME ZONE 'UTC')
                                          AT TIME ZONE 'UTC') * 1000000)::bigint - 1000000
                 AS "us!""#
        )
        .fetch_one(&l.pool)
        .await
        .unwrap();
        let last = ts_from_micros(last_us).unwrap();
        backdate_admitted_operation(&l.pool, op, last)
            .await
            .unwrap();
        // The settlement is priced at the operation's event_at (the clock is in the next month).
        let usage = gpt4o_usage();
        let cost = gpt4o_cost(&l, &usage, last);
        let item = || {
            let mut item = settlement(&l, op, cost.total, SettlementBasis::Authoritative);
            item.usage_detail = llm_detail(&l, deployment, usage.clone());
            item.cost = cost.clone();
            item
        };
        let batch = || SettlementBatch {
            effects: Vec::new(),
            release: Vec::new(),
            lease: Some(lease),
            items: vec![item()],
        };
        let first = l.repo.settle(batch()).await.unwrap();
        assert!(matches!(
            first.items[0].outcome,
            SettleOutcome::Applied { .. }
        ));
        // The ACK was lost; the replay reports the existing result.
        let replay = l.repo.settle(batch()).await.unwrap();
        assert_eq!(
            replay.items[0].outcome,
            SettleOutcome::Existing {
                state: BillingOpState::Settled,
                amount: Some(cost.total)
            }
        );
        let event = sqlx::query!(
            r#"SELECT (extract(epoch FROM event_at) * 1000000)::bigint AS "us!",
                      date_trunc('month', event_at AT TIME ZONE 'UTC')::date
                        < date_trunc('month', now() AT TIME ZONE 'UTC')::date
                        AS "previous_month!"
                 FROM spend_events WHERE operation_id = $1"#,
            to_uuid(op.ulid())
        )
        .fetch_all(&l.pool)
        .await
        .unwrap();
        assert_eq!(event.len(), 1);
        assert_eq!(event[0].us, last_us);
        assert!(event[0].previous_month);
        l.close().await;
    })
    .await;
}

#[tokio::test]
async fn in_flight_stream_survives_connection_loss_and_settles_with_original_generation() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    bounded(async {
        let l = Ledger::open("app_recovery_connection_loss", 2).await;
        let repo = repo_with(&l, TTL);
        let deployment = l.deployment().await;
        let (op, at, lease) = dispatched_on(&repo, &l, "0.50", deployment).await;
        assert_eq!(lease.generation, 1);
        let keeper = LeaseKeeper::spawn(repo.clone(), vec![op], lease, TTL / 5);
        // Two connection losses of the gateway's pools, 500 ms apart.
        for _ in 0..2 {
            tokio::time::sleep(Duration::from_millis(500)).await; // scenario sleep: the two connection losses are spaced 500 ms apart, inside the lease TTL
            terminate_own_backends(&l.db, LEDGER_APP).await.unwrap();
        }
        // Past one full TTL from the dispatch: the lease is alive only if renewals resumed.
        tokio::time::sleep(TTL).await; // scenario sleep: one full TTL must pass so the dispatch-time lease would have expired without renewals
        let live = sqlx::query_scalar!(
            r#"SELECT lease_until > clock_timestamp() AS "live!" FROM billing_operations
                WHERE id = $1"#,
            to_uuid(op.ulid())
        )
        .fetch_one(&l.pool)
        .await
        .unwrap();
        assert!(live, "the lease was not renewed after the reconnects");
        assert!(!*keeper.lost().borrow());
        assert_eq!(lease_row(&l, op).await.0, 1);
        keeper.stop().await;
        let usage = gpt4o_usage();
        let cost = gpt4o_cost(&l, &usage, at);
        let mut item = settlement(&l, op, cost.total, SettlementBasis::Authoritative);
        item.usage_detail = llm_detail(&l, deployment, usage);
        item.cost = cost.clone();
        let settled = repo
            .settle(SettlementBatch {
                effects: Vec::new(),
                release: Vec::new(),
                lease: Some(lease),
                items: vec![item],
            })
            .await
            .unwrap();
        assert_eq!(
            settled.items[0].outcome,
            SettleOutcome::Applied {
                state: BillingOpState::Settled,
                amount: cost.total
            }
        );
        l.close().await;
    })
    .await;
}

#[tokio::test]
async fn taken_over_worker_submits_evidence() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    bounded(async {
        let l = Ledger::open("app_recovery_taken_over", 2).await;
        let ttl = Duration::from_secs(1);
        let repo = repo_with(&l, ttl);
        let (_feed, health) = PgHealthFeed::channel();
        let recovery = Recovery::start(repo.clone(), health, ttl, 100, Duration::from_millis(100));
        let deployment = l.deployment().await;
        // The worker never renews: its lease expires and recovery takes it over.
        let (op, at, lease) = dispatched_on(&repo, &l, "0.50", deployment).await;
        wait_state(&l, op, "uncertain", Duration::from_secs(5)).await;
        recovery.stop().await;
        assert_eq!(lease_row(&l, op).await.0, 2);
        assert_eq!(backlog_count(&l, deployment).await, Some(1));
        assert_eq!(team_account(&l).await, (dec("0.50"), dec("0")));
        let usage = gpt4o_usage();
        let cost = gpt4o_cost(&l, &usage, at);
        let mut item = settlement(&l, op, cost.total, SettlementBasis::Authoritative);
        item.usage_detail = llm_detail(&l, deployment, usage.clone());
        item.cost = cost.clone();
        // The original worker's settlement is fenced by the new generation...
        assert_eq!(
            repo.settle(SettlementBatch {
                effects: Vec::new(),
                release: Vec::new(),
                lease: Some(lease),
                items: vec![item],
            })
            .await
            .unwrap_err(),
            BillingError::StaleGeneration {
                presented: 1,
                current: 2
            }
        );
        // ...and its evidence settles the operation without a person.
        assert_eq!(
            repo.submit_evidence(
                op,
                SettlementBasis::Authoritative,
                llm_detail(&l, deployment, usage),
                cost.clone(),
                serde_json::json!({ "source": "late worker" }),
                None,
            )
            .await
            .unwrap(),
            SettleOutcome::Applied {
                state: BillingOpState::Settled,
                amount: cost.total
            }
        );
        assert_eq!(backlog_count(&l, deployment).await, Some(0));
        assert_eq!(team_account(&l).await, (dec("0"), cost.total.amount()));
        l.close().await;
    })
    .await;
}

/// Ruling 211: a holder whose lease was taken over and that still renews or settles is seen. Each
/// write the generation fence refuses stamps `last_stale_write_at`; the current holder's renewal
/// and the take-over itself stamp nothing.
#[tokio::test]
async fn renewal_and_settlement_under_a_taken_over_lease_stamp_the_stale_write() {
    bounded(async {
        let l = Ledger::open("app_recovery_stale_write", 2).await;
        let repo = repo_with(&l, Duration::from_secs(600));
        let deployment = l.deployment().await;
        let me = InstanceId::new(Ulid::new());
        let (op, at, lease) = dispatched_on(&repo, &l, "0.50", deployment).await;
        repo.renew(&[op], lease).await.unwrap();
        assert_eq!(l.stale_write_at(op).await, None, "the holder's own renewal");
        l.expire_lease_now(op).await;
        assert_eq!(
            repo.expire(op, lease.generation, me).await.unwrap(),
            ExpireOutcome::Uncertain
        );
        assert_eq!(l.stale_write_at(op).await, None, "the take-over");

        assert_eq!(
            repo.renew(&[op], lease).await.unwrap_err(),
            BillingError::LeaseLost
        );
        assert!(l.stale_write_at(op).await.is_some(), "the late renewal");
        sqlx::query!(
            "UPDATE billing_operations SET last_stale_write_at = NULL WHERE id = $1",
            to_uuid(op.ulid())
        )
        .execute(&l.pool)
        .await
        .unwrap();

        let usage = gpt4o_usage();
        let cost = gpt4o_cost(&l, &usage, at);
        let mut item = settlement(&l, op, cost.total, SettlementBasis::Authoritative);
        item.usage_detail = llm_detail(&l, deployment, usage);
        item.cost = cost;
        assert_eq!(
            repo.settle(SettlementBatch {
                effects: Vec::new(),
                release: Vec::new(),
                lease: Some(lease),
                items: vec![item],
            })
            .await
            .unwrap_err(),
            BillingError::StaleGeneration {
                presented: lease.generation,
                current: lease.generation + 1
            }
        );
        assert!(l.stale_write_at(op).await.is_some(), "the late settlement");
        assert_eq!(l.state(op).await, "uncertain", "the stamp is all it wrote");
        l.close().await;
    })
    .await;
}

#[tokio::test]
async fn no_takeover_within_ttl_after_pg_recovery() {
    let _heavy = litellm_test_suite::pg::heavy_exclusive();
    bounded(async {
        let l = Ledger::open("app_recovery_pg_grace", 2).await;
        let repo = repo_with(&l, TTL);
        let (feed, health) = PgHealthFeed::channel();
        let recovery = Recovery::start(repo.clone(), health, TTL, 100, INTERVAL);
        let deployment = l.deployment().await;
        // PostgreSQL fails before the operations exist and recovers 2 s later: the grace runs one
        // TTL from this recovery, past both expiries and past the startup grace. The outage holds
        // dispatched operations off by itself, so a test thread that runs late cannot let a lease
        // expire outside both.
        feed.send(PostgresHealth::ProbeFailed("timeout".to_owned()));
        let (dispatched, _, _) = dispatched_on(&repo, &l, "0.50", deployment).await;
        let reserved = repo
            .admit(batch_on(&l, "0.20", deployment))
            .await
            .unwrap()
            .ops[0]
            .id;
        tokio::time::sleep(Duration::from_secs(2)).await; // scenario sleep: the recovery lands 2 s after dispatch, so the grace from the recovery outlasts both lease expiries
        feed.send(PostgresHealth::Ok);
        let recovered = Instant::now();
        // The expired reserved operation is cancelled during the grace. The proof is the order, not
        // the wall clock: the dispatched lease expired before the reserved one, so a pass outside the
        // grace claims it first and moves it before the reserved one (every pass is clean, asserted
        // below). The reserved operation cancelled while the dispatched one is still dispatched was
        // therefore cancelled by a pass that held dispatched operations off.
        wait_state(&l, reserved, "cancelled", RECOVERY_DEADLINE).await;
        assert_eq!(l.state(dispatched).await, "dispatched");
        // ...the expired dispatched one only after it.
        let ledger = &l;
        wait::holds_for(
            "the expired dispatched operation staying dispatched through the grace",
            (TTL - Duration::from_millis(500)).saturating_sub(recovered.elapsed()),
            move || async move { ledger.state(dispatched).await == "dispatched" },
        )
        .await;
        assert_eq!(l.state(dispatched).await, "dispatched");
        wait_state(&l, dispatched, "uncertain", RECOVERY_DEADLINE).await;
        assert!(recovered.elapsed() >= TTL, "{:?}", recovered.elapsed());
        assert_eq!(lease_row(&l, dispatched).await.0, 2);

        // A sync-replication outage that ends is a recovery too.
        feed.send(PostgresHealth::SyncReplicationUnavailable(
            "no synchronous standby".to_owned(),
        ));
        let (second, _, _) = dispatched_on(&repo, &l, "0.50", deployment).await;
        tokio::time::sleep(Duration::from_secs(1)).await; // scenario sleep: the replication outage ends 1 s after dispatch, before the lease expires
        feed.send(PostgresHealth::Ok);
        let recovered = Instant::now();
        wait_state(&l, second, "uncertain", RECOVERY_DEADLINE).await;
        assert!(recovered.elapsed() >= TTL, "{:?}", recovered.elapsed());
        let loops = Arc::clone(&recovery.loops);
        recovery.stop().await;
        assert_eq!(loops.failures_of(LoopName::BillingRecovery), 0);
        l.close().await;
    })
    .await;
}

#[test]
fn pg_health_records_only_recoveries() {
    let (feed, health) = PgHealthFeed::channel();
    assert_eq!(health.last_recovery(), None);
    feed.send(PostgresHealth::Ok);
    assert_eq!(health.last_recovery(), None);
    feed.send(PostgresHealth::ProbeFailed("timeout".to_owned()));
    feed.send(PostgresHealth::ProbeFailed("timeout".to_owned()));
    assert_eq!(health.last_recovery(), None);
    feed.send(PostgresHealth::Ok);
    let first = health.last_recovery().unwrap();
    feed.send(PostgresHealth::Ok);
    assert_eq!(health.last_recovery(), Some(first));
    feed.send(PostgresHealth::SyncReplicationUnavailable(
        "standby".to_owned(),
    ));
    feed.send(PostgresHealth::Ok);
    assert!(health.last_recovery().unwrap() >= first);
}

#[tokio::test]
async fn skip_locked_allows_parallel_recovery() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    bounded(async {
        let l = Ledger::open("app_recovery_parallel", 4).await;
        // Leases of 1 ms: every operation is expired as soon as it is dispatched.
        let repo = repo_with(&l, Duration::from_millis(1));
        let deployment = l.deployment().await;
        let mut ops = Vec::new();
        for _ in 0..50 {
            let mut batch = l.batch(vec![l.budget(ScopeKind::Team, monthly("100.00"))], "0.10");
            batch.ops[0].deployment = Some(deployment);
            ops.push(dispatched_op(&repo, batch).await);
        }
        let grace = Duration::from_millis(1);
        let a = Recovery::start(
            repo.clone(),
            PgHealthFeed::channel().1,
            grace,
            10,
            Duration::from_millis(50),
        );
        let b = Recovery::start(
            repo.clone(),
            PgHealthFeed::channel().1,
            grace,
            10,
            Duration::from_millis(50),
        );
        for op in &ops {
            wait_state(&l, *op, "uncertain", Duration::from_secs(20)).await;
        }
        a.stop().await;
        b.stop().await;
        // Each operation moved exactly once: one take-over each and one backlog increment each.
        for op in &ops {
            assert_eq!(lease_row(&l, *op).await.0, 2, "{op}");
        }
        assert_eq!(backlog_count(&l, deployment).await, Some(50));
        assert_eq!(team_account(&l).await, (dec("5.00"), dec("0")));
        l.close().await;
    })
    .await;
}

async fn dispatched_op(repo: &PgBillingRepo, batch: AdmissionBatch) -> OperationId {
    let op = repo.admit(batch).await.unwrap().ops[0].id;
    repo.dispatch(&[op], InstanceId::new(Ulid::new()), &[])
        .await
        .unwrap();
    op
}

#[test]
fn worker_is_gone_rules() {
    let owner = InstanceId::new(Ulid::new());
    let other = InstanceId::new(Ulid::new());
    let lease_ttl = Duration::from_secs(600);
    let now = Timestamp::from_second(1_800_000_000).unwrap();
    let ago = |secs: i64| now - jiff::SignedDuration::from_secs(secs);
    let live_owner: BTreeSet<InstanceId> = [owner, other].into();
    let others: BTreeSet<InstanceId> = [other].into();
    let cases = [
        // The old owner is not live: gone, taken over or not.
        (Some(owner), &others, None, None, true),
        (Some(owner), &others, Some(ago(10)), None, true),
        // Live and not taken over, or taken over less than one lease TTL ago: not proven gone.
        (Some(owner), &live_owner, None, None, false),
        (Some(owner), &live_owner, Some(ago(10)), None, false),
        (Some(owner), &live_owner, Some(ago(600)), None, false),
        // Live but taken over more than one full lease TTL ago: gone.
        (Some(owner), &live_owner, Some(ago(601)), None, true),
        // No owner (never dispatched): no worker to wait for.
        (None, &live_owner, None, None, true),
        // Ruling 211: a write of the taken-over generation within one lease TTL keeps the worker
        // alive, whatever its heartbeat or the age of the take-over says.
        (Some(owner), &others, Some(ago(700)), Some(ago(10)), false),
        (Some(owner), &others, Some(ago(700)), Some(ago(600)), false),
        (
            Some(owner),
            &live_owner,
            Some(ago(1300)),
            Some(ago(600)),
            false,
        ),
        // ...and one full lease TTL of quiet after it proves it gone again.
        (Some(owner), &others, Some(ago(700)), Some(ago(601)), true),
        (
            Some(owner),
            &live_owner,
            Some(ago(1300)),
            Some(ago(601)),
            true,
        ),
        // A quiet stale write does not prove a live, never taken-over owner gone.
        (Some(owner), &live_owner, None, Some(ago(601)), false),
    ];
    for (lease_owner, live, taken_over_at, last_stale_write_at, gone) in cases {
        let facts = WorkerFacts {
            owner: lease_owner,
            taken_over_at,
            last_stale_write_at,
        };
        assert_eq!(
            worker_is_gone(&facts, live, now, lease_ttl),
            gone,
            "{facts:?} {live:?}"
        );
    }
}

#[tokio::test]
async fn recovery_transactions_statement_counts() {
    bounded(async {
        let cap = SpanCapture::install();
        let l = Ledger::open("app_recovery_statement_counts", 2).await;
        let repo = repo_with(&l, Duration::from_millis(1));
        let deployment = l.deployment().await;
        let me = InstanceId::new(Ulid::new());
        // reserved → cancelled, reservation released: 5/1.
        let reserved = repo
            .admit(batch_on(&l, "0.20", deployment))
            .await
            .unwrap()
            .ops[0]
            .id;
        // dispatched metered → uncertain, reservation kept: 4/0.
        let (metered, _, _) = dispatched_on(&repo, &l, "0.50", deployment).await;
        // dispatched price contract → settled at its price: 6/2.
        let mut priced = batch_on(&l, "0.25", deployment);
        priced.ops[0].contract = SettlementContract::PriceContract;
        let priced = dispatched_op(&repo, priced).await;
        let ledger = &l;
        wait::until(
            "the leases of the three operations expiring",
            Duration::from_secs(10),
            move || async move {
                for op in [reserved, metered, priced] {
                    let expired = sqlx::query_scalar!(
                        r#"SELECT lease_until < clock_timestamp() AS "expired!" FROM billing_operations
                WHERE id = $1"#,
                        to_uuid(op.ulid())
                    )
                    .fetch_one(&ledger.pool)
                    .await
                    .unwrap();
                    if !expired {
                        return false;
                    }
                }
                true
            },
        )
        .await;
        let claimed = repo.claim_expired(10, false, Duration::ZERO).await.unwrap();
        let claimed_ids: BTreeSet<OperationId> = claimed.iter().map(|op| op.id).collect();
        assert_eq!(claimed_ids, [reserved, metered, priced].into());
        assert!(
            repo.claim_expired(10, true, Duration::ZERO)
                .await
                .unwrap()
                .iter()
                .all(|op| op.state == BillingOpState::Reserved)
        );
        assert_eq!(
            repo.expire(reserved, 0, me).await.unwrap(),
            ExpireOutcome::Cancelled
        );
        assert_eq!(
            repo.expire(metered, 1, me).await.unwrap(),
            ExpireOutcome::Uncertain
        );
        assert_eq!(
            repo.expire(priced, 1, me).await.unwrap(),
            ExpireOutcome::SettledByContract
        );
        // A writer that saw an older generation, and a second expiry, write nothing: 2/0 each.
        assert_eq!(
            repo.expire(metered, 1, me).await.unwrap_err(),
            BillingError::StaleGeneration {
                presented: 1,
                current: 2
            }
        );
        assert_eq!(
            repo.expire(metered, 2, me).await.unwrap_err(),
            BillingError::InvalidTransition {
                from: "uncertain",
                event: "take_over"
            }
        );
        assert_eq!(
            statement_counts(&cap, "billing.expire_txn"),
            vec![
                counted(5, 1),
                counted(4, 0),
                counted(6, 2),
                counted(2, 0),
                counted(2, 0)
            ]
        );
        assert_eq!(
            statement_counts(&cap, "billing.claim_txn"),
            vec![counted(1, 0), counted(1, 0)]
        );
        let basis = sqlx::query!(
            "SELECT settlement_basis, settled_amount FROM billing_operations WHERE id = $1",
            to_uuid(priced.ulid())
        )
        .fetch_one(&l.pool)
        .await
        .unwrap();
        assert_eq!(basis.settlement_basis.as_deref(), Some("authoritative"));
        assert_eq!(basis.settled_amount, Some(dec("0.25")));
        assert_eq!(events_of(&l, priced).await, (1, 1));
        assert_eq!(backlog_count(&l, deployment).await, Some(1));
        // Team: the metered 0.50 stays reserved, the price contract settled 0.25.
        assert_eq!(team_account(&l).await, (dec("0.50"), dec("0.25")));
        // Renewal and the backlog read are one statement each.
        let live = repo_with(&l, Duration::from_secs(600));
        let (op, _, lease) = dispatched_on(&live, &l, "0.10", deployment).await;
        live.renew(&[op], lease).await.unwrap();
        live.backlog(100, 1000).await.unwrap();
        assert_eq!(
            statement_counts(&cap, "billing.renew_txn"),
            vec![counted(1, 0)]
        );
        assert_eq!(
            statement_counts(&cap, "billing.backlog_txn"),
            vec![counted(1, 0)]
        );
        l.close().await;
    })
    .await;
}

#[tokio::test]
async fn reserved_only_claim_skips_dispatched_and_full_claim_takes_both() {
    bounded(async {
        let l = Ledger::open("app_recovery_claim_modes", 2).await;
        let repo = repo_with(&l, Duration::from_millis(1));
        let deployment = l.deployment().await;
        let reserved = repo
            .admit(batch_on(&l, "0.20", deployment))
            .await
            .unwrap()
            .ops[0]
            .id;
        let (dispatched, _, _) = dispatched_on(&repo, &l, "0.50", deployment).await;
        tokio::time::sleep(Duration::from_millis(20)).await; // scenario sleep: both 1 ms leases expire before the claim
        let reserved_only = repo.claim_expired(10, true, Duration::ZERO).await.unwrap();
        assert_eq!(
            reserved_only
                .iter()
                .map(|op| (op.id, op.state))
                .collect::<Vec<_>>(),
            vec![(reserved, BillingOpState::Reserved)],
            "the reserved-only claim never takes the dispatched operation"
        );
        let both: BTreeSet<OperationId> = repo
            .claim_expired(10, false, Duration::ZERO)
            .await
            .unwrap()
            .iter()
            .map(|op| op.id)
            .collect();
        assert_eq!(both, [reserved, dispatched].into());
        l.close().await;
    })
    .await;
}

#[tokio::test]
async fn backlog_counters_return_after_recovery_cycles() {
    bounded(async {
        let l = Ledger::open("app_recovery_backlog_cycles", 2).await;
        let repo = repo_with(&l, Duration::from_millis(1));
        let deployment = l.deployment().await;
        let me = InstanceId::new(Ulid::new());
        let user = UserId::new(l.tenant.user);
        let mut expected = 0;
        for cycle in 0..3 {
            let (a, at, _) = dispatched_on(&repo, &l, "0.50", deployment).await;
            let (b, _, _) = dispatched_on(&repo, &l, "0.50", deployment).await;
            let ledger = &l;
            wait::until(
                "the leases of both operations expiring",
                Duration::from_secs(10),
                move || async move {
                    for op in [a, b] {
                        let expired = sqlx::query_scalar!(
                            r#"SELECT lease_until < clock_timestamp() AS "expired!" FROM billing_operations
                WHERE id = $1"#,
                            to_uuid(op.ulid())
                        )
                        .fetch_one(&ledger.pool)
                        .await
                        .unwrap();
                        if !expired {
                            return false;
                        }
                    }
                    true
                },
            )
            .await;
            for op in [a, b] {
                assert_eq!(
                    repo.expire(op, 1, me).await.unwrap(),
                    ExpireOutcome::Uncertain
                );
            }
            assert_eq!(
                backlog_count(&l, deployment).await,
                Some(expected + 2),
                "{cycle}"
            );
            // Out of uncertain: late evidence for one, a not-executed resolution for the other.
            let usage = gpt4o_usage();
            repo.submit_evidence(
                a,
                SettlementBasis::Authoritative,
                llm_detail(&l, deployment, usage.clone()),
                gpt4o_cost(&l, &usage, at),
                serde_json::json!({}),
                None,
            )
            .await
            .unwrap();
            let lease = repo
                .take_over(b, me, &l.worker_facts(b).await)
                .await
                .unwrap();
            repo.resolve_not_executed(b, lease, serde_json::json!({}), user)
                .await
                .unwrap();
            assert_eq!(
                backlog_count(&l, deployment).await,
                Some(expected),
                "{cycle}"
            );
            // One operation stays uncertain per cycle.
            let (c, _, _) = dispatched_on(&repo, &l, "0.10", deployment).await;
            wait::until(
                "the lease of the third operation expiring",
                Duration::from_secs(10),
                move || async move {
                    sqlx::query_scalar!(
                        r#"SELECT lease_until < clock_timestamp() AS "expired!" FROM billing_operations
                WHERE id = $1"#,
                        to_uuid(c.ulid())
                    )
                    .fetch_one(&ledger.pool)
                    .await
                    .unwrap()
                },
            )
            .await;
            repo.expire(c, 1, me).await.unwrap();
            expected += 1;
            assert_eq!(
                backlog_count(&l, deployment).await,
                Some(expected),
                "{cycle}"
            );
        }
        let uncertain = sqlx::query_scalar!(
            r#"SELECT count(*) AS "n!" FROM billing_operations
                WHERE state = 'uncertain' AND deployment_id = $1"#,
            to_uuid(deployment.ulid())
        )
        .fetch_one(&l.pool)
        .await
        .unwrap();
        assert_eq!(Some(uncertain), backlog_count(&l, deployment).await);
        l.close().await;
    })
    .await;
}

#[tokio::test]
async fn lease_keeper_keeps_reserved_attached_op_alive() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    bounded(async {
        let l = Ledger::open("app_recovery_keeper_attached", 2).await;
        let ttl = Duration::from_secs(1);
        let repo = repo_with(&l, ttl);
        let deployment = l.deployment().await;
        let mut batch = batch_on(&l, "0.30", deployment);
        let mut post = l.op(batch.request_id, 0, "0.05", ChargePolicy::Billable);
        post.key.slot = Slot(1);
        post.role = OperationRole::Attached(AttachedRole::GuardrailPost);
        post.resource = ResourceRef::Guardrail(GuardrailId::new(Ulid::new()));
        batch.ops.push(post);
        let admitted = repo.admit(batch).await.unwrap();
        let (primary, attached) = (admitted.ops[0].id, admitted.ops[1].id);
        // Only the primary call is dispatched; the post-call guardrail waits for its end.
        let lease = repo
            .dispatch(&[primary], InstanceId::new(Ulid::new()), &[])
            .await
            .unwrap()
            .lease;
        let keeper = LeaseKeeper::spawn(repo.clone(), vec![primary, attached], lease, ttl / 5);
        let (_feed, health) = PgHealthFeed::channel();
        let recovery = Recovery::start(repo.clone(), health, ttl, 100, Duration::from_millis(100));
        // Well past two TTLs (and the startup grace) the gateway still holds both.
        let (ledger, held) = (&l, &keeper);
        wait::holds_for(
            "the kept lease holding the attached and the primary operation",
            ttl * 3,
            move || async move {
                ledger.state(attached).await == "reserved"
                    && ledger.state(primary).await == "dispatched"
                    && !*held.lost().borrow()
            },
        )
        .await;
        assert_eq!(l.state(attached).await, "reserved");
        assert_eq!(l.state(primary).await, "dispatched");
        assert!(!*keeper.lost().borrow());
        // The gateway dies: nothing renews, recovery cancels the guardrail and takes the call.
        keeper.stop().await;
        wait_state(&l, attached, "cancelled", Duration::from_secs(4)).await;
        wait_state(&l, primary, "uncertain", Duration::from_secs(4)).await;
        recovery.stop().await;
        assert_eq!(lease_row(&l, attached).await.1, None);
        assert_eq!(team_account(&l).await, (dec("0.30"), dec("0")));
        l.close().await;
    })
    .await;
}

#[tokio::test]
async fn lease_keeper_reports_a_lost_lease() {
    bounded(async {
        let l = Ledger::open("app_recovery_keeper_lost", 2).await;
        let repo = repo_with(&l, Duration::from_millis(1));
        let deployment = l.deployment().await;
        let (op, _, lease) = dispatched_on(&repo, &l, "0.50", deployment).await;
        wait_leases_expired(&l, &[op]).await;
        assert_eq!(
            repo.expire(op, 1, InstanceId::new(Ulid::new()))
                .await
                .unwrap(),
            ExpireOutcome::Uncertain
        );
        assert_eq!(
            repo.renew(&[op], lease).await.unwrap_err(),
            BillingError::LeaseLost
        );
        let (logs, _guard) = capture_logs();
        let keeper = LeaseKeeper::spawn(repo.clone(), vec![op], lease, Duration::from_millis(20));
        let mut lost = keeper.lost();
        tokio::time::timeout(Duration::from_secs(5), lost.wait_for(|lost| *lost))
            .await
            .unwrap()
            .unwrap();
        keeper.stop().await;
        let text = logs.text();
        assert!(
            text.contains("billing_lease_lost") && text.contains("ops=1"),
            "{text}"
        );
        l.close().await;
    })
    .await;
}

/// D7: a renewal that fails while PostgreSQL is unreachable is logged and retried; the lease is
/// not reported lost, and renewals resume once PostgreSQL is back.
#[tokio::test]
async fn lease_keeper_rides_out_unreachable_storage() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    bounded(async {
        let l = Ledger::open("app_recovery_keeper_down", 2).await;
        let quick = l.quick_pools().await;
        let repo = PgBillingRepo::new(
            &quick,
            BillingConfig {
                lease_ttl: TTL,
                accrual_lookback_days: 7,
            },
            Arc::new(UlidGen),
        );
        let deployment = l.deployment().await;
        let (op, _, lease) = dispatched_on(&repo, &l, "0.50", deployment).await;
        let (logs, _guard) = capture_logs();
        let keeper = LeaseKeeper::spawn(repo.clone(), vec![op], lease, Duration::from_millis(50));
        let (closed, _) = l.db.close_to_new_connections().await.unwrap();
        logged_times(&logs, "billing_lease_renew_failed", 1).await;
        assert!(!*keeper.lost().borrow());
        closed.reopen().await.unwrap();
        let renewed = logs.text().matches("billing_lease_renewed").count();
        logged_times(&logs, "billing_lease_renewed", renewed + 1).await;
        assert!(!*keeper.lost().borrow());
        keeper.stop().await;
        assert_eq!(l.state(op).await, "dispatched");
        assert_eq!(lease_row(&l, op).await.0, 1);
        quick.close().await.unwrap();
        l.close().await;
    })
    .await;
}

/// §8.7 recovery under failures: an expired reservation is cancelled (and logged with where it
/// came from); an expiry whose transaction is cut is logged and retried on the next pass; a
/// claim while PostgreSQL is unreachable is logged and the loop keeps running.
#[tokio::test]
async fn recovery_logs_and_retries_failed_passes() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    bounded(async {
        let l = Ledger::open("app_recovery_failed_passes", 2).await;
        let ttl = Duration::from_millis(500);
        let quick = l.quick_pools().await;
        let repo = PgBillingRepo::new(
            &quick,
            BillingConfig {
                lease_ttl: ttl,
                accrual_lookback_days: 7,
            },
            Arc::new(UlidGen),
        );
        let (feed, health) = PgHealthFeed::channel();
        feed.send(PostgresHealth::Ok);
        let (logs, _guard) = capture_logs();
        let recovery = Recovery::start(repo.clone(), health, ttl, 100, INTERVAL);
        let deployment = l.deployment().await;
        let reserved = repo
            .admit(batch_on(&l, "0.20", deployment))
            .await
            .unwrap()
            .ops[0]
            .id;
        wait_state(&l, reserved, "cancelled", Duration::from_secs(5)).await;
        logged_times(&logs, "billing_lease_expired", 1).await;

        // The cancellation releases the team reservation; holding the team account blocks it
        // until the gateway's connections are cut under it.
        let blocked = repo
            .admit(batch_on(&l, "0.20", deployment))
            .await
            .unwrap()
            .ops[0]
            .id;
        let team = l.scope(ScopeKind::Team);
        let mut holder = l.pool.begin().await.unwrap();
        sqlx::query!(
            "SELECT reserved FROM budget_accounts WHERE scope_kind = 'team' AND scope_id = $1
                FOR UPDATE",
            team.id
        )
        .fetch_all(&mut *holder)
        .await
        .unwrap();
        wait_for_lock_waiters(&l.pool, 1).await;
        terminate_own_backends(&l.db, LEDGER_APP).await.unwrap();
        logged_times(&logs, "billing_recovery_failed", 1).await;
        holder.rollback().await.unwrap();
        wait_state(&l, blocked, "cancelled", Duration::from_secs(5)).await;

        let (closed, _) = l.db.close_to_new_connections().await.unwrap();
        logged_times(&logs, "billing_recovery_claim_failed", 1).await;
        closed.reopen().await.unwrap();
        recovery.stop().await;
        quick.close().await.unwrap();
        l.close().await;
    })
    .await;
}

#[tokio::test]
async fn resolution_refuses_a_dispatched_operation_even_with_an_expired_lease() {
    bounded(async {
        let l = Ledger::open("app_recovery_resolution_refuses", 2).await;
        let repo = repo_with(&l, Duration::from_millis(1));
        let deployment = l.deployment().await;
        let (op, _, _) = dispatched_on(&repo, &l, "0.50", deployment).await;
        wait_leases_expired(&l, &[op]).await;
        let expired = sqlx::query_scalar!(
            r#"SELECT lease_until < clock_timestamp() AS "expired!" FROM billing_operations
                WHERE id = $1"#,
            to_uuid(op.ulid())
        )
        .fetch_one(&l.pool)
        .await
        .unwrap();
        assert!(expired);
        let b = ManualResolution::new(repo.clone(), InstanceId::new(Ulid::new()));
        let admin = subject(
            UserId::new(l.tenant.user),
            Role::BillingAdmin,
            RoleScope::Platform,
        );
        let refused = BillingError::InvalidTransition {
            from: "dispatched",
            event: "take_over",
        };
        assert_eq!(
            b.resolve_as(
                &admin,
                op,
                &l.worker_facts(op).await,
                money("0.20"),
                serde_json::json!({}),
            )
            .await
            .unwrap_err(),
            refused
        );
        assert_eq!(
            b.resolve_not_executed_as(
                &admin,
                op,
                &l.worker_facts(op).await,
                serde_json::json!({}),
            )
            .await
            .unwrap_err(),
            refused
        );
        assert_eq!(lease_row(&l, op).await.0, 1);
        assert_eq!(l.state(op).await, "dispatched");
        l.close().await;
    })
    .await;
}

#[tokio::test]
async fn no_takeover_while_pg_unhealthy() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    bounded(async {
        let l = Ledger::open("app_recovery_pg_unhealthy", 2).await;
        let repo = repo_with(&l, TTL);
        let (feed, health) = PgHealthFeed::channel();
        // The probe fails before anything is dispatched and never reports `Ok` meanwhile.
        feed.send(PostgresHealth::ProbeFailed("timeout".to_owned()));
        assert!(!health.is_healthy());
        let recovery = Recovery::start(repo.clone(), health, TTL, 100, INTERVAL);
        let deployment = l.deployment().await;
        let (dispatched, _, _) = dispatched_on(&repo, &l, "0.50", deployment).await;
        let reserved = repo
            .admit(batch_on(&l, "0.20", deployment))
            .await
            .unwrap()
            .ops[0]
            .id;
        // Past the startup grace and one full TTL past the lease's expiry: the reserved one is
        // cancelled, the dispatched one is left to its worker while PostgreSQL looks unavailable.
        wait_state(&l, reserved, "cancelled", Duration::from_secs(6)).await;
        let ledger = &l;
        wait::holds_for(
            "the dispatched operation staying with its worker while PostgreSQL looks unavailable",
            TTL * 2,
            move || async move { ledger.state(dispatched).await == "dispatched" },
        )
        .await;
        assert_eq!(l.state(dispatched).await, "dispatched");
        assert_eq!(lease_row(&l, dispatched).await.0, 1);
        // The recovery is observed: one more TTL of grace, then the take-over.
        feed.send(PostgresHealth::Ok);
        let recovered = Instant::now();
        wait_state(&l, dispatched, "uncertain", Duration::from_secs(6)).await;
        assert!(recovered.elapsed() >= TTL, "{:?}", recovered.elapsed());
        recovery.stop().await;
        l.close().await;
    })
    .await;
}

#[tokio::test]
async fn renew_is_scoped_to_the_leases_request() {
    bounded(async {
        let l = Ledger::open("app_recovery_renew_scope", 2).await;
        let repo = repo_with(&l, Duration::from_secs(600));
        let deployment = l.deployment().await;
        let (mine, _, lease) = dispatched_on(&repo, &l, "0.50", deployment).await;
        // A reserved operation of another request.
        let foreign = repo
            .admit(batch_on(&l, "0.20", deployment))
            .await
            .unwrap()
            .ops[0]
            .id;
        let until = |op: OperationId| {
            let pool = l.pool.clone();
            async move {
                sqlx::query_scalar!(
                    r#"SELECT (extract(epoch FROM lease_until) * 1000000)::bigint AS "us!"
                         FROM billing_operations WHERE id = $1"#,
                    to_uuid(op.ulid())
                )
                .fetch_one(&pool)
                .await
                .unwrap()
            }
        };
        let foreign_before = until(foreign).await;
        tokio::time::sleep(Duration::from_millis(20)).await; // scenario sleep: spaces the renewal from the first read so a renewed foreign lease_until would differ
        let renewed = repo.renew(&[mine, foreign], lease).await.unwrap();
        assert_eq!(renewed.as_microsecond(), until(mine).await);
        assert_eq!(until(foreign).await, foreign_before);
        // Alone, another request's reservation renews nothing.
        assert_eq!(
            repo.renew(&[foreign], lease).await.unwrap_err(),
            BillingError::LeaseLost
        );
        assert_eq!(until(foreign).await, foreign_before);
        l.close().await;
    })
    .await;
}

#[tokio::test]
async fn settling_a_still_reserved_attached_op_is_an_invalid_transition() {
    bounded(async {
        let l = Ledger::open("app_recovery_reserved_attached_settle", 2).await;
        let deployment = l.deployment().await;
        let mut batch = batch_on(&l, "0.30", deployment);
        let mut post = l.op(batch.request_id, 0, "0.05", ChargePolicy::Billable);
        post.key.slot = Slot(1);
        post.role = OperationRole::Attached(AttachedRole::GuardrailPost);
        post.resource = ResourceRef::Guardrail(GuardrailId::new(Ulid::new()));
        batch.ops.push(post);
        let admitted = l.repo.admit(batch).await.unwrap();
        let (primary, attached) = (admitted.ops[0].id, admitted.ops[1].id);
        let lease = l
            .repo
            .dispatch(&[primary], InstanceId::new(Ulid::new()), &[])
            .await
            .unwrap()
            .lease;
        // The batch lease (generation 1) is newer than the reserved op's (0): not a take-over.
        let err = l
            .repo
            .settle(SettlementBatch {
                effects: Vec::new(),
                release: Vec::new(),
                lease: Some(lease),
                items: vec![settlement(
                    &l,
                    attached,
                    Money::ZERO,
                    SettlementBasis::Authoritative,
                )],
            })
            .await
            .unwrap_err();
        assert_eq!(
            err,
            BillingError::InvalidTransition {
                from: "reserved",
                event: "settle"
            }
        );
        assert_eq!(l.state(attached).await, "reserved");
        l.close().await;
    })
    .await;
}

#[tokio::test]
async fn a_lost_lease_renews_nothing_even_through_a_cancelled_sibling() {
    bounded(async {
        let l = Ledger::open("app_recovery_renew_lost_sibling", 2).await;
        let repo = repo_with(&l, Duration::from_millis(1));
        let deployment = l.deployment().await;
        let gateway = InstanceId::new(Ulid::new());
        // A primary call and two attached operations still reserved.
        let mut batch = batch_on(&l, "0.30", deployment);
        for slot in [1u16, 2] {
            let mut attached = l.op(batch.request_id, 0, "0.05", ChargePolicy::Billable);
            attached.key.slot = Slot(slot);
            attached.role = OperationRole::Attached(AttachedRole::GuardrailPost);
            attached.resource = ResourceRef::Guardrail(GuardrailId::new(Ulid::new()));
            batch.ops.push(attached);
        }
        let admitted = repo.admit(batch).await.unwrap();
        let (primary, a, b) = (admitted.ops[0].id, admitted.ops[1].id, admitted.ops[2].id);
        let lease = repo.dispatch(&[primary], gateway, &[]).await.unwrap().lease;
        assert_eq!(lease.generation, 1);
        wait_leases_expired(&l, &[primary, a]).await;
        // The gateway's own recovery cancels `a` (now owner = gateway, generation 1, the lease's
        // pair) and another instance takes the primary over (generation 2).
        assert_eq!(
            repo.expire(a, 0, gateway).await.unwrap(),
            ExpireOutcome::Cancelled
        );
        assert_eq!(
            repo.expire(primary, 1, InstanceId::new(Ulid::new()))
                .await
                .unwrap(),
            ExpireOutcome::Uncertain
        );
        let until = || async {
            sqlx::query_scalar!(
                r#"SELECT (extract(epoch FROM lease_until) * 1000000)::bigint AS "us!"
                     FROM billing_operations WHERE id = $1"#,
                to_uuid(b.ulid())
            )
            .fetch_one(&l.pool)
            .await
            .unwrap()
        };
        let before = until().await;
        assert_eq!(
            repo.renew(&[primary, a, b], lease).await.unwrap_err(),
            BillingError::LeaseLost
        );
        // `b` was not extended through the cancelled `a`.
        assert_eq!(until().await, before);
        assert_eq!(l.state(b).await, "reserved");
        l.close().await;
    })
    .await;
}

/// `(org_id, uncertain_count)` of the fixture org's organization-level backlog row (operations
/// without a deployment, E-FR-1 ⑥).
async fn org_backlog_count(l: &Ledger) -> Option<i64> {
    sqlx::query_scalar!(
        "SELECT uncertain_count FROM billing_backlog WHERE org_id = $1 AND deployment_id IS NULL",
        to_uuid(l.tenant.org)
    )
    .fetch_optional(&l.pool)
    .await
    .unwrap()
}

/// A one-operation batch on an MCP tool (no model group, no deployment) on the team budget.
fn tool_batch(l: &Ledger, bound: &str, contract: SettlementContract) -> AdmissionBatch {
    let mut batch = l.batch(vec![l.budget(ScopeKind::Team, monthly("10.00"))], bound);
    batch.ops[0].resource = ResourceRef::McpTool(McpToolId::new(Ulid::new()));
    batch.ops[0].deployment = None;
    batch.ops[0].contract = contract;
    batch
}

/// The `detail` of `op`'s spend event.
async fn spend_detail(l: &Ledger, op: OperationId) -> UsageDetail {
    let detail = sqlx::query_scalar!(
        "SELECT detail FROM spend_events WHERE operation_id = $1",
        to_uuid(op.ulid())
    )
    .fetch_one(&l.pool)
    .await
    .unwrap();
    serde_json::from_value(detail).unwrap()
}

/// E-FR-1 ⑥: recovery settles a dispatched price contract without a deployment (the canonical
/// priced MCP tool) at its price, its spend event described by the operation row; a metered
/// operation without a deployment that becomes uncertain counts in the organization-level
/// backlog and resolves to a verified amount.
#[tokio::test]
async fn operations_without_deployment_recover_and_resolve() {
    bounded(async {
        let l = Ledger::open("app_recovery_no_deployment", 2).await;
        let repo = repo_with(&l, Duration::from_millis(300));
        let me = InstanceId::new(Ulid::new());
        let priced = dispatched_op(
            &repo,
            tool_batch(&l, "0.25", SettlementContract::PriceContract),
        )
        .await;
        let metered =
            dispatched_op(&repo, tool_batch(&l, "0.50", SettlementContract::Metered)).await;
        let ledger = &l;
        wait::until(
            "the leases of both operations expiring",
            Duration::from_secs(10),
            move || async move {
                for op in [priced, metered] {
                    let expired = sqlx::query_scalar!(
                        r#"SELECT lease_until < clock_timestamp() AS "expired!" FROM billing_operations
                WHERE id = $1"#,
                        to_uuid(op.ulid())
                    )
                    .fetch_one(&ledger.pool)
                    .await
                    .unwrap();
                    if !expired {
                        return false;
                    }
                }
                true
            },
        )
        .await;
        assert_eq!(
            repo.expire(priced, 1, me).await.unwrap(),
            ExpireOutcome::SettledByContract
        );
        let tool = sqlx::query_scalar!(
            "SELECT resource_id FROM billing_operations WHERE id = $1",
            to_uuid(priced.ulid())
        )
        .fetch_one(&l.pool)
        .await
        .unwrap();
        assert_eq!(
            spend_detail(&l, priced).await,
            UsageDetail::Operation {
                resource: ResourceRef::McpTool(McpToolId::new(from_uuid(tool))),
                deployment: None,
                provider: Some("openai".to_owned()),
            }
        );
        assert_eq!(
            repo.expire(metered, 1, me).await.unwrap(),
            ExpireOutcome::Uncertain
        );
        assert_eq!(org_backlog_count(&l).await, Some(1));
        let snapshot = repo.backlog(0, 1000).await.unwrap();
        assert_eq!(snapshot.blocked_orgs, [OrgId::new(l.tenant.org)].into());
        assert!(snapshot.blocked_pairs.is_empty() && snapshot.blocked_deployments.is_empty());

        let lease = repo
            .take_over(metered, me, &l.worker_facts(metered).await)
            .await
            .unwrap();
        let actor = UserId::new(l.tenant.user);
        let evidence = serde_json::json!({ "invoice": "tool-7" });
        assert_eq!(
            repo.resolve(metered, lease, money("0.30"), evidence, actor)
                .await
                .unwrap(),
            SettleOutcome::Applied {
                state: BillingOpState::Settled,
                amount: money("0.30"),
            }
        );
        assert_eq!(org_backlog_count(&l).await, Some(0));
        assert_eq!(team_account(&l).await, (dec("0"), dec("0.55")));
        l.close().await;
    })
    .await;
}

/// E-FR-1 ⑥: operations whose recovery keeps failing (more of them than one claim holds) never
/// starve the rows behind them: each claim records a next attempt, so the next pass reaches them.
#[tokio::test]
async fn failing_rows_never_stall_recovery() {
    bounded(async {
        let l = Ledger::open("app_recovery_poison_rows", 2).await;
        let ttl = Duration::from_millis(300);
        let repo = repo_with(&l, ttl);
        let deployment = l.deployment().await;
        let mut poison = Vec::new();
        for _ in 0..3 {
            let op = dispatched_op(
                &repo,
                tool_batch(&l, "0.01", SettlementContract::PriceContract),
            )
            .await;
            poison.push(to_uuid(op.ulid()));
        }
        // A usage event already stored under each operation's event key (the column CHECKs keep
        // every ledger value readable, so the poison is a duplicate key): every settling expiry of
        // these rows fails on the spend_events primary key.
        sqlx::query!(
            "INSERT INTO spend_events (event_at, event_id, operation_id, request_id, attempt_index,
                                       part_index, slot, role, attached_role, origin, org_id, team_id,
                                       resource_kind, resource_id, charge_policy, status,
                                       catalog_version_id, overrides_revision, cost, price_missing,
                                       detail, cost_breakdown)
             SELECT event_at, event_id, id, request_id, attempt_index, part_index, slot, role,
                    attached_role, origin, org_id, team_id, resource_kind, resource_id,
                    charge_policy, 'settled', catalog_version_id, overrides_revision, 0, false,
                    '{}', '{}'
               FROM billing_operations WHERE id = ANY($1)",
            &poison
        )
        .execute(&l.pool)
        .await
        .unwrap();
        let (healthy, _, _) = dispatched_on(&repo, &l, "0.02", deployment).await;
        let (feed, health) = PgHealthFeed::channel();
        feed.send(PostgresHealth::Ok);
        let (logs, _guard) = capture_logs();
        let recovery = Recovery::start(repo.clone(), health, ttl, 2, INTERVAL);
        wait_state(&l, healthy, "uncertain", Duration::from_secs(10)).await;
        logged_times(&logs, "billing_recovery_failed", 3).await;
        recovery.stop().await;
        let stuck = sqlx::query_scalar!(
            r#"SELECT count(*) AS "n!" FROM billing_operations
                WHERE id = ANY($1) AND state = 'dispatched' AND recovery_retry_at IS NOT NULL"#,
            &poison
        )
        .fetch_one(&l.pool)
        .await
        .unwrap();
        assert_eq!(stuck, 3);
        l.close().await;
    })
    .await;
}

/// A hook that records what recovery hands it.
struct Seen(std::sync::Mutex<Vec<(OperationId, ExpireOutcome)>>);

impl ExpiredOpHook for Seen {
    fn on_expired<'a>(
        &'a self,
        op: &'a ExpiredOp,
        outcome: ExpireOutcome,
    ) -> futures_util::future::BoxFuture<'a, Result<(), RecoveryHookError>> {
        Box::pin(async move {
            self.0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push((op.id, outcome));
            Ok(())
        })
    }
}

/// A hook that always fails.
struct Failing;

impl ExpiredOpHook for Failing {
    fn on_expired<'a>(
        &'a self,
        _: &'a ExpiredOp,
        _: ExpireOutcome,
    ) -> futures_util::future::BoxFuture<'a, Result<(), RecoveryHookError>> {
        Box::pin(async { Err(RecoveryHookError("the store is down".to_owned())) })
    }
}

#[tokio::test]
async fn recovery_hands_each_moved_operation_to_every_hook_even_after_a_failing_one() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    bounded(async {
        let l = Ledger::open("app_recovery_hooks", 2).await;
        let ttl = Duration::from_secs(1);
        let repo = repo_with(&l, ttl);
        let (_feed, health) = PgHealthFeed::channel();
        let seen = Arc::new(Seen(std::sync::Mutex::new(Vec::new())));
        let recovery = Recovery::start_with_hooks(
            repo.clone(),
            health,
            ttl,
            100,
            Duration::from_millis(100),
            vec![
                Arc::new(Failing),
                Arc::clone(&seen) as Arc<dyn ExpiredOpHook>,
            ],
        );
        let deployment = l.deployment().await;
        let (op, _, _) = dispatched_on(&repo, &l, "0.50", deployment).await;
        wait_state(&l, op, "uncertain", Duration::from_secs(5)).await;
        // The failing hook makes its pass a failed one (§8.9).
        recovery
            .loops
            .reported(LoopName::BillingRecovery, 0, 1)
            .await;
        recovery.stop().await;
        let handed = seen.0.lock().unwrap().clone();
        assert_eq!(handed, vec![(op, ExpireOutcome::Uncertain)]);
        l.close().await;
    })
    .await;
}

#[tokio::test]
async fn a_recovery_pass_with_nothing_to_take_over_reports_a_success() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    bounded(async {
        let l = Ledger::open("app_recovery_reports_success", 2).await;
        let (_feed, health) = PgHealthFeed::channel();
        let recovery = Recovery::start(
            repo_with(&l, TTL),
            health,
            TTL,
            100,
            Duration::from_millis(50),
        );
        recovery
            .loops
            .reported(LoopName::BillingRecovery, 2, 0)
            .await;
        let loops = Arc::clone(&recovery.loops);
        recovery.stop().await;
        assert_eq!(loops.failures_of(LoopName::BillingRecovery), 0);
        l.close().await;
    })
    .await;
}

#[tokio::test]
async fn a_recovery_pass_that_cannot_claim_reports_a_failure_and_no_success() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    bounded(async {
        let l = Ledger::open("app_recovery_reports_failure", 2).await;
        let quick = l.quick_pools().await;
        let repo = PgBillingRepo::new(
            &quick,
            BillingConfig {
                lease_ttl: TTL,
                accrual_lookback_days: 7,
            },
            Arc::new(UlidGen),
        );
        quick.close().await.unwrap();
        let (_feed, health) = PgHealthFeed::channel();
        let recovery = Recovery::start(repo, health, TTL, 100, Duration::from_millis(50));
        recovery
            .loops
            .reported(LoopName::BillingRecovery, 0, 2)
            .await;
        let loops = Arc::clone(&recovery.loops);
        recovery.stop().await;
        assert_eq!(loops.successes_of(LoopName::BillingRecovery), 0);
        l.close().await;
    })
    .await;
}
