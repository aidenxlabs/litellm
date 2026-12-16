//! Prompt-cache prefix fingerprints and the observation rules (design §8.23): the prefix ends at
//! the one breakpoint, the fingerprint is keyed, and an observation is recorded only when the
//! provider's usage proves it.

use litellm_domain::cache::prefix::{
    CacheObservation, ObservedUsage, PlanRefusal, cache_plan, live_observation,
    observation_to_record, prompt_prefix,
};
use serde_json::{Value, json};

const KEY: [u8; 32] = [7; 32];
const OTHER_KEY: [u8; 32] = [9; 32];

fn request(marked_text: &str, ttl: Option<&str>) -> Value {
    let control = match ttl {
        Some(ttl) => json!({"type": "ephemeral", "ttl": ttl}),
        None => json!({"type": "ephemeral"}),
    };
    json!({
        "model": "claude-sonnet-4-5",
        "max_tokens": 64,
        "system": "You are terse.",
        "messages": [
            {"role": "user", "content": [
                {"type": "text", "text": marked_text, "cache_control": control},
                {"type": "text", "text": "and the question"},
            ]},
        ],
    })
}

fn usage(total: u64, read: u64, write_5m: u64, write_1h: u64) -> ObservedUsage {
    ObservedUsage {
        input_total: total,
        cache_read: read,
        cache_write_5m: write_5m,
        cache_write_1h: write_1h,
    }
}

#[test]
fn the_fingerprint_follows_the_prefix_and_not_the_text_after_the_breakpoint() {
    let first = prompt_prefix(&request("long shared context", None), &KEY).unwrap();
    let mut changed_tail = request("long shared context", None);
    changed_tail["messages"][0]["content"][1]["text"] = json!("a different question");
    let second = prompt_prefix(&changed_tail, &KEY).unwrap();
    assert_eq!(first.fingerprint, second.fingerprint);
    let other_prefix = prompt_prefix(&request("other shared context", None), &KEY).unwrap();
    assert_ne!(first.fingerprint, other_prefix.fingerprint);
    assert_eq!(first.fingerprint.len(), 64);
}

#[test]
fn the_fingerprint_is_keyed_and_carries_the_lifetime() {
    let body = request("long shared context", None);
    let keyed = prompt_prefix(&body, &KEY).unwrap();
    assert_ne!(
        keyed.fingerprint,
        prompt_prefix(&body, &OTHER_KEY).unwrap().fingerprint
    );
    let hour = prompt_prefix(&request("long shared context", Some("1h")), &KEY).unwrap();
    assert_eq!((keyed.ttl_seconds, hour.ttl_seconds), (300, 3600));
    assert_ne!(keyed.fingerprint, hour.fingerprint);
    assert!(!keyed.fingerprint.contains("shared"));
}

#[test]
fn lookup_starts_at_the_breakpoint_and_walks_back_over_earlier_blocks() {
    let prefix = prompt_prefix(&request("long shared context", None), &KEY).unwrap();
    assert_eq!(prefix.lookup.first(), Some(&prefix.fingerprint));
    // system block, the marked block: two boundaries up to the breakpoint.
    assert_eq!(prefix.lookup.len(), 2);
    let mut unique = prefix.lookup.clone();
    unique.sort();
    unique.dedup();
    assert_eq!(unique.len(), 2);
}

