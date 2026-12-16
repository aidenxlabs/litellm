//! The poller: finalization, cancel, deadlines, late usage, lost jobs, refused credentials, the
//! derived resources, the poll metric and the generation fence.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use litellm_app::jobs::async_jobs::JobAdmission;
use litellm_domain::cost::apply::{PricingContext, apply};
use litellm_domain::jobs::{JobKind, JobTerminal};
use litellm_domain::state::async_job::AsyncJobState;
use litellm_ports::async_jobs::PollOutcome;
use litellm_ports::provider::CancelAck;
use litellm_ports::resources::ResourceRepo;

use super::{LEAK, Poll, completed_usage, leaky, locked, world};
use crate::app::inference::rig::{STUB_RESPONSES, offset_from_now, price_content};
use crate::support::bounded;

fn priced(w: &super::World, input: u64, output: u64) -> rust_decimal::Decimal {
    let snapshot = w.rig.svc.snapshot.load();
    let catalog = snapshot
        .catalog
        .as_deref()
        .expect("the snapshot holds the catalog");
    let entry =
        litellm_app::catalog::lookup(catalog, "openai", "gpt-4o").expect("gpt-4o is priced");
    let usage = completed_usage(input, output).usage;
    let ctx = PricingContext {
        at: w.now(),
        explicit_cache: false,
        price_version: w.price(),
    };
    apply(
        &entry.lowered.prices,
        &entry.lowered.adjustments,
        &usage,
        &ctx,
    )
    .unwrap()
    .total
    .amount()
}

#[tokio::test]
async fn completed_job_settles_at_the_price_of_its_usage_and_releases_the_rest() {
    bounded(async {
        let w = world("jobs_finish_price").await;
        let owner = w.owner().await;
        let row = w.create(&owner).await.unwrap();
        w.stub.script([Poll::Terminal(JobTerminal::Completed)]);
        w.due(&row.job).await;
        w.pass().await;
        let after = w.row(&row.job).await;
        assert_eq!(after.state, AsyncJobState::Finished);
        assert_eq!(after.provider_status.as_deref(), Some("done"));
        assert_eq!(after.next_poll_at, None);
        assert_eq!(w.op_state(row.operation).await, "settled");
        let expected = priced(&w, 1000, 500);
        assert!(expected > rust_decimal::Decimal::ZERO);
        assert_eq!(w.settled_amount(row.operation).await, Some(expected));
        let (state, amount) = w.reservation(row.operation).await;
        assert_eq!(state.as_deref(), Some("settled"));
        assert_eq!(
            amount,
            Some(expected),
            "the difference to the bound is released"
        );
        w.close().await;
    })
    .await;
}

#[tokio::test]
async fn finalize_failure_retries_inside_deadline() {
    bounded(async {
        let w = world("jobs_finalize_retry").await;
        let owner = w.owner().await;
        let row = w.create(&owner).await.unwrap();
        *locked(&w.stub.finalize) = Err(leaky(None, true));
        w.stub.script([
            Poll::Terminal(JobTerminal::Completed),
            Poll::Terminal(JobTerminal::Completed),
        ]);
        w.due(&row.job).await;
        w.pass().await;
        let stuck = w.row(&row.job).await;
        assert_eq!(stuck.state, AsyncJobState::Finalizing);
        assert_eq!(w.op_state(row.operation).await, "async_pending");
        let message = stuck.last_error.expect("the failure is recorded");
        assert!(!message.contains(LEAK), "a client may read it: {message}");
        assert!(stuck.next_poll_at.is_some(), "it is tried again");

        *locked(&w.stub.finalize) = Ok(completed_usage(1000, 500));
        w.due(&row.job).await;
        w.pass().await;
        let done = w.row(&row.job).await;
        assert_eq!(done.state, AsyncJobState::Finished);
        assert_eq!(done.last_error, None);
        assert_eq!(w.op_state(row.operation).await, "settled");
        assert_eq!(w.stub.finalizes.load(Ordering::SeqCst), 2);
        w.close().await;
    })
    .await;
}

/// The finalize error of an answered batch row without readable usage (ruling 207a).
fn usage_unreadable() -> litellm_ports::provider::UpstreamError {
    litellm_ports::provider::UpstreamError {
        class: litellm_domain::router::UpstreamErrorClass::Server,
        status: None,
        provider_code: Some(litellm_ports::provider::BATCH_ROW_USAGE_UNREADABLE.to_owned()),
        retry_after: None,
        sent: true,
    }
}

