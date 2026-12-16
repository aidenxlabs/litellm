//! Cache-aware routing (design §8.24.3): a request with no output cap is not priced, an observation
//! store that does not answer in time is given up on, candidates that cannot serve or cannot be
//! priced (unhealthy, several deployments, not Anthropic) are passed over without reading the
//! store, and a higher-tier model whose cache is warm for the prefix replaces a cold placement. The store is the boundary only; the real Redis observations are
//! covered by `inference::smart_cache_aware`.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use futures_util::future::BoxFuture;
use litellm_app::inference::PromptCacheObservations;
use litellm_app::router::smart::complexity::cache_aware::{Selection, Switch, cheaper_model};
use litellm_app::router::smart::complexity::facts::{Facts, RouteEnv};
use litellm_domain::cache::prefix::CacheObservation;
use litellm_domain::ids::DeploymentId;
use litellm_domain::smart_routing::complexity::post::{GroupFacts, Ladder, Placed};
use litellm_domain::smart_routing::decision::Cause;
use litellm_domain::smart_routing::profile::RouterProfileConfig;
use litellm_ports::prompt_cache::{ObservationScope, PromptCacheError, PromptCacheStore};
use litellm_ports::provider::Protocol;
use serde_json::json;
use zeroize::Zeroizing;

use super::world::{Case, complexity, o200k, started};
use crate::app::router::fixture::{Fx, World};
use crate::support::{bounded, capture_logs};

const MODEL: &str = "claude-opus-4-5";

const CATALOG: &str = r#"{
    "claude-opus-4-5": {"litellm_provider": "anthropic", "mode": "chat",
                        "max_input_tokens": 200000, "max_output_tokens": 32000,
                        "input_cost_per_token": 0.000005, "output_cost_per_token": 0.000025,
                        "cache_read_input_token_cost": 0.0000005,
                        "cache_creation_input_token_cost": 0.00000625}
}"#;

/// An observation store that knows the prefix only on the `warm` deployment (the whole of it,
/// live), answers after `delay`, and counts its reads.
struct Observations {
    warm: DeploymentId,
    delay: Duration,
    reads: AtomicUsize,
}

impl PromptCacheStore for Observations {
    fn record<'a>(
        &'a self,
        _: &'a ObservationScope,
        _: &'a CacheObservation,
    ) -> BoxFuture<'a, Result<(), PromptCacheError>> {
        Box::pin(std::future::ready(Ok(())))
    }

    fn read<'a>(
        &'a self,
        scope: &'a ObservationScope,
        fingerprints: &'a [String],
    ) -> BoxFuture<'a, Result<Vec<Option<CacheObservation>>, PromptCacheError>> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        let delay = self.delay;
        let found = fingerprints
            .iter()
            .map(|fingerprint| {
                (scope.deployment == self.warm).then(|| CacheObservation {
                    fingerprint: fingerprint.clone(),
                    cached_tokens: u64::MAX,
                    observed_at_ms: 0,
                    expires_at_ms: i64::MAX,
                })
            })
            .collect();
        Box::pin(async move {
            tokio::time::sleep(delay).await;
            Ok(found)
        })
    }
}

/// `dear`, `sick` and `warm` are one Anthropic deployment each, `pair` is two, `plain` is an
/// OpenAI one; with the deployment of `warm`.
fn groups() -> (World, DeploymentId) {
    let mut world = World::new();
    world.catalog = Some(CATALOG.as_bytes().to_vec());
    for (name, provider, deployments) in [
        ("dear", "anthropic", 1),
        ("sick", "anthropic", 1),
        ("pair", "anthropic", 2),
        ("plain", "openai", 1),
    ] {
        let group = world.group(name, Default::default());
        for _ in 0..deployments {
            world.deployment_with(group, provider, |row| row.upstream_model = MODEL.to_owned());
        }
    }
    let group = world.group("warm", Default::default());
    let warm = world.deployment_with(group, "anthropic", |row| {
        row.upstream_model = MODEL.to_owned();
    });
    (world, warm)
}

fn body() -> serde_json::Value {
    json!({
        "model": "auto", "max_tokens": 64,
        "messages": [{ "role": "user", "content": [
            { "type": "text", "text": "the long shared context of the conversation ".repeat(100),
              "cache_control": { "type": "ephemeral" } },
            { "type": "text", "text": "and the question" }
        ] }]
    })
}

fn facts(healthy: bool) -> Facts {
    Facts {
        group: GroupFacts {
            window: Some(200_000),
            window_unknown: false,
            accepts_images: true,
            healthy,
        },
        output_ceiling: None,
    }
}

/// The MEDIUM candidates, none of which holds a warm cache.
const COLD: &[&str] = &["sick", "pair", "plain"];

struct Quoting {
    case: Case,
    env: RouteEnv,
    _fx: Fx,
    store: Arc<Observations>,
    observations: PromptCacheObservations,
}

