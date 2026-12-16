//! Deployment health administration (plan P10 Task 21; design §8.26.6, §8.11.4, §8.14.1) over
//! PostgreSQL and Redis. The upstream call of a manual check is the recording fake of the rig:
//! the real call and its billing to the system team belong to the active probe, whose billing
//! is covered with the probe itself and whose live case is
//! `app::jobs_p3::manual_check_against_a_real_upstream_is_healthy_and_billed_to_the_system_team`,
//! recorded as acceptance debt.

use std::collections::BTreeSet;
use std::net::IpAddr;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::future::BoxFuture;
use jiff::SignedDuration;
use litellm_app::UlidGen;
use litellm_app::admin::failure::AdminFailure;
use litellm_app::admin::health::{
    HealthAdmin, HealthFlows, HealthParts, HistoryRequest, PauseView, PodLookup, PodsOutcome,
    bounded_message,
};
use litellm_domain::authz::{AuthMethod, Caller, KeyScope, Role, RoleGrant, RoleScope, Subject};
use litellm_domain::ids::{ApiKeyId, DeploymentId, ModelGroupId, OrgId, UserId};
use litellm_domain::router::affinity::AffinityKey;
use litellm_domain::router::health::HealthState;
use litellm_domain::router::policy::K8sEndpoint;
use litellm_infra_postgres::billing::{BillingConfig, PgBillingRepo};
use litellm_infra_postgres::health_checks::PgHealthChecks;
use litellm_infra_postgres::ids::to_uuid;
use litellm_infra_redis::{KeySpace, RedisHealthStore, RedisManualCheckGate};
use litellm_ports::audit::AuditEntry;
use litellm_ports::health::{
    CooldownOpened, HealthError, HealthKey, HealthReport, HealthStore, MinuteUsage,
};
use litellm_ports::health_log::{
    CheckSource, DeploymentProbe, HealthCheckEntry, HealthCheckLog, MAX_ERROR_MESSAGE_BYTES,
    ManualCheckError,
};
use litellm_ports::tenancy::Actor;
use litellm_test_suite::redis::TestRedis;
use litellm_util::redaction::{DEFAULT_MINIMUM_CUSTOM_KEY_LENGTH, SecretRedactor};
use ulid::Ulid;

use crate::app::keys::{Fx, TestClock, fixture};
use crate::infra_redis::limiter::connect;
use crate::support::bounded;

/// A manual check that answers `healthy` and writes its row like the real one; it keeps the
/// audit rows it was handed (the real probe commits them with its settlement).
struct FakeProbe {
    log: PgHealthChecks,
    clock: TestClock,
    audits: Mutex<Vec<AuditEntry>>,
}

impl DeploymentProbe for FakeProbe {
    fn check(
        &self,
        deployment: DeploymentId,
        audit: AuditEntry,
    ) -> BoxFuture<'_, Result<HealthCheckEntry, ManualCheckError>> {
        Box::pin(async move {
            let requested_by = audit.actor_id.clone();
            self.audits.lock().unwrap().push(audit);
            let entry = HealthCheckEntry {
                deployment_id: deployment,
                model_group_id: None,
                checked_at: litellm_ports::clock::Clock::now(&self.clock),
                source: CheckSource::Manual,
                status: "healthy".to_owned(),
                latency_ms: Some(12),
                error_class: None,
                error_message: None,
                checked_by: Some(requested_by),
                instance_id: None,
            };
            self.log
                .record(entry.clone())
                .await
                .map_err(|e| ManualCheckError::Failed(e.to_string()))?;
            Ok(entry)
        })
    }
}

#[derive(Default)]
struct FakePods {
    lookups: AtomicU32,
    /// The next lookups fail.
    fail: AtomicBool,
}

/// The rig keeps its own handle on the pods; the service holds this wrapper.
struct SharedPods(Arc<FakePods>);

impl PodLookup for SharedPods {
    fn fresh_pods(
        &self,
        _deployment: DeploymentId,
        _endpoint: &K8sEndpoint,
    ) -> BoxFuture<'_, Result<Vec<IpAddr>, String>> {
        self.0.lookups.fetch_add(1, Ordering::SeqCst);
        if self.0.fail.load(Ordering::SeqCst) {
            return Box::pin(async { Err("the pod lookup was refused".to_owned()) });
        }
        Box::pin(async { Ok(vec!["10.0.0.7".parse().unwrap()]) })
    }
}

