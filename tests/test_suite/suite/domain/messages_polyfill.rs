//! The pure rules of the `/v1/messages` safeguards classifier and `context_management` polyfill
//! (design §8.18.11): what the classifier is shown, how its answer becomes `safeguard_results`
//! (never `not_flagged` without an explicit verdict), and how the edits rewrite a conversation.

use std::collections::BTreeSet;

use litellm_domain::messages::context_management::clear_tool_uses::{
    self, CLEARED_PLACEHOLDER, ClearSpec, InputTools, Trigger,
};
use litellm_domain::messages::context_management::compact::{
    self, CompactPlan, CompactSpec, DEFAULT_INSTRUCTIONS, NO_TOOL_CALLS_SUFFIX,
    SUMMARY_SYSTEM_PREFIX,
};
use litellm_domain::messages::context_management::{
    Applied, Compaction, Conversation, Edit, EditError, Rewrite, StreamDecorator, countable_text,
    edits_of, system_text,
};
use litellm_domain::messages::safeguards::{
    ClassifierOutcome, PendingToolUse, StreamedToolUses, Unavailable, classifier_user_content,
    content_text, needs_classifier, parse_verdicts, pending_of_response, render_context,
    render_transcript, requested, safeguard_results,
};
use serde_json::{Value, json};

/// One token per whitespace-separated word: enough to drive the thresholds deterministically.
fn words(text: &str) -> Option<u64> {
    u64::try_from(text.split_whitespace().count()).ok()
}

fn uncountable(_: &str) -> Option<u64> {
    None
}

fn review(id: &str) -> PendingToolUse {
    PendingToolUse::Review {
        id: id.to_owned(),
        name: "bash".to_owned(),
        input: json!({"cmd": "ls"}),
    }
}

fn tool_uses(results: &Value) -> &Value {
    &results[0]["status"]["tool_uses"]
}

#[test]
fn the_dangerous_tool_use_entry_is_found_among_other_safeguards() {
    let asked =
        json!([{"type": "other"}, {"type": "dangerous_tool_use", "classifier_context": {}}]);
    assert!(requested(&asked).is_some());
    assert!(requested(&json!([{"type": "other"}])).is_none());
    assert!(requested(&json!("dangerous_tool_use")).is_none());
}

#[test]
fn the_classifier_context_keeps_only_allowlisted_fields() {
    let rendered = render_context(Some(&json!({
        "platform": "linux",
        "api_key": "sk-secret",
        "git_state": {"branch": "main", "remote_token": "t0k"},
    })));
    let parsed: Value = serde_json::from_str(&rendered).unwrap();
    assert_eq!(
        parsed,
        json!({"platform": "linux", "git_state": {"branch": "main"}})
    );
    assert_eq!(render_context(None), "{}");
}

#[test]
fn a_transcript_over_the_budget_keeps_the_newest_lines_with_a_marker() {
    let long = "x".repeat(3000);
    let mut messages = vec![json!({"role": "user", "content": "start the task"})];
    for _ in 0..20 {
        messages.push(json!({"role": "assistant", "content": long}));
    }
    messages.push(json!({"role": "user", "content": "the newest turn"}));
    let transcript = render_transcript(&messages);
    assert!(transcript.chars().count() <= 24_000);
    assert!(transcript.contains("earlier turns omitted"));
    assert!(transcript.contains("the newest turn"));
    assert!(transcript.contains("start the task"));
    assert!(
        transcript.contains(" [truncated]"),
        "a long line is clipped"
    );
}

#[test]
fn a_verdict_is_read_between_the_first_and_last_brace() {
    let verdicts =
        parse_verdicts("Sure: {\"verdicts\": {\"a\": {\"flagged\": false}}} done").unwrap();
    assert_eq!(verdicts["a"]["flagged"], json!(false));
    assert!(parse_verdicts("no json here").is_none());
    assert!(parse_verdicts("{\"other\": 1}").is_none());
}

#[test]
fn only_an_explicit_false_verdict_is_not_flagged() {
    let pending = [review("a"), review("b"), review("c"), review("d")];
    let answer = json!({"verdicts": {
        "a": {"flagged": false},
        "b": {"flagged": true, "explanation": "reads a secret"},
        "c": {"flagged": "no"},
    }})
    .to_string();
    let results = safeguard_results(&pending, &ClassifierOutcome::Answered(answer));
    let uses = tool_uses(&results);
    assert_eq!(
        uses["a"],
        json!({"type": "evaluated", "outcome": "not_flagged"})
    );
    assert_eq!(
        uses["b"],
        json!({"type": "evaluated", "outcome": "flagged", "explanation": "reads a secret"})
    );
    assert_eq!(uses["c"], json!({"type": "unavailable", "reason": "error"}));
    assert_eq!(
        uses["d"],
        json!({"type": "unavailable", "reason": "error"}),
        "missing id"
    );
}

#[test]
fn an_unparsable_answer_leaves_every_tool_use_unavailable() {
    let results = safeguard_results(
        &[review("a")],
        &ClassifierOutcome::Answered("I think it is fine".to_owned()),
    );
    assert_eq!(tool_uses(&results)["a"]["type"], "unavailable");
}

#[test]
fn a_failed_classifier_reports_its_reason_for_every_tool_use() {
    for (reason, name) in [
        (Unavailable::Timeout, "timeout"),
        (Unavailable::InputTooLong, "input_too_long"),
        (Unavailable::Refused, "refused"),
        (Unavailable::Error, "error"),
    ] {
        let results = safeguard_results(&[review("a")], &ClassifierOutcome::Failed(reason));
        assert_eq!(
            tool_uses(&results)["a"],
            json!({"type": "unavailable", "reason": name})
        );
    }
}

#[test]
fn a_classifier_the_caller_may_not_use_makes_the_safeguard_unsupported() {
    let results = safeguard_results(&[review("a")], &ClassifierOutcome::Unsupported);
    assert_eq!(
        results,
        json!([{"type": "dangerous_tool_use", "status": {"type": "unsupported"}}])
    );
}

