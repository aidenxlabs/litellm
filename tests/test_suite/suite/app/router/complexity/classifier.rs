//! The classifier calls of the complexity router (design §8.24.3): what a caller that only
//! answers chat says to a SystemOne question or a compaction request, the breaker around a call
//! (a cancelled call hands its probe back, the injected clock, a record the store refuses), the
//! classifier's context payload, the late-bound caller, and the subcall runner as the caller (a
//! SystemOne question, a chat classifier with its reasoning effort and a compaction request through
//! the pipeline rig, whose typed stubs are the upstream).

use std::sync::Arc;
use std::time::{Duration, Instant};

use litellm_app::plugins::runtime::Late;
use litellm_app::router::smart::complexity::classifier::{
    BreakerSetting, ClassifierCaller, ClassifierFailure, ClassifierReply, ClassifierRequest,
    Classifiers, DecisionRequest, SummaryRequest, context_payload,
};
use litellm_app::subcall::{SubCallError, SubCallParent};
use litellm_domain::admission::models::ModelGroupKind;
use litellm_domain::billing::UsageOrigin;
use litellm_domain::router::policy::{DeploymentParams, UnsupportedPolicy};
use litellm_domain::smart_routing::complexity::post::reminder_markers;
use litellm_domain::smart_routing::decision::ClassifierFailureReason;
use litellm_domain::smart_routing::profile::ComplexityCfg;
use litellm_ports::smart_state::{BreakerKey, SmartStateError};
use litellm_protocol::Extra;
use litellm_test_suite::tenant::GroupPolicy;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use super::world::{Breakers, Scripted};
use crate::app::admission::e2e::Setup;
use crate::app::inference::images::media_group;
use crate::app::inference::rig::{STUB, closed_base};
use crate::app::router::fixture::World;
use crate::app::subcall::{parent_of, runner, stocked};
use crate::support::{bounded, capture_logs};

/// The model the media stub answers SystemOne questions for.
const DECISIONS_MODEL: &str = "perplexity/pplx-decider-v1.2";
/// The model the chat stub serves the compaction request on, bridged from Messages.
const CHAT_MODEL: &str = "gpt-4o";

fn parent() -> SubCallParent {
    SubCallParent {
        principal: Arc::new(World::new().principal()),
        request_id: None,
        origin: UsageOrigin::RouterClassifier,
        cancel: CancellationToken::new(),
        deadline: Instant::now() + Duration::from_secs(30),
    }
}

fn request() -> ClassifierRequest {
    ClassifierRequest {
        group: "cls".to_owned(),
        system: "name the tier".to_owned(),
        user: json!("hello"),
        response_format: None,
        max_tokens: Some(16),
        reasoning_effort: None,
        timeout: Duration::from_secs(5),
    }
}

fn decision_request() -> DecisionRequest {
    DecisionRequest {
        group: "cls".to_owned(),
        body: Extra::new(),
        timeout: Duration::from_secs(5),
    }
}

fn summary_request() -> SummaryRequest {
    SummaryRequest {
        group: "compactor".to_owned(),
        body: Extra::new(),
        timeout: Duration::from_secs(5),
    }
}

fn setting() -> BreakerSetting {
    BreakerSetting {
        key: BreakerKey {
            org: "org".to_owned(),
            profile: "profile".to_owned(),
            classifier_group: "cls".to_owned(),
        },
        cooldown_ms: 1000,
    }
}

#[tokio::test]
async fn a_caller_that_only_answers_chat_fails_a_decision_and_a_summary() {
    bounded(async {
        let classifiers = Classifiers::new(Scripted::answering("{}"), Breakers::closed());

        let decided = classifiers
            .decide(None, &parent(), &decision_request())
            .await;
        assert_eq!(decided, Err(ClassifierFailure::Error));

        let summarized = classifiers.summarize(&parent(), &summary_request()).await;
        assert!(
            matches!(
                summarized,
                Err(SubCallError::Internal("compaction_unsupported"))
            ),
            "{summarized:?}"
        );
    })
    .await;
}

#[tokio::test]
async fn a_cancelled_classifier_call_hands_its_probe_back_and_reads_as_cancelled() {
    bounded(async {
        let breakers = Breakers::closed();
        let classifiers = Classifiers::new(
            Scripted::new(|_| Err(SubCallError::Cancelled)),
            Arc::<Breakers>::clone(&breakers),
        );

        let outcome = classifiers
            .call(Some(&setting()), &parent(), &request())
            .await;

        assert_eq!(outcome, Err(ClassifierFailure::Cancelled));
        assert_eq!(
            ClassifierFailure::Cancelled.reason(),
            ClassifierFailureReason::Cancelled
        );
        let seen = breakers.seen();
        assert_eq!(seen.len(), 2, "{seen:?}");
        assert_eq!(seen[1], "release", "neither a success nor a failure");
    })
    .await;
}

#[tokio::test]
async fn the_breaker_reads_the_injected_clock_and_a_refused_record_is_only_logged() {
    bounded(async {
        let (logs, _guard) = capture_logs();
        let breakers = Breakers::new(Ok(Some(7)), Err(SmartStateError::Unavailable));
        let classifiers = Classifiers::new(
            Scripted::answering("{\"tier\": \"SIMPLE\"}"),
            Arc::<Breakers>::clone(&breakers),
        )
        .with_clock(|| 42_000);

        let reply = classifiers
            .call(Some(&setting()), &parent(), &request())
            .await;

        assert_eq!(
            reply,
            Ok(ClassifierReply {
                text: "{\"tier\": \"SIMPLE\"}".to_owned(),
                cost: None
            }),
            "the answer stands although its record failed"
        );
        assert_eq!(
            breakers.seen(),
            vec!["acquire@42000".to_owned(), "success".to_owned()]
        );
        let text = logs.text();
        assert!(text.contains("classifier_breaker_record_failed"), "{text}");
    })
    .await;
}

