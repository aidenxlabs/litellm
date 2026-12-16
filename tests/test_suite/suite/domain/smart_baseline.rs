//! The baseline request capture and comparison scope (§8.24.7), worked from
//! `auto_router/baseline_request.py` and `autorouter_baseline_cache.py`.

use litellm_domain::smart_routing::baseline::{
    baseline_request, capture_parameters, digest, native_body_digest, scope, within_budget,
};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

fn object(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap()
}

fn nested(levels: usize) -> Value {
    (0..levels).fold(Value::Null, |inner, _| Value::Array(vec![inner]))
}

#[test]
fn capture_caps_4mib_32768_nodes_depth_32_are_enforced() {
    assert!(within_budget(&json!({"a": "b"})));
    // Bytes: ascii costs 6 per character plus 2, non-ascii 12 plus 2; the cap is 4 MiB.
    assert!(within_budget(&Value::String("x".repeat(699_050))));
    assert!(!within_budget(&Value::String("x".repeat(699_051))));
    assert!(within_budget(&Value::String("é".repeat(349_525))));
    assert!(!within_budget(&Value::String("é".repeat(349_526))));
    // Nodes: an array is one, and each item is two (the item and its separator): 1 + 2 * 16383
    // is 32767, 1 + 2 * 16384 is 32769.
    assert!(within_budget(&Value::Array(vec![Value::Null; 16_383])));
    assert!(!within_budget(&Value::Array(vec![Value::Null; 16_384])));
    // Depth: a leaf at level 32 is allowed, at 33 it is not.
    assert!(within_budget(&nested(32)));
    assert!(!within_budget(&nested(33)));
    // Object keys count as strings one level down.
    assert!(!within_budget(&json!({"k": nested(32)})));
    assert!(within_budget(&json!({"k": nested(31)})));
}

#[test]
fn capture_keeps_only_baseline_parameters_and_never_message_content() {
    let kwargs = object(json!({
        "model": "m", "messages": [{"role": "user", "content": "secret"}], "api_key": "k",
        "tools": [1], "temperature": 0.2, "service_tier": "auto",
        "extra_body": {"messages": [{"role": "user", "content": "x"}], "system": "s", "foo": 1}
    }));
    let captured = capture_parameters(&kwargs, true).unwrap();
    let mut keys: Vec<&str> = captured.keys().map(String::as_str).collect();
    keys.sort();
    assert_eq!(keys, ["extra_body", "service_tier", "temperature", "tools"]);
    // Inside extra_body the envelope keeps its messages, the baseline parameters, nothing else.
    let extra = captured["extra_body"].as_object().unwrap();
    let mut extra_keys: Vec<&str> = extra.keys().map(String::as_str).collect();
    extra_keys.sort();
    assert_eq!(extra_keys, ["messages", "system"]);
    assert!(
        capture_parameters(&kwargs, false)
            .unwrap()
            .get("extra_body")
            .is_none()
    );
    // Over budget: nothing is captured.
    let huge = object(json!({"system": "x".repeat(700_000)}));
    assert_eq!(capture_parameters(&huge, true), None);
}