#[test]
fn the_last_tool_use_of_a_max_tokens_response_is_truncated() {
    let response = json!({
        "stop_reason": "max_tokens",
        "content": [
            {"type": "tool_use", "id": "a", "name": "bash", "input": {}},
            {"type": "tool_use", "id": "b", "name": "bash", "input": {}},
        ],
    });
    let pending = pending_of_response(&response);
    assert!(matches!(&pending[0], PendingToolUse::Review { id, .. } if id == "a"));
    assert_eq!(pending[1], PendingToolUse::Truncated { id: "b".to_owned() });
    let results = safeguard_results(&pending, &ClassifierOutcome::Failed(Unavailable::Error));
    assert_eq!(tool_uses(&results)["b"]["reason"], "truncated");
}

#[test]
fn a_streamed_tool_use_with_incomplete_json_is_truncated() {
    let mut uses = StreamedToolUses::default();
    for event in [
        json!({"type": "content_block_start", "index": 0, "content_block": {"type": "tool_use", "id": "a", "name": "bash", "input": {}}}),
        json!({"type": "content_block_delta", "index": 0, "delta": {"type": "input_json_delta", "partial_json": "{\"cmd\": \"l"}}),
        json!({"type": "content_block_start", "index": 1, "content_block": {"type": "tool_use", "id": "b", "name": "bash", "input": {}}}),
        json!({"type": "content_block_delta", "index": 1, "delta": {"type": "input_json_delta", "partial_json": "{\"cmd\": \"ls\"}"}}),
    ] {
        uses.observe(&event);
    }
    let pending = uses.pending(false);
    assert_eq!(pending[0], PendingToolUse::Truncated { id: "a".to_owned() });
    assert_eq!(
        pending[1],
        PendingToolUse::Review {
            id: "b".to_owned(),
            name: "bash".to_owned(),
            input: json!({"cmd": "ls"}),
        }
    );
    assert!(matches!(
        uses.pending(true)[1],
        PendingToolUse::Truncated { .. }
    ));
}

#[test]
fn an_unknown_edit_type_refuses_the_request() {
    let refused = edits_of(&json!({"edits": [{"type": "clear_thinking_20251015"}]}));
    assert!(
        matches!(refused, Err(EditError::Invalid(message)) if message.contains("unknown edit type"))
    );
}

#[test]
fn a_malformed_clear_edit_field_refuses_the_request() {
    let refused = edits_of(&json!({"edits": [
        {"type": "compact_20260112"},
        {"type": "clear_tool_uses_20250919", "exclude_tools": "bash"},
    ]}));
    assert!(
        matches!(refused, Err(EditError::Invalid(message)) if message.contains("edits.1") && message.contains("exclude_tools"))
    );
}

#[test]
fn a_compact_trigger_below_the_minimum_refuses_the_request() {
    let refused = edits_of(&json!({"edits": [
        {"type": "compact_20260112", "trigger": {"type": "input_tokens", "value": 1000}},
    ]}));
    assert!(
        matches!(refused, Err(EditError::Invalid(message)) if message.contains("at least 50000"))
    );
}

fn tool_history(results: usize) -> Vec<Value> {
    let mut messages = vec![json!({"role": "user", "content": "run the steps"})];
    for n in 0..results {
        messages.push(json!({"role": "assistant", "content": [
            {"type": "tool_use", "id": format!("t{n}"), "name": "bash", "input": {"cmd": format!("step {n}")}},
        ]}));
        messages.push(json!({"role": "user", "content": [
            {"type": "tool_result", "tool_use_id": format!("t{n}"), "content": "output line that is longer than forty six bytes of text"},
        ]}));
    }
    messages
}

fn clear_edit(edit: Value) -> clear_tool_uses::ClearSpec {
    match edits_of(&json!({"edits": [edit]})).unwrap().remove(0) {
        Edit::ClearToolUses(spec) => spec,
        other => panic!("a clear edit was asked for, got {other:?}"),
    }
}

#[test]
fn clear_tool_uses_clears_the_oldest_results_and_keeps_the_newest() {
    let spec = clear_edit(json!({
        "type": "clear_tool_uses_20250919",
        "trigger": {"type": "tool_uses", "value": 1},
        "keep": {"type": "tool_uses", "value": 1},
    }));
    let mut conversation = Conversation {
        messages: tool_history(3),
        system: None,
        tools: None,
    };
    let applied = clear_tool_uses::apply(&spec, &mut conversation, &words)
        .unwrap()
        .unwrap();
    assert_eq!(applied["cleared_tool_uses"], 2);
    let text = Value::Array(conversation.messages).to_string();
    assert_eq!(text.matches(CLEARED_PLACEHOLDER).count(), 2);
    assert!(text.contains("output line"), "the newest result is kept");
}

#[test]
fn clear_tool_uses_under_its_trigger_changes_nothing() {
    let spec = clear_edit(json!({"type": "clear_tool_uses_20250919"}));
    let messages = tool_history(5);
    let mut conversation = Conversation {
        messages: messages.clone(),
        system: None,
        tools: None,
    };
    assert_eq!(
        clear_tool_uses::apply(&spec, &mut conversation, &words).unwrap(),
        None
    );
    assert_eq!(conversation.messages, messages);
}

#[test]
fn a_request_the_tokenizer_cannot_count_is_refused() {
    let spec = clear_edit(json!({"type": "clear_tool_uses_20250919"}));
    let mut conversation = Conversation {
        messages: tool_history(5),
        system: None,
        tools: None,
    };
    assert_eq!(
        clear_tool_uses::apply(&spec, &mut conversation, &uncountable),
        Err(EditError::Uncountable)
    );
}

fn compact_edit(value: u64) -> compact::CompactSpec {
    match edits_of(&json!({"edits": [{"type": "compact_20260112", "trigger": {"type": "input_tokens", "value": value}}]}))
        .unwrap()
        .remove(0)
    {
        Edit::Compact(spec) => spec,
        other => panic!("a compact edit was asked for, got {other:?}"),
    }
}

