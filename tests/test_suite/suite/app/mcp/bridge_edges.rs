//! The LLM tool bridge beyond `bridge`: the gateway routes a request tool can name, the
//! `allowed_tools` filter, a failing catalog, and what the model reads back for a call whose
//! arguments, outcome or failure is not a plain text answer.

use std::collections::VecDeque;
use std::sync::Mutex;

use futures_util::future::BoxFuture;
use litellm_app::admission::AdmissionFailure;
use litellm_app::mcp::McpPrincipal;
use litellm_app::mcp::bridge::{
    BridgeError, DEFAULT_MAX_ROUNDS, Expanded, LoopConfig, ModelReply, RoundFailure, RoundModel,
    RoundUsage, StopReason, expand, gateway_scope, run_loop,
};
use litellm_app::mcp::call::{
    McpCallError, Reauthorize, ToolCallOutcome, ToolCallRequest, ToolUsage,
};
use litellm_app::mcp::catalog::CatalogTool;
use litellm_app::mcp::features::{FeatureError, ToolCatalog, ToolInvoker};
use litellm_domain::ids::{McpServerId, McpToolId};
use litellm_domain::mcp::outcome::ServerOutcome;
use litellm_domain::mcp::permission::TriState;
use litellm_domain::mcp::session::RouteScope;
use litellm_domain::money::Money;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use ulid::Ulid;

use super::features::mcp_principal;

const GATEWAY: &str = "https://gw.example.com";
const MAX_TOOL_RESULT_BYTES: usize = 256 * 1024;

/// The tools every scope lists, or the failure the catalog is scripted to answer with.
struct Catalog(Result<Vec<CatalogTool>, FeatureError>);

impl Catalog {
    fn of(names: &[&str]) -> Catalog {
        Catalog(Ok(names
            .iter()
            .map(|name| CatalogTool {
                server: McpServerId::new(Ulid::new()),
                name: (*name).to_owned(),
                description: None,
                input_schema: json!({"type": "object"}),
            })
            .collect()))
    }
}

impl ToolCatalog for Catalog {
    fn all_tools<'a>(
        &'a self,
        _: &'a McpPrincipal,
        _: &'a RouteScope,
    ) -> BoxFuture<'a, Result<Vec<CatalogTool>, FeatureError>> {
        Box::pin(async move { self.0.clone() })
    }
}

/// Answers every call with one scripted result and records the calls it got.
struct Invoker {
    answer: Result<ToolCallOutcome, McpCallError>,
    calls: Mutex<Vec<ToolCallRequest>>,
}

impl Invoker {
    fn new(answer: Result<ToolCallOutcome, McpCallError>) -> Invoker {
        Invoker {
            answer,
            calls: Mutex::new(Vec::new()),
        }
    }
}

impl ToolInvoker for Invoker {
    fn invoke<'a>(
        &'a self,
        _: &'a McpPrincipal,
        _: &'a RouteScope,
        request: ToolCallRequest,
        _: CancellationToken,
    ) -> BoxFuture<'a, Result<ToolCallOutcome, McpCallError>> {
        Box::pin(async move {
            self.calls.lock().unwrap().push(request);
            self.answer.clone()
        })
    }
}

fn outcome(content: Value, is_error: bool) -> ToolCallOutcome {
    ToolCallOutcome {
        content,
        is_error,
        usage: ToolUsage {
            server: McpServerId::new(Ulid::new()),
            tool: McpToolId::new(Ulid::new()),
            calls: 1,
            cost: Money::ZERO,
        },
        diagnostics: None,
        stopped_by: None,
    }
}

/// The model's rounds in order; past the script it answers without tools.
struct Script(Mutex<VecDeque<Result<ModelReply, RoundFailure>>>);

impl Script {
    fn new(replies: Vec<Result<ModelReply, RoundFailure>>) -> Script {
        Script(Mutex::new(replies.into()))
    }
}

impl RoundModel for Script {
    fn round<'a>(
        &'a self,
        _: u32,
        _: &'a [Value],
        _: &'a [Value],
    ) -> BoxFuture<'a, Result<ModelReply, RoundFailure>> {
        Box::pin(async move {
            self.0.lock().unwrap().pop_front().unwrap_or_else(|| {
                Ok(ModelReply {
                    message: json!({"role": "assistant", "content": "done"}),
                    usage: RoundUsage::default(),
                })
            })
        })
    }
}

