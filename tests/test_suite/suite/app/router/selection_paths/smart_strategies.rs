//! The quality and adaptive strategies of step 0 on their own (design §8.24.4, §8.24.5): what each
//! does with a profile of another kind, how the quality decision's errors are answered, how the
//! adaptive cells a store taught steer the pick, and how the adaptive flush accounts for updates the
//! store dropped or that arrived while a flush failed.

use std::sync::Arc;
use std::time::{Duration, Instant};

use litellm_app::auth::Principal;
use litellm_app::config::Snapshot;
use litellm_app::router::smart::adaptive::{
    AdaptiveAccumulator, AdaptiveCellSource, AdaptiveFlusher, AdaptiveStrategy, MAX_PENDING,
};
use litellm_app::router::smart::hook::{
    NoSmartRouting, SmartCtx, SmartError, SmartFailure, SmartRequest, SmartRouting, SmartStrategy,
    StrategyDecision,
};
use litellm_app::router::smart::quality::QualityStrategy;
use litellm_domain::ids::{RequestId, RouterProfileId};
use litellm_domain::smart_routing::adaptive::request_type::{self, RequestType};
use litellm_domain::smart_routing::adaptive::signals::Signals;
use litellm_domain::smart_routing::decision::Cause;
use litellm_domain::smart_routing::profile::{RouterKind, RouterProfileConfig};
use litellm_domain::smart_routing::text::{Content, Message, Role};
use litellm_ports::adaptive::{
    AdaptiveStore, AdaptiveStoreError, CellDelta, FlushReport, SessionTotals, SessionWrite,
    StoredCell,
};
use litellm_ports::config::RouterProfileRow;
use litellm_ports::provider::Protocol;
use litellm_ports::telemetry::LoopName;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use ulid::Ulid;

use crate::app::router::fixture::World;
use crate::support::{RecordedLoops, bounded, capture_logs};

/// The snapshot and caller a strategy reads.
struct Scene {
    snapshot: Arc<Snapshot>,
    principal: Arc<Principal>,
    cancel: CancellationToken,
}

/// Groups `names`, granted to the caller, with no deployment and no routing preferences.
async fn scene(names: &[&str]) -> Scene {
    let mut w = World::new();
    for name in names {
        w.group(name, Default::default());
    }
    Scene {
        principal: Arc::new(w.principal()),
        snapshot: w.publish().await.load(),
        cancel: CancellationToken::new(),
    }
}

fn ctx<'a>(
    scene: &'a Scene,
    profile: &'a RouterProfileRow,
    config: &'a RouterProfileConfig,
    body: &'a Value,
    messages: &'a [Message],
) -> SmartCtx<'a> {
    SmartCtx {
        profile,
        config,
        snapshot: &scene.snapshot,
        principal: &scene.principal,
        protocol: Protocol::Chat,
        caller_max_tokens: None,
        body,
        messages,
        tags: &[],
        session_id: None,
        headers: &[],
        request_id: RequestId::from_ulid(Ulid::new()),
        cancel: &scene.cancel,
        deadline: Instant::now() + Duration::from_secs(30),
        dry_run: false,
    }
}

async fn routed(
    strategy: &dyn SmartStrategy,
    scene: &Scene,
    profile: &RouterProfileRow,
    config: &RouterProfileConfig,
    body: &Value,
    messages: &[Message],
) -> Result<StrategyDecision, SmartError> {
    strategy
        .route(&ctx(scene, profile, config, body, messages))
        .await
}

fn config(kind: RouterKind, stored: Value) -> RouterProfileConfig {
    RouterProfileConfig::from_stored(kind, stored).unwrap()
}

fn profile(config: &RouterProfileConfig, default_target: Option<&str>) -> RouterProfileRow {
    RouterProfileRow {
        id: RouterProfileId::new(Ulid::new()),
        owner_org: None,
        name: "auto".to_owned(),
        kind: config.kind(),
        config: Some(config.clone()),
        default_target: default_target.map(str::to_owned),
        tags: Vec::new(),
        version: 1,
    }
}

fn user(text: &str) -> Vec<Message> {
    vec![Message {
        role: Role::User,
        content: Some(Content::Text(text.to_owned())),
    }]
}

