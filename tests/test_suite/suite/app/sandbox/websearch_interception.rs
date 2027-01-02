//! Web search interception (design §8.23.9, user ruling 262): which requests the plugin converts,
//! the refusal of a streamed request, the loop that searches the model's calls with the configured
//! search tool and asks the model again, the failures that fail the call closed and those the model
//! is told, the loop ceiling on every wire, the calls of other tools in a search turn, a forced
//! tool choice, the plugin's place in the chain, the settings read from the configuration snapshot,
//! and the providers a plugin sees on the real call pipeline.
//!
//! D2 exception: the settings, the searcher and the rerun path are typed stand-ins that record what
//! they are asked; the plugin, its loop and the pipeline are the real ones. The searcher over the
//! real search caller is exercised in `app::inference::search_call`.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use futures_util::future::BoxFuture;
use litellm_app::error::AppError;
use litellm_app::plugins::assemble::{GatewayPluginParts, WebsearchParts, gateway_bindings};
use litellm_app::plugins::rerun::{RerunFailure, RerunModel};
use litellm_app::plugins::{DuringScope, FailureMode, PluginBinding, PluginMode, PluginRejection};
use litellm_app::sandbox::code_exec::{SharedRunner, Wire};
use litellm_app::sandbox::interception::{
    WEB_SEARCH_TOOL, WEBSEARCH_PLUGIN_ID, WebSearchCall, WebSearchFailure, WebSearcher,
    WebsearchInterceptionPlugin, WebsearchSettingsSource, web_search_tool,
};
use litellm_domain::admin::settings::WebsearchInterceptionSettings;
use litellm_domain::admission::models::ModelGroupKind;
use litellm_domain::ids::OrgId;
use litellm_ports::plugin::{
    CallContextView, HookSet, Plugin, PluginAction, PluginOutcome, PluginResult, ResponseView,
};
use litellm_ports::provider::Protocol;
use litellm_test_suite::tenant::GroupPolicy;
use serde_json::{Value, json};
use ulid::Ulid;

use super::code_exec_edges::{Rerun, Runs, view_of};
use crate::app::admission::e2e::Setup;
use crate::app::inference::rig::{Rig, closed_base};
use crate::app::router::fixture::World;
use crate::support::{bounded, capture_logs};

struct Fixed(WebsearchInterceptionSettings);

impl WebsearchSettingsSource for Fixed {
    fn current(&self) -> WebsearchInterceptionSettings {
        self.0.clone()
    }
}

/// Interception on for `providers` (the default, `bedrock`, when `None`) with the tool `tavily`.
fn on(providers: Option<&[&str]>, loops: Option<u32>) -> WebsearchInterceptionSettings {
    WebsearchInterceptionSettings {
        enabled: true,
        enabled_providers: providers.map(|list| list.iter().map(|p| (*p).to_owned()).collect()),
        search_tool_name: Some("tavily".to_owned()),
        max_agentic_loops: loops,
    }
}

/// One search as the plugin asked for it: tool, query, part and slot.
type Asked = (String, String, u32, u16);

/// Answers each search from `answers`, then with one result; records every search asked.
#[derive(Default)]
struct Searches {
    answers: Mutex<VecDeque<Result<Value, WebSearchFailure>>>,
    asked: Mutex<Vec<Asked>>,
}

impl Searches {
    fn failing(failure: WebSearchFailure) -> Arc<Searches> {
        let searches = Searches::default();
        searches
            .answers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push_back(Err(failure));
        Arc::new(searches)
    }

    fn asked(&self) -> Vec<Asked> {
        self.asked
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

impl WebSearcher for Searches {
    fn search<'a>(
        &'a self,
        _ctx: &'a CallContextView,
        call: WebSearchCall<'a>,
    ) -> BoxFuture<'a, Result<Value, WebSearchFailure>> {
        self.asked
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((
                call.tool.to_owned(),
                call.query.to_owned(),
                call.part,
                call.slot.0,
            ));
        let answer = self
            .answers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pop_front()
            .unwrap_or_else(|| {
                Ok(json!([{ "title": "LiteLLM", "url": "https://litellm.ai", "snippet": "a gateway" }]))
            });
        Box::pin(std::future::ready(answer))
    }
}

fn plugin(
    settings: WebsearchInterceptionSettings,
    searches: &Arc<Searches>,
    rerun: &Arc<Rerun>,
) -> WebsearchInterceptionPlugin {
    WebsearchInterceptionPlugin::new(
        Arc::new(Fixed(settings)),
        Arc::clone(searches) as Arc<dyn WebSearcher>,
        Arc::clone(rerun) as Arc<dyn RerunModel>,
    )
}

fn org() -> Option<OrgId> {
    Some(OrgId::new(Ulid::new()))
}

/// The view of `request`, which arrived on the endpoint of `protocol`, for a call whose candidate
/// deployments are served by `providers`.
fn arrived_on(protocol: Protocol, request: Value, providers: &[&str]) -> CallContextView {
    let mut ctx = view_of(protocol, request, org());
    ctx.providers = providers.iter().map(|p| (*p).to_owned()).collect();
    ctx
}

