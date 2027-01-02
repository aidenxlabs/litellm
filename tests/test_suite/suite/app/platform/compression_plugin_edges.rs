//! The `compression_interception` plugin at its edges: the requests it leaves alone, the
//! collaborators that fail without failing the request, and the retrieval loop's refusals.
//!
//! D2 exception: the store, the sealer, the retention source and the tokenizer are the typed
//! stand-ins of `app::platform::compression`; the rerun model, the embedders, the failing
//! tokenizer and the failing retention source are typed stand-ins that answer what each case
//! needs.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use futures_util::future::BoxFuture;
use litellm_app::UlidGen;
use litellm_app::platform::compression::{
    CompressionConfig, CompressionDeps, CompressionPlugin, EmbedFailure, PLUGIN_ID, SavingsSink,
    ScoreEmbedder,
};
use litellm_app::plugins::rerun::{RerunFailure, RerunModel};
use litellm_domain::cache::RetentionLimits;
use litellm_domain::ids::{ApiKeyId, OrgId, TeamId};
use litellm_ports::blob::ChunkSealer;
use litellm_ports::cache::{RetentionError, RetentionSource};
use litellm_ports::compression::OriginalsStore;
use litellm_ports::plugin::{
    CallContextView, HookSet, Plugin, PluginAction, PluginOutcome, PrincipalSummary, ResponseView,
};
use litellm_ports::provider::Protocol;
use litellm_ports::tokenizer::{Tokenizer, TokenizerError};
use serde_json::{Value, json};
use ulid::Ulid;

use super::compression::{Retention, Sealer, Store, Words, assembly_request};

/// Answers the reruns in order; once the script is spent it asks for the content again.
#[derive(Default)]
struct Scripted(Mutex<VecDeque<Result<Value, RerunFailure>>>);

impl Scripted {
    fn of(answers: Vec<Result<Value, RerunFailure>>) -> Scripted {
        Scripted(Mutex::new(answers.into()))
    }
}

impl RerunModel for Scripted {
    fn rerun<'a>(
        &'a self,
        _ctx: &'a CallContextView,
        _request: Value,
        _part_index: u32,
    ) -> BoxFuture<'a, Result<Value, RerunFailure>> {
        let next = self
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pop_front()
            .unwrap_or_else(|| Ok(retrieval_body("message_0")));
        Box::pin(async move { next })
    }
}

struct NoSavings;

impl SavingsSink for NoSavings {
    fn record(&self, _ctx: &CallContextView, _call: &str, _saved_tokens: u64) {}
}

/// Answers one vector too few, or fails.
struct BadEmbedder {
    fail: bool,
}

impl ScoreEmbedder for BadEmbedder {
    fn embed<'a>(
        &'a self,
        _ctx: &'a CallContextView,
        texts: Vec<String>,
    ) -> BoxFuture<'a, Result<Vec<Vec<f32>>, EmbedFailure>> {
        let answer = if self.fail {
            Err(EmbedFailure::Failed)
        } else {
            Ok(texts.iter().skip(1).map(|_| vec![1.0]).collect())
        };
        Box::pin(async move { answer })
    }
}

struct BrokenTokenizer;

impl Tokenizer for BrokenTokenizer {
    fn count(&self, _text: &str) -> Result<u64, TokenizerError> {
        Err(TokenizerError::Encode("broken".to_owned()))
    }

    fn name(&self) -> &'static str {
        "broken"
    }
}

struct NoRetention;

impl RetentionSource for NoRetention {
    fn limits<'a>(
        &'a self,
        _org: OrgId,
        _team: TeamId,
    ) -> BoxFuture<'a, Result<RetentionLimits, RetentionError>> {
        Box::pin(async { Err(RetentionError::Unavailable) })
    }
}

struct Parts {
    store: Arc<Store>,
    retention: Arc<dyn RetentionSource>,
    tokenizer: Arc<dyn Tokenizer>,
    embedder: Option<Arc<dyn ScoreEmbedder>>,
    rerun: Arc<dyn RerunModel>,
}

impl Default for Parts {
    fn default() -> Parts {
        Parts {
            store: Arc::new(Store::default()),
            retention: Arc::new(Retention(RetentionLimits::default())),
            tokenizer: Arc::new(Words),
            embedder: None,
            rerun: Arc::new(Scripted::default()),
        }
    }
}