/// The audit records and the `job_failed` alerts the poller wrote for `job` under `event`.
async fn announced(w: &super::World, event: &str, job: &str) -> (i64, i64) {
    let audits = sqlx::query_scalar!(
        r#"SELECT count(*) AS "n!" FROM audit_log WHERE action = $1 AND target_id = $2"#,
        event,
        job
    )
    .fetch_one(&w.rig.stack.fx.h.pool)
    .await
    .unwrap();
    let alerts = sqlx::query_scalar!(
        r#"SELECT count(*) AS "n!" FROM event_outbox
                WHERE kind = 'ops' AND metadata->'detail'->>'event' = $1
                  AND metadata->'detail'->>'job' = $2"#,
        event,
        job
    )
    .fetch_one(&w.rig.stack.fx.h.pool)
    .await
    .unwrap();
    (audits, alerts)
}

/// Ruling 207a: the first finalize failure on an answered row without readable usage raises one
/// `job_failed` alert (and its audit record); the retries until the deadline raise none, and the
/// job then takes the deadline's path to `uncertain`. The deadline overwrites the job's last
/// error, so a late poll after it that fails alike announces once more, and its retries do not.
#[tokio::test]
async fn an_answered_row_without_usage_alerts_once_per_job_across_finalize_retries() {
    bounded(async {
        let w = world("jobs_usage_unreadable_alert").await;
        let owner = w.owner().await;
        let row = w.create(&owner).await.unwrap();
        let job = row.job.as_str();
        *locked(&w.stub.finalize) = Err(usage_unreadable());
        for _ in 0..3 {
            w.stub.script([Poll::Terminal(JobTerminal::Completed)]);
            w.due(&row.job).await;
            w.pass().await;
            let stuck = w.row(&row.job).await;
            assert_eq!(stuck.state, AsyncJobState::Finalizing);
            assert!(stuck.next_poll_at.is_some(), "it is tried again");
            assert_eq!(
                announced(&w, "async_job_usage_unreadable", job).await,
                (1, 1),
                "one audit record and one alert for the job, whatever the retries"
            );
        }
        assert_eq!(w.stub.finalizes.load(Ordering::SeqCst), 3);
        assert_eq!(w.op_state(row.operation).await, "async_pending");

        sqlx::query!(
            "UPDATE async_jobs SET deadline_at = now() - interval '1 minute' WHERE job_id = $1",
            row.job.as_str()
        )
        .execute(&w.rig.stack.fx.h.pool)
        .await
        .unwrap();
        w.due(&row.job).await;
        w.pass().await;
        assert_eq!(w.row(&row.job).await.state, AsyncJobState::TimedOut);
        assert_eq!(w.op_state(row.operation).await, "uncertain");

        for _ in 0..2 {
            w.stub.script([Poll::Terminal(JobTerminal::Completed)]);
            w.due(&row.job).await;
            w.pass().await;
            assert_eq!(w.row(&row.job).await.state, AsyncJobState::TimedOut);
            let (audits, alerts) = announced(&w, "async_job_usage_unreadable", job).await;
            assert_eq!(
                audits, 2,
                "the late poll announces once after the deadline, its retries do not"
            );
            assert!(
                (1..=2).contains(&alerts),
                "the alert writer's hourly window may fold the second alert: {alerts}"
            );
        }
        assert_eq!(w.op_state(row.operation).await, "uncertain");
        w.close().await;
    })
    .await;
}

/// Ruling 207a: a finalize failure that is not an answered row without usage raises no alert,
/// nor does a provider answer that carries the gateway's code beside an HTTP status.
#[tokio::test]
async fn a_finalize_failure_other_than_unreadable_usage_raises_no_alert() {
    bounded(async {
        let w = world("jobs_finalize_failure_no_alert").await;
        let owner = w.owner().await;
        let row = w.create(&owner).await.unwrap();
        let forged = litellm_ports::provider::UpstreamError {
            status: Some(500),
            ..usage_unreadable()
        };
        let malformed = litellm_ports::provider::UpstreamError {
            provider_code: None,
            ..usage_unreadable()
        };
        for error in [leaky(None, true), malformed, forged] {
            *locked(&w.stub.finalize) = Err(error);
            w.stub.script([Poll::Terminal(JobTerminal::Completed)]);
            w.due(&row.job).await;
            w.pass().await;
            assert_eq!(w.row(&row.job).await.state, AsyncJobState::Finalizing);
        }
        assert_eq!(w.stub.finalizes.load(Ordering::SeqCst), 3);
        assert_eq!(
            announced(&w, "async_job_usage_unreadable", row.job.as_str()).await,
            (0, 0)
        );
        w.close().await;
    })
    .await;
}

