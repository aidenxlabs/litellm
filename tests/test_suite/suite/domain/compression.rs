//! Request compression planning (design §8.23.10): the BM25 scorer, the hybrid score, the
//! protected set, tool exchanges and the greedy keep. Inputs are hand-written messages; the
//! expected numbers are worked out in the comments.

use std::collections::BTreeSet;

use litellm_domain::platform::compression::bm25::{B, K1, score, tokenize};
use litellm_domain::platform::compression::select::{
    Msg, Plan, Protected, Role, Scores, Skip, default_target, extract_key, hybrid, plan, stub_text,
    truncate_text,
};

fn msg(role: Role, text: &str, tokens: u64) -> Msg {
    Msg {
        role,
        text: text.to_owned(),
        tokens,
        cache_control: false,
        tool_use_ids: Vec::new(),
        tool_result_ids: Vec::new(),
    }
}

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-12
}

#[test]
fn bm25_golden_on_a_fixed_corpus() {
    // n = 2, "alpha" is in one document: idf = ln((2 - 1 + 0.5) / (1 + 0.5) + 1) = ln 2.
    // d0 has 2 tokens, d1 has 3, so avgdl = 2.5 and for d0 tf = 1:
    // ln2 * 1 * 2.5 / (1 + 1.5 * (1 - 0.75 + 0.75 * 2 / 2.5)) = ln2 * 2.5 / 2.275.
    let docs = vec!["alpha beta".to_owned(), "gamma delta gamma".to_owned()];
    let scores = score("alpha", &docs, K1, B);
    assert!(close(scores[0], std::f64::consts::LN_2 * 2.5 / 2.275));
    assert_eq!(scores[1], 0.0);
    assert_eq!(tokenize("Foo-Bar_9 baz"), ["foo", "bar_9", "baz"]);
}

#[test]
fn bm25_prefix_expansion_needs_four_characters() {
    let docs = vec!["authentication flow".to_owned(), "category list".to_owned()];
    assert!(score("auth", &docs, K1, B)[0] > 0.0);
    assert_eq!(score("cat", &docs, K1, B)[1], 0.0);
    assert_eq!(score("", &docs, K1, B), [0.0, 0.0]);
}

#[test]
fn hybrid_score_is_min_max_normalized_with_0_4_0_6_weights() {
    // bm25 [0, 5, 10] -> [0, .5, 1]; embedding [2, 2, 4] -> [0, 0, 1].
    let scores = hybrid(&[0.0, 5.0, 10.0], &[2.0, 2.0, 4.0]);
    assert!(close(scores.0[0], 0.0));
    assert!(close(scores.0[1], 0.4 * 0.5));
    assert!(close(scores.0[2], 1.0));
    assert_eq!(hybrid(&[3.0, 3.0], &[1.0, 2.0]).0[0], 0.0);
}

fn conversation() -> Vec<Msg> {
    let mut msgs = vec![
        msg(Role::System, "rules", 10),
        msg(Role::User, "old question one", 400),
        msg(Role::Assistant, "old answer one", 400),
        msg(Role::User, "old question two", 400),
        msg(Role::Assistant, "old answer two", 400),
        msg(Role::User, "the live question", 50),
    ];
    msgs.push(msg(Role::Assistant, "the last answer", 50));
    msgs
}

#[test]
fn protected_set_is_never_compressed_including_before_the_last_cache_control() {
    let mut msgs = conversation();
    msgs[2].cache_control = true;
    let protected = Protected::of(&msgs);
    // system, everything up to the breakpoint, the last user and the last assistant message.
    assert_eq!(
        protected.indices().iter().copied().collect::<Vec<_>>(),
        [0, 1, 2, 5, 6]
    );
    let chosen = plan(&msgs, 100, 10, &protected, &Scores::default()).unwrap();
    for index in protected.indices() {
        assert!(
            chosen.keep.contains(index),
            "message {index} was compressed"
        );
        assert!(!chosen.stubs.contains(index));
    }
    assert_eq!(chosen.stubs, BTreeSet::from([3, 4]));
}

#[test]
fn a_request_within_the_trigger_is_left_alone() {
    let msgs = conversation();
    let protected = Protected::of(&msgs);
    assert_eq!(
        plan(&msgs, 10_000, 7_000, &protected, &Scores::default()),
        Err(Skip::BelowTrigger)
    );
}