#[tokio::test]
async fn the_quality_strategy_refuses_a_foreign_profile_and_answers_its_decision_errors() {
    bounded(async {
        let scene = scene(&["small"]).await;
        let strategy = QualityStrategy::new().unwrap();
        let body = json!({});
        let hello = user("hello");

        let adaptive = config(RouterKind::Adaptive, json!({"available_models": ["small"]}));
        let foreign = profile(&adaptive, Some("small"));
        assert_eq!(
            strategy.candidate_groups(&foreign),
            vec!["small".to_owned()],
            "a profile of another kind contributes its default target only"
        );
        assert_eq!(
            routed(&strategy, &scene, &foreign, &adaptive, &body, &hello)
                .await
                .unwrap_err(),
            SmartError::Config
        );

        let unmapped = config(
            RouterKind::Quality,
            json!({"available_models": ["small"], "complexity_to_quality": {}}),
        );
        assert_eq!(
            routed(
                &strategy,
                &scene,
                &profile(&unmapped, None),
                &unmapped,
                &body,
                &hello
            )
            .await
            .unwrap_err(),
            SmartError::Config,
            "a complexity tier without a quality tier is a profile that does not load"
        );

        let unusable = config(
            RouterKind::Quality,
            json!({"available_models": ["missing"]}),
        );
        let no_default = profile(&unusable, None);
        assert_eq!(
            routed(&strategy, &scene, &no_default, &unusable, &body, &hello)
                .await
                .unwrap_err(),
            SmartError::NoDefaultTarget,
            "no model for the tier and no default"
        );
        assert_eq!(
            routed(&strategy, &scene, &no_default, &unusable, &body, &[])
                .await
                .unwrap_err(),
            SmartError::NoDefaultTarget,
            "no user text and no default"
        );
    })
    .await;
}

/// Hands out stored cells, and answers a flush with `report` (`None`: refused) after recording
/// three more updates into `refill`, as other calls do while a flush is in flight.
#[derive(Default)]
struct CellStore {
    cells: Vec<StoredCell>,
    refill: Option<Arc<AdaptiveAccumulator>>,
    report: Option<FlushReport>,
}

fn taught() -> Signals {
    Signals {
        satisfaction: 1,
        ..Signals::default()
    }
}

impl AdaptiveStore for CellStore {
    async fn flush_cells(&self, _: &[CellDelta]) -> Result<FlushReport, AdaptiveStoreError> {
        if let Some(accumulator) = &self.refill {
            let profile = RouterProfileId::new(Ulid::new());
            for _ in 0..3 {
                accumulator.record(profile, RequestType::General, "newer", &taught());
            }
        }
        self.report
            .ok_or_else(|| AdaptiveStoreError::Db("down".to_owned()))
    }

    async fn cells(&self, _: RouterProfileId) -> Result<Vec<StoredCell>, AdaptiveStoreError> {
        Ok(self.cells.clone())
    }

    async fn session_totals(
        &self,
        _: RouterProfileId,
    ) -> Result<Vec<SessionTotals>, AdaptiveStoreError> {
        Ok(Vec::new())
    }

    async fn record_session(&self, _: &SessionWrite) -> Result<bool, AdaptiveStoreError> {
        Ok(false)
    }
}

#[tokio::test]
async fn learned_cells_steer_the_adaptive_pick_and_a_foreign_profile_is_refused() {
    bounded(async {
        let scene = scene(&["a", "b"]).await;
        let kind = request_type::classify("hello");
        let cell = |model: &str, alpha_delta: f64, beta_delta: f64| StoredCell {
            request_type: kind,
            model: model.to_owned(),
            alpha_delta,
            beta_delta,
            total_samples: 1_000,
        };
        let cells = vec![cell("a", 0.0, 1_000.0), cell("b", 1_000.0, 0.0)];
        let strategy = AdaptiveStrategy::new(
            CellStore {
                cells: cells.clone(),
                ..CellStore::default()
            },
            Duration::from_secs(60),
        );
        let adaptive = config(
            RouterKind::Adaptive,
            json!({"available_models": ["a", "b"]}),
        );
        let row = profile(&adaptive, None);
        let body = json!({});
        let hello = user("hello");

        for _ in 0..5 {
            let decision = strategy
                .route(&ctx(&scene, &row, &adaptive, &body, &hello))
                .await
                .unwrap();
            assert_eq!(
                (decision.target.as_str(), decision.cause),
                ("b", Cause::Bandit),
                "a thousand successes against a thousand failures"
            );
        }
        assert_eq!(*AdaptiveCellSource::cells(&strategy, row.id).await, cells);

        let quality = config(RouterKind::Quality, json!({"available_models": ["a"]}));
        let foreign = profile(&quality, None);
        assert!(strategy.candidate_groups(&foreign).is_empty());
        assert_eq!(
            strategy
                .route(&ctx(&scene, &foreign, &quality, &body, &hello))
                .await
                .unwrap_err(),
            SmartError::Config
        );
    })
    .await;
}

