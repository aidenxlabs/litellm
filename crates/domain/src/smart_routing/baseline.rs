//! The baseline request of the autorouter savings comparison (§8.24.7), ported from
//! `litellm/router_strategy/auto_router/baseline_request.py` and the scope and digest rules of
//! `litellm/proxy/hooks/autorouter_baseline_cache.py`. To price what a session would have cost on
//! the baseline model the gateway projects the request the baseline would have received. Only
//! request parameters are captured, never message content outside the `messages` of an
//! `extra_body` envelope, the capture is bounded, and what is stored about a comparison is a
//! digest and counts.

use crate::cache::prefix::{CountedBreakpoint, CountedCachePlan};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

pub const MAX_BYTES: u64 = 4 * 1024 * 1024;
pub const MAX_NODES: u64 = 32_768;
pub const MAX_DEPTH: usize = 32;
/// The scope key of a comparison is this prefix and a digest.
pub const SCOPE_PREFIX: &str = "autorouter-baseline:v3:";
/// A session id longer than this is not compared.
pub const MAX_SESSION_CHARS: usize = 256;

/// Settings that change what the provider's prompt cache sees.
pub const CACHE_SETTINGS: [&str; 21] = [
    "system",
    "instructions",
    "tools",
    "tool_choice",
    "parallel_tool_calls",
    "response_format",
    "text",
    "reasoning",
    "reasoning_effort",
    "thinking",
    "verbosity",
    "output_config",
    "output_format",
    "speed",
    "prompt_cache_key",
    "cache_key",
    "cached_content",
    "previous_response_id",
    "conversation",
    "context_management",
    "compaction",
];

const OTHER_GENERIC: [&str; 14] = [
    "prompt_cache_options",
    "prompt_cache_retention",
    "cache_control",
    "max_tokens",
    "max_completion_tokens",
    "max_output_tokens",
    "temperature",
    "top_p",
    "top_k",
    "stop_sequences",
    "enable_prompt_caching",
    "cache_control_injection_points",
    "drop_params",
    "additional_drop_params",
];

/// The Anthropic messages parameters no other surface has.
pub const NATIVE_ONLY: [&str; 5] = [
    "container",
    "inference_geo",
    "mcp_servers",
    "safeguards",
    "service_tier",
];

fn is_baseline_parameter(key: &str) -> bool {
    CACHE_SETTINGS.contains(&key) || OTHER_GENERIC.contains(&key) || NATIVE_ONLY.contains(&key)
}

/// Running cost of the capture in the reference's units: a string costs 6 per character (12 when
/// it has non-ASCII), plus 2; an object 2 plus, per entry, its key, its value and 2; an array 2
/// plus, per item, the item and 1; a scalar 32. Every counted piece is a node, and nesting
/// deeper than 32 levels is over budget at once.
struct Budget {
    bytes: u64,
    nodes: u64,
}

impl Budget {
    fn add(&mut self, cost: u64) -> bool {
        self.nodes += 1;
        self.bytes = self.bytes.saturating_add(cost);
        self.bytes <= MAX_BYTES && self.nodes <= MAX_NODES
    }

    fn walk(&mut self, value: &Value, depth: usize) -> bool {
        if depth > MAX_DEPTH {
            return self.add(MAX_BYTES + 1);
        }
        match value {
            Value::String(text) => self.string(text, depth),
            Value::Object(map) => {
                if !self.add(2) {
                    return false;
                }
                for (key, item) in map {
                    if !(self.string(key, depth + 1) && self.walk(item, depth + 1) && self.add(2)) {
                        return false;
                    }
                }
                true
            }
            Value::Array(items) => {
                if !self.add(2) {
                    return false;
                }
                for item in items {
                    if !(self.walk(item, depth + 1) && self.add(1)) {
                        return false;
                    }
                }
                true
            }
            Value::Null | Value::Bool(_) | Value::Number(_) => self.add(32),
        }
    }

    fn string(&mut self, text: &str, depth: usize) -> bool {
        if depth > MAX_DEPTH {
            return self.add(MAX_BYTES + 1);
        }
        let per_char = if text.is_ascii() { 6 } else { 12 };
        self.add(per_char * text.chars().count() as u64 + 2)
    }
}

/// Whether the value is within the capture budget: at most 4 MiB in the cost units, at most
/// 32,768 counted pieces, at most 32 levels deep.
pub fn within_budget(value: &Value) -> bool {
    Budget { bytes: 0, nodes: 0 }.walk(value, 0)
}