#[tokio::test]
async fn cancel_keeps_reservation_until_finalize() {
    bounded(async {
        let w = world("jobs_cancel_reservation").await;
        let owner = w.owner().await;
        let row = w.create(&owner).await.unwrap();
        w.rig
            .svc
            .jobs
            .cancel(JobKind::Batch, row.job.as_str(), &owner)
            .await
            .unwrap();
        w.stub.script([Poll::Running]);
        w.pass().await;
        let cancelling = w.row(&row.job).await;
        assert_eq!(cancelling.state, AsyncJobState::Cancelling);
        assert_eq!(w.stub.cancels.load(Ordering::SeqCst), 1);
        let (state, _) = w.reservation(row.operation).await;
        assert_eq!(
            state.as_deref(),
            Some("held"),
            "cancelling releases nothing"
        );
        assert_eq!(w.op_state(row.operation).await, "async_pending");

        *locked(&w.stub.finalize) = Ok(completed_usage(200, 100));
        w.stub.script([Poll::Terminal(JobTerminal::Cancelled)]);
        w.due(&row.job).await;
        w.pass().await;
        assert_eq!(w.row(&row.job).await.state, AsyncJobState::Finished);
        let expected = priced(&w, 200, 100);
        let (state, amount) = w.reservation(row.operation).await;
        assert_eq!(state.as_deref(), Some("settled"));
        assert_eq!(
            amount,
            Some(expected),
            "the finished part is charged, the rest released"
        );
        assert_eq!(
            w.stub.cancels.load(Ordering::SeqCst),
            1,
            "the provider is asked once"
        );
        w.close().await;
    })
    .await;
}

#[tokio::test]
async fn a_cancel_the_provider_finds_already_over_goes_straight_to_finalizing() {
    bounded(async {
        let w = world("jobs_cancel_already_over").await;
        let owner = w.owner().await;
        let row = w.create(&owner).await.unwrap();
        w.rig
            .svc
            .jobs
            .cancel(JobKind::Batch, row.job.as_str(), &owner)
            .await
            .unwrap();
        *locked(&w.stub.cancel) = Ok(CancelAck::AlreadyTerminal);
        w.stub.script([Poll::Terminal(JobTerminal::Completed)]);
        w.pass().await;
        assert_eq!(w.row(&row.job).await.state, AsyncJobState::Finished);
        assert_eq!(w.op_state(row.operation).await, "settled");
        w.close().await;
    })
    .await;
}

#[tokio::test]
async fn deadline_marks_timed_out_and_operation_uncertain() {
    bounded(async {
        let w = world("jobs_deadline").await;
        let owner = w.owner().await;
        let row = w.create(&owner).await.unwrap();
        sqlx::query!(
            "UPDATE async_jobs SET deadline_at = now() - interval '1 minute' WHERE job_id = $1",
            row.job.as_str()
        )
        .execute(&w.rig.stack.fx.h.pool)
        .await
        .unwrap();
        w.due(&row.job).await;
        w.pass().await;
        let after = w.row(&row.job).await;
        assert_eq!(after.state, AsyncJobState::TimedOut);
        assert_eq!(w.op_state(row.operation).await, "uncertain");
        assert_eq!(
            after.last_error.as_deref(),
            Some("the job did not finish within its time limit")
        );
        let (state, _) = w.reservation(row.operation).await;
        assert_eq!(
            state.as_deref(),
            Some("held"),
            "uncertain keeps its reservation"
        );
        assert!(
            w.stub.seen_refs.lock().unwrap().is_empty(),
            "a job past its deadline is not polled first"
        );
        w.close().await;
    })
    .await;
}

