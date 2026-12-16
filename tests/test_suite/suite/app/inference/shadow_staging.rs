//! What the call pipeline hands to the shadow evaluation (design §8.24.7), through the real
//! pipeline: the request and the real reply of a call of a shadowed target, staged after the
//! response is decided, never for a call the gateway makes itself, never for a call no leg
//! targets, and never able to fail the call. The sealed Redis form of the stage is covered in
//! `app::router::shadow_eval_runtime` and `infra_redis::shadow_stage`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use futures_util::future::BoxFuture;
use litellm_app::auth::Principal;
use litellm_app::router::smart::shadow_stage::{ShadowStaging, ShadowTurn};
use litellm_domain::billing::UsageOrigin;
use litellm_domain::smart_routing::shadow::Staged;
use litellm_test_suite::wait;
use serde_json::json;

use super::attached::call;
use super::rig::chat as chat_body;
use crate::app::admission::e2e::Setup;
use crate::app::subcall::{drained, parent_of, runner, stocked};
use crate::support::bounded;

#[derive(Default)]
struct Recording {
    declines: AtomicBool,
    turns: Mutex<Vec<ShadowTurn>>,
}

impl Recording {
    fn count(&self) -> usize {
        self.turns
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
    }
}

impl ShadowStaging for Recording {
    fn wants(&self, _: &Principal) -> bool {
        !self.declines.load(Ordering::SeqCst)
    }

    fn stage<'a>(&'a self, turn: ShadowTurn) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            self.turns
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(turn);
        })
    }
}

/// Waits for the task a finished call hands its staging to.
async fn until(what: &str, mut done: impl FnMut() -> bool) {
    for _ in 0..200 {
        if done() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("{what}");
}

#[tokio::test]
async fn a_chat_call_of_a_shadowed_target_stages_its_request_and_its_real_reply() {
    bounded(async {
        let rig = stocked("inf_shadow_stages_chat", Setup::default()).await;
        let staging = Arc::new(Recording::default());
        rig.shadow
            .set(Arc::clone(&staging) as Arc<dyn ShadowStaging>);

        let (request, outcome) = call(&rig, chat_body("chat")).await;
        outcome.unwrap();

        until("the call is staged", || staging.count() == 1).await;
        {
            let turns = staging.turns.lock().unwrap();
            assert_eq!(turns[0].request_id, request);
            let Staged::Turn(turn) = &turns[0].staged else {
                panic!("a turn was expected: {:?}", turns[0].staged);
            };
            assert_eq!(turn.chat["model"], "chat");
            assert_eq!(turn.requested_model, "chat");
            assert_eq!(turn.served_model, "chat");
            assert_eq!(turn.router, None, "no router routed it");
            assert!(!turn.real_reply.is_empty());
        }
        rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn a_streamed_call_is_staged_as_unjudgeable() {
    bounded(async {
        let rig = stocked("inf_shadow_stages_stream", Setup::default()).await;
        let staging = Arc::new(Recording::default());
        rig.shadow
            .set(Arc::clone(&staging) as Arc<dyn ShadowStaging>);
        let mut body = chat_body("chat");
        body["stream"] = json!(true);

        let (_, outcome) = call(&rig, body).await;
        outcome.unwrap();

        until("the call is staged", || staging.count() == 1).await;
        assert_eq!(staging.turns.lock().unwrap()[0].staged, Staged::Unjudgeable);
        rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn a_call_no_leg_targets_is_not_staged() {
    bounded(async {
        let rig = stocked("inf_shadow_not_wanted", Setup::default()).await;
        let staging = Arc::new(Recording::default());
        staging.declines.store(true, Ordering::SeqCst);
        rig.shadow
            .set(Arc::clone(&staging) as Arc<dyn ShadowStaging>);

        let (_, outcome) = call(&rig, chat_body("chat")).await;
        outcome.unwrap();
        wait::holds_for(
            "nothing staged for a call no leg targets",
            Duration::from_millis(200),
            || std::future::ready(staging.count() == 0),
        )
        .await;

        assert_eq!(staging.count(), 0);
        rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn a_sub_call_the_gateway_makes_is_never_staged() {
    bounded(async {
        let rig = stocked("inf_shadow_skips_subcall", Setup::default()).await;
        let parent = parent_of(&rig, UsageOrigin::ShadowEval).await;
        let staging = Arc::new(Recording::default());
        rig.shadow
            .set(Arc::clone(&staging) as Arc<dyn ShadowStaging>);

        runner(&rig)
            .chat_completion(
                &parent,
                crate::app::subcall::request("chat"),
                litellm_app::subcall::SubCallOpts {
                    timeout: Duration::from_secs(30),
                    shape: litellm_app::subcall::SubCallShape::Independent,
                },
            )
            .await
            .unwrap();
        wait::holds_for(
            "nothing staged for a gateway sub-call",
            Duration::from_millis(200),
            || std::future::ready(staging.count() == 0),
        )
        .await;

        assert_eq!(staging.count(), 0, "a replay is never replayed");
        rig.close().await;
    })
    .await;
}

/// Design §8.24.7 (OD-10): the replay body travels only in the sealed stage. The usage event the
/// outbox carries for the same call, and the event log it is delivered into, never hold the
/// request body.
#[tokio::test]
async fn outbox_events_never_carry_the_request_body() {
    bounded(async {
        const MARKER: &str = "zq7-shadow-request-body-marker";
        let rig = stocked("inf_shadow_outbox_has_no_body", Setup::default()).await;
        let staging = Arc::new(Recording::default());
        rig.shadow
            .set(Arc::clone(&staging) as Arc<dyn ShadowStaging>);
        let mut body = chat_body("chat");
        body["messages"] = json!([{"role": "user", "content": format!("{MARKER} please answer")}]);

        let (_, outcome) = call(&rig, body).await;
        outcome.unwrap();

        until("the call is staged", || staging.count() == 1).await;
        drained(&rig).await;
        for _ in 0..200 {
            if rig.stack.outbox("usage").await >= 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert!(
            rig.stack.outbox("usage").await >= 1,
            "the call's usage event is in the outbox"
        );
        {
            let turns = staging.turns.lock().unwrap();
            let Staged::Turn(turn) = &turns[0].staged else {
                panic!("a turn was expected: {:?}", turns[0].staged);
            };
            assert!(
                turn.chat.to_string().contains(MARKER),
                "the stage holds the body: {}",
                turn.chat
            );
        }
        let pattern = format!("%{MARKER}%");
        let in_outbox = sqlx::query_scalar!(
            r#"SELECT count(*) AS "n!" FROM event_outbox o WHERE o::text LIKE $1"#,
            pattern
        )
        .fetch_one(rig.pg())
        .await
        .unwrap();
        let in_log = sqlx::query_scalar!(
            r#"SELECT count(*) AS "n!" FROM event_log o WHERE o::text LIKE $1"#,
            pattern
        )
        .fetch_one(rig.pg())
        .await
        .unwrap();
        assert_eq!(
            (in_outbox, in_log),
            (0, 0),
            "an outbox or event log row carries the request body"
        );
        rig.close().await;
    })
    .await;
}
