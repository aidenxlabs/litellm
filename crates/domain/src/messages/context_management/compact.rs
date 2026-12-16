//! `compact_20260112` (design §8.18.11): the history before the latest client compaction block is
//! dropped and its summary moves into the system prompt; when the rest is still over the trigger,
//! one summary sub-call (the application's) writes a new summary, which replaces the history but
//! the latest user question. Unlike the reference, a summary that cannot be had refuses the
//! request (fail closed); the request is never sent on unedited.

use std::time::Duration;

use serde_json::{Map, Value, json};

use super::{
    COMPACT, Compaction, Conversation, Count, EditError, countable_text, counted, set_member,
    system_text,
};

pub const DEFAULT_TRIGGER_TOKENS: u64 = 150_000;
pub const MIN_TRIGGER_TOKENS: u64 = 50_000;
/// How long the summary sub-call may take (never longer than the request has left).
pub const SUMMARY_TIMEOUT: Duration = Duration::from_secs(60);
pub const SUMMARY_SYSTEM_PREFIX: &str = "Previous conversation summary: ";
pub const DEFAULT_INSTRUCTIONS: &str = "You have written a partial transcript for the initial task above. Please write a summary of the transcript. The purpose of this summary is to provide continuity so you can continue to make progress towards solving the task in a future context, where the raw history above may not be accessible and will be replaced with this summary. Write down anything that would be helpful, including the state, next steps, learnings etc. You must wrap your summary in a <summary></summary> block.";
pub const NO_TOOL_CALLS_SUFFIX: &str =
    " Do not call any tools while writing this summary; respond with text only.";
const CONTINUE_PROMPT: &str = "Please continue based on the conversation summary above.";

/// A checked `compact_20260112` edit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompactSpec {
    pub trigger: u64,
    pub instructions: Option<String>,
    pub warnings: Vec<String>,
}

/// The edit at `edits[index]`: a trigger below the minimum is refused; an unsupported trigger
/// type or value falls back to the default with a warning, as the reference does.
pub fn check(edit: &Map<String, Value>, index: usize) -> Result<CompactSpec, EditError> {
    let mut warnings = Vec::new();
    let trigger = match edit.get("trigger") {
        None | Some(Value::Null) => DEFAULT_TRIGGER_TOKENS,
        Some(Value::Object(trigger)) => {
            let kind = trigger
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("input_tokens");
            if kind != "input_tokens" {
                warnings.push(format!(
                    "unsupported_trigger_type_{kind}_using_input_tokens"
                ));
            }
            match trigger.get("value") {
                None | Some(Value::Null) => DEFAULT_TRIGGER_TOKENS,
                Some(value) => match value.as_i64() {
                    Some(value)
                        if value < i64::try_from(MIN_TRIGGER_TOKENS).unwrap_or(i64::MAX) =>
                    {
                        return Err(EditError::Invalid(format!(
                            "context_management.edits.{index}.{COMPACT}.trigger.value must be at least {MIN_TRIGGER_TOKENS} tokens"
                        )));
                    }
                    Some(value) => u64::try_from(value).unwrap_or(DEFAULT_TRIGGER_TOKENS),
                    None => {
                        warnings.push("trigger_value_not_int_using_default".to_owned());
                        DEFAULT_TRIGGER_TOKENS
                    }
                },
            }
        }
        Some(_) => {
            warnings.push("trigger_not_a_dict_using_default".to_owned());
            DEFAULT_TRIGGER_TOKENS
        }
    };
    if edit.get("pause_after_compaction").is_some_and(truthy) {
        warnings.push("pause_after_compaction_ignored".to_owned());
    }
    let instructions = edit
        .get("instructions")
        .and_then(Value::as_str)
        .filter(|text| !text.trim().is_empty())
        .map(str::to_owned);
    Ok(CompactSpec {
        trigger,
        instructions,
        warnings,
    })
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Null | Value::Bool(false) => false,
        Value::Number(n) => n.as_f64().is_some_and(|n| n != 0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
        Value::Bool(true) => true,
    }
}

fn is_compaction(block: &Value) -> bool {
    block.get("type").and_then(Value::as_str) == Some("compaction")
}

