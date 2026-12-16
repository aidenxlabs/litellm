//! The `context_management` polyfill of `/v1/messages` (design §8.18.11): the edits a client asks
//! for, run by the gateway when a deployment the request may reach does not run them itself.
//! Fail closed: an edit the gateway cannot run (an unknown type, a malformed field, a request it
//! cannot count) refuses the request; it is never skipped and the field is never forwarded
//! unread. Everything here is pure; the summary sub-call of `compact_20260112` is the application's.

pub mod clear_tool_uses;
pub mod compact;

use serde_json::{Map, Value, json};

pub const CLEAR_TOOL_USES: &str = "clear_tool_uses_20250919";
pub const COMPACT: &str = "compact_20260112";

/// The block types a token count reads, as the reference's counter does.
const COUNTED_BLOCK_TYPES: [&str; 11] = [
    "text",
    "image_url",
    "image",
    "document",
    "file",
    "tool_use",
    "tool_result",
    "thinking",
    "redacted_thinking",
    "tool_reference",
    "search_result",
];

/// Why the edits refuse the request.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum EditError {
    /// A client error (400): the message names the field.
    #[error("{0}")]
    Invalid(String),
    /// The gateway's tokenizer cannot count the request, so no threshold can be judged (400,
    /// never guessed).
    #[error("context_management needs the gateway tokenizer, which cannot count this request")]
    Uncountable,
}

/// Counts the tokens of a text with the gateway's tokenizer; `None` when it cannot.
pub type Count<'a> = &'a dyn Fn(&str) -> Option<u64>;

/// The parts of a request the edits read and rewrite.
#[derive(Debug, Clone, PartialEq)]
pub struct Conversation {
    pub messages: Vec<Value>,
    pub system: Option<Value>,
    pub tools: Option<Value>,
}

/// One requested edit, checked.
#[derive(Debug, Clone, PartialEq)]
pub enum Edit {
    ClearToolUses(clear_tool_uses::ClearSpec),
    Compact(compact::CompactSpec),
}

/// The edits of a `context_management` value, in order, every one checked before any runs (so a
/// malformed edit refuses the request before a summary is paid for). An unknown edit type is
/// refused, never skipped.
pub fn edits_of(spec: &Value) -> Result<Vec<Edit>, EditError> {
    let invalid = |message: &str| EditError::Invalid(format!("context_management{message}"));
    let object = spec
        .as_object()
        .ok_or_else(|| invalid(": Input should be an object"))?;
    let edits = match object.get("edits") {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::Array(edits)) => edits,
        Some(_) => return Err(invalid(".edits: Input should be a valid array")),
    };
    edits
        .iter()
        .enumerate()
        .map(|(index, edit)| {
            let edit = edit
                .as_object()
                .ok_or_else(|| invalid(&format!(".edits.{index}: Input should be an object")))?;
            match edit.get("type").and_then(Value::as_str) {
                Some(CLEAR_TOOL_USES) => {
                    clear_tool_uses::check(edit, index).map(Edit::ClearToolUses)
                }
                Some(COMPACT) => compact::check(edit, index).map(Edit::Compact),
                Some(other) => Err(invalid(&format!(
                    ".edits.{index}.type: unknown edit type '{other}'"
                ))),
                None => Err(invalid(&format!(".edits.{index}.type: Field required"))),
            }
        })
        .collect()
}

fn counted_block(block: &Value) -> Option<Value> {
    let kind = block.get("type").and_then(Value::as_str)?;
    if !COUNTED_BLOCK_TYPES.contains(&kind) {
        return None;
    }
    let mut block = block.clone();
    if let Some(Value::Array(nested)) = block.get_mut("content") {
        nested.retain(|inner| {
            inner
                .get("type")
                .and_then(Value::as_str)
                .is_some_and(|kind| COUNTED_BLOCK_TYPES.contains(&kind))
        });
    }
    Some(block)
}

/// Sets the member `name` of the JSON object `target`; a value that is not an object is left as it
/// is (indexing a non-object would panic).
pub(crate) fn set_member(target: &mut Value, name: &str, member: Value) {
    if let Some(object) = target.as_object_mut() {
        object.insert(name.to_owned(), member);
    }
}

/// The text the tokenizer counts for `messages` and `tools`: the messages with only the blocks a
/// count reads, and the tool definitions.
pub fn countable_text(messages: &[Value], tools: Option<&Value>) -> String {
    let counted: Vec<Value> = messages
        .iter()
        .map(|message| match message.get("content") {
            Some(Value::Array(blocks)) => {
                let mut message = message.clone();
                set_member(
                    &mut message,
                    "content",
                    Value::Array(blocks.iter().filter_map(counted_block).collect()),
                );
                message
            }
            _ => message.clone(),
        })
        .collect();
    let mut text = Value::Array(counted).to_string();
    if let Some(tools) = tools {
        text.push_str(&tools.to_string());
    }
    text
}

/// The text of a `system` value: the string, or its text blocks joined by new lines.
pub fn system_text(system: Option<&Value>) -> String {
    match system {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(blocks)) => blocks
            .iter()
            .filter(|block| block.get("type").and_then(Value::as_str) == Some("text"))
            .filter_map(|block| block.get("text").and_then(Value::as_str))
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

pub(crate) fn counted(count: Count<'_>, text: &str) -> Result<u64, EditError> {
    if text.is_empty() {
        return Ok(0);
    }
    count(text).ok_or(EditError::Uncountable)
}

/// The summary a `compact_20260112` edit wrote, and what its sub-call used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Compaction {
    pub summary: String,
    pub input_tokens: u64,
    pub output_tokens: u64,
}