type Service =
    HealthAdmin<PgHealthChecks, SharedProbe, PgBillingRepo, SharedPods, RedisManualCheckGate>;

/// The rig keeps its own handle on the probe; the service holds this wrapper.
struct SharedProbe(Arc<FakeProbe>);

impl DeploymentProbe for SharedProbe {
    fn check(
        &self,
        deployment: DeploymentId,
        audit: AuditEntry,
    ) -> BoxFuture<'_, Result<HealthCheckEntry, ManualCheckError>> {
        self.0.check(deployment, audit)
    }
}

struct Rig {
    fx: Fx,
    _redis: TestRedis,
    service: Service,
    probe: Arc<FakeProbe>,
    pods: Arc<FakePods>,
    log: PgHealthChecks,
}

async fn rig(case: &str) -> Rig {
    let fx = fixture(case).await;
    let redis = TestRedis::new(case).unwrap();
    let client = connect(&redis).await;
    let log = PgHealthChecks::new(&fx.h.pools);
    let probe = Arc::new(FakeProbe {
        log: log.clone(),
        clock: fx.clock.clone(),
        audits: Mutex::default(),
    });
    let pods = Arc::new(FakePods::default());
    let service = HealthAdmin::new(HealthParts {
        reads: log.clone(),
        probe: SharedProbe(Arc::clone(&probe)),
        store: Arc::new(RedisHealthStore::new(
            client.clone(),
            KeySpace::new(redis.prefix()),
        )) as Arc<dyn HealthStore>,
        billing: PgBillingRepo::new(
            &fx.h.pools,
            BillingConfig {
                lease_ttl: Duration::from_secs(600),
                accrual_lookback_days: 7,
            },
            Arc::new(UlidGen),
        ),
        pods: SharedPods(Arc::clone(&pods)),
        limiter: RedisManualCheckGate::new(client.clone(), KeySpace::new(redis.prefix())),
        redactor: SecretRedactor::new(DEFAULT_MINIMUM_CUSTOM_KEY_LENGTH).unwrap(),
    });
    Rig {
        fx,
        _redis: redis,
        service,
        probe,
        pods,
        log,
    }
}

const URL_ENDPOINT: &str = r#"{"kind":"url","base_url":"https://api.example.test/v1"}"#;
const K8S_ENDPOINT: &str = r#"{"kind":"k8s_service","scheme":"http","service_host":"svc.ns.svc.cluster.local","port":8080,"allowed_cidrs":["10.0.0.0/8"]}"#;

/// A live deployment of `owner` (`None`: gateway-wide) with its model group.
async fn deployment(rig: &Rig, owner: Option<OrgId>, endpoint: &str) -> DeploymentId {
    let group = ModelGroupId::new(Ulid::new());
    let id = DeploymentId::new(Ulid::new());
    let owner = owner.map(|o| to_uuid(o.ulid()));
    sqlx::query!(
        "INSERT INTO model_groups (id, owner_org, name) VALUES ($1, $2, $3)",
        to_uuid(group.ulid()),
        owner,
        format!("group-{id}")
    )
    .execute(&rig.fx.h.pool)
    .await
    .unwrap();
    let endpoint: serde_json::Value = serde_json::from_str(endpoint).unwrap();
    sqlx::query!(
        "INSERT INTO deployments (id, model_group_id, owner_org, provider, endpoint, upstream_model)
         VALUES ($1, $2, $3, 'openai', $4, 'gpt-test')",
        to_uuid(id.ulid()),
        to_uuid(group.ulid()),
        owner,
        endpoint
    )
    .execute(&rig.fx.h.pool)
    .await
    .unwrap();
    id
}

fn platform(user: UserId, role: Role) -> Actor {
    Actor {
        subject: Subject {
            caller: Caller::Session { user },
            grants: vec![RoleGrant {
                role,
                scope: RoleScope::Platform,
            }],
        },
        audit_id: user.to_string(),
    }
}

fn history(deployment: DeploymentId) -> HistoryRequest {
    HistoryRequest {
        deployment,
        source: None,
        from: None,
        to: None,
        after: None,
        limit: 50,
    }
}