/// The history from the latest compaction block on (that turn keeps the block and what follows
/// it), and the block; the history as it is when there is none.
pub fn slice_around_compaction(messages: &[Value]) -> (Vec<Value>, Option<Value>) {
    let found = messages.iter().enumerate().rev().find_map(|(at, message)| {
        let blocks = message.get("content")?.as_array()?;
        blocks
            .iter()
            .rposition(is_compaction)
            .map(|block| (at, block))
    });
    let Some((at, block)) = found else {
        return (messages.to_vec(), None);
    };
    let (Some(found_turn), Some(rest)) = (messages.get(at), messages.get(at + 1..)) else {
        return (messages.to_vec(), None);
    };
    let blocks = found_turn
        .get("content")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let (Some(compaction), Some(from_block)) = (blocks.get(block), blocks.get(block..)) else {
        return (messages.to_vec(), None);
    };
    let mut turn = found_turn.clone();
    set_member(&mut turn, "content", Value::Array(from_block.to_vec()));
    let mut sliced = vec![turn];
    sliced.extend_from_slice(rest);
    (sliced, Some(compaction.clone()))
}

/// The history without compaction blocks; a turn left empty is dropped.
pub fn strip_compaction_blocks(messages: &[Value]) -> Vec<Value> {
    messages
        .iter()
        .filter_map(|message| match message.get("content") {
            Some(Value::Array(blocks)) => {
                let kept: Vec<Value> = blocks
                    .iter()
                    .filter(|b| !is_compaction(b))
                    .cloned()
                    .collect();
                if kept.is_empty() {
                    return None;
                }
                let mut message = message.clone();
                set_member(&mut message, "content", Value::Array(kept));
                Some(message)
            }
            _ => Some(message.clone()),
        })
        .collect()
}

/// `system` with `Previous conversation summary: <summary>` in front.
pub fn augment_system(system: Option<&Value>, summary: &str) -> Value {
    let prefix = format!("{SUMMARY_SYSTEM_PREFIX}{summary}\n\n");
    match system {
        None => Value::String(prefix.trim_end().to_owned()),
        Some(Value::String(text)) if text.is_empty() => Value::String(prefix.trim_end().to_owned()),
        Some(Value::String(text)) => Value::String(format!("{prefix}{text}")),
        Some(Value::Array(blocks)) => {
            let mut blocks = blocks.clone();
            match blocks
                .iter_mut()
                .find(|block| block.get("type").and_then(Value::as_str) == Some("text"))
            {
                Some(block) => {
                    let existing = block
                        .get("text")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    block["text"] = Value::String(format!("{prefix}{existing}"));
                }
                None => blocks.insert(0, json!({"type": "text", "text": prefix.trim_end()})),
            }
            Value::Array(blocks)
        }
        Some(_) => Value::String(prefix.trim_end().to_owned()),
    }
}

/// The history the API keeps after the latest compaction block, without it, and the system with
/// its summary.
pub fn history_after_client_compaction(
    messages: &[Value],
    system: Option<&Value>,
) -> (Vec<Value>, Option<Value>) {
    let (sliced, block) = slice_around_compaction(messages);
    let Some(block) = block else {
        return (messages.to_vec(), system.cloned());
    };
    let tail = strip_compaction_blocks(&sliced);
    match block
        .get("content")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        Some(summary) => {
            let text = system_text(system);
            let base = (!text.is_empty()).then_some(Value::String(text));
            (tail, Some(augment_system(base.as_ref(), summary)))
        }
        None => (tail, system.cloned()),
    }
}

/// The latest user turn that asks something (its tool results left out: their tool calls are
/// gone after a compaction), or a turn asking to continue when there is none.
fn last_user_question(messages: &[Value]) -> Vec<Value> {
    for message in messages.iter().rev() {
        if message.get("role").and_then(Value::as_str) != Some("user") {
            continue;
        }
        if let Some(Value::Array(blocks)) = message.get("content") {
            let asked: Vec<Value> = blocks
                .iter()
                .filter(|b| b.get("type").and_then(Value::as_str) != Some("tool_result"))
                .cloned()
                .collect();
            if asked.is_empty() {
                continue;
            }
            let mut message = message.clone();
            set_member(&mut message, "content", Value::Array(asked));
            return vec![message];
        }
        return vec![message.clone()];
    }
    vec![json!({"role": "user", "content": CONTINUE_PROMPT})]
}

/// What the edit needs of a summary sub-call.
#[derive(Debug, Clone, PartialEq)]
pub struct SummaryAsk {
    /// The system of the summary call (the caller's, with any earlier summary).
    pub system: Option<Value>,
    /// The history to summarise, with the instructions in its last user turn.
    pub messages: Vec<Value>,
    effective: Vec<Value>,
    original_system: Option<Value>,
    warnings: Vec<String>,
}

