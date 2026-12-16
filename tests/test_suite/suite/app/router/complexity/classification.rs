//! The classifier types of the complexity router through the strategy (design §8.24.3): the
//! `heuristic_v2` predictor, `hybrid` over it, the logged fallback of a failed model classifier,
//! the images a vision classifier is shown, the capability and llm_v2 verdicts, and the profiles
//! no classifier can serve.

use std::sync::Arc;

use litellm_app::router::smart::complexity::ComplexityStrategy;
use litellm_app::router::smart::complexity::classifier::ClassifierReply;
use litellm_app::router::smart::hook::{SmartError, SmartStrategy};
use litellm_app::subcall::SubCallError;
use litellm_domain::smart_routing::decision::{Cause, ClassifierFailureReason};
use serde_json::{Value, json};

use super::world::{Case, Scripted, chat, classifiers, complexity};
use crate::app::router::fixture::World;
use crate::support::{bounded, capture_logs};

const NO_SIGNAL: &str = "zzz qqq xxx www vvv uuu ttt sss rrr ppp ooo nnn mmm lll kkk jjj iii hhh";
const LADDER: [&str; 4] = ["SIMPLE", "MEDIUM", "COMPLEX", "REASONING"];

fn world() -> World {
    let mut world = World::new();
    for name in ["cheap", "mid", "strong"] {
        world.group(name, Default::default());
    }
    world
}

/// A profile over `cheap`, `mid` and `strong` whose classifier model is `cls` without a
/// breaker, with `extra` on top.
fn profile(extra: Value) -> Value {
    let mut profile = json!({
        "tiers": { "SIMPLE": "cheap", "MEDIUM": "mid", "COMPLEX": "strong", "REASONING": "strong" },
        "classifier_llm_config": { "model": "cls", "circuit_breaker_enabled": false },
    });
    if let (Some(base), Some(extra)) = (profile.as_object_mut(), extra.as_object()) {
        base.extend(extra.clone());
    }
    profile
}

fn reply(text: String) -> Result<ClassifierReply, SubCallError> {
    Ok(ClassifierReply { text, cost: None })
}

#[tokio::test]
async fn the_heuristic_v2_classifier_predicts_a_tier_of_the_ladder_without_a_model_call() {
    bounded(async {
        let case = Case::open(
            &world(),
            complexity(profile(json!({ "classifier_type": "heuristic_v2" }))),
            None,
            chat("write a function that parses an ISO date"),
        )
        .await;

        let decision = ComplexityStrategy::new().route(&case.cx()).await.unwrap();

        assert_eq!(decision.cause, Cause::HeuristicV2);
        let tier = decision.tier.unwrap();
        assert!(LADDER.contains(&tier.as_str()), "{tier}");
    })
    .await;
}

#[tokio::test]
async fn hybrid_over_the_v2_predictor_decides_locally_or_falls_back_to_it() {
    bounded(async {
        let caller = Scripted::new(|_| Err(SubCallError::Timeout));
        let case = Case::open(
            &world(),
            complexity(profile(json!({
                "classifier_type": "hybrid",
                "local_heuristic": "heuristic_v2",
                "classifier_fallback": "heuristic"
            }))),
            None,
            chat(NO_SIGNAL),
        )
        .await;
        let strategy = ComplexityStrategy::new().with_classifiers(classifiers(Arc::clone(&caller)));

        let decision = strategy.route(&case.cx()).await.unwrap();

        let tier = decision.tier.clone().unwrap();
        assert!(LADDER.contains(&tier.as_str()), "{tier}");
        match decision.cause {
            Cause::HybridShortCircuit => assert!(caller.asked().is_empty()),
            Cause::ClassifierFallback => {
                assert_eq!(caller.asked().len(), 1);
                assert_eq!(
                    decision.classifier_failure,
                    Some(ClassifierFailureReason::Timeout)
                );
            }
            other => panic!("neither the local verdict nor its fallback: {other:?}"),
        }
    })
    .await;
}