#[test]
fn baseline_request_layers_the_call_the_deployment_and_the_caller() {
    let kwargs = object(json!({
        "model": "m", "messages": [{"role": "user", "content": "hi"}], "stream": true,
        "temperature": 0.5, "extra_body": {"system": "dropped"}
    }));
    let deployment =
        object(json!({"temperature": 0.1, "top_k": 4, "tools": [{"n": "d"}], "model": "x"}));
    let caller = object(json!({"temperature": 0.9, "tools": [{"n": "c"}]}));
    let request = baseline_request(&kwargs, &caller, &deployment, true).unwrap();
    // The call's own non-baseline fields stay, the caller's parameters beat the deployment's, the
    // tool lists join with the deployment's first, and the deployment's `model` is not copied.
    assert_eq!(request["model"], json!("m"));
    assert_eq!(request["stream"], json!(true));
    assert_eq!(request["messages"], kwargs["messages"]);
    assert_eq!(request["temperature"], json!(0.9));
    assert_eq!(request["top_k"], json!(4));
    assert_eq!(request["tools"], json!([{"n": "d"}, {"n": "c"}]));
    assert!(request.get("extra_body").is_none());
    // Tools that are not both lists are not joined; the caller's value wins.
    let odd = object(json!({"tools": "none"}));
    assert_eq!(
        baseline_request(&kwargs, &odd, &deployment, true).unwrap()["tools"],
        json!("none")
    );
    // Without extra_body projection the caller's (else the deployment's) envelope is carried whole.
    let enveloped = object(json!({"extra_body": {"a": 1}}));
    assert_eq!(
        baseline_request(&kwargs, &enveloped, &deployment, false).unwrap()["extra_body"],
        json!({"a": 1})
    );
    // A deployment over budget has no baseline.
    let huge = object(json!({"system": "x".repeat(700_000)}));
    assert_eq!(baseline_request(&kwargs, &caller, &huge, true), None);
}