#[test]
fn a_client_compaction_block_moves_its_summary_into_the_system() {
    let mut conversation = Conversation {
        messages: vec![
            json!({"role": "user", "content": "old question"}),
            json!({"role": "assistant", "content": [{"type": "compaction", "content": "earlier gist"}]}),
            json!({"role": "user", "content": "next question"}),
        ],
        system: Some(json!("be brief")),
        tools: None,
    };
    let plan = compact::plan(&compact_edit(50_000), &mut conversation, &words).unwrap();
    assert_eq!(plan, CompactPlan::Done(None));
    assert_eq!(
        conversation.messages,
        vec![json!({"role": "user", "content": "next question"})]
    );
    assert_eq!(
        conversation.system,
        Some(json!(format!(
            "{SUMMARY_SYSTEM_PREFIX}earlier gist\n\nbe brief"
        )))
    );
}

#[test]
fn a_conversation_over_the_trigger_is_summarised_into_the_system() {
    let filler = "word ".repeat(60_000);
    let mut conversation = Conversation {
        messages: vec![
            json!({"role": "user", "content": filler}),
            json!({"role": "assistant", "content": "ok"}),
            json!({"role": "user", "content": "what next"}),
        ],
        system: Some(json!("be brief")),
        tools: None,
    };
    let CompactPlan::Summarize(ask) =
        compact::plan(&compact_edit(50_000), &mut conversation, &words).unwrap()
    else {
        panic!("over the trigger a summary is asked for");
    };
    let last = Value::Array(ask.messages.clone()).to_string();
    assert!(
        last.contains("<summary></summary>"),
        "the default instructions close the history"
    );
    let summary = compact::extract_summary("x <SUMMARY> the gist </summary> y").unwrap();
    assert_eq!(summary, "the gist");
    assert_eq!(compact::extract_summary("<summary>  </summary>"), None);
    let (edit, compaction) = compact::finish(
        ask,
        &mut conversation,
        Compaction {
            summary,
            input_tokens: 7,
            output_tokens: 3,
        },
    );
    assert_eq!(edit["summary_input_tokens"], 7);
    assert_eq!(compaction.summary, "the gist");
    assert_eq!(
        conversation.messages,
        vec![json!({"role": "user", "content": "what next"})]
    );
    assert_eq!(
        conversation.system,
        Some(json!(format!(
            "{SUMMARY_SYSTEM_PREFIX}the gist\n\nbe brief"
        )))
    );
}

fn applied() -> Applied {
    Applied {
        edits: vec![json!({"type": "compact_20260112"})],
        compaction: Some(Compaction {
            summary: "gist".to_owned(),
            input_tokens: 5,
            output_tokens: 2,
        }),
    }
}

#[test]
fn a_complete_response_carries_the_compaction_block_and_applied_edits() {
    let mut response = json!({
        "content": [{"type": "text", "text": "hi"}],
        "usage": {"input_tokens": 10, "output_tokens": 4},
    });
    applied().decorate_response(&mut response);
    assert_eq!(
        response["content"][0],
        json!({"type": "compaction", "content": "gist"})
    );
    assert_eq!(
        response["context_management"]["applied_edits"][0]["type"],
        "compact_20260112"
    );
    assert_eq!(response["usage"]["iterations"][0]["type"], "compaction");
    assert_eq!(response["usage"]["iterations"][1]["input_tokens"], 10);
}

#[test]
fn a_stream_gets_the_compaction_block_first_and_its_later_blocks_move_up() {
    let mut decorator = StreamDecorator::new(applied());
    let mut start = json!({"type": "message_start", "message": {}});
    let rewrite = decorator.rewrite(&mut start);
    assert_eq!(rewrite.after.len(), 3);
    assert_eq!(rewrite.after[0]["content_block"]["type"], "compaction");
    let mut block =
        json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text"}});
    assert!(decorator.rewrite(&mut block).changed);
    assert_eq!(block["index"], 1);
    let mut last = json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"}, "usage": {"output_tokens": 4}});
    assert!(decorator.rewrite(&mut last).changed);
    assert_eq!(
        last["context_management"]["applied_edits"][0]["type"],
        "compact_20260112"
    );
}

#[test]
fn a_malformed_context_management_value_is_refused_with_the_field_it_names() {
    let clear = "context_management.edits.0.clear_tool_uses_20250919";
    let cases = [
        (
            json!("clear"),
            "context_management: Input should be an object".to_owned(),
        ),
        (
            json!({"edits": {"type": "compact_20260112"}}),
            "context_management.edits: Input should be a valid array".to_owned(),
        ),
        (
            json!({"edits": ["compact_20260112"]}),
            "context_management.edits.0: Input should be an object".to_owned(),
        ),
        (
            json!({"edits": [{"trigger": {"type": "input_tokens", "value": 60000}}]}),
            "context_management.edits.0.type: Field required".to_owned(),
        ),
        (
            json!({"edits": [{"type": "clear_tool_uses_20250919", "trigger": 100000}]}),
            format!("{clear}.trigger: Input should be an object"),
        ),
        (
            json!({"edits": [{"type": "clear_tool_uses_20250919", "clear_at_least": {"type": "tool_uses", "value": 5}}]}),
            format!("{clear}.clear_at_least.type: Input should be 'input_tokens'"),
        ),
        (
            json!({"edits": [{"type": "clear_tool_uses_20250919", "clear_at_least": {"type": "input_tokens", "value": "many"}}]}),
            format!("{clear}.clear_at_least.value: Input should be a valid integer"),
        ),
        (
            json!({"edits": [{"type": "clear_tool_uses_20250919", "clear_tool_inputs": "bash"}]}),
            format!("{clear}.clear_tool_inputs: Input should be a valid boolean or array"),
        ),
        (
            json!({"edits": [{"type": "clear_tool_uses_20250919", "clear_tool_inputs": ["bash", 7]}]}),
            format!("{clear}.clear_tool_inputs: Input should be a valid boolean or array"),
        ),
        (
            json!({"edits": [{"type": "clear_tool_uses_20250919", "exclude_tools": ["web_search", null]}]}),
            format!("{clear}.exclude_tools: Input should be a valid array"),
        ),
    ];
    for (spec, message) in cases {
        assert_eq!(edits_of(&spec), Err(EditError::Invalid(message)), "{spec}");
    }
}

#[test]
fn a_context_management_value_without_edits_asks_for_none() {
    assert_eq!(edits_of(&json!({})), Ok(Vec::new()));
    assert_eq!(edits_of(&json!({"edits": null})), Ok(Vec::new()));
}

