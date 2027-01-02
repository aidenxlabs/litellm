//! The edges of the code execution loop (design §8.23.4, §8.23.6): the configuration bounds, every
//! refusal a failed loop turns into, the Chat and Responses wires, the runner's failures answered
//! to the model, and the ledger meter over the real sandbox billing.
//!
//! D2 exception: the runner and the rerun path are typed stand-ins that answer from a script and
//! record what they are asked; the meter of the ledger test is the real one over PostgreSQL.

use std::collections::VecDeque;
use std::future::Future;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use futures_util::future::BoxFuture;
use litellm_app::UlidGen;
use litellm_app::plugins::rerun::{RerunFailure, RerunModel};
use litellm_app::sandbox::code_exec::{
    CodeExecConfig, CodeExecConfigError, CodeExecLoop, ExecutionMeter, ExecutionScopes,
    LoopFailure, MeterFailure, Reservation, SandboxExecutionMeter, SharedRunner, TOOL_NAME,
};
use litellm_app::sandbox::{ExecutionCharge, ExecutionScope};
use litellm_domain::ids::{ApiKeyId, HarnessSessionId, OrgId, TeamId};
use litellm_domain::sandbox::harness_wire::{
    CodeExecBody, CodeExecErrorWire, CodeExecFile, CodeExecReply,
};
use litellm_ports::platform::SessionBillingState;
use litellm_ports::plugin::{CallContextView, PluginAction, PrincipalSummary};
use litellm_ports::provider::Protocol;
use litellm_ports::sandbox::{CodeExecRunner, RunnerError};
use serde_json::{Value, json};
use ulid::Ulid;

use super::billing::{billing_for, execution_of, fixture, priced};
use crate::infra_postgres::billing::dec;
use crate::support::bounded;

pub(super) fn output(stdout: &str) -> CodeExecReply {
    CodeExecReply {
        stdout: stdout.to_owned(),
        stderr: String::new(),
        error: None,
        truncated: false,
        files: Vec::new(),
        files_refused: Vec::new(),
        elapsed_ms: 900,
    }
}

/// Answers each execution from `replies`, then `stdout: ok` once they run out.
#[derive(Default)]
pub(super) struct Runs {
    pub(super) replies: Mutex<VecDeque<Result<CodeExecReply, RunnerError>>>,
    pub(super) calls: Mutex<Vec<CodeExecBody>>,
}

impl Runs {
    pub(super) fn calls(&self) -> Vec<CodeExecBody> {
        self.calls
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

impl CodeExecRunner for Runs {
    fn execute(
        &self,
        request: &CodeExecBody,
    ) -> impl Future<Output = Result<CodeExecReply, RunnerError>> + Send {
        self.calls
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(request.clone());
        let answer = self
            .replies
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pop_front()
            .unwrap_or_else(|| Ok(output("ok")));
        std::future::ready(answer)
    }
}

/// Reserves every execution unless it was told to refuse; records each settlement.
#[derive(Default)]
pub(super) struct Meter {
    pub(super) refuse: Option<MeterFailure>,
    pub(super) settled: Mutex<Vec<ExecutionCharge>>,
}

impl ExecutionMeter for Meter {
    fn reserve<'a>(
        &'a self,
        _ctx: &'a CallContextView,
        part: u32,
        max_seconds: u32,
    ) -> BoxFuture<'a, Result<Reservation, MeterFailure>> {
        Box::pin(async move {
            match self.refuse {
                Some(failure) => Err(failure),
                None => Ok(Reservation::new(max_seconds, part)),
            }
        })
    }

    fn settle<'a>(
        &'a self,
        _reservation: Reservation,
        charge: ExecutionCharge,
    ) -> BoxFuture<'a, Result<(), MeterFailure>> {
        Box::pin(async move {
            self.settled
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(charge);
            Ok(())
        })
    }
}

/// Answers each model call from `script`, then with a plain Messages answer once it runs out.
#[derive(Default)]
pub(super) struct Rerun {
    pub(super) script: Mutex<VecDeque<Result<Value, RerunFailure>>>,
    pub(super) requests: Mutex<Vec<Value>>,
}

impl Rerun {
    pub(super) fn push(&self, answer: Result<Value, RerunFailure>) {
        self.script
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push_back(answer);
    }