fn plugin(parts: &Parts) -> CompressionPlugin {
    CompressionPlugin::new(
        CompressionDeps {
            store: parts.store.clone(),
            sealer: Arc::new(Sealer),
            retention: Arc::clone(&parts.retention),
            tokenizer: Arc::clone(&parts.tokenizer),
            embedder: parts.embedder.clone(),
            rerun: Arc::clone(&parts.rerun),
            savings: Arc::new(NoSavings),
            ids: Arc::new(UlidGen),
        },
        CompressionConfig::new(1_000, None, Duration::from_secs(15 * 60), 3).unwrap(),
    )
}

fn view(request: Value) -> CallContextView {
    CallContextView {
        protocol: Protocol::Messages,
        providers: Vec::new(),
        principal: PrincipalSummary {
            key_id: ApiKeyId::new(Ulid::new()),
            team_id: Some(TeamId::new(Ulid::new())),
            org_id: Some(OrgId::new(Ulid::new())),
        },
        group: "claude".to_owned(),
        model: "claude".to_owned(),
        tags: Vec::new(),
        request,
    }
}

fn retrieval_body(key: &str) -> Value {
    json!({ "content": [{ "type": "tool_use", "id": "tu1",
        "name": "litellm_content_retrieve", "input": { "key": key } }] })
}

fn retrieval_response(key: &str) -> ResponseView {
    ResponseView {
        status: 200,
        body: retrieval_body(key),
    }
}

fn text_body(text: &str) -> Value {
    json!({ "content": [{ "type": "text", "text": text }] })
}

/// A request the plugin compressed, with its retrieval tool.
async fn compressed(plugin: &CompressionPlugin) -> CallContextView {
    let mut ctx = view(assembly_request());
    let outcome = plugin.pre_call(&mut ctx).await.unwrap();
    assert_eq!(outcome.action, PluginAction::Modify);
    ctx
}

fn rejection(outcome: &PluginOutcome) -> Option<(u16, &str)> {
    match &outcome.action {
        PluginAction::Reject { status, code, .. } => Some((*status, code.as_str())),
        PluginAction::Continue | PluginAction::Modify => None,
    }
}

async fn untouched(parts: &Parts, ctx: &mut CallContextView) {
    let before = ctx.request.clone();
    let outcome = plugin(parts).pre_call(ctx).await.unwrap();
    assert_eq!(outcome.action, PluginAction::Continue);
    assert_eq!(ctx.request, before);
}

