//! What the smart routers read from the price catalog and how a tier's parameters land in a
//! body (design §8.24.7): the input price of a group is its dearest deployment and unpriced when
//! any deployment cannot be priced, the savings baseline prices tier entries that name no group,
//! a tier's overrides never reshape a body that is not an object, and a baseline prices the cache
//! buckets it has no rate for at its input rate.

use litellm_app::router::smart::params::overlay;
use litellm_app::router::smart::savings::{SavingsBaselines, input_cost_per_token};
use litellm_domain::ids::RouterProfileId;
use litellm_domain::smart_routing::profile::{RouterKind, RouterProfileConfig};
use litellm_domain::smart_routing::savings_baseline::Candidate;
use litellm_domain::smart_routing::tiers::{ReasoningEffort, TierParams};
use litellm_ports::config::{DeploymentRow, RouterProfileRow};
use litellm_ports::provider::Protocol;
use serde_json::{Value, json};
use ulid::Ulid;

use crate::app::router::fixture::World;
use crate::support::bounded;

const CATALOG: &str = r#"{
    "small": {"litellm_provider": "openai", "mode": "chat",
              "input_cost_per_token": 0.00001, "output_cost_per_token": 0.00002},
    "big": {"litellm_provider": "openai", "mode": "chat",
            "input_cost_per_token": 0.000001, "output_cost_per_token": 0.000002},
    "unpriced": {"litellm_provider": "openai", "mode": "chat"},
    "output-only": {"litellm_provider": "openai", "mode": "chat", "output_cost_per_token": 0.00002},
    "vendor/flat": {"mode": "chat",
                    "input_cost_per_token": 0.00003, "output_cost_per_token": 0.00006}
}"#;

fn rows(w: &World, ids: &[litellm_domain::ids::DeploymentId]) -> Vec<DeploymentRow> {
    ids.iter()
        .filter_map(|id| w.deployments.iter().find(|row| row.id == *id))
        .cloned()
        .collect()
}

fn complexity_profile(stored: Value) -> RouterProfileRow {
    profile(RouterKind::Complexity, stored)
}

fn profile(kind: RouterKind, stored: Value) -> RouterProfileRow {
    let config = RouterProfileConfig::from_stored(kind, stored).unwrap();
    RouterProfileRow {
        id: RouterProfileId::new(Ulid::new()),
        owner_org: None,
        name: "auto".to_owned(),
        kind,
        config: Some(config),
        default_target: None,
        tags: Vec::new(),
        version: 1,
    }
}

#[tokio::test]
async fn a_group_is_priced_at_its_dearest_deployment_and_unpriced_when_one_cannot_be_priced() {
    bounded(async {
        let mut w = World::new();
        w.catalog = Some(CATALOG.as_bytes().to_vec());
        let g = w.group("gpt", Default::default());
        let small = w.deployment_with(g, "openai", |row| row.upstream_model = "small".to_owned());
        let big = w.deployment_with(g, "openai", |row| row.upstream_model = "big".to_owned());
        let unpriced = w.deployment_with(g, "openai", |row| {
            row.upstream_model = "unpriced".to_owned();
        });
        let output_only = w.deployment_with(g, "openai", |row| {
            row.upstream_model = "output-only".to_owned();
        });
        let wild = w.wildcard_group("wild/*", Default::default());
        let captured = w.deployment_with(wild, "openai", |row| {
            row.upstream_model = "{capture}".to_owned();
        });
        let snapshot = w.publish().await.load();

        assert_eq!(
            input_cost_per_token(&snapshot, &rows(&w, &[big, small, big])),
            Some(0.00001),
            "the dearest deployment prices the group, wherever it stands"
        );
        assert_eq!(
            input_cost_per_token(&snapshot, &rows(&w, &[small, unpriced])),
            None,
            "one unpriced deployment leaves the group unpriced"
        );
        assert_eq!(
            input_cost_per_token(&snapshot, &rows(&w, &[small, output_only])),
            None,
            "a deployment priced for output only has no input price"
        );
        assert_eq!(
            input_cost_per_token(&snapshot, &rows(&w, &[small, captured])),
            None,
            "a wildcard deployment has no single price"
        );
    })
    .await;
}

