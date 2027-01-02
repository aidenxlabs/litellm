//! The edges of the code interpreter interception (design §8.23.6): which requests the plugin
//! leaves alone, the refusal of a streamed request, a session's remembered sandbox, and a response
//! without code calls or with a loop that fails.
//!
//! D2 exception: the runner, meter, rerun path and sandbox cache are typed stand-ins that record
//! what they are asked; the plugin and the loop are the real ones.

use std::sync::{Arc, Mutex, PoisonError};

use futures_util::future::BoxFuture;
use litellm_app::UlidGen;
use litellm_app::plugins::rerun::RerunFailure;
use litellm_app::sandbox::code_exec::{SharedRunner, TOOL_NAME, Wire};
use litellm_app::sandbox::interception::{CodeInterpreterInterceptionPlugin, PLUGIN_ID};
use litellm_domain::ids::OrgId;
use litellm_ports::plugin::{HookSet, Plugin, PluginAction, ResponseView};
use litellm_ports::provider::Protocol;
use litellm_ports::sandbox::{SandboxCache, SandboxCacheError, SandboxCachePolicy};
use serde_json::{Value, json};
use ulid::Ulid;

use super::code_exec_edges::{Parts, Runs, view_of};

/// Remembers one sandbox for every session and records who asked for it.
struct Remembered {
    sandbox: Ulid,
    asked: Mutex<Vec<(String, String)>>,
}

impl SandboxCache for Remembered {
    fn acquire<'a>(
        &'a self,
        identity: &'a str,
        session: &'a str,
        _fresh: Ulid,
        _policy: SandboxCachePolicy,
    ) -> BoxFuture<'a, Result<Ulid, SandboxCacheError>> {
        Box::pin(async move {
            self.asked
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push((identity.to_owned(), session.to_owned()));
            Ok(self.sandbox)
        })
    }
}

fn plugin(
    parts: &Parts,
    cache: Arc<Remembered>,
) -> CodeInterpreterInterceptionPlugin<SharedRunner<Runs>> {
    CodeInterpreterInterceptionPlugin::new(
        parts.code_loop(),
        cache as Arc<dyn SandboxCache>,
        Arc::new(UlidGen),
    )
}

fn remembered() -> Arc<Remembered> {
    Arc::new(Remembered {
        sandbox: Ulid::new(),
        asked: Mutex::new(Vec::new()),
    })
}

fn org() -> Option<OrgId> {
    Some(OrgId::new(Ulid::new()))
}

fn code_call() -> Value {
    json!({ "output": [{ "type": "function_call", "call_id": "c1", "name": TOOL_NAME,
        "arguments": "{\"code\":\"print(1)\"}" }] })
}