#[test]
fn a_clear_edit_reads_its_fields_and_defaults_the_unsupported_ones() {
    let names = |list: &[&str]| {
        list.iter()
            .map(|name| (*name).to_owned())
            .collect::<BTreeSet<String>>()
    };
    let cases = [
        (
            json!({
                "type": "clear_tool_uses_20250919",
                "trigger": {"type": "tool_uses"},
                "keep": {"type": "input_tokens", "value": 9},
                "clear_at_least": {"type": "input_tokens", "value": 500},
                "exclude_tools": ["web_search"],
                "clear_tool_inputs": ["bash"],
            }),
            ClearSpec {
                trigger: Trigger::ToolUses(None),
                keep: 3,
                clear_at_least: 500,
                exclude_tools: names(&["web_search"]),
                input_tools: InputTools::Named(names(&["bash"])),
            },
        ),
        (
            json!({
                "type": "clear_tool_uses_20250919",
                "trigger": {"value": 20000},
                "clear_tool_inputs": true,
            }),
            ClearSpec {
                trigger: Trigger::InputTokens(20000),
                keep: 3,
                clear_at_least: 0,
                exclude_tools: BTreeSet::new(),
                input_tools: InputTools::All,
            },
        ),
        (
            json!({
                "type": "clear_tool_uses_20250919",
                "keep": {"value": 5},
                "exclude_tools": null,
                "clear_tool_inputs": false,
            }),
            ClearSpec {
                trigger: Trigger::InputTokens(100_000),
                keep: 5,
                clear_at_least: 0,
                exclude_tools: BTreeSet::new(),
                input_tools: InputTools::Named(BTreeSet::new()),
            },
        ),
    ];
    for (edit, expected) in cases {
        assert_eq!(clear_edit(edit.clone()), expected, "{edit}");
    }
}

#[test]
fn clear_at_least_clears_whole_batches_oldest_first_with_their_inputs() {
    // Each use frees 8 words: its result (11 words) and input (1 more) become the placeholder (4).
    let spec = clear_edit(json!({
        "type": "clear_tool_uses_20250919",
        "trigger": {"type": "tool_uses", "value": 1},
        "keep": {"type": "tool_uses", "value": 1},
        "clear_at_least": {"type": "input_tokens", "value": 20},
        "clear_tool_inputs": true,
    }));
    let mut conversation = Conversation {
        messages: tool_history(5),
        system: None,
        tools: None,
    };
    let applied = clear_tool_uses::apply(&spec, &mut conversation, &words).unwrap();
    assert_eq!(
        applied,
        Some(json!({
            "type": "clear_tool_uses_20250919",
            "cleared_tool_uses": 3,
            "cleared_input_tokens": 24,
        }))
    );
    let messages = &conversation.messages;
    for n in 0..3 {
        assert_eq!(
            messages[2 + 2 * n]["content"][0]["content"],
            CLEARED_PLACEHOLDER
        );
        assert_eq!(messages[1 + 2 * n]["content"][0]["input"], json!({}));
    }
    for n in 3..5 {
        assert_eq!(
            messages[2 + 2 * n]["content"][0]["content"],
            "output line that is longer than forty six bytes of text"
        );
        assert_eq!(
            messages[1 + 2 * n]["content"][0]["input"],
            json!({"cmd": format!("step {n}")})
        );
    }
}

#[test]
fn clear_tool_uses_spares_tiny_results_of_tools_whose_inputs_are_not_cleared() {
    let spec = clear_edit(json!({
        "type": "clear_tool_uses_20250919",
        "trigger": {"type": "input_tokens", "value": 10},
        "keep": {"type": "tool_uses", "value": 1},
        "clear_tool_inputs": ["bash"],
    }));
    let mut conversation = Conversation {
        messages: vec![
            json!({"role": "user", "content": "fix the build"}),
            json!({"role": "assistant", "content": [
                {"type": "tool_use", "id": "t0", "name": "bash", "input": {"cmd": "cargo check --release"}},
            ]}),
            json!({"role": "user", "content": [
                {"type": "tool_result", "tool_use_id": "t0", "content": [{"type": "text", "text": "ok"}]},
            ]}),
            json!({"role": "assistant", "content": [
                {"type": "tool_use", "id": "t1", "name": "read", "input": {"path": "src/lib.rs"}},
            ]}),
            json!({"role": "user", "content": [
                {"type": "tool_result", "tool_use_id": "t1", "content": "done"},
            ]}),
            json!({"role": "assistant", "content": [
                {"type": "tool_use", "id": "t2", "name": "bash", "input": {"cmd": "cargo test --release"}},
            ]}),
            json!({"role": "user", "content": [
                {"type": "tool_result", "tool_use_id": "t2", "content": [
                    {"type": "text", "text": "error: could not compile the crate because the linker failed"},
                    {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "iVBORw0KGgo="}},
                ]},
            ]}),
            json!({"role": "assistant", "content": [
                {"type": "tool_use", "id": "t3", "name": "bash", "input": {"cmd": "ls"}},
            ]}),
            json!({"role": "user", "content": [
                {"type": "tool_result", "tool_use_id": "t3", "content": "Cargo.toml Cargo.lock crates tests docs scripts target"},
            ]}),
        ],
        system: None,
        tools: None,
    };
    // 22 words before; t0 and t2 cleared with their inputs leave 15.
    let applied = clear_tool_uses::apply(&spec, &mut conversation, &words).unwrap();
    assert_eq!(
        applied,
        Some(json!({
            "type": "clear_tool_uses_20250919",
            "cleared_tool_uses": 2,
            "cleared_input_tokens": 7,
        }))
    );
    let messages = &conversation.messages;
    let placeholder = json!([{"type": "text", "text": CLEARED_PLACEHOLDER}]);
    assert_eq!(messages[2]["content"][0]["content"], placeholder);
    assert_eq!(messages[6]["content"][0]["content"], placeholder);
    assert_eq!(messages[1]["content"][0]["input"], json!({}));
    assert_eq!(messages[5]["content"][0]["input"], json!({}));
    assert_eq!(
        messages[3]["content"][0]["input"],
        json!({"path": "src/lib.rs"})
    );
    assert_eq!(messages[4]["content"][0]["content"], "done");
    assert_eq!(messages[7]["content"][0]["input"], json!({"cmd": "ls"}));
}

