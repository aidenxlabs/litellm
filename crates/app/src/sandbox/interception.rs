//! The interception plugins (design §8.6, §8.23): tool calls the gateway answers itself.
//!
//! `code_interpreter_interception` (§8.23.6): the Responses `code_interpreter` tool becomes the
//! `litellm_code_execution` function tool, so the model hands its code to the gateway, which runs
//! it in the sandbox runner and answers the call itself. A session keeps its sandbox for 15
//! minutes, at most 10 per identity (state on Redis); a cache that cannot be reached gives the
//! call a new sandbox and never fails it.
//!
//! `websearch_interception` (§8.23.9, ruling 262): for the providers the `websearch-interception`
//! settings enable, a web search tool of the request becomes the `litellm_web_search` function
//! tool; the model's calls of it are searched with the configured search tool as the caller, and
//! the model is asked again with the results, as the reference's `WebSearchInterceptionLogger`
//! does.

use std::sync::Arc;

use futures_util::future::{BoxFuture, join_all};
use litellm_domain::admin::settings::WebsearchInterceptionSettings;
use litellm_domain::billing::Slot;
use litellm_ports::clock::IdGen;
use litellm_ports::plugin::{
    CallContextView, HookSet, Plugin, PluginOutcome, PluginResult, ResponseView,
};
use litellm_ports::sandbox::{CodeExecRunner, SandboxCache};
use serde_json::{Value, json};

use super::code_exec::{
    CodeExecLoop, TOOL_NAME, ToolAnswer, ToolUse, Wire, push_exchange, sandbox_for, tool_uses,
};
use crate::config::SnapshotHandle;
use crate::plugins::rerun::{RerunFailure, RerunModel};

pub const PLUGIN_ID: &str = "code_interpreter_interception";

pub struct CodeInterpreterInterceptionPlugin<R> {
    code: CodeExecLoop<R>,
    cache: Arc<dyn SandboxCache>,
    ids: Arc<dyn IdGen>,
}

fn session_of(request: &Value) -> Option<&str> {
    ["metadata", "litellm_metadata"]
        .into_iter()
        .find_map(|key| request.pointer(&format!("/{key}/session_id"))?.as_str())
        .filter(|id| !id.is_empty())
}

fn is_native(tool: &Value) -> bool {
    tool.get("type").and_then(Value::as_str) == Some("code_interpreter")
}

impl<R: CodeExecRunner> CodeInterpreterInterceptionPlugin<R> {
    pub fn new(
        code: CodeExecLoop<R>,
        cache: Arc<dyn SandboxCache>,
        ids: Arc<dyn IdGen>,
    ) -> CodeInterpreterInterceptionPlugin<R> {
        CodeInterpreterInterceptionPlugin { code, cache, ids }
    }

    fn swap_tool(ctx: &mut CallContextView) -> PluginOutcome {
        if Wire::of_protocol(ctx.protocol) != Some(Wire::Responses) {
            return PluginOutcome::CONTINUE;
        }
        let Some(map) = ctx.request.as_object_mut() else {
            return PluginOutcome::CONTINUE;
        };
        let streamed = map.get("stream").and_then(Value::as_bool) == Some(true);
        let Some(tools) = map.get_mut("tools").and_then(Value::as_array_mut) else {
            return PluginOutcome::CONTINUE;
        };
        if !tools.iter().any(is_native) {
            return PluginOutcome::CONTINUE;
        }
        if streamed {
            return PluginOutcome::reject(
                400,
                "code_interpreter_stream_unsupported".to_owned(),
                "code interpreter calls are answered on the whole response, so the request cannot be streamed".to_owned(),
                None,
            );
        }
        let replacement = Wire::Responses.tool();
        let mut placed = false;
        let swapped: Vec<Value> = tools
            .drain(..)
            .filter_map(|tool| {
                if !is_native(&tool) {
                    return Some(tool);
                }
                let first = !placed;
                placed = true;
                first.then(|| replacement.clone())
            })
            .collect();
        *tools = swapped;
        let forced = map.get("tool_choice").is_some_and(|choice| {
            choice.get("type").and_then(Value::as_str) == Some("code_interpreter")
        });
        if forced {
            map.insert(
                "tool_choice".to_owned(),
                json!({ "type": "function", "name": TOOL_NAME }),
            );
        }
        PluginOutcome::MODIFY
    }