fn parameters(value: Option<&Value>, envelope: bool) -> Map<String, Value> {
    let Some(map) = value.and_then(Value::as_object) else {
        return Map::new();
    };
    map.iter()
        .filter(|(key, _)| is_baseline_parameter(key) || (envelope && key.as_str() == "messages"))
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect()
}

/// The baseline-relevant parameters of a call (and, when `include_extra_body`, of its
/// `extra_body` envelope, whose `messages` are kept too). `None` when over budget.
pub fn capture_parameters(
    kwargs: &Map<String, Value>,
    include_extra_body: bool,
) -> Option<Map<String, Value>> {
    let mut captured = parameters(Some(&Value::Object(kwargs.clone())), false);
    if include_extra_body && kwargs.contains_key("extra_body") {
        captured.insert(
            "extra_body".to_owned(),
            Value::Object(parameters(kwargs.get("extra_body"), true)),
        );
    }
    let captured = Value::Object(captured);
    within_budget(&captured).then(|| captured.as_object().cloned().unwrap_or_default())
}

fn merged(configured: &Map<String, Value>, requested: &Map<String, Value>) -> Map<String, Value> {
    let mut out = configured.clone();
    out.extend(requested.clone());
    out
}

/// The request the baseline deployment would have received: the call's own non-baseline fields,
/// the deployment's configured parameters, then the caller's, with the two `tools` lists joined
/// (deployment first) when both are lists. `None` when the deployment's parameters are over
/// budget.
pub fn baseline_request(
    kwargs: &Map<String, Value>,
    caller: &Map<String, Value>,
    deployment: &Map<String, Value>,
    include_extra_body: bool,
) -> Option<Map<String, Value>> {
    let snapshot = capture_parameters(deployment, true)?;
    let from_extra = |map: &Map<String, Value>| {
        if include_extra_body {
            parameters(map.get("extra_body"), false)
        } else {
            Map::new()
        }
    };
    let configured = merged(
        &parameters(Some(&Value::Object(snapshot.clone())), false),
        &from_extra(&snapshot),
    );
    let requested = merged(
        &parameters(Some(&Value::Object(caller.clone())), false),
        &from_extra(caller),
    );
    let tool_list = |map: &Map<String, Value>| match map.get("tools") {
        None | Some(Value::Null) => Some(Vec::new()),
        Some(Value::Array(items)) => Some(items.clone()),
        Some(_) => None,
    };
    let joined_tools = match (tool_list(&configured), tool_list(&requested)) {
        (Some(mut own), Some(theirs)) if !(own.is_empty() && theirs.is_empty()) => {
            own.extend(theirs);
            Some(Value::Array(own))
        }
        _ => None,
    };
    let mut out: Map<String, Value> = kwargs
        .iter()
        .filter(|(key, _)| !is_baseline_parameter(key) && key.as_str() != "extra_body")
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    out.extend(configured);
    out.extend(requested);
    if let Some(tools) = joined_tools {
        out.insert("tools".to_owned(), tools);
    }
    if !include_extra_body
        && let Some(extra) = caller
            .get("extra_body")
            .or_else(|| snapshot.get("extra_body"))
    {
        out.insert("extra_body".to_owned(), extra.clone());
    }
    Some(out)
}

fn canonical(value: &Value, out: &mut String) {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            out.push('{');
            for (index, key) in keys.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                escaped(key, out);
                out.push(':');
                if let Some(item) = map.get(*key) {
                    canonical(item, out);
                }
            }
            out.push('}');
        }
        Value::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                canonical(item, out);
            }
            out.push(']');
        }
        Value::String(text) => escaped(text, out),
        other => out.push_str(&other.to_string()),
    }
}