#[test]
fn error_message_is_redacted_and_bounded() {
    let redactor = SecretRedactor::new(DEFAULT_MINIMUM_CUSTOM_KEY_LENGTH).unwrap();
    let key = "sk-abcdefghijklmnopqrstuvwxyz0123456789ABCD";
    let text = bounded_message(
        &redactor,
        &format!("upstream said: bad key {key} {}", "x".repeat(2_000)),
    );
    assert!(!text.contains(key));
    assert!(text.len() <= MAX_ERROR_MESSAGE_BYTES);
    let multibyte = bounded_message(&redactor, &"é".repeat(2_000));
    assert!(multibyte.len() <= MAX_ERROR_MESSAGE_BYTES);
}

#[tokio::test]
async fn manual_check_delegates_to_the_probe_with_the_requester() {
    bounded(async {
        let rig = rig("health_manual_delegates").await;
        let id = deployment(&rig, None, URL_ENDPOINT).await;
        let entry = rig.service.manual_check(&rig.fx.h.root, id).await.unwrap();
        assert_eq!(entry.status, "healthy");
        let audits: Vec<String> = rig
            .probe
            .audits
            .lock()
            .unwrap()
            .iter()
            .map(|audit| audit.actor_id.clone())
            .collect();
        assert_eq!(audits, std::slice::from_ref(&rig.fx.h.root.audit_id));
        let rows = rig
            .service
            .history(&rig.fx.h.root, history(id))
            .await
            .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].entry.source, CheckSource::Manual);
    })
    .await;
}

#[tokio::test]
async fn manual_check_is_limited_to_once_per_minute_per_deployment() {
    bounded(async {
        let rig = rig("health_manual_limit").await;
        let id = deployment(&rig, None, URL_ENDPOINT).await;
        let other = deployment(&rig, None, URL_ENDPOINT).await;
        rig.service.manual_check(&rig.fx.h.root, id).await.unwrap();
        assert!(matches!(
            rig.service.manual_check(&rig.fx.h.root, id).await,
            Err(AdminFailure::RateLimited { retry_after }) if (1..=60).contains(&retry_after)
        ));
        rig.service
            .manual_check(&rig.fx.h.root, other)
            .await
            .expect("the limit is per deployment");
    })
    .await;
}

#[tokio::test]
async fn the_manual_check_window_holds_across_instances_sharing_redis() {
    bounded(async {
        let first = rig("health_manual_two_instances").await;
        let id = deployment(&first, None, URL_ENDPOINT).await;
        let client = connect(&first._redis).await;
        let second = HealthAdmin::new(HealthParts {
            reads: first.log.clone(),
            probe: SharedProbe(Arc::clone(&first.probe)),
            store: Arc::new(RedisHealthStore::new(
                client.clone(),
                KeySpace::new(first._redis.prefix()),
            )) as Arc<dyn HealthStore>,
            billing: PgBillingRepo::new(
                &first.fx.h.pools,
                BillingConfig {
                    lease_ttl: Duration::from_secs(600),
                    accrual_lookback_days: 7,
                },
                Arc::new(UlidGen),
            ),
            pods: SharedPods(Arc::clone(&first.pods)),
            limiter: RedisManualCheckGate::new(client, KeySpace::new(first._redis.prefix())),
            redactor: SecretRedactor::new(DEFAULT_MINIMUM_CUSTOM_KEY_LENGTH).unwrap(),
        });
        let root = &first.fx.h.root;
        let (a, b) = tokio::join!(
            first.service.manual_check(root, id),
            second.manual_check(root, id)
        );
        assert!(
            a.is_ok() ^ b.is_ok(),
            "exactly one instance starts the check: {a:?} {b:?}"
        );
        let refused = a.err().or(b.err()).unwrap();
        assert!(matches!(refused, AdminFailure::RateLimited { retry_after } if (1..=60).contains(&retry_after)));
        assert_eq!(first.probe.audits.lock().unwrap().len(), 1);
    })
    .await;
}

