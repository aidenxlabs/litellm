//! Step 0 as the pipeline runs it (design §8.24.1): a session pin to a group the profile no longer
//! routes to is dropped and the request is placed afresh, a strategy that finds no usable target
//! is a forbidden target, and a finished call of a kind nothing learns from is let go.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use futures_util::future::BoxFuture;
use litellm_app::auth::Principal;
use litellm_app::config::Snapshot;
use litellm_app::router::smart::hook::{
    NoSmartRouting, SmartCtx, SmartError, SmartFailure, SmartRequest, SmartRouting, SmartRuntime,
    SmartStrategy, SmartTurn, StrategyDecision, serves,
};
use litellm_domain::ids::{ModelGroupId, OrgId, RequestId};
use litellm_domain::smart_routing::decision::{Cause, RoutingDecision};
use litellm_domain::smart_routing::profile::{RouterKind, RouterProfileConfig};
use litellm_ports::config::{ModelGroupRow, RouterProfileRow};
use litellm_ports::provider::Protocol;
use litellm_ports::smart_state::{AffinityEntry, SmartAffinity, SmartStateError};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use ulid::Ulid;

use crate::app::router::fixture::World;
use crate::support::bounded;

/// A strategy that routes every request to `answer` and names `candidates` as its groups.
struct Fixed {
    candidates: Vec<String>,
    answer: Result<&'static str, SmartError>,
}

impl SmartStrategy for Fixed {
    fn candidate_groups(&self, _profile: &RouterProfileRow) -> Vec<String> {
        self.candidates.clone()
    }

    fn route<'a>(
        &'a self,
        _cx: &'a SmartCtx<'a>,
    ) -> BoxFuture<'a, Result<StrategyDecision, SmartError>> {
        let answer = self
            .answer
            .map(|target| StrategyDecision::to(target, Cause::Bandit));
        Box::pin(async move { answer })
    }
}

/// Session pins that always name `pinned`, counting reads and writes.
struct PinnedTo {
    pinned: ModelGroupId,
    reads: AtomicUsize,
    writes: AtomicUsize,
}

impl SmartAffinity for PinnedTo {
    fn get<'a>(
        &'a self,
        _router: ModelGroupId,
        _org: OrgId,
        _session: &'a str,
        _ttl: Duration,
    ) -> BoxFuture<'a, Result<Option<AffinityEntry>, SmartStateError>> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        let entry = AffinityEntry {
            target: self.pinned,
            tier: None,
        };
        Box::pin(async move { Ok(Some(entry)) })
    }

    fn set<'a>(
        &'a self,
        _router: ModelGroupId,
        _org: OrgId,
        _session: &'a str,
        _entry: &'a AffinityEntry,
        _ttl: Duration,
    ) -> BoxFuture<'a, Result<(), SmartStateError>> {
        self.writes.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Ok(()) })
    }
}

/// The router group "auto" with a complexity profile that pins sessions, and the groups "a" and
/// "other" granted to the caller.
struct Scene {
    snapshot: Snapshot,
    principal: Arc<Principal>,
    router: ModelGroupRow,
    a: ModelGroupId,
    other: ModelGroupId,
    cancel: CancellationToken,
    body: Value,
}

async fn scene() -> Scene {
    let mut w = World::new();
    let a = w.group("a", Default::default());
    let other = w.group("other", Default::default());
    w.smart_router_group("auto", &[]);
    let principal = Arc::new(w.principal());
    let mut snapshot = (*w.publish().await.load()).clone();
    let router = snapshot
        .global
        .model_groups
        .iter()
        .find(|row| row.name == "auto")
        .cloned()
        .unwrap();
    let config = RouterProfileConfig::from_stored(
        RouterKind::Complexity,
        json!({
            "tiers": {"SIMPLE": "a"},
            "session_affinity": true,
            "session_affinity_ttl_seconds": 60
        }),
    )
    .unwrap();
    let mut global = (*snapshot.global).clone();
    global.router_profiles.push(RouterProfileRow {
        id: router.router_profile_id.unwrap(),
        owner_org: None,
        name: "auto".to_owned(),
        kind: RouterKind::Complexity,
        config: Some(config),
        default_target: None,
        tags: Vec::new(),
        version: 1,
    });
    snapshot.global = Arc::new(global);
    Scene {
        snapshot,
        principal,
        router,
        a,
        other,
        cancel: CancellationToken::new(),
        body: json!({"messages": [{"role": "user", "content": "hello"}]}),
    }
}

