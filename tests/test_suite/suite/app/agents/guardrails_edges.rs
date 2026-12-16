//! The guardrails an agent names (design §8.23.7, §8.20) over the real snapshot and guardrail
//! runner: what is allowed, what a guardrail refuses, and every guardrail that cannot be applied
//! (unknown, not active, mounted for neither mode, restoring, asking for a route) refusing the
//! call.
//!
//! D2 exception: the guardrail drivers are typed stand-ins with a fixed rule on the text, so each
//! verdict the agent guardrails translate is produced on purpose.

use std::sync::Arc;
use std::time::Duration;

use futures_util::future::BoxFuture;
use litellm_app::SystemClock;
use litellm_app::agents::{AgentGuardrails, GuardrailAnswer, SnapshotAgentGuardrails};
use litellm_app::auth::Principal;
use litellm_app::guardrails::runner::GuardrailRunner;
use litellm_app::identity::api_auth::ApiAuthentication;
use litellm_domain::guardrails::Mode;
use litellm_domain::guardrails::failure::DriverFailure;
use litellm_domain::guardrails::verdict::{
    BlockPresentation, BlockStatus, Blocked, GuardrailEdits, TextEdit, Verdict,
};
use litellm_domain::ids::ModelGroupId;
use litellm_infra_guardrails_core::StaticGuardrailRegistry;
use litellm_ports::alerting::{AlertWriteError, OpsAlert, OpsAlertWriter};
use litellm_ports::guardrail::{
    Capabilities, DriverMetering, GuardrailCx, GuardrailDriver, ModeSet, ResolvedGuardrail,
    Unmetered,
};
use litellm_ports::integration::ConfigError;
use litellm_ports::telemetry::NoopServiceMetrics;
use litellm_test_suite::fake_guardrail_vendor::LoopbackEgressProvider;
use litellm_test_suite::tenant::{GuardrailFixture, InstanceSpec};
use serde_json::json;
use ulid::Ulid;

use crate::app::admission::e2e::Setup;
use crate::app::guardrails::binder::publish_all;
use crate::app::inference::rig::Rig;
use crate::support::bounded;

const PROBE: &str = "agent_text_probe";
const RESTORER: &str = "agent_text_restorer";

/// Blocks a text with `forbidden`, asks for a route on `route`, masks `secret`, allows the rest.
struct TextProbe {
    name: &'static str,
    restores: bool,
}

impl GuardrailDriver for TextProbe {
    fn name(&self) -> &'static str {
        self.name
    }

    fn supported_modes(&self) -> ModeSet {
        ModeSet::of(&[Mode::PreCall, Mode::PostCall, Mode::LoggingOnly])
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            block: true,
            mask: true,
            modify: true,
            route: true,
            ..Capabilities::default()
        }
    }

    fn metering(&self, _cfg: &ResolvedGuardrail) -> DriverMetering {
        DriverMetering::Unmetered(Unmetered::InProcess)
    }

    fn restores(&self, _cfg: &ResolvedGuardrail) -> bool {
        self.restores
    }

    fn check<'a>(
        &'a self,
        cx: &'a GuardrailCx<'a>,
    ) -> BoxFuture<'a, Result<Verdict, DriverFailure>> {
        Box::pin(async move {
            let Some(first) = cx.input.texts.first() else {
                return Ok(Verdict::Allow);
            };
            Ok(if first.text.contains("forbidden") {
                Verdict::Block(Blocked {
                    guardrail: self.name.to_owned(),
                    reason: "the text names a forbidden topic".to_owned(),
                    categories: Vec::new(),
                    detection: None,
                    presentation: BlockPresentation::Error {
                        status: BlockStatus::Forbidden,
                    },
                })
            } else if first.text.contains("route") {
                Verdict::Route(ModelGroupId::new(Ulid::new()))
            } else if first.text.contains("secret") {
                Verdict::Modify(GuardrailEdits {
                    texts: vec![TextEdit {
                        path: first.path.clone(),
                        span: None,
                        replacement: "[masked]".to_owned(),
                    }],
                    ..GuardrailEdits::default()
                })
            } else {
                Verdict::Allow
            })
        })
    }

    fn validate<'a>(
        &'a self,
        _cfg: &'a ResolvedGuardrail,
    ) -> BoxFuture<'a, Result<(), ConfigError>> {
        Box::pin(async { Ok(()) })
    }
}

struct NoAlerts;