#[tokio::test]
async fn latest_merges_the_db_row_and_the_redis_breaker_state() {
    bounded(async {
        let rig = rig("health_latest").await;
        let id = deployment(&rig, None, URL_ENDPOINT).await;
        for status in ["unhealthy", "healthy"] {
            rig.log
                .record(HealthCheckEntry {
                    deployment_id: id,
                    model_group_id: None,
                    checked_at: litellm_ports::clock::Clock::now(&rig.fx.clock),
                    source: CheckSource::Probe,
                    status: status.to_owned(),
                    latency_ms: None,
                    error_class: None,
                    error_message: None,
                    checked_by: None,
                    instance_id: None,
                })
                .await
                .unwrap();
            rig.fx.clock.advance(SignedDuration::from_secs(1));
        }
        let rows = rig.service.latest(&rig.fx.h.root).await.unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].check.entry.status, "healthy", "the newest row");
        assert_eq!(
            rows[0].breaker.map(|state| state.name()),
            Some("healthy"),
            "the breaker state of Redis rides along"
        );
    })
    .await;
}

#[tokio::test]
async fn latest_is_the_newest_row_per_live_checked_deployment_and_skips_unchecked_and_deleted() {
    bounded(async {
        let rig = rig("health_latest_per_deployment").await;
        let first = deployment(&rig, None, URL_ENDPOINT).await;
        let second = deployment(&rig, None, URL_ENDPOINT).await;
        let unchecked = deployment(&rig, None, URL_ENDPOINT).await;
        let deleted = deployment(&rig, None, URL_ENDPOINT).await;
        for (id, statuses) in [
            (first, ["healthy", "unhealthy"]),
            (second, ["unhealthy", "healthy"]),
            (deleted, ["healthy", "healthy"]),
        ] {
            for status in statuses {
                rig.log
                    .record(HealthCheckEntry {
                        deployment_id: id,
                        model_group_id: None,
                        checked_at: litellm_ports::clock::Clock::now(&rig.fx.clock),
                        source: CheckSource::Probe,
                        status: status.to_owned(),
                        latency_ms: None,
                        error_class: None,
                        error_message: None,
                        checked_by: None,
                        instance_id: None,
                    })
                    .await
                    .unwrap();
                rig.fx.clock.advance(SignedDuration::from_secs(1));
            }
        }
        sqlx::query!(
            "UPDATE deployments SET deleted_at = now() WHERE id = $1",
            to_uuid(deleted.ulid())
        )
        .execute(&rig.fx.h.pool)
        .await
        .unwrap();
        let rows = rig.service.latest(&rig.fx.h.root).await.unwrap();
        let mut got: Vec<(DeploymentId, String)> = rows
            .iter()
            .map(|r| (r.check.entry.deployment_id, r.check.entry.status.clone()))
            .collect();
        got.sort();
        let mut want = vec![
            (first, "unhealthy".to_owned()),
            (second, "healthy".to_owned()),
        ];
        want.sort();
        assert_eq!(
            got, want,
            "one newest row per live deployment with checks; {unchecked} has none, {deleted} is deleted"
        );
    })
    .await;
}

#[tokio::test]
async fn org_admin_sees_only_own_org_deployments() {
    bounded(async {
        let rig = rig("health_org_scope").await;
        let own = deployment(&rig, Some(rig.fx.org), URL_ENDPOINT).await;
        let global = deployment(&rig, None, URL_ENDPOINT).await;
        let other_org = rig.fx.h.org("other").await;
        let foreign = deployment(&rig, Some(other_org), URL_ENDPOINT).await;
        let lead = rig.fx.h.user("oa@example.test", None).await;
        let org_admin = rig
            .fx
            .h
            .member(lead, rig.fx.org, None, Role::OrgAdmin)
            .await;
        rig.service.history(&org_admin, history(own)).await.unwrap();
        for denied in [global, foreign] {
            assert_eq!(
                rig.service
                    .history(&org_admin, history(denied))
                    .await
                    .unwrap_err(),
                AdminFailure::Forbidden
            );
            assert_eq!(
                rig.service
                    .manual_check(&org_admin, denied)
                    .await
                    .unwrap_err(),
                AdminFailure::Forbidden
            );
        }
        for id in [own, global, foreign] {
            rig.log
                .record(HealthCheckEntry {
                    deployment_id: id,
                    model_group_id: None,
                    checked_at: litellm_ports::clock::Clock::now(&rig.fx.clock),
                    source: CheckSource::Probe,
                    status: "healthy".to_owned(),
                    latency_ms: None,
                    error_class: None,
                    error_message: None,
                    checked_by: None,
                    instance_id: None,
                })
                .await
                .unwrap();
        }
        let listed = rig.service.latest(&org_admin).await.unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].check.entry.deployment_id, own);
    })
    .await;
}

