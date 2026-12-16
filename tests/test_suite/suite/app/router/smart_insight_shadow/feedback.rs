//! What the adaptive feedback does with a finished call when something around it is missing or
//! failing (design §8.24.4), driven through the feedback hook with hand-built turns: no profile, a
//! refused call that signals nothing, a snapshot the store does not take, a context that opens to
//! nothing readable, a retention, sealer or context store that fails, and the session a call
//! without a session id is filed under.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use futures_util::future::BoxFuture;
use litellm_app::auth::Principal;
use litellm_app::router::smart::adaptive::AdaptiveAccumulator;
use litellm_app::router::smart::feedback::{AdaptiveFeedback, MAX_CONTEXT_BYTES};
use litellm_app::router::smart::hook::{SmartFeedback, SmartTurn};
use litellm_domain::admission::models::ModelGroupKind;
use litellm_domain::cache::RetentionLimits;
use litellm_domain::ids::{
    ApiKeyId, ModelGroupId, OrgId, RequestId, RouterProfileId, TeamId, UserId,
};
use litellm_domain::smart_routing::decision::{Cause, RoutingDecision};
use litellm_domain::smart_routing::profile::RouterKind;
use litellm_ports::adaptive::{
    AdaptiveStore, AdaptiveStoreError, CellDelta, FlushReport, SessionTotals, SessionWrite,
    StoredCell,
};
use litellm_ports::blob::{ChunkSealer, SealFailure};
use litellm_ports::cache::{RetentionError, RetentionSource};
use litellm_ports::config::ModelGroupRow;
use litellm_ports::provider::Protocol;
use litellm_ports::smart_state::{AdaptiveSessions, SmartStateError};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use ulid::Ulid;

use crate::app::router::fixture::World;
use crate::support::bounded;

/// What the snapshot store answers a write.
#[derive(Clone, Copy)]
enum Answer {
    Written,
    UnknownModel,
    Down,
}

#[derive(Clone)]
struct Snapshots {
    answer: Answer,
    writes: Arc<Mutex<Vec<SessionWrite>>>,
}

impl Snapshots {
    fn answering(answer: Answer) -> Snapshots {
        Snapshots {
            answer,
            writes: Arc::new(Mutex::new(Vec::new())),
        }
    }

    fn writes(&self) -> Vec<SessionWrite> {
        self.writes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

impl AdaptiveStore for Snapshots {
    async fn flush_cells(&self, _: &[CellDelta]) -> Result<FlushReport, AdaptiveStoreError> {
        Ok(FlushReport::default())
    }

    async fn cells(&self, _: RouterProfileId) -> Result<Vec<StoredCell>, AdaptiveStoreError> {
        Ok(Vec::new())
    }

    async fn session_totals(
        &self,
        _: RouterProfileId,
    ) -> Result<Vec<SessionTotals>, AdaptiveStoreError> {
        Ok(Vec::new())
    }

    async fn record_session(&self, write: &SessionWrite) -> Result<bool, AdaptiveStoreError> {
        self.writes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(write.clone());
        match self.answer {
            Answer::Written => Ok(true),
            Answer::UnknownModel => Ok(false),
            Answer::Down => Err(AdaptiveStoreError::Db("down".to_owned())),
        }
    }
}

/// The remembered contexts by session; `set_fails` refuses every write.
#[derive(Default)]
struct Contexts {
    entries: Mutex<BTreeMap<String, Vec<u8>>>,
    set_fails: bool,
}

impl Contexts {
    fn sessions(&self) -> Vec<String> {
        self.entries
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .keys()
            .cloned()
            .collect()
    }

    fn stored(&self, session: &str) -> Option<Vec<u8>> {
        self.entries
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(session)
            .cloned()
    }
}

impl AdaptiveSessions for Contexts {
    fn get<'a>(
        &'a self,
        _: RouterProfileId,
        _: OrgId,
        session: &'a str,
    ) -> BoxFuture<'a, Result<Option<Vec<u8>>, SmartStateError>> {
        Box::pin(async move { Ok(self.stored(session)) })
    }

    fn set<'a>(
        &'a self,
        _: RouterProfileId,
        _: OrgId,
        session: &'a str,
        sealed: &'a [u8],
        _: Duration,
    ) -> BoxFuture<'a, Result<(), SmartStateError>> {
        Box::pin(async move {
            if self.set_fails {
                return Err(SmartStateError::Unavailable);
            }
            self.entries
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(session.to_owned(), sealed.to_vec());
            Ok(())
        })
    }
}

/// How the sealer behaves.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Sealing {
    /// Seals by prefixing the team; opens what it sealed.
    Faithful,
    /// Opens anything to bytes that are not a stored context.
    Garbling,
    /// Seals to more than a context may weigh.
    Oversized,
    /// Cannot seal.
    Failing,
}

struct Sealer(Sealing);

