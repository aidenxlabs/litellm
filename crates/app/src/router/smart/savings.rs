//! The counterfactual a complexity router's savings are measured against (design §8.24.7): the
//! candidate of the profile's pool that is dearest on the fixed reference request. The pool and the
//! prices are facts of the profile and the price version, not of the caller, so the answer is cached
//! per (profile, profile version, price version) and never derived in a dry run.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::Mutex;

use litellm_domain::cost::apply::{CostBreakdown, PricingContext, apply, apply_peak};
use litellm_domain::cost::meter::Meter;
use litellm_domain::cost::version::{OverridesRevision, PriceVersion};
use litellm_domain::money::Money;
use litellm_domain::router::policy::CAPTURE_PLACEHOLDER;
use litellm_domain::smart_routing::baseline::Provenance;
use litellm_domain::smart_routing::decision::RoutingDecision;
use litellm_domain::smart_routing::profile::{ComplexityCfg, ComplexityTier, RouterProfileConfig};
use litellm_domain::smart_routing::savings_baseline::{
    Baseline, BaselineCache, Candidate, PriceCatalogView, REFERENCE_CACHE_READ_TOKENS,
    REFERENCE_CACHE_WRITE_TOKENS, REFERENCE_COMPLETION_TOKENS, REFERENCE_PROMPT_TOKENS, Savings,
    SettledCost, derive, price_comparison, token_cost,
};
use litellm_domain::usage::{Usage, UsageSource};
use litellm_ports::autorouter_baseline::BaselinePricer;
use litellm_ports::config::{DeploymentRow, ModelGroupRow, RouterProfileRow};
use litellm_ports::provider::upstream_model_of;
use rust_decimal::Decimal;

use crate::config::Snapshot;

/// The built-in tiers from the most severe down.
const SEVERITY: [ComplexityTier; 5] = [
    ComplexityTier::Reasoning,
    ComplexityTier::Complex,
    ComplexityTier::Medium,
    ComplexityTier::Simple,
    ComplexityTier::NonReasoning,
];

/// Derives and remembers the savings baselines of the complexity profiles.
#[derive(Default)]
pub struct SavingsBaselines {
    cache: Mutex<BaselineCache>,
}

impl SavingsBaselines {
    /// The baseline of `profile`; `None` for a profile of another kind, a pool that cannot be priced
    /// or a snapshot without an active catalog.
    pub fn of(&self, snapshot: &Snapshot, profile: &RouterProfileRow) -> Option<Baseline> {
        let Some(RouterProfileConfig::Complexity(config)) = &profile.config else {
            return None;
        };
        let version = price_version(snapshot)?;
        let derived = || {
            let pool = Pool::of(snapshot, profile, config);
            derive(&pool.candidates, &pool)
        };
        let mut cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        cache.get_or_derive(profile.id, profile.version, version, derived)
    }
}

pub(super) fn version_of(snapshot: &Snapshot) -> Option<PriceVersion> {
    Some(PriceVersion {
        catalog: snapshot.global.active_catalog.as_ref()?.id,
        overrides: OverridesRevision(snapshot.global.overrides_revision),
    })
}

fn price_version(snapshot: &Snapshot) -> Option<u64> {
    let mut hasher = DefaultHasher::new();
    version_of(snapshot)?.hash(&mut hasher);
    Some(hasher.finish())
}

/// The models the tiers of a profile can run, with the deployments they came from.
struct Pool<'a> {
    snapshot: &'a Snapshot,
    owner: Option<litellm_domain::ids::OrgId>,
    candidates: Vec<Candidate>,
    deployments: Vec<(Candidate, DeploymentRow)>,
    at: jiff::Timestamp,
}

impl<'a> Pool<'a> {
    fn of(snapshot: &'a Snapshot, profile: &RouterProfileRow, config: &ComplexityCfg) -> Pool<'a> {
        let mut pool = Pool {
            snapshot,
            owner: profile.owner_org,
            candidates: Vec::new(),
            deployments: Vec::new(),
            at: jiff::Timestamp::now(),
        };
        for name in pool_groups(config) {
            pool.add_group(&name);
        }
        pool.candidates.sort();
        pool.candidates.dedup();
        pool
    }

    /// A group of the profile's own scope: the organization's, else the gateway's.
    fn group(&self, name: &str) -> Option<&'a ModelGroupRow> {
        let own = self
            .owner
            .and_then(|org| self.snapshot.orgs.get(&org))
            .and_then(|config| config.model_groups.iter().find(|row| row.name == name));
        own.or_else(|| {
            self.snapshot
                .global
                .model_groups
                .iter()
                .find(|row| row.name == name)
        })
    }

