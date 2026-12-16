//! Model-group priority shares (design §8.24.8, appendix A.3.3.1 priority row; plan D14).

use std::collections::{BTreeMap, BTreeSet};

use rust_decimal::Decimal;
use rust_decimal::prelude::{FromPrimitive, ToPrimitive};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::ratelimit::WindowSpec;

/// Admission settings of one model group, stored as `model_groups.admission` JSONB (D14).
/// Missing fields take the v3 defaults; deserialization rejects unknown fields, so a
/// misspelled stored setting fails to load instead of silently taking its default. Shares
/// are checked in both directions: an out-of-range share fails to deserialize and to serialize,
/// so no write path can store a value the snapshot would refuse to load.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct GroupAdmission {
    /// Reserved share of the group's rpm/tpm per priority class label; every share is in [0, 1].
    #[serde(
        deserialize_with = "reservation_shares",
        serialize_with = "serialize_reservation_shares"
    )]
    pub priority_reservation: BTreeMap<String, Decimal>,
    /// Share of requests without a reserved class (default 0.25).
    #[serde(deserialize_with = "share", serialize_with = "serialize_share")]
    pub default_priority: Decimal,
    /// Group saturation at or above which the shares are enforced (default 0.50).
    pub saturation_threshold: Decimal,
    /// Output budget injected when a request sets no `max_tokens` (appendix A.3.3.1 D-T3).
    pub default_max_output_tokens: Option<u64>,
}

fn check_share(value: Decimal) -> Result<Decimal, String> {
    if value < Decimal::ZERO || value > Decimal::ONE {
        return Err(format!("share {value} is outside [0, 1]"));
    }
    Ok(value)
}

fn share<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Decimal, D::Error> {
    check_share(<Decimal as Deserialize>::deserialize(deserializer)?)
        .map_err(serde::de::Error::custom)
}

fn reservation_shares<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<BTreeMap<String, Decimal>, D::Error> {
    let shares = BTreeMap::<String, Decimal>::deserialize(deserializer)?;
    for value in shares.values() {
        check_share(*value).map_err(serde::de::Error::custom)?;
    }
    Ok(shares)
}

fn serialize_share<S: Serializer>(value: &Decimal, serializer: S) -> Result<S::Ok, S::Error> {
    let value = check_share(*value).map_err(serde::ser::Error::custom)?;
    Serialize::serialize(&value, serializer)
}

fn serialize_reservation_shares<S: Serializer>(
    shares: &BTreeMap<String, Decimal>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    for value in shares.values() {
        check_share(*value).map_err(serde::ser::Error::custom)?;
    }
    Serialize::serialize(shares, serializer)
}

impl Default for GroupAdmission {
    fn default() -> GroupAdmission {
        GroupAdmission {
            priority_reservation: BTreeMap::new(),
            default_priority: Decimal::new(25, 2),
            saturation_threshold: Decimal::new(50, 2),
            default_max_output_tokens: None,
        }
    }
}

/// The class label of requests without a reserved class; its share is `default_priority`.
pub const DEFAULT_CLASS: &str = "default";

/// Shares per class including `DEFAULT_CLASS`; when they sum above 1 every share is divided by
/// the sum (v3, D-P2). An explicit `default` entry in `raw` is kept, not added twice.
pub fn normalize_shares(
    raw: &BTreeMap<String, Decimal>,
    default_priority: Decimal,
) -> BTreeMap<String, Decimal> {
    let mut shares = raw.clone();
    shares
        .entry(DEFAULT_CLASS.to_owned())
        .or_insert(default_priority);
    let sum = shares
        .values()
        .fold(Decimal::ZERO, |acc, v| acc.saturating_add(*v));
    if sum > Decimal::ONE {
        for share in shares.values_mut() {
            *share /= sum;
        }
    }
    shares
}

/// Window usage over capacity, from the scaled estimate (`ratelimit::estimate_scaled`: count x
/// window ms). A zero limit, a zero-length window or a value beyond `Decimal` range reads as
/// fully saturated, so shares are enforced.
pub fn saturation(used_scaled: u128, limit: u64, spec: WindowSpec) -> Decimal {
    let ratio = || {
        let capacity_scaled = u128::from(limit).checked_mul(u128::from(spec.length_ms))?;
        Decimal::from_u128(used_scaled)?.checked_div(Decimal::from_u128(capacity_scaled)?)
    };
    ratio().unwrap_or(Decimal::ONE)
}