    async fn answer(&self, ctx: &CallContextView, out: &mut ResponseView) -> PluginOutcome {
        let ours = Wire::Responses.tool();
        let offered = ctx
            .request
            .get("tools")
            .and_then(Value::as_array)
            .is_some_and(|tools| tools.contains(&ours));
        if !offered || Wire::of_protocol(ctx.protocol) != Some(Wire::Responses) {
            return PluginOutcome::CONTINUE;
        }
        let fresh = self.ids.ulid();
        let sandbox = match session_of(&ctx.request) {
            Some(session) => {
                sandbox_for(
                    self.cache.as_ref(),
                    &ctx.principal.key_id.to_string(),
                    session,
                    fresh,
                )
                .await
            }
            None => fresh,
        };
        match self
            .code
            .run(ctx, out.body.clone(), &[], Some(sandbox))
            .await
        {
            Ok(done) => {
                let changed = done.executions > 0;
                out.body = done.body;
                if changed {
                    PluginOutcome::MODIFY
                } else {
                    PluginOutcome::CONTINUE
                }
            }
            Err(failure) => failure.reject(),
        }
    }
}

impl<R: CodeExecRunner> Plugin for CodeInterpreterInterceptionPlugin<R> {
    fn id(&self) -> &str {
        PLUGIN_ID
    }

    fn hooks(&self) -> HookSet {
        HookSet {
            pre_call: true,
            post_call: true,
            ..HookSet::default()
        }
    }

    fn pre_call<'a>(&'a self, ctx: &'a mut CallContextView) -> BoxFuture<'a, PluginResult> {
        Box::pin(async move { Ok(Self::swap_tool(ctx)) })
    }

    fn post_call<'a>(
        &'a self,
        ctx: &'a CallContextView,
        out: &'a mut ResponseView,
    ) -> BoxFuture<'a, PluginResult> {
        Box::pin(async move { Ok(self.answer(ctx, out).await) })
    }
}

pub const WEBSEARCH_PLUGIN_ID: &str = "websearch_interception";
/// The function tool the model searches through (the reference's `LITELLM_WEB_SEARCH_TOOL_NAME`).
pub const WEB_SEARCH_TOOL: &str = "litellm_web_search";
const WEB_SEARCH_DESCRIPTION: &str = "Search the web for information. Use this when you need current information or answers to questions that require up-to-date data.";
/// The slot of the first search answering a model call: slot 0 is the model call itself and slot 1
/// a code execution of the same part, so a request that runs both never books one key twice.
const FIRST_SEARCH_SLOT: u16 = 2;

/// The `websearch-interception` settings in force (§8.12: they belong to the configuration
/// snapshot).
pub trait WebsearchSettingsSource: Send + Sync {
    fn current(&self) -> WebsearchInterceptionSettings;
}

impl WebsearchSettingsSource for SnapshotHandle {
    fn current(&self) -> WebsearchInterceptionSettings {
        self.load().global.websearch_interception.clone()
    }
}

/// Why a search the model asked for gave no results.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WebSearchFailure {
    /// The search tool does not exist for the caller, or the caller may not use it.
    NotAllowed,
    /// The caller's hard budget cannot hold the search.
    BudgetDenied,
    /// The search tool's provider has no price, so it cannot be admitted.
    Unpriced,
    /// The caller's rate limits refused the search; nothing ran.
    RateLimited,
    /// The search rules refused the query the model gave; nothing ran.
    Invalid,
    /// The provider failed after the search was admitted; the search is settled as it ended.
    Upstream,
    Cancelled,
    Unavailable,
}

/// One search the model asked for: the query, the search tool and where it is booked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WebSearchCall<'a> {
    pub tool: &'a str,
    pub query: &'a str,
    /// The part of the request whose model call asked for the search.
    pub part: u32,
    pub slot: Slot,
}

/// Searches as the caller of the call a plugin serves: the tool is resolved and authorized with
/// the caller's search tool allowance, and the search is admitted and billed under the call's
/// request, so the plugin never holds the caller's principal (§8.6: a plugin sees only the view).
pub trait WebSearcher: Send + Sync {
    /// The provider's `results` of the search.
    fn search<'a>(
        &'a self,
        ctx: &'a CallContextView,
        call: WebSearchCall<'a>,
    ) -> BoxFuture<'a, Result<Value, WebSearchFailure>>;
}

