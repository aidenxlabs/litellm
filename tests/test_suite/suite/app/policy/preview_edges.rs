//! The dry run of a pipeline over the guardrails of the configuration snapshot: the real content
//! filter driver run by the real runner over guardrail rows the real loader published. A step whose
//! guardrail cannot be mounted is an error of that step; a metered guardrail refuses the dry run.

use std::sync::Arc;
use std::time::Duration;

use futures_util::future::BoxFuture;
use litellm_app::SystemClock;
use litellm_app::guardrails::runner::GuardrailRunner;
use litellm_app::policy::preview::{DryRun, DryRunFailed, PipelineDryRun, SnapshotPipelineDryRun};
use litellm_domain::ids::OrgId;
use litellm_domain::platform::policy::block::{PipelineStepResult, StepResult};
use litellm_domain::platform::policy::pipeline::{Action, Pipeline, PipelineMode, Step};
use litellm_infra_guardrails_core::StaticGuardrailRegistry;
use litellm_infra_guardrails_local::content_filter::ContentFilterDriver;
use litellm_ports::alerting::{AlertWriteError, OpsAlert, OpsAlertWriter};
use litellm_ports::telemetry::NoopServiceMetrics;
use litellm_test_suite::tenant::{GuardrailFixture, InstanceSpec};
use serde_json::{Value, json};

use crate::support::bounded;
use crate::support::guardrail_world::GuardrailWorld;

const DRIVER: &str = "litellm_content_filter";

struct NoAlerts;

impl OpsAlertWriter for NoAlerts {
    fn emit<'a>(&'a self, _a: &'a OpsAlert) -> BoxFuture<'a, Result<(), AlertWriteError>> {
        Box::pin(async { Ok(()) })
    }
}

fn dry_run_of(w: &GuardrailWorld) -> SnapshotPipelineDryRun {
    let registry = StaticGuardrailRegistry::new()
        .register(&[DRIVER], Arc::new(ContentFilterDriver::new()))
        .unwrap();
    let runner = GuardrailRunner::new(
        Arc::new(registry),
        Arc::new(litellm_test_suite::fake_guardrail_vendor::LoopbackEgressProvider::new()),
        Arc::new(NoAlerts),
        Arc::new(NoopServiceMetrics),
        Arc::new(SystemClock),
    );
    SnapshotPipelineDryRun::new(w.handle.clone(), Arc::new(runner), Duration::from_secs(5))
}

async fn guardrail(w: &GuardrailWorld, spec: InstanceSpec, params: &Value) {
    let id = GuardrailFixture::instance(&w.pool, &spec).await.unwrap();
    GuardrailFixture::set_params(&w.pool, id, params)
        .await
        .unwrap();
}

fn blocking(name: &str) -> Step {
    Step {
        guardrail: name.to_owned(),
        on_pass: Action::Next,
        on_fail: Action::Block,
        on_error: None,
        pass_data: false,
        modify_response_message: None,
    }
}

fn pre_call(steps: Vec<Step>) -> Pipeline {
    Pipeline {
        mode: PipelineMode::PreCall,
        steps,
    }
}

fn results(run: &DryRun) -> Vec<(&str, StepResult)> {
    run.steps
        .iter()
        .map(|PipelineStepResult { step, result }| (step.as_str(), *result))
        .collect()
}

async fn run(
    dry: &SnapshotPipelineDryRun,
    org: OrgId,
    pipeline: &Pipeline,
    text: &str,
) -> Result<DryRun, DryRunFailed> {
    dry.run(org, pipeline, text).await
}

#[tokio::test]
async fn dry_run_blocks_a_text_the_content_filter_blocks_and_allows_a_clean_one() {
    bounded(async {
        let mut w = GuardrailWorld::new("policy_dry_run_words").await;
        guardrail(
            &w,
            InstanceSpec::new("words", DRIVER, Some(w.a.org)),
            &json!({"blocked_words": [{"keyword": "forbidden", "action": "BLOCK"}]}),
        )
        .await;
        w.publish().await;
        let dry = dry_run_of(&w);
        // The same guardrail twice is mounted once and run by both steps.
        let pipeline = pre_call(vec![blocking("words"), blocking("words")]);

        let clean = run(&dry, w.a.org, &pipeline, "all clear").await.unwrap();
        assert_eq!(clean.terminal, "allow");
        assert_eq!(clean.message, None);
        assert_eq!(
            results(&clean),
            [("words", StepResult::Allow), ("words", StepResult::Allow)]
        );

        let blocked = run(&dry, w.a.org, &pipeline, "this is forbidden")
            .await
            .unwrap();
        assert_eq!(blocked.terminal, "block");
        assert!(blocked.message.is_some(), "{blocked:?}");
        assert_eq!(
            results(&blocked).first(),
            Some(&("words", StepResult::Block)),
            "the first step refuses the text"
        );
        w.close().await;
    })
    .await;
}

#[tokio::test]
async fn dry_run_step_whose_guardrail_is_unknown_held_or_another_orgs_is_a_failed_step() {
    bounded(async {
        let mut w = GuardrailWorld::new("policy_dry_run_unmounted").await;
        let words = json!({"blocked_words": [{"keyword": "forbidden", "action": "BLOCK"}]});
        guardrail(
            &w,
            InstanceSpec {
                status: "pending_review".to_owned(),
                ..InstanceSpec::new("held", DRIVER, Some(w.a.org))
            },
            &words,
        )
        .await;
        guardrail(
            &w,
            InstanceSpec::new("theirs", DRIVER, Some(w.b.org)),
            &words,
        )
        .await;
        w.publish().await;
        let dry = dry_run_of(&w);
        for name in ["held", "theirs", "nowhere"] {
            let outcome = run(&dry, w.a.org, &pre_call(vec![blocking(name)]), "all clear")
                .await
                .unwrap();
            assert_eq!(
                outcome.terminal, "block",
                "{name}: an error step fails closed"
            );
            assert_eq!(results(&outcome), [(name, StepResult::Failed)], "{name}");
        }
        w.close().await;
    })
    .await;
}

#[tokio::test]
async fn dry_run_refuses_a_guardrail_that_calls_a_model() {
    bounded(async {
        let mut w = GuardrailWorld::new("policy_dry_run_metered").await;
        guardrail(
            &w,
            InstanceSpec::new("vision", DRIVER, Some(w.a.org)),
            &json!({"image_model": "vision-model"}),
        )
        .await;
        w.publish().await;
        let dry = dry_run_of(&w);
        assert_eq!(
            run(&dry, w.a.org, &pre_call(vec![blocking("vision")]), "text").await,
            Err(DryRunFailed),
            "a metered guardrail has no operation to settle into"
        );
        w.close().await;
    })
    .await;
}