/// The smallest scaled usage (`ratelimit::estimate_scaled` units) at which `saturation` reaches
/// `threshold`: `saturation(u, capacity, spec) >= threshold` exactly when `u >=` this bound, so the
/// Redis limiter can compare integers (plan D12). With no capacity every usage reads as saturated:
/// the bound is 0 when `threshold <= 1` and `None` (never) otherwise; `None` also when the bound
/// is beyond the `Decimal` range.
pub fn saturation_reached_at(capacity: u64, threshold: Decimal, spec: WindowSpec) -> Option<u128> {
    let capacity_scaled = u128::from(capacity) * u128::from(spec.length_ms);
    if capacity_scaled == 0 {
        return (threshold <= Decimal::ONE).then_some(0);
    }
    if threshold <= Decimal::ZERO {
        return Some(0);
    }
    Decimal::from_u128(capacity_scaled)?
        .checked_mul(threshold)?
        .ceil()
        .to_u128()
}

/// `floor(capacity x share)`; a negative or out-of-range result is 0 (fail closed).
pub fn class_limit(capacity: u64, share: Decimal) -> u64 {
    Decimal::from(capacity)
        .checked_mul(share)
        .and_then(|limit| limit.floor().to_u64())
        .unwrap_or(0)
}

/// Priority class of a request. The base is the team class, else the key class, else
/// `DEFAULT_CLASS`. A header class applies only when `key_allowed` contains it and its share in
/// `shares` (normalized) is at most the base class share, so a header can only downgrade; an
/// unknown header class or an unknown base share ignores the header. `None` = no class set.
pub fn effective_class(
    team: Option<&str>,
    key: Option<&str>,
    header: Option<&str>,
    key_allowed: &BTreeSet<String>,
    shares: &BTreeMap<String, Decimal>,
) -> Option<String> {
    let base = team.or(key);
    let base_share = shares.get(base.unwrap_or(DEFAULT_CLASS));
    let downgrade = header.filter(|h| {
        key_allowed.contains(*h)
            && matches!((shares.get(*h), base_share), (Some(h), Some(b)) if h <= b)
    });
    downgrade.or(base).map(str::to_owned)
}

/// A request whose token estimate exceeds the team's PTU share (400 `request_exceeds_ptu_share`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("request_exceeds_ptu_share: estimate {estimate} tokens exceeds the PTU share of {allowed}")]
pub struct PtuShareExceeded {
    pub estimate: u64,
    pub allowed: u64,
}

pub fn ptu_share_check(
    estimate_tokens: u64,
    ptu_capacity_tpm: u64,
    share: Decimal,
) -> Result<(), PtuShareExceeded> {
    let allowed = class_limit(ptu_capacity_tpm, share);
    if estimate_tokens > allowed {
        return Err(PtuShareExceeded {
            estimate: estimate_tokens,
            allowed,
        });
    }
    Ok(())
}

/// The capacity one deployment declares (D14): `rpm`/`tpm` `None` = not declared; `ptu_count`
/// set = a provisioned-throughput (fixed-cost) deployment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeploymentCapacity {
    pub enabled: bool,
    pub rpm: Option<u64>,
    pub tpm: Option<u64>,
    pub ptu_count: Option<u32>,
}

fn both_capacity_dims() -> BTreeSet<CapacityDim> {
    BTreeSet::from([CapacityDim::Rpm, CapacityDim::Tpm])
}

/// The capacity fields a new or changed deployment must declare (`[admin.required_capacity]`,
/// the old `general_settings.enforce_rpm_tpm_on_model_add`,
/// `P/management_helpers/model_quota_policy.py`, ruling 186). The entry of the deployment's model
/// group name wins (the exact name, else the most specific `*` pattern), then the entry of its
/// provider, then `default` (both fields when not stated). An empty set requires nothing.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RequiredCapacity {
    #[serde(default = "both_capacity_dims")]
    pub default: BTreeSet<CapacityDim>,
    #[serde(default)]
    pub providers: BTreeMap<String, BTreeSet<CapacityDim>>,
    #[serde(default)]
    pub models: BTreeMap<String, BTreeSet<CapacityDim>>,
}

impl RequiredCapacity {
    /// The fields a deployment of `group` served by `provider` must declare.
    pub fn required(&self, group: &str, provider: &str) -> &BTreeSet<CapacityDim> {
        self.models
            .get(group)
            .or_else(|| most_specific_pattern(&self.models, group))
            .or_else(|| self.providers.get(provider))
            .unwrap_or(&self.default)
    }

    /// The fields `after` must declare and does not: for a new deployment (`before` is `None`)
    /// every required field; for a change, the fields the change newly requires (as the
    /// reference's `after - before`, so a deployment stored before the rule is not blocked from an
    /// unrelated edit) and, stricter than the reference, a required field the change clears.
    pub fn missing(
        &self,
        before: Option<&CapacityWrite<'_>>,
        after: &CapacityWrite<'_>,
    ) -> Vec<CapacityDim> {
        let now = self.required(after.group, after.provider);
        let earlier = before.map(|b| (self.required(b.group, b.provider), &b.capacity));
        now.iter()
            .copied()
            .filter(|dim| after.capacity.of(*dim).is_none())
            .filter(|dim| match earlier {
                None => true,
                Some((required, capacity)) => {
                    !required.contains(dim) || capacity.of(*dim).is_some()
                }
            })
            .collect()
    }
}

