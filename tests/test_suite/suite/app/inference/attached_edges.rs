//! The attached-operation paths the admission cases leave out (design §8.18.8): how an attached
//! failure and the request's error map onto each other, the opaque carry between operations, a
//! runtime that runs nothing and keeps the trait's own settlement, and the pre-call rewrites the
//! request cannot take.
//!
//! D2 exception (plan E-T21-1, control-side ruling): as in `attached`, the operations are scripted
//! through the `AttachedRuntime` seam and the upstream is the rig's typed chat stub; they imitate
//! no guardrail or provider.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use futures_util::future::BoxFuture;
use litellm_app::admission::AdmissionFailure;
use litellm_app::error::AppError;
use litellm_app::inference::{
    AttachedCall, AttachedCarry, AttachedDraft, AttachedFailure, AttachedItem, AttachedPlan,
    AttachedReject, AttachedRun, AttachedRuntime, CompletionsEndpoint, NoAttached, Phase,
};
use litellm_domain::admission::models::ModelGroupKind;
use litellm_domain::billing::AttachedRole;
use litellm_domain::cost::bound::Unboundable;
use litellm_domain::router::UpstreamErrorClass;
use litellm_ports::provider::UpstreamError;
use serde_json::{Value, json};

use super::attached::{Rewrite, call, chat_group, draft, guardrail, ops, some_price};
use super::rig::{Rig, STUB, chat, closed_base};
use super::stream::{all_frames, body_of, quick, settled_operations, streamed};
use super::success::PRICED_MODEL;
use crate::app::admission::e2e::Setup;
use crate::support::bounded;

fn upstream(status: u16) -> UpstreamError {
    UpstreamError {
        class: UpstreamErrorClass::Server,
        status: Some(status),
        provider_code: None,
        retry_after: None,
        sent: true,
    }
}

/// A runtime that mounts `drafts`, runs its pre-call operations as a gateway without attached
/// operations does, and leaves the settlement of the others to the trait.
struct Untouched {
    drafts: Vec<AttachedDraft>,
    none: NoAttached,
}

impl AttachedRuntime for Untouched {
    fn plan<'a>(
        &'a self,
        _call: &'a AttachedCall<'a>,
    ) -> BoxFuture<'a, Result<AttachedPlan, AppError>> {
        Box::pin(std::future::ready(
            AttachedPlan::freeze(self.drafts.clone())
                .map_err(|_| AppError::Internal("the untouched attached plan")),
        ))
    }

    fn run<'a>(
        &'a self,
        call: &'a AttachedCall<'a>,
        item: &'a AttachedItem,
    ) -> BoxFuture<'a, AttachedRun> {
        self.none.run(call, item)
    }
}

fn rewritten(edit: impl Fn(&mut Value) + Send + Sync + 'static) -> Rewrite {
    Box::new(move |request| {
        let mut changed = request.clone();
        edit(&mut changed);
        changed
    })
}

/// Mounts one pre-call guardrail whose run rewrites the request with `rewrite`.
fn rewrite_before_the_call(rig: &Rig, rewrite: Rewrite) {
    rig.attached.mount(vec![draft(
        AttachedRole::GuardrailPre,
        guardrail(),
        Phase::Pre,
        rig.stack.price,
        "0.001",
    )]);
    rig.attached.script(
        AttachedRole::GuardrailPre,
        AttachedRun::not_invoked(guardrail()),
        Some(rewrite),
    );
}

#[test]
fn the_default_plan_is_empty_and_a_frozen_draft_is_not() {
    assert!(AttachedPlan::default().is_empty());
    let plan = AttachedPlan::freeze(vec![draft(
        AttachedRole::GuardrailPre,
        guardrail(),
        Phase::Pre,
        some_price(),
        "0.001",
    )])
    .expect("one pre-call draft freezes");
    assert!(!plan.is_empty());
    assert_eq!(plan.items().len(), 1);
}

#[test]
fn a_carry_equals_only_its_own_clones_and_keeps_its_value_out_of_debug() {
    let carry = AttachedCarry::new(7_u32);
    let same = carry.clone();
    assert_eq!(carry, same);
    assert_ne!(
        carry,
        AttachedCarry::new(7_u32),
        "an equal value carried apart is another carry"
    );
    assert_eq!(format!("{carry:?}"), "AttachedCarry { .. }");
    assert_eq!(same.get::<u32>(), Some(&7));
}

#[test]
fn app_errors_become_the_attached_failures_a_request_answers_with() {
    assert_eq!(
        AttachedFailure::from(AppError::NotFound),
        AttachedFailure::NotFound
    );
    assert_eq!(
        AttachedFailure::from(AppError::Upstream(upstream(503))),
        AttachedFailure::Upstream(upstream(503))
    );
    assert_eq!(
        AttachedFailure::from(AppError::InvalidRequest {
            reason: "bad query".to_owned()
        }),
        AttachedFailure::InvalidRequest("bad query".to_owned())
    );
    assert_eq!(
        AttachedFailure::from(AppError::Cancelled),
        AttachedFailure::Internal("an attached operation failed"),
        "any other error is the operation's internal failure"
    );
}

#[test]
fn a_failed_attached_operation_answers_the_request_with_its_own_error() {
    let not_found = AppError::from(AttachedReject::Failed(AttachedFailure::NotFound));
    assert!(matches!(not_found, AppError::NotFound), "{not_found:?}");
    let refused = AppError::from(AttachedReject::Failed(AttachedFailure::Upstream(upstream(
        502,
    ))));
    assert!(
        matches!(&refused, AppError::Upstream(error) if error.status == Some(502)),
        "{refused:?}"
    );
    let invalid = AppError::from(AttachedReject::Failed(AttachedFailure::InvalidRequest(
        "bad query".to_owned(),
    )));
    assert!(
        matches!(&invalid, AppError::InvalidRequest { reason } if reason == "bad query"),
        "{invalid:?}"
    );
    let internal = AppError::from(AttachedReject::Failed(AttachedFailure::Internal(
        "retrieval",
    )));
    assert!(
        matches!(internal, AppError::Internal("retrieval")),
        "{internal:?}"
    );
}