/// [`arrived_on`] the Messages endpoint.
fn served_by(request: Value, providers: &[&str]) -> CallContextView {
    arrived_on(Protocol::Messages, request, providers)
}

fn native_messages_request() -> Value {
    json!({ "model": "claude", "max_tokens": 100,
        "messages": [{ "role": "user", "content": "what is litellm" }],
        "tools": [
            { "type": "web_search_20250305", "name": "web_search", "max_uses": 8 },
            { "name": "calc", "description": "adds", "input_schema": { "type": "object" } },
        ],
        "tool_choice": { "type": "tool", "name": "web_search" } })
}

/// A Messages request that already offers the gateway's tool, as `pre_call` leaves it.
fn converted_messages_request() -> Value {
    json!({ "model": "claude", "max_tokens": 100,
        "messages": [{ "role": "user", "content": "what is litellm" }],
        "tools": [web_search_tool(Wire::Messages)] })
}

fn search_turn(queries: &[&str]) -> Value {
    let calls: Vec<Value> = queries
        .iter()
        .enumerate()
        .map(|(i, query)| {
            json!({ "type": "tool_use", "id": format!("tu{i}"), "name": WEB_SEARCH_TOOL,
                "input": { "query": query } })
        })
        .collect();
    let mut content = vec![json!({ "type": "text", "text": "let me search" })];
    content.extend(calls);
    json!({ "id": "msg_1", "type": "message", "role": "assistant", "content": content,
        "stop_reason": "tool_use" })
}

fn final_turn() -> Value {
    json!({ "id": "msg_2", "type": "message", "role": "assistant",
        "content": [{ "type": "text", "text": "LiteLLM is a gateway" }], "stop_reason": "end_turn" })
}

async fn answered(
    plugin: &WebsearchInterceptionPlugin,
    ctx: &CallContextView,
    body: Value,
) -> (PluginAction, Value) {
    let mut out = ResponseView { status: 200, body };
    let outcome = plugin.post_call(ctx, &mut out).await.unwrap();
    (outcome.action, out.body)
}

#[test]
fn the_web_search_interception_subscribes_to_the_pre_and_post_call_hooks_only() {
    let plugin = plugin(on(None, None), &Arc::default(), &Arc::default());
    assert_eq!(plugin.id(), WEBSEARCH_PLUGIN_ID);
    assert_eq!(
        plugin.hooks(),
        HookSet {
            pre_call: true,
            post_call: true,
            ..HookSet::default()
        }
    );
}

#[tokio::test]
async fn a_native_web_search_tool_becomes_litellm_web_search_for_an_enabled_provider() {
    let plugin = plugin(on(None, None), &Arc::default(), &Arc::default());
    let mut ctx = served_by(native_messages_request(), &["bedrock"]);
    let outcome = plugin.pre_call(&mut ctx).await.unwrap();
    assert_eq!(outcome.action, PluginAction::Modify);
    assert_eq!(
        ctx.request["tools"],
        json!([
            web_search_tool(Wire::Messages),
            { "name": "calc", "description": "adds", "input_schema": { "type": "object" } },
        ])
    );
    assert_eq!(
        ctx.request["tool_choice"],
        json!({ "type": "tool", "name": WEB_SEARCH_TOOL }),
        "a forced native search is a forced search of the gateway's tool"
    );
}

#[tokio::test]
async fn a_web_search_tool_stays_unless_every_candidate_provider_is_enabled() {
    let cases = [
        (on(None, None), vec!["bedrock", "anthropic"]),
        (on(None, None), vec![]),
        (on(Some(&[]), None), vec!["bedrock"]),
        (
            WebsearchInterceptionSettings {
                enabled: false,
                ..on(None, None)
            },
            vec!["bedrock"],
        ),
    ];
    for (settings, providers) in cases {
        let plugin = plugin(settings, &Arc::default(), &Arc::default());
        let mut ctx = served_by(native_messages_request(), &providers);
        let outcome = plugin.pre_call(&mut ctx).await.unwrap();
        assert_eq!(outcome.action, PluginAction::Continue, "{providers:?}");
        assert_eq!(ctx.request, native_messages_request());
    }
    let plugin = plugin(on(None, None), &Arc::default(), &Arc::default());
    let client_tool = json!({ "model": "claude", "max_tokens": 10,
        "messages": [{ "role": "user", "content": "hi" }],
        "tools": [{ "name": "WebSearch", "input_schema": { "type": "object" } }] });
    let mut ctx = served_by(client_tool.clone(), &["bedrock"]);
    let outcome = plugin.pre_call(&mut ctx).await.unwrap();
    assert_eq!(outcome.action, PluginAction::Continue);
    assert_eq!(
        ctx.request, client_tool,
        "a client's own WebSearch tool stays the client's"
    );
}

