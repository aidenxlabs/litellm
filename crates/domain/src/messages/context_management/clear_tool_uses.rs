//! `clear_tool_uses_20250919` (design §8.18.11), as the reference selects: `keep` counts clearable
//! tool uses only; uses of `exclude_tools` are never cleared and never counted; a use whose result
//! is 1 to 46 bytes of text is neither, unless `clear_tool_inputs` covers its tool. Clearing goes
//! oldest first, in batches that free at least `clear_at_least` tokens, and leaves an incomplete last
//! batch. The latest completed tool result is never cleared.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Map, Value, json};

use super::compact::history_after_client_compaction;
use super::{
    CLEAR_TOOL_USES, Conversation, Count, EditError, countable_text, counted, field_error,
    object_field, set_member, system_text,
};

pub const DEFAULT_INPUT_TOKENS_TRIGGER: u64 = 100_000;
pub const DEFAULT_KEEP_TOOL_USES: u64 = 3;
pub const CLEARED_PLACEHOLDER: &str = "[Cleared by context management]";
/// Text results of 1 to this many bytes are never cleared or counted toward `keep`.
const TINY_RESULT_BYTES: usize = 46;

/// When the edit runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trigger {
    InputTokens(u64),
    /// `tool_uses` without an integer value never fires.
    ToolUses(Option<u64>),
}

/// Whose inputs are cleared with their results.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InputTools {
    All,
    Named(BTreeSet<String>),
}

impl InputTools {
    fn covers(&self, name: Option<&str>) -> bool {
        match self {
            InputTools::All => true,
            InputTools::Named(names) => name.is_some_and(|name| names.contains(name)),
        }
    }

    fn any(&self) -> bool {
        match self {
            InputTools::All => true,
            InputTools::Named(names) => !names.is_empty(),
        }
    }
}

/// A checked `clear_tool_uses_20250919` edit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClearSpec {
    pub trigger: Trigger,
    pub keep: u64,
    pub clear_at_least: u64,
    pub exclude_tools: BTreeSet<String>,
    pub input_tools: InputTools,
}

fn string_list(value: &Value) -> Option<BTreeSet<String>> {
    value
        .as_array()?
        .iter()
        .map(|item| item.as_str().map(str::to_owned))
        .collect()
}

/// The edit at `edits[index]` with the reference's 400 for its first malformed field.
pub fn check(edit: &Map<String, Value>, index: usize) -> Result<ClearSpec, EditError> {
    let at = |field| (index, CLEAR_TOOL_USES, field);
    let bad = |field, message| field_error(index, CLEAR_TOOL_USES, field, message);
    let trigger = object_field(edit, at("trigger"))?;
    let keep = object_field(edit, at("keep"))?;
    let clear_at_least = match object_field(edit, at("clear_at_least"))? {
        None => 0,
        Some(object) => {
            if object.get("type").and_then(Value::as_str) != Some("input_tokens") {
                return Err(bad("clear_at_least.type", "Input should be 'input_tokens'"));
            }
            object
                .get("value")
                .and_then(Value::as_u64)
                .ok_or_else(|| bad("clear_at_least.value", "Input should be a valid integer"))?
        }
    };
    let exclude_tools = match edit.get("exclude_tools") {
        None | Some(Value::Null) => BTreeSet::new(),
        Some(value) => string_list(value)
            .ok_or_else(|| bad("exclude_tools", "Input should be a valid array"))?,
    };
    let input_tools = match edit.get("clear_tool_inputs") {
        None | Some(Value::Null) | Some(Value::Bool(false)) => InputTools::Named(BTreeSet::new()),
        Some(Value::Bool(true)) => InputTools::All,
        Some(value) => InputTools::Named(string_list(value).ok_or_else(|| {
            bad(
                "clear_tool_inputs",
                "Input should be a valid boolean or array",
            )
        })?),
    };
    Ok(ClearSpec {
        trigger: trigger_of(trigger),
        keep: keep_of(keep),
        clear_at_least,
        exclude_tools,
        input_tools,
    })
}

fn trigger_of(trigger: Option<&Map<String, Value>>) -> Trigger {
    let kind = trigger
        .and_then(|t| t.get("type"))
        .and_then(Value::as_str)
        .unwrap_or("input_tokens");
    let value = trigger.and_then(|t| t.get("value")).and_then(Value::as_u64);
    if kind == "tool_uses" {
        Trigger::ToolUses(value)
    } else {
        Trigger::InputTokens(value.unwrap_or(DEFAULT_INPUT_TOKENS_TRIGGER))
    }
}