fn calling(name: &str, arguments: &str) -> Result<ModelReply, RoundFailure> {
    Ok(ModelReply {
        message: json!({
            "role": "assistant",
            "content": null,
            "tool_calls": [{
                "id": "call-1",
                "type": "function",
                "function": {"name": name, "arguments": arguments},
            }],
        }),
        usage: RoundUsage {
            prompt_tokens: 3,
            completion_tokens: 2,
        },
    })
}

async fn auto_expanded(names: &[&str]) -> Expanded {
    expand(
        &Catalog::of(names),
        &mcp_principal(TriState::Inherit),
        GATEWAY,
        &[json!({"type": "mcp", "server_url": "litellm_proxy", "require_approval": "never"})],
    )
    .await
    .unwrap()
}

/// Runs one loop in which the model calls `lookup` with `arguments` once, and returns the tool
/// message the model read back and how many calls reached the pipeline.
async fn tool_reply(invoker: &Invoker, arguments: &str) -> (String, usize) {
    let expanded = auto_expanded(&["lookup"]).await;
    let model = Script::new(vec![calling("lookup", arguments)]);
    let outcome = run_loop(
        &model,
        invoker,
        &mcp_principal(TriState::Inherit),
        &expanded,
        vec![json!({"role": "user", "content": "go"})],
        LoopConfig::default(),
        &CancellationToken::new(),
    )
    .await;
    assert_eq!(outcome.stop, StopReason::Completed);
    let reply = outcome
        .messages
        .iter()
        .find(|message| message["role"] == "tool")
        .expect("one tool message");
    assert_eq!(reply["tool_call_id"], "call-1");
    let content = reply["content"].as_str().unwrap().to_owned();
    (content, invoker.calls.lock().unwrap().len())
}

#[test]
fn the_default_loop_runs_the_default_number_of_rounds() {
    assert_eq!(LoopConfig::default().max_rounds, DEFAULT_MAX_ROUNDS);
}

#[test]
fn a_gateway_url_names_the_aggregate_or_one_server_and_nothing_else() {
    let mcp = |url: &str| json!({"type": "mcp", "server_url": url});
    assert_eq!(
        gateway_scope(&mcp("https://gw.example.com/mcp"), GATEWAY),
        Some(RouteScope::Aggregate)
    );
    assert_eq!(
        gateway_scope(
            &mcp("https://gw.example.com/mcp?x=1"),
            &format!("{GATEWAY}/")
        ),
        Some(RouteScope::Aggregate)
    );
    assert_eq!(
        gateway_scope(&mcp("https://gw.example.com/mcp/github"), GATEWAY),
        Some(RouteScope::Server("github".to_owned()))
    );
    for other in [
        "https://gw.example.com/mcp/github/tools",
        "https://gw.example.com/mcp/",
        "https://gw.example.com/v1/chat",
        "https://elsewhere.example.com/mcp",
        "litellm_proxy/mcp/",
    ] {
        assert_eq!(gateway_scope(&mcp(other), GATEWAY), None, "{other}");
    }
    assert_eq!(
        gateway_scope(
            &json!({"type": "function", "server_url": "litellm_proxy"}),
            GATEWAY
        ),
        None
    );
}

#[tokio::test]
async fn a_catalog_that_cannot_list_fails_the_expansion() {
    for failure in [FeatureError::Catalog, FeatureError::Store] {
        let error = expand(
            &Catalog(Err(failure.clone())),
            &mcp_principal(TriState::Inherit),
            GATEWAY,
            &[json!({"type": "mcp", "server_url": "litellm_proxy"})],
        )
        .await
        .unwrap_err();
        assert_eq!(error, BridgeError::Catalog, "{failure:?}");
    }
}

#[tokio::test]
async fn allowed_tools_keeps_only_the_named_tools_of_an_entry() {
    let expanded = expand(
        &Catalog::of(&["search", "delete_everything", "read"]),
        &mcp_principal(TriState::Inherit),
        GATEWAY,
        &[json!({
            "type": "mcp",
            "server_url": "litellm_proxy",
            "allowed_tools": ["search", "read"],
        })],
    )
    .await
    .unwrap();
    let names: Vec<&str> = expanded
        .tools
        .iter()
        .map(|tool| tool.tool_name.as_str())
        .collect();
    assert_eq!(names, ["search", "read"]);
}