#[tokio::test]
async fn a_streamed_request_with_a_web_search_tool_is_refused() {
    let plugin = plugin(on(None, None), &Arc::default(), &Arc::default());
    let mut request = native_messages_request();
    request["stream"] = json!(true);
    let mut ctx = served_by(request, &["bedrock"]);
    let outcome = plugin.pre_call(&mut ctx).await.unwrap();
    let PluginAction::Reject { status, code, .. } = outcome.action else {
        panic!("a streamed web search request must be refused");
    };
    assert_eq!(
        (status, code.as_str()),
        (400, "websearch_stream_unsupported")
    );
}

#[tokio::test]
async fn responses_and_chat_web_search_tools_are_converted_in_their_own_format() {
    let plugin = plugin(
        on(Some(&["openai"]), None),
        &Arc::default(),
        &Arc::default(),
    );
    let mut responses = arrived_on(
        Protocol::Responses,
        json!({ "model": "gpt", "input": "hi", "tools": [{ "type": "web_search_preview" }],
            "tool_choice": { "type": "web_search_preview" } }),
        &["openai"],
    );
    assert_eq!(
        plugin.pre_call(&mut responses).await.unwrap().action,
        PluginAction::Modify
    );
    assert_eq!(
        responses.request["tools"],
        json!([web_search_tool(Wire::Responses)])
    );
    assert_eq!(
        responses.request["tool_choice"],
        json!({ "type": "function", "name": WEB_SEARCH_TOOL })
    );
    let weather =
        json!({ "type": "function", "function": { "name": "weather", "parameters": {} } });
    let mut chat = arrived_on(
        Protocol::Chat,
        json!({ "model": "gpt", "messages": [{ "role": "user", "content": "hi" }],
            "tools": [{ "type": "web_search" }, weather] }),
        &["openai"],
    );
    assert_eq!(
        plugin.pre_call(&mut chat).await.unwrap().action,
        PluginAction::Modify
    );
    assert_eq!(
        chat.request["tools"],
        json!([web_search_tool(Wire::Chat), weather])
    );
}

/// A chat request of user messages alone, which reads like a Messages request but for its endpoint.
fn plain_chat_request() -> Value {
    json!({ "model": "gpt", "messages": [{ "role": "user", "content": "what is litellm" }],
        "tools": [{ "type": "web_search" }] })
}

#[tokio::test]
async fn a_chat_request_of_user_messages_alone_is_searched_for_by_the_gateway() {
    let searches = Arc::new(Searches::default());
    let rerun = Arc::new(Rerun::default());
    let done = json!({ "choices": [{ "index": 0, "finish_reason": "stop",
        "message": { "role": "assistant", "content": "done" } }] });
    rerun.push(Ok(done.clone()));
    let plugin = plugin(on(Some(&["openai"]), None), &searches, &rerun);
    let mut ctx = arrived_on(Protocol::Chat, plain_chat_request(), &["openai"]);

    let outcome = plugin.pre_call(&mut ctx).await.unwrap();

    assert_eq!(outcome.action, PluginAction::Modify);
    assert_eq!(ctx.request["tools"], json!([web_search_tool(Wire::Chat)]));
    let (action, body) = answered(&plugin, &ctx, chat_search_turn("litellm", false)).await;
    assert_eq!((action, body), (PluginAction::Modify, done));
    assert_eq!(
        searches.asked(),
        [("tavily".to_owned(), "litellm".to_owned(), 0, 2)]
    );
}

#[tokio::test]
async fn a_chat_request_of_user_messages_alone_stays_as_it_came_where_interception_is_off() {
    let off = WebsearchInterceptionSettings {
        enabled: false,
        ..on(Some(&["openai"]), None)
    };
    for settings in [off, on(Some(&["mistral"]), None)] {
        let plugin = plugin(settings, &Arc::default(), &Arc::default());
        let mut ctx = arrived_on(Protocol::Chat, plain_chat_request(), &["openai"]);
        let outcome = plugin.pre_call(&mut ctx).await.unwrap();
        assert_eq!(outcome.action, PluginAction::Continue);
        assert_eq!(ctx.request, plain_chat_request());
    }
}

/// The endpoint decides, not what the body resembles.
#[tokio::test]
async fn a_request_of_an_endpoint_without_answered_tools_is_left_alone() {
    let searches = Arc::new(Searches::default());
    let rerun = Arc::new(Rerun::default());
    let plugin = plugin(on(None, None), &searches, &rerun);
    for protocol in [Protocol::Interactions, Protocol::AssistantsRuns] {
        let mut ctx = arrived_on(protocol, native_messages_request(), &["bedrock"]);
        let outcome = plugin.pre_call(&mut ctx).await.unwrap();
        assert_eq!(outcome.action, PluginAction::Continue, "{protocol:?}");
        assert_eq!(ctx.request, native_messages_request());
        let offered = arrived_on(protocol, converted_messages_request(), &["bedrock"]);
        let (action, body) = answered(&plugin, &offered, search_turn(&["q"])).await;
        assert_eq!(
            (action, body),
            (PluginAction::Continue, search_turn(&["q"]))
        );
    }
    assert!(searches.asked().is_empty());
    assert!(rerun.requests().is_empty());
}

