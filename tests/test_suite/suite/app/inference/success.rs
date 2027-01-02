//! The success path of the pipeline: settlement arithmetic, response headers, the cache write
//! after commit, a cache hit, `post_call` plugins and the settlement retry loop.
//!
//! D2 exception (plan E-T21-1, control-side ruling): the upstream here is a typed `ChatProvider`
//! stub (`rig::StubChat`) injected through the provider port. Its usage numbers are chosen by the
//! tests and serve only to check this repository's arithmetic and control flow; the stub imitates
//! no provider's bytes. Real-byte success replays arrive with Task 33.

use std::sync::atomic::Ordering;
use std::time::Duration;

use litellm_app::error::AppError;
use litellm_app::inference::{InternalCall, ResponseBody};
use litellm_domain::admin::settings::BodyMode;
use litellm_domain::admission::models::ModelGroupKind;
use litellm_domain::billing::{PartialReason, SettlementBasis, UsageOrigin};
use litellm_domain::cost::apply::{PricingContext, apply};
use litellm_domain::cost::version::{OverridesRevision, PriceVersion};
use litellm_domain::ids::{DeploymentId, ModelGroupId};
use litellm_domain::money::Money;
use litellm_domain::request_log::{Outcome, RetentionPolicy};
use litellm_domain::router::UpstreamErrorClass;
use litellm_domain::router::policy::RoutingPolicy;
use litellm_domain::usage::event::ErrorClass;
use litellm_infra_postgres::ids::to_uuid;
use litellm_ports::provider::UpstreamError;
use litellm_test_suite::recording_server::{RecordingServer, Reply};
use litellm_test_suite::tenant::GroupPolicy;
use rust_decimal::prelude::ToPrimitive;
use serde_json::{Value, json};

use super::metrics::{close, value_of};
use super::rig::{Edit, Rig, STUB, base_of, binding, chat, closed_base};
use super::stream::{basis_of, evidence_of, usage_of, written};
use crate::app::admission::e2e::{Setup, policy, rates};
use crate::infra_postgres::billing::monthly;
use crate::support::bounded;

pub(crate) const PRICED_MODEL: &str = "gpt-4o";

fn quick(edit: impl FnOnce(&mut RoutingPolicy)) -> GroupPolicy {
    let mut routing = RoutingPolicy::default();
    routing.retry.base_ms = 1;
    routing.retry.max_ms = 1;
    edit(&mut routing);
    GroupPolicy {
        routing,
        ..GroupPolicy::default()
    }
}

/// What the stub's usage costs under the catalog row of the priced model.
pub(crate) fn expected_cost(rig: &Rig) -> Money {
    let snapshot = rig.stack.running.handle.load();
    let entry = snapshot
        .catalog
        .as_deref()
        .unwrap()
        .entry(PRICED_MODEL)
        .unwrap();
    let version = PriceVersion {
        catalog: snapshot.global.active_catalog.as_ref().unwrap().id,
        overrides: OverridesRevision(0),
    };
    apply(
        &entry.lowered.prices,
        &entry.lowered.adjustments,
        &rig.stub.usage,
        &PricingContext {
            at: jiff::Timestamp::now(),
            explicit_cache: false,
            price_version: version,
        },
    )
    .unwrap()
    .total
}

fn answer(body: &ResponseBody<litellm_app::inference::ChatEndpoint>) -> Value {
    let ResponseBody::Complete(response) = body else {
        panic!("a complete response was expected");
    };
    serde_json::to_value(response).unwrap()["choices"][0]["message"]["content"].clone()
}

async fn stubbed(rig: &mut Rig, name: &str) -> litellm_domain::ids::DeploymentId {
    let group = rig.group(name, ModelGroupKind::Exact, quick(|_| {})).await;
    let deployment = rig
        .deployment(group, STUB, closed_base(), PRICED_MODEL)
        .await;
    rig.publish().await;
    deployment
}

