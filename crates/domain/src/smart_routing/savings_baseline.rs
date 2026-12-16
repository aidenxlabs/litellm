//! The counterfactual a complexity router's savings are measured against (§8.24.7): the model the
//! traffic would have run on without a router, which is the priciest candidate of the hardest
//! tier. Candidates are ranked once against a fixed reference request, not per request.

use std::collections::BTreeMap;

use rust_decimal::Decimal;

use super::baseline::Provenance;
use crate::cost::apply::CostBreakdown;
use crate::cost::meter::{InputUnit, Meter, OutputUnit};
use crate::ids::{DeploymentId, RouterProfileId};
use crate::money::Money;

/// The fixed reference request: prompt tokens, of which cache read and cache write, and
/// completion tokens.
pub const REFERENCE_PROMPT_TOKENS: u64 = 20_000;
pub const REFERENCE_CACHE_READ_TOKENS: u64 = 19_000;
pub const REFERENCE_CACHE_WRITE_TOKENS: u64 = 1_000;
pub const REFERENCE_COMPLETION_TOKENS: u64 = 1_000;

/// A model a tier of the pool can run, provider-qualified, with the deployment it came from.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Candidate {
    pub model: String,
    pub deployment_id: Option<DeploymentId>,
}

pub type Baseline = Candidate;

/// What the price catalogue says about a candidate.
pub trait PriceCatalogView {
    /// The cost of the reference request on `candidate`; `None` when it cannot be priced.
    fn reference_cost(&self, candidate: &Candidate) -> Option<Money>;
}

/// The candidate that is dearest on the reference request. A candidate that cannot be priced or
/// prices to zero or less is left out; equal prices fall to the greatest of (price, model,
/// deployment id with none smallest), so the answer does not depend on the order of the pool.
/// `None` for an empty or fully unpriced pool, never an error.
pub fn derive(pool: &[Candidate], prices: &impl PriceCatalogView) -> Option<Baseline> {
    pool.iter()
        .filter_map(|candidate| {
            let cost = prices.reference_cost(candidate)?;
            (cost > Money::ZERO).then_some((cost, candidate))
        })
        .max_by(|(cost_a, a), (cost_b, b)| cost_a.cmp(cost_b).then_with(|| a.cmp(b)))
        .map(|(_, candidate)| candidate.clone())
}

/// Baselines per (profile, profile version, price catalogue version); a change of either version
/// derives again.
#[derive(Debug, Default)]
pub struct BaselineCache {
    entries: BTreeMap<(RouterProfileId, u64, u64), Option<Baseline>>,
}

impl BaselineCache {
    pub fn get_or_derive(
        &mut self,
        profile: RouterProfileId,
        profile_version: u64,
        price_version: u64,
        derive: impl FnOnce() -> Option<Baseline>,
    ) -> Option<Baseline> {
        self.entries
            .entry((profile, profile_version, price_version))
            .or_insert_with(derive)
            .clone()
    }
}

/// The saving of one routed turn against its baseline (§8.24.7): what the turn would have cost
/// on the baseline and how much less it cost, its classifier sub-call included. For display only,
/// never budgeted. `saved = baseline_cost − actual cost − classifier cost`, so the actual side is
/// `baseline_cost − saved`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Savings {
    pub baseline_cost: Decimal,
    pub saved: Decimal,
}

impl Savings {
    /// What the turn cost with its classifier: the actual side of the comparison.
    pub fn actual(&self) -> Decimal {
        self.baseline_cost - self.saved
    }
}

/// What a settled turn cost: its settled amount, the part of it its tokens were billed (`None`
/// when a meter went unpriced) and the classifier the router called for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SettledCost {
    pub spend: Decimal,
    pub token_cost: Option<Decimal>,
    pub classifier: Decimal,
}

impl SettledCost {
    pub fn of(cost: &CostBreakdown, classifier: Option<Money>) -> SettledCost {
        SettledCost {
            spend: cost.total.amount(),
            token_cost: token_cost(cost),
            classifier: classifier.map_or(Decimal::ZERO, |cost| cost.amount()),
        }
    }
}

fn is_token(meter: &Meter) -> bool {
    matches!(
        meter,
        Meter::Input(InputUnit::Token(_))
            | Meter::Output(OutputUnit::Token(_) | OutputUnit::ReasoningToken)
            | Meter::CacheRead { .. }
            | Meter::CacheWrite { .. }
    )
}

/// The part of `cost` its tokens were billed: the token lines, cache included. Tool calls,
/// request surcharges and other meters are facts of the request, not of the model that served
/// it, and are left out on both sides. `None` when a meter went unpriced.
pub fn token_cost(cost: &CostBreakdown) -> Option<Decimal> {
    if !cost.is_complete() {
        return None;
    }
    cost.lines
        .iter()
        .filter(|line| is_token(&line.meter))
        .try_fold(Decimal::ZERO, |sum, line| {
            sum.checked_add(line.amount.amount())
        })
}

/// Prices a comparison (the port of `price_baseline_comparison`). On the identical path the
/// baseline cost is the settled amount, so the saving is minus the classifier. A modelled
/// baseline swaps the turn's token cost for `baseline_token_cost`, the cost of the baseline
/// usage on the baseline; without either, or below zero, there is no estimate (`None`, never 0).
pub fn price_comparison(
    settled: &SettledCost,
    provenance: Provenance,
    baseline_token_cost: Option<Decimal>,
) -> Option<Savings> {
    let actual = settled.spend.checked_add(settled.classifier)?;
    let baseline = match provenance {
        Provenance::ObservedIdentical => settled.spend,
        Provenance::Modeled => settled
            .spend
            .checked_add(baseline_token_cost?)?
            .checked_sub(settled.token_cost?)?,
    };
    if baseline < Decimal::ZERO {
        return None;
    }
    Some(Savings {
        baseline_cost: baseline,
        saved: baseline.checked_sub(actual)?,
    })
}
