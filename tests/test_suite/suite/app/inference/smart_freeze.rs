//! Step 0 in the call pipeline (design §8.24.1): a smart router group is admitted at the bound
//! over the candidates the caller may use, the strategy picks the group that serves the call, the
//! target is authorized again, and the usage event names the router and the target.
//!
//! The strategy here is a fixed-target stub of this repository's own seam (`SmartStrategy`): the
//! cases check the pipeline's freeze, authorization and provenance, not a classifier. The upstream
//! is the rig's typed `StubChat` (plan E-T21-1).

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use futures_util::future::BoxFuture;
use litellm_app::admission::AdmissionFailure;
use litellm_app::error::AppError;
use litellm_app::platform::error::PlatformError;
use litellm_app::router::RouterError;
use litellm_app::router::smart::hook::{
    SmartCtx, SmartError, SmartRouting, SmartRuntime, SmartStrategy, StrategyDecision,
};
use litellm_domain::admission::models::ModelGroupKind;
use litellm_domain::cost::bound::{PRICE_MISSING, Unboundable};
use litellm_domain::ids::ModelGroupId;
use litellm_domain::money::Money;
use litellm_domain::router::policy::RoutingPolicy;
use litellm_domain::smart_routing::decision::Cause;
use litellm_domain::smart_routing::profile::RouterKind;
use litellm_domain::smart_routing::tiers::TierParams;
use litellm_infra_postgres::ids::to_uuid;
use litellm_ports::config::RouterProfileRow;
use litellm_test_suite::tenant::GroupPolicy;
use rust_decimal::Decimal;
use serde_json::{Value, json};

use super::pipeline::{
    capped_chat, hard, stub_backup, switch_on_during_the_admission, switched_off,
};
use super::rig::{OPENAI_STUB, Rig, STUB, STUB_EMBED, base_of, chat, closed_base};
use super::success::{PRICED_MODEL, expected_cost};
use crate::app::admission::e2e::{Setup, policy};
use crate::infra_postgres::billing::monthly;
use crate::support::bounded;

pub(crate) struct FixedTarget {
    pub(crate) candidates: Vec<String>,
    pub(crate) target: String,
    pub(crate) params: TierParams,
}

impl SmartStrategy for FixedTarget {
    fn candidate_groups(&self, _: &RouterProfileRow) -> Vec<String> {
        self.candidates.clone()
    }

    fn route<'a>(
        &'a self,
        _: &'a SmartCtx<'a>,
    ) -> BoxFuture<'a, Result<StrategyDecision, SmartError>> {
        Box::pin(async move {
            let mut decision = StrategyDecision::to(self.target.clone(), Cause::QualityTier);
            decision.params = self.params;
            Ok(decision)
        })
    }
}

pub(crate) fn runtime(strategy: FixedTarget) -> Arc<SmartRuntime> {
    Arc::new(SmartRuntime::new(BTreeMap::from([(
        RouterKind::Quality,
        Arc::new(strategy) as Arc<dyn SmartStrategy>,
    )])))
}

fn to(target: &str) -> FixedTarget {
    FixedTarget {
        candidates: vec![target.to_owned()],
        target: target.to_owned(),
        params: TierParams::default(),
    }
}

async fn stubbed(rig: &Rig, name: &str, granted: bool) -> ModelGroupId {
    let group = rig
        .group_granted(name, ModelGroupKind::Exact, GroupPolicy::default(), granted)
        .await;
    rig.deployment(group, STUB, closed_base(), PRICED_MODEL)
        .await;
    group
}

