//! The semantic router's vector cache and its place as a strategy of step 0 (design §8.24.2):
//! vectors of a version are read once, a version whose vectors are not computed is left alone
//! until the recheck is due, an unreadable store routes to the default target, and the strategy
//! falls back to the default target when the matched route is one the caller may not use.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use futures_util::future::BoxFuture;
use litellm_app::auth::Principal;
use litellm_app::config::Snapshot;
use litellm_app::router::smart::Embedder;
use litellm_app::router::smart::hook::{SmartCtx, SmartError, SmartStrategy};
use litellm_app::router::smart::semantic::{
    SemanticOutcome, SemanticRequest, SemanticRouter, SemanticStrategy,
};
use litellm_app::subcall::{EmbedReply, SubCallError, SubCallParent};
use litellm_domain::billing::UsageOrigin;
use litellm_domain::ids::{RequestId, RouterProfileId};
use litellm_domain::router::policy::RoutingPolicy;
use litellm_domain::smart_routing::decision::{Cause, ClassifierFailureReason};
use litellm_domain::smart_routing::profile::{
    RouterKind, RouterProfileConfig, SemanticCfg, SemanticRoute,
};
use litellm_domain::smart_routing::text::{Content, Message, Role};
use litellm_ports::config::RouterProfileRow;
use litellm_ports::jobs::LeaderLease;
use litellm_ports::provider::Protocol;
use litellm_ports::router_embeddings::{RouterEmbeddingError, RouterEmbeddingStore, StoredVector};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use ulid::Ulid;

use crate::app::router::fixture::World;
use crate::support::bounded;

const DEFAULT: &str = "default-model";

type Rows = BTreeMap<(RouterProfileId, u64), Vec<StoredVector>>;

/// Vectors in memory; counts its reads and can be made to fail them.
#[derive(Clone, Default)]
struct Store {
    rows: Arc<Mutex<Rows>>,
    loads: Arc<AtomicUsize>,
    failing: Arc<AtomicBool>,
}

impl Store {
    fn put(&self, profile: RouterProfileId, version: u64, rows: Vec<StoredVector>) {
        self.rows
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert((profile, version), rows);
    }
}

impl RouterEmbeddingStore for Store {
    async fn load(
        &self,
        profile: RouterProfileId,
        version: u64,
    ) -> Result<Vec<StoredVector>, RouterEmbeddingError> {
        self.loads.fetch_add(1, Ordering::SeqCst);
        if self.failing.load(Ordering::SeqCst) {
            return Err(RouterEmbeddingError::Db("down".to_owned()));
        }
        Ok(self
            .rows
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&(profile, version))
            .cloned()
            .unwrap_or_default())
    }

    async fn ready_versions(
        &self,
        _: &[RouterProfileId],
    ) -> Result<Vec<(RouterProfileId, u64)>, RouterEmbeddingError> {
        Ok(self
            .rows
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .keys()
            .copied()
            .collect())
    }

    async fn replace(
        &self,
        _: &LeaderLease,
        profile: RouterProfileId,
        version: u64,
        rows: &[StoredVector],
    ) -> Result<(), RouterEmbeddingError> {
        self.put(profile, version, rows.to_vec());
        Ok(())
    }
}

/// Answers every embedding with the vector it holds and counts the calls.
struct Fixed {
    vector: Vec<f32>,
    calls: Arc<AtomicUsize>,
}

impl Embedder for Fixed {
    fn embed<'a>(
        &'a self,
        _: &'a SubCallParent,
        _: &'a str,
        _: Vec<String>,
        _: Duration,
    ) -> BoxFuture<'a, Result<EmbedReply, SubCallError>> {
        Box::pin(async move {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(EmbedReply {
                vectors: vec![self.vector.clone()],
                tokens_in: 1,
            })
        })
    }
}

fn cfg() -> SemanticCfg {
    let route = |name: &str, utterance: &str| SemanticRoute {
        name: name.to_owned(),
        description: None,
        utterances: vec![utterance.to_owned()],
        score_threshold: None,
    };
    SemanticCfg {
        routes: vec![route("code-model", "1"), route("chat-model", "2")],
        embedding_model: "embed".to_owned(),
        max_input_chars: 2000,
    }
}

