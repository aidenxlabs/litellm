//! The replays of a shadow evaluation when a call or the run store does not cooperate (design
//! §8.24.7): a runner built before its calls are bound, an arm that answers nothing, a replay or a
//! judgement that is cancelled or fails, and a run store that cannot be read or written.

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use futures_util::future::BoxFuture;
use litellm_app::admission::JobBudget;
use litellm_app::auth::Principal;
use litellm_app::plugins::runtime::Late;
use litellm_app::router::smart::shadow_jobs::FunnelCounters;
use litellm_app::router::smart::shadow_runner::{
    Arm, RandomSwap, ReplayCalls, ReplayWork, ShadowRunner, SwapSource,
};
use litellm_app::subcall::{SubCallError, SubCallOpts, SubCallParent};
use litellm_domain::billing::UsageOrigin;
use litellm_domain::ids::{ApiKeyId, ModelGroupId, RequestId, ShadowEvalJobId};
use litellm_domain::money::Money;
use litellm_domain::smart_routing::shadow::StagedTurn;
use litellm_ports::jobs::LeaderLease;
use litellm_ports::shadow_evals::{
    ActiveLeg, AttemptOutcome, LegFunnel, NewAttempt, ShadowEvalRunRepo, ShadowEvalStoreError,
};
use litellm_protocol::chat;
use rust_decimal::Decimal;
use serde_json::json;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;
use ulid::Ulid;

use super::support::leg_of;
use crate::app::admission::e2e::Setup;
use crate::app::router::fixture::World;
use crate::app::subcall::{
    drained, opts, parent_of, request, reserved_bound_of_one_call, runner, stocked,
};
use crate::support::bounded;