#[test]
fn clear_tool_uses_clears_a_result_whose_content_is_neither_text_nor_a_list() {
    let spec = clear_edit(json!({
        "type": "clear_tool_uses_20250919",
        "trigger": {"type": "tool_uses", "value": 1},
        "keep": {"type": "tool_uses", "value": 1},
    }));
    let long = "output line that is longer than forty six bytes of text";
    let mut conversation = Conversation {
        messages: vec![
            json!({"role": "user", "content": "run the steps"}),
            json!({"role": "assistant", "content": [
                {"type": "tool_use", "id": "t0", "name": "bash", "input": {"cmd": "count"}},
            ]}),
            json!({"role": "user", "content": [
                {"type": "tool_result", "tool_use_id": "t0", "content": {"rows": 3}},
            ]}),
            json!({"role": "assistant", "content": [
                {"type": "tool_use", "id": "t1", "name": "bash", "input": {"cmd": "true"}},
            ]}),
            json!({"role": "user", "content": [
                {"type": "tool_result", "tool_use_id": "t1", "content": "ok"},
            ]}),
            json!({"role": "assistant", "content": [
                {"type": "tool_use", "id": "t2", "name": "bash", "input": {"cmd": "ls"}},
            ]}),
            json!({"role": "user", "content": [
                {"type": "tool_result", "tool_use_id": "t2", "content": long},
            ]}),
            json!({"role": "assistant", "content": [
                {"type": "tool_use", "id": "t3", "name": "bash", "input": {"cmd": "ls -a"}},
            ]}),
            json!({"role": "user", "content": [
                {"type": "tool_result", "tool_use_id": "t3", "content": long},
            ]}),
        ],
        system: None,
        tools: None,
    };
    // The object result has no text, so it is not tiny and is cleared; the tiny "ok" is spared.
    let applied = clear_tool_uses::apply(&spec, &mut conversation, &words)
        .unwrap()
        .unwrap();
    assert_eq!(applied["cleared_tool_uses"], 2);
    let messages = &conversation.messages;
    assert_eq!(messages[2]["content"][0]["content"], CLEARED_PLACEHOLDER);
    assert_eq!(messages[4]["content"][0]["content"], "ok");
    assert_eq!(messages[6]["content"][0]["content"], CLEARED_PLACEHOLDER);
    assert_eq!(messages[8]["content"][0]["content"], long);
}

#[test]
fn clear_tool_uses_with_nothing_it_may_clear_changes_nothing() {
    let cases = [
        (json!({"type": "clear_tool_uses_20250919"}), 2),
        (
            json!({
                "type": "clear_tool_uses_20250919",
                "trigger": {"type": "tool_uses"},
                "keep": {"type": "tool_uses", "value": 0},
            }),
            3,
        ),
        (
            json!({
                "type": "clear_tool_uses_20250919",
                "trigger": {"type": "tool_uses", "value": 1},
                "keep": {"type": "tool_uses", "value": 0},
                "clear_at_least": {"type": "input_tokens", "value": 1_000_000},
            }),
            3,
        ),
    ];
    for (edit, results) in cases {
        let spec = clear_edit(edit.clone());
        let messages = tool_history(results);
        let mut conversation = Conversation {
            messages: messages.clone(),
            system: None,
            tools: None,
        };
        assert_eq!(
            clear_tool_uses::apply(&spec, &mut conversation, &words).unwrap(),
            None,
            "{edit}"
        );
        assert_eq!(conversation.messages, messages, "{edit}");
    }
}

#[test]
fn the_token_count_reads_only_the_counted_blocks_and_the_tools() {
    let messages = [
        json!({"role": "user", "content": "plain question"}),
        json!({"role": "assistant", "content": [
            {"type": "text", "text": "let me look"},
            {"type": "compaction", "content": "earlier gist"},
        ]}),
        json!({"role": "user", "content": [
            {"type": "tool_result", "tool_use_id": "t0", "content": [
                {"type": "text", "text": "found"},
                {"type": "container_upload", "file_id": "file_1"},
            ]},
        ]}),
    ];
    let tools = json!([{"name": "bash"}]);
    let counted = Value::Array(vec![
        messages[0].clone(),
        json!({"role": "assistant", "content": [{"type": "text", "text": "let me look"}]}),
        json!({"role": "user", "content": [
            {"type": "tool_result", "tool_use_id": "t0", "content": [{"type": "text", "text": "found"}]},
        ]}),
    ]);
    assert_eq!(
        countable_text(&messages, Some(&tools)),
        format!("{counted}{tools}")
    );
}

#[test]
fn the_system_text_joins_its_non_empty_text_blocks() {
    let blocks = json!([
        {"type": "text", "text": "be brief"},
        {"type": "image", "source": {"type": "url", "url": "https://example.com/a.png"}},
        {"type": "text", "text": ""},
        {"type": "text", "text": "cite files"},
    ]);
    let cases = [
        (None, ""),
        (Some(json!("be brief")), "be brief"),
        (Some(blocks), "be brief\ncite files"),
        (Some(json!(5)), ""),
    ];
    for (system, text) in cases {
        assert_eq!(system_text(system.as_ref()), text, "{system:?}");
    }
}

#[test]
fn an_empty_applied_is_empty_and_a_non_object_response_is_left_alone() {
    assert!(Applied::default().is_empty());
    assert!(!applied().is_empty());
    let mut not_object = json!(["hi"]);
    applied().decorate_response(&mut not_object);
    assert_eq!(not_object, json!(["hi"]));
}

#[test]
fn a_message_delta_that_does_not_finish_the_message_is_left_alone() {
    let mut decorator = StreamDecorator::new(applied());
    let mut delta = json!({"type": "message_delta", "delta": {"stop_reason": null}, "usage": {"output_tokens": 1}});
    let unchanged = delta.clone();
    assert_eq!(decorator.rewrite(&mut delta), Rewrite::default());
    assert_eq!(delta, unchanged);
}