/// Why the interception ended without an answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WebSearchLoopFailure {
    Search(WebSearchFailure),
    Model(RerunFailure),
}

impl WebSearchLoopFailure {
    /// The refusal the caller sees: a search that could not be authorized or billed fails the call
    /// closed, never answered unbilled or with another tool.
    pub fn reject(self) -> PluginOutcome {
        let (status, code, message) = match self {
            WebSearchLoopFailure::Search(WebSearchFailure::NotAllowed) => (
                403,
                "search_tool_not_allowed",
                "the search tool of web search interception is not available to this caller",
            ),
            WebSearchLoopFailure::Search(WebSearchFailure::BudgetDenied)
            | WebSearchLoopFailure::Model(RerunFailure::BudgetDenied) => (
                402,
                "budget_exceeded",
                "the budget cannot hold the next web search step; the steps already run stay billed",
            ),
            WebSearchLoopFailure::Search(WebSearchFailure::Unpriced) => (
                409,
                "search_tool_unpriced",
                "the search tool of web search interception has no price",
            ),
            WebSearchLoopFailure::Search(WebSearchFailure::Cancelled)
            | WebSearchLoopFailure::Model(RerunFailure::Cancelled) => {
                (499, "cancelled", "the request was cancelled")
            }
            WebSearchLoopFailure::Model(RerunFailure::Failed) => (
                502,
                "web_search_followup_failed",
                "the model call that reads the web search results failed",
            ),
            WebSearchLoopFailure::Search(
                WebSearchFailure::Unavailable
                | WebSearchFailure::RateLimited
                | WebSearchFailure::Invalid
                | WebSearchFailure::Upstream,
            ) => (
                503,
                "search_unavailable",
                "web search interception cannot search right now",
            ),
        };
        PluginOutcome::reject(status, code.to_owned(), message.to_owned(), None)
    }
}

/// The `websearch_interception` plugin.
pub struct WebsearchInterceptionPlugin {
    settings: Arc<dyn WebsearchSettingsSource>,
    searcher: Arc<dyn WebSearcher>,
    rerun: Arc<dyn RerunModel>,
}

/// The `litellm_web_search` tool in `wire`'s format.
pub fn web_search_tool(wire: Wire) -> Value {
    let schema = json!({
        "type": "object",
        "properties": { "query": { "type": "string", "description": "The search query to execute" } },
        "required": ["query"],
    });
    match wire {
        Wire::Messages => json!({
            "name": WEB_SEARCH_TOOL, "description": WEB_SEARCH_DESCRIPTION, "input_schema": schema,
        }),
        Wire::Chat => json!({
            "type": "function",
            "function": {
                "name": WEB_SEARCH_TOOL, "description": WEB_SEARCH_DESCRIPTION, "parameters": schema,
            },
        }),
        Wire::Responses => json!({
            "type": "function", "name": WEB_SEARCH_TOOL, "description": WEB_SEARCH_DESCRIPTION,
            "parameters": schema,
        }),
    }
}

fn text<'v>(value: &'v Value, field: &str) -> &'v str {
    value.get(field).and_then(Value::as_str).unwrap_or_default()
}

/// Whether `tool` is a web search tool of a request on `wire` (the reference's
/// `is_web_search_tool`, `is_chat_completion_request_web_search_tool` and
/// `is_web_search_tool_responses`). A client tool named `WebSearch` that has its own schema is
/// the client's and stays.
fn is_web_search_tool(wire: Wire, tool: &Value) -> bool {
    let kind = text(tool, "type");
    let name = text(tool, "name");
    if wire == Wire::Responses {
        return if kind == "function" {
            name == WEB_SEARCH_TOOL
        } else {
            kind == "web_search" || kind.starts_with("web_search_")
        };
    }
    tool.pointer("/function/name").and_then(Value::as_str) == Some(WEB_SEARCH_TOOL)
        || name == WEB_SEARCH_TOOL
        || kind.starts_with("web_search_")
        || (name == "web_search" && !kind.is_empty())
        || (name == "WebSearch" && tool.get("input_schema").is_none())
        || (wire == Wire::Chat && kind == "web_search")
}