/// A string as JSON with every non-ASCII character as `\uXXXX`.
fn escaped(text: &str, out: &mut String) {
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 || (c as u32) > 0x7f => {
                let mut units = [0u16; 2];
                for unit in c.encode_utf16(&mut units) {
                    out.push_str(&format!("\\u{unit:04x}"));
                }
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

/// SHA-256 hex of the value as compact JSON with sorted keys.
pub fn digest(value: &Value) -> String {
    let mut text = String::new();
    canonical(value, &mut text);
    hex::encode(Sha256::digest(text.as_bytes()))
}

/// The digest of a native request body: every field but `metadata` and `stream`.
pub fn native_body_digest(body: &Map<String, Value>) -> String {
    let kept: Map<String, Value> = body
        .iter()
        .filter(|(key, _)| !matches!(key.as_str(), "metadata" | "stream"))
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    digest(&Value::Object(kept))
}

/// The scope of one comparison: the key, the session, the router, the baseline deployment, its
/// parameters and its prices. A session id that is empty or longer than 256 characters has none.
pub fn scope(
    key_hash: &str,
    session_id: &str,
    router_name: &str,
    baseline_deployment_id: &str,
    deployment_params: &Value,
    prices: &Value,
) -> Option<String> {
    if session_id.is_empty() || session_id.chars().count() > MAX_SESSION_CHARS {
        return None;
    }
    let identity = Value::Array(vec![
        Value::String("baseline_request_v4".to_owned()),
        Value::String(key_hash.to_owned()),
        Value::String(session_id.to_owned()),
        Value::String(router_name.to_owned()),
        Value::String(baseline_deployment_id.to_owned()),
        deployment_params.clone(),
        prices.clone(),
    ]);
    Some(format!("{SCOPE_PREFIX}{}", digest(&identity)))
}

/// The tokens counted for one comparison run at most this many at a time.
pub const COUNT_CONCURRENCY: usize = 8;
/// A token count is remembered this long, in seconds, and at most this many.
pub const COUNT_TTL_SECONDS: u64 = 3600;
pub const COUNT_CACHE_ENTRIES: usize = 4096;
/// The counting of one comparison ends within 3 seconds times this share.
pub const COUNT_TIMEOUT_MILLIS: u64 = 2250;

/// The fields of a Messages body a token count reads.
const COUNTED_FIELDS: [&str; 8] = [
    "messages",
    "system",
    "tools",
    "tool_choice",
    "thinking",
    "output_config",
    "cache_control",
    "speed",
];

/// Why a comparison is uncertain or not fully estimated.
pub mod reason {
    pub const INCOMPLETE_RESPONSE: &str = "incomplete_response";
    pub const UNSUPPORTED_PROVIDER: &str = "unsupported_provider";
    pub const UNSUPPORTED_SETTINGS: &str = "unsupported_baseline_settings";
    pub const TOKEN_COUNT_TIMEOUT: &str = "token_count_timeout";
    pub const TOKEN_COUNT_UNAVAILABLE: &str = "token_count_unavailable";
    pub const FINGERPRINT_KEY_UNAVAILABLE: &str = "cache_fingerprint_key_unavailable";
    /// The served call's usage is missing or does not add up (a cache write without its split).
    pub const MISSING_USAGE: &str = "missing_usage";
    /// The comparison never diverged from the baseline: the served call is the baseline call.
    pub const IDENTICAL_BASELINE_PATH: &str = "identical_baseline_path";
    /// An earlier uncertain call of the session may still have been writing the cache.
    pub const CONCURRENT_UNCERTAINTY: &str = "concurrent_uncertainty";
    pub const UNSUPPORTED_CACHE_PLAN: &str = "unsupported_cache_plan";
    /// A remembered cache entry matches the prompt with another lifetime than the plan's.
    pub const CACHE_TTL_CHANGED: &str = "cache_ttl_changed";
    /// The cache state before the comparison's first known call is unknown.
    pub const HISTORY_UNAVAILABLE: &str = "history_unavailable";
    pub const CACHE_PREFIX_AVAILABLE: &str = "cache_prefix_available";
    pub const CACHE_PREFIX_EXPIRED: &str = "cache_prefix_expired";
    pub const CACHE_PREFIX_COLD: &str = "cache_prefix_cold";
    pub const NO_CACHE_BREAKPOINTS: &str = "no_cache_breakpoints";
    /// The calls of one start instant do not follow the comparison's last one.
    pub const INVALID_OBSERVATION_ORDER: &str = "invalid_observation_order";
    /// The same request was observed twice with different facts.
    pub const CONFLICTING_OBSERVATION: &str = "conflicting_observation";
    /// The baseline usage was estimated but cannot be priced.
    pub const PRICING_UNAVAILABLE: &str = "pricing_unavailable";
    /// The request has no settled user turn to price, so its comparison is never estimated.
    pub const NO_SETTLED_TURN: &str = "no_settled_turn";
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Complete,
    Uncertain,
}

/// The usage the served call reported, in tokens.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ObservedUsage {
    pub input: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    pub output: u64,
    /// The cache writes by lifetime (`usage.cache_creation`); `None` when the response did not
    /// split them.
    #[serde(default)]
    pub cache_write_5m: Option<u64>,
    #[serde(default)]
    pub cache_write_1h: Option<u64>,
}

impl ObservedUsage {
    /// The usage block of an Anthropic Messages response; `None` when it names no input or output
    /// count. Absent cache counts are zero, which the API reports when nothing was cached.
    pub fn of_response(response: &Value) -> Option<ObservedUsage> {
        let usage = response.get("usage")?;
        let count = |name: &str| usage.get(name).and_then(Value::as_u64);
        let split = |name: &str| {
            usage
                .get("cache_creation")
                .and_then(|split| split.get(name))
                .and_then(Value::as_u64)
        };
        Some(ObservedUsage {
            input: count("input_tokens")?,
            cache_read: count("cache_read_input_tokens").unwrap_or(0),
            cache_write: count("cache_creation_input_tokens").unwrap_or(0),
            output: count("output_tokens")?,
            cache_write_5m: split("ephemeral_5m_input_tokens"),
            cache_write_1h: split("ephemeral_1h_input_tokens"),
        })
    }

    /// The cache writes split by lifetime, `(5m, 1h)`: `(0, 0)` without writes, `None` when
    /// there are writes the response did not split or the split does not add up to them.
    pub fn write_split(&self) -> Option<(u64, u64)> {
        if self.cache_write == 0 {
            return Some((0, 0));
        }
        let (five, hour) = (self.cache_write_5m?, self.cache_write_1h?);
        (five.checked_add(hour) == Some(self.cache_write)).then_some((five, hour))
    }

    /// The served usage as baseline usage: the baseline is the served path.
    fn as_baseline(&self) -> Option<BaselineUsage> {
        let (write_5m, write_1h) = self.write_split()?;
        Some(BaselineUsage {
            input: self.input,
            cache_read: self.cache_read,
            cache_write_5m: write_5m,
            cache_write_1h: write_1h,
            output: self.output,
        })
    }
}

/// What is kept about one comparison: outcome, digests and counts, never message content.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Observation {
    pub version: u8,
    pub outcome: Outcome,
    pub baseline_equivalent: bool,
    pub reason: Option<&'static str>,
    pub started_at_micros: i64,
    pub available_at_micros: i64,
    pub selected_digest: Option<String>,
    pub baseline_digest: Option<String>,
    pub usage: Option<ObservedUsage>,
    /// The input tokens the baseline request counts to.
    pub baseline_input_tokens: Option<u64>,
    /// The cache plan of the baseline request with the token count of the whole request and of
    /// every breakpoint prefix; `None` when the request has none counted.
    pub cache_plan: Option<CountedCachePlan>,
}

