//! The rules between a classified tier and a picked group (design §8.24.3): escalation, stall
//! escalation, the plan-mode floor, context-window placement, the modality and health gates, the
//! sentinels read from the newest ask, and the output ceiling of a tier's model.

use std::collections::BTreeMap;

use litellm_domain::smart_routing::complexity::post::{
    GroupFacts, Ladder, PlaceError, PlaceInput, detect_stalled_task, housekeeping_sentinel,
    human_asks_newest_first, newest_turn_is_human_ask, place, plan_mode_sentinel, reminder_markers,
    strip_reminder_blocks, tier_output_cap,
};
use litellm_domain::smart_routing::decision::Cause;
use litellm_domain::smart_routing::profile::{ComplexityCfg, MaxTokensFromTier};
use serde_json::{Value, json};

fn cfg() -> ComplexityCfg {
    serde_json::from_value(json!({"tiers": {
        "SIMPLE": "s", "MEDIUM": "m", "COMPLEX": "c", "REASONING": "r"
    }}))
    .unwrap()
}

fn pools() -> BTreeMap<String, Vec<String>> {
    ["SIMPLE", "MEDIUM", "COMPLEX", "REASONING"]
        .into_iter()
        .zip(["s", "m", "c", "r"])
        .map(|(tier, group)| (tier.to_owned(), vec![group.to_owned()]))
        .collect()
}

fn facts(entries: &[(&str, GroupFacts)]) -> BTreeMap<String, GroupFacts> {
    entries
        .iter()
        .map(|(group, facts)| ((*group).to_owned(), *facts))
        .collect()
}

fn group(window: u64) -> GroupFacts {
    GroupFacts {
        window: Some(window),
        window_unknown: false,
        accepts_images: true,
        healthy: true,
    }
}

struct Case {
    ladder: Ladder,
    pools: BTreeMap<String, Vec<String>>,
    facts: BTreeMap<String, GroupFacts>,
}

impl Case {
    fn new(facts: BTreeMap<String, GroupFacts>) -> Case {
        Case {
            ladder: Ladder::of(&cfg()),
            pools: pools(),
            facts,
        }
    }

    fn input(&self) -> PlaceInput<'_> {
        PlaceInput {
            ladder: &self.ladder,
            pools: &self.pools,
            facts: &self.facts,
            fallback_tier: None,
            default_group: Some("default"),
            escalation_keyword: false,
            stalled: false,
            plan_floor: None,
            needed_tokens: None,
            window_buffer: 0.95,
            has_images: false,
            modality_routing: false,
        }
    }
}

fn tool_turn(name: &str, input: Value, id: &str, error: bool) -> Vec<Value> {
    vec![
        json!({"role": "assistant", "content": [
            {"type": "tool_use", "id": id, "name": name, "input": input}
        ]}),
        json!({"role": "user", "content": [
            {"type": "tool_result", "tool_use_id": id, "content": "x", "is_error": error}
        ]}),
    ]
}

#[test]
fn escalation_keyword_moves_one_configured_tier_up() {
    let case = Case::new(BTreeMap::new());
    let mut input = case.input();
    input.escalation_keyword = true;

    let placed = place("SIMPLE", Cause::HeuristicScorer, &input).unwrap();

    assert_eq!((placed.group.as_str(), placed.escalated), ("m", true));
}

#[test]
fn escalation_never_moves_the_top_tier_down_or_out() {
    let case = Case::new(BTreeMap::new());
    let mut input = case.input();
    input.escalation_keyword = true;

    let placed = place("REASONING", Cause::HeuristicScorer, &input).unwrap();

    assert_eq!(placed.group, "r");
}

#[test]
fn post_rules_apply_in_the_fixed_order_table() {
    let case = Case::new(facts(&[("s", group(1_000_000)), ("m", group(1_000_000))]));
    let mut input = case.input();
    input.escalation_keyword = true;
    input.stalled = true;
    input.plan_floor = Some("COMPLEX");

    let placed = place("SIMPLE", Cause::HeuristicScorer, &input).unwrap();

    // SIMPLE -> MEDIUM (keyword) -> COMPLEX (stall); the floor COMPLEX is already met, so the
    // cause stays the classifier's.
    assert_eq!(placed.group, "c");
    assert_eq!(placed.cause, Cause::HeuristicScorer);
}