#[tokio::test]
async fn member_gets_403() {
    bounded(async {
        let rig = rig("health_member").await;
        let id = deployment(&rig, Some(rig.fx.org), URL_ENDPOINT).await;
        let member = &rig.fx.member;
        assert_eq!(
            rig.service.history(member, history(id)).await.unwrap_err(),
            AdminFailure::Forbidden
        );
        assert_eq!(
            rig.service.manual_check(member, id).await.unwrap_err(),
            AdminFailure::Forbidden
        );
        assert_eq!(
            rig.service.latest(member).await.unwrap_err(),
            AdminFailure::Forbidden
        );
        assert_eq!(
            rig.service.k8s_pods(member, id).await.unwrap_err(),
            AdminFailure::Forbidden
        );
    })
    .await;
}

/// The audit rows the service handed to the probe, which commits each with its settlement.
fn handed_audits(rig: &Rig) -> Vec<AuditEntry> {
    rig.probe.audits.lock().unwrap().clone()
}

/// The service builds one audit row per check that reaches the probe and none for a refused
/// check; the probe commits it with the settlement (covered on the real probe in `jobs_p3`).
#[tokio::test]
async fn a_manual_check_hands_one_audit_row_to_the_probe_and_a_refused_one_none() {
    bounded(async {
        let rig = rig("health_manual_audit").await;
        let id = deployment(&rig, Some(rig.fx.org), URL_ENDPOINT).await;
        assert_eq!(
            rig.service
                .manual_check(&rig.fx.member, id)
                .await
                .unwrap_err(),
            AdminFailure::Forbidden
        );
        assert!(handed_audits(&rig).is_empty());

        let root = &rig.fx.h.root;
        rig.service.manual_check(root, id).await.unwrap();
        let handed = handed_audits(&rig);
        assert_eq!(handed.len(), 1);
        assert_eq!(handed[0].actor_id, root.audit_id);
        assert_eq!(handed[0].action, "deployment.health_check");
        assert_eq!(
            (handed[0].target_kind, handed[0].target_id.as_str()),
            ("deployment", id.to_string().as_str())
        );
        assert_eq!(handed[0].org, Some(rig.fx.org));
        assert_eq!(handed[0].details, serde_json::json!({"source": "manual"}));
        assert!(matches!(
            rig.service.manual_check(root, id).await,
            Err(AdminFailure::RateLimited { .. })
        ));
        assert_eq!(
            handed_audits(&rig).len(),
            1,
            "a rate-limited check builds no row"
        );
    })
    .await;
}

async fn pause(rig: &Rig, id: DeploymentId) {
    sqlx::query!(
        "INSERT INTO deployment_contract_pauses (deployment_id, operation_id, meters)
         VALUES ($1, $2, '{}')",
        to_uuid(id.ulid()),
        to_uuid(Ulid::new())
    )
    .execute(&rig.fx.h.pool)
    .await
    .unwrap();
}

#[tokio::test]
async fn clear_contract_pause_lifts_the_pause_audits_and_requires_idempotency_key() {
    bounded(async {
        let rig = rig("health_pause_clear").await;
        let id = deployment(&rig, None, URL_ENDPOINT).await;
        pause(&rig, id).await;
        let root = &rig.fx.h.root;
        assert!(rig.service.contract_pause(root, id).await.unwrap().paused);
        assert_eq!(
            rig.service
                .clear_contract_pause(root, id, None)
                .await
                .unwrap_err(),
            AdminFailure::IdempotencyKeyRequired
        );
        rig.service
            .clear_contract_pause(root, id, Some("clear-1"))
            .await
            .unwrap();
        assert!(!rig.service.contract_pause(root, id).await.unwrap().paused);
        rig.service
            .clear_contract_pause(root, id, Some("clear-1"))
            .await
            .expect("a retry replays");
        let audited = sqlx::query_scalar!(
            r#"SELECT count(*) AS "n!" FROM audit_log WHERE action = 'contract_pause.clear'"#
        )
        .fetch_one(&rig.fx.h.pool)
        .await
        .unwrap();
        assert_eq!(audited, 1, "the ledger audits the clearing once");
    })
    .await;
}