/// Whether the edit is done or needs a summary.
#[derive(Debug, Clone, PartialEq)]
pub enum CompactPlan {
    /// The conversation is updated; the applied edit to show, when there is one to show.
    Done(Option<Value>),
    Summarize(SummaryAsk),
}

fn applied(warnings: &[String]) -> Option<Value> {
    (!warnings.is_empty()).then(|| json!({"type": COMPACT, "warnings": warnings}))
}

/// Runs the edit up to the summary: the history before a client compaction block is dropped and
/// its summary moves into the system; under the trigger that is all.
pub fn plan(
    spec: &CompactSpec,
    conversation: &mut Conversation,
    count: Count<'_>,
) -> Result<CompactPlan, EditError> {
    let (effective, prior) = slice_around_compaction(&conversation.messages);
    let original_system = conversation.system.clone();
    let augmented = match prior
        .as_ref()
        .and_then(|block| block.get("content"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        Some(summary) => Some(augment_system(conversation.system.as_ref(), summary)),
        None => conversation.system.clone(),
    };
    let downstream = strip_compaction_blocks(&effective);
    let tokens = counted(
        count,
        &countable_text(&downstream, conversation.tools.as_ref()),
    )?
    .saturating_add(counted(count, &system_text(augmented.as_ref()))?);
    if tokens <= spec.trigger {
        conversation.messages = if downstream.is_empty() {
            last_user_question(&effective)
        } else {
            downstream
        };
        conversation.system = augmented;
        return Ok(CompactPlan::Done(applied(&spec.warnings)));
    }
    let prompt = match &spec.instructions {
        Some(custom) => custom.clone(),
        None if conversation
            .tools
            .as_ref()
            .is_some_and(|t| t.as_array().is_some_and(|a| !a.is_empty())) =>
        {
            format!("{DEFAULT_INSTRUCTIONS}{NO_TOOL_CALLS_SUFFIX}")
        }
        None => DEFAULT_INSTRUCTIONS.to_owned(),
    };
    Ok(CompactPlan::Summarize(SummaryAsk {
        system: augmented,
        messages: with_prompt(downstream, &prompt),
        effective,
        original_system,
        warnings: spec.warnings.clone(),
    }))
}

/// The history with the instructions appended to its last user turn, or as a new user turn.
fn with_prompt(mut messages: Vec<Value>, prompt: &str) -> Vec<Value> {
    let text = json!({"type": "text", "text": prompt});
    match messages.last_mut() {
        Some(last) if last.get("role").and_then(Value::as_str) == Some("user") => {
            last["content"] = match last.get("content") {
                Some(Value::String(existing)) if !existing.is_empty() => {
                    json!([{"type": "text", "text": existing}, text])
                }
                Some(Value::Array(blocks)) => {
                    let mut blocks = blocks.clone();
                    blocks.push(text);
                    Value::Array(blocks)
                }
                _ => json!([text]),
            };
        }
        _ => messages.push(json!({"role": "user", "content": [text]})),
    }
    messages
}

/// The text inside the first `<summary>…</summary>` of an answer (tags in any case), trimmed;
/// `None` when there is none or it is empty.
pub fn extract_summary(text: &str) -> Option<String> {
    let lower = text.to_ascii_lowercase();
    let open = lower.find("<summary>")?;
    let start = open + "<summary>".len();
    let end = start + lower[start..].find("</summary>")?;
    let summary = text[start..end].trim();
    (!summary.is_empty()).then(|| summary.to_owned())
}

/// The edit finished with `summary`: the history becomes the latest question and the system
/// the caller's with the summary in front. The applied edit and the compaction it produced.
pub fn finish(
    ask: SummaryAsk,
    conversation: &mut Conversation,
    compaction: Compaction,
) -> (Value, Compaction) {
    conversation.system = Some(augment_system(
        ask.original_system.as_ref(),
        &compaction.summary,
    ));
    conversation.messages = last_user_question(&ask.effective);
    let mut edit = json!({
        "type": COMPACT,
        "summary_input_tokens": compaction.input_tokens,
        "summary_output_tokens": compaction.output_tokens,
    });
    if !ask.warnings.is_empty() {
        set_member(&mut edit, "warnings", json!(ask.warnings));
    }
    (edit, compaction)
}
