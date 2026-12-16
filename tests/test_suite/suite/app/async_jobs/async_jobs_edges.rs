//! Edges of the asynchronous job service and its poller over the real ledger-side stack,
//! PostgreSQL, Redis and the team data key; the provider side is the typed `StubJobs` of the
//! parent module, which answers what the case scripts.

use std::sync::Arc;
use std::time::Duration;

use litellm_app::UlidGen;
use litellm_app::jobs::async_jobs::{JobDrivers, JobsConfig};
use litellm_app::jobs::poll::{AsyncJobPoller, PollerParts};
use litellm_domain::billing::SettlementBasis;
use litellm_domain::ids::InstanceId;
use litellm_domain::jobs::JobTerminal;
use litellm_domain::managed::ManagedId;
use litellm_domain::state::async_job::AsyncJobState;
use litellm_ports::async_jobs::{AsyncJobRepo, JobMetrics};
use litellm_test_suite::wait;
use tokio_util::sync::CancellationToken;
use ulid::Ulid;

use super::{
    LEAK, Poll, Recorder, World, audit_of, completed_usage, leaky, locked, ops_of, prices_of, world,
};
use crate::support::bounded;

#[tokio::test]
async fn a_read_whose_poll_finds_nothing_or_fails_shows_the_row_without_a_live_status() {
    bounded(async {
        let w = world("jobs_edges_read_unobserved").await;
        let owner = w.owner().await;
        let row = w.create(&owner).await.unwrap();
        w.stub
            .script([Poll::NotFound, Poll::Fail(leaky(Some(503), true))]);
        for label in ["a poll that finds nothing", "a poll that fails"] {
            let view = w
                .rig
                .svc
                .jobs
                .get(&*w.stub, row.job.as_str(), &owner)
                .await
                .unwrap();
            assert_eq!(view.row.job, row.job, "{label}");
            assert_eq!(view.live, None, "{label}");
        }
        assert!(locked(&w.stub.polls).is_empty(), "both reads polled");
        let after = w.row(&row.job).await;
        assert_eq!(
            after.state,
            AsyncJobState::Running,
            "a read changes nothing"
        );
        w.close().await;
    })
    .await;
}

#[tokio::test]
async fn a_poller_without_a_driver_for_the_kind_records_it_and_leaves_the_job_running() {
    bounded(async {
        let w = world("jobs_edges_kind_unserved").await;
        let owner = w.owner().await;
        let row = w.create(&owner).await.unwrap();
        let bare = AsyncJobPoller::new(
            PollerParts {
                repo: Arc::clone(&w.rig.jobs_repo) as Arc<dyn AsyncJobRepo>,
                ledger: Arc::new(w.rig.stack.repo.clone()),
                drivers: JobDrivers::default(),
                snapshot: w.rig.svc.snapshot.clone(),
                prices: prices_of(&w.rig),
                credentials: Arc::clone(&w.rig.svc.credentials),
                sealer: Arc::clone(&w.rig.bindings_sealer),
                instance: InstanceId::new(Ulid::new()),
                clock: Arc::clone(&w.rig.svc.clock),
                ids: Arc::new(UlidGen),
                metrics: Arc::new(Recorder::default()) as Arc<dyn JobMetrics>,
                audit: audit_of(&w.rig),
                ops: ops_of(&w.rig),
            },
            JobsConfig::default(),
        );
        w.due(&row.job).await;
        assert_eq!(bare.pass().await.claimed, 1);
        let after = w.row(&row.job).await;
        assert_eq!(
            after.last_error.as_deref(),
            Some("the job kind is not served here")
        );
        assert_eq!(after.state, AsyncJobState::Running);
        assert!(
            after.next_poll_at.is_some(),
            "the job is polled again later"
        );
        assert!(
            locked(&w.stub.seen_refs).is_empty(),
            "no driver, no provider poll"
        );
        w.close().await;
    })
    .await;
}

/// Puts `job` past its deadline and lets one pass time it out.
async fn time_out(w: &World, job: &ManagedId) {
    sqlx::query!(
        "UPDATE async_jobs SET deadline_at = now() - interval '1 minute' WHERE job_id = $1",
        job.as_str()
    )
    .execute(&w.rig.stack.fx.h.pool)
    .await
    .unwrap();
    w.due(job).await;
    w.pass().await;
    assert_eq!(w.row(job).await.state, AsyncJobState::TimedOut);
}

#[tokio::test]
async fn a_timed_out_job_whose_poll_fails_or_finds_nothing_stays_timed_out_for_a_later_poll() {
    bounded(async {
        let w = world("jobs_edges_timed_out_unanswered").await;
        let owner = w.owner().await;
        let row = w.create(&owner).await.unwrap();
        time_out(&w, &row.job).await;

        w.due(&row.job).await;
        w.stub.script([Poll::Fail(leaky(None, true))]);
        w.pass().await;
        let failed = w.row(&row.job).await;
        assert_eq!(failed.state, AsyncJobState::TimedOut);
        let message = failed.last_error.expect("the failed poll is recorded");
        assert!(!message.is_empty() && !message.contains(LEAK), "{message}");
        assert!(failed.next_poll_at.is_some(), "it is polled again later");

        w.due(&row.job).await;
        w.stub.script([Poll::NotFound]);
        w.pass().await;
        let unknown = w.row(&row.job).await;
        assert_eq!(
            unknown.state,
            AsyncJobState::TimedOut,
            "a timed out job the provider does not find is kept for a later poll"
        );
        assert!(unknown.next_poll_at.is_some());
        assert_eq!(w.op_state(row.operation).await, "uncertain");
        assert_eq!(w.metrics.counts().get(&("batch", "error")), Some(&1));
        assert_eq!(w.metrics.counts().get(&("batch", "not_found")), Some(&1));
        assert!(locked(&w.stub.polls).is_empty(), "both polls were made");
        w.close().await;
    })
    .await;
}

