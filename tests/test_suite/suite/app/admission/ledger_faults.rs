//! Admission paths that need the ledger to fail or to have moved on under the ticket (§8.7,
//! E-FR-1 ⑤, ruling 148, §8.18.6.2): a dispatch PostgreSQL refuses and a dispatch read-back that
//! never answers, a retry handed back when no background submitter takes it, a refused
//! settlement the observer does not count, a first turn the ledger cannot write, a turn whose
//! next plan is refused, a lease-lost settlement that still settles the operation its lease holds
//! and releases the undispatched one, hand-offs refused for a lease recovery took over, and a
//! compensation alert whose write fails.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use litellm_app::admission::{
    AdmissionFailure, AdmissionShape, NotArmed, PlannedOp, SettleError, SettleRetry,
};
use litellm_domain::billing::{AttachedRole, BillingEvent, OperationRole, SettlementBasis};
use litellm_domain::ids::{GuardrailId, InstanceId};
use litellm_domain::jobs::JobKind;
use litellm_domain::managed::ManagedId;
use litellm_domain::resource::ResourceRef;
use litellm_domain::responses::Owner;
use litellm_infra_postgres::ids::to_uuid;
use litellm_ports::alerting::SettlementObserver;
use litellm_ports::async_jobs::{NewAsyncJob, StreamedRun};
use litellm_ports::billing::BillingRepo;
use litellm_ports::responses::SealedBytes;
use serde_json::json;
use ulid::Ulid;

use super::e2e::{FaultyLedger, Setup, Stack, team_limits};
use crate::support::{bounded, capture_logs, logged_times};

fn limited() -> Setup {
    Setup {
        team_policy: Some(team_limits()),
        ..Setup::default()
    }
}

/// A batch job of the stack's deployment, as a provider accepted it.
fn new_job(s: &Stack) -> NewAsyncJob {
    NewAsyncJob {
        job: ManagedId::generate("batch", Ulid::new()).unwrap(),
        internal_id: Ulid::new(),
        kind: JobKind::Batch,
        owner: Owner {
            org: s.fx.org,
            team: s.fx.team,
            user: Some(s.fx.owner),
            service_account: None,
        },
        key: s.key.key,
        deployment: s.deployment,
        placement: vec![s.group],
        metadata: json!({}),
        provider_job_ref: SealedBytes::new(b"provider-job-ref".to_vec()),
        parent: None,
        binding: None,
        deadline_at: jiff::Timestamp::now()
            .checked_add(jiff::SignedDuration::from_hours(48))
            .unwrap(),
        first_poll_in: Duration::ZERO,
    }
}

/// Counts the settlement outcomes the observer is told.
#[derive(Default)]
struct Outcomes {
    succeeded: AtomicU32,
    failed: AtomicU32,
}

impl SettlementObserver for Outcomes {
    fn succeeded(&self) {
        self.succeeded.fetch_add(1, Ordering::SeqCst);
    }

    fn failed(&self) {
        self.failed.fetch_add(1, Ordering::SeqCst);
    }
}

/// A dispatch PostgreSQL refuses is refused as unavailable; a dispatch reported unconfirmed whose
/// read-back gets no answer for one lease TTL is refused too (an ERROR). Neither leaves the ticket
/// dispatched, and abandoning it cancels the reservation once PostgreSQL is back.
#[tokio::test]
async fn a_refused_dispatch_and_an_unanswered_read_back_leave_the_ticket_undispatched() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    bounded(async {
        let s = Stack::open("adm_fault_dispatch_down", limited()).await;
        let (quick, repo) = s.quick_repo_leasing(Duration::from_secs(2)).await;
        let faulty = FaultyLedger::over(repo);
        let service = s.service_on(&faulty);
        let (logs, _guard) = capture_logs();
        let p = s.principal().await;
        let plan = s.plan(None);
        let key = plan.ops[0].key;
        let mut t = service.admit(&p, AdmissionShape::CALL, plan).await.unwrap();
        let op = t.operation(&key).unwrap();
        let (closed, _) = s.fx.h.db.close_to_new_connections().await.unwrap();
        let refused = service.dispatch(&mut t, &[key]).await;
        assert!(
            matches!(refused, Err(AdmissionFailure::PersistenceUnavailable)),
            "{refused:?}"
        );
        faulty.dispatch_unsent.store(true, Ordering::SeqCst);
        let unanswered = service.dispatch(&mut t, &[key]).await;
        closed.reopen().await.unwrap();
        assert!(
            matches!(unanswered, Err(AdmissionFailure::PersistenceUnavailable)),
            "{unanswered:?}"
        );
        logged_times(&logs, "dispatch_read_back_retry", 1).await;
        logged_times(&logs, "dispatch_read_back_failed", 1).await;
        assert!(!t.is_dispatched(&key));
        assert!(t.lease().is_none());
        assert_eq!(s.state(op).await, "reserved");
        service.abandon(t).await;
        assert_eq!(s.state(op).await, "cancelled");
        quick.close().await.unwrap();
        s.close().await;
    })
    .await;
}

