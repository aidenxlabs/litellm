//! The complexity strategy called directly with a request context (design §8.24.3): a profile of
//! another kind, the tier overrides and the output allowance, the default target without a human
//! ask, the semantic keyword rules, the adaptive soft floor, stall escalation, the plan-mode floor
//! under a classifier that cannot answer, the context-window placement, and a profile whose
//! targets the caller may not use.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use futures_util::future::BoxFuture;
use litellm_app::router::smart::Embedder;
use litellm_app::router::smart::adaptive::{AdaptiveCellSource, MODEL_HEADER};
use litellm_app::router::smart::complexity::ComplexityStrategy;
use litellm_app::router::smart::hook::{SmartError, SmartStrategy, StrategyDecision};
use litellm_app::subcall::{EmbedReply, SubCallError, SubCallParent};
use litellm_domain::ids::RouterProfileId;
use litellm_domain::smart_routing::adaptive::request_type;
use litellm_domain::smart_routing::decision::{Cause, ClassifierFailureReason};
use litellm_domain::smart_routing::profile::{RouterKind, RouterProfileConfig};
use litellm_domain::smart_routing::tiers::TierParams;
use litellm_ports::adaptive::StoredCell;
use serde_json::{Value, json};

use super::world::{Case, Scripted, chat, classifiers, complexity, o200k, started};
use crate::app::router::fixture::World;
use crate::support::{bounded, capture_logs};

/// `small` holds 100 input tokens and writes 1000; `big` holds 100000 and writes 16000.
const CATALOG: &str = r#"{
    "small": {"litellm_provider": "openai", "mode": "chat", "max_input_tokens": 100,
              "max_output_tokens": 1000,
              "input_cost_per_token": 0.000001, "output_cost_per_token": 0.000002},
    "big": {"litellm_provider": "openai", "mode": "chat", "max_input_tokens": 100000,
            "max_output_tokens": 16000,
            "input_cost_per_token": 0.000003, "output_cost_per_token": 0.000006}
}"#;

fn tiers() -> Value {
    json!({ "SIMPLE": "cheap", "MEDIUM": "mid", "COMPLEX": "mid", "REASONING": "strong" })
}

/// The groups `names`, granted to the caller, without deployments.
fn granted(names: &[&str]) -> World {
    let mut world = World::new();
    for name in names {
        world.group(name, Default::default());
    }
    world
}

/// `cheap` on the small model, `mid` and `strong` on the big one, with the catalog.
fn catalogued() -> World {
    let mut world = World::new();
    world.catalog = Some(CATALOG.as_bytes().to_vec());
    for (name, model) in [("cheap", "small"), ("mid", "big"), ("strong", "big")] {
        let group = world.group(name, Default::default());
        world.deployment_with(group, "openai", |row| row.upstream_model = model.to_owned());
    }
    world
}

#[tokio::test]
async fn a_profile_of_another_kind_routes_nothing_and_answers_every_question_neutrally() {
    bounded(async {
        let world = granted(&["cheap"]);
        let config = RouterProfileConfig::from_stored(
            RouterKind::Quality,
            json!({"available_models": ["cheap"]}),
        )
        .unwrap();
        let case = Case::open(&world, config, Some("cheap"), chat("hello")).await;
        let strategy = ComplexityStrategy::new();
        let cx = case.cx();

        assert!(matches!(strategy.route(&cx).await, Err(SmartError::Config)));
        assert_eq!(
            strategy.candidate_groups(&case.profile),
            vec!["cheap".to_owned()],
            "only the default target"
        );
        let pinned = StrategyDecision::to("cheap", Cause::QualityTier);
        assert!(!strategy.displaces_pin(&cx, &pinned).await);
        assert_eq!(
            strategy.output_allowance(&case.snapshot, &case.principal, &case.profile, None),
            None
        );
        assert_eq!(
            strategy.tier_params(&case.config, "SIMPLE"),
            TierParams::default()
        );
    })
    .await;
}