fn exchange() -> Vec<Msg> {
    let mut call = msg(Role::Assistant, "calling", 300);
    call.tool_use_ids = vec!["t1".to_owned()];
    let mut result = msg(Role::User, "tool output", 300);
    result.tool_result_ids = vec!["t1".to_owned()];
    vec![
        msg(Role::System, "rules", 10),
        msg(Role::User, "first question", 20),
        call,
        result,
        msg(Role::Assistant, "an answer", 20),
        msg(Role::User, "the live question", 20),
        msg(Role::Assistant, "the last answer", 20),
    ]
}

#[test]
fn tool_exchange_is_kept_or_dropped_as_a_unit() {
    let msgs = exchange();
    let protected = Protected::of(&msgs);
    let dropped: Plan = plan(&msgs, 100, 150, &protected, &Scores::default()).unwrap();
    assert_eq!(dropped.dropped, BTreeSet::from([2, 3]));
    assert!(!dropped.keep.contains(&2) && !dropped.keep.contains(&3));
    let scores = Scores(vec![0.0, 0.0, 9.0, 1.0, 0.0, 0.0, 0.0]);
    let kept = plan(&msgs, 100, 1_000, &protected, &scores).unwrap();
    assert!(kept.keep.contains(&2) && kept.keep.contains(&3));
    assert!(kept.dropped.is_empty());
}

#[test]
fn a_tool_call_without_its_answer_skips_compression() {
    let mut msgs = exchange();
    msgs[3].tool_result_ids = vec!["other".to_owned()];
    let protected = Protected::of(&msgs);
    assert_eq!(
        plan(&msgs, 100, 150, &protected, &Scores::default()),
        Err(Skip::InvalidToolSequence)
    );
}

#[test]
fn greedy_keep_stops_at_trigger_times_7_over_10() {
    assert_eq!(default_target(200_000), 140_000);
    let msgs = vec![
        msg(Role::System, "rules", 10),
        msg(Role::Other, "a", 30),
        msg(Role::Other, "b", 30),
        msg(Role::Other, "c", 30),
        msg(Role::User, "ask", 10),
        msg(Role::Assistant, "last", 10),
    ];
    let protected = Protected::of(&msgs);
    // trigger 100 -> target 70: the protected 30 tokens leave room for one 30 token message
    // (the next one would reach 90), and the best scored goes first.
    let scores = Scores(vec![0.0, 1.0, 3.0, 2.0, 0.0, 0.0]);
    let chosen = plan(&msgs, 100, default_target(100), &protected, &scores).unwrap();
    assert!(chosen.keep.contains(&2), "the best scored message is kept");
    assert_eq!(chosen.stubs, BTreeSet::from([1, 3]));
}

#[test]
fn a_message_too_large_to_fit_is_cut_when_budget_is_left() {
    let long = (0..200)
        .map(|i| format!("line {i}"))
        .collect::<Vec<_>>()
        .join("\n");
    let msgs = vec![
        msg(Role::System, "rules", 10),
        msg(Role::Other, &long, 1_000),
        msg(Role::User, "ask", 10),
        msg(Role::Assistant, "last", 10),
    ];
    let protected = Protected::of(&msgs);
    let chosen = plan(
        &msgs,
        500,
        400,
        &protected,
        &Scores(vec![0.0, 1.0, 0.0, 0.0]),
    )
    .unwrap();
    assert_eq!(chosen.truncate.get(&1), Some(&370));
    let cut = truncate_text(&long, 370);
    assert!(cut.contains("...[truncated for context window]..."));
    assert!(cut.starts_with("line 0\n") && cut.ends_with("line 199"));
}

#[test]
fn stub_text_never_contains_the_dropped_content() {
    let secret = "# notes/plan.md\nthe launch code is 12345\nand more";
    let mut used = BTreeSet::new();
    let key = extract_key(secret, 4, &mut used);
    assert_eq!(key, "plan.md");
    let stub = stub_text(&key, secret);
    assert!(!stub.contains("launch code") && !stub.contains("12345"));
    assert!(stub.contains("plan.md") && stub.contains("3 lines"));
    assert_eq!(extract_key(secret, 4, &mut used), "plan.md_2");
    assert_eq!(extract_key("no path here", 7, &mut used), "message_7");
}