fn keep_of(keep: Option<&Map<String, Value>>) -> u64 {
    let Some(keep) = keep else {
        return DEFAULT_KEEP_TOOL_USES;
    };
    if keep
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("tool_uses")
        != "tool_uses"
    {
        return DEFAULT_KEEP_TOOL_USES;
    }
    keep.get("value")
        .and_then(Value::as_u64)
        .unwrap_or(DEFAULT_KEEP_TOOL_USES)
}

fn blocks_of(messages: &[Value]) -> Vec<&Value> {
    messages
        .iter()
        .filter_map(|message| message.get("content").and_then(Value::as_array))
        .flatten()
        .collect()
}

fn is_type(block: &Value, kind: &str) -> bool {
    block.get("type").and_then(Value::as_str) == Some(kind)
}

/// The UTF-8 size of a text-only result, `None` when it holds anything but text.
fn text_bytes(content: Option<&Value>) -> Option<usize> {
    match content {
        Some(Value::String(text)) => Some(text.len()),
        Some(Value::Array(parts)) => parts.iter().try_fold(0usize, |sum, part| {
            let text = part
                .get("text")
                .and_then(Value::as_str)
                .filter(|_| is_type(part, "text"))?;
            Some(sum + text.len())
        }),
        _ => Some(0),
    }
}

fn is_tiny(result: &Value) -> bool {
    text_bytes(result.get("content")).is_some_and(|size| (1..=TINY_RESULT_BYTES).contains(&size))
}

fn cleared_result(block: &Value) -> Value {
    let mut cleared = block.clone();
    let placeholder = match block.get("content") {
        Some(Value::Array(_)) => json!([{"type": "text", "text": CLEARED_PLACEHOLDER}]),
        _ => Value::String(CLEARED_PLACEHOLDER.to_owned()),
    };
    set_member(&mut cleared, "content", placeholder);
    cleared
}

fn without_input(block: &Value) -> Value {
    let mut cleared = block.clone();
    set_member(&mut cleared, "input", json!({}));
    cleared
}

/// Tokens that clearing one use frees: its result, and its input when that is cleared too.
fn freed(
    count: Count<'_>,
    result: &Value,
    use_: &Value,
    clears_input: bool,
) -> Result<u64, EditError> {
    let (before, after) = if clears_input {
        (
            vec![result.clone(), use_.clone()],
            vec![cleared_result(result), without_input(use_)],
        )
    } else {
        (vec![result.clone()], vec![cleared_result(result)])
    };
    let tokens = |blocks: Vec<Value>| {
        counted(
            count,
            &countable_text(&[json!({"role": "user", "content": blocks})], None),
        )
    };
    Ok(tokens(before)?.saturating_sub(tokens(after)?))
}

/// Oldest first, a batch closes once it holds `clear_at_least` tokens; the incomplete last batch is
/// left.
fn in_batches(
    candidates: &[String],
    tokens: &BTreeMap<String, u64>,
    clear_at_least: u64,
) -> Vec<String> {
    let mut end = 0usize;
    let mut batch = 0u64;
    for (index, id) in candidates.iter().enumerate() {
        batch = batch.saturating_add(tokens.get(id).copied().unwrap_or(0));
        if batch >= clear_at_least {
            end = index + 1;
            batch = 0;
        }
    }
    candidates.get(..end).unwrap_or_default().to_vec()
}

fn last_completed(messages: &[Value]) -> Option<String> {
    blocks_of(messages)
        .into_iter()
        .filter(|block| is_type(block, "tool_result"))
        .filter_map(|block| block.get("tool_use_id").and_then(Value::as_str))
        .next_back()
        .map(str::to_owned)
}