#[tokio::test]
async fn the_savings_baseline_prices_a_provider_named_tier_entry_without_a_group() {
    bounded(async {
        let mut w = World::new();
        w.catalog = Some(CATALOG.as_bytes().to_vec());
        let g = w.group("gpt", Default::default());
        let small = w.deployment_with(g, "openai", |row| row.upstream_model = "small".to_owned());
        let output_only = w.group("output-only-group", Default::default());
        w.deployment_with(output_only, "openai", |row| {
            row.upstream_model = "output-only".to_owned();
        });
        let snapshot = w.publish().await.load();
        let baselines = SavingsBaselines::default();

        // Tiers of the operator's own: every tier is in the pool. "nogroup" names no group and no
        // provider, so it is not a candidate; "vendor/flat" names no group but a provider-qualified
        // model the catalog prices for any provider, and it is the dearest. The output-only model
        // cannot price the cached part of the reference request, nor the request without it.
        let custom = complexity_profile(json!({
            "tiers": {
                "fast": "nogroup",
                "deep": "vendor/flat",
                "grp": "gpt",
                "out": "output-only-group"
            },
            "tier_definitions": [
                {"name": "fast", "description": "quick"},
                {"name": "deep", "description": "slow"},
                {"name": "grp", "description": "group"},
                {"name": "out", "description": "output"}
            ]
        }));
        assert_eq!(
            baselines.of(&snapshot, &custom),
            Some(Candidate {
                model: "vendor/flat".to_owned(),
                deployment_id: None
            })
        );

        // Built-in tiers: only the most severe configured one is the pool.
        let built_in = complexity_profile(json!({
            "tiers": {"SIMPLE": "vendor/flat", "COMPLEX": "gpt"}
        }));
        assert_eq!(
            baselines.of(&snapshot, &built_in),
            Some(Candidate {
                model: "openai/small".to_owned(),
                deployment_id: Some(small)
            })
        );
    })
    .await;
}

/// Only a complexity router has a savings baseline (design §8.24.7): a quality or an adaptive
/// profile over the same priced group derives none, so its routing decisions record none.
#[tokio::test]
async fn only_complexity_routers_derive_a_baseline() {
    bounded(async {
        let mut w = World::new();
        w.catalog = Some(CATALOG.as_bytes().to_vec());
        let g = w.group("gpt", Default::default());
        let small = w.deployment_with(g, "openai", |row| row.upstream_model = "small".to_owned());
        let snapshot = w.publish().await.load();
        let baselines = SavingsBaselines::default();

        let complexity = profile(
            RouterKind::Complexity,
            json!({"tiers": {"SIMPLE": "gpt", "COMPLEX": "gpt"}}),
        );
        assert_eq!(
            baselines.of(&snapshot, &complexity),
            Some(Candidate {
                model: "openai/small".to_owned(),
                deployment_id: Some(small)
            })
        );
        for kind in [RouterKind::Quality, RouterKind::Adaptive] {
            let other = profile(kind, json!({"available_models": ["gpt"]}));
            assert_eq!(baselines.of(&snapshot, &other), None, "{kind:?}");
        }
    })
    .await;
}

#[test]
fn a_tier_overlay_leaves_a_non_object_body_alone_and_replaces_a_non_object_reasoning_field() {
    let params = TierParams {
        reasoning_effort: Some(ReasoningEffort::High),
        max_tokens: Some(64),
        ..TierParams::default()
    };

    let mut text = json!("a body that is not an object");
    overlay(&mut text, &params, Protocol::Responses);
    assert_eq!(text, json!("a body that is not an object"));

    let mut body = json!({"input": "hi", "reasoning": "low"});
    overlay(&mut body, &params, Protocol::Responses);
    assert_eq!(
        body,
        json!({"input": "hi", "reasoning": {"effort": "high"}, "max_output_tokens": 64})
    );
}

/// The cost a turn settled: `input` and `output` tokens at the "big" rates.
fn settled_breakdown(input: u64, output: u64) -> litellm_domain::cost::apply::CostBreakdown {
    use litellm_domain::cost::apply::{CostBreakdown, CostLine};
    use litellm_domain::cost::meter::{Meter, OutputUnit, TokenKind};
    use litellm_domain::money::{Money, Quantity, UnitPrice};
    let line = |meter, tokens: u64, per_token: &str| {
        let quantity = Quantity::from_u64(tokens);
        let unit_price = UnitPrice::new(per_token.parse().unwrap()).unwrap();
        CostLine {
            meter,
            quantity,
            unit_price,
            amount: unit_price.times(quantity).unwrap(),
        }
    };
    let lines = vec![
        line(Meter::TEXT_INPUT, input, "0.000001"),
        line(
            Meter::Output(OutputUnit::Token(TokenKind::Text)),
            output,
            "0.000002",
        ),
    ];
    let total = lines.iter().fold(rust_decimal::Decimal::ZERO, |sum, line| {
        sum + line.amount.amount()
    });
    CostBreakdown {
        total: Money::new(total),
        lines,
        price_missing: Default::default(),
        price_tier_fallback: Default::default(),
        price_version: litellm_domain::cost::version::PriceVersion {
            catalog: litellm_domain::ids::CatalogVersionId::new(Ulid::new()),
            overrides: litellm_domain::cost::version::OverridesRevision(0),
        },
    }
}