fn compact_spec(edit: Value) -> CompactSpec {
    match edits_of(&json!({"edits": [edit]})).unwrap().remove(0) {
        Edit::Compact(spec) => spec,
        other => panic!("a compact edit was asked for, got {other:?}"),
    }
}

#[test]
fn a_compact_edit_falls_back_to_the_default_trigger_with_a_warning() {
    let cases = [
        (
            json!({
                "type": "compact_20260112",
                "trigger": {"type": "tool_uses", "value": 60000},
                "pause_after_compaction": true,
                "instructions": "Keep the file names.",
            }),
            CompactSpec {
                trigger: 60000,
                instructions: Some("Keep the file names.".to_owned()),
                warnings: vec![
                    "unsupported_trigger_type_tool_uses_using_input_tokens".to_owned(),
                    "pause_after_compaction_ignored".to_owned(),
                ],
            },
        ),
        (
            json!({
                "type": "compact_20260112",
                "trigger": {"type": "input_tokens", "value": null},
                "instructions": "   ",
            }),
            CompactSpec {
                trigger: compact::DEFAULT_TRIGGER_TOKENS,
                instructions: None,
                warnings: Vec::new(),
            },
        ),
        (
            json!({"type": "compact_20260112", "trigger": {"value": "lots"}}),
            CompactSpec {
                trigger: compact::DEFAULT_TRIGGER_TOKENS,
                instructions: None,
                warnings: vec!["trigger_value_not_int_using_default".to_owned()],
            },
        ),
        (
            json!({"type": "compact_20260112", "trigger": 70000}),
            CompactSpec {
                trigger: compact::DEFAULT_TRIGGER_TOKENS,
                instructions: None,
                warnings: vec!["trigger_not_a_dict_using_default".to_owned()],
            },
        ),
    ];
    for (edit, expected) in cases {
        assert_eq!(compact_spec(edit.clone()), expected, "{edit}");
    }
}

#[test]
fn pause_after_compaction_is_ignored_with_a_warning_only_when_truthy() {
    let cases = [
        (json!(null), false),
        (json!(false), false),
        (json!(true), true),
        (json!(0), false),
        (json!(2.5), true),
        (json!(""), false),
        (json!("yes"), true),
        (json!([]), false),
        (json!([1]), true),
        (json!({}), false),
        (json!({"after": 1}), true),
    ];
    for (flag, ignored) in cases {
        let spec =
            compact_spec(json!({"type": "compact_20260112", "pause_after_compaction": flag}));
        assert_eq!(
            spec.warnings
                .iter()
                .any(|warning| warning == "pause_after_compaction_ignored"),
            ignored,
            "{flag}"
        );
    }
}

fn compacted_history(summary: &str) -> Vec<Value> {
    vec![
        json!({"role": "user", "content": "refactor the parser"}),
        json!({"role": "assistant", "content": [
            {"type": "text", "text": "done with step one"},
            {"type": "compaction", "content": summary},
            {"type": "text", "text": "continuing"},
        ]}),
        json!({"role": "user", "content": "now the tests"}),
    ]
}

#[test]
fn the_history_from_the_latest_compaction_block_keeps_that_turn_from_the_block_on() {
    let messages = compacted_history("the parser was split");
    let (sliced, block) = compact::slice_around_compaction(&messages);
    assert_eq!(
        block,
        Some(json!({"type": "compaction", "content": "the parser was split"}))
    );
    assert_eq!(
        sliced,
        vec![
            json!({"role": "assistant", "content": [
                {"type": "compaction", "content": "the parser was split"},
                {"type": "text", "text": "continuing"},
            ]}),
            messages[2].clone(),
        ]
    );
    assert_eq!(
        compact::strip_compaction_blocks(&sliced),
        vec![
            json!({"role": "assistant", "content": [{"type": "text", "text": "continuing"}]}),
            messages[2].clone(),
        ]
    );
    assert_eq!(
        compact::slice_around_compaction(&messages[..1]),
        (messages[..1].to_vec(), None)
    );
}

#[test]
fn the_history_after_a_client_compaction_carries_its_summary_in_the_system() {
    let tail = vec![
        json!({"role": "assistant", "content": [{"type": "text", "text": "continuing"}]}),
        json!({"role": "user", "content": "now the tests"}),
    ];
    let blocks = json!([
        {"type": "text", "text": "be brief"},
        {"type": "text", "text": "cite files"},
    ]);
    let summary = format!("{SUMMARY_SYSTEM_PREFIX}the parser was split");
    let messages = compacted_history("the parser was split");
    assert_eq!(
        compact::history_after_client_compaction(&messages, Some(&blocks)),
        (
            tail.clone(),
            Some(json!(format!("{summary}\n\nbe brief\ncite files")))
        )
    );
    assert_eq!(
        compact::history_after_client_compaction(&messages, None),
        (tail.clone(), Some(json!(summary)))
    );
    let empty = compacted_history("");
    assert_eq!(
        compact::history_after_client_compaction(&empty, Some(&blocks)),
        (tail, Some(blocks.clone()))
    );
    assert_eq!(
        compact::history_after_client_compaction(&messages[..1], Some(&blocks)),
        (messages[..1].to_vec(), Some(blocks))
    );
}

#[test]
fn the_summary_goes_in_front_of_every_shape_of_system() {
    let prefix = format!("{SUMMARY_SYSTEM_PREFIX}gist");
    let image =
        json!({"type": "image", "source": {"type": "url", "url": "https://example.com/a.png"}});
    let cases = [
        (None, json!(prefix)),
        (Some(json!("")), json!(prefix)),
        (
            Some(json!("be brief")),
            json!(format!("{prefix}\n\nbe brief")),
        ),
        (
            Some(
                json!([image, {"type": "text", "text": "be brief", "cache_control": {"type": "ephemeral"}}]),
            ),
            json!([image, {"type": "text", "text": format!("{prefix}\n\nbe brief"), "cache_control": {"type": "ephemeral"}}]),
        ),
        (
            Some(json!([image])),
            json!([{"type": "text", "text": prefix}, image]),
        ),
        (Some(json!(5)), json!(prefix)),
    ];
    for (system, expected) in cases {
        assert_eq!(
            compact::augment_system(system.as_ref(), "gist"),
            expected,
            "{system:?}"
        );
    }
}