#[tokio::test]
async fn the_models_search_is_answered_with_the_configured_tool_and_the_model_is_asked_again() {
    let searches = Arc::new(Searches::default());
    let rerun = Arc::new(Rerun::default());
    rerun.push(Ok(final_turn()));
    let plugin = plugin(on(None, None), &searches, &rerun);
    let ctx = served_by(converted_messages_request(), &["bedrock"]);
    let (action, body) = answered(&plugin, &ctx, search_turn(&["what is litellm"])).await;
    assert_eq!(action, PluginAction::Modify);
    assert_eq!(body, final_turn());
    assert_eq!(
        searches.asked(),
        [("tavily".to_owned(), "what is litellm".to_owned(), 0, 2)],
        "the search of the first turn is booked as part 0 in the first search slot"
    );
    let requests = rerun.requests();
    assert_eq!(requests.len(), 1);
    let messages = requests[0]["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 3);
    assert_eq!(messages[1]["role"], "assistant");
    assert_eq!(
        messages[1]["content"],
        search_turn(&["what is litellm"])["content"]
    );
    assert_eq!(
        messages[2]["content"],
        json!([{ "type": "tool_result", "tool_use_id": "tu0",
            "content": "Title: LiteLLM\nURL: https://litellm.ai\nSnippet: a gateway",
            "is_error": false }])
    );
}

#[tokio::test]
async fn the_searches_of_one_turn_have_slots_of_their_own_and_the_next_turn_its_part() {
    let searches = Arc::new(Searches::default());
    let rerun = Arc::new(Rerun::default());
    rerun.push(Ok(search_turn(&["third"])));
    rerun.push(Ok(final_turn()));
    let plugin = plugin(on(None, None), &searches, &rerun);
    let ctx = served_by(converted_messages_request(), &["bedrock"]);
    let (_, body) = answered(&plugin, &ctx, search_turn(&["first", "second"])).await;
    assert_eq!(body, final_turn());
    let booked: Vec<(u32, u16)> = searches
        .asked()
        .into_iter()
        .map(|(_, _, part, slot)| (part, slot))
        .collect();
    assert_eq!(booked, [(0, 2), (0, 3), (1, 2)]);
}

#[tokio::test]
async fn a_search_the_caller_may_not_use_or_pay_for_fails_the_call_closed() {
    for (failure, status, code) in [
        (WebSearchFailure::NotAllowed, 403, "search_tool_not_allowed"),
        (WebSearchFailure::BudgetDenied, 402, "budget_exceeded"),
        (WebSearchFailure::Unpriced, 409, "search_tool_unpriced"),
        (WebSearchFailure::Unavailable, 503, "search_unavailable"),
        (WebSearchFailure::Cancelled, 499, "cancelled"),
    ] {
        let rerun = Arc::new(Rerun::default());
        let plugin = plugin(on(None, None), &Searches::failing(failure), &rerun);
        let ctx = served_by(converted_messages_request(), &["bedrock"]);
        let (action, _) = answered(&plugin, &ctx, search_turn(&["q"])).await;
        let PluginAction::Reject {
            status: got,
            code: named,
            ..
        } = action
        else {
            panic!("{failure:?} must refuse the call");
        };
        assert_eq!((got, named.as_str()), (status, code), "{failure:?}");
        assert!(
            rerun.requests().is_empty(),
            "nothing is asked of the model after {failure:?}"
        );
    }
}

#[tokio::test]
async fn a_provider_failure_a_rate_limit_a_refused_query_and_a_missing_query_are_told_to_the_model()
{
    for (failure, told) in [
        (WebSearchFailure::Upstream, "Search failed: unavailable"),
        (
            WebSearchFailure::RateLimited,
            "Search failed: too_many_requests",
        ),
        (
            WebSearchFailure::Invalid,
            "Search failed: invalid_tool_input",
        ),
    ] {
        let rerun = Arc::new(Rerun::default());
        rerun.push(Ok(final_turn()));
        let plugin = plugin(on(None, None), &Searches::failing(failure), &rerun);
        let ctx = served_by(converted_messages_request(), &["bedrock"]);
        let (action, body) = answered(&plugin, &ctx, search_turn(&["q"])).await;
        assert_eq!(action, PluginAction::Modify, "{failure:?}");
        assert_eq!(body, final_turn());
        let result = &rerun.requests()[0]["messages"][2]["content"][0];
        assert_eq!(result["content"], told);
        assert_eq!(result["is_error"], true);
    }
    let searches = Arc::new(Searches::default());
    let rerun = Arc::new(Rerun::default());
    let plugin = plugin(on(None, None), &searches, &rerun);
    let ctx = served_by(converted_messages_request(), &["bedrock"]);
    let mut empty = search_turn(&["x"]);
    empty["content"][1]["input"] = json!({ "query": "  " });
    answered(&plugin, &ctx, empty).await;
    assert!(
        searches.asked().is_empty(),
        "a call without a query searches nothing"
    );
    assert_eq!(
        rerun.requests()[0]["messages"][2]["content"][0]["content"],
        "No search query provided"
    );
}

#[tokio::test]
async fn at_the_loop_ceiling_the_turn_ends_without_the_gateways_tool_call() {
    let searches = Arc::new(Searches::default());
    let rerun = Arc::new(Rerun::default());
    rerun.push(Ok(search_turn(&["again, differently"])));
    let plugin = plugin(on(None, Some(1)), &searches, &rerun);
    let ctx = served_by(converted_messages_request(), &["bedrock"]);
    let (action, body) = answered(&plugin, &ctx, search_turn(&["first"])).await;
    assert_eq!(action, PluginAction::Modify);
    assert_eq!(
        rerun.requests().len(),
        1,
        "one follow-up call at a ceiling of one"
    );
    assert_eq!(searches.asked().len(), 1);
    assert_eq!(
        body["content"],
        json!([{ "type": "text", "text": "let me search" }]),
        "the client never declared the gateway's tool, so its call is removed"
    );
    assert_eq!(body["stop_reason"], "end_turn");
}

#[tokio::test]
async fn a_repeated_search_ends_the_turn() {
    let searches = Arc::new(Searches::default());
    let rerun = Arc::new(Rerun::default());
    rerun.push(Ok(search_turn(&["same"])));
    let plugin = plugin(on(None, None), &searches, &rerun);
    let ctx = served_by(converted_messages_request(), &["bedrock"]);
    let (_, body) = answered(&plugin, &ctx, search_turn(&["same"])).await;
    assert_eq!(
        searches.asked().len(),
        1,
        "the repeated search is not run again"
    );
    assert_eq!(rerun.requests().len(), 1);
    assert_eq!(body["stop_reason"], "end_turn");
}

#[tokio::test]
async fn a_failed_follow_up_call_fails_the_call() {
    let rerun = Arc::new(Rerun::default());
    rerun.push(Err(RerunFailure::BudgetDenied));
    let plugin = plugin(on(None, None), &Arc::default(), &rerun);
    let ctx = served_by(converted_messages_request(), &["bedrock"]);
    let (action, _) = answered(&plugin, &ctx, search_turn(&["q"])).await;
    let PluginAction::Reject { status, .. } = action else {
        panic!("a refused follow-up call must refuse the call");
    };
    assert_eq!(status, 402);
}

#[tokio::test]
async fn chat_searches_are_answered_as_tool_messages() {
    let searches = Arc::new(Searches::default());
    let rerun = Arc::new(Rerun::default());
    let done = json!({ "choices": [{ "index": 0, "finish_reason": "stop",
        "message": { "role": "assistant", "content": "done" } }] });
    rerun.push(Ok(done.clone()));
    let plugin = plugin(on(Some(&["openai"]), None), &searches, &rerun);
    let ctx = arrived_on(
        Protocol::Chat,
        json!({ "model": "gpt", "messages": [{ "role": "user", "content": "hi" }],
            "tools": [web_search_tool(Wire::Chat)] }),
        &["openai"],
    );
    let turn = json!({ "choices": [{ "index": 0, "finish_reason": "tool_calls",
        "message": { "role": "assistant", "content": null, "tool_calls": [{ "id": "c1",
            "type": "function", "function": { "name": WEB_SEARCH_TOOL,
            "arguments": "{\"query\":\"q\"}" } }] } }] });
    let (_, body) = answered(&plugin, &ctx, turn).await;
    assert_eq!(body, done);
    let messages = rerun.requests()[0]["messages"].as_array().unwrap().clone();
    assert_eq!(messages.last().unwrap()["role"], "tool");
    assert_eq!(messages.last().unwrap()["tool_call_id"], "c1");
}

#[tokio::test]
async fn a_response_without_a_search_or_a_request_without_the_tool_is_left_alone() {
    let searches = Arc::new(Searches::default());
    let rerun = Arc::new(Rerun::default());
    let plugin = plugin(on(None, None), &searches, &rerun);
    let ctx = served_by(converted_messages_request(), &["bedrock"]);
    let (action, body) = answered(&plugin, &ctx, final_turn()).await;
    assert_eq!((action, body), (PluginAction::Continue, final_turn()));
    let untouched = served_by(native_messages_request(), &["bedrock"]);
    let (action, _) = answered(&plugin, &untouched, search_turn(&["q"])).await;
    assert_eq!(
        action,
        PluginAction::Continue,
        "the gateway's tool was never offered"
    );
    let elsewhere = served_by(converted_messages_request(), &["openai"]);
    let (action, _) = answered(&plugin, &elsewhere, search_turn(&["q"])).await;
    assert_eq!(
        action,
        PluginAction::Continue,
        "interception is off for this provider"
    );
    assert!(searches.asked().is_empty());
    assert!(rerun.requests().is_empty());
}

#[test]
fn the_web_search_interception_comes_last_in_the_chain_and_fails_closed() {
    let bindings = gateway_bindings(GatewayPluginParts::<SharedRunner<Runs>> {
        compression: None,
        skills: None,
        interception: None,
        websearch: Some(WebsearchParts {
            settings: Arc::new(Fixed(on(None, None))),
            searcher: Arc::new(Searches::default()),
            rerun: Arc::new(Rerun::default()),
            timeout: Duration::from_secs(300),
        }),
    });
    assert_eq!(bindings.len(), 1);
    assert_eq!(bindings[0].plugin.id(), WEBSEARCH_PLUGIN_ID);
    assert_eq!(bindings[0].failure_mode, FailureMode::FailClosed);
    assert_eq!(bindings[0].mode, PluginMode::Blocking);
    assert_eq!(bindings[0].timeout, Duration::from_secs(300));
}

/// Records the providers each `pre_call` sees and refuses the call, so nothing goes upstream.
struct SeesProviders(Arc<Mutex<Vec<Vec<String>>>>);

impl Plugin for SeesProviders {
    fn id(&self) -> &str {
        "sees_providers"
    }

    fn hooks(&self) -> HookSet {
        HookSet {
            pre_call: true,
            ..HookSet::default()
        }
    }

    fn pre_call<'a>(&'a self, ctx: &'a mut CallContextView) -> BoxFuture<'a, PluginResult> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(ctx.providers.clone());
        Box::pin(std::future::ready(Ok(PluginOutcome::reject(
            451,
            "seen".to_owned(),
            "seen".to_owned(),
            None,
        ))))
    }
}