#[tokio::test]
async fn timed_out_job_still_polled_every_6h_and_late_usage_settles_via_submit_evidence() {
    bounded(async {
        let w = world("jobs_late_usage").await;
        let owner = w.owner().await;
        let row = w.create(&owner).await.unwrap();
        sqlx::query!(
            "UPDATE async_jobs SET deadline_at = now() - interval '1 minute' WHERE job_id = $1",
            row.job.as_str()
        )
        .execute(&w.rig.stack.fx.h.pool)
        .await
        .unwrap();
        w.due(&row.job).await;
        w.pass().await;
        let timed_out = w.row(&row.job).await;
        assert_eq!(timed_out.state, AsyncJobState::TimedOut);
        let wait = timed_out.next_poll_at.unwrap().as_second() - w.now().as_second();
        assert!(
            (6 * 3600 - 60..=6 * 3600 + 60).contains(&wait),
            "the next poll is six hours away: {wait}"
        );
        w.due(&row.job).await;
        w.stub.script([Poll::Running]);
        w.pass().await;
        let still = w.row(&row.job).await;
        assert_eq!(still.state, AsyncJobState::TimedOut);
        let wait = still.next_poll_at.unwrap().as_second() - w.now().as_second();
        assert!((6 * 3600 - 60..=6 * 3600 + 60).contains(&wait), "{wait}");
        assert_eq!(w.op_state(row.operation).await, "uncertain");

        w.due(&row.job).await;
        w.stub.script([Poll::Terminal(JobTerminal::Completed)]);
        w.pass().await;
        assert_eq!(w.row(&row.job).await.state, AsyncJobState::Finished);
        assert_eq!(w.op_state(row.operation).await, "settled");
        assert_eq!(
            w.settled_amount(row.operation).await,
            Some(priced(&w, 1000, 500)),
            "the late usage is charged"
        );
        w.close().await;
    })
    .await;
}

/// Audit B3 (user rulings 39/42): a timed out job whose late result has an answered row with
/// unreadable usage (`JobCharge::Reserved`) settles at the bound it was admitted with through
/// the ledger's one settlement at the reservation, never at the readable partial sum.
#[tokio::test]
async fn late_usage_with_an_unreadable_row_settles_a_timed_out_job_at_its_admitted_bound() {
    bounded(async {
        let w = world("jobs_late_unreadable").await;
        let owner = w.owner().await;
        let row = w.create(&owner).await.unwrap();
        sqlx::query!(
            "UPDATE async_jobs SET deadline_at = now() - interval '1 minute' WHERE job_id = $1",
            row.job.as_str()
        )
        .execute(&w.rig.stack.fx.h.pool)
        .await
        .unwrap();
        w.due(&row.job).await;
        w.pass().await;
        assert_eq!(w.row(&row.job).await.state, AsyncJobState::TimedOut);
        assert_eq!(w.op_state(row.operation).await, "uncertain");
        let admitted = sqlx::query_scalar!(
            "SELECT upper_bound FROM billing_operations WHERE id = $1",
            litellm_infra_postgres::ids::to_uuid(row.operation.ulid())
        )
        .fetch_one(&w.rig.stack.fx.h.pool)
        .await
        .unwrap();
        let readable = priced(&w, 10, 10);
        assert!(
            readable < admitted,
            "the readable rows settle below the bound"
        );

        let mut finalized = completed_usage(10, 10);
        finalized.charge = Some(litellm_app::jobs::async_jobs::JobCharge::Reserved);
        *locked(&w.stub.finalize) = Ok(finalized);
        w.due(&row.job).await;
        w.stub.script([Poll::Terminal(JobTerminal::Completed)]);
        w.pass().await;
        assert_eq!(w.row(&row.job).await.state, AsyncJobState::Finished);
        assert_eq!(w.op_state(row.operation).await, "settled");
        assert_eq!(
            w.settled_amount(row.operation).await,
            Some(admitted),
            "the late result settles at the reservation"
        );
        let bill_line = sqlx::query!(
            r#"SELECT price_missing, evidence ->> 'settled_by' AS settled_by,
                      evidence -> 'reported' ->> 'source' AS source
                 FROM spend_events WHERE operation_id = $1 AND kind = 'usage'"#,
            litellm_infra_postgres::ids::to_uuid(row.operation.ulid())
        )
        .fetch_one(&w.rig.stack.fx.h.pool)
        .await
        .unwrap();
        assert_eq!(
            (bill_line.price_missing, bill_line.settled_by.as_deref()),
            (false, Some("unreadable_usage_reserved"))
        );
        w.close().await;
    })
    .await;
}