/// What the edits did, for the response: the `applied_edits` the client sees and the compaction
/// block a summary produced.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Applied {
    pub edits: Vec<Value>,
    pub compaction: Option<Compaction>,
}

impl Applied {
    pub fn is_empty(&self) -> bool {
        self.edits.is_empty() && self.compaction.is_none()
    }

    fn iterations(&self, usage: Option<&Value>) -> Option<Value> {
        let compaction = self.compaction.as_ref()?;
        let tokens = |key: &str| {
            usage
                .and_then(|u| u.get(key))
                .and_then(Value::as_u64)
                .unwrap_or(0)
        };
        Some(json!([
            {"type": "compaction", "input_tokens": compaction.input_tokens, "output_tokens": compaction.output_tokens},
            {"type": "message", "input_tokens": tokens("input_tokens"), "output_tokens": tokens("output_tokens")},
        ]))
    }

    /// A complete response with the edits: the compaction block first in its content,
    /// `context_management.applied_edits` and the compaction iteration in its usage.
    pub fn decorate_response(&self, response: &mut Value) {
        let Some(object) = response.as_object_mut() else {
            return;
        };
        if let Some(compaction) = &self.compaction
            && let Some(Value::Array(content)) = object.get_mut("content")
        {
            content.insert(
                0,
                json!({"type": "compaction", "content": compaction.summary}),
            );
        }
        if !self.edits.is_empty() && !object.contains_key("context_management") {
            object.insert(
                "context_management".to_owned(),
                json!({"applied_edits": self.edits}),
            );
        }
        let iterations = self.iterations(object.get("usage"));
        if let (Some(iterations), Some(Value::Object(usage))) =
            (iterations, object.get_mut("usage"))
        {
            usage.entry("iterations").or_insert(iterations);
        }
    }
}

/// What a stream event becomes: whether it changed, and the events that follow it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Rewrite {
    pub changed: bool,
    pub after: Vec<Value>,
}

/// Writes the edits into a streamed response: the compaction block's three events right after
/// `message_start` at index 0 (every later block moves up by one), and the `applied_edits` and
/// the compaction iteration on the final `message_delta`.
#[derive(Debug, Clone)]
pub struct StreamDecorator {
    applied: Applied,
    shift: u64,
    block_sent: bool,
}

impl StreamDecorator {
    pub fn new(applied: Applied) -> StreamDecorator {
        StreamDecorator {
            applied,
            shift: 0,
            block_sent: false,
        }
    }

    pub fn rewrite(&mut self, event: &mut Value) -> Rewrite {
        let kind = event
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        match kind.as_str() {
            "message_start" => self.after_start(),
            "content_block_start" | "content_block_delta" | "content_block_stop" => {
                let shifted = event
                    .get("index")
                    .and_then(Value::as_u64)
                    .filter(|_| self.shift > 0)
                    .map(|index| index.saturating_add(self.shift));
                match shifted {
                    Some(index) => {
                        event["index"] = Value::from(index);
                        Rewrite {
                            changed: true,
                            after: Vec::new(),
                        }
                    }
                    None => Rewrite::default(),
                }
            }
            "message_delta" => self.final_delta(event),
            _ => Rewrite::default(),
        }
    }

    fn after_start(&mut self) -> Rewrite {
        let Some(compaction) = self
            .applied
            .compaction
            .as_ref()
            .filter(|_| !self.block_sent)
        else {
            return Rewrite::default();
        };
        self.block_sent = true;
        self.shift = 1;
        Rewrite {
            changed: false,
            after: vec![
                json!({"type": "content_block_start", "index": 0, "content_block": {"type": "compaction", "content": ""}}),
                json!({"type": "content_block_delta", "index": 0, "delta": {"type": "compaction_delta", "content": compaction.summary}}),
                json!({"type": "content_block_stop", "index": 0}),
            ],
        }
    }

    fn final_delta(&self, event: &mut Value) -> Rewrite {
        let finished = event
            .pointer("/delta/stop_reason")
            .is_some_and(|reason| !reason.is_null());
        let Some(object) = event.as_object_mut().filter(|_| finished) else {
            return Rewrite::default();
        };
        let mut changed = false;
        if !self.applied.edits.is_empty() && !object.contains_key("context_management") {
            object.insert(
                "context_management".to_owned(),
                json!({"applied_edits": self.applied.edits}),
            );
            changed = true;
        }
        let iterations = self.applied.iterations(object.get("usage"));
        if let (Some(iterations), Some(Value::Object(usage))) =
            (iterations, object.get_mut("usage"))
            && !usage.contains_key("iterations")
        {
            usage.insert("iterations".to_owned(), iterations);
            changed = true;
        }
        Rewrite {
            changed,
            after: Vec::new(),
        }
    }
}

/// A field of an edit as the reference's 400 names it.
pub(crate) fn field_error(index: usize, kind: &str, field: &str, message: &str) -> EditError {
    EditError::Invalid(format!(
        "context_management.edits.{index}.{kind}.{field}: {message}"
    ))
}

pub(crate) fn object_field<'a>(
    edit: &'a Map<String, Value>,
    (index, kind, field): (usize, &str, &str),
) -> Result<Option<&'a Map<String, Value>>, EditError> {
    match edit.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Object(object)) => Ok(Some(object)),
        Some(_) => Err(field_error(index, kind, field, "Input should be an object")),
    }
}