#[test]
fn a_document_without_tokens_scores_zero_next_to_a_prefix_match() {
    // n = 2 and no document holds the exact token "auth": idf = ln((2 - 0 + 0.5) / 0.5 + 1) = ln 6.
    // d0 = [authentication, flow], d1 = [] so avgdl = 1; "auth" expands to "authentication" (tf 1):
    // ln6 * 2.5 / (1 + 1.5 * (0.25 + 0.75 * 2 / 1)) = ln6 * 2.5 / 3.625.
    let scores = score(
        "auth",
        &["authentication flow".to_owned(), "!!! ---".to_owned()],
        K1,
        B,
    );
    assert_eq!(scores.len(), 2);
    assert!(close(scores[0], 6f64.ln() * 2.5 / 3.625), "{scores:?}");
    assert_eq!(scores[1], 0.0);
}

#[test]
fn the_protected_set_answers_membership_by_index() {
    let msgs = vec![
        msg(Role::System, "You are terse.", 5),
        msg(Role::User, "first question", 10),
        msg(Role::Assistant, "first answer", 10),
        msg(Role::User, "second question", 10),
    ];
    let protected = Protected::of(&msgs);
    assert!(protected.contains(0));
    assert!(!protected.contains(1));
    assert!(protected.contains(2));
    assert!(protected.contains(3));
    assert!(!protected.contains(4));
}

#[test]
fn a_tool_exchange_with_one_protected_side_is_kept_whole() {
    let mut call = msg(Role::Assistant, "reading the config", 10);
    call.tool_use_ids = vec!["toolu_01".to_owned()];
    call.cache_control = true;
    let mut result = msg(Role::User, "[server]\nport = 8080", 300);
    result.tool_result_ids = vec!["toolu_01".to_owned()];
    let msgs = vec![
        msg(Role::User, "what port does it use?", 10),
        call,
        result,
        msg(Role::Assistant, "It listens on 8080.", 10),
        msg(Role::User, "thanks", 10),
    ];
    let protected = Protected::of(&msgs);
    assert_eq!(protected.indices(), &BTreeSet::from([0, 1, 3, 4]));
    let planned = plan(&msgs, 100, 70, &protected, &Scores::default()).unwrap();
    assert_eq!(
        planned,
        Plan {
            keep: BTreeSet::from([0, 1, 2, 3, 4]),
            ..Plan::default()
        },
        "the answer to a protected call is kept even past the target"
    );
}

#[test]
fn a_message_without_text_that_is_cut_counts_no_tokens() {
    // Index 0 carries only non-text content (its text is empty) yet is counted at 500 tokens.
    // keep = {1, 2} (20 tokens), target 120 leaves 100: the message is cut to 100 tokens and,
    // having no characters, adds nothing to the running total.
    let msgs = vec![
        msg(Role::User, "", 500),
        msg(Role::Assistant, "ok", 10),
        msg(Role::User, "next", 10),
    ];
    let protected = Protected::of(&msgs);
    let planned = plan(&msgs, 100, 120, &protected, &Scores::default()).unwrap();
    assert_eq!(
        planned,
        Plan {
            keep: BTreeSet::from([0, 1, 2]),
            truncate: [(0, 100)].into_iter().collect(),
            ..Plan::default()
        }
    );
}

#[test]
fn text_within_the_budget_or_on_too_few_lines_is_not_truncated() {
    assert_eq!(truncate_text("short note", 10), "short note");
    // 400 characters on one line: the target is max(10 * 3, 100) = 100 characters, the average
    // line is 400 characters, so the target is max(100 / 400, 2) = 2 lines and one line fits.
    let one_line = "a".repeat(400);
    assert_eq!(truncate_text(&one_line, 10), one_line);
}

#[test]
fn content_type_reads_blank_json_code_and_text() {
    use litellm_domain::platform::compression::select::content_type;

    for (text, expected) in [
        ("   \n\t", "text"),
        ("{\"port\": 8080, \"hosts\": [\"a\", \"b\"]}", "json"),
        ("[1, 2, 3]", "json"),
        ("{not json at all", "text"),
        ("import os\nimport sys\ndef main():\n    return 0", "code"),
        ("line one\n    a\n    b\n    c\nline five\nline six", "code"),
        ("The port is 8080 and the host is a.", "text"),
    ] {
        assert_eq!(content_type(text), expected, "{text:?}");
    }
}
