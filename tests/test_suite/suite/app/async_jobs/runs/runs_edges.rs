//! Edges of eval runs over the real ledger, PostgreSQL, Redis and the team data key of the parent
//! module's rig; the provider side is its typed port stub `StubRuns`.

use std::sync::atomic::Ordering;

use litellm_app::error::AppError;
use litellm_domain::jobs::JobKind;
use litellm_domain::state::async_job::AsyncJobState;

use super::super::stub_runs::{eval_run, locked};
use super::{hard, inline_source, runs_world};
use crate::support::bounded;

#[tokio::test]
async fn a_cancelled_eval_run_is_stopped_on_its_deployment_by_the_next_poll() {
    bounded(async {
        let r = runs_world("eval_edges_cancel", hard("100"), None).await;
        let owner = r.w.owner().await;
        let eval = r.eval(&owner).await;
        let made = r.eval_run(&owner, &eval, inline_source(1)).await.unwrap();
        let stopped = r
            .evals
            .cancel(&owner, eval.as_str(), &made.id)
            .await
            .unwrap();
        assert_eq!(stopped.id, made.id);
        assert_eq!(
            r.stub.cancels.load(Ordering::SeqCst),
            0,
            "the request only records the cancel"
        );
        r.drive(&made.id).await;
        assert_eq!(
            r.stub.cancels.load(Ordering::SeqCst),
            1,
            "the poller asks the provider to stop the run once"
        );
        let row = r.row(&made.id).await;
        assert_eq!(row.state, AsyncJobState::Cancelling);
        assert!(row.cancel_requested_at.is_some());
        r.w.close().await;
    })
    .await;
}

#[tokio::test]
async fn an_eval_run_result_is_not_ready_until_the_run_has_finished() {
    bounded(async {
        let r = runs_world("eval_edges_result", hard("100"), None).await;
        let owner = r.w.owner().await;
        let eval = r.eval(&owner).await;
        let made = r.eval_run(&owner, &eval, inline_source(1)).await.unwrap();
        let early =
            r.w.rig
                .svc
                .jobs
                .result(JobKind::EvalRun, &made.id, &owner)
                .await
                .unwrap_err();
        assert!(matches!(early, AppError::ResourceNotReady), "{early:?}");
        locked(&r.stub.eval_polls).push_back(eval_run("cancelled", Some((1000, 500))));
        r.drive(&made.id).await;
        let done =
            r.w.rig
                .svc
                .jobs
                .result(JobKind::EvalRun, &made.id, &owner)
                .await
                .unwrap();
        assert_eq!(done.job.as_str(), made.id);
        assert_eq!(done.state, AsyncJobState::Finished);
        r.w.close().await;
    })
    .await;
}