#[test]
fn only_a_request_with_exactly_one_modelled_breakpoint_has_a_prefix() {
    let mut none = request("context", None);
    none["messages"][0]["content"][0]
        .as_object_mut()
        .unwrap()
        .remove("cache_control");
    assert!(prompt_prefix(&none, &KEY).is_none());

    let mut two = request("context", None);
    two["messages"][0]["content"][1]["cache_control"] = json!({"type": "ephemeral"});
    assert!(prompt_prefix(&two, &KEY).is_none());

    let mut thinking = request("context", None);
    thinking["thinking"] = json!({"type": "enabled", "budget_tokens": 1024});
    assert!(prompt_prefix(&thinking, &KEY).is_none());

    let mut top_level_breakpoint = request("context", None);
    top_level_breakpoint["cache_control"] = json!({"type": "ephemeral"});
    assert!(prompt_prefix(&top_level_breakpoint, &KEY).is_none());

    let mut system_breakpoint = request("context", None);
    system_breakpoint["system"] = json!([
        {"type": "text", "text": "rules", "cache_control": {"type": "ephemeral"}}
    ]);
    assert!(prompt_prefix(&system_breakpoint, &KEY).is_none());

    let mut image = request("context", None);
    image["messages"][0]["content"][1] =
        json!({"type": "image", "source": {"type": "url", "url": "https://x"}});
    assert!(prompt_prefix(&image, &KEY).is_none());

    let mut bad_ttl = request("context", None);
    bad_ttl["messages"][0]["content"][0]["cache_control"]["ttl"] = json!("2h");
    assert!(prompt_prefix(&bad_ttl, &KEY).is_none());
}

#[test]
fn a_cache_write_is_recorded_with_the_expiry_of_its_breakpoint() {
    let prefix = prompt_prefix(&request("context", None), &KEY).unwrap();
    let recorded =
        observation_to_record(&prefix, usage(1200, 0, 1000, 0), (10_000, 12_000), None).unwrap();
    assert_eq!(recorded.fingerprint, prefix.fingerprint);
    assert_eq!(recorded.cached_tokens, 1000);
    assert_eq!(recorded.observed_at_ms, 12_000);
    assert_eq!(recorded.expires_at_ms, 10_000 + 300_000);

    let hour = prompt_prefix(&request("context", Some("1h")), &KEY).unwrap();
    let recorded =
        observation_to_record(&hour, usage(1200, 0, 0, 1000), (10_000, 12_000), None).unwrap();
    assert_eq!(recorded.expires_at_ms, 10_000 + 3_600_000);
}

#[test]
fn usage_that_proves_nothing_records_nothing() {
    let prefix = prompt_prefix(&request("context", None), &KEY).unwrap();
    let times = (10_000, 12_000);
    // no cached tokens at all
    assert!(observation_to_record(&prefix, usage(1200, 0, 0, 0), times, None).is_none());
    // more cached than input
    assert!(observation_to_record(&prefix, usage(500, 0, 1000, 0), times, None).is_none());
    // a write of the other lifetime than the breakpoint asked for
    assert!(observation_to_record(&prefix, usage(1200, 0, 0, 1000), times, None).is_none());
    // started after now
    assert!(
        observation_to_record(&prefix, usage(1200, 0, 1000, 0), (13_000, 12_000), None).is_none()
    );
}

#[test]
fn a_read_extends_the_entry_only_when_it_confirms_the_stored_observation() {
    let prefix = prompt_prefix(&request("context", None), &KEY).unwrap();
    let stored = CacheObservation {
        fingerprint: prefix.fingerprint.clone(),
        cached_tokens: 1000,
        observed_at_ms: 1_000,
        expires_at_ms: 301_000,
    };
    let read = usage(1200, 1000, 0, 0);
    assert!(observation_to_record(&prefix, read, (10_000, 12_000), None).is_none());
    let confirmed = observation_to_record(&prefix, read, (10_000, 12_000), Some(&stored)).unwrap();
    assert_eq!(confirmed.expires_at_ms, 310_000);
    let other_count = usage(1200, 900, 0, 0);
    assert!(observation_to_record(&prefix, other_count, (10_000, 12_000), Some(&stored)).is_none());
    let foreign = CacheObservation {
        fingerprint: "0".repeat(64),
        ..stored
    };
    assert!(observation_to_record(&prefix, read, (10_000, 12_000), Some(&foreign)).is_none());
}

#[test]
fn only_an_unexpired_observation_predicts_and_the_exact_prefix_comes_first() {
    let observation = |fingerprint: &str, tokens: u64, expires: i64| CacheObservation {
        fingerprint: fingerprint.to_owned(),
        cached_tokens: tokens,
        observed_at_ms: 0,
        expires_at_ms: expires,
    };
    let found = [
        Some(observation("exact", 1000, 5_000)),
        Some(observation("earlier", 400, 9_000)),
        None,
    ];
    assert_eq!(live_observation(&found, 4_999).unwrap().cached_tokens, 1000);
    // the exact entry expired at 5_000: the earlier boundary still predicts
    assert_eq!(live_observation(&found, 5_000).unwrap().cached_tokens, 400);
    assert!(live_observation(&found, 9_000).is_none());
    assert!(live_observation(&[None, None], 0).is_none());
}