#[tokio::test]
async fn a_flush_the_store_partly_dropped_counts_what_was_dropped() {
    let accumulator = Arc::new(AdaptiveAccumulator::default());
    let profile = RouterProfileId::new(Ulid::new());
    for model in ["a", "b", "c"] {
        accumulator.record(profile, RequestType::General, model, &taught());
    }
    let store = CellStore {
        report: Some(FlushReport {
            applied: 1,
            dropped_over_cap: 1,
            unknown_model: 1,
        }),
        ..CellStore::default()
    };
    let loops = Arc::new(RecordedLoops::default());
    let (logs, _guard) = capture_logs();

    AdaptiveFlusher::new(Arc::clone(&accumulator), store, loops.clone())
        .flush_once()
        .await;

    let counters = accumulator.counters();
    assert_eq!(
        (
            counters.pending,
            counters.flushed,
            counters.dropped_over_cap,
            counters.unknown_model
        ),
        (0, 1, 1, 1)
    );
    assert_eq!(loops.successes_of(LoopName::AdaptiveRouterFlush), 1);
    assert!(
        logs.text().contains("adaptive_router_updates_dropped"),
        "{}",
        logs.text()
    );
}

#[tokio::test]
async fn updates_that_arrive_during_a_failed_full_flush_push_out_the_oldest() {
    let accumulator = Arc::new(AdaptiveAccumulator::default());
    let profile = RouterProfileId::new(Ulid::new());
    for _ in 0..MAX_PENDING {
        accumulator.record(profile, RequestType::General, "older", &taught());
    }
    let store = CellStore {
        refill: Some(Arc::clone(&accumulator)),
        ..CellStore::default()
    };
    let loops = Arc::new(RecordedLoops::default());

    AdaptiveFlusher::new(Arc::clone(&accumulator), store, loops.clone())
        .flush_once()
        .await;

    let counters = accumulator.counters();
    assert_eq!(counters.failed_flushes, 1);
    assert_eq!(counters.pending, MAX_PENDING as u64, "the bound holds");
    assert_eq!(
        counters.dropped_pending_full, 3,
        "the three oldest updates made room for the three that arrived"
    );
    assert_eq!(loops.failures_of(LoopName::AdaptiveRouterFlush), 1);
}

#[tokio::test]
async fn without_smart_routing_a_router_group_is_unavailable_and_a_classifier_failure_picks_nothing()
 {
    bounded(async {
        let mut w = World::new();
        w.smart_router_group("auto", &[]);
        let principal = Arc::new(w.principal());
        let snapshot = w.publish().await.load();
        let router = snapshot
            .global
            .model_groups
            .iter()
            .find(|row| row.name == "auto")
            .unwrap();
        let cancel = CancellationToken::new();
        let body = json!({"messages": [{"role": "user", "content": "hello"}]});

        let outcome = NoSmartRouting
            .route(SmartRequest {
                snapshot: &snapshot,
                principal: &principal,
                router,
                protocol: Protocol::Chat,
                caller_max_tokens: None,
                body: &body,
                tags: &[],
                session_id: None,
                headers: &[],
                request_id: RequestId::from_ulid(Ulid::new()),
                cancel: &cancel,
                deadline: Instant::now() + Duration::from_secs(30),
                dry_run: false,
            })
            .await;
        assert!(matches!(outcome, Err(SmartFailure::Unavailable)));

        assert_eq!(
            SmartError::from_cause(&"the classifier timed out"),
            SmartError::NoDefaultTarget
        );
    })
    .await;
}