fn profile(cfg: &SemanticCfg, default_target: Option<&str>) -> RouterProfileRow {
    RouterProfileRow {
        id: RouterProfileId::new(Ulid::new()),
        owner_org: None,
        name: "auto".to_owned(),
        kind: RouterKind::Semantic,
        config: Some(RouterProfileConfig::Semantic(cfg.clone())),
        default_target: default_target.map(str::to_owned),
        tags: Vec::new(),
        version: 1,
    }
}

fn vectors() -> Vec<StoredVector> {
    vec![
        StoredVector {
            route: "code-model".to_owned(),
            utterance_idx: 0,
            vector: vec![1.0, 0.0],
        },
        StoredVector {
            route: "chat-model".to_owned(),
            utterance_idx: 1,
            vector: vec![0.0, 1.0],
        },
    ]
}

fn user(text: &str) -> Vec<Message> {
    vec![Message {
        role: Role::User,
        content: Some(Content::Text(text.to_owned())),
    }]
}

fn parent() -> SubCallParent {
    SubCallParent {
        principal: Arc::new(World::new().principal()),
        request_id: None,
        origin: UsageOrigin::RouterEmbedding,
        cancel: CancellationToken::new(),
        deadline: Instant::now() + Duration::from_secs(60),
    }
}

fn router(
    store: &Store,
    vector: Vec<f32>,
    recheck: Duration,
) -> (SemanticRouter<Store, Fixed>, Arc<AtomicUsize>) {
    let calls = Arc::new(AtomicUsize::new(0));
    let embedder = Fixed {
        vector,
        calls: Arc::clone(&calls),
    };
    (SemanticRouter::new(store.clone(), embedder, recheck), calls)
}

async fn route(
    router: &SemanticRouter<Store, Fixed>,
    row: &RouterProfileRow,
    cfg: &SemanticCfg,
) -> SemanticOutcome {
    let parent = parent();
    router
        .route(SemanticRequest {
            profile: row,
            cfg,
            messages: &user("write code"),
            parent: &parent,
            timeout: Duration::from_secs(3),
        })
        .await
        .unwrap()
}

#[tokio::test]
async fn the_vectors_of_a_version_are_read_once_and_served_from_the_cache_after() {
    bounded(async {
        let config = cfg();
        let row = profile(&config, Some(DEFAULT));
        let store = Store::default();
        store.put(row.id, 1, vectors());
        let (router, calls) = router(&store, vec![1.0, 0.0], Duration::ZERO);

        let first = route(&router, &row, &config).await;
        let second = route(&router, &row, &config).await;

        assert_eq!(first.target, "code-model");
        assert_eq!(
            (second.target.as_str(), second.cause),
            ("code-model", Cause::SemanticMatch)
        );
        assert_eq!(
            store.loads.load(Ordering::SeqCst),
            1,
            "the second route reads the cache"
        );
        assert_eq!(
            calls.load(Ordering::SeqCst),
            2,
            "every request embeds its own question"
        );
    })
    .await;
}

#[tokio::test]
async fn a_version_without_vectors_is_not_read_again_before_the_recheck_is_due() {
    bounded(async {
        let config = cfg();
        let row = profile(&config, Some(DEFAULT));
        let store = Store::default();
        let (router, calls) = router(&store, vec![1.0, 0.0], Duration::from_secs(3600));

        let pending = route(&router, &row, &config).await;
        store.put(row.id, 1, vectors());
        let still = route(&router, &row, &config).await;

        assert_eq!(
            (pending.target.as_str(), pending.cause),
            (DEFAULT, Cause::EmbeddingsPending)
        );
        assert_eq!(
            (still.target.as_str(), still.cause),
            (DEFAULT, Cause::EmbeddingsPending)
        );
        assert_eq!(store.loads.load(Ordering::SeqCst), 1);
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    })
    .await;
}

