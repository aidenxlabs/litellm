//! Which calls run the gateway plugins (design §8.6, §8.23): only a call that is not internal and
//! the rounds of a tool loop that serve a client (`InternalCall::run_gateway_plugins`). A guardrail
//! judge call, a sub call and the rerun a plugin asked for do not: a plugin must not rewrite the
//! model call of a guardrail, and a rerun would meet the plugin that asked for it. The guardrails
//! are bound apart from the plugins (`svc.guardrails` in the pipeline's `freeze`, appended to the
//! chain as `bound.bindings`), so they do not depend on that choice; a guarded round runs them as
//! tested by `app::mcp::round::a_block_guardrail_on_a_later_round_refuses_that_round_and_keeps_earlier_rounds`.
//!
//! A rerun runs on the pipeline of the wire its body is written in (chat, messages or responses),
//! a streamed answer is not one a plugin can read, and a rerun the caller's budget refuses or the
//! caller left reads as such to the plugin.
//!
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use futures_util::future::BoxFuture;
use litellm_app::auth::Principal;
use litellm_app::guardrails::binder::RequestModelsFactory;
use litellm_app::guardrails::model_caller::PipelineModels;
use litellm_app::inference::CallScope;
use litellm_app::mcp::bridge::RoundModel;
use litellm_app::mcp::round::PipelineRoundModel;
use litellm_app::plugins::rerun::{RerunFailure, RerunModel};
use litellm_app::plugins::runtime::PipelineRerun;
use litellm_app::plugins::{DuringScope, FailureMode, PluginBinding, PluginMode};
use litellm_app::subcall::{SubCallOpts, SubCallShape};
use litellm_domain::billing::UsageOrigin;
use litellm_domain::ids::{ApiKeyId, RequestId};
use litellm_domain::limits::LimitPolicy;
use litellm_ports::guardrail::ModelCallRequest;
use litellm_ports::plugin::{
    CallContextView, HookSet, Plugin, PluginResult, PrincipalSummary, ResponseView,
};
use litellm_ports::provider::Protocol;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use ulid::Ulid;

use crate::app::admission::e2e::Setup;
use crate::app::inference::rig::{Rig, chat as chat_body};
use crate::app::mcp::round::{guard_key, parts_in};
use crate::app::subcall::{drained, parent_of, request, runner, stocked_with};
use crate::infra_postgres::billing::monthly;
use crate::support::bounded;

#[derive(Default)]
struct Counting {
    pre: AtomicUsize,
    post: AtomicUsize,
}

struct Counter(Arc<Counting>);

impl Plugin for Counter {
    fn id(&self) -> &str {
        "counting"
    }

    fn hooks(&self) -> HookSet {
        HookSet {
            pre_call: true,
            post_call: true,
            ..HookSet::default()
        }
    }

    fn pre_call<'a>(&'a self, _ctx: &'a mut CallContextView) -> BoxFuture<'a, PluginResult> {
        self.0.pre.fetch_add(1, Ordering::SeqCst);
        Box::pin(std::future::ready(Ok(
            litellm_ports::plugin::PluginOutcome::CONTINUE,
        )))
    }

    fn post_call<'a>(
        &'a self,
        _ctx: &'a CallContextView,
        _out: &'a mut ResponseView,
    ) -> BoxFuture<'a, PluginResult> {
        self.0.post.fetch_add(1, Ordering::SeqCst);
        Box::pin(std::future::ready(Ok(
            litellm_ports::plugin::PluginOutcome::CONTINUE,
        )))
    }
}

fn counting() -> (Arc<Counting>, PluginBinding) {
    let counts = Arc::new(Counting::default());
    let binding = PluginBinding {
        plugin: Arc::new(Counter(Arc::clone(&counts))),
        failure_mode: FailureMode::FailClosed,
        timeout: Duration::from_secs(5),
        mode: PluginMode::Blocking,
        requires_full_response: false,
        full_buffer_limit: None,
        during: DuringScope::PerAttempt,
    };
    (counts, binding)
}

async fn principal_of(rig: &Rig) -> Arc<Principal> {
    let inbound = rig.inbound(json!({}), &[]);
    litellm_app::identity::api_auth::ApiAuthentication::authenticate_inference(
        &rig.services().auth,
        inbound.creds.as_ref(),
        &inbound.ctx,
    )
    .await
    .unwrap()
}

fn view_of(principal: &Principal, protocol: Protocol, request: Value) -> CallContextView {
    CallContextView {
        protocol,
        providers: Vec::new(),
        principal: PrincipalSummary {
            key_id: principal.key.unwrap_or_else(|| ApiKeyId::new(Ulid::nil())),
            team_id: Some(principal.team),
            org_id: Some(principal.org),
        },
        group: "chat".to_owned(),
        model: "chat".to_owned(),
        tags: Vec::new(),
        request,
    }
}