/// A deployment as a capacity rule sees it: its model group's name, its provider, its capacity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CapacityWrite<'a> {
    pub group: &'a str,
    pub provider: &'a str,
    pub capacity: DeploymentCapacity,
}

/// The `*` pattern of `entries` that matches `name` and is the most specific, as the reference
/// ranks its router patterns: by the length of the pattern's regular expression, then by the
/// number of regex metacharacters in it; equal patterns resolve to the first in key order.
fn most_specific_pattern<'a, V>(entries: &'a BTreeMap<String, V>, name: &str) -> Option<&'a V> {
    entries
        .iter()
        .filter(|(pattern, _)| pattern.contains('*') && wildcard_matches(pattern, name))
        .fold(None::<((usize, usize), &V)>, |best, (pattern, value)| {
            let rank = pattern_specificity(pattern);
            match best {
                Some((held, _)) if held >= rank => best,
                _ => Some((rank, value)),
            }
        })
        .map(|(_, value)| value)
}

/// Whether `name` matches `pattern` as the reference's `re.match` of the escaped pattern with
/// `*` as `(.*)`: anchored at the start, not at the end.
fn wildcard_matches(pattern: &str, name: &str) -> bool {
    let mut parts = pattern.split('*');
    let Some(head) = parts.next() else {
        return true;
    };
    let Some(mut rest) = name.strip_prefix(head) else {
        return false;
    };
    for part in parts {
        match rest.find(part) {
            Some(at) => rest = rest.get(at + part.len()..).unwrap_or_default(),
            None => return false,
        }
    }
    true
}

/// The characters Python's `re.escape` escapes.
const REGEX_ESCAPED: &str = "()[]{}?*+-|^$\\.&~# \t\n\r\u{b}\u{c}";
/// The characters the reference counts as regex complexity.
const REGEX_COMPLEXITY: &str = "*+?\\^$|()";

/// `(length, complexity)` of the reference's regular expression for `pattern`
/// (`re.escape(pattern).replace("\\*", "(.*)")`), counted in characters.
fn pattern_specificity(pattern: &str) -> (usize, usize) {
    pattern.chars().fold((0, 0), |(length, complexity), c| {
        if c == '*' {
            // `(.*)`: four characters, three of them metacharacters.
            (length + 4, complexity + 3)
        } else if REGEX_ESCAPED.contains(c) {
            let own = usize::from(REGEX_COMPLEXITY.contains(c));
            (length + 2, complexity + 1 + own)
        } else {
            (length + 1, complexity)
        }
    })
}

/// One dimension of a group's capacity; also a capacity field an administrator may require a
/// deployment to declare (`RequiredCapacity`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CapacityDim {
    Rpm,
    Tpm,
}

impl CapacityDim {
    /// The deployment field of this dimension.
    pub fn name(self) -> &'static str {
        match self {
            CapacityDim::Rpm => "rpm",
            CapacityDim::Tpm => "tpm",
        }
    }
}

impl DeploymentCapacity {
    fn of(&self, dim: CapacityDim) -> Option<u64> {
        match dim {
            CapacityDim::Rpm => self.rpm,
            CapacityDim::Tpm => self.tpm,
        }
    }
}

/// The sum of `values`; `None` when there is none, any is unknown or the sum overflows.
fn known_sum(values: impl Iterator<Item = Option<u64>>) -> Option<u64> {
    let mut total: Option<u64> = None;
    for value in values {
        total = Some(total.unwrap_or(0).checked_add(value?)?);
    }
    total
}

/// A model group's capacity in `dim` (D14): the sum over its enabled deployments. Unknown
/// (`None`, the priority share is then not enforced in that dimension) when any enabled
/// deployment does not declare it, when no deployment is enabled, or on overflow.
pub fn group_capacity(deployments: &[DeploymentCapacity], dim: CapacityDim) -> Option<u64> {
    known_sum(deployments.iter().filter(|d| d.enabled).map(|d| d.of(dim)))
}

/// A model group's PTU capacity (appendix A.3.3.1 PTU row): the tpm of its enabled PTU
/// deployments (`ptu_count` set). Unknown (`None`, no PTU share applies) when the group has no
/// enabled PTU deployment, when one of them declares no tpm, or on overflow.
pub fn ptu_capacity(deployments: &[DeploymentCapacity]) -> Option<u64> {
    known_sum(
        deployments
            .iter()
            .filter(|d| d.enabled && d.ptu_count.is_some())
            .map(|d| d.tpm),
    )
}