#[tokio::test]
async fn a_routed_call_is_served_by_the_target_and_the_event_names_the_router_and_the_target() {
    bounded(async {
        let mut rig = Rig::open("inf_smart_routed", Setup::default()).await;
        let target = stubbed(&rig, "stubbed", true).await;
        let router = rig.smart_router_group("auto").await;
        rig.publish().await;
        rig.smart.set(runtime(to("stubbed")));

        let response = rig.call(chat("auto"), &[]).await.unwrap();

        assert_eq!(response.headers.model_group, "stubbed");
        assert_eq!(rig.stub.calls.load(Ordering::SeqCst), 1);
        let pool = &rig.stack.fx.h.pool;
        let row = sqlx::query!(
            r#"SELECT requested_group_id AS "requested!", served_group_id AS "served!",
                      routing_decision AS "decision!"
               FROM spend_events WHERE kind = 'usage' AND origin = 'user'"#
        )
        .fetch_one(pool)
        .await
        .unwrap();
        assert_eq!(row.requested, to_uuid(router.ulid()));
        assert_eq!(row.served, to_uuid(target.ulid()));
        assert_eq!(row.decision["router_type"], "quality");
        assert_eq!(row.decision["cause"], "quality_tier");
        assert_eq!(row.decision["router_group_id"], router.to_string());
        let text = rig.metrics.render();
        assert!(
            text.contains(
                r#"litellm_smart_route_total{cause="quality_tier",router_type="quality"} 1"#
            ),
            "{text}"
        );
        rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn a_target_the_caller_may_not_use_is_403_and_no_upstream_is_called() {
    bounded(async {
        let mut rig = Rig::open("inf_smart_forbidden", Setup::default()).await;
        stubbed(&rig, "open", true).await;
        stubbed(&rig, "closed", false).await;
        rig.smart_router_group("auto").await;
        rig.publish().await;
        rig.smart.set(runtime(FixedTarget {
            candidates: vec!["open".to_owned()],
            target: "closed".to_owned(),
            params: TierParams::default(),
        }));

        let outcome = rig.call(chat("auto"), &[]).await;

        assert!(
            matches!(
                outcome,
                Err(AppError::Platform(PlatformError::SmartRouteTargetForbidden))
            ),
            "{outcome:?}"
        );
        assert_eq!(rig.stub.calls.load(Ordering::SeqCst), 0);
        assert_eq!(rig.stack.in_state("dispatched").await, 0);
        rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn a_router_with_no_candidate_the_caller_may_use_is_refused_before_admission() {
    bounded(async {
        let mut rig = Rig::open("inf_smart_no_candidate", Setup::default()).await;
        stubbed(&rig, "closed", false).await;
        rig.smart_router_group("auto").await;
        rig.publish().await;
        rig.smart.set(runtime(to("closed")));

        let outcome = rig.call(chat("auto"), &[]).await;

        assert!(
            matches!(
                outcome,
                Err(AppError::Platform(PlatformError::SmartRouteTargetForbidden))
            ),
            "{outcome:?}"
        );
        assert_eq!(rig.stub.calls.load(Ordering::SeqCst), 0);
        rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn candidates_leave_out_groups_the_caller_may_not_use_and_router_groups() {
    bounded(async {
        let mut rig = Rig::open("inf_smart_candidates", Setup::default()).await;
        let open = stubbed(&rig, "open", true).await;
        stubbed(&rig, "closed", false).await;
        let router = rig.smart_router_group("auto").await;
        rig.smart_router_group("other-router").await;
        rig.publish().await;
        let smart = runtime(FixedTarget {
            candidates: vec![
                "open".to_owned(),
                "closed".to_owned(),
                "other-router".to_owned(),
                "open".to_owned(),
            ],
            target: "open".to_owned(),
            params: TierParams::default(),
        });

        let snapshot = rig.stack.running.handle.load();
        let principal = rig.principal().await;
        let router_row = litellm_app::router::group_row(&snapshot, &principal, router)
            .unwrap()
            .clone();
        let candidates = smart
            .candidates(&snapshot, &principal, &router_row)
            .unwrap();

        assert_eq!(candidates, vec![open]);
        rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn a_router_group_cannot_route_into_another_router_group() {
    bounded(async {
        let mut rig = Rig::open("inf_smart_nested", Setup::default()).await;
        stubbed(&rig, "open", true).await;
        rig.smart_router_group("auto").await;
        rig.smart_router_group("inner").await;
        rig.publish().await;
        rig.smart.set(runtime(FixedTarget {
            candidates: vec!["open".to_owned()],
            target: "inner".to_owned(),
            params: TierParams::default(),
        }));

        let outcome = rig.call(chat("auto"), &[]).await;

        assert!(
            matches!(
                outcome,
                Err(AppError::Platform(PlatformError::SmartRouteTargetForbidden))
            ),
            "{outcome:?}"
        );
        rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn a_router_group_is_unavailable_while_no_strategy_serves_its_profile_kind() {
    bounded(async {
        let mut rig = Rig::open("inf_smart_unavailable", Setup::default()).await;
        let router = rig.smart_router_group("auto").await;
        rig.publish().await;
        rig.smart.set(Arc::new(SmartRuntime::new(BTreeMap::new())));

        let outcome = rig.call(chat("auto"), &[]).await;

        assert!(
            matches!(outcome, Err(AppError::ModelUnavailable { group }) if group == router),
            "{outcome:?}"
        );
        rig.close().await;
    })
    .await;
}

/// A granted group with one deployment of `provider` on the priced model.
async fn priced_by(rig: &Rig, name: &str, provider: &str) -> ModelGroupId {
    let group = rig
        .group_granted(name, ModelGroupKind::Exact, GroupPolicy::default(), true)
        .await;
    rig.deployment(group, provider, closed_base(), PRICED_MODEL)
        .await;
    group
}

/// A request long enough that a bound priced per input token stands apart from a flat one.
fn long_chat(model: &str) -> Value {
    json!({ "model": model, "messages": [{ "role": "user", "content": "word ".repeat(200) }] })
}

/// The bound the primary operation of the last admitted call was reserved at.
fn last_bound(rig: &Rig) -> Money {
    rig.plans.lock().unwrap().last().unwrap().ops[0]
        .bound
        .amount
}

/// The largest output a catalog model can produce.
fn ceiling(rig: &Rig, model: &str) -> u64 {
    rig.stack
        .running
        .handle
        .load()
        .catalog
        .as_deref()
        .and_then(|catalog| catalog.entry(model))
        .and_then(|entry| entry.capabilities.max_output_tokens)
        .unwrap()
}

fn routed_to(candidates: &[&str], target: &str) -> FixedTarget {
    FixedTarget {
        candidates: candidates.iter().map(|name| (*name).to_owned()).collect(),
        target: target.to_owned(),
        params: TierParams::default(),
    }
}

/// A group the router chose is like one asked for by name: with every deployment of it switched off,
/// its own fallback answers, on a reservation of its own.
#[tokio::test]
async fn a_chosen_group_without_a_deployment_is_answered_by_its_fallback() {
    bounded(async {
        let mut rig = Rig::open("inf_smart_off_served", hard("10.00")).await;
        let backup = stub_backup(&rig).await;
        switched_off(&rig, Some(backup)).await;
        priced_by(&rig, "on", STUB).await;
        rig.smart_router_group("auto").await;
        rig.publish().await;
        for candidates in [&["on", "primary"][..], &["primary"]] {
            rig.smart.set(runtime(routed_to(candidates, "primary")));
            for body in [capped_chat("auto"), chat("auto")] {
                let served = rig.call(body, &[]).await;
                assert!(served.is_ok(), "{candidates:?}: {:?}", served.err());
                assert_eq!(served.unwrap().headers.model_group, "backup");
                let paid = rig.plans.lock().unwrap().last().cloned().unwrap();
                assert_eq!(paid.served_group, backup);
                assert!(paid.ops[0].bound.amount > Money::ZERO);
            }
        }
        assert_eq!(rig.stub.calls.load(Ordering::SeqCst), 4);
        rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn a_chosen_group_without_a_deployment_or_a_fallback_is_503() {
    bounded(async {
        let mut rig = Rig::open("inf_smart_off_alone", hard("10.00")).await;
        switched_off(&rig, None).await;
        priced_by(&rig, "on", STUB).await;
        rig.smart_router_group("auto").await;
        rig.publish().await;
        for candidates in [&["on", "primary"][..], &["primary"]] {
            rig.smart.set(runtime(routed_to(candidates, "primary")));
            for body in [capped_chat("auto"), chat("auto")] {
                let refused = rig.call(body, &[]).await;
                assert!(
                    matches!(
                        &refused,
                        Err(AppError::Routing(RouterError::Unavailable(unavailable)))
                            if unavailable.status == 503
                    ),
                    "{candidates:?}: {refused:?}"
                );
            }
        }
        assert_eq!(rig.stub.calls.load(Ordering::SeqCst), 0);
        rig.close().await;
    })
    .await;
}

/// The router is admitted on the bound of the candidates that were on. The chosen group had none of
/// its own in it, so a deployment of it that is switched on meanwhile is paid for by its own ticket.
#[tokio::test]
async fn a_deployment_of_the_chosen_group_switched_on_during_the_admission_has_its_own_ticket() {
    bounded(async {
        let mut rig = Rig::open("inf_smart_switched_on", hard("10.00")).await;
        let (primary, deployment) = switched_off(&rig, None).await;
        priced_by(&rig, "on", STUB).await;
        rig.smart_router_group("auto").await;
        rig.publish().await;
        rig.smart
            .set(runtime(routed_to(&["on", "primary"], "primary")));
        rig.admit_delay.store(3_000, Ordering::SeqCst);
        let (served, ()) = tokio::join!(
            rig.call(capped_chat("auto"), &[]),
            switch_on_during_the_admission(&rig, primary, deployment)
        );
        assert_eq!(served.unwrap().headers.model_group, "primary");
        let plans = rig.plans.lock().unwrap().clone();
        assert_eq!(plans.len(), 2, "the router's ticket is given up");
        assert_eq!(plans[1].deployment, Some(deployment));
        assert!(plans[1].ops[0].bound.amount > Money::ZERO);
        assert_eq!(rig.stub.calls.load(Ordering::SeqCst), 1);
        assert_eq!(rig.stack.in_state("settled").await, 1);
        rig.close().await;
    })
    .await;
}

/// A group of the dearer stub is a candidate the router never picks here: the router is still
/// admitted at its bound, the largest over the candidates, and never at zero.
#[tokio::test]
async fn router_group_bound_is_the_max_over_authorized_candidate_groups_never_zero() {
    bounded(async {
        let mut rig = Rig::open("inf_smart_bound_max", Setup::default()).await;
        priced_by(&rig, "cheap", STUB).await;
        priced_by(&rig, "dear", OPENAI_STUB).await;
        rig.smart_router_group("auto").await;
        rig.publish().await;
        *rig.stub_openai.bound_per_input_token.lock().unwrap() = Decimal::new(1, 3);
        rig.smart
            .set(runtime(routed_to(&["cheap", "dear"], "cheap")));

        let routed = rig.call(long_chat("auto"), &[]).await.unwrap();
        let router_bound = last_bound(&rig);
        let router_unboundable = rig.plans.lock().unwrap().last().unwrap().unboundable;
        rig.call(long_chat("cheap"), &[]).await.unwrap();
        let cheap_bound = last_bound(&rig);
        rig.call(long_chat("dear"), &[]).await.unwrap();
        let dear_bound = last_bound(&rig);

        assert_eq!(routed.headers.model_group, "cheap");
        assert!(cheap_bound > Money::ZERO);
        assert!(
            dear_bound > cheap_bound,
            "the setup prices the two candidates apart: {dear_bound:?} vs {cheap_bound:?}"
        );
        assert_eq!(
            router_bound, dear_bound,
            "the router is admitted at the largest bound over its candidates"
        );
        assert_eq!(router_unboundable, None, "never a zero placeholder bound");
        rig.close().await;
    })
    .await;
}

const SMALL_MODEL: &str = "gpt-3.5-turbo";
const BIG_MODEL: &str = "gpt-4.1";
const UNCATALOGUED_MODEL: &str = "a-model-the-catalog-does-not-know";

/// The output cap a router is admitted at is the largest over its candidates; a candidate whose
/// capacity the catalog does not know for one of its models keeps its own cap (its group default)
/// rather than being held to the capacity of the models the catalog does know.
#[tokio::test]
async fn router_group_max_output_is_the_max_over_candidates_and_unknown_capacity_stays_unknown() {
    bounded(async {
        let mut rig = Rig::open("inf_smart_max_output", Setup::default()).await;
        for (name, model) in [("small", SMALL_MODEL), ("big", BIG_MODEL)] {
            let group = rig
                .group_granted(name, ModelGroupKind::Exact, GroupPolicy::default(), true)
                .await;
            rig.deployment(group, STUB, closed_base(), model).await;
        }
        rig.smart_router_group("auto").await;
        rig.publish().await;
        let (small_cap, big_cap) = (ceiling(&rig, SMALL_MODEL), ceiling(&rig, BIG_MODEL));
        let unknown_default = big_cap * 2;
        let mixed = rig
            .group_granted(
                "mixed",
                ModelGroupKind::Exact,
                GroupPolicy {
                    admission: serde_json::from_value(
                        json!({ "default_max_output_tokens": unknown_default }),
                    )
                    .unwrap(),
                    ..GroupPolicy::default()
                },
                true,
            )
            .await;
        rig.deployment(mixed, STUB, closed_base(), SMALL_MODEL)
            .await;
        rig.deployment(mixed, STUB, closed_base(), UNCATALOGUED_MODEL)
            .await;
        rig.publish().await;
        assert!(small_cap < big_cap);

        rig.smart
            .set(runtime(routed_to(&["small", "big"], "small")));
        let served = rig.call(chat("auto"), &[]).await.unwrap();
        assert_eq!(served.headers.model_group, "small");
        assert_eq!(
            rig.plans.lock().unwrap().last().unwrap().max_output,
            big_cap,
            "the largest cap over the candidates, not the cap of the one chosen"
        );

        rig.smart
            .set(runtime(routed_to(&["small", "mixed"], "small")));
        rig.call(chat("auto"), &[]).await.unwrap();
        assert_eq!(
            rig.plans.lock().unwrap().last().unwrap().max_output,
            unknown_default,
            "an unknown capacity is not taken as the capacity of the known model"
        );
        rig.close().await;
    })
    .await;
}

/// One candidate the router does not even pick has no price: the router's call cannot be bounded,
/// a hard budget refuses it with `cost_unbounded` and nothing is sent, while the priced candidate
/// alone is served.
#[tokio::test]
async fn candidate_without_a_price_makes_the_router_call_unboundable_and_hard_budget_402_cost_unbounded()
 {
    bounded(async {
        let mut rig = Rig::open(
            "inf_smart_unpriced",
            Setup {
                team_policy: Some(policy(Some(monthly("10.00")), None)),
                ..Setup::default()
            },
        )
        .await;
        priced_by(&rig, "priced", STUB).await;
        priced_by(&rig, "unpriced", OPENAI_STUB).await;
        rig.smart_router_group("auto").await;
        rig.publish().await;
        let missing = Unboundable {
            unit: "tokens",
            reason: PRICE_MISSING,
        };
        *rig.stub_openai.bound_refusal.lock().unwrap() = Some(missing);
        rig.smart.set(runtime(routed_to(&["priced", "unpriced"], "priced")));

        let refused = rig.call(chat("auto"), &[]).await;

        assert!(
            matches!(
                &refused,
                Err(AppError::Admission(AdmissionFailure::Unboundable(refusal))) if *refusal == missing
            ),
            "{refused:?}"
        );
        assert_eq!(
            rig.plans.lock().unwrap().last().unwrap().unboundable,
            Some(missing),
            "the router's plan is unboundable"
        );
        assert_eq!(rig.stub.calls.load(Ordering::SeqCst), 0, "nothing was sent");
        assert_eq!(rig.stack.operations().await, 0);
        let direct = rig.call(chat("priced"), &[]).await;
        assert!(direct.is_ok(), "the priced group alone is bounded: {direct:?}");
        rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn router_group_without_settings_is_model_unavailable() {
    bounded(async {
        let mut rig = Rig::open("inf_smart_no_settings", Setup::default()).await;
        stubbed(&rig, "open", true).await;
        let router = rig.smart_router_group("auto").await;
        // A routing policy that does not decode (an unknown field) leaves the group without
        // settings: it stays in the snapshot as an unavailable placeholder.
        sqlx::query!(
            "UPDATE model_groups SET routing_policy = $2 WHERE id = $1",
            to_uuid(router.ulid()),
            json!({ "stratgy": "least_busy" })
        )
        .execute(rig.pg())
        .await
        .unwrap();
        rig.publish().await;
        rig.smart.set(runtime(to("open")));
        let snapshot = rig.stack.running.handle.load();
        assert!(
            snapshot
                .global
                .model_groups
                .iter()
                .any(|row| row.id == router && row.settings.is_none()),
            "the router group is loaded without settings"
        );

        let outcome = rig.call(chat("auto"), &[]).await;

        assert!(
            matches!(outcome, Err(AppError::ModelUnavailable { group }) if group == router),
            "{outcome:?}"
        );
        assert_eq!(rig.stub.calls.load(Ordering::SeqCst), 0);
        rig.close().await;
    })
    .await;
}

/// The router is admitted at the bound over its candidates (the dearer one here) and the call is
/// served by the cheaper target: the operation settles at the target's actual cost and the
/// difference is released from the budget.
#[tokio::test]
async fn admission_difference_between_the_bound_and_the_target_actual_is_released_at_settlement() {
    bounded(async {
        let mut rig = Rig::open(
            "inf_smart_released",
            Setup {
                key_policy: Some(policy(Some(monthly("10.00")), None)),
                ..Setup::default()
            },
        )
        .await;
        priced_by(&rig, "cheap", STUB).await;
        priced_by(&rig, "dear", OPENAI_STUB).await;
        rig.smart_router_group("auto").await;
        rig.publish().await;
        *rig.stub_openai.bound_per_input_token.lock().unwrap() = Decimal::new(1, 3);
        rig.smart
            .set(runtime(routed_to(&["cheap", "dear"], "cheap")));

        let (request, routed) = super::attached::call(&rig, long_chat("auto")).await;
        let routed = routed.unwrap();

        let cost = expected_cost(&rig);
        let reserved_at = last_bound(&rig);
        assert_eq!(routed.headers.model_group, "cheap");
        assert_eq!(routed.headers.response_cost, Some(cost));
        assert!(cost < reserved_at, "{cost:?} vs {reserved_at:?}");
        let ops = super::attached::ops(&rig, request).await;
        assert_eq!(ops[0].4, "settled");
        assert_eq!(
            ops[0].11,
            reserved_at.amount(),
            "the operation was admitted at the router's bound"
        );
        assert_eq!(
            ops[0].10,
            Some(cost.amount()),
            "and settled at the target's actual"
        );
        let (settled, reserved) = super::attached::key_account(&rig).await;
        assert_eq!(reserved, Decimal::ZERO, "the difference was released");
        assert_eq!(settled, cost.amount());
        rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn router_group_without_a_grant_is_not_resolvable_by_the_caller() {
    bounded(async {
        let mut rig = Rig::open("inf_smart_ungranted_router", Setup::default()).await;
        stubbed(&rig, "open", true).await;
        let router = rig
            .smart_router_group_in(
                None,
                "auto",
                "quality",
                json!({"available_models": ["open"]}),
                false,
            )
            .await;
        rig.publish().await;
        rig.smart.set(runtime(to("open")));
        let snapshot = rig.stack.running.handle.load();
        let principal = rig.principal().await;
        assert!(litellm_app::router::group_row(&snapshot, &principal, router).is_none());

        let outcome = rig.call(chat("auto"), &[]).await;

        assert!(
            matches!(outcome, Err(AppError::ModelNotFound)),
            "{outcome:?}"
        );
        assert_eq!(rig.stub.calls.load(Ordering::SeqCst), 0);
        rig.close().await;
    })
    .await;
}

/// A routing policy whose retries wait 1 ms and that falls back to `fallbacks`.
fn falling_back_to(fallbacks: Vec<ModelGroupId>) -> RoutingPolicy {
    let mut routing = RoutingPolicy::default();
    routing.retry.base_ms = 1;
    routing.retry.max_ms = 1;
    routing.fallbacks.generic = fallbacks;
    routing
}

/// The target's failure falls back along the target's own chain, never the router's; the router's
/// fallback serves only when no tier is available to the caller.
#[tokio::test]
async fn fallback_chain_comes_from_the_target_and_the_router_fallback_applies_only_when_all_tiers_are_unavailable()
 {
    bounded(async {
        let mut rig = Rig::open("inf_smart_fallbacks", Setup::default()).await;
        let backup = stubbed(&rig, "backup", true).await;
        let router_fallback = stubbed(&rig, "router-fallback", true).await;
        stubbed(&rig, "closed", false).await;
        let primary = rig
            .group_granted(
                "primary",
                ModelGroupKind::Exact,
                GroupPolicy {
                    routing: falling_back_to(vec![backup]),
                    ..GroupPolicy::default()
                },
                true,
            )
            .await;
        rig.deployment(
            primary,
            "mistral",
            base_of("127.0.0.1:1".parse().unwrap()),
            "mistral-small-latest",
        )
        .await;
        let router = rig.smart_router_group("auto").await;
        sqlx::query!(
            "UPDATE model_groups SET routing_policy = $2 WHERE id = $1",
            to_uuid(router.ulid()),
            serde_json::to_value(falling_back_to(vec![router_fallback])).unwrap()
        )
        .execute(rig.pg())
        .await
        .unwrap();
        rig.publish().await;
        rig.smart.set(runtime(to("primary")));

        let failed_over = rig.call(chat("auto"), &[]).await.unwrap();

        assert!(failed_over.headers.fallback);
        assert_eq!(
            failed_over.headers.model_group, "backup",
            "the target's own chain serves its failure"
        );
        assert!(
            rig.plans
                .lock()
                .unwrap()
                .iter()
                .all(|plan| plan.served_group != router_fallback),
            "the router's fallback is not used while a tier is available"
        );

        rig.smart.set(runtime(routed_to(&["primary"], "closed")));
        let no_tier = rig.call(chat("auto"), &[]).await.unwrap();

        assert_eq!(no_tier.headers.model_group, "router-fallback");
        rig.close().await;
    })
    .await;
}

/// The target group is routed with the request's own filters: a signature pins the call to the
/// provider family that issued it, and a deployment that cannot speak the request's protocol is
/// never a candidate.
#[tokio::test]
async fn target_continuity_and_capability_filters_still_apply() {
    bounded(async {
        use litellm_app::router::provenance::wrap;
        use litellm_domain::continuity::Provenance;
        use litellm_domain::router::ContinuityDomain;
        let mut rig = Rig::open("inf_smart_target_filters", Setup::default()).await;
        let target = rig
            .group_granted(
                "target",
                ModelGroupKind::Exact,
                GroupPolicy::default(),
                true,
            )
            .await;
        let embeddings_only = rig
            .deployment(target, STUB_EMBED, closed_base(), PRICED_MODEL)
            .await;
        rig.deployment(target, OPENAI_STUB, closed_base(), PRICED_MODEL)
            .await;
        let issuing_family = rig
            .deployment(target, STUB, closed_base(), PRICED_MODEL)
            .await;
        rig.smart_router_group("auto").await;
        rig.publish().await;
        rig.smart.set(runtime(to("target")));
        let signed = wrap(
            &*rig.sealer,
            &Provenance {
                domain: ContinuityDomain::ProviderFamily(STUB.to_owned()),
                team: rig.stack.fx.team,
                issued_at_ms: 1_762_000_000_000,
            },
            "raw-signature",
        );
        let continued = json!({"model": "auto", "messages": [
            {"role": "user", "content": "hi"},
            {"role": "assistant", "content": "thought",
             "thinking_blocks": [{"type": "thinking", "thinking": "x", "signature": signed}]},
            {"role": "user", "content": "go on"}]});

        for _ in 0..6 {
            let served = rig.call(continued.clone(), &[]).await.unwrap();
            assert_eq!(
                served.headers.deployment,
                Some(issuing_family),
                "the signature keeps the call in its provider family"
            );
        }
        assert_eq!(rig.stub_openai.calls.load(Ordering::SeqCst), 0);
        for _ in 0..6 {
            let served = rig.call(chat("auto"), &[]).await.unwrap();
            assert_ne!(served.headers.deployment, Some(embeddings_only));
        }
        assert_eq!(
            rig.stub_embed.calls.load(Ordering::SeqCst),
            0,
            "an embeddings-only deployment never serves a chat call"
        );
        rig.close().await;
    })
    .await;
}
