//! Hosted vLLM (https://docs.vllm.ai/en/latest/serving/online_serving/, checked 2026-11-15): chat
//! completions take only function tools, so a custom tool becomes a function tool and `strict`
//! is dropped, an assistant turn carries no `thinking_blocks`, an assistant content list is folded
//! into text and `tool_calls`, and a video file given as data is sent as `video_url`. Responses
//! ([协调方按推荐裁定 2026-12-07：ruling 189]) pass the hook unchanged, except for a model that takes
//! no system message inside the conversation ([协调方按推荐裁定 2026-12-07：ruling 200], reference
//! `hosted_vllm/responses/transformation.py` `transform_responses_api_request` with
//! `openai/responses/instruction_items.py` `instruction_items_folded` and
//! `base_llm/base_utils.py` `hoisted_instruction_indices`): the leading system and developer
//! items and every later developer item before a closing block that follows an assistant turn are
//! folded into `instructions` when their content is text only, and the developer items left over
//! are sent as user messages. The condition is the reference's: the deployment's
//! `supports_mid_conversation_system` says `false`, or it says nothing and the catalog states it
//! false (`ModelFlags::unsupported`).

use std::collections::{BTreeMap, BTreeSet};

use litellm_ports::provider::{FrozenBody, Protocol, ProtocolSet};
use litellm_protocol::Extra;
use litellm_protocol::chat::{
    self, Content, ContentPart, FunctionCall, FunctionDef, MediaUrl, Tool, ToolCall,
};
use litellm_protocol::responses::{self, Input, Item};
use serde_json::{Value, json, value::to_raw_value};

use super::{
    CompatQuirks, QuirkCx, QuirkError, QuirkReport, UpstreamRequest, chat_mut, content_of,
    set_content, without_strict,
};

const ID: &str = "hosted_vllm";
const TOOL_INPUT: &str = "input";
const INSTRUCTION_ROLES: [&str; 2] = ["system", "developer"];

pub struct HostedVllm;

pub static HOSTED_VLLM: HostedVllm = HostedVllm;

impl CompatQuirks for HostedVllm {
    fn id(&self) -> &'static str {
        ID
    }

    fn protocols(&self) -> ProtocolSet {
        ProtocolSet::EMPTY
            .with(Protocol::Chat)
            .with(Protocol::TextCompletion)
            .with(Protocol::Embeddings)
            .with(Protocol::Responses)
    }

    fn reads_flags(&self) -> bool {
        true
    }

    fn rewrite_request(
        &self,
        cx: &QuirkCx<'_>,
        req: &mut UpstreamRequest,
    ) -> Result<QuirkReport, QuirkError> {
        if let FrozenBody::Responses(body) = &mut req.body {
            return fold_instruction_items(cx, body);
        }
        let Some(body) = chat_mut(req) else {
            return Ok(QuirkReport::NONE);
        };
        let mut report = QuirkReport::default();
        if let Some(tools) = body.tools.as_mut() {
            if custom_to_function(tools)? {
                report.rewritten.push("tools");
            }
            if without_strict(Some(tools)) {
                report.rewritten.push("tools.strict");
            }
        }
        for message in &mut body.messages {
            let changed = match message.role.as_str() {
                "assistant" => normalize_assistant(message)?,
                "user" => video_files_to_video_url(message)?,
                _ => false,
            };
            if changed && !report.rewritten.contains(&"messages") {
                report.rewritten.push("messages");
            }
        }
        Ok(report)
    }
}