fn text(content: &str) -> Value {
    json!({"type": "text", "text": content})
}

fn marked(content: &str, ttl: &str) -> Value {
    json!({"type": "text", "text": content, "cache_control": {"type": "ephemeral", "ttl": ttl}})
}

fn conversation(blocks: Vec<Value>) -> Value {
    json!({"model": "claude-sonnet-4-5", "max_tokens": 64,
           "messages": [{"role": "user", "content": blocks}]})
}

#[test]
fn a_plan_with_one_breakpoint_fingerprints_like_the_single_breakpoint_prefix() {
    let body = request("long shared context", Some("1h"));
    let prefix = prompt_prefix(&body, &KEY).unwrap();

    let plan = cache_plan(&body, &KEY).unwrap();

    assert_eq!(plan.breakpoints.len(), 1);
    assert_eq!(plan.breakpoints[0].fingerprint, prefix.fingerprint);
    assert_eq!(plan.breakpoints[0].lookback_fingerprints, prefix.lookup);
    assert_eq!(plan.breakpoints[0].ttl_seconds, 3600);
    assert_eq!(plan.full_body, body);
}

#[test]
fn a_top_level_breakpoint_lands_on_the_last_cacheable_block() {
    let automatic = json!({
        "model": "claude-sonnet-4-5", "max_tokens": 64,
        "cache_control": {"type": "ephemeral", "ttl": "1h"},
        "messages": [
            {"role": "user", "content": [text("first"), text("second")]},
            {"role": "user", "content": "  "},
        ],
    });
    let explicit = conversation(vec![text("first"), marked("second", "1h")]);

    let plan = cache_plan(&automatic, &KEY).unwrap();

    assert_eq!(plan.breakpoints.len(), 1);
    assert_eq!(
        plan.breakpoints[0].prefix_body["messages"][0]["content"],
        json!([text("first"), text("second")])
    );
    assert_eq!(plan.breakpoints[0].ttl_seconds, 3600);
    let by_block = prompt_prefix(&explicit, &KEY).unwrap();
    assert_eq!(plan.breakpoints[0].fingerprint, by_block.fingerprint);
}

#[test]
fn a_top_level_breakpoint_that_contradicts_the_block_it_lands_on_is_refused() {
    let mut body = conversation(vec![text("first"), marked("second", "5m")]);
    body["cache_control"] = json!({"type": "ephemeral", "ttl": "1h"});
    assert_eq!(
        cache_plan(&body, &KEY).unwrap_err(),
        PlanRefusal::ConflictingCacheTtl
    );

    body["cache_control"] = json!({"type": "ephemeral", "ttl": "5m"});
    let plan = cache_plan(&body, &KEY).unwrap();
    assert_eq!(
        plan.breakpoints.len(),
        1,
        "the same marker is not added twice"
    );
}

#[test]
fn breakpoints_are_ordered_in_the_prompt_and_limited_to_four_with_lifetimes_that_never_rise() {
    let four = conversation(vec![
        marked("a", "1h"),
        marked("b", "1h"),
        marked("c", "5m"),
        marked("d", "5m"),
    ]);
    let plan = cache_plan(&four, &KEY).unwrap();
    let ttls: Vec<u32> = plan.breakpoints.iter().map(|b| b.ttl_seconds).collect();
    assert_eq!(ttls, [3600, 3600, 300, 300]);
    assert_eq!(
        plan.breakpoints[2].prefix_body["messages"][0]["content"]
            .as_array()
            .unwrap()
            .len(),
        3
    );

    let five = conversation(vec![
        marked("a", "5m"),
        marked("b", "5m"),
        marked("c", "5m"),
        marked("d", "5m"),
        marked("e", "5m"),
    ]);
    assert_eq!(
        cache_plan(&five, &KEY).unwrap_err(),
        PlanRefusal::TooManyCacheBreakpoints
    );

    let rising = conversation(vec![marked("a", "5m"), marked("b", "1h")]);
    assert_eq!(
        cache_plan(&rising, &KEY).unwrap_err(),
        PlanRefusal::InvalidCacheTtlOrder
    );
}