/// Ruling 262 (1): a plugin learns the providers of the deployments the call may be served by,
/// sorted and without repeats, before the router picks one.
#[tokio::test]
async fn a_plugin_sees_the_providers_of_the_groups_deployments() {
    bounded(async {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let binding = PluginBinding {
            plugin: Arc::new(SeesProviders(Arc::clone(&seen))),
            failure_mode: FailureMode::FailClosed,
            timeout: Duration::from_secs(5),
            mode: PluginMode::Blocking,
            requires_full_response: false,
            full_buffer_limit: None,
            during: DuringScope::PerAttempt,
        };
        let mut rig = Rig::open_full(
            "websearch_plugin_providers",
            Setup::default(),
            false,
            vec![binding],
        )
        .await;
        let group = rig
            .group("mixed", ModelGroupKind::Exact, GroupPolicy::default())
            .await;
        rig.deployment(group, "openai", closed_base(), "gpt-4o")
            .await;
        rig.deployment(group, "mistral", closed_base(), "mistral-small-latest")
            .await;
        rig.deployment(group, "openai", closed_base(), "gpt-4o-mini")
            .await;
        rig.publish().await;
        let outcome = rig
            .call(
                json!({ "model": "mixed", "max_tokens": 5,
                    "messages": [{ "role": "user", "content": "hi" }] }),
                &[],
            )
            .await;
        assert!(
            matches!(
                &outcome,
                Err(AppError::Plugin(PluginRejection::Rejected {
                    status: 451,
                    ..
                }))
            ),
            "{:?}",
            outcome.err()
        );
        assert_eq!(
            *seen.lock().unwrap_or_else(PoisonError::into_inner),
            [vec!["mistral".to_owned(), "openai".to_owned()]]
        );
        rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn a_request_that_already_offers_the_gateways_tool_is_left_as_it_is() {
    let plugin = plugin(
        on(Some(&["openai"]), None),
        &Arc::default(),
        &Arc::default(),
    );
    let weather = json!({ "type": "function", "name": "weather", "parameters": {} });
    let responses = json!({ "model": "gpt", "input": "hi",
        "tools": [web_search_tool(Wire::Responses), weather] });
    let mut ctx = arrived_on(Protocol::Responses, responses.clone(), &["openai"]);
    assert_eq!(
        plugin.pre_call(&mut ctx).await.unwrap().action,
        PluginAction::Continue
    );
    assert_eq!(
        ctx.request, responses,
        "nothing to convert, nothing changed"
    );
}

#[tokio::test]
async fn a_forced_choice_follows_the_converted_tool_and_a_choice_of_a_kept_tool_stays() {
    let plugin = plugin(
        on(Some(&["openai", "bedrock"]), None),
        &Arc::default(),
        &Arc::default(),
    );
    let weather =
        json!({ "type": "function", "function": { "name": "weather", "parameters": {} } });
    let mut chat = arrived_on(
        Protocol::Chat,
        json!({ "model": "gpt", "messages": [{ "role": "user", "content": "hi" }],
            "tools": [{ "type": "web_search" }, weather],
            "tool_choice": { "type": "function", "function": { "name": "web_search" } } }),
        &["openai"],
    );
    assert_eq!(
        plugin.pre_call(&mut chat).await.unwrap().action,
        PluginAction::Modify
    );
    assert_eq!(
        chat.request["tool_choice"],
        json!({ "type": "function", "function": { "name": WEB_SEARCH_TOOL } }),
        "a forced chat web search is a forced search of the gateway's tool"
    );
    for choice in [
        json!({ "type": "tool", "name": "calc" }),
        json!({ "type": "auto" }),
    ] {
        let mut request = native_messages_request();
        request["tool_choice"] = choice.clone();
        let mut ctx = served_by(request, &["bedrock"]);
        assert_eq!(
            plugin.pre_call(&mut ctx).await.unwrap().action,
            PluginAction::Modify,
            "the native tool is still converted"
        );
        assert_eq!(
            ctx.request["tool_choice"], choice,
            "a choice that names an offered tool or none stays"
        );
    }
}

#[tokio::test]
async fn results_that_are_not_a_list_of_hits_are_told_to_the_model_as_they_came() {
    for (results, told) in [
        (
            json!({ "answer": "a gateway" }),
            r#"results={"answer":"a gateway"}"#,
        ),
        (json!([]), "results=[]"),
    ] {
        let searches = Arc::new(Searches::default());
        searches
            .answers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push_back(Ok(results));
        let rerun = Arc::new(Rerun::default());
        rerun.push(Ok(final_turn()));
        let plugin = plugin(on(None, None), &searches, &rerun);
        let ctx = served_by(converted_messages_request(), &["bedrock"]);
        answered(&plugin, &ctx, search_turn(&["q"])).await;
        let result = &rerun.requests()[0]["messages"][2]["content"][0];
        assert_eq!(result["content"], told);
        assert_eq!(result["is_error"], false);
    }
}

#[tokio::test]
async fn a_model_call_that_fails_after_a_search_fails_the_call_502() {
    let rerun = Arc::new(Rerun::default());
    rerun.push(Err(RerunFailure::Failed));
    let plugin = plugin(on(None, None), &Arc::default(), &rerun);
    let ctx = served_by(converted_messages_request(), &["bedrock"]);
    let (action, _) = answered(&plugin, &ctx, search_turn(&["q"])).await;
    let PluginAction::Reject { status, code, .. } = action else {
        panic!("a failed follow-up call must refuse the call");
    };
    assert_eq!((status, code.as_str()), (502, "web_search_followup_failed"));
}

/// A Messages turn that calls the search with `query` and the client's own tool `calc`.
fn mixed_turn(query: &str) -> Value {
    json!({ "id": "msg_1", "type": "message", "role": "assistant", "stop_reason": "tool_use",
        "content": [
            { "type": "tool_use", "id": "tu0", "name": WEB_SEARCH_TOOL, "input": { "query": query } },
            { "type": "tool_use", "id": "tu1", "name": "calc", "input": { "a": 1 } },
        ] })
}

#[tokio::test]
async fn another_tools_call_in_a_search_turn_is_told_it_is_not_handled_and_kept_at_the_ceiling() {
    let searches = Arc::new(Searches::default());
    let rerun = Arc::new(Rerun::default());
    rerun.push(Ok(mixed_turn("again")));
    let plugin = plugin(on(None, Some(1)), &searches, &rerun);
    let ctx = served_by(converted_messages_request(), &["bedrock"]);
    let (action, body) = answered(&plugin, &ctx, mixed_turn("first")).await;
    assert_eq!(action, PluginAction::Modify);
    assert_eq!(
        searches.asked(),
        [("tavily".to_owned(), "first".to_owned(), 0, 2)],
        "only the search call is searched, in the first search slot"
    );
    assert_eq!(
        rerun.requests()[0]["messages"][2]["content"],
        json!([
            { "type": "tool_result", "tool_use_id": "tu0",
              "content": "Title: LiteLLM\nURL: https://litellm.ai\nSnippet: a gateway",
              "is_error": false },
            { "type": "tool_result", "tool_use_id": "tu1",
              "content": "Tool 'calc' not handled", "is_error": false },
        ])
    );
    assert_eq!(
        body["content"],
        json!([{ "type": "tool_use", "id": "tu1", "name": "calc", "input": { "a": 1 } }]),
        "at the ceiling only the gateway's call is removed"
    );
    assert_eq!(
        body["stop_reason"], "tool_use",
        "the client still has its own call to answer"
    );
}

#[tokio::test]
async fn a_turn_that_calls_only_the_clients_tools_is_handed_back_untouched() {
    let searches = Arc::new(Searches::default());
    let rerun = Arc::new(Rerun::default());
    let plugin = plugin(on(None, None), &searches, &rerun);
    let ctx = served_by(converted_messages_request(), &["bedrock"]);
    let turn = json!({ "id": "msg_1", "type": "message", "role": "assistant",
        "stop_reason": "tool_use",
        "content": [{ "type": "tool_use", "id": "tu1", "name": "calc", "input": {} }] });
    let (action, body) = answered(&plugin, &ctx, turn.clone()).await;
    assert_eq!((action, body), (PluginAction::Continue, turn));
    assert!(searches.asked().is_empty());
    assert!(rerun.requests().is_empty());
}

/// A chat turn calling the search with `query`, and the client's `weather` tool when `with_weather`.
fn chat_search_turn(query: &str, with_weather: bool) -> Value {
    let mut calls = vec![json!({ "id": "c1", "type": "function",
        "function": { "name": WEB_SEARCH_TOOL, "arguments": json!({ "query": query }).to_string() } })];
    if with_weather {
        calls.push(json!({ "id": "c2", "type": "function",
            "function": { "name": "weather", "arguments": "{}" } }));
    }
    json!({ "choices": [{ "index": 0, "finish_reason": "tool_calls",
        "message": { "role": "assistant", "content": null, "tool_calls": calls } }] })
}

#[tokio::test]
async fn a_chat_turn_at_the_ceiling_drops_the_gateways_calls_and_stops_unless_the_client_has_calls()
{
    let (logs, _guard) = capture_logs();
    let ctx = arrived_on(
        Protocol::Chat,
        json!({ "model": "gpt", "messages": [{ "role": "user", "content": "hi" }],
            "tools": [web_search_tool(Wire::Chat)] }),
        &["openai"],
    );
    let rerun = Arc::new(Rerun::default());
    rerun.push(Ok(chat_search_turn("again", false)));
    let stops = plugin(on(Some(&["openai"]), Some(1)), &Arc::default(), &rerun);
    let (action, body) = answered(&stops, &ctx, chat_search_turn("first", false)).await;
    assert_eq!(action, PluginAction::Modify);
    assert_eq!(
        body["choices"][0],
        json!({ "index": 0, "finish_reason": "stop",
            "message": { "role": "assistant", "content": null } }),
        "no call left: the turn stops"
    );
    let logged = logs.text();
    assert!(logged.contains("web_search_loop_ended"), "{logged}");

    let rerun = Arc::new(Rerun::default());
    rerun.push(Ok(chat_search_turn("again", true)));
    let keeps = plugin(on(Some(&["openai"]), Some(1)), &Arc::default(), &rerun);
    let (_, body) = answered(&keeps, &ctx, chat_search_turn("first", false)).await;
    assert_eq!(body["choices"][0]["finish_reason"], "tool_calls");
    assert_eq!(
        body["choices"][0]["message"]["tool_calls"],
        json!([{ "id": "c2", "type": "function",
            "function": { "name": "weather", "arguments": "{}" } }]),
        "the client's own call stays for the client to answer"
    );
}

/// A Responses turn calling the search with `query`.
fn responses_search_turn(query: &str) -> Value {
    json!({ "id": "resp_1", "object": "response", "output": [
        { "type": "function_call", "call_id": "fc1", "name": WEB_SEARCH_TOOL,
          "arguments": json!({ "query": query }).to_string() },
    ] })
}

#[tokio::test]
async fn a_responses_search_is_answered_and_at_the_ceiling_its_call_is_dropped() {
    let searches = Arc::new(Searches::default());
    let rerun = Arc::new(Rerun::default());
    rerun.push(Ok(responses_search_turn("again")));
    let plugin = plugin(on(Some(&["openai"]), Some(1)), &searches, &rerun);
    let ctx = arrived_on(
        Protocol::Responses,
        json!({ "model": "gpt", "input": "hi", "tools": [web_search_tool(Wire::Responses)] }),
        &["openai"],
    );
    let (action, body) = answered(&plugin, &ctx, responses_search_turn("first")).await;
    assert_eq!(action, PluginAction::Modify);
    assert_eq!(
        searches.asked(),
        [("tavily".to_owned(), "first".to_owned(), 0, 2)]
    );
    assert_eq!(
        rerun.requests().len(),
        1,
        "one follow-up call at a ceiling of one"
    );
    assert_eq!(
        body,
        json!({ "id": "resp_1", "object": "response", "output": [] }),
        "the client never declared the gateway's tool, so its call is removed"
    );
}

#[tokio::test]
async fn the_settings_of_the_configuration_snapshot_decide_the_conversion() {
    bounded(async {
        let snapshot = World::new().publish().await;
        let plugin = WebsearchInterceptionPlugin::new(
            Arc::new(snapshot) as Arc<dyn WebsearchSettingsSource>,
            Arc::new(Searches::default()),
            Arc::new(Rerun::default()),
        );
        let mut ctx = served_by(native_messages_request(), &["bedrock"]);
        assert_eq!(
            plugin.pre_call(&mut ctx).await.unwrap().action,
            PluginAction::Continue
        );
        assert_eq!(
            ctx.request,
            native_messages_request(),
            "interception is off in a snapshot that never turned it on"
        );
    })
    .await;
}