    fn deployments_of(&self, group: &ModelGroupRow) -> Vec<&'a DeploymentRow> {
        let own = self
            .owner
            .and_then(|org| self.snapshot.orgs.get(&org))
            .map(|config| config.deployments.as_slice())
            .unwrap_or_default();
        own.iter()
            .chain(self.snapshot.global.deployments.iter())
            .filter(|row| row.model_group_id == group.id && row.enabled)
            .filter(|row| !row.upstream_model.contains(CAPTURE_PLACEHOLDER))
            .collect()
    }

    /// A tier entry that names a group yields its deployments as `provider/model`; one that names
    /// no group is priced under its own name when that name carries a provider.
    fn add_group(&mut self, name: &str) {
        match self.group(name) {
            Some(group) => {
                for row in self.deployments_of(group) {
                    let candidate = Candidate {
                        model: format!("{}/{}", row.provider, upstream_model_of(row, None)),
                        deployment_id: Some(row.id),
                    };
                    self.candidates.push(candidate.clone());
                    self.deployments.push((candidate, row.clone()));
                }
            }
            None if name.contains('/') => self.candidates.push(Candidate {
                model: name.to_owned(),
                deployment_id: None,
            }),
            None => {}
        }
    }

    fn usage(fold_cache: bool) -> Usage {
        let (read, write) = if fold_cache {
            (0, 0)
        } else {
            (REFERENCE_CACHE_READ_TOKENS, REFERENCE_CACHE_WRITE_TOKENS)
        };
        Usage {
            input_uncached: REFERENCE_PROMPT_TOKENS - read - write,
            cache_read: read,
            cache_write_5m: write,
            output_text: REFERENCE_COMPLETION_TOKENS,
            usage_source: UsageSource::Estimated,
            ..Usage::default()
        }
    }
}

impl PriceCatalogView for Pool<'_> {
    fn reference_cost(&self, candidate: &Candidate) -> Option<Money> {
        let entry = match candidate.deployment_id {
            Some(id) => {
                let (_, row) = self
                    .deployments
                    .iter()
                    .find(|(c, _)| c.deployment_id == Some(id))?;
                self.snapshot
                    .priced_entry(row, &upstream_model_of(row, None), self.at)?
            }
            None => self
                .snapshot
                .entry_for(self.owner, "", &candidate.model, None)?,
        };
        let ctx = PricingContext {
            at: self.at,
            explicit_cache: false,
            price_version: version_of(self.snapshot)?,
        };
        let price = |usage: &Usage| {
            apply_peak(
                &entry.lowered.prices,
                &entry.lowered.adjustments,
                usage,
                &ctx,
            )
            .ok()
        };
        let mut cost = price(&Pool::usage(false))?;
        if cost
            .price_missing
            .iter()
            .any(|meter| matches!(meter, Meter::CacheRead { .. } | Meter::CacheWrite { .. }))
        {
            cost = price(&Pool::usage(true))?;
        }
        cost.price_missing.is_empty().then_some(cost.total)
    }
}