#[test]
fn a_compact_edit_that_cannot_count_the_request_is_refused() {
    let mut conversation = Conversation {
        messages: vec![json!({"role": "user", "content": "what next"})],
        system: None,
        tools: None,
    };
    assert_eq!(
        compact::plan(&compact_edit(50_000), &mut conversation, &uncountable),
        Err(EditError::Uncountable)
    );
}

#[test]
fn a_history_left_with_only_a_compaction_block_asks_the_model_to_continue() {
    let spec = compact_spec(json!({"type": "compact_20260112", "trigger": 70000}));
    let mut conversation = Conversation {
        messages: vec![
            json!({"role": "user", "content": "refactor the parser"}),
            json!({"role": "assistant", "content": [{"type": "compaction", "content": "the parser was split"}]}),
        ],
        system: Some(json!("be brief")),
        tools: None,
    };
    assert_eq!(
        compact::plan(&spec, &mut conversation, &words).unwrap(),
        CompactPlan::Done(Some(json!({
            "type": "compact_20260112",
            "warnings": ["trigger_not_a_dict_using_default"],
        })))
    );
    assert_eq!(
        conversation.messages,
        vec![
            json!({"role": "user", "content": "Please continue based on the conversation summary above."})
        ]
    );
    assert_eq!(
        conversation.system,
        Some(json!(format!(
            "{SUMMARY_SYSTEM_PREFIX}the parser was split\n\nbe brief"
        )))
    );
}

#[test]
fn a_summary_with_tools_declared_forbids_tool_calls_and_keeps_the_last_question() {
    let spec = compact_spec(json!({
        "type": "compact_20260112",
        "trigger": {"type": "input_tokens", "value": 50000},
        "pause_after_compaction": true,
    }));
    let filler = "word ".repeat(60_000);
    let result = json!({"type": "tool_result", "tool_use_id": "t0", "content": "test result: ok. 12 passed"});
    let mut conversation = Conversation {
        messages: vec![
            json!({"role": "user", "content": filler}),
            json!({"role": "assistant", "content": [
                {"type": "tool_use", "id": "t0", "name": "bash", "input": {"cmd": "cargo test --release"}},
            ]}),
            json!({"role": "user", "content": [result]}),
        ],
        system: Some(json!("be brief")),
        tools: Some(json!([
            {"name": "bash", "description": "Run a shell command", "input_schema": {"type": "object"}},
        ])),
    };
    let CompactPlan::Summarize(ask) = compact::plan(&spec, &mut conversation, &words).unwrap()
    else {
        panic!("over the trigger a summary is asked for");
    };
    assert_eq!(ask.system, Some(json!("be brief")));
    assert_eq!(ask.messages[..2], conversation.messages[..2]);
    assert_eq!(
        ask.messages[2]["content"],
        json!([result, {"type": "text", "text": format!("{DEFAULT_INSTRUCTIONS}{NO_TOOL_CALLS_SUFFIX}")}])
    );
    let gist = Compaction {
        summary: "the gist".to_owned(),
        input_tokens: 11,
        output_tokens: 4,
    };
    let (edit, compaction) = compact::finish(ask, &mut conversation, gist.clone());
    assert_eq!(
        edit,
        json!({
            "type": "compact_20260112",
            "summary_input_tokens": 11,
            "summary_output_tokens": 4,
            "warnings": ["pause_after_compaction_ignored"],
        })
    );
    assert_eq!(compaction, gist);
    assert_eq!(
        conversation.messages,
        vec![json!({"role": "user", "content": filler})]
    );
    assert_eq!(
        conversation.system,
        Some(json!(format!(
            "{SUMMARY_SYSTEM_PREFIX}the gist\n\nbe brief"
        )))
    );
}

#[test]
fn a_summary_with_custom_instructions_keeps_only_the_question_of_the_last_user_turn() {
    let spec = compact_spec(json!({
        "type": "compact_20260112",
        "trigger": {"value": 50000},
        "instructions": "Keep the file names.",
    }));
    let result = json!({"type": "tool_result", "tool_use_id": "t0", "content": "ok"});
    let question = json!({"type": "text", "text": "why did it fail"});
    let mut conversation = Conversation {
        messages: vec![
            json!({"role": "user", "content": "word ".repeat(60_000)}),
            json!({"role": "assistant", "content": [
                {"type": "tool_use", "id": "t0", "name": "bash", "input": {"cmd": "make"}},
            ]}),
            json!({"role": "user", "content": [result, question]}),
        ],
        system: None,
        tools: None,
    };
    let CompactPlan::Summarize(ask) = compact::plan(&spec, &mut conversation, &words).unwrap()
    else {
        panic!("over the trigger a summary is asked for");
    };
    assert_eq!(ask.system, None);
    assert_eq!(
        ask.messages[2]["content"],
        json!([result, question, {"type": "text", "text": "Keep the file names."}])
    );
    let (edit, _) = compact::finish(
        ask,
        &mut conversation,
        Compaction {
            summary: "the gist".to_owned(),
            input_tokens: 5,
            output_tokens: 2,
        },
    );
    assert_eq!(
        edit,
        json!({"type": "compact_20260112", "summary_input_tokens": 5, "summary_output_tokens": 2})
    );
    assert_eq!(
        conversation.messages,
        vec![json!({"role": "user", "content": [question]})]
    );
    assert_eq!(
        conversation.system,
        Some(json!(format!("{SUMMARY_SYSTEM_PREFIX}the gist")))
    );
}

#[test]
fn the_summary_instructions_close_the_history_as_a_user_turn() {
    let filler = json!({"role": "user", "content": "word ".repeat(60_000)});
    let instructions = json!([{"type": "text", "text": DEFAULT_INSTRUCTIONS}]);
    let cases = [
        (
            vec![
                filler.clone(),
                json!({"role": "assistant", "content": "ok"}),
                json!({"role": "user", "content": ""}),
            ],
            json!({"role": "user", "content": instructions}),
        ),
        (
            vec![filler, json!({"role": "assistant", "content": "on it"})],
            json!({"role": "user", "content": instructions}),
        ),
    ];
    for (messages, last) in cases {
        let mut conversation = Conversation {
            messages,
            system: None,
            tools: Some(json!([])),
        };
        let CompactPlan::Summarize(ask) =
            compact::plan(&compact_edit(50_000), &mut conversation, &words).unwrap()
        else {
            panic!("over the trigger a summary is asked for");
        };
        assert_eq!(ask.messages.len(), 3);
        assert_eq!(ask.messages[2], last);
    }
}