#[test]
fn observations_store_digests_and_counts_never_message_content() {
    let sha = |text: &str| hex::encode(Sha256::digest(text.as_bytes()));
    // Compact JSON with sorted keys, non-ASCII escaped.
    assert_eq!(
        digest(&json!({"b": [true, null], "a": 1})),
        sha(r#"{"a":1,"b":[true,null]}"#)
    );
    // Python `json.dumps` default (`ensure_ascii`): `\u00e9`, and a surrogate pair above the BMP.
    assert_eq!(digest(&json!("é")), sha(r#""\u00e9""#));
    assert_eq!(digest(&json!("😀")), sha(r#""\ud83d\ude00""#));
    assert_eq!(digest(&json!("a\"b\\c\n")), sha(r#""a\"b\\c\n""#));
    assert_eq!(digest(&json!("\u{8}\u{c}\u{1}")), sha(r#""\b\f\u0001""#));
    let body = object(json!({"model": "m", "messages": [1], "metadata": {"u": 1}, "stream": true}));
    let without = object(json!({"model": "m", "messages": [1]}));
    assert_eq!(native_body_digest(&body), native_body_digest(&without));
    assert_eq!(
        native_body_digest(&without),
        digest(&Value::Object(without.clone()))
    );
    // The digest does not contain the content it covers.
    assert!(!native_body_digest(&object(json!({"messages": ["secret"]}))).contains("secret"));
}

#[test]
fn comparison_scope_binds_key_session_router_deployment_params_and_prices() {
    let params = json!({"model": "claude"});
    let prices = json!({"input": 1});
    let base = scope("key", "s1", "router", "dep", &params, &prices).unwrap();
    assert!(base.starts_with("autorouter-baseline:v3:"));
    assert_eq!(base.len(), "autorouter-baseline:v3:".len() + 64);
    assert_eq!(
        scope("key", "s1", "router", "dep", &params, &prices).unwrap(),
        base
    );
    for other in [
        scope("key2", "s1", "router", "dep", &params, &prices),
        scope("key", "s2", "router", "dep", &params, &prices),
        scope("key", "s1", "router2", "dep", &params, &prices),
        scope("key", "s1", "router", "dep2", &params, &prices),
        scope(
            "key",
            "s1",
            "router",
            "dep",
            &json!({"model": "other"}),
            &prices,
        ),
        scope("key", "s1", "router", "dep", &params, &json!({"input": 2})),
    ] {
        assert_ne!(other.unwrap(), base);
    }
    assert_eq!(scope("key", "", "router", "dep", &params, &prices), None);
    assert!(scope("key", &"s".repeat(256), "router", "dep", &params, &prices).is_some());
    assert_eq!(
        scope("key", &"s".repeat(257), "router", "dep", &params, &prices),
        None
    );
}

#[test]
fn only_a_complete_200_answer_of_an_anthropic_provider_is_finalized() {
    use litellm_domain::smart_routing::baseline::finalizes;
    assert!(finalizes("anthropic", 200, true));
    assert!(!finalizes("anthropic", 200, false));
    assert!(!finalizes("anthropic", 529, true));
    assert!(!finalizes("openai", 200, true));
}

#[test]
fn observed_usage_reads_the_messages_usage_block_and_defaults_absent_cache_counts_to_zero() {
    use litellm_domain::smart_routing::baseline::ObservedUsage;
    let usage =
        ObservedUsage::of_response(&json!({"usage": {"input_tokens": 4, "output_tokens": 2}}))
            .unwrap();
    assert_eq!(
        (
            usage.input,
            usage.cache_read,
            usage.cache_write,
            usage.output
        ),
        (4, 0, 0, 2)
    );
    assert!(ObservedUsage::of_response(&json!({"usage": {"input_tokens": 4}})).is_none());
    assert!(ObservedUsage::of_response(&json!({})).is_none());
}

#[test]
fn a_token_count_body_keeps_only_the_fields_a_count_reads_for_the_baseline_model() {
    use litellm_domain::smart_routing::baseline::count_body;
    let projected = object(json!({
        "model": "auto", "messages": [1], "system": "s", "max_tokens": 9, "temperature": 0.1, "stream": true
    }));
    let body = count_body(&projected, "claude-x");
    assert_eq!(
        Value::Object(body),
        json!({"model": "claude-x", "messages": [1], "system": "s"})
    );
}

#[test]
fn an_observation_serializes_digests_and_counts_only() {
    use litellm_domain::smart_routing::baseline::Observation;
    let data = Observation::uncertain(1, 2, "incomplete_response").data();
    let parsed: Value = serde_json::from_str(&data).unwrap();
    assert_eq!(parsed["outcome"], "uncertain");
    assert_eq!(parsed["reason"], "incomplete_response");
    assert_eq!(parsed["version"], 3);
}

#[test]
fn the_count_cache_expires_after_an_hour_and_keeps_at_most_4096_oldest_dropped_first() {
    use litellm_domain::smart_routing::baseline::CountCache;
    let mut cache = CountCache::default();
    cache.put("a".to_owned(), 5, 0);
    assert_eq!(cache.get("a", 3599), Some(5));
    assert_eq!(cache.get("a", 3600), None);
    let mut cache = CountCache::default();
    for index in 0..4097 {
        cache.put(format!("k{index}"), index, 0);
    }
    assert_eq!(cache.len(), 4096);
    assert_eq!(cache.get("k0", 1), None);
    assert_eq!(cache.get("k4096", 1), Some(4096));
}

#[test]
fn an_object_or_array_that_starts_past_the_byte_budget_is_over_it() {
    // {"a": <n ascii chars>, "b": ...}: 2 + 8 + (6n + 2) + 2 + 8 = 6n + 22 bytes are spent before
    // the value of "b" opens; with n = 699_047 that is exactly 4 MiB, so the 2 of an object or an
    // array opening there is over the budget, one character less still fits.
    for empty in [json!({}), json!([])] {
        let at_limit = json!({"a": "x".repeat(699_047), "b": empty.clone()});
        assert!(!within_budget(&at_limit), "{empty}");
        let below = json!({"a": "x".repeat(699_046), "b": empty.clone()});
        assert!(within_budget(&below), "{empty}");
    }
}

#[test]
fn an_object_key_one_level_past_the_depth_cap_is_over_budget() {
    let wrapped =
        |levels: usize| (0..levels).fold(json!({"k": 1}), |inner, _| Value::Array(vec![inner]));
    // The object sits at level 32, its key at 33.
    assert!(!within_budget(&wrapped(32)));
    assert!(within_budget(&wrapped(31)));
}

#[test]
fn the_digest_escapes_carriage_return_and_tab_as_json_dumps_does() {
    let sha = |text: &str| hex::encode(Sha256::digest(text.as_bytes()));
    assert_eq!(digest(&json!("a\r\tb")), sha(r#""a\r\tb""#));
}

#[test]
fn the_count_cache_is_empty_until_a_count_is_put() {
    use litellm_domain::smart_routing::baseline::CountCache;
    let mut cache = CountCache::default();
    assert!(cache.is_empty());
    cache.put("digest".to_owned(), 12, 0);
    assert!(!cache.is_empty());
    assert_eq!(cache.len(), 1);
}

#[test]
fn an_uncertain_observation_carries_no_estimate() {
    use litellm_domain::smart_routing::baseline::{Observation, Outcome, finalizes, reason};
    let observation = Observation::uncertain(10, 20, reason::TOKEN_COUNT_TIMEOUT);
    assert_eq!(observation.version, Observation::VERSION);
    assert_eq!(observation.outcome, Outcome::Uncertain);
    assert!(!observation.baseline_equivalent);
    assert_eq!(observation.reason, Some("token_count_timeout"));
    assert_eq!(
        (
            observation.started_at_micros,
            observation.available_at_micros
        ),
        (10, 20)
    );
    assert_eq!(observation.selected_digest, None);
    assert_eq!(observation.baseline_digest, None);
    assert_eq!(observation.usage, None);
    assert_eq!(observation.baseline_input_tokens, None);
    assert_eq!(observation.cache_plan, None);
    assert!(finalizes("anthropic", 200, true));
    assert!(!finalizes("bedrock", 200, true));
}

mod accounting {
    //! The replay of a comparison's observations and the pricing of the estimate (§8.24.7),
    //! worked from `spend_tracking/baseline_accounting.py` and `spend_tracking/savings.py`.

    use std::collections::BTreeSet;

    use litellm_domain::cache::prefix::{CountedBreakpoint, CountedCachePlan};
    use litellm_domain::cost::apply::{CostBreakdown, CostLine};
    use litellm_domain::cost::meter::{InputUnit, Meter, OutputUnit, TokenKind};
    use litellm_domain::cost::version::{OverridesRevision, PriceVersion};
    use litellm_domain::ids::CatalogVersionId;
    use litellm_domain::money::{Money, Quantity, UnitPrice};
    use litellm_domain::smart_routing::baseline::{
        BaselineHistory, BaselineUsage, CacheEntry, ObservedUsage, Outcome, Provenance,
        Publication, PublicationStatus, RecordedObservation, advance,
    };
    use litellm_domain::smart_routing::savings_baseline::{
        Savings, SettledCost, price_comparison, token_cost,
    };
    use rust_decimal::Decimal;
    use serde_json::json;
    use ulid::Ulid;

    const SECOND: i64 = 1_000_000;

    fn dec(text: &str) -> Decimal {
        text.parse().unwrap()
    }

    /// A complete observation at `second` of a 1200-token baseline request whose one breakpoint
    /// ends a 1000-token prefix cached for `ttl` seconds.
    fn complete(second: i64, ttl: u32) -> RecordedObservation {
        RecordedObservation {
            outcome: Outcome::Complete,
            baseline_equivalent: false,
            reason: None,
            started_at_micros: second * SECOND,
            available_at_micros: second * SECOND + 2 * SECOND,
            usage: Some(ObservedUsage {
                input: 200,
                cache_read: 0,
                cache_write: 0,
                output: 50,
                cache_write_5m: None,
                cache_write_1h: None,
            }),
            cache_plan: Some(CountedCachePlan {
                total_tokens: 1200,
                breakpoints: vec![CountedBreakpoint {
                    fingerprint: "fp".to_owned(),
                    ttl_seconds: ttl,
                    prefix_tokens: 1000,
                    lookback_fingerprints: vec!["fp".to_owned()],
                    content_fingerprint: "content".to_owned(),
                    lookback_content_fingerprints: vec!["content".to_owned()],
                }],
            }),
        }
    }

    fn uncertain(second: i64, available_second: i64) -> RecordedObservation {
        RecordedObservation {
            outcome: Outcome::Uncertain,
            reason: Some("incomplete_response".to_owned()),
            available_at_micros: available_second * SECOND,
            usage: None,
            cache_plan: None,
            ..complete(second, 300)
        }
    }

    /// Replays `observations` one start instant at a time, returning each estimate's reason.
    fn replay(
        history: BaselineHistory,
        observations: &[RecordedObservation],
    ) -> (
        BaselineHistory,
        Vec<litellm_domain::smart_routing::baseline::BaselineEstimate>,
    ) {
        observations
            .iter()
            .fold((history, Vec::new()), |(history, mut all), observation| {
                let (next, estimates) = advance(&history, std::slice::from_ref(observation));
                all.extend(estimates);
                (next, all)
            })
    }

    #[test]
    fn a_comparison_that_never_diverged_is_estimated_on_the_served_usage() {
        let observation = RecordedObservation {
            baseline_equivalent: true,
            ..complete(1_000, 300)
        };
        let (_, estimates) = advance(&BaselineHistory::new(true), &[observation]);
        assert_eq!(estimates[0].reason, "identical_baseline_path");
        assert_eq!(estimates[0].provenance, Some(Provenance::ObservedIdentical));
        assert_eq!(
            estimates[0].usage,
            Some(BaselineUsage {
                input: 200,
                cache_read: 0,
                cache_write_5m: 0,
                cache_write_1h: 0,
                output: 50,
            })
        );
        // Once a request of the session diverged, no later one is identical.
        let (_, estimates) = advance(
            &BaselineHistory::new(false),
            &[RecordedObservation {
                baseline_equivalent: true,
                ..complete(1_000, 300)
            }],
        );
        assert_ne!(estimates[0].provenance, Some(Provenance::ObservedIdentical));
    }

    #[test]
    fn the_modelled_cache_is_unknown_first_read_within_its_lifetime_and_written_again_after_it() {
        let (_, estimates) = replay(
            BaselineHistory::new(false),
            &[
                complete(1_000, 300),
                complete(1_100, 300),
                complete(1_401, 300),
            ],
        );
        let reasons: Vec<&str> = estimates.iter().map(|e| e.reason.as_str()).collect();
        assert_eq!(
            reasons,
            [
                "history_unavailable",
                "cache_prefix_available",
                "cache_prefix_expired"
            ]
        );
        assert_eq!(estimates[0].usage, None, "unknown is never a zero usage");
        assert_eq!(
            estimates[1].usage,
            Some(BaselineUsage {
                input: 200,
                cache_read: 1000,
                cache_write_5m: 0,
                cache_write_1h: 0,
                output: 50,
            })
        );
        // The second request refreshed the entry until 1400; at 1401 the prefix is written again.
        assert_eq!(
            estimates[2].usage,
            Some(BaselineUsage {
                input: 200,
                cache_read: 0,
                cache_write_5m: 1000,
                cache_write_1h: 0,
                output: 50,
            })
        );
    }

    #[test]
    fn a_one_hour_breakpoint_is_written_at_the_one_hour_rate() {
        let (_, estimates) = replay(
            BaselineHistory::new(false),
            &[complete(1_000, 3600), complete(5_000, 3600)],
        );
        assert_eq!(estimates[1].reason, "cache_prefix_expired");
        assert_eq!(
            estimates[1]
                .usage
                .map(|u| (u.cache_write_5m, u.cache_write_1h)),
            Some((0, 1000))
        );
    }

    #[test]
    fn an_uncertain_request_blocks_the_requests_that_overlap_it_and_forgets_the_cache() {
        let (history, estimates) = replay(
            BaselineHistory::new(false),
            &[
                complete(1_000, 300),
                uncertain(1_050, 1_200),
                complete(1_100, 300),
            ],
        );
        assert_eq!(estimates[1].reason, "incomplete_response");
        assert_eq!(
            estimates[2].reason, "concurrent_uncertainty",
            "a request that starts while an uncertain one may still write is not estimated"
        );
        assert!(history.entries.is_empty());
        // After the uncertain request, the cache is unknown for a lifetime again.
        let (_, later) = advance(&history, &[complete(1_300, 300)]);
        assert_eq!(later[0].reason, "history_unavailable");
    }

    #[test]
    fn requests_out_of_order_are_not_estimated_and_leave_the_history() {
        let (history, _) = replay(BaselineHistory::new(false), &[complete(1_000, 300)]);
        let (after, estimates) = advance(&history, &[complete(900, 300)]);
        assert_eq!(estimates[0].reason, "invalid_observation_order");
        assert_eq!(after, history);
        let (after, estimates) = advance(&history, &[complete(1_100, 300), complete(1_101, 300)]);
        assert!(
            estimates
                .iter()
                .all(|e| e.reason == "invalid_observation_order")
        );
        assert_eq!(after, history, "one group is one start instant");
    }

    #[test]
    fn a_cache_write_without_its_lifetime_split_is_not_complete_usage() {
        let observation = RecordedObservation {
            usage: Some(ObservedUsage {
                input: 200,
                cache_read: 0,
                cache_write: 30,
                output: 50,
                cache_write_5m: Some(10),
                cache_write_1h: None,
            }),
            ..complete(1_000, 300)
        };
        let (history, estimates) = advance(&BaselineHistory::new(false), &[observation]);
        assert_eq!(estimates[0].reason, "missing_usage");
        assert!(history.entries.is_empty());
        let split = ObservedUsage::of_response(&json!({"usage": {
            "input_tokens": 4, "output_tokens": 2, "cache_creation_input_tokens": 30,
            "cache_creation": {"ephemeral_5m_input_tokens": 10, "ephemeral_1h_input_tokens": 20}
        }}))
        .unwrap();
        assert_eq!(split.write_split(), Some((10, 20)));
    }

    fn line(meter: Meter, tokens: u64, per_token: &str) -> CostLine {
        let quantity = Quantity::from_u64(tokens);
        let unit_price = UnitPrice::new(dec(per_token)).unwrap();
        CostLine {
            meter,
            quantity,
            unit_price,
            amount: unit_price.times(quantity).unwrap(),
        }
    }

    fn breakdown(total: &str, lines: Vec<CostLine>, missing: BTreeSet<Meter>) -> CostBreakdown {
        CostBreakdown {
            total: Money::new(dec(total)),
            lines,
            price_missing: missing,
            price_tier_fallback: BTreeSet::new(),
            price_version: PriceVersion {
                catalog: CatalogVersionId::new(Ulid::new()),
                overrides: OverridesRevision(0),
            },
        }
    }

    #[test]
    fn the_token_cost_leaves_out_other_meters_and_is_unknown_with_an_unpriced_meter() {
        let cost = breakdown(
            "0.40",
            vec![
                line(Meter::TEXT_INPUT, 200, "0.001"),
                line(
                    Meter::Output(OutputUnit::Token(TokenKind::Text)),
                    50,
                    "0.002",
                ),
                line(Meter::Input(InputUnit::Request), 1, "0.1"),
            ],
            BTreeSet::new(),
        );
        assert_eq!(token_cost(&cost), Some(dec("0.30")));
        let unpriced = breakdown("0.40", Vec::new(), BTreeSet::from([Meter::TEXT_INPUT]));
        assert_eq!(token_cost(&unpriced), None);
    }

    #[test]
    fn saved_spend_is_the_baseline_less_the_actual_and_the_classifier_and_never_a_made_up_zero() {
        let cost = breakdown(
            "0.40",
            vec![
                line(Meter::TEXT_INPUT, 200, "0.001"),
                line(
                    Meter::Output(OutputUnit::Token(TokenKind::Text)),
                    50,
                    "0.002",
                ),
            ],
            BTreeSet::new(),
        );
        let settled = SettledCost::of(&cost, Some(Money::new(dec("0.05"))));
        // The tool part of the settled amount (0.10) is on both sides.
        assert_eq!(
            price_comparison(&settled, Provenance::Modeled, Some(dec("3.00"))),
            Some(Savings {
                baseline_cost: dec("3.10"),
                saved: dec("2.65"),
            })
        );
        assert_eq!(
            price_comparison(&settled, Provenance::ObservedIdentical, None),
            Some(Savings {
                baseline_cost: dec("0.40"),
                saved: dec("-0.05"),
            }),
            "the identical path saves minus the classifier"
        );
        assert_eq!(price_comparison(&settled, Provenance::Modeled, None), None);
        let unpriced = SettledCost {
            token_cost: None,
            ..settled
        };
        assert_eq!(
            price_comparison(&unpriced, Provenance::Modeled, Some(dec("3.00"))),
            None
        );
        let below_zero = SettledCost {
            token_cost: Some(dec("5.00")),
            ..settled
        };
        assert_eq!(
            price_comparison(&below_zero, Provenance::Modeled, Some(dec("1.00"))),
            None
        );
    }

    #[test]
    fn an_estimate_that_cannot_be_priced_is_published_unknown() {
        let (_, estimates) = replay(
            BaselineHistory::new(false),
            &[complete(1_000, 300), complete(1_100, 300)],
        );
        let unpriced = Publication::of(&estimates[1], None, 1_000 * SECOND);
        assert_eq!(unpriced.status, PublicationStatus::Unknown);
        assert_eq!(unpriced.reason, "pricing_unavailable");
        assert_eq!(unpriced.actual_spend, None);
        let priced = Publication::of(
            &estimates[1],
            Some(Savings {
                baseline_cost: dec("0.55"),
                saved: dec("0.23"),
            }),
            1_000 * SECOND,
        );
        assert_eq!(priced.status, PublicationStatus::Estimated);
        assert_eq!(priced.reason, "cache_prefix_available");
        assert_eq!(priced.actual_spend, Some(dec("0.32")));
        assert_eq!(priced.baseline_spend, Some(dec("0.55")));
    }

    /// A history whose cache is known since 0, with `entries` and no request after 0.
    fn known_history(entries: Vec<CacheEntry>) -> BaselineHistory {
        BaselineHistory {
            first_at: Some(0),
            last_at: Some(0),
            uncertain_before: 0,
            entries,
            ..BaselineHistory::new(false)
        }
    }

    /// A certain entry of the `fp` prefix, live from 0 until `expires_second`.
    fn entry(tokens: u64, ttl_seconds: u32, expires_second: i64) -> CacheEntry {
        CacheEntry {
            fingerprint: "fp".to_owned(),
            content_fingerprint: "content".to_owned(),
            tokens,
            ttl_seconds,
            available_at: 0,
            expires_at: expires_second * SECOND,
            uncertain: false,
        }
    }

    fn breakpoint(prefix_tokens: u64, ttl_seconds: u32) -> CountedBreakpoint {
        CountedBreakpoint {
            fingerprint: "fp".to_owned(),
            ttl_seconds,
            prefix_tokens,
            lookback_fingerprints: vec!["fp".to_owned()],
            content_fingerprint: "content".to_owned(),
            lookback_content_fingerprints: vec!["content".to_owned()],
        }
    }

    fn with_plan(second: i64, breakpoints: Vec<CountedBreakpoint>) -> RecordedObservation {
        RecordedObservation {
            cache_plan: Some(CountedCachePlan {
                total_tokens: 1200,
                breakpoints,
            }),
            ..complete(second, 300)
        }
    }

    #[test]
    fn a_missing_or_unordered_cache_plan_is_unsupported_and_blocks_the_cache() {
        let unordered = [breakpoint(1000, 300), breakpoint(500, 300)];
        let shorter_lifetime_first = [breakpoint(500, 300), breakpoint(1000, 3600)];
        for observation in [
            RecordedObservation {
                cache_plan: None,
                ..complete(10_000, 300)
            },
            with_plan(10_000, unordered.to_vec()),
            with_plan(10_000, shorter_lifetime_first.to_vec()),
        ] {
            let (history, estimates) = advance(
                &known_history(vec![entry(1000, 300, 20_000)]),
                &[observation],
            );
            assert_eq!(estimates[0].reason, "unsupported_cache_plan");
            assert_eq!(estimates[0].usage, None, "unknown is never a zero usage");
            assert!(history.entries.is_empty());
            assert_eq!(history.blocked_until, 10_002 * SECOND);
            assert_eq!(history.uncertain_before, 10_002 * SECOND);
        }
        // A one-hour prefix before a longer five-minute one is a valid plan.
        let (_, estimates) = advance(
            &known_history(Vec::new()),
            &[with_plan(
                10_000,
                vec![breakpoint(500, 3600), breakpoint(1000, 300)],
            )],
        );
        assert_eq!(estimates[0].reason, "cache_prefix_cold");
    }

    #[test]
    fn a_known_cache_without_a_hit_is_cold_and_a_plan_without_breakpoints_says_so() {
        let (_, estimates) = advance(&known_history(Vec::new()), &[complete(10_000, 300)]);
        assert_eq!(estimates[0].reason, "cache_prefix_cold");
        assert_eq!(estimates[0].provenance, Some(Provenance::Modeled));
        assert_eq!(
            estimates[0].usage,
            Some(BaselineUsage {
                input: 200,
                cache_read: 0,
                cache_write_5m: 1000,
                cache_write_1h: 0,
                output: 50,
            })
        );
        let (_, estimates) = advance(&known_history(Vec::new()), &[with_plan(10_000, Vec::new())]);
        assert_eq!(estimates[0].reason, "no_cache_breakpoints");
        assert_eq!(
            estimates[0].usage,
            Some(BaselineUsage {
                input: 1200,
                cache_read: 0,
                cache_write_5m: 0,
                cache_write_1h: 0,
                output: 50,
            })
        );
    }

    #[test]
    fn a_live_entry_of_the_prompt_with_another_lifetime_makes_the_cache_unknown() {
        let (history, estimates) = advance(
            &known_history(vec![entry(1000, 3600, 20_000)]),
            &[complete(10_000, 300)],
        );
        assert_eq!(estimates[0].reason, "cache_ttl_changed");
        assert_eq!(estimates[0].usage, None);
        // The prefix the request writes is remembered as uncertain, live for the longer lifetime.
        let written: Vec<&CacheEntry> = history.entries.iter().filter(|e| e.uncertain).collect();
        assert_eq!(written.len(), 1);
        assert_eq!(
            (
                written[0].tokens,
                written[0].ttl_seconds,
                written[0].expires_at
            ),
            (1000, 300, 10_000 * SECOND + 3600 * SECOND)
        );
    }

    #[test]
    fn of_two_live_hits_the_longest_is_read_whatever_their_order() {
        for entries in [
            vec![entry(1000, 300, 20_000), entry(500, 300, 20_000)],
            vec![entry(500, 300, 20_000), entry(1000, 300, 20_000)],
        ] {
            let (_, estimates) = advance(&known_history(entries), &[complete(10_000, 300)]);
            assert_eq!(estimates[0].reason, "cache_prefix_available");
            assert_eq!(
                estimates[0].usage,
                Some(BaselineUsage {
                    input: 200,
                    cache_read: 1000,
                    cache_write_5m: 0,
                    cache_write_1h: 0,
                    output: 50,
                })
            );
        }
    }

    #[test]
    fn an_instant_without_observations_leaves_the_history_as_it_was() {
        let history = known_history(vec![entry(1000, 300, 20_000)]);
        assert_eq!(advance(&history, &[]), (history.clone(), Vec::new()));
    }

    #[test]
    fn a_conflicted_observation_is_uncertain_and_never_identical() {
        let conflicted = RecordedObservation {
            baseline_equivalent: true,
            ..complete(1_000, 300)
        }
        .conflicted();
        assert_eq!(conflicted.outcome, Outcome::Uncertain);
        assert!(!conflicted.baseline_equivalent);
        assert_eq!(
            conflicted.reason.as_deref(),
            Some("conflicting_observation")
        );
        assert_eq!(conflicted.started_at_micros, 1_000 * SECOND);
        let (history, estimates) = advance(&BaselineHistory::new(true), &[conflicted]);
        assert_eq!(estimates[0].reason, "conflicting_observation");
        assert_eq!(estimates[0].provenance, None);
        assert!(!history.equivalent);
    }
}