#[tokio::test]
async fn clear_contract_pause_is_denied_for_org_admin_and_noop_without_a_pause() {
    bounded(async {
        let rig = rig("health_pause_denied").await;
        let id = deployment(&rig, Some(rig.fx.org), URL_ENDPOINT).await;
        let lead = rig.fx.h.user("oa2@example.test", None).await;
        let org_admin = rig
            .fx
            .h
            .member(lead, rig.fx.org, None, Role::OrgAdmin)
            .await;
        assert_eq!(
            rig.service
                .clear_contract_pause(&org_admin, id, Some("k"))
                .await
                .unwrap_err(),
            AdminFailure::Forbidden
        );
        rig.service
            .clear_contract_pause(&rig.fx.h.root, id, Some("noop-1"))
            .await
            .expect("no pause is a no-op");
    })
    .await;
}

#[tokio::test]
async fn k8s_pods_is_platform_only() {
    bounded(async {
        let rig = rig("health_k8s_platform").await;
        let id = deployment(&rig, None, K8S_ENDPOINT).await;
        let viewer_user = rig
            .fx
            .h
            .user("pv@example.test", Some(Role::PlatformViewer))
            .await;
        let viewer = platform(viewer_user, Role::PlatformViewer);
        assert!(matches!(
            rig.service.k8s_pods(&viewer, id).await.unwrap(),
            PodsOutcome::Pods(view) if view.pod_ips.len() == 1
        ));
        assert_eq!(
            rig.service.k8s_pods(&rig.fx.admin, id).await.unwrap_err(),
            AdminFailure::Forbidden
        );
    })
    .await;
}

#[tokio::test]
async fn not_k8s_service_is_400_and_each_call_looks_up_afresh() {
    bounded(async {
        let rig = rig("health_k8s_fresh").await;
        let url = deployment(&rig, None, URL_ENDPOINT).await;
        let service = deployment(&rig, None, K8S_ENDPOINT).await;
        let root = &rig.fx.h.root;
        assert_eq!(
            rig.service.k8s_pods(root, url).await.unwrap(),
            PodsOutcome::NotK8sService
        );
        rig.service.k8s_pods(root, service).await.unwrap();
        rig.service.k8s_pods(root, service).await.unwrap();
        assert_eq!(rig.pods.lookups.load(Ordering::SeqCst), 2);
    })
    .await;
}

#[test]
fn an_error_message_cut_inside_a_character_ends_at_the_character_before_it() {
    let redactor = SecretRedactor::new(DEFAULT_MINIMUM_CUSTOM_KEY_LENGTH).unwrap();
    // One ASCII byte, then two-byte characters: the even limit falls inside a character.
    let text = bounded_message(
        &redactor,
        &format!("a{}", "é".repeat(MAX_ERROR_MESSAGE_BYTES)),
    );
    assert_eq!(text.len(), MAX_ERROR_MESSAGE_BYTES - 1);
    assert!(text.starts_with("aé"));
    assert!(text.ends_with('é'));
}

/// A manual check the probe refuses with the refusal it holds.
struct RefusingProbe(ManualCheckError);

impl DeploymentProbe for RefusingProbe {
    fn check(
        &self,
        _deployment: DeploymentId,
        _audit: AuditEntry,
    ) -> BoxFuture<'_, Result<HealthCheckEntry, ManualCheckError>> {
        let refusal = self.0.clone();
        Box::pin(async move { Err(refusal) })
    }
}

/// A breaker store that cannot answer.
struct DownStore;