/// Without a background submitter a settlement past its retries is handed back to the request,
/// which settles it once PostgreSQL answers again.
#[tokio::test]
async fn settle_later_without_a_submitter_hands_the_retry_back() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    bounded(async {
        let s = Stack::open("adm_fault_settle_later", limited()).await;
        let (quick, repo) = s.quick_repo().await;
        let service = s.service_on(&repo);
        let p = s.principal().await;
        let plan = s.plan(None);
        let key = plan.ops[0].key;
        let mut t = service.admit(&p, AdmissionShape::CALL, plan).await.unwrap();
        service.dispatch(&mut t, &[key]).await.unwrap();
        let op = t.operation(&key).unwrap();
        let (closed, _) = s.fx.h.db.close_to_new_connections().await.unwrap();
        let retry = match service.settle(t, vec![s.item(op, "0.01")], 700).await {
            Err(SettleError::Retry(retry)) => retry,
            other => panic!("{other:?}"),
        };
        closed.reopen().await.unwrap();
        let again = service.settle_later(retry, 700).unwrap_err();
        assert_eq!(
            s.state(op).await,
            "dispatched",
            "nothing took the retry over"
        );
        let SettleRetry { ticket, items, .. } = *again;
        service.settle(ticket, items, 700).await.unwrap();
        assert_eq!(s.state(op).await, "settled");
        quick.close().await.unwrap();
        s.close().await;
    })
    .await;
}

/// A settlement the ledger refuses as a caller defect is neither a success nor a write failure
/// for the settlement observer (only PostgreSQL failures count toward its alert).
#[tokio::test]
async fn a_refused_settlement_is_neither_a_success_nor_a_failure_for_the_observer() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    bounded(async {
        let s = Stack::open("adm_fault_observer_refused", limited()).await;
        let outcomes = Arc::new(Outcomes::default());
        let service = s
            .service_on(&s.repo)
            .with_settlement_observer(outcomes.clone());
        let p = s.principal().await;
        let plan = s.plan(None);
        let key = plan.ops[0].key;
        let mut t = service.admit(&p, AdmissionShape::CALL, plan).await.unwrap();
        service.dispatch(&mut t, &[key]).await.unwrap();
        let op = t.operation(&key).unwrap();
        let mut proven_zero = s.item(op, "0.01");
        proven_zero.event = BillingEvent::Settle {
            basis: SettlementBasis::ProvenZero,
        };
        let refused = service.settle(t, vec![proven_zero], 0).await;
        assert!(
            matches!(refused, Err(SettleError::Failed(_))),
            "{refused:?}"
        );
        assert_eq!(outcomes.succeeded.load(Ordering::SeqCst), 0);
        assert_eq!(outcomes.failed.load(Ordering::SeqCst), 0);
        assert_eq!(s.state(op).await, "dispatched");
        s.close().await;
    })
    .await;
}

/// A turn whose next plan is refused before the ledger (a tag outside the key's and team's
/// allowed tags) is not armed: the ended turn comes back unsettled and settles on its own.
#[tokio::test]
async fn a_turn_whose_next_plan_is_refused_is_not_armed_and_the_ended_turn_settles_on_its_own() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    bounded(async {
        let s = Stack::open("adm_fault_arm_refused", limited()).await;
        let p = s.principal().await;
        let plan = s.plan(None);
        let key = plan.ops[0].key;
        let mut prev = s
            .service
            .admit(&p, AdmissionShape::CALL, plan)
            .await
            .unwrap();
        s.service.dispatch(&mut prev, &[key]).await.unwrap();
        let op = prev.operation(&key).unwrap();
        let mut next = s.plan(None);
        next.tags = vec!["never-allowed".to_owned()];
        let not_armed = s
            .service
            .settle_and_arm(
                &p,
                prev,
                vec![s.item(op, "0.01")],
                AdmissionShape::CALL,
                next,
                0,
            )
            .await
            .unwrap_err();
        let NotArmed { prev, failure } = *not_armed;
        assert!(
            matches!(&failure, AdmissionFailure::TagNotAllowed { tag } if tag == "never-allowed"),
            "{failure:?}"
        );
        assert_eq!(s.state(op).await, "dispatched", "nothing was settled");
        s.service
            .settle(prev, vec![s.item(op, "0.01")], 0)
            .await
            .unwrap();
        assert_eq!(s.state(op).await, "settled");
        s.close().await;
    })
    .await;
}