    pub(super) fn requests(&self) -> Vec<Value> {
        self.requests
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

impl RerunModel for Rerun {
    fn rerun<'a>(
        &'a self,
        _ctx: &'a CallContextView,
        request: Value,
        _part_index: u32,
    ) -> BoxFuture<'a, Result<Value, RerunFailure>> {
        Box::pin(async move {
            self.requests
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(request);
            self.script
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .pop_front()
                .unwrap_or_else(|| Ok(json!({ "content": [{ "type": "text", "text": "done" }] })))
        })
    }
}

pub(super) struct Parts {
    pub(super) runs: Arc<Runs>,
    pub(super) meter: Arc<Meter>,
    pub(super) rerun: Arc<Rerun>,
}

impl Parts {
    pub(super) fn new(refuse: Option<MeterFailure>) -> Parts {
        Parts {
            runs: Arc::new(Runs::default()),
            meter: Arc::new(Meter {
                refuse,
                settled: Mutex::new(Vec::new()),
            }),
            rerun: Arc::new(Rerun::default()),
        }
    }

    /// The loop over these parts; the runner is reached through one shared connection.
    pub(super) fn code_loop(&self) -> CodeExecLoop<SharedRunner<Runs>> {
        CodeExecLoop::new(
            SharedRunner(Arc::clone(&self.runs)),
            Arc::clone(&self.meter) as Arc<dyn ExecutionMeter>,
            Arc::clone(&self.rerun) as Arc<dyn RerunModel>,
            Arc::new(UlidGen),
            CodeExecConfig::new("local".to_owned(), 5, Duration::from_secs(60), false).unwrap(),
        )
    }

