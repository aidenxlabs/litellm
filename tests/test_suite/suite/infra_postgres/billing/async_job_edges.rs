//! Writes on an operation handed to its asynchronous job: a continuation the job cannot take (it
//! is running, it belongs to another operation, its next phase is priced under another version)
//! and a settlement or abort that does not finish the job (fenced by the job's poll generation).

use std::time::Duration;

use jiff::{SignedDuration, Timestamp};
use litellm_domain::billing::{BillingEvent, SettlementBasis};
use litellm_domain::cost::version::{OverridesRevision, PriceVersion};
use litellm_domain::ids::{
    ApiKeyId, CatalogVersionId, InstanceId, OperationId, OrgId, TeamId, UserId,
};
use litellm_domain::jobs::JobKind;
use litellm_domain::limits::ScopeKind;
use litellm_domain::managed::ManagedId;
use litellm_domain::money::Money;
use litellm_domain::responses::Owner;
use litellm_domain::state::async_job::AsyncJobEvent;
use litellm_ports::async_jobs::NewAsyncJob;
use litellm_ports::billing::{AdmitError, BillingError, BillingRepo, Lease};
use litellm_ports::responses::SealedBytes;
use serde_json::json;
use ulid::Ulid;

use super::{Ledger, bounded, monthly, settle_item, settlement, upper_bound};

/// An operation dispatched and handed to a new running batch job.
async fn accepted(l: &Ledger) -> (OperationId, ManagedId, Lease) {
    let deployment = l.deployment().await;
    let batch = l.batch(vec![l.budget(ScopeKind::Key, monthly("100"))], "5");
    let op = l.repo.admit(batch).await.unwrap().ops[0].id;
    let lease = l
        .repo
        .dispatch(&[op], InstanceId::new(Ulid::new()), &[])
        .await
        .unwrap()
        .lease;
    let job = NewAsyncJob {
        job: ManagedId::generate("batch", Ulid::new()).unwrap(),
        internal_id: Ulid::new(),
        kind: JobKind::Batch,
        owner: Owner {
            org: OrgId::new(l.tenant.org),
            team: TeamId::new(l.tenant.team),
            user: Some(UserId::new(l.tenant.user)),
            service_account: None,
        },
        key: ApiKeyId::new(l.tenant.key),
        deployment,
        placement: vec![l.group],
        metadata: json!({}),
        provider_job_ref: SealedBytes::new(b"batch_ref".to_vec()),
        parent: None,
        binding: None,
        deadline_at: in_two_days(),
        first_poll_in: Duration::ZERO,
    };
    let id = l.repo.accept_async(op, job, lease).await.unwrap();
    (op, id, lease)
}

fn in_two_days() -> Timestamp {
    Timestamp::now()
        .checked_add(SignedDuration::from_hours(48))
        .unwrap()
}

/// Continues `job` on `op` with a next phase of 2 under `price`.
async fn continue_with(
    l: &Ledger,
    op: OperationId,
    job: &ManagedId,
    price: PriceVersion,
) -> Result<u64, AdmitError> {
    l.repo
        .continue_async_job(
            op,
            job.clone(),
            upper_bound("2", price),
            in_two_days(),
            Duration::ZERO,
        )
        .await
}

async fn job_state(l: &Ledger, id: &ManagedId) -> String {
    sqlx::query_scalar!(
        "SELECT state FROM async_jobs WHERE job_id = $1",
        id.as_str()
    )
    .fetch_one(&l.pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn continuation_refuses_a_foreign_operation_a_running_job_and_a_foreign_priced_phase() {
    bounded(async {
        let l = Ledger::open("billing_continue_job_refusals", 8).await;
        let (op, job, _) = accepted(&l).await;
        let other = l
            .repo
            .admit(l.batch(vec![l.budget(ScopeKind::Key, monthly("100"))], "1"))
            .await
            .unwrap()
            .ops[0]
            .id;
        assert_eq!(
            continue_with(&l, other, &job, l.price).await.unwrap_err(),
            AdmitError::InvalidBatch("the job belongs to another operation")
        );
        assert_eq!(
            continue_with(&l, op, &job, l.price).await.unwrap_err(),
            AdmitError::Billing(BillingError::InvalidTransition {
                from: "not_awaiting_input",
                event: AsyncJobEvent::InputProvided.name(),
            })
        );

        sqlx::query!(
            "UPDATE async_jobs SET state = $2 WHERE job_id = $1",
            job.as_str(),
            "awaiting_input"
        )
        .execute(&l.pool)
        .await
        .unwrap();
        let foreign = PriceVersion {
            catalog: CatalogVersionId::new(Ulid::new()),
            overrides: OverridesRevision(0),
        };
        assert_eq!(
            continue_with(&l, op, &job, foreign).await.unwrap_err(),
            AdmitError::InvalidBatch("the bound of the next phase does not add to the operation's")
        );
        assert_eq!(job_state(&l, &job).await, "awaiting_input");
        assert_eq!(l.state(op).await, "async_pending");
        l.close().await;
    })
    .await;
}

#[tokio::test]
async fn settlement_or_abort_without_the_job_finish_is_refused_for_an_async_pending_operation() {
    bounded(async {
        let l = Ledger::open("billing_async_pending_unfenced", 8).await;
        let (op, job, lease) = accepted(&l).await;
        let basis = SettlementBasis::Authoritative;
        assert_eq!(
            settle_item(&l, Some(lease), settlement(&l, op, Money::ZERO, basis))
                .await
                .unwrap_err(),
            BillingError::InvalidTransition {
                from: "async_pending",
                event: BillingEvent::Settle { basis }.name(),
            }
        );
        assert_eq!(
            l.repo.abort_before_dispatch(&[op]).await.unwrap_err(),
            BillingError::InvalidTransition {
                from: "async_pending",
                event: BillingEvent::AbortBeforeDispatch.name(),
            }
        );
        assert_eq!(l.state(op).await, "async_pending");
        assert_eq!(job_state(&l, &job).await, "running");
        l.close().await;
    })
    .await;
}