/// The first turn of a session the ledger cannot write (`settle_and_arm` fails on PostgreSQL) is
/// not armed: the refusal is the persistence failure, nothing is reserved, and the turn's tokens
/// are given back to the limiter. Once the ledger answers again the same turn arms.
#[tokio::test]
async fn a_first_turn_the_ledger_cannot_write_is_refused_and_compensated() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    bounded(async {
        let s = Stack::open("adm_fault_arm_down", limited()).await;
        let faulty = FaultyLedger::over(s.repo.clone());
        faulty.settle_down.store(true, Ordering::SeqCst);
        let service = s.service_on(&faulty);
        let (logs, _guard) = capture_logs();
        let p = s.principal().await;
        let failure = service
            .arm(&p, AdmissionShape::TURN, s.plan(None))
            .await
            .unwrap_err();
        assert_eq!(failure, AdmissionFailure::PersistenceUnavailable);
        logged_times(&logs, "admission_refused", 1).await;
        logged_times(&logs, "admission_cancelled", 1).await;
        assert_eq!(s.operations().await, 0);
        s.counters_become(&s.team_scope(), (0, 0, 0)).await;

        faulty.settle_down.store(false, Ordering::SeqCst);
        let plan = s.plan(None);
        let key = plan.ops[0].key;
        let t = service.arm(&p, AdmissionShape::TURN, plan).await.unwrap();
        let op = t.operation(&key).unwrap();
        assert!(t.is_dispatched(&key));
        assert_eq!(s.state(op).await, "dispatched");
        s.counters_become(&s.team_scope(), (0, 1_200, 0)).await;
        service
            .settle(t, vec![s.item(op, "0.01")], 0)
            .await
            .unwrap();
        assert_eq!(s.state(op).await, "settled");
        s.close().await;
    })
    .await;
}

/// Recovery takes one of two dispatched parts over: the batch settlement fails on the lost lease,
/// so each item settles on its own. The part recovery made uncertain settles on its evidence, the
/// part the lease still holds settles under it, and the undispatched attachment is cancelled.
#[tokio::test]
async fn a_lease_lost_settlement_settles_the_held_part_and_cancels_the_undispatched_attachment() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    bounded(async {
        let s = Stack::open("adm_fault_lease_lost_parts", limited()).await;
        let p = s.principal().await;
        let mut plan = s.plan(None);
        let main = plan.ops[0].key;
        let second = s.op(main.request_id, 1, 0, "0.05");
        let second_key = second.key;
        let guard = PlannedOp {
            priced_at: jiff::Timestamp::UNIX_EPOCH,
            role: OperationRole::Attached(AttachedRole::GuardrailPost),
            parent: Some(main),
            resource: ResourceRef::Guardrail(GuardrailId::new(Ulid::new())),
            ..s.op(main.request_id, 0, 1, "0.001")
        };
        let guard_key = guard.key;
        plan.ops.push(second);
        plan.ops.push(guard);
        let mut t = s
            .service
            .admit(&p, AdmissionShape::CALL, plan)
            .await
            .unwrap();
        s.service
            .dispatch(&mut t, &[main, second_key])
            .await
            .unwrap();
        let (main_op, second_op, guard_op) = (
            t.operation(&main).unwrap(),
            t.operation(&second_key).unwrap(),
            t.operation(&guard_key).unwrap(),
        );
        // Every lease of the request made to look expired; recovery, as another instance, moves
        // the main part only.
        let expired = sqlx::query_scalar!(
            "UPDATE billing_operations SET lease_until = clock_timestamp() - interval '1 hour'
                  WHERE request_id = $1 AND state IN ('reserved', 'dispatched') RETURNING id",
            to_uuid(main.request_id.ulid())
        )
        .fetch_all(&s.fx.h.pool)
        .await
        .unwrap();
        assert_eq!(expired.len(), 3);
        let claimed = s
            .repo
            .claim_expired(100, false, Duration::ZERO)
            .await
            .unwrap();
        let taken = claimed.iter().find(|op| op.id == main_op).unwrap();
        s.repo
            .expire(taken.id, taken.generation, InstanceId::new(Ulid::new()))
            .await
            .unwrap();
        assert_eq!(s.state(main_op).await, "uncertain");

        let settled = s
            .service
            .settle(
                t,
                vec![s.item(main_op, "0.02"), s.item(second_op, "0.01")],
                700,
            )
            .await
            .unwrap();
        let ops: Vec<_> = settled.items.iter().map(|item| item.op).collect();
        assert!(
            ops.contains(&main_op) && ops.contains(&second_op),
            "{ops:?}"
        );
        assert_eq!(s.state(main_op).await, "settled");
        assert_eq!(s.state(second_op).await, "settled");
        assert_eq!(s.state(guard_op).await, "cancelled");
        s.close().await;
    })
    .await;
}