/// The name a tool is called by: `function.name` of a Chat function tool, else `name`.
fn tool_name(tool: &Value) -> &str {
    match tool.pointer("/function/name").and_then(Value::as_str) {
        Some(name) => name,
        None => text(tool, "name"),
    }
}

/// A forced `tool_choice` that names a tool no longer offered, pointed at `litellm_web_search`
/// (the reference's `_sync_forced_tool_choice`): a forced native web search is a forced search.
fn sync_tool_choice(wire: Wire, choice: &mut Value, offered: &[Value]) {
    let names: Vec<&str> = offered.iter().map(tool_name).collect();
    let forced = match wire {
        Wire::Messages => (text(choice, "type") == "tool").then(|| text(choice, "name")),
        Wire::Chat => (text(choice, "type") == "function")
            .then(|| choice.pointer("/function/name").and_then(Value::as_str))
            .flatten(),
        Wire::Responses => {
            let kind = text(choice, "type");
            if kind == "web_search" || kind.starts_with("web_search_") {
                *choice = json!({ "type": "function", "name": WEB_SEARCH_TOOL });
            }
            return;
        }
    };
    if forced.is_none_or(|name| names.contains(&name)) {
        return;
    }
    *choice = match wire {
        Wire::Chat => json!({ "type": "function", "function": { "name": WEB_SEARCH_TOOL } }),
        _ => json!({ "type": "tool", "name": WEB_SEARCH_TOOL }),
    };
}

/// The search results as the text the model reads (the reference's `format_search_response`).
fn results_text(results: &Value) -> String {
    match results.as_array() {
        Some(items) if !items.is_empty() => items
            .iter()
            .map(|item| {
                format!(
                    "Title: {}\nURL: {}\nSnippet: {}",
                    text(item, "title"),
                    text(item, "url"),
                    text(item, "snippet")
                )
            })
            .collect::<Vec<_>>()
            .join("\n\n"),
        _ => format!("results={results}"),
    }
}

/// The turn without the gateway's own tool calls (the reference's finalized turn at the loop
/// ceiling): the client never declared `litellm_web_search`, so it cannot answer a call of it.
fn end_turn(wire: Wire, body: &mut Value) {
    let ours = |item: &Value, kind: &str| {
        text(item, "type") == kind && text(item, "name") == WEB_SEARCH_TOOL
    };
    match wire {
        Wire::Messages => {
            let Some(map) = body.as_object_mut() else {
                return;
            };
            let mut calls_left = false;
            if let Some(content) = map.get_mut("content").and_then(Value::as_array_mut) {
                content.retain(|block| !ours(block, "tool_use"));
                calls_left = content
                    .iter()
                    .any(|block| text(block, "type") == "tool_use");
            }
            let reason = if calls_left { "tool_use" } else { "end_turn" };
            map.insert("stop_reason".to_owned(), json!(reason));
        }
        Wire::Chat => {
            let Some(message) = body
                .pointer_mut("/choices/0/message")
                .and_then(Value::as_object_mut)
            else {
                return;
            };
            let mut calls_left = false;
            if let Some(calls) = message.get_mut("tool_calls").and_then(Value::as_array_mut) {
                calls.retain(|call| {
                    call.pointer("/function/name").and_then(Value::as_str) != Some(WEB_SEARCH_TOOL)
                });
                calls_left = !calls.is_empty();
            }
            if !calls_left {
                message.remove("tool_calls");
                if let Some(choice) = body
                    .pointer_mut("/choices/0")
                    .and_then(Value::as_object_mut)
                {
                    choice.insert("finish_reason".to_owned(), json!("stop"));
                }
            }
        }
        Wire::Responses => {
            if let Some(output) = body.get_mut("output").and_then(Value::as_array_mut) {
                output.retain(|item| !ours(item, "function_call"));
            }
        }
    }
}

/// What one call of a round came to: another tool's call, a search call without a query, or a
/// search.
enum Searched {
    NotHandled,
    NoQuery,
    Done(Result<Value, WebSearchFailure>),
}

/// The answer to one call of the round: its text, and whether it reports a failure.
struct Answered {
    id: String,
    text: String,
    is_error: bool,
}

