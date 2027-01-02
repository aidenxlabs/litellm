//! The priority queue inside the pipeline (design §8.24.8): the class admission of a call runs
//! first, then the call waits in the group's queue, and the response says so. The tag routing
//! User-Agent rule works without any request log.

use std::num::NonZeroU64;
use std::time::{Duration, Instant};

use litellm_app::error::AppError;
use litellm_domain::admission::models::ModelGroupKind;
use litellm_domain::router::UpstreamErrorClass;
use litellm_domain::router::health::HealthState;
use litellm_domain::router::policy::{DeploymentParams, RoutingPolicy};
use litellm_domain::router::priority_queue::QueueLimits;
use litellm_ports::health::HealthKey;
use litellm_test_suite::tenant::GroupPolicy;
use litellm_test_suite::wait;
use serde_json::json;

use super::rig::{OPENAI_STUB, Rig, STUB, closed_base};
use super::success::PRICED_MODEL;
use crate::app::admission::e2e::Setup;
use crate::support::bounded;

fn limits() -> QueueLimits {
    QueueLimits {
        max_len: 10,
        max_per_principal: 10,
        member_ttl: Duration::from_secs(30),
        poll: Duration::from_millis(50),
        default_priority: 5,
    }
}

pub(super) fn cooling_for(ms: u64) -> GroupPolicy {
    let mut routing = RoutingPolicy::default();
    routing.retry.base_ms = 1;
    routing.retry.max_ms = 1;
    routing.cooldown.cooldown_ms = NonZeroU64::new(ms).unwrap();
    // A group with one deployment is never cooled by a bare 429 (§8.3 rule 2 needs a non-single
    // group); a per-class allowance of zero makes the first rate limit trip it.
    routing
        .cooldown
        .allowed_fails_per_class
        .insert(UpstreamErrorClass::RateLimited, 0);
    GroupPolicy {
        routing,
        ..GroupPolicy::default()
    }
}

fn once(model: &str) -> serde_json::Value {
    json!({"model": model, "messages": [{"role": "user", "content": "hi"}],
           "litellm": {"num_retries": 0}})
}

#[tokio::test]
async fn both_class_admission_and_priority_queue_apply_in_that_order() {
    bounded(async {
        let mut rig = Rig::open_queued("inf_queue_order", Setup::default(), limits()).await;
        let group = rig
            .group("queued", ModelGroupKind::Exact, cooling_for(900))
            .await;
        let deployment = rig
            .deployment(group, STUB, closed_base(), PRICED_MODEL)
            .await;
        rig.publish().await;

        // A rate limit from the only deployment cools it down.
        *rig.stub.fail.lock().unwrap() = Some(litellm_ports::provider::UpstreamError {
            class: UpstreamErrorClass::RateLimited,
            status: Some(429),
            provider_code: None,
            retry_after: None,
            sent: true,
        });
        assert!(matches!(
            rig.call(once("queued"), &[]).await,
            Err(AppError::Upstream(_))
        ));
        *rig.stub.fail.lock().unwrap() = None;
        rig.health.flush().await;
        let (health, key) = (
            &rig.health,
            HealthKey {
                deployment,
                captured: None,
                org: Some(rig.stack.fx.org),
            },
        );
        let key = &key;
        wait::until(
            "the deployment to be cooling down",
            Duration::from_secs(10),
            move || async move {
                matches!(health.state(key).await, HealthState::CoolingDown { .. })
            },
        )
        .await;

        let admitted_before = rig.plans.lock().unwrap().len();
        let call = rig.call(once("queued"), &[]);
        let watch = async {
            // Within 400 ms, while the deployment still cools for 900 ms.
            wait::until(
                "the call to be admitted while it waits in the queue",
                Duration::from_millis(400),
                || std::future::ready(rig.plans.lock().unwrap().len() > admitted_before),
            )
            .await;
            rig.plans.lock().unwrap().len()
        };
        let (response, admitted_while_waiting) = tokio::join!(call, watch);
        // The call was admitted (its class share judged) before it queued: its plan is
        // recorded while it still waits for the cooling deployment.
        assert_eq!(admitted_while_waiting, admitted_before + 1);
        let response = response.expect("served once the deployment recovered");
        assert!(response.headers.prioritized);
        rig.close().await;
    })
    .await;
}