#[tokio::test]
async fn provider_not_found_marks_lost_and_uncertain() {
    bounded(async {
        let w = world("jobs_lost").await;
        let owner = w.owner().await;
        let row = w.create(&owner).await.unwrap();
        w.stub.script([Poll::NotFound]);
        w.due(&row.job).await;
        w.pass().await;
        let after = w.row(&row.job).await;
        assert_eq!(after.state, AsyncJobState::Lost);
        assert_eq!(after.next_poll_at, None, "a lost job is not polled again");
        assert_eq!(w.op_state(row.operation).await, "uncertain");
        assert_eq!(w.metrics.counts().get(&("batch", "not_found")), Some(&1));
        w.close().await;
    })
    .await;
}

#[tokio::test]
async fn credential_401_records_last_error_without_changing_billing_state() {
    bounded(async {
        let w = world("jobs_credential_refused").await;
        let owner = w.owner().await;
        let row = w.create(&owner).await.unwrap();
        w.stub.script([Poll::Fail(leaky(Some(401), true))]);
        w.due(&row.job).await;
        w.pass().await;
        let after = w.row(&row.job).await;
        assert_eq!(after.state, AsyncJobState::Running);
        assert_eq!(w.op_state(row.operation).await, "async_pending");
        let message = after.last_error.expect("the refusal is recorded");
        assert!(!message.is_empty() && !message.contains(LEAK), "{message}");
        assert!(after.next_poll_at.is_some(), "it is tried again");
        let (state, _) = w.reservation(row.operation).await;
        assert_eq!(state.as_deref(), Some("held"));
        assert_eq!(w.metrics.counts().get(&("batch", "error")), Some(&1));
        w.close().await;
    })
    .await;
}

#[tokio::test]
async fn derived_resources_register_in_finish_transaction() {
    bounded(async {
        let w = world("jobs_derived").await;
        let owner = w.owner().await;
        let row = w.create(&owner).await.unwrap();
        let mut finalized = completed_usage(10, 10);
        finalized.derived = vec![litellm_app::jobs::async_jobs::DerivedSpec {
            kind: "file",
            prefix: "file",
            provider_ref: litellm_ports::provider::ProviderResourceRef::new("file_OUTPUT_SECRET"),
            metadata: serde_json::json!({"purpose": "batch_output"}),
            bytes: Some(42),
        }];
        *locked(&w.stub.finalize) = Ok(finalized);
        w.stub.script([Poll::Terminal(JobTerminal::Completed)]);
        w.due(&row.job).await;
        w.pass().await;
        assert_eq!(w.row(&row.job).await.state, AsyncJobState::Finished);
        let children = w
            .rig
            .resources_repo
            .children(&row.job, None, 10)
            .await
            .unwrap();
        assert_eq!(children.len(), 1);
        let output = &children[0];
        assert_eq!(output.kind, "file");
        assert_eq!(
            output.owner, row.owner,
            "the job's owner owns what it produced"
        );
        assert_eq!(output.key, row.key);
        assert_eq!(output.state.name(), "active");
        assert_eq!(output.bytes, Some(42));
        let bindings = w.rig.resources_repo.bindings(&output.id).await.unwrap();
        assert_eq!(bindings.len(), 1);
        assert_eq!(bindings[0].deployment, w.deployment);
        assert!(
            !String::from_utf8_lossy(bindings[0].provider_ref.as_slice())
                .contains("file_OUTPUT_SECRET"),
            "the provider id is stored sealed"
        );
        w.close().await;
    })
    .await;
}