#[tokio::test]
async fn tier_overrides_become_the_decision_params_and_bound_the_output_allowance() {
    bounded(async {
        let world = catalogued();
        let config = complexity(json!({"tiers": {
            "SIMPLE": { "model_name": "cheap", "litellm_params": { "max_tokens": 300 } },
            "MEDIUM": ["mid", { "model_name": "strong", "litellm_params": { "max_tokens": 900 } }],
            "COMPLEX": "mid",
            "REASONING": "strong"
        }}));
        let case = Case::open(&world, config, None, chat("hello")).await;
        let strategy = ComplexityStrategy::new();

        let decision = strategy.route(&case.cx()).await.unwrap();

        assert_eq!(decision.target, "cheap");
        assert_eq!(decision.tier.as_deref(), Some("SIMPLE"));
        assert_eq!(
            decision.params.max_tokens,
            Some(300),
            "the tier's own cap, not the model's ceiling"
        );
        assert_eq!(
            strategy.tier_params(&case.config, "SIMPLE").max_tokens,
            Some(300)
        );
        assert_eq!(
            strategy.tier_params(&case.config, "MEDIUM"),
            TierParams::default(),
            "a pool entry is no tier object"
        );
        assert_eq!(
            strategy.output_allowance(&case.snapshot, &case.principal, &case.profile, None),
            Some(16000),
            "without a caller cap the largest model ceiling is above every written cap"
        );
        assert_eq!(
            strategy.output_allowance(&case.snapshot, &case.principal, &case.profile, Some(50)),
            Some(900),
            "with a caller cap only the written caps can exceed it"
        );
    })
    .await;
}

#[tokio::test]
async fn a_conversation_without_a_human_ask_goes_to_the_default_target_or_is_refused() {
    bounded(async {
        let world = granted(&["cheap", "mid", "strong"]);
        let body = json!({ "model": "auto",
                           "messages": [{ "role": "assistant", "content": "how can I help" }] });
        let strategy = ComplexityStrategy::new();

        let with_default = Case::open(
            &world,
            complexity(json!({"tiers": tiers()})),
            Some("mid"),
            body.clone(),
        )
        .await;
        let decision = strategy.route(&with_default.cx()).await.unwrap();
        assert_eq!(decision.target, "mid");
        assert_eq!(decision.cause, Cause::DefaultModelFallback);
        assert_eq!(decision.tier, None);

        let without_default =
            Case::open(&world, complexity(json!({"tiers": tiers()})), None, body).await;
        assert!(matches!(
            strategy.route(&without_default.cx()).await,
            Err(SmartError::NoDefaultTarget)
        ));
    })
    .await;
}

type Vectors = Box<dyn Fn(&[String]) -> Result<Vec<Vec<f32>>, SubCallError> + Send + Sync>;

/// An embedding model that answers by script and counts its calls.
struct Embeddings {
    answer: Vectors,
    calls: AtomicUsize,
}

impl Embeddings {
    fn new(
        answer: impl Fn(&[String]) -> Result<Vec<Vec<f32>>, SubCallError> + Send + Sync + 'static,
    ) -> Arc<Embeddings> {
        Arc::new(Embeddings {
            answer: Box::new(answer),
            calls: AtomicUsize::new(0),
        })
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

impl Embedder for Embeddings {
    fn embed<'a>(
        &'a self,
        _: &'a SubCallParent,
        _: &'a str,
        texts: Vec<String>,
        _: Duration,
    ) -> BoxFuture<'a, Result<EmbedReply, SubCallError>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let reply = (self.answer)(&texts).map(|vectors| EmbedReply {
            vectors,
            tokens_in: 0,
        });
        Box::pin(std::future::ready(reply))
    }
}

/// The direction of a text: one axis for refactoring, one for greeting, one for anything else.
fn axis(text: &str) -> Vec<f32> {
    if text.contains("refactor") {
        vec![1.0, 0.0, 0.0]
    } else if text.contains("greeting") {
        vec![0.0, 1.0, 0.0]
    } else {
        vec![0.0, 0.0, 1.0]
    }
}

fn axes(texts: &[String]) -> Vec<Vec<f32>> {
    texts.iter().map(|text| axis(text)).collect()
}

fn semantic_profile() -> RouterProfileConfig {
    complexity(json!({
        "tiers": tiers(),
        "semantic_keyword_matching": true,
        "embedding_model": "embedder",
        "keyword_tier_rules": [
            { "keywords": ["deep refactor"], "tier": "REASONING" },
            { "keywords": ["friendly greeting"], "tier": "SIMPLE" }
        ]
    }))
}

const REFACTOR_ASK: &str = "please refactor the parser module";