impl WebsearchInterceptionPlugin {
    pub fn new(
        settings: Arc<dyn WebsearchSettingsSource>,
        searcher: Arc<dyn WebSearcher>,
        rerun: Arc<dyn RerunModel>,
    ) -> WebsearchInterceptionPlugin {
        WebsearchInterceptionPlugin {
            settings,
            searcher,
            rerun,
        }
    }

    /// The search tool and the loop ceiling when interception is on for this call's providers.
    fn active(&self, ctx: &CallContextView) -> Option<(String, u32)> {
        let settings = self.settings.current();
        if !settings.applies_to(&ctx.providers) {
            return None;
        }
        let tool = settings.search_tool_name.clone()?;
        Some((tool, settings.max_loops()))
    }

    fn swap_tool(&self, ctx: &mut CallContextView) -> PluginOutcome {
        let Some(wire) = Wire::of_protocol(ctx.protocol) else {
            return PluginOutcome::CONTINUE;
        };
        let offers = ctx
            .request
            .get("tools")
            .and_then(Value::as_array)
            .is_some_and(|tools| tools.iter().any(|tool| is_web_search_tool(wire, tool)));
        if !offers || self.active(ctx).is_none() {
            return PluginOutcome::CONTINUE;
        }
        let Some(map) = ctx.request.as_object_mut() else {
            return PluginOutcome::CONTINUE;
        };
        if map.get("stream").and_then(Value::as_bool) == Some(true) {
            return PluginOutcome::reject(
                400,
                "websearch_stream_unsupported".to_owned(),
                "web searches are answered on the whole response, so the request cannot be streamed".to_owned(),
                None,
            );
        }
        let Some(tools) = map.get_mut("tools").and_then(Value::as_array_mut) else {
            return PluginOutcome::CONTINUE;
        };
        let replacement = web_search_tool(wire);
        let mut placed = false;
        let swapped: Vec<Value> = tools
            .iter()
            .filter_map(|tool| {
                if !is_web_search_tool(wire, tool) {
                    return Some(tool.clone());
                }
                let first = !placed;
                placed = true;
                first.then(|| replacement.clone())
            })
            .collect();
        let mut changed = *tools != swapped;
        *tools = swapped;
        let offered = tools.clone();
        if let Some(choice) = map.get_mut("tool_choice") {
            let before = choice.clone();
            sync_tool_choice(wire, choice, &offered);
            changed |= *choice != before;
        }
        if changed {
            PluginOutcome::MODIFY
        } else {
            PluginOutcome::CONTINUE
        }
    }

    async fn answer(&self, ctx: &CallContextView, out: &mut ResponseView) -> PluginOutcome {
        let Some(wire) = Wire::of_protocol(ctx.protocol) else {
            return PluginOutcome::CONTINUE;
        };
        let ours = web_search_tool(wire);
        let offered = ctx
            .request
            .get("tools")
            .and_then(Value::as_array)
            .is_some_and(|tools| tools.contains(&ours));
        let Some((tool, max_loops)) = self.active(ctx).filter(|_| offered) else {
            return PluginOutcome::CONTINUE;
        };
        match self.run(ctx, out.body.clone(), &tool, max_loops).await {
            Ok(Some(body)) => {
                out.body = body;
                PluginOutcome::MODIFY
            }
            Ok(None) => PluginOutcome::CONTINUE,
            Err(failure) => failure.reject(),
        }
    }

    /// The loop: search the model's calls, ask the model again with the results, until it answers
    /// without a search, repeats its last searches, or the ceiling of follow-up calls is reached;
    /// the last two end the turn without the gateway's calls. `None` when the response had no
    /// search to answer.
    async fn run(
        &self,
        ctx: &CallContextView,
        response: Value,
        tool: &str,
        max_loops: u32,
    ) -> Result<Option<Value>, WebSearchLoopFailure> {
        let wire = Wire::of_response(&response);
        let mut request = ctx.request.clone();
        let mut body = response;
        let mut previous: Option<Vec<Value>> = None;
        let mut rounds = 0_u32;
        while let Some(uses) = tool_uses(wire, &body) {
            let asked: Vec<Value> = uses
                .iter()
                .filter(|call| call.name == WEB_SEARCH_TOOL)
                .map(|call| call.input.clone())
                .collect();
            if asked.is_empty() {
                break;
            }
            if rounds >= max_loops || previous.as_ref() == Some(&asked) {
                tracing::info!(
                    event = "web_search_loop_ended",
                    rounds,
                    repeated = rounds < max_loops
                );
                end_turn(wire, &mut body);
                return Ok(Some(body));
            }
            let answered = self.search_round(ctx, &uses, tool, rounds).await?;
            let answers: Vec<ToolAnswer<'_>> = answered
                .iter()
                .map(|a| ToolAnswer {
                    id: &a.id,
                    text: &a.text,
                    is_error: a.is_error,
                })
                .collect();
            push_exchange(wire, &mut request, &body, &answers);
            rounds += 1;
            body = self
                .rerun
                .rerun(ctx, request.clone(), rounds)
                .await
                .map_err(WebSearchLoopFailure::Model)?;
            previous = Some(asked);
        }
        Ok((rounds > 0).then_some(body))
    }