#[tokio::test]
async fn poll_metric_counts_each_poll_by_closed_outcome() {
    bounded(async {
        let w = world("jobs_poll_metric").await;
        let owner = w.owner().await;
        let running = w.create(&owner).await.unwrap();
        let failing = w.create(&owner).await.unwrap();
        let ending = w.create(&owner).await.unwrap();
        let lost = w.create(&owner).await.unwrap();
        for job in [&running, &failing, &ending, &lost] {
            w.due(&job.job).await;
        }
        w.stub.script([
            Poll::Running,
            Poll::Fail(leaky(Some(403), true)),
            Poll::Terminal(JobTerminal::Completed),
            Poll::NotFound,
        ]);
        w.pass().await;
        let counts: BTreeMap<_, _> = w.metrics.counts();
        let total: u64 = counts.values().sum();
        assert_eq!(total, 4, "one count per poll: {counts:?}");
        for outcome in [
            PollOutcome::Running,
            PollOutcome::Terminal,
            PollOutcome::NotFound,
            PollOutcome::Error,
        ] {
            assert_eq!(
                counts.get(&("batch", outcome.label())),
                Some(&1),
                "{outcome:?}: {counts:?}"
            );
        }
        assert!(
            counts.keys().all(|(kind, outcome)| *kind == "batch"
                && ["running", "terminal", "not_found", "error"].contains(outcome)),
            "labels come from a closed set: {counts:?}"
        );
        // Only the job whose end settled reports a duration
        // (`litellm_managed_batch_duration_seconds`, design 8.19.7).
        let finished = w.metrics.finished();
        assert_eq!(finished.len(), 1, "{finished:?}");
        assert_eq!(finished[0].0, "batch");
        w.close().await;
    })
    .await;
}

