//! `CallPipeline` over the real admission stack (plan Task 21; design §4.2, §4.3, §8.4): every
//! upstream is a closed port or a `FaultProxy` that records the request and resets, so no case
//! needs a provider response.

use std::sync::atomic::Ordering;
use std::time::Duration;

use litellm_app::admission::AdmissionFailure;
use litellm_app::auth::Credentials;
use litellm_app::error::AppError;
use litellm_app::router::{RouterError, group_deployments};
use litellm_domain::admission::models::{ModelGroupKind, WildcardPolicy};
use litellm_domain::controls::ControlError;
use litellm_domain::cost::bound::PRICE_MISSING;
use litellm_domain::ids::{DeploymentId, ModelGroupId, RequestId};
use litellm_domain::limits::{Budget, BudgetPeriod, LimitScope, ScopeKind};
use litellm_domain::money::Money;
use litellm_domain::router::UpstreamErrorClass;
use litellm_domain::router::affinity::AffinityMode;
use litellm_domain::router::policy::{AffinityPolicy, RoutingPolicy};
use litellm_domain::router::retry::RetryPolicy;
use litellm_infra_postgres::ids::to_uuid;
use litellm_infra_postgres::revision::bump;
use litellm_ports::config::ConfigScope;
use litellm_ports::provider::UpstreamError;
use litellm_test_suite::faults::{Fault, FaultProxy};
use litellm_test_suite::http_fixture::HttpFixture;
use litellm_test_suite::tenant::GroupPolicy;
use serde_json::{Value, json};

use super::rig::{Rig, STUB, base_of, chat, closed_base, closed_port};
use super::success::PRICED_MODEL;
use crate::app::admission::e2e::{Setup, policy, rates};
use crate::infra_postgres::billing::{money, monthly};
use crate::support::bounded;

/// A group policy whose retries wait 1 ms.
fn quick(edit: impl FnOnce(&mut RoutingPolicy)) -> GroupPolicy {
    let mut routing = RoutingPolicy {
        retry: RetryPolicy {
            base_ms: 1,
            max_ms: 1,
            ..RetryPolicy::default()
        },
        ..RoutingPolicy::default()
    };
    edit(&mut routing);
    GroupPolicy {
        routing,
        ..GroupPolicy::default()
    }
}

async fn recorder() -> FaultProxy {
    FaultProxy::start(
        format!("127.0.0.1:{}", closed_port()).parse().unwrap(),
        Fault::CaptureThenReset,
    )
    .await
    .unwrap()
}

/// The JSON body of a request a `FaultProxy` recorded.
fn body_of(request: &[u8]) -> Value {
    let at = request
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .unwrap()
        + 4;
    serde_json::from_slice(&request[at..]).unwrap()
}