#[test]
fn plan_mode_floor_raises_a_lower_tier_and_names_its_cause() {
    let case = Case::new(BTreeMap::new());
    let mut input = case.input();
    input.plan_floor = Some("COMPLEX");

    let placed = place("SIMPLE", Cause::HeuristicScorer, &input).unwrap();

    assert_eq!(
        (placed.group.as_str(), placed.cause),
        ("c", Cause::PlanMode)
    );
}

#[test]
fn context_window_placement_never_picks_a_tier_whose_window_is_too_small() {
    let case = Case::new(facts(&[
        ("s", group(8_000)),
        ("m", group(8_000)),
        ("c", group(200_000)),
        ("r", group(200_000)),
    ]));
    let mut input = case.input();
    input.needed_tokens = Some(50_000);

    let placed = place("SIMPLE", Cause::HeuristicScorer, &input).unwrap();

    assert_eq!(placed.group, "c");
    assert_eq!(placed.context_original_tier.as_deref(), Some("SIMPLE"));
}

#[test]
fn a_group_with_an_unknown_window_is_never_moved_to_on_faith() {
    let unknown = GroupFacts {
        window: None,
        window_unknown: true,
        accepts_images: true,
        healthy: true,
    };
    let case = Case::new(facts(&[
        ("s", group(8_000)),
        ("m", unknown),
        ("c", group(200_000)),
    ]));
    let mut input = case.input();
    input.needed_tokens = Some(50_000);

    let placed = place("SIMPLE", Cause::HeuristicScorer, &input).unwrap();

    assert_eq!(placed.group, "c");
}

#[test]
fn vision_request_moves_up_to_a_tier_that_supports_it() {
    let text_only = GroupFacts {
        accepts_images: false,
        ..group(1_000_000)
    };
    let case = Case::new(facts(&[
        ("s", text_only),
        ("m", text_only),
        ("c", group(1_000_000)),
    ]));
    let mut input = case.input();
    input.has_images = true;
    input.modality_routing = true;

    let placed = place("SIMPLE", Cause::HeuristicScorer, &input).unwrap();

    assert_eq!(
        (placed.group.as_str(), placed.cause),
        ("c", Cause::ModalityEscalation)
    );
}

#[test]
fn images_with_no_capable_group_are_refused_not_sent_to_a_text_only_model() {
    let text_only = GroupFacts {
        accepts_images: false,
        ..group(1_000_000)
    };
    let case = Case::new(facts(&[
        ("s", text_only),
        ("m", text_only),
        ("c", text_only),
        ("r", text_only),
        ("default", text_only),
    ]));
    let mut input = case.input();
    input.has_images = true;
    input.modality_routing = true;

    let refused = place("SIMPLE", Cause::HeuristicScorer, &input);

    assert_eq!(refused, Err(PlaceError::NoImageCapableGroup));
}

#[test]
fn unhealthy_tier_falls_back_per_the_health_rule() {
    let down = GroupFacts {
        healthy: false,
        ..group(1_000_000)
    };
    let case = Case::new(facts(&[("s", down), ("default", group(1_000_000))]));
    let input = case.input();

    let placed = place("SIMPLE", Cause::HeuristicScorer, &input).unwrap();

    assert_eq!(
        (placed.group.as_str(), placed.cause),
        ("default", Cause::HealthDefaultFallback)
    );
}

#[test]
fn an_unhealthy_group_is_replaced_by_a_healthy_peer_of_its_tier() {
    let down = GroupFacts {
        healthy: false,
        ..group(1_000_000)
    };
    let mut case = Case::new(facts(&[("s", down), ("s2", group(1_000_000))]));
    case.pools
        .insert("SIMPLE".to_owned(), vec!["s".to_owned(), "s2".to_owned()]);
    let input = case.input();

    let placed = place("SIMPLE", Cause::HeuristicScorer, &input).unwrap();

    assert_eq!(
        (placed.group.as_str(), placed.cause),
        ("s2", Cause::HealthFailover)
    );
}