#[test]
fn tools_and_system_blocks_carry_breakpoints_and_prefixes_keep_the_count_options() {
    let body = json!({
        "model": "claude-sonnet-4-5", "max_tokens": 64,
        "tool_choice": {"type": "auto"},
        "tools": [{"name": "lookup", "input_schema": {"type": "object"},
                   "cache_control": {"type": "ephemeral"}}],
        "system": [marked("rules", "5m")],
        "messages": [
            {"role": "user", "content": "hi"},
            {"role": "assistant", "content": [text("hello")]},
            {"role": "user", "content": [marked("again", "5m")]},
        ],
    });

    let plan = cache_plan(&body, &KEY).unwrap();

    assert_eq!(plan.breakpoints.len(), 3);
    let tools = &plan.breakpoints[0].prefix_body;
    assert_eq!(
        tools["tools"][0],
        json!({"name": "lookup", "input_schema": {"type": "object"}})
    );
    assert_eq!(tools["tool_choice"], json!({"type": "auto"}));
    assert!(tools.get("system").is_none());
    assert_eq!(tools["messages"], json!([]));
    let last = &plan.breakpoints[2].prefix_body;
    assert_eq!(last["system"], json!([text("rules")]));
    assert_eq!(
        last["messages"],
        json!([
            {"role": "user", "content": [text("hi")]},
            {"role": "assistant", "content": [text("hello")]},
            {"role": "user", "content": [text("again")]},
        ])
    );
}

#[test]
fn a_prompt_the_plan_does_not_model_is_refused() {
    let cases = [
        ("unknown field", {
            let mut body = conversation(vec![marked("a", "5m")]);
            body["context_management"] = json!({});
            body
        }),
        (
            "unknown block",
            conversation(vec![json!({"type": "image", "source": {}})]),
        ),
        ("blank text block", conversation(vec![text("  ")])),
        ("bad ttl", conversation(vec![marked("a", "2h")])),
        ("no messages", json!({"model": "m", "messages": []})),
        ("bad speed", {
            let mut body = conversation(vec![text("a")]);
            body["speed"] = json!("warp");
            body
        }),
    ];
    for (case, body) in cases {
        assert_eq!(
            cache_plan(&body, &KEY).unwrap_err(),
            PlanRefusal::UnsupportedPromptShape,
            "{case}"
        );
    }
}

#[test]
fn thinking_blocks_are_reported_and_never_end_a_prefix() {
    let mut body = json!({
        "model": "claude-sonnet-4-5", "max_tokens": 64,
        "cache_control": {"type": "ephemeral"},
        "messages": [
            {"role": "user", "content": [text("question")]},
            {"role": "assistant", "content": [text("answer"),
                {"type": "thinking", "thinking": "hm", "signature": "sig"}]},
        ],
    });

    let plan = cache_plan(&body, &KEY).unwrap();

    assert!(plan.has_thinking());
    assert_eq!(
        plan.breakpoints[0].prefix_body["messages"][1]["content"],
        json!([text("answer")]),
        "the automatic breakpoint skips the trailing thinking block"
    );
    body["messages"][1]["content"] = json!([text("answer")]);
    assert!(!cache_plan(&body, &KEY).unwrap().has_thinking());
}

#[test]
fn the_request_settings_join_the_fingerprint() {
    let plain = cache_plan(&request("ctx", None), &KEY).unwrap();
    let mut thinking = request("ctx", None);
    thinking["thinking"] = json!({"type": "enabled", "budget_tokens": 1024});
    let mut standard_speed = request("ctx", None);
    standard_speed["speed"] = json!("standard");
    let mut fast = request("ctx", None);
    fast["speed"] = json!("fast");

    let fingerprint = |body: &Value| {
        cache_plan(body, &KEY).unwrap().breakpoints[0]
            .fingerprint
            .clone()
    };

    assert_ne!(fingerprint(&request("ctx", None)), fingerprint(&thinking));
    assert_eq!(
        plain.breakpoints[0].fingerprint,
        fingerprint(&standard_speed)
    );
    assert_ne!(plain.breakpoints[0].fingerprint, fingerprint(&fast));
}