#[tokio::test]
async fn a_settled_turn_without_cache_tokens_is_estimated_on_its_baseline_and_never_with_them() {
    use litellm_app::router::smart::savings::settled_savings;
    use litellm_domain::ids::{ModelGroupId, OrgId};
    use litellm_domain::money::Money;
    use litellm_domain::smart_routing::decision::{Cause, RoutingDecision};
    use litellm_domain::smart_routing::savings_baseline::Savings;
    use litellm_domain::usage::Usage;
    bounded(async {
        let mut w = World::new();
        w.catalog = Some(CATALOG.as_bytes().to_vec());
        let g = w.group("gpt", Default::default());
        let baseline =
            w.deployment_with(g, "openai", |row| row.upstream_model = "small".to_owned());
        let unpriced = w.deployment_with(g, "openai", |row| {
            row.upstream_model = "unpriced".to_owned();
        });
        let snapshot = w.publish().await.load();
        let decision = |deployment| RoutingDecision {
            router_group_id: ModelGroupId::new(Ulid::new()),
            router_type: RouterKind::Complexity,
            profile_version: 1,
            cause: Cause::HeuristicScorer,
            tier: Some("SIMPLE".to_owned()),
            classifier_model: None,
            classifier_cost: Some(Money::new("0.0001".parse().unwrap())),
            savings_baseline_model: Some("openai/small".to_owned()),
            savings_baseline_deployment_id: Some(deployment),
            classifier_failure: None,
        };
        let org = OrgId::new(Ulid::new());
        let at = jiff::Timestamp::now();
        let uncached = Usage {
            input_uncached: 1000,
            output_text: 100,
            ..Usage::default()
        };
        // Served at the "big" rates for 0.0012; on "small" the same tokens cost 0.012. The saving
        // nets the classifier: 0.012 - 0.0012 - 0.0001.
        let cost = settled_breakdown(1000, 100);
        assert_eq!(
            settled_savings(&snapshot, org, &decision(baseline), &uncached, &cost, at),
            Some(Savings {
                baseline_cost: "0.012".parse().unwrap(),
                saved: "0.0107".parse().unwrap(),
            })
        );
        let cached = Usage {
            cache_read: 500,
            ..uncached.clone()
        };
        assert_eq!(
            settled_savings(&snapshot, org, &decision(baseline), &cached, &cost, at),
            None,
            "a turn that read the cache waits for its baseline usage"
        );
        assert_eq!(
            settled_savings(&snapshot, org, &decision(unpriced), &uncached, &cost, at),
            None,
            "an unpriced baseline is no estimate, never a zero saving"
        );
        let no_baseline = RoutingDecision {
            savings_baseline_model: None,
            savings_baseline_deployment_id: None,
            ..decision(baseline)
        };
        assert_eq!(
            settled_savings(&snapshot, org, &no_baseline, &uncached, &cost, at),
            None
        );
    })
    .await;
}

/// Rates of the savings baselines below: `small` has no cache rates, `reads-priced` a cache read
/// rate only, `output-only` no input rate.
const SAVINGS_CATALOG: &str = r#"{
    "small": {"litellm_provider": "openai", "mode": "chat",
              "input_cost_per_token": 0.00001, "output_cost_per_token": 0.00002},
    "reads-priced": {"litellm_provider": "openai", "mode": "chat",
                     "input_cost_per_token": 0.00001, "output_cost_per_token": 0.00002,
                     "cache_read_input_token_cost": 0.000001},
    "output-only": {"litellm_provider": "openai", "mode": "chat", "output_cost_per_token": 0.00002},
    "vendor/flat": {"mode": "chat",
                    "input_cost_per_token": 0.00003, "output_cost_per_token": 0.00006}
}"#;

fn baseline_decision(
    deployment: Option<litellm_domain::ids::DeploymentId>,
    model: Option<&str>,
) -> litellm_domain::smart_routing::decision::RoutingDecision {
    use litellm_domain::smart_routing::decision::{Cause, RoutingDecision};
    RoutingDecision {
        router_group_id: litellm_domain::ids::ModelGroupId::new(Ulid::new()),
        router_type: RouterKind::Complexity,
        profile_version: 1,
        cause: Cause::HeuristicScorer,
        tier: Some("COMPLEX".to_owned()),
        classifier_model: None,
        classifier_cost: None,
        savings_baseline_model: model.map(str::to_owned),
        savings_baseline_deployment_id: deployment,
        classifier_failure: None,
    }
}