#[test]
fn no_floor_and_no_group_goes_to_the_default_target() {
    let mut case = Case::new(BTreeMap::new());
    case.pools.clear();
    let input = case.input();

    let placed = place("SIMPLE", Cause::HeuristicScorer, &input).unwrap();

    assert_eq!(
        (placed.group.as_str(), placed.cause, placed.tier),
        ("default", Cause::DefaultModelFallback, None)
    );
}

#[test]
fn escalation_keyword_and_stall_window_6_threshold_3() {
    let mut messages = vec![json!({"role": "user", "content": "fix it"})];
    for n in 0..3 {
        messages.extend(tool_turn(
            "bash",
            json!({"cmd": "make"}),
            &format!("t{n}"),
            false,
        ));
    }
    assert!(detect_stalled_task(&messages, 6, 3));

    let mut varied = vec![json!({"role": "user", "content": "fix it"})];
    for n in 0..3 {
        varied.extend(tool_turn(
            "bash",
            json!({"cmd": format!("make {n}")}),
            &format!("v{n}"),
            false,
        ));
    }
    assert!(!detect_stalled_task(&varied, 6, 3));

    let mut moved_on = vec![json!({"role": "user", "content": "fix it"})];
    for n in 0..3 {
        moved_on.extend(tool_turn(
            "bash",
            json!({"cmd": "make"}),
            &format!("m{n}"),
            false,
        ));
    }
    moved_on.extend(tool_turn("read", json!({"path": "a"}), "last", false));
    assert!(
        !detect_stalled_task(&moved_on, 6, 3),
        "anchored on the newest call"
    );
}

#[test]
fn repeated_errors_across_different_calls_are_a_stall() {
    let mut messages = vec![json!({"role": "user", "content": "go"})];
    for n in 0..3 {
        messages.extend(tool_turn(
            "bash",
            json!({"cmd": format!("c{n}")}),
            &format!("e{n}"),
            true,
        ));
    }

    assert!(detect_stalled_task(&messages, 6, 3));
}

#[test]
fn reminder_blocks_are_removed_and_surrounding_text_is_kept() {
    let markers = reminder_markers(&cfg());

    let text = strip_reminder_blocks(
        "before <system-reminder>noise</system-reminder> after <system-reminder>unclosed",
        &markers,
    );

    assert_eq!(text, "before after <system-reminder>unclosed");
}

#[test]
fn a_turn_that_is_only_reminders_has_no_human_ask() {
    let markers = reminder_markers(&cfg());
    let messages = vec![
        json!({"role": "user", "content": "real ask"}),
        json!({"role": "user", "content": "<system-reminder>x</system-reminder>"}),
    ];

    assert_eq!(
        human_asks_newest_first(&messages, &markers),
        vec!["real ask"]
    );
    assert!(!newest_turn_is_human_ask(&messages[1..], &markers));
}

#[test]
fn housekeeping_sentinel_reads_only_the_newest_ask() {
    let wording = "You are coming up with a succinct title for a coding session";

    assert!(housekeeping_sentinel(wording, &[]).is_some());
    assert!(housekeeping_sentinel("hello", &[]).is_none());
    assert!(housekeeping_sentinel("my own marker here", &["own marker".to_owned()]).is_some());
}

#[test]
fn plan_mode_is_read_from_the_tool_the_system_text_and_the_tail_but_not_old_history() {
    let markers = reminder_markers(&cfg());
    let with_tool = json!({"tools": [{"function": {"name": "exit_plan_mode"}}]});
    assert!(plan_mode_sentinel(&with_tool, &[], &[], &markers).is_some());

    let system = json!({"messages": [
        {"role": "system", "content": "You are currently running in \"Plan\" mode."}
    ]});
    let messages = system["messages"].as_array().unwrap().clone();
    assert!(plan_mode_sentinel(&json!({}), &messages, &[], &markers).is_some());

    let exited = vec![
        json!({"role": "user", "content": "Plan mode is active"}),
        json!({"role": "assistant", "content": "ok"}),
        json!({"role": "user", "content": "now implement it"}),
    ];
    assert!(plan_mode_sentinel(&json!({}), &exited, &[], &markers).is_none());
}