#[tokio::test]
async fn a_plugin_rerun_does_not_re_enter_the_plugin_that_asked_for_it() {
    bounded(async {
        let (counts, binding) = counting();
        let rig = stocked_with("plugin_rerun_recursion", Setup::default(), vec![binding]).await;
        let principal = principal_of(&rig).await;
        let body = chat_body("chat");
        let ctx = view_of(&principal, Protocol::Chat, body.clone());
        let scope = CallScope::new(
            Arc::clone(&principal),
            RequestId::from_ulid(Ulid::new()),
            CancellationToken::new(),
        );
        let rerun = PipelineRerun::new(rig.services());
        let answer = scope
            .run(async { rerun.rerun(&ctx, body, 0).await })
            .await
            .unwrap();
        assert!(
            answer.get("choices").is_some(),
            "the model answered: {answer}"
        );
        assert_eq!(rig.stub.calls.load(Ordering::SeqCst), 1);
        assert_eq!(counts.pre.load(Ordering::SeqCst), 0, "pre_call re-entered");
        assert_eq!(
            counts.post.load(Ordering::SeqCst),
            0,
            "post_call re-entered"
        );
        rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn a_tool_loop_round_is_seen_by_the_gateway_plugins() {
    bounded(async {
        let (counts, binding) = counting();
        let rig = stocked_with("plugin_rerun_round", Setup::default(), vec![binding]).await;
        let model = PipelineRoundModel::new(
            rig.services(),
            principal_of(&rig).await,
            &request("chat"),
            RequestId::from_ulid(Ulid::new()),
            CancellationToken::new(),
        )
        .unwrap();
        let messages = vec![json!({ "role": "user", "content": "hello" })];
        model.round(0, &messages, &[]).await.unwrap();
        assert_eq!(rig.stub.calls.load(Ordering::SeqCst), 1);
        assert_eq!(
            counts.pre.load(Ordering::SeqCst),
            1,
            "a round keeps the plugins"
        );
        assert_eq!(counts.post.load(Ordering::SeqCst), 1);
        rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn a_guardrail_judge_call_is_not_seen_by_a_gateway_plugin() {
    bounded(async {
        let (counts, binding) = counting();
        let rig = stocked_with("plugin_rerun_judge", Setup::default(), vec![binding]).await;
        let parent = parent_of(&rig, UsageOrigin::System).await;
        counts.pre.store(0, Ordering::SeqCst);
        counts.post.store(0, Ordering::SeqCst);
        let models = PipelineModels::default();
        models.connect(&rig.services());
        let caller = models.for_request(&parent.principal, parent.request_id.unwrap());
        caller
            .0
            .call(
                "chat",
                ModelCallRequest {
                    system: None,
                    user: "judge this".to_owned(),
                    max_output_tokens: None,
                },
            )
            .await
            .unwrap();
        assert_eq!(rig.stub.calls.load(Ordering::SeqCst), 1);
        assert_eq!(
            counts.pre.load(Ordering::SeqCst),
            0,
            "a plugin saw the judge call"
        );
        assert_eq!(counts.post.load(Ordering::SeqCst), 0);
        rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn a_sub_call_is_not_seen_by_a_gateway_plugin() {
    bounded(async {
        let (counts, binding) = counting();
        let rig = stocked_with("plugin_rerun_subcall", Setup::default(), vec![binding]).await;
        let parent = parent_of(&rig, UsageOrigin::User).await;
        counts.pre.store(0, Ordering::SeqCst);
        counts.post.store(0, Ordering::SeqCst);
        runner(&rig)
            .chat(
                &parent,
                request("chat"),
                SubCallOpts {
                    timeout: Duration::from_secs(30),
                    shape: SubCallShape::Independent,
                },
            )
            .await
            .unwrap();
        assert_eq!(rig.stub.calls.load(Ordering::SeqCst), 1);
        assert_eq!(
            counts.pre.load(Ordering::SeqCst),
            0,
            "a plugin saw the sub call"
        );
        assert_eq!(counts.post.load(Ordering::SeqCst), 0);
        rig.close().await;
    })
    .await;
}

/// The chat request of a rerun whose conversation holds `text` (a guardrail driver blocks the
/// marker `BLOCKME`). It has user messages alone, so nothing but the protocol tells it from a
/// Messages request.
fn rerun_body(text: &str) -> Value {
    let mut body = chat_body("chat");
    body["messages"]
        .as_array_mut()
        .unwrap()
        .push(json!({ "role": "user", "content": text }));
    body
}

#[tokio::test]
async fn a_plugin_rerun_at_a_later_part_runs_the_requests_guardrails() {
    bounded(async {
        let mut rig = stocked_with("plugin_rerun_guardrails", Setup::default(), Vec::new()).await;
        guard_key(&mut rig).await;
        let principal = principal_of(&rig).await;
        let request_id = RequestId::from_ulid(Ulid::new());
        let scope = CallScope::new(Arc::clone(&principal), request_id, CancellationToken::new());
        let rerun = PipelineRerun::new(rig.services());
        let clean = rerun_body("tell me more");
        let ctx = view_of(&principal, Protocol::Chat, clean.clone());

        // Part 1 with nothing for the guardrail to refuse is answered.
        let answer = scope
            .run(async { rerun.rerun(&ctx, clean, 1).await })
            .await
            .unwrap();
        assert!(answer.get("choices").is_some(), "{answer}");
        assert_eq!(rig.stub.calls.load(Ordering::SeqCst), 1);

        // Parts 1 and 2 whose conversation the guardrail refuses never reach the model: no part
        // skips the guardrails.
        for part in [1, 2] {
            let blocked = rerun_body("BLOCKME");
            let ctx = view_of(&principal, Protocol::Chat, blocked.clone());
            let outcome = scope
                .run(async { rerun.rerun(&ctx, blocked, part).await })
                .await;
            assert_eq!(outcome, Err(RerunFailure::Failed), "part {part}");
            assert_eq!(
                rig.stub.calls.load(Ordering::SeqCst),
                1,
                "part {part} reached the model past the guardrail"
            );
        }
        drained(&rig).await;
        assert_eq!(
            parts_in(rig.pg(), request_id).await,
            [1],
            "only the answered rerun is booked"
        );
        rig.close().await;
    })
    .await;
}

/// One rerun of `body`, a request of `protocol`, at part 0 as the rig's caller, under a scope
/// cancelled when `cancelled`.
async fn rerun_once(
    rig: &Rig,
    protocol: Protocol,
    body: Value,
    cancelled: bool,
) -> Result<Value, RerunFailure> {
    let principal = principal_of(rig).await;
    let cancel = CancellationToken::new();
    if cancelled {
        cancel.cancel();
    }
    let scope = CallScope::new(
        Arc::clone(&principal),
        RequestId::from_ulid(Ulid::new()),
        cancel,
    );
    let ctx = view_of(&principal, protocol, body.clone());
    let rerun = PipelineRerun::new(rig.services());
    scope.run(async { rerun.rerun(&ctx, body, 0).await }).await
}

#[tokio::test]
async fn a_rerun_answers_in_the_wire_its_body_is_written_in() {
    bounded(async {
        let rig = stocked_with("plugin_rerun_wires", Setup::default(), Vec::new()).await;
        let messages = json!({
            "model": "chat",
            "max_tokens": 64,
            "messages": [{ "role": "user", "content": "hello" }]
        });
        let answer = rerun_once(&rig, Protocol::Messages, messages, false)
            .await
            .unwrap();
        assert_eq!(answer["type"], "message", "a Messages answer: {answer}");
        assert!(answer["content"].is_array(), "{answer}");

        let responses = json!({ "model": "chat", "input": "hello" });
        let answer = rerun_once(&rig, Protocol::Responses, responses, false)
            .await
            .unwrap();
        assert_eq!(answer["object"], "response", "a Responses answer: {answer}");
        assert!(answer["output"].is_array(), "{answer}");

        let chat = rerun_body("tell me more");
        let answer = rerun_once(&rig, Protocol::Chat, chat, false).await.unwrap();
        assert!(answer["choices"].is_array(), "a chat answer: {answer}");
        assert_eq!(rig.stub.calls.load(Ordering::SeqCst), 3);

        // An endpoint whose requests carry no tools of the gateway has nothing to rerun.
        let embedding = json!({ "model": "chat", "input": "hello" });
        assert_eq!(
            rerun_once(&rig, Protocol::Embeddings, embedding, false).await,
            Err(RerunFailure::Failed)
        );
        assert_eq!(rig.stub.calls.load(Ordering::SeqCst), 3);
        rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn a_streamed_rerun_answer_is_a_failure_the_plugin_reads() {
    bounded(async {
        let rig = stocked_with("plugin_rerun_streamed", Setup::default(), Vec::new()).await;
        let mut body = rerun_body("tell me more");
        body["stream"] = json!(true);
        assert_eq!(
            rerun_once(&rig, Protocol::Chat, body, false).await,
            Err(RerunFailure::Failed),
            "a plugin reads one complete answer, never a stream"
        );
        rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn a_rerun_the_budget_refuses_is_budget_denied_and_a_left_caller_cancelled() {
    bounded(async {
        let rig = stocked_with(
            "plugin_rerun_budget",
            Setup {
                team_policy: Some(LimitPolicy {
                    budget: Some(monthly("100.00")),
                    ..LimitPolicy::default()
                }),
                ..Setup::default()
            },
            Vec::new(),
        )
        .await;
        assert_eq!(
            rerun_once(&rig, Protocol::Chat, rerun_body("hello"), true).await,
            Err(RerunFailure::Cancelled),
            "a rerun of a caller that left is cancelled, not failed"
        );
        sqlx::query!("UPDATE budget_accounts SET hard_limit = settled WHERE scope_kind = 'team'")
            .execute(rig.pg())
            .await
            .unwrap();
        assert_eq!(
            rerun_once(&rig, Protocol::Chat, rerun_body("hello"), false).await,
            Err(RerunFailure::BudgetDenied)
        );
        assert_eq!(
            rig.stub.calls.load(Ordering::SeqCst),
            0,
            "neither rerun reached the model"
        );
        rig.close().await;
    })
    .await;
}