fn request<'a>(scene: &'a Scene, session_id: Option<&'a str>) -> SmartRequest<'a> {
    SmartRequest {
        snapshot: &scene.snapshot,
        principal: &scene.principal,
        router: &scene.router,
        protocol: Protocol::Chat,
        caller_max_tokens: None,
        body: &scene.body,
        tags: &[],
        session_id,
        headers: &[],
        request_id: RequestId::from_ulid(Ulid::new()),
        cancel: &scene.cancel,
        deadline: Instant::now() + Duration::from_secs(30),
        dry_run: false,
    }
}

fn runtime(answer: Result<&'static str, SmartError>) -> SmartRuntime {
    let strategy: Arc<dyn SmartStrategy> = Arc::new(Fixed {
        candidates: vec!["a".to_owned()],
        answer,
    });
    SmartRuntime::new(BTreeMap::from([(RouterKind::Complexity, strategy)]))
}

#[tokio::test]
async fn a_pin_to_a_group_the_profile_no_longer_routes_to_is_dropped_and_the_session_re_pinned() {
    bounded(async {
        let scene = scene().await;
        let pins = Arc::new(PinnedTo {
            pinned: scene.other,
            reads: AtomicUsize::new(0),
            writes: AtomicUsize::new(0),
        });
        let runtime = runtime(Ok("a")).with_affinity(pins.clone());

        let outcome = runtime
            .route(request(&scene, Some("session-1")))
            .await
            .unwrap();

        assert_eq!(outcome.target.group, scene.a);
        assert_eq!(
            outcome.decision.cause,
            Cause::Bandit,
            "the strategy placed the request, not the pin"
        );
        assert_eq!(pins.reads.load(Ordering::SeqCst), 1);
        assert_eq!(
            pins.writes.load(Ordering::SeqCst),
            1,
            "the session is pinned to where it went now"
        );
    })
    .await;
}

#[tokio::test]
async fn a_strategy_without_a_usable_target_is_a_forbidden_target() {
    bounded(async {
        let scene = scene().await;
        for refusal in [SmartError::Forbidden, SmartError::NoDefaultTarget] {
            let outcome = runtime(Err(refusal)).route(request(&scene, None)).await;
            assert!(
                matches!(outcome, Err(SmartFailure::TargetForbidden)),
                "{refusal:?}: {outcome:?}"
            );
        }
    })
    .await;
}

#[tokio::test]
async fn a_finished_call_of_a_kind_nothing_learns_from_is_let_go() {
    bounded(async {
        let scene = scene().await;
        let turn = SmartTurn {
            principal: Arc::clone(&scene.principal),
            router: scene.router.clone(),
            decision: RoutingDecision {
                router_group_id: scene.router.id,
                router_type: RouterKind::Complexity,
                profile_version: 1,
                cause: Cause::Bandit,
                tier: None,
                classifier_model: None,
                classifier_cost: None,
                savings_baseline_model: None,
                savings_baseline_deployment_id: None,
                classifier_failure: None,
            },
            served_group: "a".to_owned(),
            session_id: None,
            body: scene.body.clone(),
            response: None,
            status: 200,
            request_id: RequestId::from_ulid(Ulid::new()),
            protocol: Protocol::Chat,
            started_at: jiff::Timestamp::now(),
            served_deployment: None,
            caller_parameters: None,
        };
        let runtime = runtime(Ok("a"));

        assert!(!runtime.learns(RouterKind::Complexity));
        runtime.observe(turn.clone()).await;
        NoSmartRouting.observe(turn).await;
        assert!(serves(Protocol::Responses));
        assert!(!serves(Protocol::Embeddings));
    })
    .await;
}