#[test]
fn max_tokens_from_tier_model_takes_the_smaller_of_the_callers_and_the_tiers_cap() {
    assert_eq!(
        tier_output_cap(MaxTokensFromTier::On, None, Some(8192)),
        Some(8192)
    );
    // A caller cap above the tier cap is lowered to it, one below is kept.
    assert_eq!(
        tier_output_cap(MaxTokensFromTier::On, Some(100_000), Some(8192)),
        Some(8192)
    );
    assert_eq!(
        tier_output_cap(MaxTokensFromTier::On, Some(100), Some(8192)),
        Some(100)
    );
    assert_eq!(
        tier_output_cap(MaxTokensFromTier::Clamp, Some(100_000), Some(8192)),
        Some(8192)
    );
    assert_eq!(
        tier_output_cap(MaxTokensFromTier::Clamp, Some(100), Some(8192)),
        None
    );
    assert_eq!(
        tier_output_cap(MaxTokensFromTier::Off, None, Some(8192)),
        None
    );
    assert_eq!(tier_output_cap(MaxTokensFromTier::On, None, None), None);
}

#[test]
fn a_released_probe_returns_to_cooling_down_with_the_cooldown_over() {
    use litellm_domain::router::health::HealthState;
    use litellm_domain::smart_routing::complexity::breaker::BreakerState;
    let closed = BreakerState::default();
    let (_, permit) = closed.acquire(0);
    let permit = permit.unwrap();
    assert_eq!(
        closed.release(permit),
        closed,
        "a closed breaker is not changed"
    );
    let open = closed.record_failure(permit, true, 1_000, 30_000);
    let (probing, probe) = open.acquire(31_000);
    let probe = probe.unwrap();
    assert_eq!(probing.health, HealthState::Probing);
    let released = probing.release(probe);
    assert_eq!(released.health, HealthState::CoolingDown { until_ms: 0 });
    assert_eq!(released.generation, probing.generation);
    assert!(
        released.acquire(31_000).1.is_some(),
        "the next caller is the probe"
    );
    assert_eq!(
        probing.release(permit),
        probing,
        "a stale permit releases nothing"
    );
}

#[test]
fn a_profiles_own_reminder_markers_are_matched_lowercased_and_an_empty_marker_strips_nothing() {
    let custom: ComplexityCfg = serde_json::from_value(json!({
        "tiers": {"SIMPLE": "s", "MEDIUM": "m", "COMPLEX": "c", "REASONING": "r"},
        "reminder_markers": [{"open": "<NOTE>", "close": "</NOTE>"}]
    }))
    .unwrap();
    let markers = reminder_markers(&custom);
    assert_eq!(markers, [("<note>".to_owned(), "</note>".to_owned())]);
    assert_eq!(
        strip_reminder_blocks("keep <Note>hidden</NOTE> this", &markers),
        "keep this"
    );

    let empty_open = [(String::new(), "]".to_owned())];
    assert_eq!(strip_reminder_blocks(" a [b] c ", &empty_open), "a [b] c");
}

#[test]
fn the_conversation_is_the_messages_else_the_input() {
    use litellm_domain::smart_routing::complexity::post::conversation_of;
    let messages = json!({"messages": [{"role": "user", "content": "hi"}], "input": "ignored"});
    assert_eq!(
        conversation_of(&messages),
        [json!({"role": "user", "content": "hi"})]
    );
    assert_eq!(
        conversation_of(&json!({"input": "hello"})),
        [json!({"role": "user", "content": "hello"})]
    );
    let items = json!([{"type": "function_call_output", "call_id": "c1", "output": "ok"}]);
    assert_eq!(
        conversation_of(&json!({"input": items.clone()})),
        items.as_array().unwrap().clone()
    );
    assert!(conversation_of(&json!({"input": 5})).is_empty());
    assert!(conversation_of(&json!({})).is_empty());
}