#[test]
fn counts_make_a_counted_plan_only_when_every_count_is_given_and_ordered() {
    let plan = cache_plan(
        &conversation(vec![marked("a", "1h"), marked("b", "5m")]),
        &KEY,
    )
    .unwrap();

    let counted = plan.counted(Some(900), &[Some(300), Some(900)]).unwrap();
    assert_eq!(counted.total_tokens, 900);
    assert_eq!(
        counted
            .breakpoints
            .iter()
            .map(|b| b.prefix_tokens)
            .collect::<Vec<_>>(),
        [300, 900]
    );
    assert_eq!(
        counted.breakpoints[0].fingerprint,
        plan.breakpoints[0].fingerprint
    );

    assert_eq!(
        plan.counted(None, &[Some(300), Some(900)]).unwrap_err(),
        PlanRefusal::TokenCountUnavailable
    );
    assert_eq!(
        plan.counted(Some(900), &[Some(300), None]).unwrap_err(),
        PlanRefusal::TokenCountUnavailable
    );
    assert_eq!(
        plan.counted(Some(900), &[Some(300)]).unwrap_err(),
        PlanRefusal::TokenCountUnavailable
    );
    assert_eq!(
        plan.counted(Some(900), &[Some(901), Some(902)])
            .unwrap_err(),
        PlanRefusal::InconsistentPrefixTokenCount
    );
    assert_eq!(
        plan.counted(Some(400), &[Some(300), Some(500)])
            .unwrap_err(),
        PlanRefusal::InconsistentPrefixTokenCount
    );
    assert_eq!(
        PlanRefusal::InconsistentPrefixTokenCount.as_str(),
        "inconsistent_prefix_token_count"
    );
}

fn weather_tool() -> Value {
    json!({"name": "get_weather", "description": "Current weather for a city",
           "input_schema": {"type": "object", "properties": {"city": {"type": "string"}},
                            "required": ["city"]}})
}

/// A tool round trip: the question, two tool calls and their two results, the last one marked.
fn weather_turns() -> Value {
    json!({
        "model": "claude-sonnet-4-5",
        "max_tokens": 256,
        "tools": [weather_tool()],
        "system": [text("You answer weather questions.")],
        "messages": [
            {"role": "user", "content": "Weather in Paris and in Rome?"},
            {"role": "assistant", "content": [
                {"type": "tool_use", "id": "toolu_01", "name": "get_weather", "input": {"city": "Paris"}},
                {"type": "tool_use", "id": "toolu_02", "name": "get_weather", "input": {"city": "Rome"}},
            ]},
            {"role": "user", "content": [
                {"type": "tool_result", "tool_use_id": "toolu_01", "content": "18C, clear",
                 "is_error": false},
                {"type": "tool_result", "tool_use_id": "toolu_02", "content": [text("21C, sunny")],
                 "cache_control": {"type": "ephemeral"}},
            ]},
        ],
    })
}

#[test]
fn a_tool_turn_prefix_walks_back_over_tools_system_and_grouped_tool_blocks() {
    let body = weather_turns();

    let prefix = prompt_prefix(&body, &KEY).unwrap();

    assert_eq!(prefix.ttl_seconds, 300);
    // tool, system block, question, two tool_use blocks, two tool_result blocks
    assert_eq!(prefix.lookup.len(), 7);
    assert_eq!(prefix.lookup.first(), Some(&prefix.fingerprint));
    let mut unique = prefix.lookup.clone();
    unique.sort();
    unique.dedup();
    assert_eq!(unique.len(), 7);

    let plan = cache_plan(&body, &KEY).unwrap();
    assert_eq!(plan.breakpoints.len(), 1);
    let boundary = &plan.breakpoints[0];
    assert_eq!(boundary.fingerprint, prefix.fingerprint);
    assert_eq!(boundary.lookback_fingerprints, prefix.lookup);
    assert_eq!(boundary.prefix_body["tools"], json!([weather_tool()]));
    assert_eq!(
        boundary.prefix_body["system"],
        json!([text("You answer weather questions.")])
    );
    assert_eq!(
        boundary.prefix_body["messages"][2]["content"][1],
        json!({"type": "tool_result", "tool_use_id": "toolu_02", "content": [text("21C, sunny")]})
    );
    assert!(!plan.has_thinking());
}