impl Observation {
    pub const VERSION: u8 = 3;

    /// An observation that carries no estimate, with `reason` saying why.
    pub fn uncertain(
        started_at_micros: i64,
        available_at_micros: i64,
        reason: &'static str,
    ) -> Self {
        Observation {
            version: Self::VERSION,
            outcome: Outcome::Uncertain,
            baseline_equivalent: false,
            reason: Some(reason),
            started_at_micros,
            available_at_micros,
            selected_digest: None,
            baseline_digest: None,
            usage: None,
            baseline_input_tokens: None,
            cache_plan: None,
        }
    }

    /// The stored text: compact JSON.
    pub fn data(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }
}

/// A call is finalized only when its provider is Anthropic, it answered 200 and its response is
/// complete (a stream whose end was not seen is not).
pub fn finalizes(provider: &str, status: u16, complete: bool) -> bool {
    provider == "anthropic" && status == 200 && complete
}

/// The body a token count of `projected` is asked with: the fields a count reads, for `model`.
pub fn count_body(projected: &Map<String, Value>, model: &str) -> Map<String, Value> {
    let mut body: Map<String, Value> = COUNTED_FIELDS
        .iter()
        .filter_map(|name| {
            projected
                .get(*name)
                .map(|value| ((*name).to_owned(), value.clone()))
        })
        .collect();
    body.insert("model".to_owned(), Value::String(model.to_owned()));
    body
}

/// Token counts remembered by the digest of what was counted: each lives [`COUNT_TTL_SECONDS`]
/// and at most [`COUNT_CACHE_ENTRIES`] are kept, the oldest dropped first. The caller supplies a
/// clock in whole seconds, so the cache itself reads no time.
#[derive(Debug, Default)]
pub struct CountCache {
    entries: std::collections::HashMap<String, CountEntry>,
    next: u64,
}

#[derive(Debug, Clone, Copy)]
struct CountEntry {
    tokens: u64,
    expires_at: u64,
    sequence: u64,
}

impl CountCache {
    pub fn get(&self, key: &str, now: u64) -> Option<u64> {
        self.entries
            .get(key)
            .filter(|entry| entry.expires_at > now)
            .map(|entry| entry.tokens)
    }