impl HealthStore for DownStore {
    fn snapshot<'a>(
        &'a self,
        _keys: &'a [HealthKey],
    ) -> BoxFuture<'a, Result<Vec<HealthState>, HealthError>> {
        Box::pin(async { Err(HealthError::Unavailable) })
    }

    fn report<'a>(
        &'a self,
        _batch: &'a [HealthReport],
    ) -> BoxFuture<'a, Result<Vec<CooldownOpened>, HealthError>> {
        Box::pin(async { Err(HealthError::Unavailable) })
    }

    fn usage<'a>(
        &'a self,
        _keys: &'a [HealthKey],
    ) -> BoxFuture<'a, Result<Vec<MinuteUsage>, HealthError>> {
        Box::pin(async { Err(HealthError::Unavailable) })
    }

    fn try_probe<'a>(
        &'a self,
        _k: &'a HealthKey,
        _ttl: Duration,
    ) -> BoxFuture<'a, Result<bool, HealthError>> {
        Box::pin(async { Err(HealthError::Unavailable) })
    }

    fn affinity_get<'a>(
        &'a self,
        _key: &'a AffinityKey,
        _group: ModelGroupId,
    ) -> BoxFuture<'a, Result<Option<DeploymentId>, HealthError>> {
        Box::pin(async { Err(HealthError::Unavailable) })
    }

    fn affinity_set<'a>(
        &'a self,
        _key: &'a AffinityKey,
        _group: ModelGroupId,
        _deployment: DeploymentId,
        _ttl: Duration,
    ) -> BoxFuture<'a, Result<(), HealthError>> {
        Box::pin(async { Err(HealthError::Unavailable) })
    }
}

/// A service over the rig's tables, Redis gate and pods with its own probe and breaker store.
async fn service_with<P: DeploymentProbe>(
    rig: &Rig,
    probe: P,
    store: Arc<dyn HealthStore>,
) -> HealthAdmin<PgHealthChecks, P, PgBillingRepo, SharedPods, RedisManualCheckGate> {
    let client = connect(&rig._redis).await;
    HealthAdmin::new(HealthParts {
        reads: rig.log.clone(),
        probe,
        store,
        billing: PgBillingRepo::new(
            &rig.fx.h.pools,
            BillingConfig {
                lease_ttl: Duration::from_secs(600),
                accrual_lookback_days: 7,
            },
            Arc::new(UlidGen),
        ),
        pods: SharedPods(Arc::clone(&rig.pods)),
        limiter: RedisManualCheckGate::new(client, KeySpace::new(rig._redis.prefix())),
        redactor: SecretRedactor::new(DEFAULT_MINIMUM_CUSTOM_KEY_LENGTH).unwrap(),
    })
}

#[tokio::test]
async fn a_manual_check_the_probe_refuses_answers_by_the_refusal() {
    bounded(async {
        let rig = rig("health_manual_refused").await;
        let root = &rig.fx.h.root;
        for (refusal, expected) in [
            (ManualCheckError::NotFound, AdminFailure::NotFound),
            (
                ManualCheckError::Unprepared("no credential".to_owned()),
                AdminFailure::InvalidRequest {
                    reason: "the deployment cannot be checked: no credential".to_owned(),
                },
            ),
            (
                ManualCheckError::Failed("ledger refused".to_owned()),
                AdminFailure::Persistence,
            ),
        ] {
            // A deployment of its own each: the once-a-minute window is per deployment.
            let id = deployment(&rig, None, URL_ENDPOINT).await;
            let service = service_with(&rig, RefusingProbe(refusal), Arc::new(DownStore)).await;
            assert_eq!(service.manual_check(root, id).await, Err(expected));
        }
    })
    .await;
}

#[tokio::test]
async fn latest_rows_carry_no_breaker_state_when_the_store_cannot_answer() {
    bounded(async {
        let rig = rig("health_latest_store_down").await;
        let id = deployment(&rig, None, URL_ENDPOINT).await;
        rig.log
            .record(HealthCheckEntry {
                deployment_id: id,
                model_group_id: None,
                checked_at: litellm_ports::clock::Clock::now(&rig.fx.clock),
                source: CheckSource::Probe,
                status: "healthy".to_owned(),
                latency_ms: None,
                error_class: None,
                error_message: None,
                checked_by: None,
                instance_id: None,
            })
            .await
            .unwrap();
        let service = service_with(
            &rig,
            SharedProbe(Arc::clone(&rig.probe)),
            Arc::new(DownStore),
        )
        .await;
        let rows = service.latest(&rig.fx.h.root).await.unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].check.entry.deployment_id, id);
        assert_eq!(rows[0].breaker, None);
    })
    .await;
}