#[tokio::test]
async fn slow_poller_cannot_overwrite_a_newer_claim() {
    bounded(async {
        let w = Arc::new(world("jobs_slow_poller").await);
        let owner = w.owner().await;
        let row = w.create(&owner).await.unwrap();
        w.due(&row.job).await;
        let hold = Arc::new(tokio::sync::Notify::new());
        *locked(&w.stub.hold_poll) = Some(Arc::clone(&hold));
        w.stub.script([Poll::Terminal(JobTerminal::Failed), Poll::Terminal(JobTerminal::Completed)]);
        let slow = {
            let w = Arc::clone(&w);
            tokio::spawn(async move { w.pass().await })
        };
        loop {
            if w.stub.seen_refs.lock().unwrap().len() == 1 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        sqlx::query!(
            "UPDATE async_jobs SET poll_lease_until = now() - interval '1 second' WHERE job_id = $1",
            row.job.as_str()
        )
        .execute(&w.rig.stack.fx.h.pool)
        .await
        .unwrap();
        w.due(&row.job).await;
        w.pass().await;
        let newer = w.row(&row.job).await;
        assert_eq!(newer.state, AsyncJobState::Finished, "the newer holder finished the job");
        assert_eq!(newer.poll_generation, 2);
        let settled = w.settled_amount(row.operation).await;

        hold.notify_one();
        slow.await.unwrap();
        let after = w.row(&row.job).await;
        assert_eq!(after.state, AsyncJobState::Finished);
        assert_eq!(after.provider_status, newer.provider_status);
        assert_eq!(after.poll_generation, 2);
        assert_eq!(
            w.settled_amount(row.operation).await,
            settled,
            "the late result of the first holder settled nothing"
        );
        assert_eq!(w.op_state(row.operation).await, "settled");
        Arc::try_unwrap(w).ok().expect("the world is released").close().await;
    })
    .await;
}

/// A job admitted at `priced_at`, polled to completion on a world whose provider carries `margin`
/// over `window`; what its settlement came to.
async fn settled_with_margin(
    case: &str,
    window: (jiff::Timestamp, Option<jiff::Timestamp>),
    priced_at: jiff::Timestamp,
) -> (rust_decimal::Decimal, rust_decimal::Decimal) {
    let w = world(case).await;
    w.rig
        .publish_price_content(price_content(Some((STUB_RESPONSES, "1", window)), None))
        .await;
    let owner = w.owner().await;
    let row = w
        .create_with(
            &owner,
            JobAdmission {
                priced_at,
                ..w.admission("5")
            },
        )
        .await
        .unwrap();
    assert_eq!(
        w.row(&row.job).await.priced_at,
        Some(priced_at),
        "the pricing instant is read back from the operation"
    );
    w.stub.script([Poll::Terminal(JobTerminal::Completed)]);
    w.due(&row.job).await;
    w.pass().await;
    assert_eq!(w.op_state(row.operation).await, "settled");
    let settled = w.settled_amount(row.operation).await.unwrap();
    let plain = priced(&w, 1000, 500);
    w.close().await;
    (settled, plain)
}

#[tokio::test]
async fn a_polled_job_settles_under_the_margin_in_force_at_its_recorded_instant() {
    bounded(async {
        // The margin ended before the poll; the job was priced while it was in force.
        let window = (offset_from_now(3 * 3600), Some(offset_from_now(3600)));
        let (settled, plain) =
            settled_with_margin("jobs_margin_recorded", window, offset_from_now(7200)).await;
        assert!(plain > rust_decimal::Decimal::ZERO);
        assert_eq!(settled, plain * rust_decimal::Decimal::TWO);
    })
    .await;
}

#[tokio::test]
async fn a_margin_that_starts_after_a_job_was_priced_does_not_price_its_settlement() {
    bounded(async {
        // The margin is in force when the job is polled; the job was priced before it started.
        let window = (offset_from_now(3600), None);
        let (settled, plain) =
            settled_with_margin("jobs_margin_after_pricing", window, offset_from_now(7200)).await;
        assert_eq!(settled, plain);
    })
    .await;
}

/// A rolling release ends the instance that was polling a job (design 13, 8.18.6.3): its poll never
/// returns, its claim lapses, another instance takes the job over, finishes it and settles it once,
/// and nothing is left uncertain.
#[tokio::test]
async fn a_job_whose_instance_ended_mid_poll_is_finished_by_another_instance() {
    bounded(async {
        let w = Arc::new(world("jobs_instance_ended").await);
        let owner = w.owner().await;
        let row = w.create(&owner).await.unwrap();
        w.due(&row.job).await;
        let hold = Arc::new(tokio::sync::Notify::new());
        *locked(&w.stub.hold_poll) = Some(Arc::clone(&hold));
        w.stub.script([Poll::Terminal(JobTerminal::Completed)]);
        let ended = {
            let w = Arc::clone(&w);
            tokio::spawn(async move { w.pass().await })
        };
        loop {
            if w.stub.seen_refs.lock().unwrap().len() == 1 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        // The instance goes away with its poll in flight: nothing it held is ever released.
        ended.abort();
        *locked(&w.stub.hold_poll) = None;
        sqlx::query!(
            "UPDATE async_jobs SET poll_lease_until = now() - interval '1 second' WHERE job_id = $1",
            row.job.as_str()
        )
        .execute(&w.rig.stack.fx.h.pool)
        .await
        .unwrap();
        w.due(&row.job).await;
        w.pass().await;
        let after = w.row(&row.job).await;
        assert_eq!(after.state, AsyncJobState::Finished, "the other instance finished the job");
        assert_eq!(after.poll_generation, 2);
        assert_eq!(w.op_state(row.operation).await, "settled");
        let uncertain = sqlx::query_scalar!(
            r#"SELECT count(*) AS "n!" FROM billing_operations WHERE state = 'uncertain'"#
        )
        .fetch_one(&w.rig.stack.fx.h.pool)
        .await
        .unwrap();
        assert_eq!(uncertain, 0);
        Arc::try_unwrap(w).ok().expect("the world is released").close().await;
    })
    .await;
}

#[tokio::test]
async fn every_provider_call_of_a_poll_runs_within_the_request_that_submitted_the_job() {
    bounded(async {
        let w = world("jobs_poll_request_scope").await;
        let owner = w.owner().await;
        let row = w.create(&owner).await.unwrap();
        let other = w.create(&owner).await.unwrap();
        let submits: Vec<_> = locked(&w.stub.scopes).clone();
        let [("submit", Some(first)), ("submit", Some(second))] = submits.as_slice() else {
            panic!("both submits run within their requests: {submits:?}");
        };
        assert_ne!(first, second);
        locked(&w.stub.scopes).clear();
        w.rig
            .svc
            .jobs
            .cancel(JobKind::Batch, row.job.as_str(), &owner)
            .await
            .unwrap();
        w.stub.script([Poll::Terminal(JobTerminal::Cancelled)]);
        w.due(&row.job).await;
        w.pass().await;
        assert_eq!(w.row(&row.job).await.state, AsyncJobState::Finished);
        assert_eq!(
            locked(&w.stub.scopes).clone(),
            vec![
                ("cancel", Some(*first)),
                ("poll", Some(*first)),
                ("finalize", Some(*first)),
            ]
        );

        locked(&w.stub.scopes).clear();
        w.stub.script([Poll::Running]);
        w.due(&other.job).await;
        w.pass().await;
        assert_eq!(
            locked(&w.stub.scopes).clone(),
            vec![("poll", Some(*second))]
        );
        w.close().await;
    })
    .await;
}