/// A Responses request for a model that takes no system message inside the conversation: its
/// instruction items folded into `instructions` (see the module comment). A request whose input is
/// text, or holds no system or developer item, is sent as it is.
fn fold_instruction_items(
    cx: &QuirkCx<'_>,
    body: &mut responses::Request,
) -> Result<QuirkReport, QuirkError> {
    if !cx.flags.unsupported.mid_conversation_system {
        return Ok(QuirkReport::NONE);
    }
    let Some(Input::Items(items)) = &body.input else {
        return Ok(QuirkReport::NONE);
    };
    let roles: Vec<Option<&str>> = items.iter().map(item_role).collect();
    if !roles.iter().any(|role| is_instruction(*role)) {
        return Ok(QuirkReport::NONE);
    }
    let mut folded = BTreeMap::new();
    for index in hoisted_instruction_indices(&roles) {
        if let Some(item) = items.get(index)
            && let Some(text) = text_only_content(item)?
        {
            folded.insert(index, text);
        }
    }
    let kept: Vec<Item> = items
        .iter()
        .enumerate()
        .filter(|(index, _)| !folded.contains_key(index))
        .map(|(_, item)| developer_as_user(item))
        .collect();
    let mut report = QuirkReport::default();
    if !folded.is_empty() {
        let joined = body
            .instructions
            .iter()
            .chain(folded.values())
            .map(String::as_str)
            .filter(|chunk| !chunk.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n");
        body.instructions = (!joined.is_empty()).then_some(joined);
        report.rewritten.push("instructions");
    }
    body.input = Some(Input::Items(kept));
    report.rewritten.push("input");
    Ok(report)
}

fn item_role(item: &Item) -> Option<&str> {
    match item {
        Item::Message(message) => Some(message.role.as_str()),
        _ => None,
    }
}

fn is_instruction(role: Option<&str>) -> bool {
    role.is_some_and(|role| INSTRUCTION_ROLES.contains(&role))
}

/// The leading run of system and developer items, then every developer item after it up to a
/// closing run of them that follows an assistant turn (that run stays, so the request does not end
/// on the assistant's turn). Items without a role (tool calls and outputs) are conversation.
fn hoisted_instruction_indices(roles: &[Option<&str>]) -> Vec<usize> {
    let leading = roles
        .iter()
        .position(|role| !is_instruction(*role))
        .unwrap_or(roles.len());
    let last_conversation = (leading..roles.len())
        .rev()
        .find(|index| !is_instruction(role_at(roles, *index)));
    let closing = match last_conversation {
        Some(index) if role_at(roles, index) == Some("assistant") => index + 1,
        _ => roles.len(),
    };
    (0..leading)
        .chain((leading..closing).filter(|index| role_at(roles, *index) == Some("developer")))
        .collect()
}

/// The role of the item at `index`; `None` past the end, as for an item without a role.
fn role_at<'a>(roles: &[Option<&'a str>], index: usize) -> Option<&'a str> {
    roles.get(index).copied().flatten()
}

/// The text of a system or developer item whose content is a string or a list of `input_text`
/// parts (the non-empty ones joined by a blank line); `None` for any other item.
fn text_only_content(item: &Item) -> Result<Option<String>, QuirkError> {
    let Item::Message(message) = item else {
        return Ok(None);
    };
    let Some(raw) = message
        .content
        .as_ref()
        .filter(|_| is_instruction(Some(message.role.as_str())))
    else {
        return Ok(None);
    };
    let content: Value = serde_json::from_str(raw.get()).map_err(|e| QuirkError {
        quirk: ID,
        reason: format!("an instruction item has unreadable content: {e}"),
    })?;
    Ok(match content {
        Value::String(text) => Some(text),
        Value::Array(parts) => parts
            .iter()
            .map(|part| {
                (part.get("type").and_then(Value::as_str) == Some("input_text"))
                    .then(|| part.get("text").and_then(Value::as_str))
                    .flatten()
            })
            .collect::<Option<Vec<&str>>>()
            .map(|texts| {
                texts
                    .into_iter()
                    .filter(|text| !text.is_empty())
                    .collect::<Vec<_>>()
                    .join("\n\n")
            }),
        _ => None,
    })
}

/// A developer item with content sent as a user message (role, content and `type` only, as the
/// reference's `EasyInputMessageParam`); every other item unchanged.
fn developer_as_user(item: &Item) -> Item {
    match item {
        Item::Message(message) if message.role == "developer" && message.content.is_some() => {
            Item::Message(responses::Message {
                kind: Some("message".to_owned()),
                role: "user".to_owned(),
                id: None,
                status: None,
                phase: None,
                content: message.content.clone(),
                extra: Extra::new(),
            })
        }
        other => other.clone(),
    }
}

fn encode(e: &serde_json::Error) -> QuirkError {
    QuirkError {
        quirk: ID,
        reason: format!("cannot encode a rewritten field: {e}"),
    }
}