    fn settled(&self) -> Vec<ExecutionCharge> {
        self.meter
            .settled
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

pub(super) fn view_of(protocol: Protocol, request: Value, org: Option<OrgId>) -> CallContextView {
    CallContextView {
        protocol,
        providers: Vec::new(),
        principal: PrincipalSummary {
            key_id: ApiKeyId::new(Ulid::new()),
            team_id: Some(TeamId::new(Ulid::new())),
            org_id: org,
        },
        group: "gpt".to_owned(),
        model: "gpt".to_owned(),
        tags: Vec::new(),
        request,
    }
}

fn org() -> Option<OrgId> {
    Some(OrgId::new(Ulid::new()))
}

fn tool_use(code: &str) -> Value {
    json!({ "content": [{ "type": "tool_use", "id": "u1", "name": TOOL_NAME,
        "input": { "code": code } }] })
}

fn conversation() -> Value {
    json!({ "model": "claude", "max_tokens": 64, "system": "rules",
        "messages": [{ "role": "user", "content": "plot it" }] })
}

fn rejection(failure: LoopFailure) -> (u16, String) {
    match failure.reject().action {
        PluginAction::Reject { status, code, .. } => (status, code),
        other => panic!("{failure:?} must refuse, got {other:?}"),
    }
}

#[test]
fn code_exec_config_refuses_zero_rounds_a_sub_second_or_huge_timeout_and_a_blank_backend() {
    let new = |backend: &str, rounds: u32, timeout: Duration| {
        CodeExecConfig::new(backend.to_owned(), rounds, timeout, false)
    };
    assert_eq!(
        new("local", 0, Duration::from_secs(60)),
        Err(CodeExecConfigError::Rounds)
    );
    assert_eq!(
        new("local", 1, Duration::from_millis(500)),
        Err(CodeExecConfigError::Timeout)
    );
    assert_eq!(
        new("local", 1, Duration::from_secs(u64::MAX)),
        Err(CodeExecConfigError::Timeout)
    );
    assert_eq!(
        new("   ", 1, Duration::from_secs(1)),
        Err(CodeExecConfigError::Backend)
    );
    let config = new("local", 3, Duration::from_secs(30)).unwrap();
    assert_eq!(config.max_rounds(), 3);
    assert_eq!(config.round_timeout(), Duration::from_secs(30));
}

#[test]
fn a_reservation_payload_is_only_read_back_as_the_type_it_was_made_with() {
    let reservation = Reservation::new(5, 7u32);
    assert_eq!(reservation.seconds, 5);
    assert_eq!(reservation.payload::<u32>(), Some(&7));
    assert_eq!(reservation.payload::<String>(), None);
}

#[test]
fn every_loop_failure_is_refused_with_its_own_status_and_code() {
    let cases = [
        (LoopFailure::MaxRounds, 502, "code_execution_max_rounds"),
        (LoopFailure::BudgetDenied, 402, "budget_exceeded"),
        (LoopFailure::Unpriced, 409, "sandbox_unpriced"),
        (LoopFailure::BillingUnavailable, 503, "billing_unavailable"),
        (LoopFailure::NoOrganization, 403, "organization_required"),
        (
            LoopFailure::Model(RerunFailure::BudgetDenied),
            402,
            "budget_exceeded",
        ),
        (
            LoopFailure::Model(RerunFailure::Cancelled),
            499,
            "cancelled",
        ),
        (
            LoopFailure::Model(RerunFailure::Failed),
            502,
            "code_execution_model_failed",
        ),
    ];
    for (failure, status, code) in cases {
        assert_eq!(rejection(failure), (status, code.to_owned()), "{failure:?}");
    }
}

#[tokio::test]
async fn chat_tool_calls_run_and_go_back_as_tool_messages_with_stderr_error_and_truncation() {
    let parts = Parts::new(None);
    parts
        .runs
        .replies
        .lock()
        .unwrap()
        .push_back(Ok(CodeExecReply {
            stdout: String::new(),
            stderr: "warn".to_owned(),
            error: Some(CodeExecErrorWire {
                name: "ValueError".to_owned(),
                value: "bad".to_owned(),
            }),
            truncated: true,
            ..output("")
        }));
    parts.rerun.push(Ok(json!({ "choices": [{ "message":
        { "role": "assistant", "content": "done" } }] })));
    let ctx = view_of(
        Protocol::Chat,
        json!({ "model": "gpt", "messages": [
            { "role": "system", "content": "rules" },
            { "role": "user", "content": "plot it" }] }),
        org(),
    );
    let response = json!({ "choices": [{ "message": { "role": "assistant", "content": null,
        "tool_calls": [{ "id": "t1", "type": "function", "function": {
            "name": TOOL_NAME, "arguments": "{\"code\":\"print(2)\"}" } }] } }] });

    let done = parts
        .code_loop()
        .run(&ctx, response, &[], None)
        .await
        .unwrap();

    assert_eq!(done.executions, 1);
    assert_eq!(done.body["choices"][0]["message"]["content"], "done");
    assert!(done.body.get("litellm_generated_files").is_none());
    assert_eq!(parts.runs.calls()[0].code, "print(2)");
    let requests = parts.rerun.requests();
    let messages = requests[0]["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 4);
    assert_eq!(messages[2]["tool_calls"][0]["id"], "t1");
    assert_eq!(
        messages[3],
        json!({ "role": "tool", "tool_call_id": "t1",
            "content": "stderr:\nwarn\nerror: ValueError: bad\n[the output was truncated]\n" })
    );
    assert_eq!(parts.settled(), [ExecutionCharge::Seconds(1)]);
}

#[tokio::test]
async fn an_execution_without_output_says_so_and_returned_files_carry_their_mime_type() {
    let parts = Parts::new(None);
    let names = [
        ("page.html", "text/html"),
        ("blob.bin", "application/octet-stream"),
        ("README", "application/octet-stream"),
        ("photo.JPEG", "image/jpeg"),
        ("anim.gif", "image/gif"),
        ("icon.svg", "image/svg+xml"),
        ("doc.pdf", "application/pdf"),
        ("data.csv", "text/csv"),
        ("conf.json", "application/json"),
        ("notes.md", "text/plain"),
        ("plot.png", "image/png"),
    ];
    {
        let mut replies = parts.runs.replies.lock().unwrap();
        replies.push_back(Ok(output("")));
        replies.push_back(Ok(CodeExecReply {
            files: names
                .iter()
                .map(|(name, _)| CodeExecFile {
                    path: (*name).to_owned(),
                    content_b64: STANDARD.encode("x"),
                })
                .collect(),
            ..output("made")
        }));
    }
    parts.rerun.push(Ok(tool_use("second")));
    parts.rerun.push(Ok(json!("a plain answer")));
    let ctx = view_of(Protocol::Messages, conversation(), org());

    let done = parts
        .code_loop()
        .run(&ctx, tool_use("first"), &[], None)
        .await
        .unwrap();

    assert_eq!(done.executions, 2);
    assert_eq!(
        done.body,
        json!("a plain answer"),
        "an answer that is not an object is returned as it is"
    );
    let mimes: Vec<(&str, &str)> = done
        .files
        .iter()
        .map(|file| (file.name.as_str(), file.mime_type.as_str()))
        .collect();
    assert_eq!(mimes, names);
    let requests = parts.rerun.requests();
    assert_eq!(
        requests[0]["messages"][2]["content"][0]["content"],
        "(no output)"
    );
    let second = requests[1]["messages"][4]["content"][0]["content"]
        .as_str()
        .unwrap();
    assert!(second.starts_with("stdout:\nmade\nfiles returned to the user: page.html"));
}

#[tokio::test]
async fn responses_calls_without_a_call_id_answer_by_item_id_and_text_input_becomes_a_message() {
    let parts = Parts::new(None);
    parts.rerun.push(Ok(json!({ "output": [{ "type": "message",
        "content": [{ "type": "output_text", "text": "done" }] }] })));
    let ctx = view_of(
        Protocol::Responses,
        json!({ "model": "gpt", "input": "plot it" }),
        org(),
    );
    let call = json!({ "type": "function_call", "id": "fc_1", "name": TOOL_NAME,
        "arguments": "{\"code\":\"print(1)\"}" });

    let done = parts
        .code_loop()
        .run(&ctx, json!({ "output": [call.clone()] }), &[], None)
        .await
        .unwrap();

    let input = parts.rerun.requests()[0]["input"].clone();
    assert_eq!(
        input,
        json!([
            { "type": "message", "role": "user",
              "content": [{ "type": "input_text", "text": "plot it" }] },
            call,
            { "type": "function_call_output", "call_id": "fc_1", "output": "stdout:\nok\n" },
        ])
    );
    let first = &done.body["output"][0];
    assert_eq!(first["type"], "code_interpreter_call");
    assert_eq!(first["code"], "print(1)");
    assert_eq!(
        first["container_id"],
        Value::Null,
        "no sandbox lineage was kept"
    );
    assert_eq!(first["outputs"][0]["logs"], "ok");
    assert_eq!(done.body["output"][1]["type"], "message");
}

#[tokio::test]
async fn responses_requests_without_an_input_or_not_an_object_are_continued_as_far_as_they_go() {
    let call = json!({ "type": "function_call", "call_id": "c1", "name": TOOL_NAME,
        "arguments": "{\"code\":\"print(1)\"}" });
    let final_answer = json!({ "output": [{ "type": "message", "content": [] }] });

    let parts = Parts::new(None);
    parts.rerun.push(Ok(final_answer.clone()));
    let ctx = view_of(Protocol::Responses, json!({ "model": "gpt" }), org());
    parts
        .code_loop()
        .run(&ctx, json!({ "output": [call.clone()] }), &[], None)
        .await
        .unwrap();
    let input = parts.rerun.requests()[0]["input"].clone();
    assert_eq!(
        input,
        json!([call.clone(),
            { "type": "function_call_output", "call_id": "c1", "output": "stdout:\nok\n" }]),
        "a request without input starts from the model's own output"
    );

    let parts = Parts::new(None);
    parts.rerun.push(Ok(final_answer));
    let ctx = view_of(Protocol::Responses, Value::Null, org());
    let done = parts
        .code_loop()
        .run(&ctx, json!({ "output": [call] }), &[], None)
        .await
        .unwrap();
    assert_eq!(done.executions, 1);
    assert_eq!(
        parts.rerun.requests(),
        [Value::Null],
        "a request that is not an object is sent again unchanged"
    );
}

#[tokio::test]
async fn runner_failures_are_answered_to_the_model_as_tool_errors_and_cost_nothing() {
    let parts = Parts::new(None);
    {
        let mut replies = parts.runs.replies.lock().unwrap();
        replies.push_back(Err(RunnerError::QuotaExceeded {
            retry_after: Duration::from_secs(5),
        }));
        replies.push_back(Err(RunnerError::Unavailable));
        replies.push_back(Err(RunnerError::Rejected("bad image".to_owned())));
    }
    parts.rerun.push(Ok(tool_use("second")));
    parts.rerun.push(Ok(tool_use("third")));
    let ctx = view_of(Protocol::Messages, conversation(), org());

    let done = parts
        .code_loop()
        .run(&ctx, tool_use("first"), &[], None)
        .await
        .unwrap();

    assert_eq!(done.executions, 3);
    assert_eq!(done.body["content"][0]["text"], "done");
    let requests = parts.rerun.requests();
    let result = |request: usize, message: usize| {
        requests[request]["messages"][message]["content"][0].clone()
    };
    assert_eq!(
        result(0, 2)["content"],
        "error: the sandbox quota is exhausted, try again later"
    );
    assert_eq!(result(0, 2)["is_error"], true);
    assert_eq!(result(1, 4)["content"], "error: the sandbox is unavailable");
    assert_eq!(result(2, 6)["content"], "error: the sandbox is unavailable");
    assert_eq!(parts.settled(), [ExecutionCharge::NotRun; 3]);
}

#[tokio::test]
async fn a_call_to_another_tool_only_ends_the_loop_without_running_anything() {
    let parts = Parts::new(None);
    let ctx = view_of(Protocol::Messages, conversation(), org());
    let response = json!({ "content": [
        { "type": "tool_use", "id": "u2", "name": "weather", "input": {} }] });

    let done = parts
        .code_loop()
        .run(&ctx, response.clone(), &[], None)
        .await
        .unwrap();

    assert_eq!(done.executions, 0);
    assert_eq!(done.body, response);
    assert!(parts.runs.calls().is_empty());
    assert!(parts.rerun.requests().is_empty());
}

/// A code execution call beside a call to another tool runs the code and answers the other tool as
/// not handled (Python reference `litellm/proxy/hooks/litellm_skills/main.py`
/// `_execute_code_loop_messages_api`); a later round that calls only the other tool is answered
/// the same way, and the loop ends on the model's plain answer.
#[tokio::test]
async fn a_code_call_beside_another_tool_runs_the_code_and_answers_the_other_tool_as_not_handled() {
    let parts = Parts::new(None);
    parts.rerun.push(Ok(json!({ "content": [
        { "type": "tool_use", "id": "u3", "name": "weather", "input": {} }] })));
    let ctx = view_of(Protocol::Messages, conversation(), org());
    let response = json!({ "content": [
        { "type": "tool_use", "id": "u1", "name": TOOL_NAME, "input": { "code": "1" } },
        { "type": "tool_use", "id": "u2", "name": "weather", "input": {} }] });

    let done = parts
        .code_loop()
        .run(&ctx, response, &[], None)
        .await
        .unwrap();

    assert_eq!(done.executions, 1);
    assert_eq!(
        done.body,
        json!({ "content": [{ "type": "text", "text": "done" }] })
    );
    assert_eq!(parts.runs.calls().len(), 1);
    assert_eq!(parts.runs.calls()[0].code, "1");
    assert_eq!(parts.settled(), [ExecutionCharge::Seconds(1)]);
    let requests = parts.rerun.requests();
    assert_eq!(requests.len(), 2);
    let first = &requests[0]["messages"][2]["content"];
    assert_eq!(first[0]["tool_use_id"], "u1");
    assert_eq!(first[0]["is_error"], false);
    assert_eq!(first[1]["tool_use_id"], "u2");
    assert_eq!(first[1]["content"], "Tool 'weather' not handled");
    assert_eq!(first[1]["is_error"], false);
    let second = &requests[1]["messages"][4]["content"];
    assert_eq!(second.as_array().map(Vec::len), Some(1));
    assert_eq!(second[0]["tool_use_id"], "u3");
    assert_eq!(second[0]["content"], "Tool 'weather' not handled");
}

#[tokio::test]
async fn a_caller_outside_an_organization_cannot_run_code() {
    let parts = Parts::new(None);
    let ctx = view_of(Protocol::Messages, conversation(), None);
    let failure = parts
        .code_loop()
        .run(&ctx, tool_use("1"), &[], None)
        .await
        .unwrap_err();
    assert_eq!(failure, LoopFailure::NoOrganization);
    assert!(parts.runs.calls().is_empty());
}

#[tokio::test]
async fn a_meter_that_cannot_price_or_reach_billing_ends_the_loop_before_the_code_runs() {
    for (refuse, expected) in [
        (MeterFailure::Unpriced, LoopFailure::Unpriced),
        (MeterFailure::Unavailable, LoopFailure::BillingUnavailable),
    ] {
        let parts = Parts::new(Some(refuse));
        let ctx = view_of(Protocol::Messages, conversation(), org());
        let failure = parts
            .code_loop()
            .run(&ctx, tool_use("1"), &[], None)
            .await
            .unwrap_err();
        assert_eq!(failure, expected);
        assert!(parts.runs.calls().is_empty());
    }
}

#[tokio::test]
async fn a_failed_model_call_of_the_loop_ends_it_with_that_failure() {
    let parts = Parts::new(None);
    parts.rerun.push(Err(RerunFailure::Cancelled));
    let ctx = view_of(Protocol::Messages, conversation(), org());
    let failure = parts
        .code_loop()
        .run(&ctx, tool_use("1"), &[], None)
        .await
        .unwrap_err();
    assert_eq!(failure, LoopFailure::Model(RerunFailure::Cancelled));
    assert_eq!(
        parts.runs.calls().len(),
        1,
        "the execution ran before the model failed"
    );
}

/// The billing scope of every execution, or a scope that cannot be resolved.
struct FixedScope(Option<ExecutionScope>);

impl ExecutionScopes for FixedScope {
    fn scope<'a>(
        &'a self,
        _ctx: &'a CallContextView,
    ) -> BoxFuture<'a, Result<ExecutionScope, MeterFailure>> {
        Box::pin(async move { self.0.clone().ok_or(MeterFailure::Unavailable) })
    }
}

#[tokio::test]
async fn the_ledger_meter_reserves_and_settles_an_execution_and_maps_billing_refusals() {
    bounded(async {
        let f = fixture(
            "code_exec_meter_ledger",
            Some(priced("0.01", "0.50")),
            "10.00",
        )
        .await;
        let id = HarnessSessionId::new(Ulid::new());
        f.reserve(id).await;
        let meter = SandboxExecutionMeter::new(
            Arc::new(billing_for(
                &f.ledger,
                f.profile,
                Some(&priced("0.01", "0.50")),
            )),
            FixedScope(Some(execution_of(&f, id))),
        );
        let ctx = view_of(Protocol::Messages, conversation(), org());

        let reservation = meter.reserve(&ctx, 1, 100).await.unwrap();
        assert_eq!(reservation.seconds, 100);
        assert!(
            reservation
                .payload::<(SessionBillingState, ExecutionScope)>()
                .is_some()
        );
        meter
            .settle(reservation, ExecutionCharge::Seconds(30))
            .await
            .unwrap();
        assert_eq!(f.settled().await, dec("0.30"));
        assert_eq!(
            meter
                .settle(Reservation::new(10, ()), ExecutionCharge::Seconds(1))
                .await
                .unwrap_err(),
            MeterFailure::Unavailable,
            "a reservation the meter did not make cannot be settled"
        );

        let unpriced = SandboxExecutionMeter::new(
            Arc::new(billing_for(&f.ledger, f.profile, None)),
            FixedScope(Some(execution_of(&f, id))),
        );
        assert!(matches!(
            unpriced.reserve(&ctx, 2, 10).await,
            Err(MeterFailure::Unpriced)
        ));
        let unresolved = SandboxExecutionMeter::new(
            Arc::new(billing_for(&f.ledger, f.profile, None)),
            FixedScope(None),
        );
        assert!(matches!(
            unresolved.reserve(&ctx, 2, 10).await,
            Err(MeterFailure::Unavailable)
        ));
        f.ledger.close().await;

        let short = fixture(
            "code_exec_meter_budget",
            Some(priced("0.01", "0.50")),
            "2.00",
        )
        .await;
        let id = HarnessSessionId::new(Ulid::new());
        short.reserve(id).await;
        let meter = SandboxExecutionMeter::new(
            Arc::new(billing_for(
                &short.ledger,
                short.profile,
                Some(&priced("0.01", "0.50")),
            )),
            FixedScope(Some(execution_of(&short, id))),
        );
        assert!(matches!(
            meter.reserve(&ctx, 1, 100).await,
            Err(MeterFailure::BudgetDenied)
        ));
        short.ledger.close().await;
    })
    .await;
}
