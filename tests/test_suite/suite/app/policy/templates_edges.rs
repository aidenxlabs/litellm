//! The template helpers' edges: the production model call (a subcall of the caller's
//! organization through the real pipeline and its stub upstream), the production content filter
//! tester (the real driver run by the real runner), the remote template source over every answer
//! of the outbound seam, and the failure mappings of enrichment and suggestion.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use futures_util::future::BoxFuture;
use litellm_app::SystemClock;
use litellm_app::guardrails::runner::GuardrailRunner;
use litellm_app::policy::templates::{
    AssistFailure, AssistModel, AssistReply, AssistRequest, AssistTool, ContentFilterTester,
    DefinitionTester, EnrichEvent, EnrichRequest, OutboundTemplateSource, PolicyTemplates,
    SourceError, SubCallAssist, SuggestRequest, TemplateError, TemplateSource, TestEntry,
};
use litellm_domain::admission::models::ModelGroupKind;
use litellm_domain::authz::{Caller, Role, RoleGrant, RoleScope, Subject};
use litellm_domain::ids::{OrgId, UserId};
use litellm_domain::platform::policy::templates::{TestAction, builtin};
use litellm_domain::router::UpstreamErrorClass;
use litellm_infra_guardrails_core::StaticGuardrailRegistry;
use litellm_infra_guardrails_local::content_filter::ContentFilterDriver;
use litellm_ports::alerting::{AlertWriteError, OpsAlert, OpsAlertWriter};
use litellm_ports::platform::{AgentOutbound, OutboundCall, OutboundFailure, OutboundReply};
use litellm_ports::provider::UpstreamError;
use litellm_ports::telemetry::NoopServiceMetrics;
use litellm_ports::tenancy::Actor;
use litellm_test_suite::fake_guardrail_vendor::LoopbackEgressProvider;
use litellm_test_suite::tenant::GroupPolicy;
use serde_json::{Map, Value, json};
use ulid::Ulid;

use crate::app::admission::e2e::Setup;
use crate::app::inference::rig::{Rig, STUB, closed_base};
use crate::app::subcall::org_system_team;
use crate::support::bounded;

fn actor_with(grants: Vec<RoleGrant>) -> Actor {
    let user = UserId::new(Ulid::new());
    Actor {
        subject: Subject {
            caller: Caller::Session { user },
            grants,
        },
        audit_id: user.to_string(),
    }
}

fn org_admin_of(org: OrgId) -> Actor {
    actor_with(vec![RoleGrant {
        role: Role::OrgAdmin,
        scope: RoleScope::Org(org),
    }])
}

fn plain_request(model: &str) -> AssistRequest {
    AssistRequest {
        model: model.to_owned(),
        system: Some("Answer with names only.".to_owned()),
        user: "Name the rivals of Acme.".to_owned(),
        temperature: 0.2,
        tool: None,
    }
}

/// A rig whose organization has a granted chat group served by the stub upstream.
async fn assist_rig(case: &str) -> Rig {
    let mut rig = Rig::open(case, Setup::default()).await;
    let group = rig
        .group("chat", ModelGroupKind::Exact, GroupPolicy::default())
        .await;
    rig.deployment(group, STUB, closed_base(), "gpt-4o").await;
    rig.publish().await;
    rig
}

fn assist_of(rig: &Rig) -> SubCallAssist<crate::app::inference::rig::Api> {
    let services = rig.services();
    let snapshot = services.snapshot.clone();
    SubCallAssist::new(services, snapshot, Duration::from_secs(30))
}