/// Every `custom` tool becomes a function tool: its name, description and input schema come from
/// its `custom` object (else its own fields), a tool with no schema takes one string `input`.
fn custom_to_function(tools: &mut [Tool]) -> Result<bool, QuirkError> {
    let mut changed = false;
    for (index, tool) in tools.iter_mut().enumerate() {
        if tool.kind != "custom" {
            continue;
        }
        let custom = tool.extra.get("custom").and_then(Value::as_object);
        let field = |name: &str| {
            custom
                .and_then(|custom| custom.get(name))
                .or_else(|| tool.extra.get(name))
        };
        let name = field("name")
            .and_then(Value::as_str)
            .filter(|name| !name.is_empty())
            .map_or_else(|| format!("custom_tool_{index}"), str::to_owned);
        let description = field("description")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let schema = field("input_schema")
            .filter(|schema| schema.is_object())
            .cloned()
            .unwrap_or_else(|| {
                json!({
                    "type": "object",
                    "properties": {
                        TOOL_INPUT: {"type": "string", "description": "Raw tool input payload."}
                    },
                    "required": [TOOL_INPUT]
                })
            });
        *tool = Tool {
            kind: "function".to_owned(),
            function: Some(FunctionDef {
                name,
                description,
                parameters: Some(to_raw_value(&schema).map_err(|e| encode(&e))?),
                strict: None,
                extra: Extra::new(),
            }),
            extra: Extra::new(),
        };
        changed = true;
    }
    Ok(changed)
}

/// No `thinking_blocks`, and a content list folded: text parts joined by a newline, `tool_use`
/// blocks added to `tool_calls` (an id already there is not added twice), any other part kept as
/// structured content.
fn normalize_assistant(message: &mut chat::Message) -> Result<bool, QuirkError> {
    let mut changed = message.thinking_blocks.take().is_some();
    let Some(Content::Parts(parts)) = content_of(ID, message)? else {
        return Ok(changed);
    };
    let mut texts = Vec::new();
    let mut calls = Vec::new();
    let mut blocks = Vec::new();
    let mut structured = false;
    for part in parts {
        match part {
            ContentPart::Text { ref text, .. } => {
                texts.push(text.clone());
                blocks.push(part);
            }
            ContentPart::Other(ref value)
                if value.get("type").and_then(Value::as_str) == Some("tool_use") =>
            {
                calls.push(tool_call_of(value)?);
            }
            other => {
                blocks.push(other);
                structured = true;
            }
        }
    }
    if !calls.is_empty() {
        let known: BTreeSet<String> = message
            .tool_calls
            .iter()
            .flatten()
            .map(|call| call.id.clone())
            .collect();
        let fresh = calls.into_iter().filter(|call| !known.contains(&call.id));
        message
            .tool_calls
            .get_or_insert_with(Vec::new)
            .extend(fresh);
    }
    let content = if structured {
        Content::Parts(blocks)
    } else {
        Content::Text(texts.join("\n"))
    };
    set_content(ID, message, &content)?;
    changed = true;
    Ok(changed)
}

fn tool_call_of(block: &Value) -> Result<ToolCall, QuirkError> {
    let text = |name: &str| {
        block
            .get(name)
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| QuirkError {
                quirk: ID,
                reason: format!("a tool_use block has no `{name}`"),
            })
    };
    let arguments = match block.get("input") {
        Some(Value::String(text)) => text.clone(),
        Some(input) => serde_json::to_string(input).map_err(|e| encode(&e))?,
        None => "{}".to_owned(),
    };
    Ok(ToolCall {
        id: text("id")?,
        kind: "function".to_owned(),
        function: FunctionCall {
            name: text("name")?,
            arguments,
            extra: Extra::new(),
        },
        extra: Extra::new(),
    })
}

/// A `file` part whose data (or format) says video is sent as a `video_url` part.
fn video_files_to_video_url(message: &mut chat::Message) -> Result<bool, QuirkError> {
    let Some(Content::Parts(parts)) = content_of(ID, message)? else {
        return Ok(false);
    };
    let mut changed = false;
    let converted: Vec<ContentPart> = parts
        .into_iter()
        .map(|part| match part {
            ContentPart::File { file, extra } => match video_data(&file) {
                Some(url) => {
                    changed = true;
                    ContentPart::VideoUrl {
                        video_url: MediaUrl::Url(url),
                        extra: Extra::new(),
                    }
                }
                None => ContentPart::File { file, extra },
            },
            other => other,
        })
        .collect();
    if changed {
        set_content(ID, message, &Content::Parts(converted))?;
    }
    Ok(changed)
}

fn video_data(file: &chat::FileRef) -> Option<String> {
    let data = file.file_data.as_deref()?;
    let by_format = file
        .extra
        .get("format")
        .and_then(Value::as_str)
        .is_some_and(|format| format.starts_with("video/"));
    let by_data = data
        .strip_prefix("data:")
        .is_some_and(|rest| rest.starts_with("video/"));
    (by_format || by_data).then(|| data.to_owned())
}