/// The group names a profile's baseline pool draws on: the most severe configured built-in tier,
/// or every tier when the profile defines its own tiers (they have no severity order).
fn pool_groups(config: &ComplexityCfg) -> Vec<String> {
    let names = |target: &litellm_domain::smart_routing::tiers::TierTarget| {
        target
            .model_names()
            .into_iter()
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    if config.tier_definitions.is_some() {
        return config.tiers.values().flat_map(names).collect();
    }
    SEVERITY
        .iter()
        .find_map(|tier| config.tiers.get(tier.name()))
        .map(names)
        .unwrap_or_default()
}

/// Input tokens the unit price of a group is taken over; the price per token is its cost divided
/// by this, so the figure keeps the precision of the catalog's per-token prices.
const PRICE_VIEW_INPUT_TOKENS: u64 = 1_000_000;

/// What one input token of the models of a group costs, as the catalog prices it: the dearest of
/// the group's deployments, because the router may land on any of them. `None` when the group has
/// no deployment, a deployment is a wildcard, or any deployment cannot be priced: an unpriced
/// group is never priced at zero, and a ranking gives it no cost advantage.
///
/// This is the one price view of the smart routers; the savings baseline prices its candidates
/// through the same `apply_peak` call.
pub fn input_cost_per_token(snapshot: &Snapshot, rows: &[DeploymentRow]) -> Option<f64> {
    use rust_decimal::prelude::ToPrimitive;
    if rows.is_empty() {
        return None;
    }
    let at = jiff::Timestamp::now();
    let ctx = PricingContext {
        at,
        explicit_cache: false,
        price_version: version_of(snapshot)?,
    };
    let usage = Usage {
        input_uncached: PRICE_VIEW_INPUT_TOKENS,
        usage_source: UsageSource::Estimated,
        ..Usage::default()
    };
    let mut dearest: Option<Money> = None;
    for row in rows {
        if row.upstream_model.contains(CAPTURE_PLACEHOLDER) {
            return None;
        }
        let entry = snapshot.priced_entry(row, &upstream_model_of(row, None), at)?;
        let cost = apply_peak(
            &entry.lowered.prices,
            &entry.lowered.adjustments,
            &usage,
            &ctx,
        )
        .ok()?;
        if !cost.price_missing.is_empty() {
            return None;
        }
        dearest = Some(match dearest {
            Some(best) if best.amount() >= cost.total.amount() => best,
            _ => cost.total,
        });
    }
    dearest?
        .amount()
        .to_f64()
        .map(|total| total / PRICE_VIEW_INPUT_TOKENS as f64)
}

/// The token buckets of `usage` with its service tier and region: what a baseline comparison
/// prices. Tool calls and request surcharges are not the model's and are left out.
fn tokens_of(usage: &Usage) -> Usage {
    Usage {
        input_uncached: usage.input_uncached,
        cache_read: usage.cache_read,
        cache_write_5m: usage.cache_write_5m,
        cache_write_1h: usage.cache_write_1h,
        cache_write_12h: usage.cache_write_12h,
        output_text: usage.output_text,
        output_reasoning: usage.output_reasoning,
        service_tier: usage.service_tier,
        region_class: usage.region_class,
        usage_source: usage.usage_source,
        ..Usage::default()
    }
}

/// `usage` with the cache buckets the baseline has no price for moved to plain input: a missing
/// cache rate is not a free bucket, the baseline pays its input rate for those tokens.
fn fold_unpriced_cache(usage: &Usage, reads: bool, writes: bool) -> Usage {
    let mut folded = usage.clone();
    if reads {
        folded.input_uncached = folded.input_uncached.saturating_add(folded.cache_read);
        folded.cache_read = 0;
    }
    if writes {
        folded.input_uncached = folded
            .input_uncached
            .saturating_add(folded.cache_write_5m)
            .saturating_add(folded.cache_write_1h)
            .saturating_add(folded.cache_write_12h);
        folded.cache_write_5m = 0;
        folded.cache_write_1h = 0;
        folded.cache_write_12h = 0;
    }
    folded
}

/// What the tokens of `usage` would have cost on the savings baseline of `decision` (design
/// §8.24.7), priced at `at` the way a call of the baseline deployment is: its deployment's catalog
/// entry and cost adjustment, or for a baseline that names no deployment its `provider/model`
/// entry. Cache buckets the baseline has no rate for are priced as input. `None` without a
/// baseline, an active catalog or a price for every meter: an unpriced baseline is never 0.
pub fn baseline_token_cost(
    snapshot: &Snapshot,
    org: litellm_domain::ids::OrgId,
    decision: &RoutingDecision,
    usage: &Usage,
    at: jiff::Timestamp,
) -> Option<Decimal> {
    let entry = match decision.savings_baseline_deployment_id {
        Some(id) => {
            let (row, _) = snapshot.deployment(org, id)?;
            snapshot.priced_entry(row, &upstream_model_of(row, None), at)?
        }
        None => snapshot.entry_for(None, "", decision.savings_baseline_model.as_deref()?, None)?,
    };
    let ctx = PricingContext {
        at,
        explicit_cache: false,
        price_version: version_of(snapshot)?,
    };
    let price = |usage: &Usage| {
        apply(
            &entry.lowered.prices,
            &entry.lowered.adjustments,
            usage,
            &ctx,
        )
        .ok()
    };
    let usage = tokens_of(usage);
    let mut cost = price(&usage)?;
    let reads = cost
        .price_missing
        .iter()
        .any(|meter| matches!(meter, Meter::CacheRead { .. }));
    let writes = cost
        .price_missing
        .iter()
        .any(|meter| matches!(meter, Meter::CacheWrite { .. }));
    if reads || writes {
        cost = price(&fold_unpriced_cache(&usage, reads, writes))?;
    }
    token_cost(&cost)
}

/// The saving a settled user turn records when it settles (design §8.24.7): only for a decision
/// that carries a savings baseline, and only when the turn touched no cache, since without the
/// baseline's own usage the cache it would have had is unknown (`None`, never 0). A turn the
/// baseline comparison observes is corrected when its comparison is published.
pub fn settled_savings(
    snapshot: &Snapshot,
    org: litellm_domain::ids::OrgId,
    decision: &RoutingDecision,
    usage: &Usage,
    cost: &CostBreakdown,
    at: jiff::Timestamp,
) -> Option<Savings> {
    decision.savings_baseline_model.as_ref()?;
    let cached = usage.cache_read > 0
        || usage.cache_write_5m > 0
        || usage.cache_write_1h > 0
        || usage.cache_write_12h > 0;
    if cached {
        return None;
    }
    let settled = SettledCost::of(cost, decision.classifier_cost);
    price_comparison(
        &settled,
        Provenance::Modeled,
        baseline_token_cost(snapshot, org, decision, usage, at),
    )
}

/// Prices baseline usage from the running snapshot, for the publication of the comparisons.
pub struct SnapshotBaselinePricer {
    snapshot: crate::config::SnapshotHandle,
}

impl SnapshotBaselinePricer {
    pub fn new(snapshot: crate::config::SnapshotHandle) -> SnapshotBaselinePricer {
        SnapshotBaselinePricer { snapshot }
    }
}

impl BaselinePricer for SnapshotBaselinePricer {
    fn baseline_token_cost(
        &self,
        org: litellm_domain::ids::OrgId,
        at: jiff::Timestamp,
        decision: &RoutingDecision,
        usage: &Usage,
    ) -> Option<Decimal> {
        baseline_token_cost(&self.snapshot.load(), org, decision, usage, at)
    }
}