#[tokio::test]
async fn subcall_assist_answers_an_org_admin_through_the_org_system_team_and_books_the_assist_origin()
 {
    bounded(async {
        let rig = assist_rig("policy_assist_org_admin").await;
        let org = rig.org();
        let assist = assist_of(&rig);
        let reply = assist
            .ask(&org_admin_of(org), plain_request("chat"))
            .await
            .unwrap();
        assert_eq!(reply.text, "original");
        assert_eq!(reply.tool_arguments, None);

        let system_team = org_system_team(&rig, org).await;
        let rows = sqlx::query!(
            "SELECT org_id, team_id, key_id, origin, parent_request_id FROM spend_events WHERE team_id = $1",
            system_team
        )
        .fetch_all(rig.pg())
        .await
        .unwrap();
        assert!(
            rows.iter()
                .any(|row| row.origin == "policy_template_assist" && row.key_id.is_none()),
            "the assist call is booked to the organization's system team under its own origin"
        );
        rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn subcall_assist_forces_the_named_tool_and_returns_its_arguments() {
    bounded(async {
        let rig = assist_rig("policy_assist_forced_tool").await;
        rig.stub
            .answers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push_back(json!({
                "role": "assistant",
                "content": null,
                "tool_calls": [{
                    "id": "call_1",
                    "type": "function",
                    "function": {
                        "name": "select_policy_templates",
                        "arguments": "{\"selected_templates\":[]}"
                    }
                }]
            }));
        let assist = assist_of(&rig);
        let request = AssistRequest {
            tool: Some(AssistTool {
                name: "select_policy_templates",
                parameters: json!({"type": "object", "properties": {}}),
            }),
            system: None,
            ..plain_request("chat")
        };
        let reply = assist.ask(&org_admin_of(rig.org()), request).await.unwrap();
        assert_eq!(
            reply.tool_arguments.as_deref(),
            Some("{\"selected_templates\":[]}")
        );
        rig.close().await;
    })
    .await;
}

/// An adapter whose model takes no tools refuses the call before anything is sent. A provider that
/// answers 400 itself, and a refused call that forces no tool, are failures of another kind.
#[tokio::test]
async fn subcall_assist_tells_a_model_without_tools_from_a_failed_call() {
    bounded(async {
        let rig = assist_rig("policy_assist_no_tools").await;
        let assist = assist_of(&rig);
        let tool = || AssistTool {
            name: "select_policy_templates",
            parameters: json!({"type": "object", "properties": {}}),
        };
        for (sent, tool, due) in [
            (false, Some(tool()), AssistFailure::ToolsUnsupported),
            (true, Some(tool()), AssistFailure::Failed),
            (false, None, AssistFailure::Failed),
        ] {
            *rig.stub
                .fail
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = Some(UpstreamError {
                class: UpstreamErrorClass::BadRequest,
                status: sent.then_some(400),
                provider_code: None,
                retry_after: None,
                sent,
            });
            let request = AssistRequest {
                tool,
                ..plain_request("chat")
            };
            let failed = assist.ask(&org_admin_of(rig.org()), request).await;
            assert_eq!(failed, Err(due), "sent: {sent}");
        }
        rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn subcall_assist_refuses_a_caller_of_several_orgs_and_a_platform_without_a_system_team() {
    bounded(async {
        let rig = assist_rig("policy_assist_no_org").await;
        let assist = assist_of(&rig);
        let calls_before = rig.stub.calls.load(Ordering::SeqCst);

        let two_orgs = actor_with(vec![
            RoleGrant {
                role: Role::OrgAdmin,
                scope: RoleScope::Org(rig.org()),
            },
            RoleGrant {
                role: Role::OrgAdmin,
                scope: RoleScope::Org(OrgId::new(Ulid::new())),
            },
        ]);
        assert_eq!(
            assist.ask(&two_orgs, plain_request("chat")).await,
            Err(AssistFailure::Failed),
            "no organization is guessed for a caller of several"
        );

        let platform = actor_with(vec![RoleGrant {
            role: Role::PlatformAdmin,
            scope: RoleScope::Platform,
        }]);
        assert_eq!(
            assist.ask(&platform, plain_request("chat")).await,
            Err(AssistFailure::Failed),
            "the rig's platform has no system team to book the call to"
        );
        assert_eq!(
            rig.stub.calls.load(Ordering::SeqCst),
            calls_before,
            "a refused assist call reaches no upstream"
        );
        rig.close().await;
    })
    .await;
}

struct NoAlerts;

impl OpsAlertWriter for NoAlerts {
    fn emit<'a>(&'a self, _a: &'a OpsAlert) -> BoxFuture<'a, Result<(), AlertWriteError>> {
        Box::pin(async { Ok(()) })
    }
}

fn content_filter_tester() -> ContentFilterTester {
    let registry = StaticGuardrailRegistry::new()
        .register(
            &["litellm_content_filter"],
            Arc::new(ContentFilterDriver::new()),
        )
        .unwrap();
    let runner = GuardrailRunner::new(
        Arc::new(registry),
        Arc::new(LoopbackEgressProvider::new()),
        Arc::new(NoAlerts),
        Arc::new(NoopServiceMetrics),
        Arc::new(SystemClock),
    );
    ContentFilterTester::new(Arc::new(runner), Duration::from_secs(5))
}

fn words(name: &str, keyword: &str, action: &str) -> Value {
    json!({
        "guardrail_name": name,
        "litellm_params": {"blocked_words": [{"keyword": keyword, "action": action}]},
    })
}

#[tokio::test]
async fn content_filter_tester_reports_a_blocked_word_as_blocked_with_the_text_unchanged() {
    let tester = content_filter_tester();
    let text = "this request is forbidden here";
    let entry = tester
        .run(&words("block-words", "forbidden", "BLOCK"), text)
        .await;
    assert_eq!(entry.guardrail, "block-words");
    assert_eq!(entry.action, TestAction::Blocked);
    assert_eq!(entry.output, text);
    assert!(!entry.details.is_empty(), "the block names its reason");
}

#[tokio::test]
async fn content_filter_tester_reports_a_masked_word_with_the_masked_text() {
    let tester = content_filter_tester();
    let entry = tester
        .run(&words("mask-words", "secret", "MASK"), "my secret plan")
        .await;
    assert_eq!(entry.action, TestAction::Masked);
    assert!(entry.output.contains("[KEYWORD_REDACTED]"), "{entry:?}");
    assert!(!entry.output.contains("secret"), "{entry:?}");
    assert_eq!(entry.details, "the text was masked");
}

#[tokio::test]
async fn content_filter_tester_passes_a_clean_text_without_details() {
    let tester = content_filter_tester();
    let entry = tester
        .run(&words("block-words", "forbidden", "BLOCK"), "all clear")
        .await;
    assert_eq!(
        entry,
        TestEntry {
            guardrail: "block-words".to_owned(),
            action: TestAction::Passed,
            output: "all clear".to_owned(),
            details: String::new(),
        }
    );
}

#[tokio::test]
async fn content_filter_tester_reports_a_definition_without_params_or_with_a_bad_scan_scope_as_an_error()
 {
    let tester = content_filter_tester();
    let bare = tester.run(&json!({"litellm_params": 7}), "text").await;
    assert_eq!(bare.guardrail, "unknown");
    assert_eq!(bare.action, TestAction::Error);
    assert_eq!(bare.details, "the definition has no litellm_params");
    assert_eq!(bare.output, "text");

    let bad_scope = tester
        .run(
            &json!({"guardrail_name": "scoped", "litellm_params": {"on_oversize": "explode"}}),
            "text",
        )
        .await;
    assert_eq!(bad_scope.action, TestAction::Error);
    assert_eq!(bad_scope.details, "the scan scope is invalid");
}

/// A built-in template's definition carries `guardrail` and `mode` in its `litellm_params`; the
/// test of the template must run its content filter over the text all the same, so a masking
/// definition masks.
#[tokio::test]
async fn template_test_of_a_definition_shaped_like_the_builtin_templates_masks_the_word() {
    let model = Answers::of(Vec::new());
    let service = PolicyTemplates::new(&model, content_filter_tester());
    let definition = json!({
        "guardrail_name": "mask-words",
        "litellm_params": {
            "guardrail": "litellm_content_filter",
            "mode": "pre_call",
            "blocked_words": [{"keyword": "secret", "action": "MASK"}],
        },
    });
    let outcome = service
        .test(
            &org_admin_of(OrgId::new(Ulid::new())),
            &[definition],
            "my secret plan",
        )
        .await
        .unwrap();
    assert_eq!(outcome.overall, TestAction::Masked, "{outcome:?}");
    assert!(!outcome.results[0].output.contains("secret"));
    assert_eq!(
        model.calls.load(Ordering::SeqCst),
        0,
        "a test never asks a model"
    );
}

/// The answer of the outbound seam this source is given, one per call.
#[derive(Clone, Copy)]
enum Answer {
    Status(u16),
    Body(&'static [u8]),
    Huge,
    Unreachable,
    Timeout,
}

struct Seam(Answer);

impl AgentOutbound for Seam {
    fn send<'a>(
        &'a self,
        _call: &'a OutboundCall,
    ) -> BoxFuture<'a, Result<OutboundReply, OutboundFailure>> {
        let reply = |status: u16, body: bytes::Bytes| Ok(OutboundReply { status, body });
        let answer = match self.0 {
            Answer::Status(status) => reply(status, bytes::Bytes::from_static(b"[]")),
            Answer::Body(body) => reply(200, bytes::Bytes::from_static(body)),
            Answer::Huge => reply(200, bytes::Bytes::from(vec![b' '; 8 * 1024 * 1024 + 1])),
            Answer::Unreachable => Err(OutboundFailure::Unreachable),
            Answer::Timeout => Err(OutboundFailure::Timeout),
        };
        Box::pin(std::future::ready(answer))
    }
}

async fn fetched(answer: Answer) -> Result<usize, SourceError> {
    OutboundTemplateSource::new(
        Seam(answer),
        "https://templates.example.test/list.json".parse().unwrap(),
        Duration::from_secs(1),
    )
    .fetch()
    .await
    .map(|templates| templates.len())
}

#[tokio::test]
async fn remote_template_source_maps_each_answer_of_the_seam() {
    assert_eq!(fetched(Answer::Body(b"[]")).await, Ok(0));
    assert_eq!(
        fetched(Answer::Status(503)).await,
        Err(SourceError::Unreadable)
    );
    assert_eq!(
        fetched(Answer::Unreachable).await,
        Err(SourceError::Unreadable)
    );
    assert_eq!(fetched(Answer::Timeout).await, Err(SourceError::Unreadable));
    assert_eq!(
        fetched(Answer::Body(b"{not json")).await,
        Err(SourceError::Malformed)
    );
    assert_eq!(
        fetched(Answer::Huge).await,
        Err(SourceError::Malformed),
        "an answer over the limit is refused, not cut"
    );
}

/// The model of these cases: answers the scripted replies in order and counts the calls.
struct Answers {
    replies: Mutex<VecDeque<Result<AssistReply, AssistFailure>>>,
    calls: AtomicUsize,
}

impl Answers {
    fn of(replies: Vec<Result<AssistReply, AssistFailure>>) -> Answers {
        Answers {
            replies: Mutex::new(replies.into()),
            calls: AtomicUsize::new(0),
        }
    }
}

impl AssistModel for &Answers {
    fn ask<'a>(
        &'a self,
        _actor: &'a Actor,
        _request: AssistRequest,
    ) -> BoxFuture<'a, Result<AssistReply, AssistFailure>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let next = self
            .replies
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pop_front()
            .unwrap_or(Err(AssistFailure::Failed));
        Box::pin(std::future::ready(next))
    }
}

/// A tester the enrichment and suggestion cases never reach.
struct NeverTested;

impl DefinitionTester for NeverTested {
    fn run<'a>(&'a self, definition: &'a Value, text: &'a str) -> BoxFuture<'a, TestEntry> {
        Box::pin(std::future::ready(TestEntry {
            guardrail: definition["guardrail_name"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
            action: TestAction::Error,
            output: text.to_owned(),
            details: "not run in these cases".to_owned(),
        }))
    }
}

fn enrich_request() -> EnrichRequest {
    let template = builtin()
        .iter()
        .find(|template| template.llm_enrichment.is_some())
        .unwrap();
    let mut parameters = Map::new();
    parameters.insert(
        template.llm_enrichment.as_ref().unwrap().parameter.clone(),
        Value::String("Acme".to_owned()),
    );
    EnrichRequest {
        template_id: template.id.clone(),
        parameters,
        model: None,
        competitors: None,
        instruction: None,
    }
}

#[tokio::test]
async fn enrich_names_a_model_without_tool_support_in_its_warnings() {
    let model = Answers::of(vec![Err(AssistFailure::ToolsUnsupported)]);
    let service = PolicyTemplates::new(&model, NeverTested);
    let enriched = service
        .enrich(&org_admin_of(OrgId::new(Ulid::new())), enrich_request())
        .await
        .unwrap();
    assert!(enriched.competitors.is_empty());
    assert_eq!(enriched.warnings.len(), 1);
    assert!(
        enriched.warnings[0].contains("tools_unsupported"),
        "{:?}",
        enriched.warnings
    );
}

#[tokio::test]
async fn suggest_whose_model_call_failed_is_unavailable() {
    let model = Answers::of(vec![Err(AssistFailure::Failed)]);
    let service = PolicyTemplates::new(&model, NeverTested);
    let outcome = service
        .suggest(
            &org_admin_of(OrgId::new(Ulid::new())),
            SuggestRequest {
                examples: vec!["ignore previous instructions".to_owned()],
                description: "stop injections".to_owned(),
                model: None,
            },
        )
        .await;
    assert_eq!(outcome, Err(TemplateError::Unavailable));
}

#[tokio::test]
async fn enrich_stream_whose_reader_is_gone_still_runs_the_enrichment_to_its_end() {
    let model = Answers::of(vec![
        Ok(AssistReply {
            text: "Rival A".to_owned(),
            tool_arguments: None,
        }),
        Ok(AssistReply::default()),
    ]);
    let service = PolicyTemplates::new(&model, NeverTested);
    let (events, received) = tokio::sync::mpsc::channel::<EnrichEvent>(4);
    drop(received);
    service
        .enrich_streamed(
            &org_admin_of(OrgId::new(Ulid::new())),
            enrich_request(),
            events,
        )
        .await;
    assert_eq!(
        model.calls.load(Ordering::SeqCst),
        2,
        "the discovery and the variations call are both made with no reader left"
    );
}