#[tokio::test]
async fn a_runtime_that_runs_nothing_settles_its_streamed_call_operations_as_not_invoked() {
    bounded(async {
        let mut rig = Rig::open("att_untouched", Setup::default()).await;
        chat_group(&mut rig, "main").await;
        rig.publish().await;
        let price = rig.stack.price;
        rig.attached.delegate(Arc::new(Untouched {
            drafts: vec![
                draft(
                    AttachedRole::GuardrailPre,
                    guardrail(),
                    Phase::Pre,
                    price,
                    "0.001",
                ),
                draft(
                    AttachedRole::GuardrailPost,
                    guardrail(),
                    Phase::Post,
                    price,
                    "0.001",
                ),
            ],
            none: NoAttached,
        }));
        // A streamed call settles its attempt with what the runtime says of the operations that
        // run beside or after it, even with no plugin bound.
        let (request, outcome) = call(&rig, streamed("main")).await;
        let frames = all_frames(body_of(outcome.expect("the call is served")))
            .await
            .concat();
        assert!(frames.contains("[DONE]"), "{frames}");
        settled_operations(&rig, 3).await;
        let rows = ops(&rig, request).await;
        assert_eq!(
            rows.len(),
            3,
            "the main call and its two attached operations"
        );
        for row in &rows[1..] {
            assert_eq!(
                (row.4.as_str(), row.5.as_deref()),
                ("settled", Some("proven_zero")),
                "{:?}",
                row.2
            );
            let evidence = row.12.as_ref().expect("the evidence says why");
            assert_eq!(evidence["reason"], "not_invoked", "{:?}", row.2);
        }
        rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn a_pre_call_rewrite_the_endpoint_cannot_read_is_refused_before_the_call() {
    bounded(async {
        let mut rig = Rig::open("att_rewrite_unreadable", Setup::default()).await;
        chat_group(&mut rig, "main").await;
        rig.publish().await;
        rewrite_before_the_call(
            &rig,
            rewritten(|body| {
                body["model"] = json!(5);
                body["messages"] = json!(5);
            }),
        );
        let (_, outcome) = call(&rig, chat("main")).await;
        let Err(error) = outcome else {
            panic!("the call is refused")
        };
        assert!(
            matches!(error, AppError::Internal(what)
                if what == "an attached operation produced a request the endpoint cannot serve"),
            "{error:?}"
        );
        assert_eq!(rig.stub.calls.load(Ordering::SeqCst), 0);
        rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn a_pre_call_rewrite_that_changes_the_model_is_refused_before_the_call() {
    bounded(async {
        let mut rig = Rig::open("att_rewrite_model", Setup::default()).await;
        chat_group(&mut rig, "main").await;
        rig.publish().await;
        rewrite_before_the_call(&rig, rewritten(|body| body["model"] = json!("other")));
        let (_, outcome) = call(&rig, chat("main")).await;
        let Err(error) = outcome else {
            panic!("the call is refused")
        };
        assert!(
            matches!(error, AppError::Internal(what)
                if what == "an attached operation changed the model of the request"),
            "{error:?}"
        );
        assert_eq!(rig.stub.calls.load(Ordering::SeqCst), 0);
        rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn a_pre_call_rewrite_the_deployment_cannot_bound_is_refused_as_unboundable() {
    bounded(async {
        let mut rig = Rig::open("att_rewrite_unboundable", Setup::default()).await;
        chat_group(&mut rig, "main").await;
        rig.publish().await;
        let stub = Arc::clone(&rig.stub);
        rewrite_before_the_call(
            &rig,
            rewritten(move |body| {
                *stub.bound_refusal.lock().unwrap() = Some(Unboundable {
                    unit: "input_uncached",
                    reason: "missing_input",
                });
                body["messages"][0]["content"] = json!("hi again");
            }),
        );
        let (_, outcome) = call(&rig, chat("main")).await;
        let Err(error) = outcome else {
            panic!("the call is refused")
        };
        assert!(
            matches!(&error, AppError::Admission(AdmissionFailure::Unboundable(reason))
                if reason.reason == "missing_input"),
            "{error:?}"
        );
        assert_eq!(rig.stub.calls.load(Ordering::SeqCst), 0);
        rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn a_pre_call_rewrite_that_divides_the_request_differently_is_refused() {
    bounded(async {
        let mut rig = Rig::open("att_rewrite_divides", Setup::default()).await;
        let group = rig.group("cmp", ModelGroupKind::Exact, quick(|_| {})).await;
        rig.deployment(group, STUB, closed_base(), PRICED_MODEL)
            .await;
        rig.publish().await;
        rewrite_before_the_call(&rig, rewritten(|body| body["prompt"] = json!(["a", "b"])));
        let outcome = rig
            .pipeline::<CompletionsEndpoint>()
            .run(rig.inbound(
                json!({ "model": "cmp", "prompt": "a", "max_tokens": 5 }),
                &[],
            ))
            .await;
        let Err(error) = outcome else {
            panic!("the call is refused")
        };
        assert!(
            matches!(error, AppError::Internal(what)
                if what == "an attached operation changed how the request divides"),
            "{error:?}"
        );
        assert_eq!(rig.stub.calls.load(Ordering::SeqCst), 0);
        rig.close().await;
    })
    .await;
}