    /// The answers to the calls of one model turn: each search runs concurrently as part `part`
    /// in a slot of its own; a call of another tool is told it is not handled, as the code loop
    /// does, and a search call without a query is told so, as the reference does. A search refused
    /// for authorization or billing fails the call; a query the search rules refuse, a rate limit
    /// and a provider failure are told to the model, as the reference tells it a failed search.
    async fn search_round(
        &self,
        ctx: &CallContextView,
        uses: &[ToolUse],
        tool: &str,
        part: u32,
    ) -> Result<Vec<Answered>, WebSearchLoopFailure> {
        let mut index = 0_u16;
        let mut pending = Vec::with_capacity(uses.len());
        for call in uses {
            if call.name != WEB_SEARCH_TOOL {
                pending.push(None);
                continue;
            }
            let slot = FIRST_SEARCH_SLOT
                .checked_add(index)
                .map(Slot)
                .ok_or(WebSearchLoopFailure::Search(WebSearchFailure::Unavailable))?;
            index = index.saturating_add(1);
            pending.push(Some(slot));
        }
        let searches = uses.iter().zip(&pending).map(|(call, slot)| async move {
            let Some(slot) = *slot else {
                return Searched::NotHandled;
            };
            let Some(query) = call
                .input
                .get("query")
                .and_then(Value::as_str)
                .filter(|query| !query.trim().is_empty())
            else {
                return Searched::NoQuery;
            };
            let found = self
                .searcher
                .search(
                    ctx,
                    WebSearchCall {
                        tool,
                        query,
                        part,
                        slot,
                    },
                )
                .await;
            Searched::Done(found)
        });
        let outcomes = join_all(searches).await;
        uses.iter()
            .zip(outcomes)
            .map(|(call, outcome)| {
                let (text, is_error) = match outcome {
                    Searched::NotHandled => (format!("Tool '{}' not handled", call.name), false),
                    Searched::NoQuery => ("No search query provided".to_owned(), false),
                    Searched::Done(Ok(results)) => (results_text(&results), false),
                    Searched::Done(Err(WebSearchFailure::Invalid)) => {
                        ("Search failed: invalid_tool_input".to_owned(), true)
                    }
                    Searched::Done(Err(WebSearchFailure::RateLimited)) => {
                        ("Search failed: too_many_requests".to_owned(), true)
                    }
                    Searched::Done(Err(WebSearchFailure::Upstream)) => {
                        ("Search failed: unavailable".to_owned(), true)
                    }
                    Searched::Done(Err(failure)) => {
                        return Err(WebSearchLoopFailure::Search(failure));
                    }
                };
                Ok(Answered {
                    id: call.id.clone(),
                    text,
                    is_error,
                })
            })
            .collect()
    }
}

impl Plugin for WebsearchInterceptionPlugin {
    fn id(&self) -> &str {
        WEBSEARCH_PLUGIN_ID
    }

    fn hooks(&self) -> HookSet {
        HookSet {
            pre_call: true,
            post_call: true,
            ..HookSet::default()
        }
    }

    fn pre_call<'a>(&'a self, ctx: &'a mut CallContextView) -> BoxFuture<'a, PluginResult> {
        Box::pin(async move { Ok(self.swap_tool(ctx)) })
    }

    fn post_call<'a>(
        &'a self,
        ctx: &'a CallContextView,
        out: &'a mut ResponseView,
    ) -> BoxFuture<'a, PluginResult> {
        Box::pin(async move { Ok(self.answer(ctx, out).await) })
    }
}