/// Runs the edit on `conversation`; the applied edit when it cleared anything.
pub fn apply(
    spec: &ClearSpec,
    conversation: &mut Conversation,
    count: Count<'_>,
) -> Result<Option<Value>, EditError> {
    let (kept, counted_system) =
        history_after_client_compaction(&conversation.messages, conversation.system.as_ref());
    let tools = conversation.tools.as_ref();
    let blocks = blocks_of(&kept);
    let results: BTreeMap<String, &Value> = blocks
        .iter()
        .filter(|block| is_type(block, "tool_result"))
        .filter_map(|block| Some((block.get("tool_use_id")?.as_str()?.to_owned(), *block)))
        .collect();
    let uses: Vec<(String, Option<String>, &Value)> = blocks
        .iter()
        .filter(|block| is_type(block, "tool_use"))
        .filter_map(|block| {
            let id = block.get("id")?.as_str()?.to_owned();
            let name = block.get("name").and_then(Value::as_str).map(str::to_owned);
            Some((id, name, *block))
        })
        .collect();
    let clearable: Vec<&(String, Option<String>, &Value)> = uses
        .iter()
        .filter(|(id, name, _)| {
            let excluded = name
                .as_ref()
                .is_some_and(|name| spec.exclude_tools.contains(name));
            let tiny = results.get(id).is_some_and(|result| is_tiny(result));
            !excluded && (!tiny || spec.input_tools.covers(name.as_deref()))
        })
        .collect();
    let clearable_count = u64::try_from(clearable.len()).unwrap_or(u64::MAX);
    if clearable_count <= spec.keep {
        return Ok(None);
    }
    let mut counted_tokens = None;
    let met = match spec.trigger {
        Trigger::ToolUses(threshold) => {
            threshold.is_some_and(|threshold| clearable_count > threshold)
        }
        Trigger::InputTokens(threshold) => {
            let tokens = counted(count, &countable_text(&kept, tools))?;
            counted_tokens = Some(tokens);
            tokens > threshold
                || tokens.saturating_add(counted(count, &system_text(counted_system.as_ref()))?)
                    > threshold
        }
    };
    if !met {
        return Ok(None);
    }
    let last = last_completed(&kept);
    let keep_from = clearable.len()
        - usize::try_from(spec.keep)
            .unwrap_or(usize::MAX)
            .min(clearable.len());
    let candidates: Vec<&(String, Option<String>, &Value)> = clearable
        .get(..keep_from)
        .unwrap_or_default()
        .iter()
        .copied()
        .filter(|(id, _, _)| results.contains_key(id) && Some(id) != last.as_ref())
        .collect();
    let candidate_ids: Vec<String> = candidates.iter().map(|(id, _, _)| id.clone()).collect();
    let to_clear: BTreeSet<String> = if spec.clear_at_least > 0 {
        let mut tokens = BTreeMap::new();
        let missing = Value::Null;
        for (id, name, use_) in &candidates {
            let result = results.get(id).copied().unwrap_or(&missing);
            let clears_input = spec.input_tools.covers(name.as_deref());
            tokens.insert(id.clone(), freed(count, result, use_, clears_input)?);
        }
        in_batches(&candidate_ids, &tokens, spec.clear_at_least)
            .into_iter()
            .collect()
    } else {
        candidate_ids.into_iter().collect()
    };
    let cleared = clear_results(&mut conversation.messages, &to_clear);
    if cleared == 0 {
        return Ok(None);
    }
    if spec.input_tools.any() {
        clear_inputs(&mut conversation.messages, &to_clear, &spec.input_tools);
    }
    let before = match counted_tokens {
        Some(tokens) => tokens,
        None => counted(count, &countable_text(&kept, tools))?,
    };
    let (kept_after, _) =
        history_after_client_compaction(&conversation.messages, conversation.system.as_ref());
    let after = counted(count, &countable_text(&kept_after, tools))?;
    Ok(Some(json!({
        "type": CLEAR_TOOL_USES,
        "cleared_tool_uses": cleared,
        "cleared_input_tokens": before.saturating_sub(after),
    })))
}

fn blocks_mut(messages: &mut [Value]) -> impl Iterator<Item = &mut Value> {
    messages
        .iter_mut()
        .filter_map(|message| message.get_mut("content").and_then(Value::as_array_mut))
        .flatten()
}

fn clear_results(messages: &mut [Value], ids: &BTreeSet<String>) -> usize {
    let mut cleared = 0;
    for block in blocks_mut(messages) {
        let hit = is_type(block, "tool_result")
            && block
                .get("tool_use_id")
                .and_then(Value::as_str)
                .is_some_and(|id| ids.contains(id));
        if hit {
            *block = cleared_result(block);
            cleared += 1;
        }
    }
    cleared
}

fn clear_inputs(messages: &mut [Value], ids: &BTreeSet<String>, tools: &InputTools) {
    for block in blocks_mut(messages) {
        let hit = is_type(block, "tool_use")
            && block
                .get("id")
                .and_then(Value::as_str)
                .is_some_and(|id| ids.contains(id))
            && tools.covers(block.get("name").and_then(Value::as_str));
        if hit {
            *block = without_input(block);
        }
    }
}