impl ChunkSealer for Sealer {
    fn seal<'a>(
        &'a self,
        team: TeamId,
        _: &'a [u8],
        plain: &'a [u8],
    ) -> BoxFuture<'a, Result<Vec<u8>, SealFailure>> {
        Box::pin(async move {
            match self.0 {
                Sealing::Failing => Err(SealFailure::Failed),
                Sealing::Oversized => Ok(vec![0; MAX_CONTEXT_BYTES + 1]),
                Sealing::Faithful | Sealing::Garbling => {
                    let mut sealed = format!("sealed|{team}|").into_bytes();
                    sealed.extend_from_slice(plain);
                    Ok(sealed)
                }
            }
        })
    }

    fn open<'a>(
        &'a self,
        team: TeamId,
        _: &'a [u8],
        sealed: &'a [u8],
    ) -> BoxFuture<'a, Result<Vec<u8>, SealFailure>> {
        Box::pin(async move {
            if self.0 == Sealing::Garbling {
                return Ok(b"not a context".to_vec());
            }
            sealed
                .strip_prefix(format!("sealed|{team}|").as_bytes())
                .map(<[u8]>::to_vec)
                .ok_or(SealFailure::Failed)
        })
    }
}

struct Retention(Option<RetentionLimits>);

impl RetentionSource for Retention {
    fn limits<'a>(
        &'a self,
        _: OrgId,
        _: TeamId,
    ) -> BoxFuture<'a, Result<RetentionLimits, RetentionError>> {
        Box::pin(async move { self.0.ok_or(RetentionError::Unavailable) })
    }
}

fn no_limits() -> Option<RetentionLimits> {
    Some(RetentionLimits {
        org: None,
        team: None,
    })
}

struct Hook {
    feedback: AdaptiveFeedback<Snapshots>,
    store: Snapshots,
    contexts: Arc<Contexts>,
}

fn hook(
    answer: Answer,
    contexts: Contexts,
    sealing: Sealing,
    limits: Option<RetentionLimits>,
) -> Hook {
    let store = Snapshots::answering(answer);
    let contexts = Arc::new(contexts);
    let feedback = AdaptiveFeedback::new(
        store.clone(),
        Arc::clone(&contexts) as Arc<dyn AdaptiveSessions>,
        Arc::new(Sealer(sealing)),
        Arc::new(Retention(limits)),
        Arc::new(AdaptiveAccumulator::default()),
    );
    Hook {
        feedback,
        store,
        contexts,
    }
}

fn adaptive_router(profile: Option<RouterProfileId>) -> ModelGroupRow {
    ModelGroupRow {
        id: ModelGroupId::new(Ulid::new()),
        owner_org: None,
        name: "auto".to_owned(),
        version: 1,
        aliases: Vec::new(),
        kind: ModelGroupKind::SmartRouter,
        router_profile_id: profile,
        routing_preferences: None,
        settings: None,
    }
}

fn principal(key: Option<ApiKeyId>, user: Option<UserId>) -> Arc<Principal> {
    Arc::new(Principal {
        key,
        user,
        ..World::new().principal()
    })
}

fn turn(principal: Arc<Principal>, body: Value, status: u16, session: Option<&str>) -> SmartTurn {
    let router = adaptive_router(Some(RouterProfileId::new(Ulid::new())));
    SmartTurn {
        principal,
        decision: RoutingDecision {
            router_group_id: router.id,
            router_type: RouterKind::Adaptive,
            profile_version: 1,
            cause: Cause::HeuristicScorer,
            tier: None,
            classifier_model: None,
            classifier_cost: None,
            classifier_failure: None,
            savings_baseline_model: None,
            savings_baseline_deployment_id: None,
        },
        router,
        served_group: "strong".to_owned(),
        session_id: session.map(str::to_owned),
        body,
        response: (status < 400)
            .then(|| json!({"choices": [{"message": {"role": "assistant", "content": "done"}}]})),
        status,
        request_id: RequestId::from_ulid(Ulid::new()),
        protocol: Protocol::Chat,
        started_at: jiff::Timestamp::now(),
        served_deployment: None,
        caller_parameters: None,
    }
}

fn chat(text: &str) -> Value {
    json!({"model": "auto", "messages": [{"role": "user", "content": text}]})
}

#[tokio::test]
async fn a_router_without_a_profile_or_a_refusal_that_signals_nothing_is_not_learned_from() {
    bounded(async {
        let hook = hook(
            Answer::Written,
            Contexts::default(),
            Sealing::Faithful,
            no_limits(),
        );
        let mut unprofiled = turn(principal(None, None), chat("hi"), 200, Some("s"));
        unprofiled.router = adaptive_router(None);

        hook.feedback.learn(unprofiled).await;
        hook.feedback
            .learn(turn(principal(None, None), chat("hi"), 400, Some("s")))
            .await;

        assert!(hook.store.writes().is_empty());
        assert!(hook.contexts.sessions().is_empty());
    })
    .await;
}

#[tokio::test]
async fn a_snapshot_the_store_does_not_take_or_cannot_write_leaves_the_call_unaffected() {
    bounded(async {
        for answer in [Answer::UnknownModel, Answer::Down] {
            let hook = hook(answer, Contexts::default(), Sealing::Faithful, no_limits());

            hook.feedback
                .learn(turn(principal(None, None), chat("hi"), 503, Some("s")))
                .await;

            let writes = hook.store.writes();
            assert_eq!(writes.len(), 1, "the exhausted model's snapshot is offered");
            assert_eq!(writes[0].terminal_status, Some(503));
            assert_eq!(writes[0].signals.exhaustion, 1);
        }
    })
    .await;
}