#[tokio::test]
async fn a_semantic_keyword_rule_forces_the_nearest_tier_and_embeds_the_rules_once() {
    bounded(async {
        let world = granted(&["cheap", "mid", "strong"]);
        let embeddings = Embeddings::new(|texts| Ok(axes(texts)));
        let strategy = ComplexityStrategy::new().with_semantic_keywords(
            Arc::clone(&embeddings) as Arc<dyn Embedder>,
            Duration::from_secs(5),
        );
        let mut case = Case::open(&world, semantic_profile(), None, chat(REFACTOR_ASK)).await;

        for _ in 0..2 {
            let decision = strategy.route(&case.cx()).await.unwrap();
            assert_eq!(decision.cause, Cause::SemanticKeywordMatch);
            assert_eq!(decision.tier.as_deref(), Some("REASONING"));
            assert_eq!(decision.target, "strong");
        }
        assert_eq!(
            embeddings.calls(),
            3,
            "the rules are embedded once for the profile version, each ask once"
        );

        case.body = chat("what is the weather like today");
        let unmatched = strategy.route(&case.cx()).await.unwrap();
        assert_eq!(
            unmatched.cause,
            Cause::HeuristicScorer,
            "an ask far from every rule is no match: the classifier decides"
        );
        assert_eq!(embeddings.calls(), 4);

        let other = Case::open(&world, semantic_profile(), None, chat(REFACTOR_ASK)).await;
        let decision = strategy.route(&other.cx()).await.unwrap();
        assert_eq!(decision.cause, Cause::SemanticKeywordMatch);
        assert_eq!(
            embeddings.calls(),
            6,
            "another profile embeds its own rules beside the first one's"
        );
    })
    .await;
}

#[tokio::test]
async fn a_semantic_rule_that_cannot_be_matched_leaves_the_classifier_to_decide() {
    bounded(async {
        let world = granted(&["cheap", "mid", "strong"]);

        let unwired = Case::open(&world, semantic_profile(), None, chat(REFACTOR_ASK)).await;
        let decision = ComplexityStrategy::new()
            .route(&unwired.cx())
            .await
            .unwrap();
        assert_eq!(
            decision.cause,
            Cause::HeuristicScorer,
            "without an embedding model the rules match nothing"
        );

        let rules_fail = Embeddings::new(|_| Err(SubCallError::Timeout));
        let rules_short = Embeddings::new(|texts| Ok(axes(&texts[..1])));
        let ask_fails = Embeddings::new(|texts| {
            if texts.len() == 2 {
                Ok(axes(texts))
            } else {
                Err(SubCallError::Timeout)
            }
        });
        for (embeddings, calls, logged) in [
            (rules_fail, 1, Some("semantic_keyword_rules_unavailable")),
            (rules_short, 1, None),
            (ask_fails, 2, Some("semantic_keyword_match_failed")),
        ] {
            let (logs, _guard) = capture_logs();
            let strategy = ComplexityStrategy::new().with_semantic_keywords(
                Arc::clone(&embeddings) as Arc<dyn Embedder>,
                Duration::from_secs(5),
            );
            let case = Case::open(&world, semantic_profile(), None, chat(REFACTOR_ASK)).await;

            let decision = strategy.route(&case.cx()).await.unwrap();

            assert_eq!(decision.cause, Cause::HeuristicScorer);
            assert_eq!(embeddings.calls(), calls);
            if let Some(event) = logged {
                assert!(logs.text().contains(event), "{}", logs.text());
            }
        }
    })
    .await;
}

/// The learned cells of one profile.
struct Cells(Vec<StoredCell>);

impl AdaptiveCellSource for Cells {
    fn cells<'a>(&'a self, _: RouterProfileId) -> BoxFuture<'a, Arc<Vec<StoredCell>>> {
        Box::pin(std::future::ready(Arc::new(self.0.clone())))
    }
}

#[tokio::test]
async fn the_adaptive_soft_floor_moves_the_request_to_the_unobserved_model_of_its_tier() {
    bounded(async {
        let world = granted(&["cheap", "alt", "mid", "strong"]);
        let config = complexity(json!({
            "tiers": { "SIMPLE": ["cheap", "alt"], "MEDIUM": "mid", "COMPLEX": "mid",
                       "REASONING": "strong" },
            "adaptive": true
        }));
        let case = Case::open(&world, config, None, chat("hello")).await;
        let observed = StoredCell {
            request_type: request_type::classify("hello"),
            model: "cheap".to_owned(),
            alpha_delta: 4.0,
            beta_delta: 1.0,
            total_samples: 5,
        };
        let strategy = ComplexityStrategy::new().with_adaptive(Arc::new(Cells(vec![observed])));

        let decision = strategy.route(&case.cx()).await.unwrap();

        assert_eq!(
            decision.target, "alt",
            "the placement picked cheap; the bandit explores the tier's model it has not observed"
        );
        assert_eq!(decision.tier.as_deref(), Some("SIMPLE"));
        assert_eq!(
            decision.response_headers,
            vec![(MODEL_HEADER.to_owned(), "alt".to_owned())]
        );

        assert!(
            matches!(
                ComplexityStrategy::new().route(&case.cx()).await,
                Err(SmartError::Config)
            ),
            "an adaptive profile without learned cells is unavailable"
        );
    })
    .await;
}