impl OpsAlertWriter for NoAlerts {
    fn emit<'a>(&'a self, _a: &'a OpsAlert) -> BoxFuture<'a, Result<(), AlertWriteError>> {
        Box::pin(async { Ok(()) })
    }
}

fn runner() -> Arc<GuardrailRunner> {
    let registry = StaticGuardrailRegistry::new()
        .register(
            &[PROBE],
            Arc::new(TextProbe {
                name: PROBE,
                restores: false,
            }),
        )
        .unwrap()
        .register(
            &[RESTORER],
            Arc::new(TextProbe {
                name: RESTORER,
                restores: true,
            }),
        )
        .unwrap();
    Arc::new(GuardrailRunner::new(
        Arc::new(registry),
        Arc::new(LoopbackEgressProvider::new()),
        Arc::new(NoAlerts),
        Arc::new(NoopServiceMetrics),
        Arc::new(SystemClock),
    ))
}

async fn instance(rig: &Rig, name: &str, driver: &str, status: &str, modes: &[&str]) {
    GuardrailFixture::instance(
        rig.pg(),
        &InstanceSpec {
            status: status.to_owned(),
            modes: modes.iter().map(|mode| (*mode).to_owned()).collect(),
            ..InstanceSpec::new(name, driver, Some(rig.stack.fx.org))
        },
    )
    .await
    .unwrap();
}

async fn principal(rig: &Rig) -> Arc<Principal> {
    let inbound = rig.inbound(json!({}), &[]);
    rig.services()
        .auth
        .authenticate_inference(inbound.creds.as_ref(), &inbound.ctx)
        .await
        .unwrap()
}

fn names(list: &[&str]) -> Vec<String> {
    list.iter().map(|name| (*name).to_owned()).collect()
}

#[tokio::test]
async fn agent_guardrails_allow_block_and_refuse_what_cannot_be_applied() {
    bounded(async {
        let mut rig = Rig::open("agent_guardrails_answers", Setup::default()).await;
        rig.publish().await;
        instance(&rig, "both", PROBE, "active", &["pre_call", "post_call"]).await;
        instance(&rig, "input-only", PROBE, "active", &["pre_call"]).await;
        instance(&rig, "pending", PROBE, "pending_review", &["pre_call"]).await;
        instance(&rig, "logging", PROBE, "active", &["logging_only"]).await;
        instance(&rig, "restoring", RESTORER, "active", &["pre_call"]).await;
        publish_all(&mut rig).await;
        let guardrails = SnapshotAgentGuardrails::new(
            rig.services().snapshot.clone(),
            runner(),
            Duration::from_secs(5),
        );
        let caller = principal(&rig).await;

        assert_eq!(
            guardrails.check_input(&caller, &[], "anything").await,
            GuardrailAnswer::Allow,
            "an agent without guardrails allows every message"
        );
        assert_eq!(
            guardrails
                .check_input(&caller, &names(&["both", "input-only"]), "hello")
                .await,
            GuardrailAnswer::Allow
        );
        assert_eq!(
            guardrails
                .check_output(&caller, &names(&["both"]), "a forbidden answer")
                .await,
            GuardrailAnswer::Blocked("the text names a forbidden topic".to_owned())
        );
        assert_eq!(
            guardrails
                .check_output(&caller, &names(&["input-only"]), "a forbidden answer")
                .await,
            GuardrailAnswer::Allow,
            "a guardrail mounted for pre_call only does not check the answer"
        );
        assert!(matches!(
            guardrails
                .check_input(&caller, &names(&["both"]), "my secret is here")
                .await,
            GuardrailAnswer::Blocked(ref reason) if reason.contains("masking rule")
        ));
        assert_eq!(
            guardrails
                .check_input(&caller, &names(&["both"]), "please route this")
                .await,
            GuardrailAnswer::Unavailable,
            "a verdict that asks for a route cannot be applied to an agent call"
        );
        for refused in ["no-such-guardrail", "pending", "logging", "restoring"] {
            assert_eq!(
                guardrails
                    .check_input(&caller, &names(&["input-only", refused]), "hello")
                    .await,
                GuardrailAnswer::Unavailable,
                "{refused}"
            );
        }

        assert!(!guardrails.checks_output(&caller, &names(&["input-only"])));
        assert!(guardrails.checks_output(&caller, &names(&["input-only", "both"])));
        assert!(
            guardrails.checks_output(&caller, &names(&["no-such-guardrail"])),
            "a name that cannot be resolved holds the stream so it is refused on the answer"
        );
        rig.close().await;
    })
    .await;
}