    pub fn put(&mut self, key: String, tokens: u64, now: u64) {
        self.entries
            .retain(|name, entry| entry.expires_at > now && *name != key);
        while self.entries.len() >= COUNT_CACHE_ENTRIES {
            let Some(oldest) = self
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.sequence)
                .map(|(name, _)| name.clone())
            else {
                break;
            };
            self.entries.remove(&oldest);
        }
        self.next += 1;
        self.entries.insert(
            key,
            CountEntry {
                tokens,
                expires_at: now + COUNT_TTL_SECONDS,
                sequence: self.next,
            },
        );
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

// The accounting of a comparison (§8.24.7), ported from
// `litellm/proxy/spend_tracking/baseline_accounting.py`: the observations of a comparison are
// replayed in the order their requests started, and the cache the baseline path would have built
// up is modelled from the counted cache plans, so the input of each baseline request can be split
// into what the baseline would have read from the cache, written to it and paid in full. Times are
// microseconds since the epoch.

/// The longest cache lifetime (1 h); an entry that expired before this is forgotten.
const MAX_CACHE_TTL_MICROS: i64 = 3_600 * MICROS_PER_SECOND;
/// A history that would remember more entries than this forgets them all.
pub const MAX_CACHE_ENTRIES: usize = 1024;
const MICROS_PER_SECOND: i64 = 1_000_000;
const TTL_5M_SECONDS: u32 = 300;
const TTL_1H_SECONDS: u32 = 3600;

fn ttl_micros(ttl_seconds: u32) -> i64 {
    i64::from(ttl_seconds) * MICROS_PER_SECOND
}

/// Where the baseline usage of a comparison comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Provenance {
    /// The baseline path is the path that served: the served usage is the baseline's.
    ObservedIdentical,
    /// The baseline usage is the counted baseline request with the modelled cache.
    Modeled,
}

/// The usage the baseline request would have had, in tokens.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct BaselineUsage {
    pub input: u64,
    pub cache_read: u64,
    pub cache_write_5m: u64,
    pub cache_write_1h: u64,
    pub output: u64,
}

impl BaselineUsage {
    /// `served` with its token counts replaced by these: what is priced on the baseline keeps the
    /// served call's service tier and region.
    pub fn priced_like(&self, served: &crate::usage::Usage) -> crate::usage::Usage {
        crate::usage::Usage {
            input_uncached: self.input,
            cache_read: self.cache_read,
            cache_write_5m: self.cache_write_5m,
            cache_write_1h: self.cache_write_1h,
            output_text: self.output,
            service_tier: served.service_tier,
            region_class: served.region_class,
            usage_source: served.usage_source,
            ..crate::usage::Usage::default()
        }
    }
}

/// A stored observation as the accounting reads it back.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
pub struct RecordedObservation {
    pub outcome: Outcome,
    pub baseline_equivalent: bool,
    #[serde(default)]
    pub reason: Option<String>,
    pub started_at_micros: i64,
    pub available_at_micros: i64,
    #[serde(default)]
    pub usage: Option<ObservedUsage>,
    #[serde(default)]
    pub cache_plan: Option<CountedCachePlan>,
}

impl RecordedObservation {
    /// The observation of a request that was observed twice with different facts: uncertain.
    pub fn conflicted(self) -> RecordedObservation {
        RecordedObservation {
            outcome: Outcome::Uncertain,
            baseline_equivalent: false,
            reason: Some(reason::CONFLICTING_OBSERVATION.to_owned()),
            ..self
        }
    }

    fn complete(&self) -> bool {
        self.outcome == Outcome::Complete && self.usage.and_then(|u| u.as_baseline()).is_some()
    }

    /// The breakpoints whose prefix the provider would cache. The recorder stores no minimum
    /// cacheable length (the reference defaults it to 0), so every breakpoint counts.
    fn markers(&self) -> &[CountedBreakpoint] {
        self.cache_plan
            .as_ref()
            .map_or(&[], |plan| plan.breakpoints.as_slice())
    }
}

/// What the baseline of one request is estimated to have used: `provenance` and `usage` are set
/// together, and `reason` says why (or why not).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BaselineEstimate {
    pub reason: String,
    pub provenance: Option<Provenance>,
    pub usage: Option<BaselineUsage>,
}

impl BaselineEstimate {
    fn unknown(reason: &str) -> BaselineEstimate {
        BaselineEstimate {
            reason: reason.to_owned(),
            provenance: None,
            usage: None,
        }
    }
}

/// A prefix the baseline path would have in the provider's cache.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CacheEntry {
    pub fingerprint: String,
    pub content_fingerprint: String,
    pub tokens: u64,
    pub ttl_seconds: u32,
    pub available_at: i64,
    pub expires_at: i64,
    pub uncertain: bool,
}