#[tokio::test]
async fn a_late_result_without_reported_usage_or_with_a_failed_finalize_stays_unsettled() {
    bounded(async {
        let w = world("jobs_edges_late_unreported").await;
        let owner = w.owner().await;
        let row = w.create(&owner).await.unwrap();
        time_out(&w, &row.job).await;

        let mut unreported = completed_usage(10, 10);
        unreported.basis = SettlementBasis::Unknown;
        *locked(&w.stub.finalize) = Ok(unreported);
        w.due(&row.job).await;
        w.stub.script([Poll::Terminal(JobTerminal::Completed)]);
        w.pass().await;
        let waiting = w.row(&row.job).await;
        assert_eq!(waiting.state, AsyncJobState::TimedOut);
        assert_eq!(
            waiting.last_error.as_deref(),
            Some("the provider has not reported the usage yet")
        );
        assert_eq!(w.op_state(row.operation).await, "uncertain");

        *locked(&w.stub.finalize) = Err(leaky(Some(503), true));
        w.due(&row.job).await;
        w.stub.script([Poll::Terminal(JobTerminal::Completed)]);
        w.pass().await;
        let failed = w.row(&row.job).await;
        assert_eq!(failed.state, AsyncJobState::TimedOut);
        let message = failed.last_error.expect("the failed finalize is recorded");
        assert_ne!(message, "the provider has not reported the usage yet");
        assert!(!message.contains(LEAK), "{message}");
        assert_eq!(w.op_state(row.operation).await, "uncertain");
        assert_eq!(
            w.stub.finalizes.load(std::sync::atomic::Ordering::SeqCst),
            2
        );
        w.close().await;
    })
    .await;
}

#[tokio::test]
async fn the_poll_loop_returns_at_once_when_shut_down_before_it_starts() {
    bounded(async {
        let w = world("jobs_edges_run_cancelled").await;
        let owner = w.owner().await;
        let row = w.create(&owner).await.unwrap();
        w.due(&row.job).await;
        let shutdown = CancellationToken::new();
        shutdown.cancel();
        w.poller.run(shutdown).await;
        assert!(locked(&w.stub.seen_refs).is_empty(), "no pass ran");
        assert_eq!(w.row(&row.job).await.state, AsyncJobState::Running);
        w.close().await;
    })
    .await;
}

#[tokio::test]
async fn the_poll_loop_passes_again_at_once_after_claiming_work_until_shut_down() {
    bounded(async {
        let w = world("jobs_edges_run_loop").await;
        let owner = w.owner().await;
        let row = w.create(&owner).await.unwrap();
        w.stub.script([Poll::Terminal(JobTerminal::Completed)]);
        w.due(&row.job).await;
        let shutdown = CancellationToken::new();
        let watched = &w;
        let job = &row.job;
        let watch = async {
            wait::until(
                "the poll loop finishes the job",
                Duration::from_secs(10),
                || async move { watched.row(job).await.state == AsyncJobState::Finished },
            )
            .await;
            shutdown.cancel();
        };
        tokio::join!(w.poller.run(shutdown.clone()), watch);
        assert_eq!(w.op_state(row.operation).await, "settled");
        assert_eq!(w.metrics.counts().get(&("batch", "terminal")), Some(&1));
        w.close().await;
    })
    .await;
}

#[tokio::test]
async fn a_pass_whose_claim_fails_claims_nothing_and_polls_nothing() {
    bounded(async {
        let w = world("jobs_edges_claim_unavailable").await;
        let owner = w.owner().await;
        let row = w.create(&owner).await.unwrap();
        w.due(&row.job).await;
        w.rig.pools().close().await.unwrap();
        assert_eq!(w.poller.pass().await.claimed, 0);
        assert!(locked(&w.stub.seen_refs).is_empty());
        assert!(w.metrics.counts().is_empty());
        w.close().await;
    })
    .await;
}

#[tokio::test]
async fn a_finalizing_job_the_provider_no_longer_finds_records_it_and_keeps_finalizing() {
    bounded(async {
        let w = world("jobs_edges_finalizing_lost").await;
        let owner = w.owner().await;
        let row = w.create(&owner).await.unwrap();
        *locked(&w.stub.finalize) = Err(leaky(None, true));
        w.stub.script([Poll::Terminal(JobTerminal::Completed)]);
        w.due(&row.job).await;
        w.pass().await;
        assert_eq!(w.row(&row.job).await.state, AsyncJobState::Finalizing);

        w.stub.script([Poll::NotFound]);
        w.due(&row.job).await;
        w.pass().await;
        let after = w.row(&row.job).await;
        assert_eq!(after.state, AsyncJobState::Finalizing);
        assert_eq!(
            after.last_error.as_deref(),
            Some("the provider no longer has the job")
        );
        assert!(after.next_poll_at.is_some(), "it is tried again");
        assert_eq!(w.op_state(row.operation).await, "async_pending");
        assert_eq!(w.metrics.counts().get(&("batch", "not_found")), Some(&1));
        w.close().await;
    })
    .await;
}