/// A hand-off for an operation recovery already took over is refused at once (no retry: the
/// ledger's refusal is not a passing outage), and the operation stays uncertain for recovery.
#[tokio::test]
async fn a_hand_off_under_a_lease_recovery_took_over_is_refused_without_a_retry() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    bounded(async {
        let s = Stack::open("adm_fault_accept_stale", limited()).await;
        let (logs, _guard) = capture_logs();
        let p = s.principal().await;
        for stopped_run in [false, true] {
            let plan = s.plan(None);
            let key = plan.ops[0].key;
            let mut t = s
                .service
                .admit(&p, AdmissionShape::CALL, plan)
                .await
                .unwrap();
            s.service.dispatch(&mut t, &[key]).await.unwrap();
            let op = t.operation(&key).unwrap();
            s.recover_request(key.request_id).await;
            assert_eq!(s.state(op).await, "uncertain");
            let failure = if stopped_run {
                s.service
                    .accept_stopped_run(
                        t,
                        &key,
                        StreamedRun {
                            job: new_job(&s),
                            provider_status: "completed".to_owned(),
                        },
                        jiff::Timestamp::now(),
                        None,
                        0,
                    )
                    .await
                    .unwrap_err()
            } else {
                s.service
                    .accept_async(t, &key, new_job(&s), 0)
                    .await
                    .unwrap_err()
            };
            assert!(
                matches!(
                    failure,
                    AdmissionFailure::InvalidPlan(_) | AdmissionFailure::LeaseLost
                ),
                "stopped_run {stopped_run}: {failure:?}"
            );
            assert_eq!(s.state(op).await, "uncertain", "stopped_run {stopped_run}");
        }
        let text = logs.text();
        assert!(!text.contains("async_accept_retryable"), "{text}");
        assert!(!text.contains("stopped_run_accept_retryable"), "{text}");
        s.close().await;
    })
    .await;
}

/// A hand-off the ledger refuses outright (not a passing outage) is not asked for again: the
/// sealed provider reference is kept with the still-dispatched operation under the ticket's lease
/// (nothing is logged about it), the ticket is given up, and the refusal is an invalid plan.
#[tokio::test]
async fn a_refused_hand_off_keeps_the_provider_reference_and_gives_the_ticket_up() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    bounded(async {
        let s = Stack::open("adm_fault_accept_refused", limited()).await;
        let faulty = FaultyLedger::over(s.repo.clone());
        faulty.accept_refused.store(true, Ordering::SeqCst);
        let service = s.service_on(&faulty);
        let (logs, _guard) = capture_logs();
        let p = s.principal().await;
        let plan = s.plan(None);
        let key = plan.ops[0].key;
        let mut t = service.admit(&p, AdmissionShape::CALL, plan).await.unwrap();
        service.dispatch(&mut t, &[key]).await.unwrap();
        let op = t.operation(&key).unwrap();

        let failure = service
            .accept_async(t, &key, new_job(&s), 0)
            .await
            .unwrap_err();

        assert!(
            matches!(failure, AdmissionFailure::InvalidPlan(_)),
            "{failure:?}"
        );
        assert_eq!(s.state(op).await, "dispatched");
        logged_times(&logs, "ticket_abandoned_after_dispatch", 1).await;
        let text = logs.text();
        assert!(!text.contains("async_accept_retryable"), "{text}");
        assert!(!text.contains("async_job_reference_not_recorded"), "{text}");
        s.close().await;
    })
    .await;
}

/// A compensation the limiter cannot make raises the compensation alert; when the alert's own
/// write cannot reach PostgreSQL it is logged, off the request path.
#[tokio::test]
async fn a_compensation_alert_whose_write_fails_is_logged() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    bounded(async {
        let s = Stack::open("adm_fault_compensation_alert", limited()).await;
        let (logs, _guard) = capture_logs();
        let (quick, repo) = s.quick_repo().await;
        let gone = s.service_without_redis(&repo, false);
        let p = s.principal().await;
        let t = s
            .service
            .admit(&p, AdmissionShape::CALL, s.plan(None))
            .await
            .unwrap();
        let (closed, _) = s.fx.h.db.close_to_new_connections().await.unwrap();
        gone.abandon(t).await;
        logged_times(&logs, "ratelimit_compensation_failed", 1).await;
        logged_times(&logs, "ops_alert_failed", 1).await;
        closed.reopen().await.unwrap();
        quick.close().await.unwrap();
        s.close().await;
    })
    .await;
}