#[tokio::test]
async fn an_unreadable_vector_store_routes_to_the_default_target_with_a_classifier_error() {
    bounded(async {
        let config = cfg();
        let row = profile(&config, Some(DEFAULT));
        let store = Store::default();
        store.failing.store(true, Ordering::SeqCst);
        let (router, calls) = router(&store, vec![1.0, 0.0], Duration::ZERO);

        let outcome = route(&router, &row, &config).await;

        assert_eq!(outcome.target, DEFAULT);
        assert_eq!(outcome.cause, Cause::SemanticError);
        assert_eq!(
            outcome.failure,
            Some(ClassifierFailureReason::ClassifierError)
        );
        assert_eq!(calls.load(Ordering::SeqCst), 0, "no question is embedded");
    })
    .await;
}

/// What a strategy reads of one request, held by the case.
struct Request {
    snapshot: Arc<Snapshot>,
    principal: Arc<Principal>,
    body: Value,
    messages: Vec<Message>,
    cancel: CancellationToken,
}

impl Request {
    async fn of(world: &World) -> Request {
        Request {
            snapshot: world.publish().await.load(),
            principal: Arc::new(world.principal()),
            body: json!({"messages": [{"role": "user", "content": "x"}]}),
            messages: user("x"),
            cancel: CancellationToken::new(),
        }
    }

    fn ctx<'a>(
        &'a self,
        profile: &'a RouterProfileRow,
        config: &'a RouterProfileConfig,
    ) -> SmartCtx<'a> {
        SmartCtx {
            profile,
            config,
            snapshot: &self.snapshot,
            principal: &self.principal,
            protocol: Protocol::Chat,
            caller_max_tokens: None,
            body: &self.body,
            messages: &self.messages,
            tags: &[],
            session_id: None,
            headers: &[],
            request_id: RequestId::from_ulid(Ulid::new()),
            cancel: &self.cancel,
            deadline: Instant::now() + Duration::from_secs(60),
            dry_run: false,
        }
    }
}

fn strategy(store: &Store, vector: Vec<f32>) -> SemanticStrategy<Store, Fixed> {
    SemanticStrategy::new(
        router(store, vector, Duration::ZERO).0,
        Duration::from_secs(3),
    )
}

#[tokio::test]
async fn the_strategy_routes_to_a_usable_route_and_falls_back_from_one_the_caller_cannot_use() {
    bounded(async {
        let mut world = World::new();
        world.group("code-model", RoutingPolicy::default());
        world.group(DEFAULT, RoutingPolicy::default());
        let request = Request::of(&world).await;
        let config = cfg();
        let row = profile(&config, Some(DEFAULT));
        let store = Store::default();
        store.put(row.id, 1, vectors());
        let semantic = RouterProfileConfig::Semantic(config);

        let matched = strategy(&store, vec![1.0, 0.0])
            .route(&request.ctx(&row, &semantic))
            .await
            .unwrap();
        let hidden = strategy(&store, vec![0.0, 1.0])
            .route(&request.ctx(&row, &semantic))
            .await
            .unwrap();

        assert_eq!(
            (matched.target.as_str(), matched.cause),
            ("code-model", Cause::SemanticMatch)
        );
        assert_eq!(matched.classifier_model.as_deref(), Some("embed"));
        assert_eq!(
            (hidden.target.as_str(), hidden.cause),
            (DEFAULT, Cause::DefaultFallback),
            "chat-model is no group of the caller"
        );
    })
    .await;
}

#[tokio::test]
async fn the_strategy_refuses_a_profile_of_another_kind_and_one_without_a_default_target() {
    bounded(async {
        let request = Request::of(&World::new()).await;
        let config = cfg();
        let other = RouterProfileConfig::from_stored(
            RouterKind::Adaptive,
            json!({"available_models": ["weak", "strong"]}),
        )
        .unwrap();
        let with_default = profile(&config, Some(DEFAULT));
        let without_default = profile(&config, None);
        let semantic = RouterProfileConfig::Semantic(config);
        let strategy = strategy(&Store::default(), vec![1.0, 0.0]);

        let wrong_kind = strategy.route(&request.ctx(&with_default, &other)).await;
        let no_default = strategy
            .route(&request.ctx(&without_default, &semantic))
            .await;

        assert_eq!(wrong_kind, Err(SmartError::Config));
        assert_eq!(no_default, Err(SmartError::NoDefaultTarget));
    })
    .await;
}