impl CacheEntry {
    fn key(&self) -> (&str, &str, u64, u32, bool) {
        (
            &self.fingerprint,
            &self.content_fingerprint,
            self.tokens,
            self.ttl_seconds,
            self.uncertain,
        )
    }

    fn live_at(&self, started: i64) -> bool {
        self.available_at <= started && started < self.expires_at
    }

    fn matches(&self, markers: &[CountedBreakpoint], started: i64) -> bool {
        self.live_at(started)
            && markers.iter().any(|marker| {
                marker.lookback_fingerprints.contains(&self.fingerprint)
                    && self.tokens <= marker.prefix_tokens
                    && self.ttl_seconds == marker.ttl_seconds
            })
    }

    /// A live entry of the same content whose lifetime the plan does not repeat, or one whose
    /// own write was uncertain: the cache state is not known.
    fn ambiguous(&self, markers: &[CountedBreakpoint], started: i64) -> bool {
        let mut matching = markers
            .iter()
            .filter(|marker| {
                marker
                    .lookback_content_fingerprints
                    .contains(&self.content_fingerprint)
            })
            .peekable();
        if !self.live_at(started) || matching.peek().is_none() {
            return false;
        }
        self.uncertain || matching.all(|marker| self.ttl_seconds != marker.ttl_seconds)
    }
}

/// The replayed state of a comparison: what is known of the baseline path's cache after the
/// requests that started up to `last_at`. It is the checkpoint stored with the comparison.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct BaselineHistory {
    pub first_at: Option<i64>,
    pub last_at: Option<i64>,
    /// Every request so far would have been the baseline request.
    pub equivalent: bool,
    /// The cache state before this instant is unknown.
    pub uncertain_before: i64,
    pub entries: Vec<CacheEntry>,
    /// Requests that start before this instant may overlap an uncertain one.
    pub blocked_until: i64,
}

impl BaselineHistory {
    /// The history of a comparison before its first request; `equivalent` is whether the session
    /// had no earlier turn of the router when the comparison began.
    pub fn new(equivalent: bool) -> BaselineHistory {
        BaselineHistory {
            first_at: None,
            last_at: None,
            equivalent,
            uncertain_before: 0,
            entries: Vec::new(),
            blocked_until: 0,
        }
    }
}

fn valid_plan(plan: Option<&CountedCachePlan>) -> bool {
    let Some(plan) = plan else {
        return false;
    };
    plan.breakpoints.len() <= 4
        && plan.breakpoints.iter().all(|marker| {
            !marker.fingerprint.is_empty()
                && !marker.content_fingerprint.is_empty()
                && marker.lookback_fingerprints.contains(&marker.fingerprint)
                && marker
                    .lookback_content_fingerprints
                    .contains(&marker.content_fingerprint)
                && matches!(marker.ttl_seconds, TTL_5M_SECONDS | TTL_1H_SECONDS)
                && marker.prefix_tokens <= plan.total_tokens
        })
        && plan
            .breakpoints
            .iter()
            .zip(plan.breakpoints.iter().skip(1))
            .all(|(earlier, later)| {
                earlier.prefix_tokens <= later.prefix_tokens
                    && earlier.ttl_seconds >= later.ttl_seconds
            })
}

/// The live, certain entry the prompt would read, the longest first seen on a tie.
fn longest_hit<'a>(
    entries: &'a [CacheEntry],
    markers: &[CountedBreakpoint],
    started: i64,
) -> Option<&'a CacheEntry> {
    entries
        .iter()
        .filter(|entry| !entry.uncertain && entry.matches(markers, started))
        .fold(None, |best: Option<&CacheEntry>, entry| match best {
            Some(best) if best.tokens >= entry.tokens => Some(best),
            _ => Some(entry),
        })
}