#[test]
fn the_interception_subscribes_to_the_pre_and_post_call_hooks_only() {
    let parts = Parts::new(None);
    let plugin = plugin(&parts, remembered());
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
async fn requests_without_a_responses_code_interpreter_tool_are_left_untouched() {
    let parts = Parts::new(None);
    let plugin = plugin(&parts, remembered());
    for (protocol, request) in [
        (
            Protocol::Chat,
            json!({ "model": "gpt", "messages": [{ "role": "user", "content": "hi" }],
                "tools": [{ "type": "code_interpreter" }] }),
        ),
        (
            Protocol::Responses,
            json!({ "model": "gpt", "input": "hi" }),
        ),
        (
            Protocol::Responses,
            json!({ "model": "gpt", "input": "hi",
                "tools": [{ "type": "function", "name": "weather", "parameters": {} }] }),
        ),
    ] {
        let mut ctx = view_of(protocol, request.clone(), org());
        let outcome = plugin.pre_call(&mut ctx).await.unwrap();
        assert_eq!(outcome.action, PluginAction::Continue, "{request}");
        assert_eq!(ctx.request, request);
    }
}

#[tokio::test]
async fn a_streamed_code_interpreter_request_is_refused() {
    let parts = Parts::new(None);
    let plugin = plugin(&parts, remembered());
    let mut ctx = view_of(
        Protocol::Responses,
        json!({ "model": "gpt", "input": "hi", "stream": true,
            "tools": [{ "type": "code_interpreter" }] }),
        org(),
    );
    let outcome = plugin.pre_call(&mut ctx).await.unwrap();
    let PluginAction::Reject { status, code, .. } = outcome.action else {
        panic!("a streamed code interpreter request must be refused");
    };
    assert_eq!(
        (status, code.as_str()),
        (400, "code_interpreter_stream_unsupported")
    );
}

#[tokio::test]
async fn several_code_interpreter_tools_become_one_function_tool_and_an_unforced_choice_stays() {
    let parts = Parts::new(None);
    let plugin = plugin(&parts, remembered());
    let mut ctx = view_of(
        Protocol::Responses,
        json!({ "model": "gpt", "input": "hi", "tool_choice": "auto",
            "tools": [{ "type": "code_interpreter" }, { "type": "code_interpreter" }] }),
        org(),
    );
    let outcome = plugin.pre_call(&mut ctx).await.unwrap();
    assert_eq!(outcome.action, PluginAction::Modify);
    assert_eq!(ctx.request["tools"], json!([Wire::Responses.tool()]));
    assert_eq!(ctx.request["tool_choice"], "auto");
}

#[tokio::test]
async fn a_session_keeps_its_remembered_sandbox_as_the_execution_and_the_container() {
    let parts = Parts::new(None);
    parts.rerun.push(Ok(
        json!({ "output": [{ "type": "message", "content": [] }] }),
    ));
    let cache = remembered();
    let plugin = plugin(&parts, Arc::clone(&cache));
    let ctx = view_of(
        Protocol::Responses,
        json!({ "model": "gpt", "input": "hi", "tools": [Wire::Responses.tool()],
            "metadata": { "session_id": "s-1" } }),
        org(),
    );
    let mut out = ResponseView {
        status: 200,
        body: code_call(),
    };

    let outcome = plugin.post_call(&ctx, &mut out).await.unwrap();

    assert_eq!(outcome.action, PluginAction::Modify);
    let sandbox = cache.sandbox.to_string();
    assert_eq!(parts.runs.calls()[0].execution_id, sandbox);
    assert_eq!(out.body["output"][0]["container_id"], sandbox.as_str());
    assert_eq!(
        *cache.asked.lock().unwrap(),
        [(ctx.principal.key_id.to_string(), "s-1".to_owned())]
    );
}

#[tokio::test]
async fn an_empty_session_id_gets_a_fresh_sandbox_without_asking_the_cache() {
    let parts = Parts::new(None);
    parts.rerun.push(Ok(json!({ "output": [] })));
    let cache = remembered();
    let plugin = plugin(&parts, Arc::clone(&cache));
    let ctx = view_of(
        Protocol::Responses,
        json!({ "model": "gpt", "input": "hi", "tools": [Wire::Responses.tool()],
            "litellm_metadata": { "session_id": "" } }),
        org(),
    );
    let mut out = ResponseView {
        status: 200,
        body: code_call(),
    };
    plugin.post_call(&ctx, &mut out).await.unwrap();
    assert!(cache.asked.lock().unwrap().is_empty());
    assert_ne!(
        parts.runs.calls()[0].execution_id,
        cache.sandbox.to_string()
    );
}

#[tokio::test]
async fn a_response_without_code_calls_continues_and_a_failed_loop_refuses_the_response() {
    let parts = Parts::new(None);
    let plugin = plugin(&parts, remembered());
    let ctx = view_of(
        Protocol::Responses,
        json!({ "model": "gpt", "input": "hi", "tools": [Wire::Responses.tool()] }),
        org(),
    );
    let plain = json!({ "output": [{ "type": "message", "content": [] }] });
    let mut out = ResponseView {
        status: 200,
        body: plain.clone(),
    };
    let outcome = plugin.post_call(&ctx, &mut out).await.unwrap();
    assert_eq!(outcome.action, PluginAction::Continue);
    assert_eq!(out.body, plain);

    parts.rerun.push(Err(RerunFailure::Failed));
    let mut out = ResponseView {
        status: 200,
        body: code_call(),
    };
    let outcome = plugin.post_call(&ctx, &mut out).await.unwrap();
    let PluginAction::Reject { status, code, .. } = outcome.action else {
        panic!("a failed loop must refuse the response");
    };
    assert_eq!(
        (status, code.as_str()),
        (502, "code_execution_model_failed")
    );
}