#[tokio::test]
async fn a_missing_deployment_is_not_found_to_a_platform_reader_and_forbidden_to_an_org_admin() {
    bounded(async {
        let rig = rig("health_missing_deployment").await;
        let missing = DeploymentId::new(Ulid::new());
        assert_eq!(
            rig.service
                .history(&rig.fx.h.root, history(missing))
                .await
                .unwrap_err(),
            AdminFailure::NotFound
        );
        let lead = rig.fx.h.user("oa3@example.test", None).await;
        let org_admin = rig
            .fx
            .h
            .member(lead, rig.fx.org, None, Role::OrgAdmin)
            .await;
        assert_eq!(
            rig.service
                .history(&org_admin, history(missing))
                .await
                .unwrap_err(),
            AdminFailure::Forbidden
        );
    })
    .await;
}

#[tokio::test]
async fn the_contract_pause_flow_answers_whether_a_deployment_is_paused() {
    bounded(async {
        let rig = rig("health_pause_flow").await;
        let root = &rig.fx.h.root;
        let paused = deployment(&rig, None, URL_ENDPOINT).await;
        let running = deployment(&rig, None, URL_ENDPOINT).await;
        pause(&rig, paused).await;
        assert_eq!(
            HealthFlows::contract_pause(&rig.service, root, paused).await,
            Ok(PauseView { paused: true })
        );
        assert_eq!(
            HealthFlows::contract_pause(&rig.service, root, running).await,
            Ok(PauseView { paused: false })
        );
    })
    .await;
}

/// The clearing is recorded under the acting user: a key's owner and an external principal's user
/// act; the master key has no user and is refused. A key reused for another deployment is a
/// mismatch.
#[tokio::test]
async fn clearing_a_contract_pause_needs_an_acting_user_and_one_request_per_key() {
    bounded(async {
        let rig = rig("health_pause_callers").await;
        let platform = vec![RoleGrant {
            role: Role::PlatformAdmin,
            scope: RoleScope::Platform,
        }];
        let scopes = BTreeSet::from([KeyScope::AdminRead, KeyScope::AdminWrite]);
        let caller = |caller: Caller| Actor {
            subject: Subject {
                caller,
                grants: platform.clone(),
            },
            audit_id: "caller".to_owned(),
        };
        let by_key = caller(Caller::Key {
            key: ApiKeyId::new(Ulid::new()),
            owner_user: Some(rig.fx.owner),
            scopes: scopes.clone(),
            jwt_subject: None,
        });
        let by_external = caller(Caller::External {
            user: Some(rig.fx.owner),
            method: AuthMethod::VirtualKey,
            scopes,
        });
        for actor in [&by_key, &by_external] {
            let id = deployment(&rig, None, URL_ENDPOINT).await;
            pause(&rig, id).await;
            rig.service
                .clear_contract_pause(actor, id, Some("clear-by-caller"))
                .await
                .unwrap();
            assert!(!rig.service.contract_pause(actor, id).await.unwrap().paused);
        }
        let id = deployment(&rig, None, URL_ENDPOINT).await;
        pause(&rig, id).await;
        assert_eq!(
            rig.service
                .clear_contract_pause(&caller(Caller::MasterKey), id, Some("clear-by-master"))
                .await,
            Err(AdminFailure::Forbidden)
        );
        assert!(
            rig.service
                .contract_pause(&rig.fx.h.root, id)
                .await
                .unwrap()
                .paused
        );
        let other = deployment(&rig, None, URL_ENDPOINT).await;
        assert_eq!(
            rig.service
                .clear_contract_pause(&by_key, other, Some("clear-by-caller"))
                .await,
            Err(AdminFailure::IdempotencyMismatch),
            "the key already cleared another deployment"
        );
    })
    .await;
}

#[tokio::test]
async fn a_failed_pod_lookup_answers_no_pods_and_the_redacted_reason() {
    bounded(async {
        let rig = rig("health_k8s_lookup_failed").await;
        let id = deployment(&rig, None, K8S_ENDPOINT).await;
        rig.pods.fail.store(true, Ordering::SeqCst);
        let view = match rig.service.k8s_pods(&rig.fx.h.root, id).await.unwrap() {
            PodsOutcome::Pods(view) => view,
            PodsOutcome::NotK8sService => panic!("a K8s Service deployment answers its pods"),
        };
        assert!(view.pod_ips.is_empty());
        assert_eq!(view.error.as_deref(), Some("the pod lookup was refused"));
        assert_eq!(
            (view.service_host.as_str(), view.port),
            ("svc.ns.svc.cluster.local", 8080)
        );
    })
    .await;
}