#[test]
fn a_reminder_only_list_turn_is_not_activity_but_a_tool_result_or_empty_turn_is() {
    let markers = reminder_markers(&cfg());
    let ask = json!({"role": "user", "content": "real ask"});
    let reminder_list = json!({"role": "user", "content": [
        {"type": "text", "text": "<system-reminder>x</system-reminder>"}
    ]});
    let tool_result = json!({"role": "user", "content": [
        {"type": "tool_result", "tool_use_id": "t1", "content": "done"}
    ]});
    let without_content = json!({"role": "user"});

    assert!(newest_turn_is_human_ask(
        &[ask.clone(), reminder_list],
        &markers
    ));
    assert!(!newest_turn_is_human_ask(
        &[ask.clone(), tool_result],
        &markers
    ));
    assert!(!newest_turn_is_human_ask(&[ask, without_content], &markers));
}

#[test]
fn a_conversation_continues_once_an_assistant_answered_or_when_nothing_is_readable() {
    use litellm_domain::smart_routing::complexity::post::conversation_continuing;
    let user = json!({"role": "user", "content": "hi"});
    let assistant = json!({"role": "assistant", "content": "hello"});
    assert!(conversation_continuing(&[]));
    assert!(!conversation_continuing(std::slice::from_ref(&user)));
    assert!(conversation_continuing(&[user, assistant]));
}

#[test]
fn escalation_keywords_are_the_profiles_list_none_for_custom_tiers_else_the_default() {
    use litellm_domain::smart_routing::complexity::post::escalation_keywords;
    let with = |extra: Value| -> ComplexityCfg {
        let mut value = json!({"tiers": {
            "SIMPLE": "s", "MEDIUM": "m", "COMPLEX": "c", "REASONING": "r"
        }});
        value
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        serde_json::from_value(value).unwrap()
    };
    assert_eq!(escalation_keywords(&cfg()), ["LITELLM ESCALATE"]);
    assert_eq!(
        escalation_keywords(&with(json!({"escalation_keywords": ["GO BIG"]}))),
        ["GO BIG"]
    );
    let custom = with(json!({
        "tier_definitions": [{"name": "fast", "description": "quick"}, {"name": "slow", "description": "hard"}],
        "tiers": {"fast": "s", "slow": "r"},
        "escalation_keywords": ["GO BIG"]
    }));
    assert!(escalation_keywords(&custom).is_empty());
    // A custom tier set is never escalated.
    assert_eq!(Ladder::of(&custom).escalate("fast"), "fast");
}

#[test]
fn a_plan_mode_sentinel_in_the_top_level_system_text_is_found() {
    let markers = reminder_markers(&cfg());
    let body = json!({"system": "You are currently running in \"Plan\" mode."});
    assert_eq!(
        plan_mode_sentinel(&body, &[], &[], &markers).as_deref(),
        Some("You are currently running in \"Plan\" mode.")
    );
}

#[test]
fn keyword_rules_are_empty_only_without_rules_and_the_most_severe_match_wins() {
    use litellm_domain::smart_routing::complexity::post::KeywordRules;
    use litellm_domain::smart_routing::profile::KeywordTierRule;
    assert!(KeywordRules::default().is_empty());
    let rules = KeywordRules::compile(&[
        KeywordTierRule {
            keywords: vec!["typo".to_owned()],
            tier: "SIMPLE".to_owned(),
        },
        KeywordTierRule {
            keywords: vec!["migration".to_owned()],
            tier: "COMPLEX".to_owned(),
        },
    ])
    .unwrap();
    assert!(!rules.is_empty());
    assert_eq!(
        rules.lexical_override("Fix the typo in the Migration", &Ladder::of(&cfg())),
        Some(("COMPLEX".to_owned(), "migration".to_owned()))
    );
}

#[test]
fn a_tier_the_ladder_does_not_know_is_neither_escalated_nor_a_top_floor() {
    let ladder = Ladder::of(&cfg());
    assert_eq!(ladder.escalate("ENORMOUS"), "ENORMOUS");
    assert!(!ladder.floor_is_top("ENORMOUS"));
    assert!(ladder.floor_is_top("REASONING"));
}

fn chat_call(arguments: &str) -> Value {
    json!({"role": "assistant", "content": "running", "tool_calls": [
        {"id": "c", "type": "function", "function": {"name": "bash", "arguments": arguments}}
    ]})
}