#[tokio::test]
async fn affinity_read_concurrent_with_admission() {
    bounded(async {
        let mut rig = Rig::open("inf_affinity", Setup::default()).await;
        let group = rig
            .group(
                "affine",
                ModelGroupKind::Exact,
                quick(|routing| {
                    routing.affinity = Some(AffinityPolicy {
                        mode: AffinityMode::Key,
                        ttl_s: 60.try_into().unwrap(),
                        prefix_messages: 1.try_into().unwrap(),
                    });
                    routing.retry.per_class.clear();
                }),
            )
            .await;
        rig.deployment(group, "mistral", closed_base(), "mistral-small-latest")
            .await;
        rig.publish().await;
        rig.admit_delay.store(300, Ordering::SeqCst);
        rig.affinity_delay.store(300, Ordering::SeqCst);
        let started = std::time::Instant::now();
        let outcome = rig.call(chat("affine"), &[]).await;
        assert!(matches!(outcome, Err(AppError::Upstream(_))), "{outcome:?}");
        let admit = rig.admit_window.lock().unwrap().unwrap();
        let affinity = rig.affinity_window.lock().unwrap().unwrap();
        assert!(
            admit.0 < affinity.1 && affinity.0 < admit.1,
            "admission {admit:?} and the affinity read {affinity:?} must overlap"
        );
        assert!(
            admit
                .1
                .max(affinity.1)
                .duration_since(admit.0.min(affinity.0))
                < Duration::from_millis(550),
            "two 300 ms calls ran one after the other: {:?}",
            started.elapsed()
        );
        rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn wildcard_group_resolves_through_auth() {
    bounded(async {
        let mut rig = Rig::open("inf_wildcard", Setup::default()).await;
        let group = rig.wildcard("mistral/*", WildcardPolicy::default()).await;
        let proxy = recorder().await;
        rig.deployment(group, "mistral", base_of(proxy.addr()), "{capture}")
            .await;
        rig.publish().await;
        let outcome = rig
            .call(
                json!({"model": "mistral/mistral-small-latest", "max_tokens": 5,
                       "messages": [{"role": "user", "content": "hi"}],
                       "litellm": {"num_retries": 0}}),
                &[],
            )
            .await;
        assert!(matches!(outcome, Err(AppError::Upstream(_))), "{outcome:?}");
        let captured = proxy.captured_requests();
        assert_eq!(captured.len(), 1);
        assert_eq!(body_of(&captured[0])["model"], "mistral-small-latest");
        rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn litellm_object_never_reaches_upstream() {
    bounded(async {
        let mut rig = Rig::open("inf_litellm", Setup::default()).await;
        let group = rig
            .group("plain", ModelGroupKind::Exact, quick(|_| {}))
            .await;
        let proxy = recorder().await;
        rig.deployment(
            group,
            "mistral",
            base_of(proxy.addr()),
            "mistral-small-latest",
        )
        .await;
        rig.publish().await;
        let outcome = rig
            .call(
                json!({"model": "plain", "max_tokens": 5,
                       "messages": [{"role": "user", "content": "hi"}],
                       "litellm": {"num_retries": 0, "spend_metadata": {"a": 1}}}),
                &[],
            )
            .await;
        match outcome {
            Err(AppError::Upstream(error)) => {
                assert_eq!(error.class, UpstreamErrorClass::Connection);
            }
            other => panic!("{other:?}"),
        }
        let captured = proxy.captured_requests();
        assert_eq!(captured.len(), 1, "one attempt reached the recorder");
        let body = body_of(&captured[0]);
        assert!(body.get("litellm").is_none(), "{body}");
        assert_eq!(body["max_tokens"], 5);
        let sent = String::from_utf8_lossy(&captured[0]).to_string();
        let (_, body_text) = sent.split_once("\r\n\r\n").unwrap();
        assert!(!body_text.contains("litellm"), "{body_text}");
        rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn connection_refused_retries_then_falls_back() {
    bounded(async {
        let mut rig = Rig::open("inf_fallback", Setup::default()).await;
        let second = rig
            .group("second", ModelGroupKind::Exact, quick(|_| {}))
            .await;
        rig.deployment(second, "mistral", closed_base(), "mistral-small-latest")
            .await;
        let first = rig
            .group(
                "first",
                ModelGroupKind::Exact,
                quick(|routing| routing.fallbacks.generic = vec![second]),
            )
            .await;
        rig.deployment(first, "mistral", closed_base(), "mistral-small-latest")
            .await;
        rig.deployment(first, "mistral", closed_base(), "mistral-small-latest")
            .await;
        rig.publish().await;
        let inbound = rig.inbound(chat("first"), &[]);
        let request: RequestId = inbound.request_id;
        let outcome = rig.pipe.run(inbound).await;
        match outcome {
            Err(AppError::Upstream(error)) => {
                assert_eq!(error.class, UpstreamErrorClass::Connection);
                assert!(!error.sent);
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(
            rig.attempts(request).await,
            (6, 5),
            "attempts 0..5, one operation each"
        );
        assert_eq!(rig.stack.in_state("settled").await, 6);
        let plans = rig.plans.lock().unwrap().clone();
        assert_eq!(
            plans.iter().map(|p| p.served_group).collect::<Vec<_>>(),
            [first, first, first, second, second, second],
            "each group is tried once and twice again, whatever the number of its deployments"
        );
        assert_eq!(
            plans
                .iter()
                .map(|p| p.ops[0].key.attempt_index)
                .collect::<Vec<_>>(),
            [0, 1, 2, 3, 4, 5]
        );
        assert_eq!(
            plans[0].deployment, None,
            "attempt 0 is admitted before routing"
        );
        assert!(plans[1..].iter().all(|plan| plan.deployment.is_some()));
        assert!(rig.metrics.render().contains("litellm_fallbacks_total{"));
        rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn a_group_of_one_deployment_is_tried_as_often_as_set() {
    bounded(async {
        let mut rig = Rig::open("inf_lone_retries", Setup::default()).await;
        let lone = rig
            .group(
                "lone",
                ModelGroupKind::Exact,
                quick(|routing| {
                    routing.retry.per_class = [(UpstreamErrorClass::Server, 1)].into();
                }),
            )
            .await;
        rig.deployment(lone, STUB, closed_base(), PRICED_MODEL)
            .await;
        rig.publish().await;
        // A message that is no message: the stub fails that call as a server error.
        let unreadable = || json!("no message");
        rig.stub.answers.lock().unwrap().push_back(unreadable());
        let served = rig.call(chat("lone"), &[]).await.unwrap();
        assert_eq!(served.status, 200);
        assert!(!served.headers.fallback);
        assert_eq!(rig.stub.calls.load(Ordering::SeqCst), 2);
        assert_eq!(rig.plans.lock().unwrap().len(), 2, "each on its own ticket");
        rig.stub
            .answers
            .lock()
            .unwrap()
            .extend([unreadable(), unreadable(), unreadable()]);
        let failed = rig.call(chat("lone"), &[]).await;
        assert!(
            matches!(&failed, Err(AppError::Upstream(error)) if error.class == UpstreamErrorClass::Server),
            "{failed:?}"
        );
        assert_eq!(
            rig.stub.calls.load(Ordering::SeqCst),
            4,
            "one retry and no more"
        );
        assert_eq!(rig.stack.in_state("settled").await, 4);
        rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn another_deployment_is_still_tried_first() {
    bounded(async {
        let mut rig = Rig::open("inf_retry_order", Setup::default()).await;
        let pair = rig
            .group("pair", ModelGroupKind::Exact, quick(|_| {}))
            .await;
        let proxies = [recorder().await, recorder().await];
        for proxy in &proxies {
            rig.deployment(
                pair,
                "mistral",
                base_of(proxy.addr()),
                "mistral-small-latest",
            )
            .await;
        }
        rig.publish().await;
        let asked = || {
            proxies
                .each_ref()
                .map(|proxy| proxy.captured_requests().len())
        };
        let mut body = chat("pair");
        body["litellm"] = json!({"num_retries": 1});
        let once = rig.call(body, &[]).await;
        assert!(matches!(once, Err(AppError::Upstream(_))), "{once:?}");
        assert_eq!(asked(), [1, 1], "the retry goes to the one not tried yet");
        let twice = rig.call(chat("pair"), &[]).await;
        assert!(matches!(twice, Err(AppError::Upstream(_))), "{twice:?}");
        let mut total = asked();
        total.sort_unstable();
        assert_eq!(total, [2, 3], "the third attempt returns to one of them");
        rig.close().await;
    })
    .await;
}

/// The statuses are ones a lone deployment is not cooled down for, so only the call itself keeps
/// off it.
#[tokio::test]
async fn a_refused_credential_or_account_is_not_asked_again() {
    bounded(async {
        let mut rig = Rig::open("inf_refused_retries", Setup::default()).await;
        let lone = rig
            .group(
                "lone",
                ModelGroupKind::Exact,
                quick(|routing| {
                    routing.retry.per_class = [
                        (UpstreamErrorClass::Auth, 2),
                        (UpstreamErrorClass::PaymentRequired, 2),
                    ]
                    .into();
                }),
            )
            .await;
        rig.deployment(lone, STUB, closed_base(), PRICED_MODEL)
            .await;
        rig.publish().await;
        for (calls, class, status) in [
            (1, UpstreamErrorClass::Auth, 403),
            (2, UpstreamErrorClass::PaymentRequired, 402),
        ] {
            *rig.stub.fail.lock().unwrap() = Some(UpstreamError {
                class,
                status: Some(status),
                provider_code: None,
                retry_after: None,
                sent: true,
            });
            let refused = rig.call(chat("lone"), &[]).await;
            assert!(
                matches!(&refused, Err(AppError::Upstream(error)) if error.class == class),
                "{refused:?}"
            );
            assert_eq!(rig.stub.calls.load(Ordering::SeqCst), calls, "{class:?}");
        }
        rig.close().await;
    })
    .await;
}

/// Sets the administrative state of `deployment`; the next publication carries it.
async fn set_state(rig: &Rig, deployment: DeploymentId, state: &str) {
    sqlx::query!(
        "UPDATE deployments SET admin_state = $2 WHERE id = $1",
        to_uuid(deployment.ulid()),
        state
    )
    .execute(rig.pg())
    .await
    .unwrap();
}

/// A group `primary` whose only deployment is switched off, in front of `backup` when there is
/// one.
pub(super) async fn switched_off(
    rig: &Rig,
    backup: Option<ModelGroupId>,
) -> (ModelGroupId, DeploymentId) {
    let primary = rig
        .group(
            "primary",
            ModelGroupKind::Exact,
            quick(|routing| routing.fallbacks.generic = backup.into_iter().collect()),
        )
        .await;
    let deployment = rig
        .deployment(primary, STUB, closed_base(), PRICED_MODEL)
        .await;
    set_state(rig, deployment, "disabled").await;
    (primary, deployment)
}

pub(super) async fn stub_backup(rig: &Rig) -> ModelGroupId {
    let backup = rig
        .group("backup", ModelGroupKind::Exact, quick(|_| {}))
        .await;
    rig.deployment(backup, STUB, closed_base(), PRICED_MODEL)
        .await;
    backup
}

/// A team whose hard budget is `limit`.
pub(super) fn hard(limit: &str) -> Setup {
    Setup {
        team_policy: Some(policy(Some(monthly(limit)), None)),
        ..Setup::default()
    }
}

#[tokio::test]
async fn a_group_without_a_deployment_is_answered_by_its_fallback_at_the_fallbacks_own_cap() {
    bounded(async {
        let mut rig = Rig::open("inf_off_served", Setup::default()).await;
        let backup = stub_backup(&rig).await;
        let (primary, _) = switched_off(&rig, Some(backup)).await;
        rig.publish().await;
        let served = rig.call(chat("primary"), &[]).await.unwrap();
        assert_eq!(served.status, 200);
        assert!(served.headers.fallback);
        assert_eq!(served.headers.model_group, "backup");
        rig.call(chat("backup"), &[]).await.unwrap();
        let plans = rig.plans.lock().unwrap().clone();
        assert_eq!(
            plans
                .iter()
                .map(|plan| plan.served_group)
                .collect::<Vec<_>>(),
            [primary, backup, backup]
        );
        assert_eq!(plans[0].ops[0].bound.amount, Money::ZERO);
        let (fallen, direct) = (&plans[1], &plans[2]);
        assert!(fallen.max_output > 0);
        assert_eq!(fallen.max_output, direct.max_output);
        assert_eq!(fallen.ops[0].bound.amount, direct.ops[0].bound.amount);
        rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn a_hard_budget_lets_a_group_without_a_deployment_reach_its_fallback_on_a_reservation() {
    bounded(async {
        let mut rig = Rig::open("inf_off_budget", hard("10.00")).await;
        let backup = stub_backup(&rig).await;
        switched_off(&rig, Some(backup)).await;
        rig.publish().await;
        for body in [capped_chat("primary"), chat("primary")] {
            let served = rig.call(body, &[]).await.unwrap();
            assert_eq!(served.headers.model_group, "backup");
            let paid = rig.plans.lock().unwrap().last().cloned().unwrap();
            assert_eq!(paid.served_group, backup);
            assert!(paid.ops[0].bound.amount > Money::ZERO);
        }
        assert_eq!(rig.stub.calls.load(Ordering::SeqCst), 2);
        rig.close().await;
    })
    .await;
}

/// The stub bounds a call at one cent.
#[tokio::test]
async fn a_fallback_above_the_hard_budget_is_402_and_not_let_through() {
    bounded(async {
        let mut rig = Rig::open("inf_off_over_budget", hard("0.001")).await;
        let backup = stub_backup(&rig).await;
        switched_off(&rig, Some(backup)).await;
        rig.publish().await;
        let refused = rig.call(capped_chat("primary"), &[]).await;
        assert!(
            matches!(
                refused,
                Err(AppError::Admission(AdmissionFailure::BudgetExceeded { .. }))
            ),
            "{refused:?}"
        );
        assert_eq!(rig.stub.calls.load(Ordering::SeqCst), 0);
        assert_eq!(rig.stack.in_state("dispatched").await, 0);
        rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn a_group_without_a_deployment_or_a_fallback_is_503() {
    bounded(async {
        let mut rig = Rig::open("inf_off_alone", hard("10.00")).await;
        switched_off(&rig, None).await;
        let backup = stub_backup(&rig).await;
        rig.group(
            "fallen-back",
            ModelGroupKind::Exact,
            quick(|routing| routing.fallbacks.generic = vec![backup]),
        )
        .await;
        rig.publish().await;
        let no_fallbacks = |mut body: Value| {
            body["litellm"] = json!({"disable_fallbacks": true});
            body
        };
        for body in [
            chat("primary"),
            capped_chat("primary"),
            no_fallbacks(chat("fallen-back")),
            no_fallbacks(capped_chat("fallen-back")),
        ] {
            let refused = rig.call(body.clone(), &[]).await;
            assert!(
                matches!(
                    &refused,
                    Err(AppError::Routing(RouterError::Unavailable(unavailable)))
                        if unavailable.status == 503
                ),
                "{body}: {refused:?}"
            );
        }
        assert_eq!(rig.stub.calls.load(Ordering::SeqCst), 0);
        rig.close().await;
    })
    .await;
}

/// Switches `deployment`, the only one of `group`, on while the first admission of a call waits
/// (`Rig::admit_delay`), and returns once the gateway serves it.
pub(super) async fn switch_on_during_the_admission(
    rig: &Rig,
    group: ModelGroupId,
    deployment: DeploymentId,
) {
    let principal = rig.principal().await;
    while rig.plans.lock().unwrap().is_empty() {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    rig.admit_delay.store(0, Ordering::SeqCst);
    set_state(rig, deployment, "enabled").await;
    let mut tx = rig.pg().begin().await.unwrap();
    bump(&mut tx, &ConfigScope::Global).await.unwrap();
    tx.commit().await.unwrap();
    while group_deployments(&rig.stack.running.handle.load(), &principal, group).is_empty() {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// The first ticket of such a call reserves nothing. A deployment that is switched on between its
/// admission and the routing is paid for by a ticket of its own.
#[tokio::test]
async fn a_deployment_switched_on_during_the_admission_is_admitted_on_its_own_bound() {
    bounded(async {
        let mut rig = Rig::open("inf_off_switched_on", hard("10.00")).await;
        let (primary, deployment) = switched_off(&rig, None).await;
        rig.publish().await;
        rig.admit_delay.store(3_000, Ordering::SeqCst);
        let (served, ()) = tokio::join!(
            rig.call(capped_chat("primary"), &[]),
            switch_on_during_the_admission(&rig, primary, deployment)
        );
        assert_eq!(served.unwrap().headers.model_group, "primary");
        let plans = rig.plans.lock().unwrap().clone();
        assert_eq!(plans.len(), 2, "the first ticket is given up");
        assert_eq!(plans[0].ops[0].bound.amount, Money::ZERO);
        assert_eq!(plans[1].deployment, Some(deployment));
        assert!(plans[1].ops[0].bound.amount > Money::ZERO);
        assert_eq!(rig.stub.calls.load(Ordering::SeqCst), 1);
        assert_eq!(rig.stack.in_state("settled").await, 1);
        rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn budget_402_never_dispatches() {
    bounded(async {
        let mut rig = Rig::open(
            "inf_budget",
            Setup {
                team_policy: Some(policy(Some(monthly("0.0000001")), None)),
                ..Setup::default()
            },
        )
        .await;
        let group = rig
            .group("priced", ModelGroupKind::Exact, quick(|_| {}))
            .await;
        let proxy = recorder().await;
        // A spec whose chat cap is enforced, so the hard budget prices the call instead of refusing
        // it as unboundable (ruling 252 recheck 2026-12-12: mistral's cap has no stop text).
        rig.deployment(
            group,
            "together_ai",
            base_of(proxy.addr()),
            "deepseek-ai/DeepSeek-V3",
        )
        .await;
        rig.publish().await;
        let outcome = rig.call(chat("priced"), &[]).await;
        assert!(
            matches!(
                outcome,
                Err(AppError::Admission(AdmissionFailure::BudgetExceeded { .. }))
            ),
            "{outcome:?}"
        );
        assert!(
            proxy.captured_requests().is_empty(),
            "nothing was sent upstream"
        );
        assert_eq!(rig.stack.in_state("dispatched").await, 0);
        rig.close().await;
    })
    .await;
}

/// A console user's playground key (plan P10 Task 13b) is an ordinary key of its team: over the
/// team's budget it is refused with 402 and nothing is sent upstream.
#[tokio::test]
async fn playground_key_obeys_the_team_budget_with_402() {
    bounded(async {
        let mut rig = Rig::open(
            "inf_playground_budget",
            Setup {
                team_policy: Some(policy(Some(monthly("0.0000001")), None)),
                ..Setup::default()
            },
        )
        .await;
        let group = rig
            .group("playground", ModelGroupKind::Exact, quick(|_| {}))
            .await;
        let proxy = recorder().await;
        // A spec whose chat cap is enforced, so the hard budget prices the call instead of refusing
        // it as unboundable (ruling 252 recheck 2026-12-12: mistral's cap has no stop text).
        rig.deployment(
            group,
            "together_ai",
            base_of(proxy.addr()),
            "deepseek-ai/DeepSeek-V3",
        )
        .await;
        rig.publish().await;
        let fx = &rig.stack.fx;
        let issued = fx
            .keys
            .issue_playground(&fx.member, fx.team, None)
            .await
            .unwrap();
        let mut inbound = rig.inbound(chat("playground"), &[]);
        inbound.creds = Some(Credentials::Bearer(issued.secret));
        let outcome = rig.pipe.run(inbound).await;
        let Err(AppError::Admission(AdmissionFailure::BudgetExceeded { scope })) = outcome else {
            panic!("402 over the team budget: {outcome:?}");
        };
        assert_eq!(
            scope,
            LimitScope::owner(ScopeKind::Team, fx.team.to_string())
        );
        assert!(
            proxy.captured_requests().is_empty(),
            "nothing was sent upstream"
        );
        assert_eq!(rig.stack.in_state("dispatched").await, 0);
        rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn rate_limit_429_before_routing() {
    bounded(async {
        let mut rig = Rig::open(
            "inf_rate",
            Setup {
                team_policy: Some(policy(None, Some(rates(Some(1), None, None)))),
                ..Setup::default()
            },
        )
        .await;
        let group = rig
            .group("limited", ModelGroupKind::Exact, quick(|_| {}))
            .await;
        let proxy = recorder().await;
        rig.deployment(
            group,
            "mistral",
            base_of(proxy.addr()),
            "mistral-small-latest",
        )
        .await;
        rig.publish().await;
        let body = json!({"model": "limited", "messages": [{"role": "user", "content": "hi"}],
                          "litellm": {"num_retries": 0, "disable_fallbacks": true}});
        assert!(matches!(
            rig.call(body.clone(), &[]).await,
            Err(AppError::Upstream(_))
        ));
        let sent = proxy.captured_requests().len();
        let plans = rig.plans.lock().unwrap().len();
        let outcome = rig.call(body, &[]).await;
        assert!(
            matches!(
                outcome,
                Err(AppError::Admission(AdmissionFailure::RateLimited(_)))
            ),
            "{outcome:?}"
        );
        assert_eq!(proxy.captured_requests().len(), sent);
        assert_eq!(
            rig.plans.lock().unwrap().len(),
            plans,
            "refused by the gate, before admission"
        );
        rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn model_not_found_404() {
    bounded(async {
        let rig = Rig::open("inf_404", Setup::default()).await;
        let outcome = rig.call(chat("nobody"), &[]).await;
        assert!(
            matches!(outcome, Err(AppError::ModelNotFound)),
            "{outcome:?}"
        );
        assert_eq!(rig.stack.operations().await, 0);
        rig.close().await;
    })
    .await;
}

/// A chat request with an output cap: a model no catalog knows has no output capacity either, so
/// without one the output bound fails (`missing_input`) before the price is looked up.
pub(super) fn capped_chat(model: &str) -> Value {
    let mut body = chat(model);
    body["max_tokens"] = json!(5);
    body
}

/// User ruling 2026-12-06: a model no catalog prices is refused at admission under every scope (no
/// budget, a soft budget only, a hard budget), never sent upstream on a zero reservation, and a
/// wildcard group does not serve it at all.
#[tokio::test]
async fn an_unpriced_model_is_refused_under_no_soft_or_hard_budget() {
    let soft = Budget {
        hard_limit: None,
        soft_limit: Some(money("10.00")),
        period: BudgetPeriod::Month,
    };
    for (name, team_policy) in [
        ("inf_unpriced_none", None),
        ("inf_unpriced_soft", Some(policy(Some(soft), None))),
        (
            "inf_unpriced_hard",
            Some(policy(Some(monthly("10.00")), None)),
        ),
    ] {
        bounded(async move {
            let mut rig = Rig::open(
                name,
                Setup {
                    team_policy,
                    ..Setup::default()
                },
            )
            .await;
            let exact = rig
                .group("exact-unpriced", ModelGroupKind::Exact, quick(|_| {}))
                .await;
            let strict = rig.wildcard("catalog/*", WildcardPolicy::default()).await;
            let proxy = recorder().await;
            rig.deployment(
                exact,
                "mistral",
                base_of(proxy.addr()),
                "model-nobody-prices",
            )
            .await;
            rig.deployment(strict, "mistral", base_of(proxy.addr()), "{capture}")
                .await;
            rig.publish().await;
            let unpriced = rig.call(capped_chat("exact-unpriced"), &[]).await;
            assert!(
                matches!(
                    &unpriced,
                    Err(AppError::Admission(AdmissionFailure::Unboundable(refusal)))
                        if refusal.reason == PRICE_MISSING
                ),
                "{name}: {unpriced:?}"
            );
            let hidden = rig.call(chat("catalog/model-nobody-prices"), &[]).await;
            assert!(
                matches!(hidden, Err(AppError::ModelNotFound)),
                "{name}: {hidden:?}"
            );
            assert!(proxy.captured_requests().is_empty(), "{name}");
            assert_eq!(rig.stack.operations().await, 0, "{name}");
            rig.close().await;
        })
        .await;
    }
}

/// A deployment whose provider no adapter is registered for cannot be bounded: a hard budget
/// refuses the call at admission and nothing is sent.
#[tokio::test]
async fn a_deployment_of_an_unregistered_provider_is_refused_under_a_hard_budget() {
    bounded(async {
        let mut rig = Rig::open(
            "inf_unregistered_provider",
            Setup {
                team_policy: Some(policy(Some(monthly("10.00")), None)),
                ..Setup::default()
            },
        )
        .await;
        let group = rig
            .group("unregistered", ModelGroupKind::Exact, quick(|_| {}))
            .await;
        let proxy = recorder().await;
        rig.deployment(
            group,
            "provider-nobody-registered",
            base_of(proxy.addr()),
            "gpt-4o",
        )
        .await;
        rig.publish().await;
        let refused = rig.call(capped_chat("unregistered"), &[]).await;
        assert!(
            matches!(
                &refused,
                Err(AppError::Admission(AdmissionFailure::Unboundable(refusal)))
                    if refusal.reason == "unregistered_provider" && refusal.unit == "requests"
            ),
            "{refused:?}"
        );
        assert!(proxy.captured_requests().is_empty());
        assert_eq!(rig.stack.operations().await, 0);
        rig.close().await;
    })
    .await;
}

/// User ruling 2026-12-06 (ruling 77, replaces D-T5): a client `max_tokens` above the model's
/// output capacity is refused with 400 naming the limit, never lowered and sent upstream; a cap
/// within capacity is sent unchanged.
#[tokio::test]
async fn chat_max_tokens_above_capacity_is_refused_with_the_limit_named() {
    bounded(async {
        let mut rig = Rig::open("inf_cap_refused", Setup::default()).await;
        let group = rig
            .group("capped", ModelGroupKind::Exact, quick(|_| {}))
            .await;
        let proxy = recorder().await;
        rig.deployment(
            group,
            "mistral",
            base_of(proxy.addr()),
            "mistral-small-latest",
        )
        .await;
        rig.publish().await;
        let capacity = rig
            .stack
            .running
            .handle
            .load()
            .catalog
            .as_deref()
            .and_then(|catalog| catalog.entry("mistral/mistral-small-latest"))
            .and_then(|entry| entry.capabilities.max_output_tokens)
            .unwrap();
        let outcome = rig
            .call(
                json!({"model": "capped", "max_tokens": capacity + 1,
                       "messages": [{"role": "user", "content": "hi"}],
                       "litellm": {"num_retries": 0}}),
                &[],
            )
            .await;
        assert!(
            matches!(&outcome, Err(AppError::InvalidRequest { reason })
                if reason.contains(&capacity.to_string())),
            "{outcome:?}"
        );
        assert!(
            proxy.captured_requests().is_empty(),
            "nothing went upstream"
        );
        assert_eq!(rig.stack.operations().await, 0, "nothing was reserved");
        let at_limit = rig
            .call(
                json!({"model": "capped", "max_tokens": capacity,
                       "messages": [{"role": "user", "content": "hi"}],
                       "litellm": {"num_retries": 0}}),
                &[],
            )
            .await;
        assert!(
            matches!(at_limit, Err(AppError::Upstream(_))),
            "{at_limit:?}"
        );
        let sent = body_of(&proxy.captured_requests()[0])["max_tokens"]
            .as_u64()
            .unwrap();
        assert_eq!(sent, capacity, "a cap at the limit is sent as asked");
        let small = rig
            .call(
                json!({"model": "capped", "max_tokens": 7,
                       "messages": [{"role": "user", "content": "hi"}],
                       "litellm": {"num_retries": 0}}),
                &[],
            )
            .await;
        assert!(matches!(small, Err(AppError::Upstream(_))));
        let second = body_of(&proxy.captured_requests()[1])["max_tokens"]
            .as_u64()
            .unwrap();
        assert_eq!(second, 7, "a cap within capacity is not changed");
        rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn priority_header_lowers_class_only() {
    bounded(async {
        let mut rig = Rig::open("inf_priority", Setup::default()).await;
        let group = rig
            .group(
                "classed",
                ModelGroupKind::Exact,
                GroupPolicy {
                    admission: serde_json::from_value(json!({
                        "priority_reservation": {"low": "0.1"},
                        "default_priority": "0.25"
                    }))
                    .unwrap(),
                    routing: quick(|routing| routing.retry.per_class.clear()).routing,
                    ..GroupPolicy::default()
                },
            )
            .await;
        let proxy = recorder().await;
        rig.deployment(
            group,
            "mistral",
            base_of(proxy.addr()),
            "mistral-small-latest",
        )
        .await;
        rig.publish().await;
        let low = rig
            .call(chat("classed"), &[("x-litellm-priority", "low")])
            .await;
        assert!(matches!(low, Err(AppError::Upstream(_))), "{low:?}");
        let higher = rig
            .call(chat("classed"), &[("x-litellm-priority", "high")])
            .await;
        assert!(
            matches!(
                higher,
                Err(AppError::Control(ControlError::Widening { .. }))
            ),
            "a class above the caller's own is refused: {higher:?}"
        );
        let none = rig.call(chat("classed"), &[]).await;
        assert!(matches!(none, Err(AppError::Upstream(_))));
        let classes: Vec<Option<String>> = rig
            .plans
            .lock()
            .unwrap()
            .iter()
            .map(|plan| plan.requested_class.clone())
            .collect();
        assert_eq!(classes, [Some("low".to_owned()), None]);
        rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn client_disconnect_does_not_cancel_non_stream() {
    bounded(async {
        let mut rig = Rig::open("inf_disconnect", Setup::default()).await;
        let group = rig
            .group("steady", ModelGroupKind::Exact, quick(|_| {}))
            .await;
        let upstream = HttpFixture::start(None).await.unwrap();
        let hold = FaultProxy::start(
            format!("127.0.0.1:{}", upstream.port()).parse().unwrap(),
            Fault::DelayFirstByte(Duration::from_millis(600)),
        )
        .await
        .unwrap();
        rig.deployment(
            group,
            "mistral",
            base_of(hold.addr()),
            "mistral-small-latest",
        )
        .await;
        rig.publish().await;
        let inbound = rig.inbound(
            json!({"model": "steady", "messages": [{"role": "user", "content": "hi"}],
                   "litellm": {"num_retries": 0, "disable_fallbacks": true}}),
            &[],
        );
        let cancel = inbound.cancel.clone();
        let started = std::time::Instant::now();
        let call = rig.pipe.run(inbound);
        let disconnect = async {
            while rig.stack.in_state("dispatched").await == 0 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            cancel.cancel();
        };
        let (outcome, ()) = tokio::join!(call, disconnect);
        assert!(
            started.elapsed() >= Duration::from_millis(500),
            "{:?}",
            started.elapsed()
        );
        assert!(matches!(outcome, Err(AppError::Upstream(_))), "{outcome:?}");
        assert_eq!(
            rig.stack.in_state("dispatched").await,
            0,
            "the ticket was settled, not dropped"
        );
        assert_eq!(
            rig.stack.in_state("uncertain").await,
            1,
            "a status the adapter does not declare as unbilled cannot prove zero"
        );
        rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn cancelled_before_dispatch_abandons_the_call() {
    bounded(async {
        let mut rig = Rig::open("inf_cancel", Setup::default()).await;
        let group = rig
            .group("early", ModelGroupKind::Exact, quick(|_| {}))
            .await;
        let proxy = recorder().await;
        rig.deployment(
            group,
            "mistral",
            base_of(proxy.addr()),
            "mistral-small-latest",
        )
        .await;
        rig.publish().await;
        let inbound = rig.inbound(chat("early"), &[]);
        inbound.cancel.cancel();
        let outcome = rig.pipe.run(inbound).await;
        assert!(matches!(outcome, Err(AppError::Cancelled)), "{outcome:?}");
        assert!(proxy.captured_requests().is_empty());
        assert_eq!(rig.stack.in_state("dispatched").await, 0);
        rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn messages_and_completions_endpoints_reach_their_ports() {
    bounded(async {
        use litellm_app::inference::{CompletionsEndpoint, MessagesEndpoint};
        let mut rig = Rig::open("inf_endpoints", Setup::default()).await;
        let anthropic = rig
            .group("msgs", ModelGroupKind::Exact, quick(|_| {}))
            .await;
        let messages_proxy = recorder().await;
        rig.deployment(
            anthropic,
            "deepseek",
            base_of(messages_proxy.addr()),
            "deepseek-chat",
        )
        .await;
        let legacy = rig
            .group(
                "legacy-text",
                ModelGroupKind::Exact,
                GroupPolicy {
                    admission: serde_json::from_value(json!({"default_max_output_tokens": 64}))
                        .unwrap(),
                    ..quick(|_| {})
                },
            )
            .await;
        let text_proxy = recorder().await;
        rig.deployment(
            legacy,
            "fireworks_ai",
            base_of(text_proxy.addr()),
            "accounts/fireworks/models/llama-v3p1-8b-instruct",
        )
        .await;
        let chat_only = rig
            .group("chat-only", ModelGroupKind::Exact, quick(|_| {}))
            .await;
        rig.deployment(chat_only, "mistral", closed_base(), "mistral-small-latest")
            .await;
        rig.publish().await;
        let narrowed = json!({"num_retries": 0, "disable_fallbacks": true});
        let messages = rig
            .pipeline::<MessagesEndpoint>()
            .run(rig.inbound(
                json!({"model": "msgs", "max_tokens": 9, "litellm": narrowed,
                       "messages": [{"role": "user", "content": "hi"}]}),
                &[],
            ))
            .await;
        assert!(
            matches!(messages, Err(AppError::Upstream(_))),
            "{messages:?}"
        );
        let sent = String::from_utf8_lossy(&messages_proxy.captured_requests()[0]).to_string();
        assert!(sent.starts_with("POST /v1/anthropic/v1/messages"), "{sent}");
        assert_eq!(body_of(sent.as_bytes())["max_tokens"], 9);
        let completions = rig
            .pipeline::<CompletionsEndpoint>()
            .run(rig.inbound(
                json!({"model": "legacy-text", "prompt": "once upon", "litellm": narrowed}),
                &[],
            ))
            .await;
        assert!(
            matches!(completions, Err(AppError::Upstream(_))),
            "{completions:?}"
        );
        let sent = body_of(&text_proxy.captured_requests()[0]);
        assert_eq!(sent["prompt"], "once upon");
        assert_eq!(
            sent["max_tokens"], 64,
            "the group's default output cap is frozen into the request: {sent}"
        );
        let bridged = rig
            .pipeline::<MessagesEndpoint>()
            .run(rig.inbound(
                json!({"model": "chat-only", "max_tokens": 9, "litellm": narrowed,
                       "messages": [{"role": "user", "content": "hi"}]}),
                &[],
            ))
            .await;
        assert!(
            matches!(bridged, Err(AppError::Upstream(_))),
            "a chat-only deployment serves Messages through a bridge: {bridged:?}"
        );
        assert_eq!(
            rig.stack.in_state("dispatched").await,
            0,
            "the failed attempt was settled"
        );
        rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn wrapped_signature_is_unwrapped_and_pins_the_family() {
    bounded(async {
        use litellm_app::router::provenance::wrap;
        use litellm_domain::continuity::Provenance;
        use litellm_domain::router::ContinuityDomain;
        let mut rig = Rig::open("inf_continuity", Setup::default()).await;
        let same = rig.group("same", ModelGroupKind::Exact, quick(|_| {})).await;
        let same_proxy = recorder().await;
        rig.deployment(same, "mistral", base_of(same_proxy.addr()), "mistral-small-latest")
            .await;
        let other = rig.group("other", ModelGroupKind::Exact, quick(|_| {})).await;
        let other_proxy = recorder().await;
        rig.deployment(other, "groq", base_of(other_proxy.addr()), "openai/gpt-oss-20b")
            .await;
        rig.publish().await;
        let wrapped = wrap(
            &*rig.sealer,
            &Provenance {
                domain: ContinuityDomain::ProviderFamily("mistral".to_owned()),
                team: rig.stack.fx.team,
                issued_at_ms: 1_762_000_000_000,
            },
            "raw-signature",
        );
        let with_signature = |model: &str, signature: &str| {
            json!({"model": model, "max_tokens": 5, "litellm": {"num_retries": 0, "disable_fallbacks": true},
                   "messages": [
                       {"role": "user", "content": "hi"},
                       {"role": "assistant", "content": "thought",
                        "thinking_blocks": [{"type": "thinking", "thinking": "x", "signature": signature}]},
                       {"role": "user", "content": "go on"}]})
        };
        let served = rig.call(with_signature("same", &wrapped), &[]).await;
        assert!(matches!(served, Err(AppError::Upstream(_))), "{served:?}");
        let sent = body_of(&same_proxy.captured_requests()[0]);
        assert_eq!(
            sent["messages"][1]["thinking_blocks"][0]["signature"], "raw-signature",
            "the upstream sees the original value, not the gateway's wrapping"
        );
        let pinned = rig.call(with_signature("other", &wrapped), &[]).await;
        assert!(
            matches!(pinned, Err(AppError::Routing(litellm_app::router::RouterError::PinnedTargetUnavailable))),
            "a signature of another family cannot replay here: {pinned:?}"
        );
        assert!(other_proxy.captured_requests().is_empty());
        let forged = wrapped.replacen("lcp1:", "lcp1:AAAA", 1);
        let unpinned = rig.call(with_signature("other", &forged), &[]).await;
        assert!(matches!(unpinned, Err(AppError::Upstream(_))), "{unpinned:?}");
        let sent = body_of(&other_proxy.captured_requests()[0]);
        assert_eq!(sent["messages"][1]["thinking_blocks"][0]["signature"], forged.as_str());
        assert!(rig.metrics.render().contains("litellm_continuity_provenance_invalid_total{"));
        rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn pre_call_plugins_edit_and_reject_before_admission() {
    bounded(async {
        use super::rig::{Edit, binding};
        for (edit, case) in [
            (Edit::SetTemperature, "inf_plugin_edit"),
            (Edit::Reject, "inf_plugin_reject"),
            (Edit::ChangeModel, "inf_plugin_model"),
        ] {
            let mut rig = Rig::open_full(case, Setup::default(), false, vec![binding(edit)]).await;
            let group = rig.group("edited", ModelGroupKind::Exact, quick(|_| {})).await;
            let proxy = recorder().await;
            rig.deployment(group, "mistral", base_of(proxy.addr()), "mistral-small-latest")
                .await;
            rig.publish().await;
            let body = json!({"model": "edited", "max_tokens": 5, "litellm": {"num_retries": 0},
                              "messages": [{"role": "user", "content": "hi"}]});
            let outcome = rig.call(body, &[]).await;
            match edit {
                Edit::RewriteAnswer
                | Edit::RejectAnswer
                | Edit::RejectDuring
                | Edit::RejectDuringLate => {}
                Edit::SetTemperature => {
                    assert!(matches!(outcome, Err(AppError::Upstream(_))), "{outcome:?}");
                    assert_eq!(body_of(&proxy.captured_requests()[0])["temperature"], 0.25);
                    let seen = rig.cache_seen.lock().unwrap();
                    assert!(seen[0].influence.contains_key("editor"), "{:?}", seen[0].influence);
                }
                Edit::Reject => {
                    assert!(
                        matches!(&outcome, Err(AppError::Plugin(litellm_app::plugins::PluginRejection::Rejected { status: 451, .. }))),
                        "{outcome:?}"
                    );
                    assert_eq!(rig.stack.operations().await, 0, "refused before admission");
                }
                Edit::ChangeModel => {
                    assert!(
                        matches!(outcome, Err(AppError::Plugin(litellm_app::plugins::PluginRejection::RequiresReauthorization { .. }))),
                        "{outcome:?}"
                    );
                    assert!(proxy.captured_requests().is_empty());
                }
            }
            rig.close().await;
        }
    })
    .await;
}

#[tokio::test]
async fn malformed_requests_fail_before_admission() {
    bounded(async {
        let mut rig = Rig::open("inf_malformed", Setup::default()).await;
        let group = rig
            .group("served", ModelGroupKind::Exact, quick(|_| {}))
            .await;
        rig.deployment(group, "mistral", closed_base(), "mistral-small-latest")
            .await;
        rig.publish().await;
        let raw = |bytes: &'static [u8]| {
            let mut inbound = rig.inbound(chat("served"), &[]);
            inbound.body = bytes::Bytes::from_static(bytes);
            inbound
        };
        for bytes in [&b"not json"[..], b"[1, 2]", br#"{"model": "served"}"#] {
            let outcome = rig.pipe.run(raw(bytes)).await;
            assert!(
                matches!(outcome, Err(AppError::InvalidRequest { .. })),
                "{bytes:?}: {outcome:?}"
            );
        }
        let mut anonymous = rig.inbound(chat("served"), &[]);
        anonymous.creds = None;
        let outcome = rig.pipe.run(anonymous).await;
        assert!(
            matches!(
                outcome,
                Err(AppError::Auth(
                    litellm_app::auth::AuthError::Unauthenticated
                ))
            ),
            "{outcome:?}"
        );
        assert_eq!(rig.stack.operations().await, 0);
        rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn unknown_control_names_fold_into_one_metric_label() {
    bounded(async {
        let mut rig = Rig::open("inf_label", Setup::default()).await;
        let group = rig.group("any", ModelGroupKind::Exact, quick(|_| {})).await;
        rig.deployment(group, "mistral", closed_base(), "mistral-small-latest")
            .await;
        rig.publish().await;
        for name in ["x-litellm-invented-one", "x-litellm-invented-two"] {
            let outcome = rig.call(chat("any"), &[(name, "1")]).await;
            assert!(matches!(outcome, Err(AppError::Control(_))), "{outcome:?}");
        }
        let text = rig.metrics.render();
        assert!(
            text.contains(r#"litellm_request_control_rejected_total{control="other"} 2"#),
            "{text}"
        );
        assert!(!text.contains("invented"), "{text}");
        rig.close().await;
    })
    .await;
}

/// User ruling 2026-12-06 (ruling 97): a client output cap is never lowered on a fallback. In a
/// chain of a small group (mistral-tiny, 8191 output tokens) and a big one (codestral, 128000),
/// the small group is skipped and the big one receives the cap as asked; a chain of small groups
/// only answers the original upstream error and says how many were skipped.
#[tokio::test]
async fn a_fallback_too_small_for_the_client_cap_is_skipped_and_the_cap_is_never_lowered() {
    bounded(async {
        let mut rig = Rig::open("inf_fallback_capacity", Setup::default()).await;
        let small_proxy = recorder().await;
        let big_proxy = recorder().await;
        let small = rig
            .group("small", ModelGroupKind::Exact, quick(|_| {}))
            .await;
        rig.deployment(
            small,
            "mistral",
            base_of(small_proxy.addr()),
            "mistral-tiny",
        )
        .await;
        let big = rig.group("big", ModelGroupKind::Exact, quick(|_| {})).await;
        rig.deployment(
            big,
            "mistral",
            base_of(big_proxy.addr()),
            "codestral-latest",
        )
        .await;
        let mixed = rig
            .group(
                "mixed",
                ModelGroupKind::Exact,
                quick(|routing| routing.fallbacks.generic = vec![small, big]),
            )
            .await;
        rig.deployment(mixed, "mistral", closed_base(), "mistral-large-latest")
            .await;
        let small_only = rig
            .group(
                "small-only",
                ModelGroupKind::Exact,
                quick(|routing| routing.fallbacks.generic = vec![small]),
            )
            .await;
        rig.deployment(small_only, "mistral", closed_base(), "mistral-large-latest")
            .await;
        rig.publish().await;
        let asked = |model: &str| {
            json!({"model": model, "max_tokens": 100_000,
                   "messages": [{"role": "user", "content": "hi"}],
                   "litellm": {"num_retries": 0}})
        };
        let served = rig.call(asked("mixed"), &[]).await;
        assert!(
            matches!(
                served,
                Err(AppError::UpstreamFallbacksSkipped { skipped: 1, .. })
            ),
            "the big fallback failed too and the small one left was skipped: {served:?}"
        );
        assert!(
            small_proxy.captured_requests().is_empty(),
            "the small fallback is skipped"
        );
        let sent = body_of(&big_proxy.captured_requests()[0])["max_tokens"]
            .as_u64()
            .unwrap();
        assert_eq!(sent, 100_000, "the big fallback receives the cap as asked");

        let skipped = rig.call(asked("small-only"), &[]).await;
        assert!(
            matches!(
                &skipped,
                Err(AppError::UpstreamFallbacksSkipped { error, skipped: 1 })
                    if error.class == UpstreamErrorClass::Connection
            ),
            "{skipped:?}"
        );
        assert!(small_proxy.captured_requests().is_empty());
        rig.close().await;
    })
    .await;
}

/// User ruling 2026-12-06: a group whose deployments refuse the bound for a reason other than a
/// price (refused under a hard budget only) and for a missing price is refused under every scope,
/// whichever deployment comes first, so the router never picks the unpriced one on a zero bound.
#[tokio::test]
async fn a_group_with_an_unpriced_deployment_is_refused_whatever_the_deployment_order() {
    bounded(async {
        let mut rig = Rig::open("inf_mixed_refusals", Setup::default()).await;
        *rig.stub.bound_refusal.lock().unwrap() = Some(litellm_domain::cost::bound::Unboundable {
            unit: "output_text",
            reason: "output_cap_not_enforced",
        });
        let proxy = recorder().await;
        let stub_first = rig
            .group("stub-first", ModelGroupKind::Exact, quick(|_| {}))
            .await;
        rig.deployment(stub_first, STUB, closed_base(), "stub-model")
            .await;
        rig.deployment(
            stub_first,
            "mistral",
            base_of(proxy.addr()),
            "model-nobody-prices",
        )
        .await;
        let unpriced_first = rig
            .group("unpriced-first", ModelGroupKind::Exact, quick(|_| {}))
            .await;
        rig.deployment(
            unpriced_first,
            "mistral",
            base_of(proxy.addr()),
            "model-nobody-prices",
        )
        .await;
        rig.deployment(unpriced_first, STUB, closed_base(), "stub-model")
            .await;
        rig.publish().await;
        for group in ["stub-first", "unpriced-first"] {
            let refused = rig.call(capped_chat(group), &[]).await;
            assert!(
                matches!(
                    &refused,
                    Err(AppError::Admission(AdmissionFailure::Unboundable(refusal)))
                        if refusal.reason == PRICE_MISSING
                ),
                "{group}: {refused:?}"
            );
        }
        assert!(proxy.captured_requests().is_empty());
        assert_eq!(rig.stack.operations().await, 0);
        rig.close().await;
    })
    .await;
}

/// User ruling 2026-12-06: an unpriced model is refused whether or not a tag's hard budget applies;
/// the untagged call, which has no hard budget at all, is refused too and never reaches upstream
/// (it used to be admitted on a zero reservation and settled at 0).
#[tokio::test]
async fn unpriced_calls_are_refused_with_or_without_a_tag_hard_budget() {
    bounded(async {
        let mut rig = Rig::open(
            "inf_tag_budget",
            Setup {
                key_allowed_tags: vec!["capped".to_owned()],
                tags: vec![(
                    "capped".to_owned(),
                    Some(policy(Some(monthly("10.00")), None)),
                )],
                ..Setup::default()
            },
        )
        .await;
        let open = rig
            .group("unpriced-model", ModelGroupKind::Exact, quick(|_| {}))
            .await;
        let proxy = recorder().await;
        rig.deployment(open, "mistral", base_of(proxy.addr()), "unpriced-model")
            .await;
        rig.publish().await;
        let tagged = json!({"model": "unpriced-model", "max_tokens": 5,
            "messages": [{"role": "user", "content": "hi"}],
            "litellm": {"tags": ["capped"], "num_retries": 0}});
        let untagged = json!({"model": "unpriced-model", "max_tokens": 5,
            "messages": [{"role": "user", "content": "hi"}],
            "litellm": {"num_retries": 0}});
        for request in [tagged, untagged] {
            let refused = rig.call(request, &[]).await;
            assert!(
                matches!(
                    &refused,
                    Err(AppError::Admission(AdmissionFailure::Unboundable(refusal)))
                        if refusal.reason == PRICE_MISSING
                ),
                "an unpriced model is never called, with or without a hard budget: {refused:?}"
            );
        }
        assert!(proxy.captured_requests().is_empty());
        assert_eq!(rig.stack.operations().await, 0);
        rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn a_smart_router_group_is_unavailable_while_no_smart_routing_is_installed() {
    bounded(async {
        let mut rig = Rig::open("inf_smart_router_refused", Setup::default()).await;
        let router = rig.smart_router_group("auto").await;
        rig.publish().await;

        let outcome = rig.call(chat("auto"), &[]).await;

        assert!(
            matches!(outcome, Err(AppError::ModelUnavailable { group }) if group == router),
            "{outcome:?}"
        );
        rig.close().await;
    })
    .await;
}