/// 100 input, 200 cache read, 300 cache write (5 minutes), 400 cache write (1 hour) and 10 output
/// tokens.
fn cached_usage() -> litellm_domain::usage::Usage {
    litellm_domain::usage::Usage {
        input_uncached: 100,
        cache_read: 200,
        cache_write_5m: 300,
        cache_write_1h: 400,
        output_text: 10,
        ..litellm_domain::usage::Usage::default()
    }
}

fn dec(text: &str) -> rust_decimal::Decimal {
    text.parse().unwrap()
}

#[tokio::test]
async fn a_baseline_without_cache_rates_prices_its_cache_tokens_at_the_input_rate_never_free() {
    use litellm_app::router::smart::savings::baseline_token_cost;
    bounded(async {
        let mut w = World::new();
        w.catalog = Some(SAVINGS_CATALOG.as_bytes().to_vec());
        let g = w.group("gpt", Default::default());
        let plain = w.deployment_with(g, "openai", |row| row.upstream_model = "small".to_owned());
        let reads = w.deployment_with(g, "openai", |row| {
            row.upstream_model = "reads-priced".to_owned();
        });
        let no_input = w.deployment_with(g, "openai", |row| {
            row.upstream_model = "output-only".to_owned();
        });
        let snapshot = w.publish().await.load();
        let org = w.org;
        let at = jiff::Timestamp::now();
        let cost = |deployment| {
            baseline_token_cost(
                &snapshot,
                org,
                &baseline_decision(Some(deployment), Some("openai/any")),
                &cached_usage(),
                at,
            )
        };
        // No cache rate at all: the 900 cache tokens join the 100 input tokens at 0.00001, and the
        // 10 output tokens cost 0.00002 each: 0.01 + 0.0002.
        assert_eq!(cost(plain), Some(dec("0.0102")));
        // A cache read rate only: the reads stay at 0.000001, the 700 written tokens are input:
        // 800 * 0.00001 + 200 * 0.000001 + 0.0002.
        assert_eq!(cost(reads), Some(dec("0.0084")));
        assert_eq!(
            cost(no_input),
            None,
            "without an input rate the folded tokens have no price either: no estimate, never 0"
        );
    })
    .await;
}

#[tokio::test]
async fn a_baseline_named_by_model_alone_is_priced_from_its_catalog_entry() {
    use litellm_app::router::smart::savings::baseline_token_cost;
    use litellm_domain::usage::Usage;
    bounded(async {
        let mut w = World::new();
        w.catalog = Some(SAVINGS_CATALOG.as_bytes().to_vec());
        let snapshot = w.publish().await.load();
        let org = w.org;
        let at = jiff::Timestamp::now();
        let usage = Usage {
            input_uncached: 1000,
            output_text: 100,
            ..Usage::default()
        };
        let cost = |model: Option<&str>| {
            baseline_token_cost(&snapshot, org, &baseline_decision(None, model), &usage, at)
        };
        // 1000 * 0.00003 + 100 * 0.00006.
        assert_eq!(cost(Some("vendor/flat")), Some(dec("0.036")));
        assert_eq!(
            cost(Some("vendor/never-listed")),
            None,
            "a model the catalog does not list"
        );
        assert_eq!(cost(None), None, "a decision without a baseline");
    })
    .await;
}

#[tokio::test]
async fn the_snapshot_pricer_prices_on_the_running_snapshot_like_baseline_token_cost() {
    use litellm_app::router::smart::savings::{SnapshotBaselinePricer, baseline_token_cost};
    use litellm_ports::autorouter_baseline::BaselinePricer;
    bounded(async {
        let mut w = World::new();
        w.catalog = Some(SAVINGS_CATALOG.as_bytes().to_vec());
        let g = w.group("gpt", Default::default());
        let plain = w.deployment_with(g, "openai", |row| row.upstream_model = "small".to_owned());
        let handle = w.publish().await;
        let pricer = SnapshotBaselinePricer::new(handle.clone());
        let org = w.org;
        let at = jiff::Timestamp::now();
        let decision = baseline_decision(Some(plain), Some("openai/small"));
        let priced = pricer.baseline_token_cost(org, at, &decision, &cached_usage());
        assert_eq!(priced, Some(dec("0.0102")));
        assert_eq!(
            priced,
            baseline_token_cost(&handle.load(), org, &decision, &cached_usage(), at)
        );
        let gone = baseline_decision(
            Some(litellm_domain::ids::DeploymentId::new(Ulid::new())),
            Some("openai/small"),
        );
        assert_eq!(
            pricer.baseline_token_cost(org, at, &gone, &cached_usage()),
            None,
            "a baseline deployment the snapshot no longer has is no estimate"
        );
    })
    .await;
}
