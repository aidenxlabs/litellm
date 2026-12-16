//! The fan-out paths the call cases leave out (design §7.2, §8.7, UD-36): a streamed prompt array
//! whose first part the upstream refuses to open, a part that runs past the merge buffer, and the
//! batch lines a pipeline freezes and runs on their own (the lines it refuses, a line no deployment
//! can take, a line its deployment refuses before any call).
//!
//! D2 exception (plan E-T21-1): the upstream is the typed chat stub of `rig`; its scripted chunks
//! and failures only drive this repository's merging, routing and settlement.

use std::num::NonZeroUsize;
use std::sync::atomic::Ordering;
use std::time::Duration;

use litellm_app::error::AppError;
use litellm_app::inference::{
    BatchLinePort, CallEndpoint, CallResponse, ChatEndpoint, CompletionsEndpoint, FrozenLine,
    LineOp, LineResult, ResponseBody,
};
use litellm_domain::admission::models::ModelGroupKind;
use litellm_domain::billing::Slot;
use litellm_domain::ids::{DeploymentId, OperationId, RequestId};
use litellm_domain::router::UpstreamErrorClass;
use litellm_domain::router::health::HealthState;
use litellm_domain::usage::event::ErrorClass;
use litellm_ports::billing::OperationKey;
use litellm_ports::health::HealthKey;
use litellm_ports::provider::UpstreamError;
use litellm_test_suite::tenant::GroupPolicy;
use litellm_test_suite::wait;
use serde_json::{Value, json};
use ulid::Ulid;

use super::priority_queue::cooling_for;
use super::rig::{Rig, STUB, Scripted, closed_base, delta, finish, usage_chunk};
use super::stream::{all_frames, quick, written};
use super::success::PRICED_MODEL;
use crate::app::admission::e2e::Setup;
use crate::support::bounded;

async fn stub_group(rig: &mut Rig, name: &str, policy: GroupPolicy) -> DeploymentId {
    let group = rig.group(name, ModelGroupKind::Exact, policy).await;
    let deployment = rig
        .deployment(group, STUB, closed_base(), PRICED_MODEL)
        .await;
    rig.publish().await;
    deployment
}

fn streamed_prompts(model: &str) -> Value {
    json!({ "model": model, "prompt": ["a", "b"], "max_tokens": 5, "stream": true })
}

async fn failure(outcome: Result<CallResponse<CompletionsEndpoint>, AppError>) -> AppError {
    match outcome {
        Err(error) => error,
        Ok(response) => {
            if let ResponseBody::Stream(body) = response.body {
                all_frames(body).await;
            }
            panic!("the call was served");
        }
    }
}

fn line_body(model: &str) -> Value {
    json!({ "model": model, "max_tokens": 16, "messages": [{ "role": "user", "content": "hi" }] })
}

fn line_op() -> LineOp {
    LineOp {
        id: OperationId::new(Ulid::new()),
        key: OperationKey {
            request_id: RequestId::from_ulid(Ulid::new()),
            attempt_index: 0,
            part_index: 0,
            slot: Slot::PRIMARY,
        },
        event_at: jiff::Timestamp::now(),
    }
}

async fn freeze<E: CallEndpoint>(rig: &Rig, body: Value) -> Result<Box<dyn FrozenLine>, AppError> {
    let principal = rig.principal().await;
    rig.pipeline::<E>()
        .freeze_batch_line(principal, RequestId::from_ulid(Ulid::new()), body)
        .await
}

fn refusal(outcome: Result<Box<dyn FrozenLine>, AppError>) -> String {
    match outcome {
        Ok(_) => panic!("the line was frozen"),
        Err(AppError::InvalidRequest { reason }) => reason,
        Err(other) => panic!("not a refusal: {other:?}"),
    }
}

