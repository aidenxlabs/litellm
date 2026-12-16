//! The license gauges of `/metrics` (design §8.17.12): the state of the latest evaluation, the
//! days to expiry of the effective license, the usage counters with their limits, and the runtime
//! blocks and skips per feature. They are read from the published evaluation and the process-wide
//! [`GateCounters`] on every scrape, so they stay visible without any alert channel (§8.17.10).

use std::sync::Arc;

use futures_util::future::BoxFuture;
use litellm_domain::license::feature::FeatureId;
use litellm_domain::license::gate::{Entitlement, LicenseEvaluation, entitled};
use litellm_domain::license::limits::{LimitCounter, counter_cap};
use litellm_domain::state::license::LicenseState;
use litellm_ports::telemetry::{GaugeSample, ScrapeSource};

use super::{GateCounters, LicenseHandle};

const SECONDS_PER_DAY: f64 = 86_400.0;
const AUTO_ROUTER_PREFIX: &str = "auto_router:";

/// `litellm_license_state{state}`, `litellm_license_days_to_expiry`,
/// `litellm_license_usage{counter}`, `litellm_license_limit{counter}`,
/// `litellm_license_feature_blocked_total{feature}` and
/// `litellm_license_feature_skipped_total{feature}`. A counter without a limit has no limit
/// series, and there is no expiry series without an effective license. The feature counts are
/// process-wide (each instance reports its own), one series per feature id.
pub struct LicenseSource {
    handle: LicenseHandle,
    counters: Arc<GateCounters>,
}

impl LicenseSource {
    pub fn new(handle: LicenseHandle, counters: Arc<GateCounters>) -> LicenseSource {
        LicenseSource { handle, counters }
    }
}

fn sample(name: &'static str, label: Option<(&'static str, String)>, value: f64) -> GaugeSample {
    GaugeSample {
        name,
        labels: label.into_iter().collect(),
        value,
    }
}

fn state_samples(state: LicenseState) -> impl Iterator<Item = GaugeSample> {
    LicenseState::ALL.into_iter().map(move |s| {
        let value = if s == state { 1.0 } else { 0.0 };
        sample(
            "litellm_license_state",
            Some(("state", s.name().to_owned())),
            value,
        )
    })
}

fn days_to_expiry(evaluation: &LicenseEvaluation) -> Option<GaugeSample> {
    evaluation.effective_license?;
    let expires_at = evaluation.expires_at?;
    let seconds = expires_at.duration_since(evaluation.t_eval).as_secs_f64();
    Some(sample(
        "litellm_license_days_to_expiry",
        None,
        seconds / SECONDS_PER_DAY,
    ))
}

/// The `license_usage` row name back to its counter; `None` for a name the evaluation does not
/// know, which then has a usage series and no limit series.
fn counter_of(name: &str) -> Option<LimitCounter> {
    match name {
        "users" => Some(LimitCounter::Users),
        "orgs" => Some(LimitCounter::Orgs),
        "teams" => Some(LimitCounter::Teams),
        "idp_users" => Some(LimitCounter::IdpUsers),
        other => other
            .strip_prefix(AUTO_ROUTER_PREFIX)
            .map(|capability| LimitCounter::AutoRouter(capability.to_owned())),
    }
}

fn usage_and_limit_samples(
    evaluation: &LicenseEvaluation,
    usage: &std::collections::BTreeMap<String, u64>,
) -> Vec<GaugeSample> {
    let limits = evaluation.effective_license.map(|_| evaluation.limits);
    let auto_router_entitled = matches!(
        entitled(evaluation, FeatureId::AutoRouter),
        Entitlement::Entitled
    );
    let mut samples = Vec::with_capacity(usage.len() * 2);
    for (name, value) in usage {
        samples.push(sample(
            "litellm_license_usage",
            Some(("counter", name.clone())),
            *value as f64,
        ));
        let cap = counter_of(name)
            .and_then(|counter| counter_cap(&counter, limits.as_ref(), auto_router_entitled));
        if let Some(cap) = cap {
            samples.push(sample(
                "litellm_license_limit",
                Some(("counter", name.clone())),
                cap as f64,
            ));
        }
    }
    samples
}

fn feature_samples(counters: &GateCounters) -> impl Iterator<Item = GaugeSample> + '_ {
    FeatureId::ALL.into_iter().flat_map(move |f| {
        [
            sample(
                "litellm_license_feature_blocked_total",
                Some(("feature", f.id().to_owned())),
                counters.blocked_total(f) as f64,
            ),
            sample(
                "litellm_license_feature_skipped_total",
                Some(("feature", f.id().to_owned())),
                counters.skipped_total(f) as f64,
            ),
        ]
    })
}

impl ScrapeSource for LicenseSource {
    fn collect(&self) -> BoxFuture<'_, Vec<GaugeSample>> {
        Box::pin(async move {
            let published = self.handle.published();
            let evaluation = &published.evaluation;
            let mut samples: Vec<GaugeSample> = state_samples(evaluation.state).collect();
            samples.extend(days_to_expiry(evaluation));
            samples.extend(usage_and_limit_samples(evaluation, &published.usage));
            samples.extend(feature_samples(&self.counters));
            samples
        })
    }
}