fn context_cfg(window: u32) -> ComplexityCfg {
    serde_json::from_value(json!({
        "tiers": { "SIMPLE": "s", "MEDIUM": "m", "COMPLEX": "c", "REASONING": "r" },
        "classifier_context_window_size": window
    }))
    .unwrap()
}

#[test]
fn the_context_payload_keeps_only_as_many_earlier_turns_as_the_window_allows() {
    let messages = [
        json!({ "role": "user", "content": "the oldest ask" }),
        json!({ "role": "user", "content": "the earlier ask" }),
        json!({ "role": "user", "content": "the current ask" }),
    ];

    let two = context_cfg(2);
    let payload = context_payload(&two, &messages, &reminder_markers(&two));
    assert!(
        payload.contains("Earlier turns:\nuser: the earlier ask"),
        "{payload}"
    );
    assert!(!payload.contains("the oldest ask"), "{payload}");
    assert!(
        payload.ends_with("Current message:\nthe current ask"),
        "{payload}"
    );

    let one = context_cfg(1);
    let alone = context_payload(&one, &messages, &reminder_markers(&one));
    assert_eq!(alone, "Current message:\nthe current ask");
}

#[tokio::test]
async fn a_late_caller_refuses_every_call_until_bound_and_then_delegates() {
    bounded(async {
        let late: Late<dyn ClassifierCaller> = Late::default();
        let parent = parent();

        let unbound = ClassifierCaller::call(&late, &parent, &request()).await;
        assert!(matches!(unbound, Err(SubCallError::Internal("not_ready"))));
        let unbound = ClassifierCaller::decide(&late, &parent, &decision_request()).await;
        assert!(matches!(unbound, Err(SubCallError::Internal("not_ready"))));
        let unbound = ClassifierCaller::summarize(&late, &parent, &summary_request()).await;
        assert!(matches!(unbound, Err(SubCallError::Internal("not_ready"))));

        let caller = Scripted::answering("{}");
        late.bind(Arc::clone(&caller) as Arc<dyn ClassifierCaller>);

        let answered = ClassifierCaller::call(&late, &parent, &request()).await;
        assert!(matches!(answered, Ok(ClassifierReply { ref text, .. }) if text == "{}"));
        assert_eq!(caller.asked(), vec![request()]);
        let delegated = ClassifierCaller::decide(&late, &parent, &decision_request()).await;
        assert!(matches!(
            delegated,
            Err(SubCallError::Internal("decisions_unsupported"))
        ));
        let delegated = ClassifierCaller::summarize(&late, &parent, &summary_request()).await;
        assert!(matches!(
            delegated,
            Err(SubCallError::Internal("compaction_unsupported"))
        ));
    })
    .await;
}

#[tokio::test]
async fn the_subcall_runner_asks_a_systemone_question_and_a_chat_classifier_with_its_effort() {
    bounded(async {
        let mut rig = stocked("cx_classifier_runner_asks", Setup::default()).await;
        media_group(&mut rig, "dec", DECISIONS_MODEL, 1).await;
        let parent = parent_of(&rig, UsageOrigin::User).await;
        let runner = runner(&rig);

        let decided = ClassifierCaller::decide(
            &runner,
            &parent,
            &DecisionRequest {
                group: "dec".to_owned(),
                body: serde_json::from_value(json!({
                    "state": "the ticket",
                    "questions": { "urgent": { "type": "noul", "instructions": "Is it urgent?" } },
                }))
                .unwrap(),
                timeout: Duration::from_secs(30),
            },
        )
        .await
        .unwrap();
        assert_eq!(decided.response["answers"]["urgent"]["type"], "noul");
        assert_eq!(rig.stub_media.calls(), 1);

        let asked = ClassifierRequest {
            group: "chat".to_owned(),
            reasoning_effort: Some(json!("low")),
            timeout: Duration::from_secs(30),
            ..request()
        };
        ClassifierCaller::call(&runner, &parent, &asked)
            .await
            .unwrap();
        let seen = rig.stub.seen.lock().unwrap().last().cloned().unwrap();
        assert_eq!(seen.reasoning_effort.as_deref(), Some("low"));
        rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn the_subcall_runner_sends_a_compaction_request_and_reads_the_summary_back() {
    bounded(async {
        let mut rig = stocked("cx_classifier_runner_summarizes", Setup::default()).await;
        let compactor = rig
            .group_granted(
                "compactor",
                ModelGroupKind::Exact,
                GroupPolicy::default(),
                true,
            )
            .await;
        let dropping = DeploymentParams {
            unsupported_params: UnsupportedPolicy::Drop,
            ..DeploymentParams::default()
        };
        rig.deployment_with(compactor, STUB, closed_base(), CHAT_MODEL, &dropping)
            .await;
        rig.publish().await;
        let parent = parent_of(&rig, UsageOrigin::User).await;

        let summarized = ClassifierCaller::summarize(
            &runner(&rig),
            &parent,
            &SummaryRequest {
                group: "compactor".to_owned(),
                body: serde_json::from_value(json!({
                    "max_tokens": 512,
                    "messages": [{"role": "user", "content": "the older history"}],
                }))
                .unwrap(),
                timeout: Duration::from_secs(30),
            },
        )
        .await
        .unwrap();

        assert_eq!(
            summarized.response["role"], "assistant",
            "{}",
            summarized.response
        );
        let sent = serde_json::to_string(rig.stub.seen.lock().unwrap().last().unwrap()).unwrap();
        assert!(sent.contains("the older history"), "{sent}");
        rig.close().await;
    })
    .await;
}