#[tokio::test]
async fn a_context_that_opens_to_something_unreadable_is_replaced() {
    bounded(async {
        let contexts = Contexts::default();
        contexts
            .entries
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert("s".to_owned(), b"planted".to_vec());
        let hook = hook(Answer::Written, contexts, Sealing::Garbling, no_limits());
        let caller = principal(None, None);
        let team = caller.team;

        hook.feedback
            .learn(turn(caller, chat("hi"), 200, Some("s")))
            .await;

        let stored = hook.contexts.stored("s").unwrap();
        assert!(stored.starts_with(format!("sealed|{team}|").as_bytes()));
        let context: Value =
            serde_json::from_slice(&stored[format!("sealed|{team}|").len()..]).unwrap();
        assert!(context.get("context").is_some(), "{context}");
    })
    .await;
}

#[tokio::test]
async fn no_context_is_kept_when_retention_sealing_or_the_context_store_fails() {
    bounded(async {
        let unreadable = hook(
            Answer::Written,
            Contexts::default(),
            Sealing::Faithful,
            None,
        );
        let unsealable = hook(
            Answer::Written,
            Contexts::default(),
            Sealing::Failing,
            no_limits(),
        );
        let oversized = hook(
            Answer::Written,
            Contexts::default(),
            Sealing::Oversized,
            no_limits(),
        );
        let refusing = hook(
            Answer::Written,
            Contexts {
                set_fails: true,
                ..Contexts::default()
            },
            Sealing::Faithful,
            no_limits(),
        );

        for hook in [&unreadable, &unsealable, &oversized, &refusing] {
            hook.feedback
                .learn(turn(principal(None, None), chat("hi"), 200, Some("s")))
                .await;
            assert!(hook.contexts.sessions().is_empty());
        }
    })
    .await;
}

fn digest(identity: &str, first: &str) -> String {
    hex::encode(Sha256::digest(format!("{identity}|{first}").as_bytes()))
}

#[tokio::test]
async fn a_call_without_a_session_id_is_filed_under_its_identity_and_first_message() {
    bounded(async {
        let key = ApiKeyId::new(Ulid::new());
        let user = UserId::new(Ulid::new());
        let message = json!({"role": "user", "content": "hi"});
        let cases = [
            (
                principal(Some(key), Some(user)),
                chat("hi"),
                digest(&format!("key:{key}"), &message.to_string()),
            ),
            (
                principal(None, Some(user)),
                json!({"model": "auto", "input": "plain text"}),
                digest(&format!("user:{user}"), "plain text"),
            ),
            (
                principal(None, None),
                json!({"model": "auto", "input": [{"role": "user", "content": "x"}]}),
                String::new(),
            ),
            (
                principal(None, None),
                json!({"model": "auto"}),
                String::new(),
            ),
        ];

        for (caller, body, expected) in cases {
            let team = caller.team;
            let expected = if expected.is_empty() {
                let first = body
                    .get("input")
                    .and_then(Value::as_array)
                    .and_then(|items| items.first())
                    .map(Value::to_string)
                    .unwrap_or_default();
                digest(&format!("team:{team}"), &first)
            } else {
                expected
            };
            let hook = hook(
                Answer::Written,
                Contexts::default(),
                Sealing::Faithful,
                no_limits(),
            );

            hook.feedback.learn(turn(caller, body, 200, Some(""))).await;

            assert_eq!(hook.contexts.sessions(), vec![expected]);
        }
    })
    .await;
}

#[tokio::test]
async fn a_previous_model_whose_follow_up_signals_nothing_gets_no_session_snapshot() {
    bounded(async {
        let hook = hook(
            Answer::Written,
            Contexts::default(),
            Sealing::Faithful,
            no_limits(),
        );
        let caller = principal(None, None);
        let mut first = turn(Arc::clone(&caller), chat("alpha bravo"), 200, Some("s"));
        first.served_group = "fast".to_owned();
        let router = first.router.clone();
        hook.feedback.learn(first).await;
        let follow_up = json!({"model": "auto", "messages": [
            {"role": "user", "content": "alpha bravo"},
            {"role": "assistant", "content": "done"},
            {"role": "user", "content": "kilo lima"},
            {"role": "assistant", "content": "done"},
            {"role": "user", "content": "charlie delta"},
        ]});
        let mut second = turn(caller, follow_up, 200, Some("s"));
        second.decision.router_group_id = router.id;
        second.router = router;

        hook.feedback.learn(second).await;

        let models: Vec<String> = hook
            .store
            .writes()
            .into_iter()
            .map(|write| write.model)
            .collect();
        assert_eq!(
            models,
            vec!["strong".to_owned()],
            "only the model that answered this turn is written; the previous one signalled nothing"
        );
    })
    .await;
}