fn estimate(
    history: &BaselineHistory,
    observation: &RecordedObservation,
    equivalent: bool,
) -> BaselineEstimate {
    let served = observation.usage.and_then(|usage| usage.as_baseline());
    let (Outcome::Complete, Some(served)) = (observation.outcome, served) else {
        let outcome = match observation.outcome {
            Outcome::Complete => reason::MISSING_USAGE,
            Outcome::Uncertain => "uncertain",
        };
        return BaselineEstimate::unknown(observation.reason.as_deref().unwrap_or(outcome));
    };
    if equivalent && observation.baseline_equivalent {
        return BaselineEstimate {
            reason: reason::IDENTICAL_BASELINE_PATH.to_owned(),
            provenance: Some(Provenance::ObservedIdentical),
            usage: Some(served),
        };
    }
    let started = observation.started_at_micros;
    if started < history.blocked_until {
        return BaselineEstimate::unknown(reason::CONCURRENT_UNCERTAINTY);
    }
    let plan = match &observation.cache_plan {
        Some(plan) if valid_plan(Some(plan)) => plan,
        _ => {
            return BaselineEstimate::unknown(
                observation
                    .reason
                    .as_deref()
                    .unwrap_or(reason::UNSUPPORTED_CACHE_PLAN),
            );
        }
    };
    let markers = observation.markers();
    if history
        .entries
        .iter()
        .any(|entry| entry.ambiguous(markers, started))
    {
        return BaselineEstimate::unknown(reason::CACHE_TTL_CHANGED);
    }
    let read = longest_hit(&history.entries, markers, started).map_or(0, |entry| entry.tokens);
    let end = markers.last().map_or(0, |marker| marker.prefix_tokens);
    let longest_ttl = markers.iter().map(|marker| marker.ttl_seconds).max();
    if read < end
        && longest_ttl.is_some_and(|ttl| started < history.uncertain_before + ttl_micros(ttl))
    {
        return BaselineEstimate::unknown(reason::HISTORY_UNAVAILABLE);
    }
    let one_hour = markers
        .iter()
        .filter(|marker| marker.ttl_seconds == TTL_1H_SECONDS && marker.prefix_tokens > read)
        .map(|marker| marker.prefix_tokens)
        .max()
        .unwrap_or(read);
    let expired = history.entries.iter().any(|entry| {
        entry.expires_at <= started
            && markers
                .iter()
                .any(|marker| marker.lookback_fingerprints.contains(&entry.fingerprint))
    });
    let why = if read > 0 {
        reason::CACHE_PREFIX_AVAILABLE
    } else if expired {
        reason::CACHE_PREFIX_EXPIRED
    } else if !markers.is_empty() {
        reason::CACHE_PREFIX_COLD
    } else {
        reason::NO_CACHE_BREAKPOINTS
    };
    let write_5m = end.saturating_sub(one_hour);
    let write_1h = one_hour.saturating_sub(read);
    BaselineEstimate {
        reason: why.to_owned(),
        provenance: Some(Provenance::Modeled),
        usage: Some(BaselineUsage {
            input: plan
                .total_tokens
                .saturating_sub(read)
                .saturating_sub(write_5m)
                .saturating_sub(write_1h),
            cache_read: read,
            cache_write_5m: write_5m,
            cache_write_1h: write_1h,
            output: served.output,
        }),
    }
}

/// What the baseline request of `observation` would have left in the cache: the hit it refreshed
/// and the longer prefixes it wrote.
fn writes(history: &BaselineHistory, observation: &RecordedObservation) -> Vec<CacheEntry> {
    let started = observation.started_at_micros;
    if !observation.complete()
        || started < history.blocked_until
        || !valid_plan(observation.cache_plan.as_ref())
    {
        return Vec::new();
    }
    let markers = observation.markers();
    let ambiguous: Vec<&CacheEntry> = history
        .entries
        .iter()
        .filter(|entry| entry.ambiguous(markers, started))
        .collect();
    let hit = if ambiguous.is_empty() {
        longest_hit(&history.entries, markers, started)
    } else {
        None
    };
    let available = observation.available_at_micros;
    let refresh = hit.map(|hit| CacheEntry {
        available_at: available,
        expires_at: started + ttl_micros(hit.ttl_seconds),
        uncertain: false,
        ..hit.clone()
    });
    let written = markers
        .iter()
        .filter(|marker| hit.is_none_or(|hit| marker.prefix_tokens > hit.tokens))
        .map(|marker| {
            let ttl = ambiguous
                .iter()
                .map(|entry| entry.ttl_seconds)
                .fold(marker.ttl_seconds, u32::max);
            CacheEntry {
                fingerprint: marker.fingerprint.clone(),
                content_fingerprint: marker.content_fingerprint.clone(),
                tokens: marker.prefix_tokens,
                ttl_seconds: marker.ttl_seconds,
                available_at: available,
                expires_at: started + ttl_micros(ttl),
                uncertain: !ambiguous.is_empty(),
            }
        });
    refresh.into_iter().chain(written).collect()
}

/// The entries still worth remembering at `started`: of equal entries, the one that is live
/// longest among those already available, and every one not available yet.
fn compact(mut entries: Vec<CacheEntry>, started: i64) -> Vec<CacheEntry> {
    entries.retain(|entry| entry.expires_at >= started - MAX_CACHE_TTL_MICROS);
    entries.sort_by(|a, b| a.key().cmp(&b.key()));
    let mut kept = Vec::with_capacity(entries.len());
    for group in entries.chunk_by(|a, b| a.key() == b.key()) {
        let available = group
            .iter()
            .filter(|entry| entry.available_at <= started)
            .fold(None, |best: Option<&CacheEntry>, entry| match best {
                Some(best) if best.expires_at >= entry.expires_at => Some(best),
                _ => Some(entry),
            });
        kept.extend(available.cloned());
        kept.extend(
            group
                .iter()
                .filter(|entry| entry.available_at > started)
                .cloned(),
        );
    }
    kept
}