/// Brings what the router saw of the deployments to their health at once, until dropped.
async fn keep_health_current<T>(rig: &Rig) -> T {
    loop {
        rig.health.flush().await;
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// A call waits in the queue for a deployment it has not tried. One that failed it and cools down is
/// not waited for: the fallback answers.
#[tokio::test]
async fn a_retry_does_not_queue_for_the_deployment_that_failed_the_call() {
    bounded(async {
        let mut rig = Rig::open_queued("inf_queue_retry", Setup::default(), limits()).await;
        let backup = rig
            .group("backup", ModelGroupKind::Exact, GroupPolicy::default())
            .await;
        rig.deployment(backup, OPENAI_STUB, closed_base(), PRICED_MODEL)
            .await;
        let mut alone = cooling_for(8_000);
        alone.routing.retry.base_ms = 200;
        alone.routing.retry.max_ms = 200;
        alone.routing.fallbacks.generic = vec![backup];
        let group = rig.group("alone", ModelGroupKind::Exact, alone).await;
        rig.deployment(group, STUB, closed_base(), PRICED_MODEL)
            .await;
        rig.publish().await;
        *rig.stub.fail.lock().unwrap() = Some(litellm_ports::provider::UpstreamError {
            class: UpstreamErrorClass::RateLimited,
            status: Some(429),
            provider_code: None,
            retry_after: None,
            sent: true,
        });

        let started = Instant::now();
        let body = json!({"model": "alone", "messages": [{"role": "user", "content": "hi"}]});
        let served = tokio::select! {
            served = rig.call(body, &[]) => served,
            served = keep_health_current(&rig) => served,
        };
        let served = served.expect("the fallback answers");
        assert_eq!(served.headers.model_group, "backup");
        assert!(!served.headers.prioritized);
        assert!(
            started.elapsed() < Duration::from_secs(4),
            "the call waited {:?} for a deployment that cools down",
            started.elapsed()
        );
        rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn the_user_agent_regex_rule_matches_with_no_request_log() {
    bounded(async {
        let mut rig = Rig::open(
            "inf_tag_user_agent",
            Setup {
                key_allowed_tags: vec!["platinum".to_owned()],
                tags: vec![("platinum".to_owned(), None)],
                ..Setup::default()
            },
        )
        .await;
        let group = rig
            .group("agents", ModelGroupKind::Exact, GroupPolicy::default())
            .await;
        rig.deployment(group, STUB, closed_base(), PRICED_MODEL)
            .await;
        let by_agent = DeploymentParams {
            tag_routing: litellm_domain::router::policy::DeploymentTagRouting {
                tag_regex: vec!["curl/.*".to_owned()].into(),
                ..Default::default()
            },
            ..DeploymentParams::default()
        };
        let curl_only = rig
            .deployment_with(group, STUB, closed_base(), PRICED_MODEL, &by_agent)
            .await;
        rig.publish().await;
        let body = json!({"model": "agents", "messages": [{"role": "user", "content": "hi"}],
                          "litellm": {"tags": ["platinum"]}});
        // The rig has no request log; the header alone reaches the routing rule.
        let response = rig
            .call(body.clone(), &[("user-agent", "curl/8.1")])
            .await
            .expect("the pattern matched the User-Agent");
        assert_eq!(response.headers.deployment, Some(curl_only));
        let refused = rig.call(body, &[("user-agent", "firefox")]).await;
        assert!(refused.is_err(), "no tag, no pattern match, no default");
        rig.close().await;
    })
    .await;
}