#[test]
fn a_tool_turn_the_single_breakpoint_model_cannot_read_has_no_prefix() {
    type Edit = fn(&mut Value);
    let cases: [(&str, Edit); 12] = [
        ("system that is a number", |b| b["system"] = json!(42)),
        ("system block that is not text", |b| {
            b["system"] = json!([{"type": "image", "text": "x"}])
        }),
        ("system text that is not a string", |b| {
            b["system"] = json!([{"type": "text", "text": 7}])
        }),
        ("tools that are not a list", |b| b["tools"] = weather_tool()),
        ("tool without a schema", |b| {
            b["tools"] = json!([{"name": "get_weather"}])
        }),
        ("blank text content", |b| {
            b["messages"][0]["content"] = json!("   ")
        }),
        ("numeric content", |b| {
            b["messages"][0]["content"] = json!(7)
        }),
        ("tool_use without input", |b| {
            b["messages"][1]["content"][0]
                .as_object_mut()
                .unwrap()
                .remove("input");
        }),
        ("tool_result with numeric content", |b| {
            b["messages"][2]["content"][0]["content"] = json!(18)
        }),
        ("tool_result with a text is_error", |b| {
            b["messages"][2]["content"][0]["is_error"] = json!("no")
        }),
        ("tool_result with an image part", |b| {
            b["messages"][2]["content"][1]["content"] = json!([{"type": "image", "source": {"type": "url", "url": "https://example.com/map.png"}}])
        }),
        ("tool_result with a key the model does not know", |b| {
            b["messages"][2]["content"][0]["name"] = json!("get_weather")
        }),
    ];
    for (case, edit) in cases {
        let mut body = weather_turns();
        edit(&mut body);
        assert!(prompt_prefix(&body, &KEY).is_none(), "{case}");
    }
}

#[test]
fn a_plan_reads_stop_sequences_and_refuses_a_system_or_content_of_another_shape() {
    let mut stops = weather_turns();
    stops["stop_sequences"] = json!(["\n\nHuman:"]);
    assert_eq!(cache_plan(&stops, &KEY).unwrap().breakpoints.len(), 1);

    type Edit = fn(&mut Value);
    let cases: [(&str, Edit); 3] = [
        ("non-text stop sequence", |b| {
            b["stop_sequences"] = json!([7])
        }),
        ("system that is a number", |b| b["system"] = json!(42)),
        ("numeric content", |b| {
            b["messages"][0]["content"] = json!(7)
        }),
    ];
    for (case, edit) in cases {
        let mut body = weather_turns();
        edit(&mut body);
        assert_eq!(
            cache_plan(&body, &KEY).unwrap_err(),
            PlanRefusal::UnsupportedPromptShape,
            "{case}"
        );
    }
}

#[test]
fn every_plan_refusal_has_its_stored_name() {
    for (refusal, name) in [
        (
            PlanRefusal::UnsupportedPromptShape,
            "unsupported_prompt_shape",
        ),
        (PlanRefusal::ConflictingCacheTtl, "conflicting_cache_ttl"),
        (
            PlanRefusal::TooManyCacheBreakpoints,
            "too_many_cache_breakpoints",
        ),
        (PlanRefusal::InvalidCacheTtlOrder, "invalid_cache_ttl_order"),
        (
            PlanRefusal::UnsupportedThinkingCacheSemantics,
            "unsupported_thinking_cache_semantics",
        ),
        (
            PlanRefusal::TokenCountUnavailable,
            "token_count_unavailable",
        ),
        (
            PlanRefusal::InconsistentPrefixTokenCount,
            "inconsistent_prefix_token_count",
        ),
    ] {
        assert_eq!(refusal.as_str(), name);
    }
}