fn looping_tool_calls() -> Value {
    let call = |id: &str| {
        json!({ "role": "assistant", "content": null, "tool_calls": [{
            "id": id, "type": "function",
            "function": { "name": "read_file", "arguments": "{\"path\": \"a.rs\"}" }
        }] })
    };
    let result =
        |id: &str| json!({ "role": "tool", "tool_call_id": id, "content": "no such file" });
    json!({ "model": "auto", "messages": [
        { "role": "user", "content": "hello" },
        call("c1"), result("c1"),
        call("c2"), result("c2"),
        call("c3"), result("c3"),
    ] })
}

#[tokio::test]
async fn a_tool_loop_that_repeats_the_same_call_escalates_one_tier_when_stall_escalation_is_on() {
    bounded(async {
        let world = granted(&["cheap", "mid", "strong"]);
        let strategy = ComplexityStrategy::new();

        let watched = Case::open(
            &world,
            complexity(json!({ "tiers": tiers(), "stall_escalation_enabled": true })),
            None,
            looping_tool_calls(),
        )
        .await;
        let escalated = strategy.route(&watched.cx()).await.unwrap();
        assert_eq!(escalated.tier.as_deref(), Some("MEDIUM"));
        assert_eq!(escalated.target, "mid");

        let unwatched = Case::open(
            &world,
            complexity(json!({ "tiers": tiers() })),
            None,
            looping_tool_calls(),
        )
        .await;
        let kept = strategy.route(&unwatched.cx()).await.unwrap();
        assert_eq!(kept.tier.as_deref(), Some("SIMPLE"));
        assert_eq!(kept.target, "cheap");
    })
    .await;
}

#[tokio::test]
async fn with_the_classifier_unable_to_answer_the_plan_mode_floor_becomes_the_tier() {
    bounded(async {
        let world = granted(&["cheap", "mid", "strong"]);
        let config = complexity(json!({
            "tiers": tiers(),
            "classifier_type": "llm",
            "classifier_llm_config": { "model": "cls", "circuit_breaker_enabled": false },
            "classifier_fallback": "default_model",
            "plan_mode_min_tier": "COMPLEX"
        }));
        let mut body = chat("hello");
        body["tools"] = json!([{ "type": "function", "function": { "name": "exit_plan_mode" } }]);
        let case = Case::open(&world, config, Some("cheap"), body).await;
        let caller = Scripted::new(|_| Err(SubCallError::Timeout));
        let strategy = ComplexityStrategy::new().with_classifiers(classifiers(Arc::clone(&caller)));

        let decision = strategy.route(&case.cx()).await.unwrap();

        assert_eq!(caller.asked().len(), 1);
        assert_eq!(decision.tier.as_deref(), Some("COMPLEX"));
        assert_eq!(
            decision.target, "mid",
            "not the default target the fallback names"
        );
        assert_eq!(
            decision.classifier_failure,
            Some(ClassifierFailureReason::Timeout)
        );
        assert_eq!(decision.classifier_model.as_deref(), Some("cls"));
    })
    .await;
}

#[tokio::test]
async fn a_request_too_long_for_the_tier_window_moves_up_to_a_tier_that_holds_it() {
    bounded(async {
        let world = catalogued();
        let config = complexity(json!({
            "tiers": { "SIMPLE": "cheap", "MEDIUM": "mid", "COMPLEX": "mid", "REASONING": "mid" },
            "enable_context_window_escalation": true
        }));
        let long = json!({ "model": "auto", "messages": [
            { "role": "system", "content": "word ".repeat(3000) },
            { "role": "user", "content": "hello" }
        ] });
        let mut case = Case::open(&world, config, None, long).await;
        let (env, _fx) = started(world, "complexity_context_window", o200k()).await;
        let strategy = ComplexityStrategy::new().with_env(env);

        let moved = strategy.route(&case.cx()).await.unwrap();
        assert_eq!(moved.target, "mid");
        assert_eq!(moved.tier.as_deref(), Some("MEDIUM"));

        case.body = chat("hello");
        let kept = strategy.route(&case.cx()).await.unwrap();
        assert_eq!(
            kept.target, "cheap",
            "a short request is not counted and stays"
        );
        assert_eq!(kept.tier.as_deref(), Some("SIMPLE"));
    })
    .await;
}

#[tokio::test]
async fn a_profile_whose_every_target_the_caller_may_not_use_without_a_default_is_forbidden() {
    bounded(async {
        let mut world = World::new();
        world.ungranted_group("locked", Default::default());
        let config = complexity(json!({"tiers": {
            "SIMPLE": "locked", "MEDIUM": "locked", "COMPLEX": "locked", "REASONING": "locked"
        }}));
        let case = Case::open(&world, config, None, chat("hello")).await;

        let outcome = ComplexityStrategy::new().route(&case.cx()).await;

        assert!(matches!(outcome, Err(SmartError::Forbidden)));
    })
    .await;
}