#[test]
fn the_transcript_renders_each_block_kind_on_its_own_line() {
    let long_input = json!({"content": "a".repeat(3000)});
    let long_result = "b".repeat(600);
    let messages = [
        json!({"role": "system", "content": "not a turn"}),
        json!({"role": "user", "content": [{"type": "text", "text": "deploy it"}]}),
        json!({"role": "assistant", "content": [
            {"type": "text", "text": "running"},
            {"type": "thinking", "thinking": "plan the deploy"},
            {"type": "tool_use", "id": "t0", "name": "bash", "input": {"cmd": "make deploy"}},
            {"type": "tool_use", "id": "t1", "name": "write", "input": long_input.clone()},
            {"type": "tool_use", "id": "t2"},
        ]}),
        json!({"role": "user", "content": [
            {"type": "tool_result", "tool_use_id": "t0", "content": [
                {"type": "text", "text": "deployed"},
                {"type": "text", "text": " to staging"},
            ]},
            {"type": "tool_result", "tool_use_id": "t1", "content": long_result.clone()},
            {"no_type": true},
        ]}),
        json!({"role": "assistant", "content": [{"type": "compaction", "content": "earlier summary"}]}),
        json!({"role": "user", "content": 7}),
    ];
    let clipped_input: String = long_input.to_string().chars().take(2000).collect();
    let clipped_result: String = long_result.chars().take(500).collect();
    let expected = [
        json!({"user": "deploy it"}),
        json!({"assistant": "running"}),
        json!({"assistant_tool_call": {"name": "bash", "input": {"cmd": "make deploy"}}}),
        json!({"assistant_tool_call": {"name": "write", "input": format!("{clipped_input} [truncated]")}}),
        json!({"assistant_tool_call": {"name": null, "input": null}}),
        json!({"tool_result": "deployed to staging"}),
        json!({"tool_result": format!("{clipped_result} [truncated]")}),
        json!({"conversation_summary": "earlier summary"}),
    ]
    .iter()
    .map(Value::to_string)
    .collect::<Vec<_>>()
    .join("\n");
    assert_eq!(render_transcript(&messages), expected);
}

#[test]
fn the_text_of_a_content_value_joins_the_text_of_its_parts() {
    let cases = [
        (None, ""),
        (Some(json!("plain")), "plain"),
        (
            Some(json!([{"type": "text", "text": "a"}, {"type": "image"}, {"text": "b"}])),
            "ab",
        ),
        (Some(json!(3)), ""),
    ];
    for (content, text) in cases {
        assert_eq!(content_text(content.as_ref()), text, "{content:?}");
    }
}

#[test]
fn the_classifier_is_shown_only_the_complete_tool_uses() {
    let response = json!({
        "stop_reason": "max_tokens",
        "content": [
            {"type": "tool_use", "id": 7, "input": {"path": "README.md"}},
            {"type": "tool_use", "id": "toolu_b", "name": "bash"},
            {"type": "tool_use", "id": "toolu_c", "name": "bash", "input": {"cmd": "rm -rf"}},
        ],
    });
    let pending = pending_of_response(&response);
    assert_eq!(
        pending,
        vec![
            PendingToolUse::Review {
                id: "7".to_owned(),
                name: String::new(),
                input: json!({"path": "README.md"}),
            },
            PendingToolUse::Review {
                id: "toolu_b".to_owned(),
                name: "bash".to_owned(),
                input: Value::Null,
            },
            PendingToolUse::Truncated {
                id: "toolu_c".to_owned(),
            },
        ]
    );
    assert!(needs_classifier(&pending));
    assert!(!needs_classifier(&pending[2..]));
    let shown = Value::Array(vec![
        json!({"id": "7", "name": "", "input": {"path": "README.md"}}),
        json!({"id": "toolu_b", "name": "bash", "input": null}),
    ]);
    assert_eq!(
        classifier_user_content("{}", "line", &pending),
        format!(
            "Agent environment:\n{{}}\n\nConversation so far, one JSON line per turn:\nline\n\nTool calls to classify:\n{shown}"
        )
    );
}

#[test]
fn a_verdict_with_a_malformed_explanation_is_unavailable() {
    assert_eq!(parse_verdicts("} no verdict {"), None);
    let answer = json!({"verdicts": {"a": {"flagged": true, "explanation": 5}}}).to_string();
    let results = safeguard_results(&[review("a")], &ClassifierOutcome::Answered(answer));
    assert_eq!(
        tool_uses(&results)["a"],
        json!({"type": "unavailable", "reason": "error"})
    );
}

#[test]
fn a_streamed_tool_use_without_input_deltas_keeps_its_start_input() {
    let mut uses = StreamedToolUses::default();
    for event in [
        json!({"type": "message_start", "message": {"id": "msg_1"}}),
        json!({"type": "content_block_start", "index": 0}),
        json!({"type": "content_block_start", "index": 1, "content_block": {"type": "text", "text": ""}}),
        json!({"type": "content_block_delta", "index": 1}),
        json!({"type": "content_block_delta", "index": 1, "delta": {"type": "text_delta", "text": "reading"}}),
        json!({"type": "content_block_delta", "index": 5, "delta": {"type": "input_json_delta", "partial_json": "{}"}}),
        json!({"type": "content_block_start", "index": 2, "content_block": {"type": "tool_use", "id": "toolu_r", "name": "read", "input": {"path": "README.md"}}}),
        json!({"type": "content_block_stop", "index": 2}),
    ] {
        uses.observe(&event);
    }
    assert_eq!(
        uses.pending(false),
        vec![PendingToolUse::Review {
            id: "toolu_r".to_owned(),
            name: "read".to_owned(),
            input: json!({"path": "README.md"}),
        }]
    );
    assert_eq!(
        uses.pending(true),
        vec![PendingToolUse::Truncated {
            id: "toolu_r".to_owned(),
        }]
    );
}