#[tokio::test]
async fn a_failed_llm_classifier_is_logged_with_the_fallback_it_takes() {
    bounded(async {
        let (logs, _guard) = capture_logs();
        let caller = Scripted::new(|_| Err(SubCallError::Timeout));
        let case = Case::open(
            &world(),
            complexity(profile(json!({
                "classifier_type": "llm", "classifier_fallback": "heuristic"
            }))),
            None,
            chat("what is the capital of France"),
        )
        .await;
        let strategy = ComplexityStrategy::new().with_classifiers(classifiers(caller));

        let decision = strategy.route(&case.cx()).await.unwrap();

        assert_eq!(decision.cause, Cause::ClassifierFallback);
        assert_eq!(
            decision.classifier_failure,
            Some(ClassifierFailureReason::Timeout)
        );
        let text = logs.text();
        assert!(text.contains("classifier_failed"), "{text}");
        assert!(
            text.contains("Heuristic"),
            "the fallback taken is logged: {text}"
        );
    })
    .await;
}

#[tokio::test]
async fn a_custom_classifier_type_is_a_profile_no_strategy_can_serve() {
    bounded(async {
        let case = Case::open(
            &world(),
            complexity(profile(json!({ "classifier_type": "custom" }))),
            None,
            chat("hello"),
        )
        .await;
        let strategy =
            ComplexityStrategy::new().with_classifiers(classifiers(Scripted::answering("{}")));

        assert!(matches!(
            strategy.route(&case.cx()).await,
            Err(SmartError::Config)
        ));
    })
    .await;
}

fn image(name: &str) -> Value {
    json!({ "type": "image_url", "image_url": { "url": format!("data:image/png;base64,{name}") } })
}