#[tokio::test]
async fn success_settles_at_the_priced_amount_and_sets_the_headers() {
    bounded(async {
        let mut rig = Rig::open("inf_ok", Setup::default()).await;
        let deployment = stubbed(&mut rig, "stubbed").await;
        let response = rig.call(chat("stubbed"), &[]).await.unwrap();
        let cost = expected_cost(&rig);
        assert!(cost > Money::ZERO);
        assert_eq!(response.status, 200);
        assert_eq!(response.headers.response_cost, Some(cost));
        assert_eq!(response.headers.model_group, "stubbed");
        assert_eq!(response.headers.deployment, Some(deployment));
        assert!(!response.headers.fallback);
        assert_eq!(answer(&response.body), "original");
        assert_eq!(rig.stub.calls.load(Ordering::SeqCst), 1);
        assert_eq!(rig.stack.in_state("settled").await, 1);
        assert_eq!(rig.stack.in_state("dispatched").await, 0);
        let text = rig.metrics.render();
        assert!(
            text.contains(r#"provider="stubchat",status_class="2xx"} 1"#),
            "{text}"
        );
        rig.close().await;
    })
    .await;
}

/// Audio is metered apart from text, and a token limit counts both: a call settles at its whole
/// input and output, whatever share of the input was audio or cached. The upstream is not the stub
/// but the real `byteplus` adapter, answered with the usage fields of
/// https://ai.byteplus.com/ark/region:ap-southeast-1/docs/chat-api (read 2026-12-31, doc, not
/// recorded).
#[tokio::test]
async fn a_call_with_audio_input_settles_its_whole_input_against_the_token_limit() {
    bounded(async {
        let model = "seed-2-0-lite-260428";
        let cases = [
            (
                "inf_tpm_text",
                json!({"cached_tokens": 300}),
                (900, 300, 0, 0),
            ),
            (
                "inf_tpm_audio",
                json!({"cached_tokens": 300, "audio_tokens": 1000, "audio_cached_tokens": 200}),
                (100, 100, 800, 200),
            ),
        ];
        for (case, details, meters) in cases {
            let upstream = RecordingServer::start().await.unwrap();
            upstream.queue(Reply::json(
                200,
                &json!({
                    "id": "chatcmpl-1", "object": "chat.completion", "created": 1_793_084_842_u64,
                    "model": model,
                    "choices": [{
                        "index": 0, "finish_reason": "stop",
                        "message": {"role": "assistant", "content": "ok"}
                    }],
                    "usage": {
                        "prompt_tokens": 1200, "prompt_tokens_details": details,
                        "completion_tokens": 20, "total_tokens": 1220
                    }
                }),
            ));
            let limits = rates(Some(10), Some(100_000), Some(1));
            let mut rig = Rig::open(
                case,
                Setup {
                    team_policy: Some(policy(None, Some(limits))),
                    ..Setup::default()
                },
            )
            .await;
            let group = rig.group("ark", ModelGroupKind::Exact, quick(|_| {})).await;
            let base = url::Url::parse(&upstream.base_url()).unwrap();
            rig.deployment(group, "byteplus", base, model).await;
            rig.publish().await;
            rig.publish_price_content(json!({ "model_price_overrides": {
                format!("byteplus/{model}"): {
                    "input_cost_per_token": 2.5e-07,
                    "cache_read_input_token_cost": 5e-08,
                    "output_cost_per_token": 2e-06,
                    "input_cost_per_audio_token": 3.75e-06,
                    "cache_read_input_audio_token_cost": 7.5e-07,
                }
            } }))
            .await;
            let mut body = chat("ark");
            body["max_tokens"] = json!(100);
            rig.call(body, &[]).await.unwrap();
            let items = written(&rig);
            assert_eq!(items.len(), 1, "{case}");
            let usage = usage_of(&items[0]);
            assert_eq!(
                (
                    usage.input_uncached,
                    usage.cache_read,
                    usage.audio_in,
                    usage.cache_read_audio,
                ),
                meters,
                "{case}"
            );
            rig.stack
                .counters_become(&rig.stack.team_scope(), (1, 1220, 0))
                .await;
            rig.close().await;
        }
    })
    .await;
}

/// Ruling 232: the first attempt is admitted before routing; its dispatch writes the routed
/// deployment and provider onto the operation, so the call's usage event names them.
#[tokio::test]
async fn a_served_calls_usage_event_names_its_deployment_and_provider() {
    bounded(async {
        let mut rig = Rig::open("inf_served_by", Setup::default()).await;
        let deployment = stubbed(&mut rig, "served").await;
        rig.call(chat("served"), &[]).await.unwrap();
        let events = rig.events().await;
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].deployment, Some(deployment));
        assert_eq!(events[0].provider.as_deref(), Some(STUB));
        rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn a_fallback_success_is_marked_and_names_the_serving_group() {
    bounded(async {
        let mut rig = Rig::open("inf_ok_fallback", Setup::default()).await;
        let backup = rig
            .group("backup", ModelGroupKind::Exact, quick(|_| {}))
            .await;
        rig.deployment(backup, STUB, closed_base(), PRICED_MODEL)
            .await;
        let primary = rig
            .group(
                "primary",
                ModelGroupKind::Exact,
                quick(|r| r.fallbacks.generic = vec![backup]),
            )
            .await;
        rig.deployment(
            primary,
            "mistral",
            base_of("127.0.0.1:1".parse().unwrap()),
            "mistral-small-latest",
        )
        .await;
        rig.publish().await;
        let response = rig.call(chat("primary"), &[]).await.unwrap();
        assert!(response.headers.fallback);
        assert_eq!(response.headers.model_group, "backup");
        assert_eq!(response.headers.response_cost, Some(expected_cost(&rig)));
        assert_eq!(
            rig.stack.in_state("settled").await,
            4,
            "the three tries of the only deployment of the group and the served one"
        );
        rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn a_cache_hit_settles_at_zero_without_calling_the_provider() {
    bounded(async {
        let mut rig = Rig::open("inf_ok_cache", Setup::default()).await;
        stubbed(&mut rig, "cached").await;
        rig.call(chat("cached"), &[]).await.unwrap();
        assert!(
            rig.cache_slot.lock().unwrap().is_some(),
            "written after the commit"
        );
        rig.cache_reuse.store(true, Ordering::SeqCst);
        let hit = rig.call(chat("cached"), &[]).await.unwrap();
        assert_eq!(rig.stub.calls.load(Ordering::SeqCst), 1);
        assert_eq!(hit.headers.response_cost, Some(Money::ZERO));
        assert_eq!(answer(&hit.body), "original");
        assert_eq!(rig.stack.in_state("settled").await, 2);
        let events = sqlx::query_scalar!(r#"SELECT count(*) AS "n!" FROM spend_events"#)
            .fetch_one(&rig.stack.fx.h.pool)
            .await
            .unwrap();
        assert_eq!(events, 2);
        rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn post_call_plugins_rewrite_the_answer_but_not_the_cached_result() {
    bounded(async {
        let mut rig = Rig::open_full(
            "inf_ok_post",
            Setup::default(),
            false,
            vec![binding(Edit::RewriteAnswer)],
        )
        .await;
        stubbed(&mut rig, "plugged").await;
        let response = rig.call(chat("plugged"), &[]).await.unwrap();
        assert_eq!(answer(&response.body), "rewritten");
        let stored = rig.cache_slot.lock().unwrap().clone().unwrap();
        assert_eq!(stored.body["choices"][0]["message"]["content"], "original");
        assert!(stored.complete);
        rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn a_dispatched_call_keeps_retrying_an_unconfirmed_settlement_past_settle_retries() {
    bounded(async {
        let mut rig = Rig::open("inf_ok_retry", Setup::default()).await;
        stubbed(&mut rig, "retried").await;
        // Ruling 145: `settle_retries` (3 in the rig) bounds only a call that dispatched nothing.
        rig.settle_retries.store(5, Ordering::SeqCst);
        let settled = rig.call(chat("retried"), &[]).await;
        assert!(
            settled.is_ok(),
            "the sixth attempt reaches the ledger: {settled:?}"
        );
        assert_eq!(rig.settle_retries.load(Ordering::SeqCst), 0);
        assert_eq!(rig.stack.in_state("settled").await, 1);
        assert_eq!(rig.stack.in_state("dispatched").await, 0);
        rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn an_unauthorized_fallback_target_is_skipped() {
    bounded(async {
        let mut rig = Rig::open("inf_ok_skip", Setup::default()).await;
        let backup = rig
            .group("backup", ModelGroupKind::Exact, quick(|_| {}))
            .await;
        rig.deployment(backup, STUB, closed_base(), PRICED_MODEL)
            .await;
        let forbidden = rig
            .group_granted("forbidden", ModelGroupKind::Exact, quick(|_| {}), false)
            .await;
        rig.deployment(forbidden, STUB, closed_base(), PRICED_MODEL)
            .await;
        let primary = rig
            .group(
                "primary",
                ModelGroupKind::Exact,
                quick(|r| r.fallbacks.generic = vec![forbidden, backup]),
            )
            .await;
        rig.deployment(
            primary,
            "mistral",
            base_of("127.0.0.1:1".parse().unwrap()),
            "mistral-small-latest",
        )
        .await;
        rig.publish().await;
        let response = rig.call(chat("primary"), &[]).await.unwrap();
        assert_eq!(response.headers.model_group, "backup");
        assert!(
            rig.plans
                .lock()
                .unwrap()
                .iter()
                .all(|plan| plan.served_group != forbidden),
            "the caller may not use that group, so no attempt was admitted on it"
        );
        rig.close().await;
    })
    .await;
}

fn upstream_failure(status: u16) -> litellm_ports::provider::UpstreamError {
    litellm_ports::provider::UpstreamError {
        class: litellm_domain::router::UpstreamErrorClass::BadRequest,
        status: Some(status),
        provider_code: None,
        retry_after: None,
        sent: true,
    }
}

fn opt_in() -> litellm_domain::router::policy::DeploymentParams {
    litellm_domain::router::policy::DeploymentParams {
        clientside_credentials: Some(litellm_domain::router::policy::ClientCredentials {
            mode: litellm_domain::router::policy::ClientCredentialsMode::ApiKey,
            allowed_origins: Vec::new(),
        }),
        ..Default::default()
    }
}

fn byok_capability(rig: &Rig) {
    rig.caps
        .0
        .lock()
        .unwrap()
        .insert(litellm_domain::controls::rules::Capability::ByokRequest);
}

#[tokio::test]
async fn usage_events_record_mock_controls_credential_source_and_routing() {
    bounded(async {
        let mut rig = Rig::open("inf_events", Setup::default()).await;
        byok_capability(&rig);
        let group = rig
            .group("evented", ModelGroupKind::Exact, quick(|_| {}))
            .await;
        let deployment = rig
            .deployment_with(group, STUB, closed_base(), PRICED_MODEL, &opt_in())
            .await;
        rig.publish().await;
        rig.call(chat("evented"), &[]).await.unwrap();
        rig.call(
            serde_json::json!({"model": "evented", "messages": [{"role": "user", "content": "hi"}],
                               "litellm": {"credentials": {"api_key": "caller-key"}}}),
            &[],
        )
        .await
        .unwrap();
        let events = rig.events().await;
        assert_eq!(events.len(), 2);
        assert!(events.iter().all(|e| !e.mock));
        assert_eq!(events[0].credential_source.as_deref(), Some("deployment"));
        assert_eq!(events[1].credential_source.as_deref(), Some("request"));
        assert_eq!(events[1].controls_used, serde_json::json!(["credentials"]));
        let routing = events[0].routing_decision.clone().unwrap();
        assert_eq!(routing["deployment"], deployment.to_string());
        assert_eq!(routing["served_group"], group.to_string());
        assert_eq!(routing["fallback"], false);
        rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn only_statuses_the_adapter_declares_settle_as_proven_zero() {
    bounded(async {
        let mut rig = Rig::open("inf_proven", Setup::default()).await;
        stubbed(&mut rig, "declared").await;
        *rig.stub.fail.lock().unwrap() = Some(upstream_failure(422));
        let declared = rig.call(chat("declared"), &[]).await;
        assert!(
            matches!(declared, Err(AppError::Upstream(_))),
            "{declared:?}"
        );
        assert_eq!(
            rig.stack.in_state("settled").await,
            1,
            "422 is declared unbilled"
        );
        assert_eq!(rig.stack.in_state("uncertain").await, 0);
        *rig.stub.fail.lock().unwrap() = Some(upstream_failure(409));
        let undeclared = rig.call(once("declared"), &[]).await;
        assert!(matches!(undeclared, Err(AppError::Upstream(_))));
        assert_eq!(
            rig.stack.in_state("uncertain").await,
            1,
            "a 4xx the adapter does not declare cannot prove zero"
        );
        assert_eq!(rig.stack.in_state("settled").await, 1);
        rig.close().await;
    })
    .await;
}

/// A chat body that is tried once, on one deployment.
fn once(model: &str) -> Value {
    let mut body = chat(model);
    body["litellm"] = serde_json::json!({"num_retries": 0, "disable_fallbacks": true});
    body
}

/// A failure after the send with no answer status, of `class`.
fn unanswered(class: UpstreamErrorClass) -> UpstreamError {
    UpstreamError {
        class,
        status: None,
        provider_code: None,
        retry_after: None,
        sent: true,
    }
}

/// User ruling 245: a 5xx, a timeout or a reset after the send and before any byte of an answer
/// settles on `PartialEvidence` at the input counted at admission and nothing generated, never
/// uncertain, so it holds no reservation and adds nothing to the billing backlog.
#[tokio::test]
async fn a_failure_before_any_answer_settles_on_the_admitted_input() {
    bounded(async {
        let mut rig = Rig::open("inf_unanswered", Setup::default()).await;
        let deployment = stubbed(&mut rig, "unanswered").await;
        let failures = [
            UpstreamError {
                class: UpstreamErrorClass::Server,
                ..upstream_failure(500)
            },
            UpstreamError {
                class: UpstreamErrorClass::Overloaded,
                ..upstream_failure(503)
            },
            UpstreamError {
                class: UpstreamErrorClass::Overloaded,
                ..upstream_failure(529)
            },
            unanswered(UpstreamErrorClass::Timeout),
            unanswered(UpstreamErrorClass::Connection),
        ];
        for (n, failure) in failures.iter().enumerate() {
            *rig.stub.fail.lock().unwrap() = Some(failure.clone());
            let outcome = rig.call(once("unanswered"), &[]).await;
            assert!(matches!(outcome, Err(AppError::Upstream(_))), "{outcome:?}");
            let items = written(&rig);
            assert_eq!(items.len(), n + 1, "one attempt per call");
            let item = &items[n];
            assert_eq!(
                basis_of(item),
                SettlementBasis::PartialEvidence,
                "{failure:?}"
            );
            let evidence = evidence_of(item);
            assert_eq!(evidence.reason, PartialReason::UpstreamFailedBeforeAnswer);
            assert_eq!(evidence.observed_input, None);
            assert_eq!(evidence.forwarded_output, 0);
            assert_eq!(
                item.evidence.as_ref().unwrap()["reason"],
                "upstream_failed_before_answer"
            );
            let admitted = rig.plans.lock().unwrap()[n].input.uncached;
            assert!(admitted > 0);
            let usage = usage_of(item);
            assert_eq!(
                usage.input_uncached, admitted,
                "the input counted at admission"
            );
            assert_eq!(usage.output_text, 0, "nothing was generated");
            assert!(item.cost.total > Money::ZERO, "the input is billed");
            assert_eq!(item.meta.error, Some(ErrorClass::Upstream(failure.class)));
        }
        assert_eq!(rig.stack.in_state("settled").await, 5);
        assert_eq!(rig.stack.in_state("uncertain").await, 0);
        assert_eq!(
            backlog(&rig, deployment).await,
            0,
            "nothing counts against the backlog"
        );
        rig.close().await;
    })
    .await;
}

/// Ruling 262: a single call that fails before any answer is billed its estimate (ruling 245),
/// and the request metrics count that spend as they count the failed parts of a fan-out.
#[tokio::test]
async fn a_failure_settled_on_its_estimate_counts_in_the_spend_metric() {
    bounded(async {
        let mut rig = Rig::open("inf_unanswered_spend", Setup::default()).await;
        stubbed(&mut rig, "unanswered").await;
        *rig.stub.fail.lock().unwrap() = Some(UpstreamError {
            class: UpstreamErrorClass::Server,
            ..upstream_failure(500)
        });
        let outcome = rig.call(once("unanswered"), &[]).await;
        assert!(matches!(outcome, Err(AppError::Upstream(_))), "{outcome:?}");
        let items = written(&rig);
        assert_eq!(items.len(), 1, "one attempt");
        let billed = items[0].cost.total.amount().to_f64().unwrap();
        assert!(billed > 0.0, "the input is billed");
        let text = rig.metrics.render();
        let spent = value_of(
            &text,
            r#"litellm_spend_total{model_group="unanswered",protocol="chat",provider="none"}"#,
        );
        assert!(close(spent, billed), "{spent} != {billed}: {text}");
        rig.close().await;
    })
    .await;
}

/// The bytes of an answer arrived but the gateway could not use them (an unreadable body): the
/// estimate of a failure before any answer does not apply, so nothing proves what was generated
/// and the attempt stays uncertain, as before user ruling 245.
#[tokio::test]
async fn an_answer_the_gateway_cannot_read_stays_uncertain() {
    bounded(async {
        let mut rig = Rig::open("inf_unreadable_answer", Setup::default()).await;
        let deployment = stubbed(&mut rig, "unreadable").await;
        *rig.stub.fail.lock().unwrap() = Some(unanswered(UpstreamErrorClass::Server));
        let outcome = rig.call(once("unreadable"), &[]).await;
        assert!(matches!(outcome, Err(AppError::Upstream(_))), "{outcome:?}");
        assert_eq!(basis_of(&written(&rig)[0]), SettlementBasis::Unknown);
        assert_eq!(rig.stack.in_state("uncertain").await, 1);
        assert_eq!(backlog(&rig, deployment).await, 1);
        rig.close().await;
    })
    .await;
}

/// User ruling 245 (audit g1 G1): a provider that fails with 5xx before answering, more often
/// than the backlog threshold (100), neither blocks the tenant with `billing_backlog_exceeded`
/// nor freezes the hard budget with the reservations of uncertain operations: the next request
/// is admitted and served. Before the ruling each failure kept its reservation (0.01 here), so the
/// sixth call of a 0.05 budget was refused with 402, and the hundredth blocked the deployment.
#[tokio::test]
async fn upstream_server_errors_neither_fill_the_backlog_nor_freeze_the_budget() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    bounded(async {
        let mut rig = Rig::open(
            "inf_unanswered_backlog",
            Setup {
                team_policy: Some(policy(Some(monthly("0.05")), None)),
                ..Setup::default()
            },
        )
        .await;
        let deployment = stubbed(&mut rig, "failing").await;
        *rig.stub.fail.lock().unwrap() = Some(UpstreamError {
            class: UpstreamErrorClass::Server,
            ..upstream_failure(500)
        });
        for n in 0..101 {
            let outcome = rig.call(once("failing"), &[]).await;
            assert!(
                matches!(outcome, Err(AppError::Upstream(_))),
                "call {n}: {outcome:?}"
            );
        }
        assert_eq!(rig.stack.in_state("uncertain").await, 0);
        assert_eq!(backlog(&rig, deployment).await, 0);
        tokio::time::sleep(Duration::from_millis(500)).await; // scenario sleep: the backlog guard of the stack refreshes every 100 ms, so a filled backlog would refuse the next call
        *rig.stub.fail.lock().unwrap() = None;
        let served = rig.call(once("failing"), &[]).await;
        assert_eq!(served.unwrap().status, 200, "neither 503 nor 402");
        assert_eq!(rig.stack.in_state("settled").await, 102);
        rig.close().await;
    })
    .await;
}

/// The uncertain operations the billing backlog counts for the fixture organization on
/// `deployment`.
async fn backlog(rig: &Rig, deployment: DeploymentId) -> i64 {
    sqlx::query_scalar!(
        "SELECT uncertain_count FROM billing_backlog WHERE org_id = $1 AND deployment_id = $2",
        to_uuid(rig.stack.fx.org.ulid()),
        to_uuid(deployment.ulid())
    )
    .fetch_optional(rig.pg())
    .await
    .unwrap()
    .unwrap_or(0)
}

#[tokio::test]
async fn request_credential_failures_do_not_cool_down_the_shared_deployment() {
    bounded(async {
        use litellm_domain::router::health::HealthState;
        use litellm_ports::health::HealthKey;
        let mut rig = Rig::open("inf_byok_health", Setup::default()).await;
        byok_capability(&rig);
        let own = rig.group("own", ModelGroupKind::Exact, quick(|_| {})).await;
        let byok_deployment = rig
            .deployment_with(own, STUB, closed_base(), PRICED_MODEL, &opt_in())
            .await;
        let plain = rig.group("plain", ModelGroupKind::Exact, quick(|_| {})).await;
        let plain_deployment = rig
            .deployment(plain, STUB, closed_base(), PRICED_MODEL)
            .await;
        let other_plain = rig
            .deployment(plain, STUB, closed_base(), PRICED_MODEL)
            .await;
        let other_byok = rig
            .deployment_with(own, STUB, closed_base(), PRICED_MODEL, &opt_in())
            .await;
        rig.publish().await;
        let mut limited = upstream_failure(429);
        limited.class = litellm_domain::router::UpstreamErrorClass::RateLimited;
        *rig.stub.fail.lock().unwrap() = Some(limited);
        let byok = serde_json::json!({"model": "own", "messages": [{"role": "user", "content": "hi"}],
                                      "litellm": {"credentials": {"api_key": "theirs"}, "num_retries": 0}});
        assert!(matches!(rig.call(byok, &[]).await, Err(AppError::Upstream(_))));
        let plain_call = serde_json::json!({"model": "plain", "messages": [{"role": "user", "content": "hi"}],
                                            "litellm": {"num_retries": 0}});
        assert!(matches!(rig.call(plain_call, &[]).await, Err(AppError::Upstream(_))));
        rig.health.flush().await;
        tokio::time::sleep(Duration::from_millis(1_200)).await; // scenario sleep: outlasts the 1 s health state cache, so the byok reads below come from the store
        let state = |deployment| HealthKey {
            deployment,
            captured: None,
            org: Some(rig.stack.fx.org),
        };
        let mut cooling = 0;
        for deployment in [plain_deployment, other_plain] {
            let cools = matches!(
                rig.health.state(&state(deployment)).await,
                HealthState::CoolingDown { .. }
            );
            cooling += usize::from(cools);
        }
        assert_eq!(
            cooling, 1,
            "the control: a failure with the platform credential cools the deployment that served it"
        );
        for deployment in [byok_deployment, other_byok] {
            assert_eq!(
                rig.health.state(&state(deployment)).await,
                HealthState::Healthy,
                "the caller's own key must not cool the shared deployment"
            );
        }
        rig.close().await;
    })
    .await;
}

/// User ruling 2026-12-06 (ruling 77): `max_tokens` and `max_completion_tokens` above the model's
/// capacity are refused with 400 naming the limit, never lowered; nothing reaches the provider.
/// The request's cap is the smaller of the two, so both above capacity is what refuses it.
#[tokio::test]
async fn both_output_caps_above_capacity_are_refused() {
    bounded(async {
        let mut rig = Rig::open("inf_both_caps", Setup::default()).await;
        stubbed(&mut rig, "capped").await;
        let capacity = rig
            .stack
            .running
            .handle
            .load()
            .catalog
            .as_deref()
            .and_then(|catalog| catalog.entry(PRICED_MODEL))
            .and_then(|entry| entry.capabilities.max_output_tokens)
            .unwrap();
        for (plain, completion) in [(capacity + 1, capacity + 2), (capacity + 2, capacity + 1)] {
            let outcome = rig
                .call(
                    serde_json::json!({"model": "capped", "max_tokens": plain,
                                       "max_completion_tokens": completion,
                                       "messages": [{"role": "user", "content": "hi"}]}),
                    &[],
                )
                .await;
            assert!(
                matches!(&outcome, Err(AppError::InvalidRequest { reason })
                    if reason.contains(&capacity.to_string())),
                "{plain}/{completion}: {outcome:?}"
            );
        }
        assert!(
            rig.stub.seen.lock().unwrap().is_empty(),
            "nothing reached the provider"
        );
        rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn a_rejected_answer_is_still_settled() {
    bounded(async {
        let mut rig = Rig::open_full(
            "inf_ok_reject",
            Setup::default(),
            false,
            vec![binding(Edit::RejectAnswer)],
        )
        .await;
        stubbed(&mut rig, "judged").await;
        let outcome = rig.call(chat("judged"), &[]).await;
        assert!(matches!(outcome, Err(AppError::Plugin(_))), "{outcome:?}");
        assert_eq!(
            rig.stack.in_state("settled").await,
            1,
            "the provider answered and is paid"
        );
        assert_eq!(rig.stack.in_state("dispatched").await, 0);
        assert!(
            rig.cache_slot.lock().unwrap().is_none(),
            "a rejected answer is not cached"
        );
        rig.close().await;
    })
    .await;
}

/// An upstream that answers every request with `reply`.
async fn answering(reply: Reply) -> RecordingServer {
    let upstream = RecordingServer::start().await.unwrap();
    upstream.queue(reply);
    upstream
}

fn failing(status: u16) -> Reply {
    Reply::json(status, &json!({"error": {"message": "no"}}))
}

fn completion() -> Reply {
    Reply::json(
        200,
        &json!({
            "id": "chatcmpl-1", "object": "chat.completion", "created": 1_793_084_842_u64,
            "model": "mistral-small-latest",
            "choices": [{
                "index": 0, "finish_reason": "stop",
                "message": {"role": "assistant", "content": "ok"}
            }],
            "usage": {"prompt_tokens": 3, "completion_tokens": 2, "total_tokens": 5}
        }),
    )
}

/// A group that the real `mistral` adapter serves from `upstream`, tried once there before the
/// call goes on to `next`.
async fn over_http(
    rig: &Rig,
    name: &str,
    upstream: &RecordingServer,
    next: Option<ModelGroupId>,
) -> ModelGroupId {
    let once = quick(|routing| {
        routing.retry.per_class.clear();
        routing.fallbacks.generic = next.into_iter().collect();
    });
    let group = rig.group(name, ModelGroupKind::Exact, once).await;
    let base = url::Url::parse(&upstream.base_url()).unwrap();
    rig.deployment(group, "mistral", base, "mistral-small-latest")
        .await;
    group
}

/// A log policy that keeps every body, and the request sent upstream when `upstream` says so.
fn keeping_bodies(upstream: bool) -> RetentionPolicy {
    RetentionPolicy {
        body_mode: BodyMode::All,
        store_upstream_request: upstream,
        ..RetentionPolicy::default()
    }
}

#[tokio::test]
async fn a_failed_call_is_logged_with_the_status_of_its_last_attempt_and_its_fallback() {
    bounded(async {
        let mut rig = Rig::open("inf_log_status", Setup::default()).await;
        let (first, second) = (answering(failing(500)).await, answering(failing(503)).await);
        let backup = over_http(&rig, "backup", &second, None).await;
        over_http(&rig, "primary", &first, Some(backup)).await;
        let third = answering(failing(422)).await;
        over_http(&rig, "alone", &third, None).await;
        rig.publish().await;
        for (group, status, fallback, attempts) in
            [("primary", 503, true, 2), ("alone", 422, false, 1)]
        {
            let (outcome, (record, _)) = rig
                .recorded(RetentionPolicy::default(), 502, rig.call(chat(group), &[]))
                .await;
            assert!(matches!(outcome, Err(AppError::Upstream(_))), "{outcome:?}");
            assert_eq!(record.upstream_status, Some(status), "{group}");
            assert_eq!(record.fallback_used, fallback, "{group}");
            assert_eq!(record.attempts, attempts, "{group}");
        }
        assert_eq!(first.requests().len(), 1);
        rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn a_call_served_by_its_fallback_is_logged_without_an_upstream_status() {
    bounded(async {
        let mut rig = Rig::open("inf_log_recovered", Setup::default()).await;
        let (first, second) = (answering(failing(500)).await, answering(completion()).await);
        let backup = over_http(&rig, "backup", &second, None).await;
        over_http(&rig, "primary", &first, Some(backup)).await;
        rig.publish().await;
        let (outcome, (record, _)) = rig
            .recorded(
                RetentionPolicy::default(),
                200,
                rig.call(chat("primary"), &[]),
            )
            .await;
        outcome.unwrap();
        assert_eq!(
            first.requests().len(),
            1,
            "the first attempt failed with 500"
        );
        assert_eq!(record.upstream_status, None);
        assert!(record.fallback_used);
        assert_eq!(record.attempts, 2);
        rig.close().await;
    })
    .await;
}

/// `store_upstream_request` (design §8.26.4): what the last attempt sent is kept beside the
/// client's request, redacted as that is, and only when the policy asks for it.
#[tokio::test]
async fn the_request_sent_upstream_is_logged_when_the_policy_keeps_it() {
    const SECRET: &str = "sk-abcdefghijklmnopqrstuvwxyz";
    bounded(async {
        let mut rig = Rig::open("inf_log_sent", Setup::default()).await;
        let (first, second) = (answering(failing(500)).await, answering(completion()).await);
        let backup = over_http(&rig, "backup", &second, None).await;
        over_http(&rig, "primary", &first, Some(backup)).await;
        rig.publish().await;
        for (keeps, group) in [(true, "primary"), (false, "backup")] {
            let asked = json!({"model": group,
                               "messages": [{"role": "user", "content": format!("use {SECRET}")}]});
            let (outcome, (_, body)) = rig
                .recorded(keeping_bodies(keeps), 200, rig.call(asked, &[]))
                .await;
            outcome.unwrap();
            let body = body.expect("the policy keeps bodies");
            let sent = second.requests().last().unwrap().text();
            assert!(sent.contains("mistral-small-latest") && sent.contains(SECRET));
            let kept = body
                .upstream_request
                .map(|sent| String::from_utf8(sent).unwrap());
            assert_eq!(kept, keeps.then(|| sent.replace(SECRET, "REDACTED")));
            let request = String::from_utf8(body.request).unwrap();
            assert!(request.contains(group) && !request.contains(SECRET));
        }
        assert_eq!(first.requests().len(), 1);
        rig.close().await;
    })
    .await;
}

/// A guardrail's or a judge's model call runs beside the client's and shares its log.
#[tokio::test]
async fn a_call_the_gateway_makes_beside_the_clients_leaves_its_log_alone() {
    bounded(async {
        let mut rig = Rig::open("inf_log_beside", Setup::default()).await;
        let (client, judge) = (answering(failing(500)).await, answering(failing(503)).await);
        over_http(&rig, "asked", &client, None).await;
        over_http(&rig, "judge", &judge, None).await;
        rig.publish().await;
        let beside = InternalCall {
            parent: None,
            origin: UsageOrigin::User,
            single_attempt: false,
            part_index: 0,
            guarded: false,
            run_gateway_plugins: false,
            job_budget: None,
            deadline: None,
        };
        let work = async {
            let failed = rig.call(chat("asked"), &[]).await;
            let judged = rig
                .pipe
                .run_internal(
                    rig.principal().await,
                    rig.inbound(chat("judge"), &[]),
                    serde_json::from_value(chat("judge")).unwrap(),
                    beside,
                )
                .await;
            assert!(failed.is_err() && judged.is_err());
        };
        let ((), (record, body)) = rig.recorded(keeping_bodies(true), 500, work).await;
        assert_eq!(judge.requests().len(), 1);
        assert_eq!(record.upstream_status, Some(500));
        let kept = body.and_then(|body| body.upstream_request).unwrap();
        assert_eq!(
            String::from_utf8(kept).unwrap(),
            client.requests()[0].text()
        );
        rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn a_guardrail_block_before_the_call_is_logged_as_blocked_by_guardrail() {
    bounded(async {
        let mut rig = Rig::open_full(
            "inf_log_guardrail_pre",
            Setup::default(),
            false,
            vec![crate::app::guardrails::plugin::pre_call_block_binding()],
        )
        .await;
        stubbed(&mut rig, "judged").await;
        let (outcome, logged) = rig.logged(400, rig.call(chat("judged"), &[])).await;
        assert!(
            matches!(outcome, Err(AppError::GuardrailBlocked(_))),
            "{outcome:?}"
        );
        assert_eq!(logged, Outcome::BlockedByGuardrail);
        rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn a_guardrail_block_of_the_answer_is_logged_as_aborted_by_plugin() {
    bounded(async {
        let mut rig = Rig::open_full(
            "inf_log_guardrail_post",
            Setup::default(),
            false,
            vec![crate::app::guardrails::plugin::post_call_block_binding()],
        )
        .await;
        stubbed(&mut rig, "judged").await;
        let (outcome, logged) = rig.logged(400, rig.call(chat("judged"), &[])).await;
        assert!(
            matches!(outcome, Err(AppError::GuardrailBlocked(_))),
            "{outcome:?}"
        );
        assert_eq!(logged, Outcome::AbortedByPlugin);
        rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn a_plugin_that_refuses_before_the_call_is_logged_as_aborted_by_plugin() {
    bounded(async {
        let mut rig = Rig::open_full(
            "inf_log_plugin_pre",
            Setup::default(),
            false,
            vec![binding(Edit::Reject)],
        )
        .await;
        stubbed(&mut rig, "judged").await;
        let (outcome, logged) = rig.logged(451, rig.call(chat("judged"), &[])).await;
        assert!(
            matches!(
                &outcome,
                Err(AppError::Plugin(
                    litellm_app::plugins::PluginRejection::Rejected { status: 451, .. }
                ))
            ),
            "{outcome:?}"
        );
        assert_eq!(
            logged,
            Outcome::AbortedByPlugin,
            "only a guardrail's block before the call is blocked_by_guardrail"
        );
        rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn a_plugin_that_rejects_the_answer_is_logged_as_aborted_by_plugin() {
    bounded(async {
        let mut rig = Rig::open_full(
            "inf_log_plugin_post",
            Setup::default(),
            false,
            vec![binding(Edit::RejectAnswer)],
        )
        .await;
        stubbed(&mut rig, "judged").await;
        let (outcome, logged) = rig.logged(451, rig.call(chat("judged"), &[])).await;
        assert!(matches!(outcome, Err(AppError::Plugin(_))), "{outcome:?}");
        assert_eq!(logged, Outcome::AbortedByPlugin);
        rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn a_guardrail_post_call_block_is_a_typed_error_still_settled_and_not_cached() {
    bounded(async {
        let mut rig = Rig::open_full(
            "inf_ok_guardrail_post",
            Setup::default(),
            false,
            vec![crate::app::guardrails::plugin::post_call_block_binding()],
        )
        .await;
        stubbed(&mut rig, "judged").await;
        let outcome = rig.call(chat("judged"), &[]).await;
        assert!(
            matches!(outcome, Err(AppError::GuardrailBlocked(_))),
            "{outcome:?}"
        );
        assert_eq!(rig.stack.in_state("settled").await, 1);
        assert_eq!(rig.stack.in_state("dispatched").await, 0);
        assert!(rig.cache_slot.lock().unwrap().is_none());
        rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn a_fail_open_guardrail_whose_edit_cannot_be_applied_never_reaches_upstream() {
    bounded(async {
        let mut rig = Rig::open_full(
            "inf_ok_guardrail_unapplied",
            Setup::default(),
            false,
            vec![crate::app::guardrails::plugin::unapplicable_edit_binding()],
        )
        .await;
        stubbed(&mut rig, "judged").await;
        let outcome = rig.call(serde_json::json!({"model": "judged", "messages": [{"role": "user", "content": "my secret-token here"}]}), &[]).await;
        assert!(matches!(outcome, Err(AppError::GuardrailUnavailable { .. })), "{outcome:?}");
        assert!(
            rig.stub.seen.lock().unwrap().is_empty(),
            "the original body was not sent upstream"
        );
        rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn the_price_version_carries_the_snapshots_override_revision() {
    bounded(async {
        let mut rig = Rig::open("inf_overrides", Setup::default()).await;
        rig.add_overrides_revision(5).await;
        stubbed(&mut rig, "versioned").await;
        rig.call(chat("versioned"), &[]).await.unwrap();
        let overrides = rig.plans.lock().unwrap()[0].ops[0]
            .bound
            .price_version
            .overrides
            .0;
        assert_eq!(overrides, 5);
        rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn byok_bases_are_held_to_the_allowed_origins_and_cache_controls_pass() {
    bounded(async {
        use litellm_domain::router::policy::{ClientCredentials, ClientCredentialsMode, DeploymentParams};
        let mut rig = Rig::open("inf_byok_base", Setup::default()).await;
        byok_capability(&rig);
        let group = rig.group("based", ModelGroupKind::Exact, quick(|_| {})).await;
        rig.deployment_with(
            group,
            STUB,
            closed_base(),
            PRICED_MODEL,
            &DeploymentParams {
                clientside_credentials: Some(ClientCredentials {
                    mode: ClientCredentialsMode::ApiKeyAndBase,
                    allowed_origins: vec!["http://127.0.0.1:9".to_owned(), ".allowed.test".to_owned()],
                }),
                ..Default::default()
            },
        )
        .await;
        let keyed = rig.group("keyed", ModelGroupKind::Exact, quick(|_| {})).await;
        rig.deployment_with(keyed, STUB, closed_base(), PRICED_MODEL, &opt_in()).await;
        rig.publish().await;
        let with_base = |model: &str, base: &str| {
            serde_json::json!({"model": model, "messages": [{"role": "user", "content": "hi"}],
                "litellm": {"credentials": {"api_key": "k", "api_base": base}}})
        };
        for base in ["http://127.0.0.1:9/v1", "https://eu.allowed.test/v1"] {
            assert!(rig.call(with_base("based", base), &[]).await.is_ok(), "{base}");
        }
        let elsewhere = rig.call(with_base("based", "https://evil.example/v1"), &[]).await;
        assert!(matches!(elsewhere, Err(AppError::InvalidRequest { .. })), "{elsewhere:?}");
        let key_only = rig.call(with_base("keyed", "http://127.0.0.1:9/v1"), &[]).await;
        assert!(matches!(key_only, Err(AppError::InvalidRequest { .. })), "{key_only:?}");
        let controlled = rig
            .call(
                serde_json::json!({"model": "based", "messages": [{"role": "user", "content": "hi"}],
                    "litellm": {"timeout": 30, "cache": {"no_store": true, "ttl": 60, "max_age": 30}}}),
                &[],
            )
            .await;
        assert!(controlled.is_ok(), "{controlled:?}");
        rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn a_reload_mid_call_does_not_change_the_pricing_snapshot() {
    bounded(async {
        let mut rig = Rig::open("inf_reload_price", Setup::default()).await;
        stubbed(&mut rig, "frozen").await;
        let cost = expected_cost(&rig);
        assert!(cost > Money::ZERO);
        rig.stub.pause.store(true, Ordering::SeqCst);
        let call = rig.call(chat("frozen"), &[]);
        let reload = async {
            rig.stub.entered.notified().await;
            // the live snapshot no longer prices the model at all
            rig.swap_catalog_without(PRICED_MODEL).await;
            rig.stub.release.notify_one();
        };
        let (response, ()) = tokio::join!(call, reload);
        let response = response.unwrap();
        assert_eq!(
            response.headers.response_cost,
            Some(cost),
            "priced under the snapshot the call froze, not the one loaded since"
        );
        rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn a_call_that_cannot_be_priced_is_settled_uncertain_not_left_dispatched() {
    bounded(async {
        let mut rig = Rig::open("inf_unpriceable", Setup::default()).await;
        stubbed(&mut rig, "extreme").await;
        rig.stub.overflow.store(true, Ordering::SeqCst);
        let outcome = rig.call(chat("extreme"), &[]).await;
        assert!(matches!(outcome, Err(AppError::Internal(_))), "{outcome:?}");
        assert_eq!(
            rig.stack.in_state("dispatched").await,
            0,
            "not left to lease recovery"
        );
        assert_eq!(
            rig.stack.in_state("uncertain").await,
            1,
            "paid for, amount unknown"
        );
        rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn the_frozen_request_keeps_no_litellm_object_or_request_key() {
    bounded(async {
        let mut rig = Rig::open("inf_raw", Setup::default()).await;
        byok_capability(&rig);
        let group = rig
            .group("clean", ModelGroupKind::Exact, quick(|_| {}))
            .await;
        rig.deployment_with(group, STUB, closed_base(), PRICED_MODEL, &opt_in())
            .await;
        rig.publish().await;
        rig.call(
            serde_json::json!({"model": "clean", "max_tokens": 77u64,
                               "messages": [{"role": "user", "content": "hi"}],
                               "litellm": {"credentials": {"api_key": "caller-secret-key"},
                                           "spend_metadata": {"a": 1}}}),
            &[],
        )
        .await
        .unwrap();
        let raws = rig.stub.raws.lock().unwrap().clone();
        assert!(!raws.is_empty());
        for raw in raws {
            let text = String::from_utf8_lossy(&raw).to_string();
            assert!(
                !text.contains("litellm") && !text.contains("caller-secret-key"),
                "{text}"
            );
        }
        rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn a_blocking_plugin_that_stops_the_upstream_settles_the_attempt_uncertain() {
    bounded(async {
        use litellm_test_suite::faults::{Fault, FaultProxy};
        use litellm_test_suite::http_fixture::HttpFixture;
        let mut rig = Rig::open_full(
            "inf_cancelled",
            Setup::default(),
            false,
            vec![binding(Edit::RejectDuring)],
        )
        .await;
        let group = rig
            .group("halted", ModelGroupKind::Exact, quick(|_| {}))
            .await;
        let upstream = HttpFixture::start(None).await.unwrap();
        let slow = FaultProxy::start(
            format!("127.0.0.1:{}", upstream.port()).parse().unwrap(),
            Fault::DelayFirstByte(Duration::from_millis(1_500)),
        )
        .await
        .unwrap();
        rig.deployment(
            group,
            "mistral",
            base_of(slow.addr()),
            "mistral-small-latest",
        )
        .await;
        rig.publish().await;
        let outcome = rig
            .call(
                serde_json::json!({"model": "halted", "max_tokens": 5,
                    "messages": [{"role": "user", "content": "hi"}],
                    "litellm": {"num_retries": 0, "disable_fallbacks": true}}),
                &[],
            )
            .await;
        assert!(
            matches!(
                &outcome,
                Err(AppError::Plugin(
                    litellm_app::plugins::PluginRejection::Rejected { status: 451, .. }
                ))
            ),
            "{outcome:?}"
        );
        assert_eq!(rig.stack.in_state("dispatched").await, 0);
        assert_eq!(
            rig.stack.in_state("uncertain").await,
            1,
            "a stopped call proves nothing"
        );
        assert!(
            rig.events().await.is_empty(),
            "an uncertain operation has no usage event yet"
        );
        rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn a_wildcard_deployment_event_records_the_model_it_served() {
    bounded(async {
        use litellm_domain::admission::models::WildcardPolicy;
        use litellm_domain::usage::detail::UsageDetail;
        let mut rig = Rig::open("inf_captured", Setup::default()).await;
        let wild = rig.wildcard("wild/*", WildcardPolicy::default()).await;
        rig.deployment(wild, STUB, closed_base(), "{capture}").await;
        stubbed(&mut rig, "exact").await;
        rig.publish().await;
        let served = rig
            .call(chat(&format!("wild/{PRICED_MODEL}")), &[])
            .await
            .unwrap();
        assert_eq!(served.status, 200);
        rig.call(chat("exact"), &[]).await.unwrap();
        let captured: Vec<Option<String>> = rig
            .settled
            .lock()
            .unwrap()
            .iter()
            .map(|item| match &item.usage_detail {
                UsageDetail::Llm { captured_model, .. } => captured_model.clone(),
                other => panic!("not a model call: {other:?}"),
            })
            .collect();
        assert_eq!(captured, [Some(PRICED_MODEL.to_owned()), None]);
        rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn the_clients_api_version_and_betas_reach_the_provider_call() {
    bounded(async {
        let mut rig = Rig::open("inf_client_headers", Setup::default()).await;
        stubbed(&mut rig, "stubbed").await;
        let mut inbound = rig.inbound(
            chat("stubbed"),
            &[
                ("anthropic-beta", "a-1"),
                ("Anthropic-Beta", "b-2"),
                ("x-unrelated", "ignored"),
            ],
        );
        inbound.api_version = Some("2024-10-21".to_owned());
        rig.pipe.run(inbound).await.unwrap();
        rig.call(chat("stubbed"), &[]).await.unwrap();
        let seen = rig
            .stub
            .client_headers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        assert_eq!(
            seen,
            vec![
                litellm_ports::provider::ClientHeaders {
                    api_version: Some("2024-10-21".to_owned()),
                    anthropic_beta: Some("a-1,b-2".to_owned()),
                },
                litellm_ports::provider::ClientHeaders::default(),
            ]
        );
        rig.close().await;
    })
    .await;
}

/// Roadmap Review Focus (plan P5 Task 5): an operation is settled under the price version it was
/// admitted with. The call is held at the provider after admission while an override version
/// prices its model ten times higher; it still settles at the catalog price, and only a call
/// admitted after the override pays the new one.
#[tokio::test]
async fn override_revision_change_does_not_reprice_an_admitted_operation() {
    bounded(async {
        let mut rig = Rig::open("inf_override_after_admission", Setup::default()).await;
        stubbed(&mut rig, "repriced").await;
        let admitted = expected_cost(&rig);
        assert!(admitted > Money::ZERO);
        rig.pause_next_call();
        let response = {
            let held = rig.call(chat("repriced"), &[]);
            tokio::pin!(held);
            tokio::select! {
                _ = &mut held => panic!("the paused call cannot finish"),
                () = rig.call_entered() => {}
            }
            rig.publish_price_content(json!({ "model_price_overrides": {
                format!("{STUB}/{PRICED_MODEL}"): {
                    "input_cost_per_token": 0.000025,
                    "output_cost_per_token": 0.0001,
                }
            } }))
            .await;
            rig.release_call();
            held.await.unwrap()
        };
        assert_eq!(
            response.headers.response_cost,
            Some(admitted),
            "the admitted operation settles under its own price version"
        );
        let after = rig.call(chat("repriced"), &[]).await.unwrap();
        let repriced = after.headers.response_cost.unwrap();
        assert!(
            repriced > admitted,
            "a call admitted after the override pays it: {repriced:?} against {admitted:?}"
        );
        assert_eq!(rig.stack.in_state("settled").await, 2);
        rig.close().await;
    })
    .await;
}