/// Replays the observations of requests that started at one instant, all estimated against the
/// cache as it was before that instant, so a tie cannot make up an equality. The caller groups and
/// orders the observations; a group that does not follow the history is estimated as out of order
/// and leaves the history as it was.
pub fn advance(
    history: &BaselineHistory,
    simultaneous: &[RecordedObservation],
) -> (BaselineHistory, Vec<BaselineEstimate>) {
    let Some(first_observation) = simultaneous.first() else {
        return (history.clone(), Vec::new());
    };
    let started = first_observation.started_at_micros;
    let in_order = simultaneous
        .iter()
        .all(|item| item.started_at_micros == started && item.available_at_micros >= started)
        && history.last_at.is_none_or(|last| started > last);
    if !in_order {
        let estimates = simultaneous
            .iter()
            .map(|_| BaselineEstimate::unknown(reason::INVALID_OBSERVATION_ORDER))
            .collect();
        return (history.clone(), estimates);
    }
    let first = history.first_at.unwrap_or(started);
    let uncertain = history.uncertain_before.max(first);
    let equivalent = history.equivalent && simultaneous.iter().all(|item| item.baseline_equivalent);
    let before = BaselineHistory {
        first_at: Some(first),
        last_at: history.last_at,
        equivalent,
        uncertain_before: uncertain,
        entries: history.entries.clone(),
        blocked_until: history.blocked_until,
    };
    let estimates = simultaneous
        .iter()
        .map(|item| estimate(&before, item, equivalent))
        .collect();
    let invalidated = simultaneous
        .iter()
        .any(|item| !item.complete() || !valid_plan(item.cache_plan.as_ref()));
    let blocked = if invalidated {
        simultaneous
            .iter()
            .map(|item| item.available_at_micros)
            .fold(history.blocked_until, i64::max)
    } else {
        history.blocked_until
    };
    let entries = if invalidated {
        Vec::new()
    } else {
        let mut entries = history.entries.clone();
        for item in simultaneous {
            entries.extend(writes(&before, item));
        }
        compact(entries, started)
    };
    let overflow = entries.len() > MAX_CACHE_ENTRIES;
    let advanced = BaselineHistory {
        first_at: Some(first),
        last_at: Some(started),
        equivalent,
        uncertain_before: if invalidated || overflow {
            started.max(blocked)
        } else {
            uncertain
        },
        entries: if overflow { Vec::new() } else { entries },
        blocked_until: blocked,
    };
    (advanced, estimates)
}

/// Whether a publication carries an estimate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PublicationStatus {
    Estimated,
    Unknown,
}

/// What the accounting published for one observed request: stored with the observation, it is
/// what the request's `spend_events` savings columns and the rollups were last set from.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Publication {
    pub version: u8,
    pub comparison_started_at_micros: i64,
    pub status: PublicationStatus,
    pub reason: String,
    pub provenance: Option<Provenance>,
    pub actual_spend: Option<rust_decimal::Decimal>,
    pub baseline_spend: Option<rust_decimal::Decimal>,
    pub usage: Option<BaselineUsage>,
}

impl Publication {
    pub const VERSION: u8 = 3;

    /// The publication of `estimate` priced to `savings` (`None`: not priced) in a comparison
    /// that began at `comparison_started_at_micros`. An estimate that could not be priced is
    /// unknown with the reason `pricing_unavailable`.
    pub fn of(
        estimate: &BaselineEstimate,
        savings: Option<crate::smart_routing::savings_baseline::Savings>,
        comparison_started_at_micros: i64,
    ) -> Publication {
        let reason = if savings.is_some() || estimate.usage.is_none() {
            estimate.reason.clone()
        } else {
            reason::PRICING_UNAVAILABLE.to_owned()
        };
        Publication {
            version: Self::VERSION,
            comparison_started_at_micros,
            status: if savings.is_some() {
                PublicationStatus::Estimated
            } else {
                PublicationStatus::Unknown
            },
            reason,
            provenance: savings.and(estimate.provenance),
            actual_spend: savings.map(|savings| savings.actual()),
            baseline_spend: savings.map(|savings| savings.baseline_cost),
            usage: estimate.usage,
        }
    }
}