#[test]
fn the_plugin_subscribes_to_pre_and_post_call_only() {
    let plugin = plugin(&Parts::default());
    assert_eq!(plugin.id(), PLUGIN_ID);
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
async fn a_streamed_request_or_one_without_a_team_is_never_compressed() {
    let parts = Parts::default();
    let mut streamed = assembly_request();
    streamed["stream"] = json!(true);
    untouched(&parts, &mut view(streamed)).await;
    let mut teamless = view(assembly_request());
    teamless.principal.team_id = None;
    untouched(&parts, &mut teamless).await;
    assert!(parts.store.is_empty());
}

#[tokio::test]
async fn a_failing_tokenizer_or_retention_source_leaves_the_request_as_sent() {
    let broken = Parts {
        tokenizer: Arc::new(BrokenTokenizer),
        ..Parts::default()
    };
    untouched(&broken, &mut view(assembly_request())).await;
    let unretained = Parts {
        retention: Arc::new(NoRetention),
        ..Parts::default()
    };
    untouched(&unretained, &mut view(assembly_request())).await;
    assert!(broken.store.is_empty() && unretained.store.is_empty());
}

#[tokio::test]
async fn a_short_or_failed_embedding_falls_back_to_lexical_scores_and_still_compresses() {
    for fail in [false, true] {
        let parts = Parts {
            embedder: Some(Arc::new(BadEmbedder { fail })),
            ..Parts::default()
        };
        let ctx = compressed(&plugin(&parts)).await;
        assert!(
            ctx.request["messages"][0]["content"]
                .as_str()
                .unwrap()
                .starts_with("[Compressed:"),
            "fail {fail}"
        );
        assert!(!parts.store.is_empty());
    }
}

#[tokio::test]
async fn the_retrieval_tool_is_appended_after_the_tools_of_the_request() {
    let parts = Parts::default();
    let mut request = assembly_request();
    request["tools"] = json!([{ "name": "calc", "input_schema": { "type": "object" } }]);
    let mut ctx = view(request);
    let outcome = plugin(&parts).pre_call(&mut ctx).await.unwrap();
    assert_eq!(outcome.action, PluginAction::Modify);
    let names: Vec<&str> = ctx.request["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["calc", "litellm_content_retrieve"]);
}

#[tokio::test]
async fn a_response_is_left_alone_without_a_retrieval_tool_a_team_or_a_retrieval_call() {
    let parts = Parts::default();
    let plugin = plugin(&parts);
    let plain = view(assembly_request());
    let mut out = retrieval_response("message_0");
    let outcome = plugin.post_call(&plain, &mut out).await.unwrap();
    assert_eq!(outcome.action, PluginAction::Continue);

    let mut ctx = compressed(&plugin).await;
    let mut out = ResponseView {
        status: 200,
        body: text_body("an answer"),
    };
    let outcome = plugin.post_call(&ctx, &mut out).await.unwrap();
    assert_eq!(outcome.action, PluginAction::Continue);
    assert_eq!(out.body, text_body("an answer"));

    ctx.principal.team_id = None;
    let mut out = retrieval_response("message_0");
    let outcome = plugin.post_call(&ctx, &mut out).await.unwrap();
    assert_eq!(outcome.action, PluginAction::Continue);
    assert_eq!(out.body, retrieval_body("message_0"));
}

/// The retrieval id the compressed request's tool names.
fn call_of(ctx: &CallContextView) -> String {
    let description = ctx.request["tools"][0]["description"].as_str().unwrap();
    let (_, tail) = description.rsplit_once("(retrieval id: ").unwrap();
    tail.trim_end_matches(')').to_owned()
}

#[tokio::test]
async fn originals_that_cannot_be_parsed_refuse_the_retrieval_with_503() {
    let parts = Parts::default();
    let plugin = plugin(&parts);
    let ctx = compressed(&plugin).await;
    let team = ctx.principal.team_id.unwrap();
    let call = call_of(&ctx);
    let aad = format!("lgw:cmp:{team}:{}:{call}", ctx.principal.key_id);
    let garbage = Sealer
        .seal(team, aad.as_bytes(), b"not json")
        .await
        .unwrap();
    parts
        .store
        .put(team, &call, &garbage, Duration::from_secs(60))
        .await
        .unwrap();
    let mut out = retrieval_response("message_0");
    let outcome = plugin.post_call(&ctx, &mut out).await.unwrap();
    assert_eq!(rejection(&outcome), Some((503, "compression_unavailable")));
}

#[tokio::test]
async fn a_failed_rerun_is_refused_with_the_status_of_its_failure() {
    for (failure, expected) in [
        (RerunFailure::BudgetDenied, (402, "budget_exceeded")),
        (RerunFailure::Cancelled, (499, "cancelled")),
        (RerunFailure::Failed, (502, "compression_rerun_failed")),
    ] {
        let parts = Parts {
            rerun: Arc::new(Scripted::of(vec![Err(failure)])),
            ..Parts::default()
        };
        let plugin = plugin(&parts);
        let ctx = compressed(&plugin).await;
        let mut out = retrieval_response("message_0");
        let outcome = plugin.post_call(&ctx, &mut out).await.unwrap();
        assert_eq!(rejection(&outcome), Some(expected), "{failure:?}");
        assert!(
            matches!(outcome.action, PluginAction::Reject { ref message, .. } if *message == failure.to_string())
        );
    }
}

#[tokio::test]
async fn a_model_that_keeps_asking_past_the_rerun_limit_is_refused_with_502() {
    let parts = Parts::default();
    let plugin = plugin(&parts);
    let ctx = compressed(&plugin).await;
    let mut out = retrieval_response("message_0");
    let outcome = plugin.post_call(&ctx, &mut out).await.unwrap();
    assert_eq!(
        rejection(&outcome),
        Some((502, "compression_retrieval_limit"))
    );
}

#[tokio::test]
async fn an_answer_on_the_last_allowed_rerun_is_returned() {
    let parts = Parts {
        rerun: Arc::new(Scripted::of(vec![
            Ok(retrieval_body("message_0")),
            Ok(retrieval_body("message_1")),
            Ok(text_body("finally")),
        ])),
        ..Parts::default()
    };
    let plugin = plugin(&parts);
    let ctx = compressed(&plugin).await;
    let mut out = retrieval_response("message_0");
    let outcome = plugin.post_call(&ctx, &mut out).await.unwrap();
    assert_eq!(outcome.action, PluginAction::Modify);
    assert_eq!(out.body, text_body("finally"));
}