/// How a scripted call ends.
enum Answer {
    Text(&'static str),
    Cancelled,
    Failed(&'static str),
}

/// Answers the replay and the judge calls from a script per origin; counts what was asked.
#[derive(Default)]
struct Calls {
    script: Mutex<BTreeMap<String, VecDeque<Answer>>>,
    asked: Mutex<Vec<UsageOrigin>>,
}

impl Calls {
    fn scripted(replay: Answer, judge: Option<Answer>) -> Arc<Calls> {
        let calls = Calls::default();
        {
            let mut script = calls.script.lock().unwrap_or_else(PoisonError::into_inner);
            script
                .entry(format!("{:?}", UsageOrigin::ShadowEval))
                .or_default()
                .push_back(replay);
            if let Some(judge) = judge {
                script
                    .entry(format!("{:?}", UsageOrigin::Judge))
                    .or_default()
                    .push_back(judge);
            }
        }
        Arc::new(calls)
    }

    fn asked(&self) -> Vec<UsageOrigin> {
        self.asked
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

fn completion(text: &str) -> chat::Response {
    serde_json::from_value(json!({
        "id": "chatcmpl-1",
        "object": "chat.completion",
        "created": 0,
        "model": "served-by-upstream",
        "choices": [{
            "index": 0,
            "message": {"role": "assistant", "content": text},
            "finish_reason": "stop"
        }],
        "usage": {"prompt_tokens": 1, "completion_tokens": 1, "total_tokens": 2}
    }))
    .unwrap()
}

impl ReplayCalls for Calls {
    fn complete<'a>(
        &'a self,
        parent: &'a SubCallParent,
        _: chat::Request,
        _: SubCallOpts,
        _: JobBudget,
    ) -> BoxFuture<'a, Result<(chat::Response, Option<Money>), SubCallError>> {
        Box::pin(async move {
            self.asked
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(parent.origin);
            let answer = self
                .script
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .get_mut(&format!("{:?}", parent.origin))
                .and_then(VecDeque::pop_front)
                .unwrap();
            match answer {
                Answer::Text(text) => Ok((completion(text), Some(Money::new(Decimal::new(2, 2))))),
                Answer::Cancelled => Err(SubCallError::Cancelled),
                Answer::Failed(reason) => Err(SubCallError::Internal(reason)),
            }
        })
    }
}

/// The attempts a run store keeps; its reads and writes can be made to fail.
#[derive(Default)]
struct Attempts {
    recorded: Mutex<Vec<NewAttempt>>,
    read_fails: bool,
    write_fails: bool,
}

impl Attempts {
    fn recorded(&self) -> Vec<NewAttempt> {
        self.recorded
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

impl ShadowEvalRunRepo for Attempts {
    async fn active_legs(&self) -> Result<Vec<ActiveLeg>, ShadowEvalStoreError> {
        Ok(Vec::new())
    }

    async fn attempt_recorded(
        &self,
        _: ShadowEvalJobId,
        _: Ulid,
        _: ModelGroupId,
    ) -> Result<bool, ShadowEvalStoreError> {
        if self.read_fails {
            return Err(ShadowEvalStoreError::Db("down".to_owned()));
        }
        Ok(false)
    }

    async fn record_attempt(&self, attempt: &NewAttempt) -> Result<bool, ShadowEvalStoreError> {
        if self.write_fails {
            return Err(ShadowEvalStoreError::Db("down".to_owned()));
        }
        self.recorded
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(attempt.clone());
        Ok(true)
    }

    async fn add_funnel(
        &self,
        _: &[(ShadowEvalJobId, LegFunnel)],
    ) -> Result<(), ShadowEvalStoreError> {
        Ok(())
    }

    async fn key_allowed_models(
        &self,
        _: ApiKeyId,
    ) -> Result<Option<Vec<String>>, ShadowEvalStoreError> {
        Ok(None)
    }

    async fn close_due(
        &self,
        _: &LeaderLease,
    ) -> Result<Vec<ShadowEvalJobId>, ShadowEvalStoreError> {
        Ok(Vec::new())
    }
}

fn work(principal: &Arc<Principal>) -> ReplayWork {
    let leg = leg_of(principal.team);
    let arm = Arm {
        router: leg.routers[0],
        model: "candidate".to_owned(),
    };
    ReplayWork {
        leg,
        request: RequestId::from_ulid(Ulid::new()),
        principal: Arc::clone(principal),
        staged: StagedTurn {
            chat: json!({"model": "gpt", "messages": [{"role": "user", "content": "hi"}]}),
            real_reply: "real answer".to_owned(),
            requested_model: "gpt".to_owned(),
            router: None,
            served_model: "gpt-served".to_owned(),
            tier: None,
            classifier_cost: None,
        },
        real_cost: Decimal::new(3, 2),
        real_cache_hit: false,
        arms: vec![arm],
    }
}

/// Replays one sampled request to its end.
async fn replay<C: ReplayCalls + 'static>(calls: Arc<C>, attempts: Arc<Attempts>) {
    let tracker = TaskTracker::new();
    let runner = ShadowRunner::new(
        (calls, attempts, Arc::new(FunnelCounters::default())),
        (
            Arc::new(RandomSwap) as Arc<dyn SwapSource>,
            CancellationToken::new(),
            tracker.clone(),
        ),
        (1, Duration::from_secs(5)),
    );
    runner.submit(work(&Arc::new(World::new().principal())));
    tracker.close();
    tracker.wait().await;
}

#[tokio::test]
async fn a_runner_whose_calls_are_not_bound_yet_records_a_failed_arm() {
    bounded(async {
        let attempts = Arc::new(Attempts::default());

        replay(
            Arc::new(Late::<dyn ReplayCalls>::default()),
            Arc::clone(&attempts),
        )
        .await;

        let recorded = attempts.recorded();
        assert_eq!(recorded.len(), 1);
        assert_eq!(recorded[0].outcome, AttemptOutcome::Error);
        assert_eq!(recorded[0].error.as_deref(), Some("not_ready"));
    })
    .await;
}

#[tokio::test]
async fn an_arm_that_answers_nothing_through_bound_calls_is_a_failed_arm() {
    bounded(async {
        let attempts = Arc::new(Attempts::default());
        let calls = Calls::scripted(Answer::Text(""), None);
        let late = Late::<dyn ReplayCalls>::default();
        late.bind(Arc::clone(&calls) as Arc<dyn ReplayCalls>);

        replay(Arc::new(late), Arc::clone(&attempts)).await;

        let recorded = attempts.recorded();
        assert_eq!(
            recorded[0].error.as_deref(),
            Some("shadow router returned an empty response")
        );
        assert_eq!(
            calls.asked(),
            vec![UsageOrigin::ShadowEval],
            "no judge is asked"
        );
    })
    .await;
}

#[tokio::test]
async fn a_cancelled_replay_or_judgement_records_nothing() {
    bounded(async {
        for (replay_answer, judge) in [
            (Answer::Cancelled, None),
            (Answer::Text("arm answer"), Some(Answer::Cancelled)),
        ] {
            let attempts = Arc::new(Attempts::default());

            replay(Calls::scripted(replay_answer, judge), Arc::clone(&attempts)).await;

            assert!(attempts.recorded().is_empty());
        }
    })
    .await;
}

#[tokio::test]
async fn a_failed_judgement_records_the_arms_cost_and_the_judges_failure() {
    bounded(async {
        let attempts = Arc::new(Attempts::default());

        replay(
            Calls::scripted(
                Answer::Text("arm answer"),
                Some(Answer::Failed("judge_down")),
            ),
            Arc::clone(&attempts),
        )
        .await;

        let recorded = attempts.recorded();
        assert_eq!(recorded[0].outcome, AttemptOutcome::Error);
        assert_eq!(recorded[0].error.as_deref(), Some("judge_down"));
        assert_eq!(recorded[0].shadow_cost, Decimal::new(2, 2));
        assert_eq!(
            recorded[0].shadow_model.as_deref(),
            Some("served-by-upstream")
        );
    })
    .await;
}

#[tokio::test]
async fn a_run_store_that_cannot_be_read_skips_the_arm_and_one_that_cannot_be_written_loses_it() {
    bounded(async {
        let unreadable = Arc::new(Attempts {
            read_fails: true,
            ..Attempts::default()
        });
        let unwritable = Arc::new(Attempts {
            write_fails: true,
            ..Attempts::default()
        });
        let skipped = Calls::scripted(Answer::Text("arm answer"), None);
        let lost = Calls::scripted(Answer::Failed("upstream_error"), None);

        replay(Arc::clone(&skipped), Arc::clone(&unreadable)).await;
        replay(Arc::clone(&lost), Arc::clone(&unwritable)).await;

        assert!(
            skipped.asked().is_empty(),
            "an unreadable store is no permission to replay"
        );
        assert_eq!(lost.asked(), vec![UsageOrigin::ShadowEval]);
        assert!(unwritable.recorded().is_empty());
    })
    .await;
}

#[tokio::test]
async fn the_sub_call_runner_replays_through_the_pipeline_under_the_legs_budget_and_prices_it() {
    bounded(async {
        let rig = stocked("shadow_runner_replay_calls", Setup::default()).await;
        let parent = parent_of(&rig, UsageOrigin::ShadowEval).await;
        let budget = JobBudget {
            leg: ShadowEvalJobId::new(Ulid::new()),
            hard_limit: Money::new(Decimal::from(1_000_000)),
        };

        let replays = runner(&rig);

        let (reply, cost) = replays
            .complete(&parent, request("chat"), opts(), budget)
            .await
            .unwrap();

        assert!(!reply.choices.is_empty());
        assert!(
            cost.is_some(),
            "the ledger reports what it booked for the replay"
        );
        drained(&rig).await;
        rig.close().await;
    })
    .await;
}

/// Design §8.24.7: a leg's `max_budget` is the hard limit of its `budget_accounts` row (scope
/// `shadow_eval_job`), reserved atomically by every replay and judge call before it runs. Replays
/// running at once through the real pipeline never take the account past its limit; a call the
/// account refuses is withheld, never run and settled afterwards.
#[tokio::test]
async fn job_budget_is_a_hard_account_and_is_never_exceeded_under_concurrent_replays() {
    bounded(async {
        let rig = stocked("shadow_runner_job_budget_concurrent", Setup::default()).await;
        let parent = parent_of(&rig, UsageOrigin::ShadowEval).await;
        let calls = Arc::new(runner(&rig));
        let bound = reserved_bound_of_one_call(&rig, &calls, &parent).await;
        let limit = bound * Decimal::from(2) + bound / Decimal::from(2);
        let mut leg = leg_of(parent.principal.team);
        leg.max_budget = limit;
        leg.judge_model = "chat".to_owned();
        let request = parent.request_id.unwrap();
        let attempts = Arc::new(Attempts::default());
        let tracker = TaskTracker::new();
        let shadow = ShadowRunner::new(
            (
                Arc::clone(&calls),
                Arc::clone(&attempts),
                Arc::new(FunnelCounters::default()),
            ),
            (
                Arc::new(RandomSwap) as Arc<dyn SwapSource>,
                CancellationToken::new(),
                tracker.clone(),
            ),
            (16, Duration::from_secs(30)),
        );

        let replays = 12;
        for _ in 0..replays {
            let mut sampled = work(&parent.principal);
            sampled.leg = leg.clone();
            sampled.request = request;
            sampled.staged.chat =
                json!({"model": "chat", "messages": [{"role": "user", "content": "hi"}]});
            sampled.arms = vec![Arm {
                router: leg.routers[0],
                model: "chat".to_owned(),
            }];
            shadow.submit(sampled);
        }
        tracker.close();
        tracker.wait().await;
        drained(&rig).await;

        let account = sqlx::query!(
            r#"SELECT hard_limit AS "hard_limit!", settled, reserved
               FROM budget_accounts WHERE scope_kind = 'shadow_eval_job' AND scope_id = $1"#,
            leg.id.to_string()
        )
        .fetch_one(rig.pg())
        .await
        .unwrap();
        assert_eq!(
            account.hard_limit, limit,
            "the leg's max_budget is the account's hard limit"
        );
        assert!(
            account.settled + account.reserved <= limit,
            "{replays} concurrent replays took the account past its limit: {account:?}"
        );
        let recorded = attempts.recorded();
        assert!(recorded.len() <= replays, "{recorded:?}");
        let booked: Decimal = recorded
            .iter()
            .map(|attempt| attempt.shadow_cost + attempt.judge_cost)
            .sum();
        assert!(
            booked <= account.settled,
            "the recorded attempts cost what the account settled at most: {booked} vs {account:?}"
        );
        rig.close().await;
    })
    .await;
}