#[tokio::test]
async fn a_call_to_a_client_function_named_at_the_top_level_is_left_to_the_client() {
    let mut expanded = auto_expanded(&["lookup"]).await;
    expanded
        .passthrough
        .push(json!({"type": "function", "name": "client_fn", "parameters": {}}));
    let invoker = Invoker::new(Err(McpCallError::Internal));
    let model = Script::new(vec![calling("client_fn", "{}")]);
    let outcome = run_loop(
        &model,
        &invoker,
        &mcp_principal(TriState::Inherit),
        &expanded,
        vec![json!({"role": "user", "content": "go"})],
        LoopConfig::default(),
        &CancellationToken::new(),
    )
    .await;
    assert_eq!(outcome.stop, StopReason::ClientAction);
    assert!(invoker.calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_cancelled_model_round_stops_the_loop_as_cancelled() {
    let expanded = auto_expanded(&["lookup"]).await;
    let invoker = Invoker::new(Err(McpCallError::Internal));
    let model = Script::new(vec![calling("lookup", "{}"), Err(RoundFailure::Cancelled)]);
    let outcome = run_loop(
        &model,
        &invoker,
        &mcp_principal(TriState::Inherit),
        &expanded,
        vec![json!({"role": "user", "content": "go"})],
        LoopConfig::default(),
        &CancellationToken::new(),
    )
    .await;
    assert_eq!(outcome.stop, StopReason::Cancelled);
    assert_eq!(
        outcome.rounds.len(),
        1,
        "the round before the failure is kept"
    );
}

#[tokio::test]
async fn arguments_that_are_not_a_json_object_never_reach_the_pipeline() {
    let invoker = Invoker::new(Ok(outcome(json!({"content": []}), false)));
    for arguments in ["[1, 2]", "not json", "\"text\""] {
        let (content, calls) = tool_reply(&invoker, arguments).await;
        assert_eq!(
            content, "error: the arguments are not a JSON object",
            "{arguments}"
        );
        assert_eq!(calls, 0, "{arguments}");
    }
}

#[tokio::test]
async fn an_error_outcome_with_non_text_parts_reads_back_as_an_error_with_placeholders() {
    let invoker = Invoker::new(Ok(outcome(
        json!({"content": [
            {"type": "image", "data": "aGk=", "mimeType": "image/png"},
            {"type": "text", "text": "quota exceeded"},
        ]}),
        true,
    )));
    let (content, calls) = tool_reply(&invoker, "{}").await;
    assert_eq!(content, "error: [non-text content]\nquota exceeded");
    assert_eq!(calls, 1);
}

#[tokio::test]
async fn an_oversized_result_is_clipped_at_a_character_boundary_and_marked() {
    // One ASCII byte then two-byte characters: the byte limit falls inside a character.
    let text = format!("a{}", "é".repeat(MAX_TOOL_RESULT_BYTES / 2));
    let invoker = Invoker::new(Ok(outcome(
        json!({"content": [{"type": "text", "text": text}]}),
        false,
    )));
    let (content, _) = tool_reply(&invoker, "{}").await;
    let kept = content
        .strip_suffix("\n[truncated]")
        .expect("the clipped result is marked");
    assert_eq!(kept.len(), MAX_TOOL_RESULT_BYTES - 1);
    assert!(text.starts_with(kept));
}

#[tokio::test]
async fn each_pipeline_failure_reads_back_as_its_fixed_text_without_upstream_words() {
    let server = McpServerId::new(Ulid::new());
    let cases = [
        (McpCallError::UnknownTool, "error: unknown tool"),
        (McpCallError::Ambiguous, "error: unknown tool"),
        (
            McpCallError::Admission(AdmissionFailure::NotReady),
            "error: the call was not admitted",
        ),
        (McpCallError::PolicyDenied, "error: the tool is not allowed"),
        (
            McpCallError::ApprovalRequired,
            "error: the tool is not allowed",
        ),
        (
            McpCallError::Unauthorized {
                server,
                reauthorize: Reauthorize::Unstated,
            },
            "error: the tool needs authorization",
        ),
        (
            McpCallError::SetupRequired { server },
            "error: the tool needs authorization",
        ),
        (
            McpCallError::ServerUnavailable(ServerOutcome::Timeout),
            "error: the tool is unavailable",
        ),
        (
            McpCallError::PolicyUnavailable,
            "error: the tool is unavailable",
        ),
        (McpCallError::Internal, "error: the tool is unavailable"),
    ];
    for (error, expected) in cases {
        let invoker = Invoker::new(Err(error.clone()));
        let (content, calls) = tool_reply(&invoker, "{\"q\": 1}").await;
        assert_eq!(content, expected, "{error:?}");
        assert_eq!(calls, 1, "{error:?}");
    }
}