#[tokio::test]
async fn a_streamed_part_the_upstream_refuses_to_open_settles_every_operation_and_fails_the_call() {
    bounded(async {
        let mut rig = Rig::open("fan_open_refused", Setup::default()).await;
        stub_group(&mut rig, "cmp", quick(|_| {})).await;
        *rig.stub.fail.lock().unwrap() = Some(UpstreamError {
            class: UpstreamErrorClass::BadRequest,
            status: Some(400),
            provider_code: None,
            retry_after: None,
            sent: false,
        });
        let outcome = rig
            .pipeline::<CompletionsEndpoint>()
            .run(rig.inbound(streamed_prompts("cmp"), &[]))
            .await;
        let error = failure(outcome).await;
        assert!(
            matches!(&error, AppError::Upstream(refused)
                if refused.status == Some(400) && refused.class == UpstreamErrorClass::BadRequest),
            "{error:?}"
        );
        assert_eq!(
            rig.stub.calls.load(Ordering::SeqCst),
            1,
            "the part after the refused one is never called"
        );
        let items = written(&rig);
        assert_eq!(
            items.len(),
            3,
            "the root, the refused part and the part never called settle together"
        );
        let failed: Vec<usize> = items
            .iter()
            .enumerate()
            .filter(|(_, item)| {
                item.meta.error == Some(ErrorClass::Upstream(UpstreamErrorClass::BadRequest))
            })
            .map(|(index, _)| index)
            .collect();
        assert_eq!(
            failed,
            [1],
            "only the refused part carries the upstream's error"
        );
        rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn a_part_that_runs_past_the_merge_buffer_ends_the_call_with_the_buffer_error() {
    bounded(async {
        let mut rig = Rig::open_tuned(
            "fan_buffer_exceeded",
            Setup::default(),
            false,
            Vec::new(),
            Duration::from_secs(30),
            |cfg| cfg.part_buffer = NonZeroUsize::MIN,
        )
        .await;
        stub_group(&mut rig, "cmp", quick(|_| {})).await;
        let usage = rig.stub.usage.clone();
        let late = vec![
            Scripted::Pause(Duration::from_millis(500)),
            delta(json!({"role": "assistant", "content": ""})),
            delta(json!({"content": "late"})),
            finish(),
            usage_chunk(usage.input_uncached, usage.output_text),
            Scripted::Usage(usage.clone()),
        ];
        let eager = vec![
            delta(json!({"role": "assistant", "content": ""})),
            delta(json!({"content": "a"})),
            delta(json!({"content": "b"})),
            delta(json!({"content": "c"})),
            finish(),
            usage_chunk(usage.input_uncached, usage.output_text),
            Scripted::Usage(usage.clone()),
        ];
        rig.stub.scripts.lock().unwrap().extend([late, eager]);
        let outcome = rig
            .pipeline::<CompletionsEndpoint>()
            .run(rig.inbound(streamed_prompts("cmp"), &[]))
            .await;
        let error = failure(outcome).await;
        assert!(
            matches!(&error, AppError::Upstream(ended)
                if ended.provider_code.as_deref() == Some("fan_out_buffer_exceeded")
                    && ended.class == UpstreamErrorClass::Server),
            "{error:?}"
        );
        assert_eq!(
            rig.stub.calls.load(Ordering::SeqCst),
            2,
            "a part that already sent text is billed, so the attempt is not tried again"
        );
        rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn a_batch_line_that_runs_in_the_background_or_continues_a_response_is_refused() {
    bounded(async {
        let mut rig = Rig::open("fan_line_background", Setup::default()).await;
        stub_group(&mut rig, "line", GroupPolicy::default()).await;
        let expected = "a batch line cannot run in the background or continue stored state";
        let mut background = line_body("line");
        background["background"] = json!(true);
        assert_eq!(
            refusal(freeze::<ChatEndpoint>(&rig, background).await),
            expected
        );
        let mut continued = line_body("line");
        continued["previous_response_id"] = json!("resp_1");
        assert_eq!(
            refusal(freeze::<ChatEndpoint>(&rig, continued).await),
            expected
        );
        assert_eq!(rig.stub.calls.load(Ordering::SeqCst), 0);
        rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn a_batch_line_whose_prompts_need_more_than_one_call_is_refused() {
    bounded(async {
        let mut rig = Rig::open("fan_line_divided", Setup::default()).await;
        stub_group(&mut rig, "line", GroupPolicy::default()).await;
        let prompts = json!({ "model": "line", "prompt": ["a", "b"], "max_tokens": 5 });
        assert_eq!(
            refusal(freeze::<CompletionsEndpoint>(&rig, prompts).await),
            "a batch line has more inputs than one call takes"
        );
        assert_eq!(rig.stub.calls.load(Ordering::SeqCst), 0);
        rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn a_batch_line_whose_only_deployment_cools_down_ends_unrouted_as_rate_limited() {
    bounded(async {
        let mut rig = Rig::open("fan_line_unrouted", Setup::default()).await;
        let deployment = stub_group(&mut rig, "cool", cooling_for(60_000)).await;
        *rig.stub.fail.lock().unwrap() = Some(UpstreamError {
            class: UpstreamErrorClass::RateLimited,
            status: Some(429),
            provider_code: None,
            retry_after: None,
            sent: true,
        });
        let mut once = line_body("cool");
        once["litellm"] = json!({ "num_retries": 0 });
        assert!(matches!(
            rig.call(once, &[]).await,
            Err(AppError::Upstream(_))
        ));
        *rig.stub.fail.lock().unwrap() = None;
        rig.health.flush().await;
        let (health, key) = (
            &rig.health,
            HealthKey {
                deployment,
                captured: None,
                org: Some(rig.stack.fx.org),
            },
        );
        let key = &key;
        wait::until(
            "the deployment to be cooling down",
            Duration::from_secs(10),
            move || async move {
                matches!(health.state(key).await, HealthState::CoolingDown { .. })
            },
        )
        .await;
        let calls = rig.stub.calls.load(Ordering::SeqCst);
        let line = freeze::<ChatEndpoint>(&rig, line_body("cool"))
            .await
            .expect("the line is frozen");
        let ended = FrozenLine::run(line, line_op())
            .await
            .expect("the line ends with an answer");
        assert_eq!(ended.tokens, 0);
        let LineResult::Failed { status, body } = ended.result else {
            panic!("an unrouted line fails");
        };
        assert_eq!(
            status, 400,
            "a group whose every deployment cools down is rate limited, the caller's to retry"
        );
        assert_eq!(body["error"]["type"], "gateway_error");
        assert_eq!(
            rig.stub.calls.load(Ordering::SeqCst),
            calls,
            "the line called nothing"
        );
        rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn a_batch_line_with_a_key_its_deployment_does_not_take_fails_before_any_call() {
    bounded(async {
        let mut rig = Rig::open("fan_line_unknown_key", Setup::default()).await;
        stub_group(&mut rig, "strict", GroupPolicy::default()).await;
        let mut body = line_body("strict");
        body["__unknown__"] = json!(1);
        let line = freeze::<ChatEndpoint>(&rig, body)
            .await
            .expect("the line is frozen");
        let ended = FrozenLine::run(line, line_op())
            .await
            .expect("the line ends with an answer");
        assert_eq!(ended.tokens, 0);
        let LineResult::Failed { status, body } = ended.result else {
            panic!("a line the deployment refuses fails");
        };
        assert_eq!(status, 400, "the caller's request is at fault");
        assert!(
            body["error"]["message"]
                .as_str()
                .is_some_and(|message| message.contains("`__unknown__`")),
            "{body}"
        );
        assert_eq!(rig.stub.calls.load(Ordering::SeqCst), 0);
        rig.close().await;
    })
    .await;
}
