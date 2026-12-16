//! Recovery losing a race (§8.7, D8): an operation another instance moved after this pass
//! claimed it is left alone at DEBUG, and the pass still counts as clean.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use futures_util::future::BoxFuture;
use litellm_app::billing::{ExpiredOpHook, RecoveryHookError};
use litellm_app::ops::PgHealthFeed;
use litellm_domain::ids::{InstanceId, OperationId};
use litellm_domain::limits::ScopeKind;
use litellm_infra_postgres::billing::PgBillingRepo;
use litellm_ports::billing::{BillingRepo, ExpireOutcome, ExpiredOp};
use litellm_ports::telemetry::LoopName;
use ulid::Ulid;

use super::recovery::{Recovery, repo_with, wait_state};
use crate::infra_postgres::billing::{Ledger, monthly};
use crate::support::{bounded, capture_logs, logged_times};

/// On the first expiry it sees, expires every other operation it holds as `rival`, before the
/// loop reaches them.
struct RivalExpiry {
    repo: PgBillingRepo,
    rival: InstanceId,
    pending: Mutex<Vec<(OperationId, u64)>>,
}

impl ExpiredOpHook for RivalExpiry {
    fn on_expired<'a>(
        &'a self,
        op: &'a ExpiredOp,
        _outcome: ExpireOutcome,
    ) -> BoxFuture<'a, Result<(), RecoveryHookError>> {
        Box::pin(async move {
            let others = {
                let mut pending = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
                pending.retain(|(id, _)| *id != op.id);
                std::mem::take(&mut *pending)
            };
            for (id, generation) in others {
                self.repo
                    .expire(id, generation, self.rival)
                    .await
                    .map_err(|error| RecoveryHookError(error.to_string()))?;
            }
            Ok(())
        })
    }
}

#[tokio::test]
async fn an_operation_another_instance_moved_first_is_a_lost_race_not_a_failure() {
    bounded(async {
        let l = Ledger::open("app_recovery_lost_race", 2).await;
        let repo = repo_with(&l, Duration::from_millis(1));
        let deployment = l.deployment().await;
        let mut dispatched = Vec::new();
        for _ in 0..2 {
            let mut batch = l.batch(vec![l.budget(ScopeKind::Team, monthly("10.00"))], "0.20");
            batch.ops[0].deployment = Some(deployment);
            let op = repo.admit(batch).await.unwrap().ops[0].id;
            let lease = repo
                .dispatch(&[op], InstanceId::new(Ulid::new()), &[])
                .await
                .unwrap()
                .lease;
            dispatched.push((op, lease.generation));
        }
        let hook = Arc::new(RivalExpiry {
            repo: repo.clone(),
            rival: InstanceId::new(Ulid::new()),
            pending: Mutex::new(dispatched.clone()),
        });
        let (logs, _guard) = capture_logs();
        let (_feed, health) = PgHealthFeed::channel();
        let recovery = Recovery::start_with_hooks(
            repo,
            health,
            Duration::from_millis(1),
            100,
            Duration::from_millis(100),
            vec![hook as Arc<dyn ExpiredOpHook>],
        );
        for (op, _) in &dispatched {
            wait_state(&l, *op, "uncertain", Duration::from_secs(10)).await;
        }
        logged_times(&logs, "billing_recovery_lost_race", 1).await;
        let loops = Arc::clone(&recovery.loops);
        recovery.stop().await;
        let failures = loops
            .failures
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        assert!(
            !failures.contains(&LoopName::BillingRecovery),
            "a lost race is not a failed pass: {failures:?}"
        );
        l.close().await;
    })
    .await;
}