#[test]
fn chat_tool_calls_with_reordered_json_or_identical_raw_arguments_are_a_stall() {
    let mut reordered = vec![json!({"role": "user", "content": "fix it"})];
    for arguments in [
        r#"{"cmd": "make", "cwd": "/app"}"#,
        r#"{"cwd": "/app", "cmd": "make"}"#,
        r#"{"cmd":"make","cwd":"/app"}"#,
    ] {
        reordered.push(chat_call(arguments));
        reordered.push(json!({"role": "tool", "tool_call_id": "c", "content": "x"}));
    }
    assert!(detect_stalled_task(&reordered, 6, 3));

    let mut raw = vec![json!({"role": "user", "content": "fix it"})];
    for _ in 0..3 {
        raw.push(chat_call("make all"));
    }
    // A listed call without a function name is not a call.
    raw.push(
        json!({"role": "assistant", "tool_calls": [{"id": "n", "function": {"arguments": "{}"}}]}),
    );
    assert!(detect_stalled_task(&raw, 6, 3));

    let mut varied = vec![json!({"role": "user", "content": "fix it"})];
    for arguments in ["make a", "make b", "make c"] {
        varied.push(chat_call(arguments));
    }
    assert!(!detect_stalled_task(&varied, 6, 3));
}

#[test]
fn tool_uses_without_input_among_text_parts_and_nameless_uses_still_stall() {
    let mut messages = vec![json!({"role": "user", "content": "go"})];
    for n in 0..3 {
        messages.push(json!({"role": "assistant", "content": [
            {"type": "text", "text": "checking"},
            {"type": "tool_use", "id": format!("s{n}"), "name": "status"}
        ]}));
        messages.push(json!({"role": "user", "content": [
            {"type": "text", "text": "note"},
            {"type": "tool_result", "tool_use_id": format!("s{n}"), "content": "ok"}
        ]}));
    }
    messages.push(json!({"role": "assistant", "content": [{"type": "tool_use", "id": "x"}]}));
    assert!(detect_stalled_task(&messages, 6, 3));
}

#[test]
fn tool_inputs_with_lists_compare_by_content() {
    let mut messages = vec![json!({"role": "user", "content": "go"})];
    for n in 0..3 {
        messages.extend(tool_turn(
            "read",
            json!({"paths": ["a", "b"], "opts": {"z": 1, "a": [2, 3]}}),
            &format!("r{n}"),
            false,
        ));
    }
    assert!(detect_stalled_task(&messages, 6, 3));
}

#[test]
fn no_stall_without_a_threshold_without_calls_or_with_fewer_calls_than_it() {
    let mut two = vec![json!({"role": "user", "content": "go"})];
    for n in 0..2 {
        two.extend(tool_turn(
            "bash",
            json!({"cmd": "make"}),
            &format!("t{n}"),
            true,
        ));
    }
    assert!(!detect_stalled_task(&two, 6, 0));
    assert!(!detect_stalled_task(
        &[json!({"role": "user", "content": "go"})],
        6,
        3
    ));
    assert!(!detect_stalled_task(&two, 6, 3));
    assert!(detect_stalled_task(&two, 6, 2));
}

#[test]
fn context_placement_leaves_a_tier_alone_when_it_has_no_pool_or_every_group_fits() {
    let mut empty = Case::new(BTreeMap::new());
    empty.pools.remove("SIMPLE");
    let mut input = empty.input();
    input.needed_tokens = Some(50_000);
    let placed = place("SIMPLE", Cause::HeuristicScorer, &input).unwrap();
    assert_eq!(
        (placed.group.as_str(), placed.cause, placed.tier),
        ("default", Cause::DefaultModelFallback, None)
    );

    let all_fit = Case::new(facts(&[("s", group(200_000))]));
    let mut input = all_fit.input();
    input.needed_tokens = Some(50_000);
    let placed = place("SIMPLE", Cause::HeuristicScorer, &input).unwrap();
    assert_eq!(placed.group, "s");
    assert_eq!(placed.context_original_tier, None);
}