#[tokio::test]
async fn a_vision_classifier_is_shown_the_newest_images_up_to_its_limit_and_text_alone_otherwise() {
    bounded(async {
        let caller = Scripted::answering(r#"{"tier": "MEDIUM"}"#);
        let config = complexity(profile(json!({
            "classifier_type": "llm",
            "classifier_llm_config": {
                "model": "cls", "circuit_breaker_enabled": false,
                "vision": { "enabled": true, "max_images": 1 }
            }
        })));
        let body = json!({ "model": "auto", "messages": [
            { "role": "user", "content": [{ "type": "text", "text": "an old picture" }, image("OLD")] },
            { "role": "assistant", "content": "noted" },
            { "role": "user", "content": [
                { "type": "text", "text": "compare these two" }, image("NEW1"), image("NEW2")
            ] }
        ] });
        let mut case = Case::open(&world(), config, None, body).await;
        let strategy = ComplexityStrategy::new().with_classifiers(classifiers(Arc::clone(&caller)));

        let decision = strategy.route(&case.cx()).await.unwrap();
        assert_eq!(decision.cause, Cause::LlmClassifier);
        assert_eq!(decision.target, "mid");

        case.body = chat("compare nothing");
        strategy.route(&case.cx()).await.unwrap();

        let asked = caller.asked();
        assert_eq!(asked.len(), 2);
        let parts = asked[0].user.as_array().expect("content parts with an image");
        assert_eq!(parts.len(), 2, "the text and one image: {parts:?}");
        assert_eq!(parts[0]["type"], "text");
        assert_eq!(parts[1], image("NEW1"));
        assert!(
            asked[1].user.is_string(),
            "a message without images is asked as text"
        );
    })
    .await;
}

fn capability_verdict(rule: &str, boundary: &str, p_solve: f64) -> String {
    json!({
        "crux": "what the task needs",
        "primary_rule": rule,
        "capability_boundary": boundary,
        "p_solve": p_solve
    })
    .to_string()
}

#[tokio::test]
async fn a_capability_verdict_routes_to_the_efficient_or_the_capable_tier_and_a_bad_one_is_logged()
{
    bounded(async {
        let caller = Scripted::new(|request| {
            let asked = request.user.as_str().unwrap_or_default();
            if asked.contains("prove") {
                reply(capability_verdict("LIM-1", "unsupported", 0.05))
            } else if asked.contains("garbled") {
                reply("not a verdict".to_owned())
            } else {
                reply(capability_verdict("SUP-1", "supported", 0.95))
            }
        });
        let config = complexity(profile(json!({
            "classifier_type": "capability",
            "capability_classifier_config": {
                "efficient_tier": "SIMPLE", "capable_tier": "COMPLEX", "base_threshold": 0.5
            }
        })));
        let mut case = Case::open(&world(), config, None, chat("rename this variable")).await;
        let strategy = ComplexityStrategy::new().with_classifiers(classifiers(caller));

        let easy = strategy.route(&case.cx()).await.unwrap();
        assert_eq!(easy.cause, Cause::CapabilityClassifier);
        assert_eq!(easy.tier.as_deref(), Some("SIMPLE"));
        assert_eq!(easy.target, "cheap");
        assert_eq!(easy.classifier_failure, None);

        case.body = chat("prove the conjecture for every case");
        let hard = strategy.route(&case.cx()).await.unwrap();
        assert_eq!(hard.cause, Cause::CapabilityClassifier);
        assert_eq!(hard.tier.as_deref(), Some("COMPLEX"));
        assert_eq!(hard.target, "strong");

        let (logs, _guard) = capture_logs();
        case.body = chat("a garbled answer comes back");
        let failed = strategy.route(&case.cx()).await.unwrap();
        assert_eq!(failed.cause, Cause::CapabilityClassifierFallback);
        assert_eq!(failed.tier.as_deref(), Some("COMPLEX"));
        let text = logs.text();
        assert!(
            text.contains("classifier_failed") && text.contains("capability"),
            "{text}"
        );
    })
    .await;
}

fn fuse_profile(efficient_tier: &str) -> Value {
    profile(json!({
        "classifier_type": "llm_v2",
        "tiers": { "SIMPLE": "cheap", "REASONING": "strong" },
        "llm_v2_config": {
            "efficient_tier": efficient_tier, "capable_tier": "REASONING",
            "efficient_profile_preset": "claude-haiku-4-5-v1",
            "capable_profile_preset": "claude-opus-5-v1",
            "harness_preset": "claude-code-v1", "max_quality_gap": 0.1
        }
    }))
}

fn fuse_verdict(efficient: f64, capable: f64) -> String {
    json!({
        "crux": "what the task needs",
        "demands": { "reasoning": "routine", "scope": "localized", "specification": "clear" },
        "verification": "relevant",
        "forecasts": {
            "efficient": { "likely_failure": "a missed edge case", "p_solve": efficient },
            "capable": { "likely_failure": "a missed edge case", "p_solve": capable }
        }
    })
    .to_string()
}

#[tokio::test]
async fn an_llm_v2_verdict_picks_the_efficient_solver_only_within_the_quality_gap() {
    bounded(async {
        let caller = Scripted::new(|request| {
            let asked = request.user.as_str().unwrap_or_default();
            if asked.contains("prove") {
                reply(fuse_verdict(0.2, 0.9))
            } else if asked.contains("garbled") {
                reply("not a verdict".to_owned())
            } else {
                reply(fuse_verdict(0.9, 0.92))
            }
        });
        let mut case = Case::open(
            &world(),
            complexity(fuse_profile("SIMPLE")),
            None,
            chat("rename this variable"),
        )
        .await;
        let strategy = ComplexityStrategy::new().with_classifiers(classifiers(caller));

        let close = strategy.route(&case.cx()).await.unwrap();
        assert_eq!(close.cause, Cause::LlmV2Classifier);
        assert_eq!(close.tier.as_deref(), Some("SIMPLE"));
        assert_eq!(close.target, "cheap");

        case.body = chat("prove the conjecture for every case");
        let apart = strategy.route(&case.cx()).await.unwrap();
        assert_eq!(apart.cause, Cause::LlmV2Classifier);
        assert_eq!(apart.tier.as_deref(), Some("REASONING"));
        assert_eq!(apart.target, "strong");

        let (logs, _guard) = capture_logs();
        case.body = chat("a garbled answer comes back");
        let failed = strategy.route(&case.cx()).await.unwrap();
        assert_eq!(failed.cause, Cause::LlmV2Fallback);
        let text = logs.text();
        assert!(
            text.contains("classifier_failed") && text.contains("llm_v2"),
            "{text}"
        );
    })
    .await;
}

#[tokio::test]
async fn an_llm_v2_profile_whose_solver_tier_has_no_model_is_unavailable_and_asks_nobody() {
    bounded(async {
        let caller = Scripted::answering("{}");
        let case = Case::open(
            &world(),
            complexity(fuse_profile("MEDIUM")),
            None,
            chat("rename this variable"),
        )
        .await;
        let strategy = ComplexityStrategy::new().with_classifiers(classifiers(Arc::clone(&caller)));

        assert!(matches!(
            strategy.route(&case.cx()).await,
            Err(SmartError::Config)
        ));
        assert!(caller.asked().is_empty());
    })
    .await;
}