/// A Messages request placed on `dear` (SIMPLE) by the heuristic, with `sick`, `pair`, `plain`
/// and `warm` in the higher MEDIUM tier, the caller's output cap `caller_cap`, the selection bounded
/// by `timeout_ms` and the store answering after `delay`.
async fn quoting(
    case_name: &str,
    timeout_ms: u64,
    delay: Duration,
    caller_cap: Option<u64>,
) -> Quoting {
    let (world, warm) = groups();
    let config = complexity(json!({
        "tiers": { "SIMPLE": "dear", "MEDIUM": ["sick", "pair", "plain", "warm"],
                   "COMPLEX": "dear", "REASONING": "dear" },
        "cache_aware_routing": true,
        "cache_aware_routing_timeout_ms": timeout_ms,
        "max_tokens_from_tier_model": false
    }));
    let mut case = Case::open(&world, config, None, body()).await;
    case.protocol = Protocol::Messages;
    case.caller_max_tokens = caller_cap;
    let (env, fx) = started(world, case_name, o200k()).await;
    let store = Arc::new(Observations {
        warm,
        delay,
        reads: AtomicUsize::new(0),
    });
    let observations = PromptCacheObservations::with_keys(
        Arc::clone(&store) as Arc<dyn PromptCacheStore>,
        vec![Zeroizing::new([7u8; 32])],
    );
    Quoting {
        case,
        env,
        _fx: fx,
        store,
        observations,
    }
}

impl Quoting {
    /// The selection over the MEDIUM candidates `medium`.
    async fn cheaper(&self, medium: &[&str]) -> Option<Switch> {
        let RouterProfileConfig::Complexity(cfg) = &self.case.config else {
            panic!("a complexity profile");
        };
        let ladder = Ladder::of(cfg);
        let pools = BTreeMap::from([
            ("SIMPLE".to_owned(), vec!["dear".to_owned()]),
            (
                "MEDIUM".to_owned(),
                medium.iter().map(|group| (*group).to_owned()).collect(),
            ),
        ]);
        let known = BTreeMap::from([
            ("dear".to_owned(), facts(true)),
            ("sick".to_owned(), facts(false)),
            ("pair".to_owned(), facts(true)),
            ("plain".to_owned(), facts(true)),
            ("warm".to_owned(), facts(true)),
        ]);
        let cx = self.case.cx();
        let selection = Selection {
            cx: &cx,
            env: Some(&self.env),
            observations: &self.observations,
            cfg,
            ladder: &ladder,
            pools: &pools,
            facts: &known,
            has_images: false,
        };
        let placed = Placed {
            tier: Some("SIMPLE".to_owned()),
            group: "dear".to_owned(),
            cause: Cause::HeuristicScorer,
            escalated: false,
            context_original_tier: None,
        };
        cheaper_model(&selection, &placed).await
    }

    fn reads(&self) -> usize {
        self.store.reads.load(Ordering::SeqCst)
    }
}

#[tokio::test]
async fn a_request_without_an_output_cap_keeps_the_placement_before_any_store_read() {
    bounded(async {
        let quoted = quoting("complexity_cache_no_cap", 2000, Duration::ZERO, None).await;

        assert_eq!(quoted.cheaper(COLD).await, None);
        assert_eq!(
            quoted.reads(),
            0,
            "nothing can be priced without the output it may write"
        );
    })
    .await;
}

#[tokio::test]
async fn an_observation_store_that_does_not_answer_in_time_keeps_the_placement_and_is_logged() {
    bounded(async {
        let (logs, _guard) = capture_logs();
        let quoted = quoting(
            "complexity_cache_timeout",
            20,
            Duration::from_secs(5),
            Some(64),
        )
        .await;

        assert_eq!(quoted.cheaper(COLD).await, None);
        let text = logs.text();
        assert!(text.contains("cache_aware_routing_timeout"), "{text}");
    })
    .await;
}

#[tokio::test]
async fn candidates_that_cannot_serve_or_cannot_be_priced_are_passed_over_without_a_store_read() {
    bounded(async {
        let quoted = quoting("complexity_cache_unpriced", 2000, Duration::ZERO, Some(64)).await;

        assert_eq!(quoted.cheaper(COLD).await, None);
        assert_eq!(
            quoted.reads(),
            1,
            "only the placed model's cache is read: sick cannot serve, pair has two deployments, \
             plain is not Anthropic"
        );
    })
    .await;
}

#[tokio::test]
async fn a_higher_tier_model_with_a_warm_cache_replaces_a_cold_placement_and_is_logged() {
    bounded(async {
        let (logs, _guard) = capture_logs();
        let quoted = quoting("complexity_cache_warm", 2000, Duration::ZERO, Some(64)).await;

        let switch = quoted.cheaper(&["sick", "pair", "plain", "warm"]).await;

        assert_eq!(
            switch,
            Some(Switch {
                group: "warm".to_owned(),
                tier: "MEDIUM".to_owned(),
            })
        );
        assert_eq!(
            quoted.reads(),
            2,
            "the placed model's cache and warm's are read"
        );
        let text = logs.text();
        for field in [
            "cache_aware_routing_selected",
            "from=dear",
            "to=warm",
            "original_cost",
            "selected_cost",
            "selected_cache=Warm",
        ] {
            assert!(text.contains(field), "{field}: {text}");
        }
    })
    .await;
}