#[test]
fn context_placement_keeps_the_tier_and_narrows_it_to_the_groups_that_fit() {
    let mut case = Case::new(facts(&[("s_small", group(8_000)), ("s", group(200_000))]));
    case.pools.insert(
        "SIMPLE".to_owned(),
        vec!["s_small".to_owned(), "s".to_owned()],
    );
    let mut input = case.input();
    input.needed_tokens = Some(50_000);

    let placed = place("SIMPLE", Cause::HeuristicScorer, &input).unwrap();

    assert_eq!(placed.group, "s");
    assert_eq!(placed.tier.as_deref(), Some("SIMPLE"));
    assert_eq!(placed.context_original_tier, None);
}

#[test]
fn an_image_capable_peer_of_the_same_tier_keeps_the_classifiers_cause() {
    let text_only = GroupFacts {
        accepts_images: false,
        ..group(1_000_000)
    };
    let mut case = Case::new(facts(&[("s", text_only), ("s_vision", group(1_000_000))]));
    case.pools.insert(
        "SIMPLE".to_owned(),
        vec!["s".to_owned(), "s_vision".to_owned()],
    );
    let mut input = case.input();
    input.has_images = true;
    input.modality_routing = true;

    let placed = place("SIMPLE", Cause::HeuristicScorer, &input).unwrap();

    assert_eq!(
        (placed.group.as_str(), placed.cause, placed.tier.as_deref()),
        ("s_vision", Cause::HeuristicScorer, Some("SIMPLE"))
    );
}

#[test]
fn images_no_tier_accepts_go_to_an_image_capable_default() {
    let text_only = GroupFacts {
        accepts_images: false,
        ..group(1_000_000)
    };
    let case = Case::new(facts(&[
        ("s", text_only),
        ("m", text_only),
        ("c", text_only),
        ("r", text_only),
    ]));
    let mut input = case.input();
    input.has_images = true;
    input.modality_routing = true;

    let placed = place("SIMPLE", Cause::HeuristicScorer, &input).unwrap();

    assert_eq!(
        (placed.group.as_str(), placed.cause, placed.tier),
        ("default", Cause::ModalityEscalation, None)
    );
}

#[test]
fn a_context_moved_request_whose_group_is_down_fails_over_upward_to_a_proven_fit() {
    let down = GroupFacts {
        healthy: false,
        ..group(200_000)
    };
    let case = Case::new(facts(&[
        ("s", group(8_000)),
        ("m", group(8_000)),
        ("c", down),
        ("r", group(200_000)),
    ]));
    let mut input = case.input();
    input.needed_tokens = Some(50_000);

    let placed = place("SIMPLE", Cause::HeuristicScorer, &input).unwrap();

    assert_eq!(
        (placed.group.as_str(), placed.cause, placed.tier.as_deref()),
        ("r", Cause::HealthFailover, Some("REASONING"))
    );
    assert_eq!(placed.context_original_tier.as_deref(), Some("SIMPLE"));

    // A healthy peer in the decided tier itself is taken first.
    let mut peer = Case::new(facts(&[
        ("s", group(8_000)),
        ("m", group(8_000)),
        ("c", down),
        ("c2", group(200_000)),
        ("r", group(200_000)),
    ]));
    peer.pools
        .insert("COMPLEX".to_owned(), vec!["c".to_owned(), "c2".to_owned()]);
    let mut input = peer.input();
    input.needed_tokens = Some(50_000);
    let placed = place("SIMPLE", Cause::HeuristicScorer, &input).unwrap();
    assert_eq!(
        (placed.group.as_str(), placed.tier.as_deref()),
        ("c2", Some("COMPLEX"))
    );
}

#[test]
fn an_unhealthy_group_with_no_peer_and_no_default_keeps_its_placement() {
    let down = GroupFacts {
        healthy: false,
        ..group(1_000_000)
    };
    let case = Case::new(facts(&[("s", down)]));
    let mut input = case.input();
    input.default_group = None;

    let placed = place("SIMPLE", Cause::HeuristicScorer, &input).unwrap();

    assert_eq!(
        (placed.group.as_str(), placed.cause),
        ("s", Cause::HeuristicScorer)
    );
}

#[test]
fn clamp_fills_a_cap_the_caller_left_out() {
    assert_eq!(
        tier_output_cap(MaxTokensFromTier::Clamp, None, Some(8192)),
        Some(8192)
    );
}
