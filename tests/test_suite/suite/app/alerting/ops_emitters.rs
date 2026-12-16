//! The write points of the operational alerts (plan Task 65b, design §8.22.3 ops group, D26):
//! the job failure watch and the cursor state sweeper, on a real PostgreSQL.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex, PoisonError};

use futures_util::future::BoxFuture;
use litellm_app::alerting::{
    EXTERNAL_WRITERS, JOB_FAILED_AFTER, JobFailureWatch, StateAlertSweeper, WRITTEN_HERE,
};
use litellm_domain::alerting::AlertType;
use litellm_infra_postgres::integrations::PgOpsAlertWriter;
use litellm_ports::alerting::{
    AlertWriteError, FailedJob, FailedJobs, OpsAlert, OpsAlertWriter, ProblemCursor, ProblemCursors,
};
use litellm_ports::integration::RepoError;
use ulid::Ulid;

use super::router::World;
use crate::support::bounded;

async fn outbox(w: &World, alert_type: &str) -> Vec<String> {
    sqlx::query_scalar!(
        r#"SELECT metadata->>'summary' AS "summary!" FROM event_outbox
            WHERE kind = 'ops' AND metadata->>'alert_type' = $1 ORDER BY created_seq"#,
        alert_type
    )
    .fetch_all(&w.pool)
    .await
    .unwrap()
}

/// Swallows the first `lost` writes the way the PostgreSQL writer does when its write fails.
struct Lossy {
    inner: Arc<dyn OpsAlertWriter>,
    lost: Mutex<u32>,
}

impl OpsAlertWriter for Lossy {
    fn emit<'a>(&'a self, alert: &'a OpsAlert) -> BoxFuture<'a, Result<(), AlertWriteError>> {
        Box::pin(async move {
            {
                let mut lost = self.lost.lock().unwrap_or_else(PoisonError::into_inner);
                if *lost > 0 {
                    *lost -= 1;
                    return Ok(());
                }
            }
            self.inner.emit(alert).await
        })
    }
}

struct Refusing;

impl OpsAlertWriter for Refusing {
    fn emit<'a>(&'a self, _alert: &'a OpsAlert) -> BoxFuture<'a, Result<(), AlertWriteError>> {
        Box::pin(async { Err(AlertWriteError::Db("down".to_owned())) })
    }
}

struct Unreadable;

impl FailedJobs for Unreadable {
    fn failed_jobs(&self, _at_least: u32) -> BoxFuture<'_, Result<Vec<FailedJob>, RepoError>> {
        Box::pin(async { Err(RepoError::Db("down".to_owned())) })
    }
}

impl ProblemCursors for Unreadable {
    fn problem_cursors(&self) -> BoxFuture<'_, Result<Vec<ProblemCursor>, RepoError>> {
        Box::pin(async { Err(RepoError::Db("down".to_owned())) })
    }
}

#[tokio::test]
async fn job_failed_after_three_consecutive_failures_only() {
    bounded(async {
        let w = World::open("ops_job_failed").await;
        let below = i32::try_from(JOB_FAILED_AFTER - 1).unwrap();
        let at = i32::try_from(JOB_FAILED_AFTER).unwrap();
        sqlx::query!(
            "INSERT INTO job_runs (job_name, consecutive_failures) VALUES ('almost_failing', $1), ('failing', $2)",
            below,
            at
        )
        .execute(&w.pool)
        .await
        .unwrap();
        let ops = Arc::new(PgOpsAlertWriter::new(&w.pools, w.clock.clone()));
        let watch = JobFailureWatch::new(w.repo.clone(), ops);

        assert_eq!(watch.check().await, 1);
        let raised = outbox(&w, "job_failed").await;
        assert_eq!(raised.len(), 1);
        assert!(raised[0].contains("failing") && !raised[0].contains("almost"));

        assert_eq!(watch.check().await, 1, "still failing");
        assert_eq!(
            outbox(&w, "job_failed").await.len(),
            1,
            "the type's window keeps one alert"
        );
        w.close().await;
    })
    .await;
}

#[tokio::test]
async fn ops_writer_failure_never_fails_the_caller() {
    bounded(async {
        let watch = JobFailureWatch::new(Arc::new(Unreadable), Arc::new(Refusing));
        assert_eq!(
            watch.check().await,
            0,
            "an unreadable ledger is not a failure of the job"
        );
        let sweeper = StateAlertSweeper::new(Arc::new(Unreadable), Arc::new(Refusing));
        assert_eq!(sweeper.sweep().await, 0);

        let w = World::open("ops_writer_refuses").await;
        sqlx::query!("INSERT INTO job_runs (job_name, consecutive_failures) VALUES ('failing', 5)")
            .execute(&w.pool)
            .await
            .unwrap();
        let watch = JobFailureWatch::new(w.repo.clone(), Arc::new(Refusing));
        assert_eq!(
            watch.check().await,
            1,
            "a refused write does not stop the pass"
        );
        w.close().await;
    })
    .await;
}

async fn cursor(w: &World, name: &str, state: &str) {
    let id = uuid::Uuid::from(Ulid::new());
    sqlx::query!(
        "INSERT INTO integrations (id, scope, kind, name, config, created_by) \
         VALUES ($1, 'global', 'generic_api', $2, '{}', 'test')",
        id,
        name
    )
    .execute(&w.pool)
    .await
    .unwrap();
    sqlx::query!(
        "INSERT INTO integration_cursors (integration_id, state) VALUES ($1, $2)",
        id,
        state
    )
    .execute(&w.pool)
    .await
    .unwrap();
}

#[tokio::test]
async fn state_sweeper_replays_misconfigured_and_stalled_after_a_lost_write() {
    bounded(async {
        let w = World::open("ops_state_sweeper").await;
        cursor(&w, "broken", "misconfigured").await;
        cursor(&w, "behind", "stalled").await;
        cursor(&w, "fine", "active").await;
        let real: Arc<dyn OpsAlertWriter> =
            Arc::new(PgOpsAlertWriter::new(&w.pools, w.clock.clone()));
        let lossy = Arc::new(Lossy {
            inner: real,
            lost: Mutex::new(2),
        });
        let sweeper = StateAlertSweeper::new(w.repo.clone(), lossy);

        assert_eq!(
            sweeper.sweep().await,
            2,
            "two destinations need an operator"
        );
        assert!(outbox(&w, "integration_misconfigured").await.is_empty());
        assert!(outbox(&w, "integration_stalled").await.is_empty());

        sweeper.sweep().await;
        assert_eq!(outbox(&w, "integration_misconfigured").await.len(), 1);
        assert_eq!(outbox(&w, "integration_stalled").await.len(), 1);

        sweeper.sweep().await;
        assert_eq!(
            outbox(&w, "integration_stalled").await.len(),
            1,
            "a repeat inside the window is one alert"
        );

        w.clock.advance(3600);
        sweeper.sweep().await;
        assert_eq!(outbox(&w, "integration_misconfigured").await.len(), 2);
        assert_eq!(outbox(&w, "integration_stalled").await.len(), 2);
        w.close().await;
    })
    .await;
}

#[test]
fn every_ops_type_has_a_writer_or_a_registered_owner() {
    const OPS: [AlertType; 25] = [
        AlertType::IntegrationMisconfigured,
        AlertType::IntegrationStalled,
        AlertType::GuardrailUnavailable,
        AlertType::JobFailed,
        AlertType::BreakGlassUsed,
        AlertType::UncertainBacklog,
        AlertType::FailedTrackingSpend,
        AlertType::LicenseExpiring,
        AlertType::LicenseGrace,
        AlertType::LicenseOverLimit,
        AlertType::LicenseLapsed,
        AlertType::LicenseClockRollback,
        AlertType::LicenseFeatureBlocked,
        AlertType::LicenseFeatureSkipped,
        AlertType::LicenseUsageDrift,
        AlertType::ScimChangeGuardTripped,
        AlertType::KekRotationBlocked,
        AlertType::RequestLogWriteFailing,
        AlertType::AppendedSpecAttestationBreached,
        AlertType::CelExpressionRefused,
        AlertType::RateLimitCompensationFailed,
        AlertType::RatelimitDegraded,
        AlertType::McpServerCredentialRejected,
        AlertType::SandboxRunnerUnavailable,
        AlertType::ContractOverage,
    ];
    let here: BTreeSet<&str> = WRITTEN_HERE.iter().map(|(t, _)| t.name()).collect();
    let elsewhere: BTreeSet<&str> = EXTERNAL_WRITERS.iter().map(|(t, _)| t.name()).collect();
    assert!(here.is_disjoint(&elsewhere), "a type has one owner");
    for alert_type in OPS {
        assert!(
            here.contains(alert_type.name()) || elsewhere.contains(alert_type.name()),
            "{} has no writer and no registered owner",
            alert_type.name()
        );
    }
    assert!(WRITTEN_HERE.iter().all(|(_, writer)| !writer.is_empty()));
    assert!(EXTERNAL_WRITERS.iter().all(|(_, phase)| !phase.is_empty()));
}

mod cel_sweep {
    use std::sync::{Arc, Mutex, PoisonError};

    use futures_util::future::BoxFuture;
    use litellm_app::alerting::{
        CEL_REFUSED_ACTION, CEL_REFUSED_METRIC, CelEntry, CelRefusalSource, CelRefusals, CelSweep,
        CelSweepParts,
    };
    use litellm_app::config::Snapshot;
    use litellm_domain::alerting::AlertType;
    use litellm_domain::guardrails::Mode;
    use litellm_domain::guardrails::mounts::InstanceStatus;
    use litellm_domain::ids::{GuardrailId, OrgId, PolicyId};
    use litellm_domain::platform::policy::condition::Condition;
    use litellm_domain::platform::policy::state::PolicyStatus;
    use litellm_infra_guardrails_local::cel::CelAlertFilter;
    use litellm_ports::alerting::{
        AlertWriteError, FilterOwner, OpsAlert, OpsAlertWriter, StoredFilter, StoredFilters,
    };
    use litellm_ports::audit::{AuditEntry, AuditError, AuditSink};
    use litellm_ports::config::{
        GlobalConfig, GuardrailConfigRow, GuardrailConfigs, McpConfig, PolicyConfigs, PolicyRow,
        RevisionVector,
    };
    use litellm_ports::integration::RepoError;
    use litellm_ports::telemetry::ScrapeSource;
    use serde_json::{Value, json};
    use ulid::Ulid;

    #[derive(Default)]
    struct Recorded {
        alerts: Mutex<Vec<OpsAlert>>,
        audits: Mutex<Vec<AuditEntry>>,
    }

    impl OpsAlertWriter for Recorded {
        fn emit<'a>(&'a self, alert: &'a OpsAlert) -> BoxFuture<'a, Result<(), AlertWriteError>> {
            Box::pin(async move {
                self.alerts
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push(alert.clone());
                Ok(())
            })
        }
    }

    impl AuditSink for Recorded {
        fn record(&self, entry: AuditEntry) -> BoxFuture<'_, Result<(), AuditError>> {
            Box::pin(async move {
                self.audits
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push(entry);
                Ok(())
            })
        }
    }

    struct Filters(Vec<StoredFilter>);

    impl StoredFilters for Filters {
        fn stored_filters(&self) -> BoxFuture<'_, Result<Vec<StoredFilter>, RepoError>> {
            Box::pin(async move { Ok(self.0.clone()) })
        }
    }

    fn cel_rule(params: Value) -> GuardrailConfigRow {
        GuardrailConfigRow {
            id: GuardrailId::new(Ulid::new()),
            name: "rule".to_owned(),
            driver: "cel_rule".to_owned(),
            group_name: None,
            modes: vec![Mode::PreCall],
            params,
            credential_id: None,
            default_on: true,
            enforced: false,
            priority: 0,
            weight: 1,
            run_in_parallel: false,
            scan_raw_request: false,
            stream_policy: None,
            on_unreachable: None,
            on_error: None,
            timeout_ms: None,
            num_retries: None,
            in_spend: None,
            logging_only: false,
            owner_org: None,
            status: InstanceStatus::Active,
            version: 1,
        }
    }

    fn policy(name: &str, cel: &str) -> PolicyRow {
        PolicyRow {
            id: PolicyId::new(Ulid::new()),
            owner_org: None,
            name: name.to_owned(),
            version_no: 1,
            status: PolicyStatus::Production,
            inherit: None,
            add: Vec::new(),
            remove: Vec::new(),
            condition: Some(Condition {
                model: None,
                cel: Some(cel.to_owned()),
            }),
            pipeline: None,
            version: 1,
        }
    }

    fn snapshot(instances: Vec<GuardrailConfigRow>, production: Vec<PolicyRow>) -> Snapshot {
        Snapshot {
            revisions: RevisionVector::default(),
            global: Arc::new(GlobalConfig {
                model_groups: Vec::new(),
                deployments: Vec::new(),
                credentials: Vec::new(),
                active_catalog: None,
                active_beta_headers: None,
                kek: None,
                overrides_revision: 0,
                price_overrides: None,
                websearch_interception: Default::default(),
                mcp: McpConfig::default(),
                guardrails: GuardrailConfigs {
                    instances,
                    mounts: Vec::new(),
                    consents: Vec::new(),
                },
                policies: PolicyConfigs {
                    production,
                    attachments: Vec::new(),
                },
                router_profiles: Vec::new(),
            }),
            orgs: Default::default(),
            catalog: None,
            beta_headers: None,
            org_catalogs: Default::default(),
            cost_adjustments: Arc::default(),
            generation: 0,
        }
    }

    const HEAVY: &str = r#"{"action": input.texts.all(a, input.texts.all(b, re.match("x+", a + b))) ? "block" : "allow"}"#;

    #[tokio::test]
    async fn a_refused_stored_expression_is_alerted_every_pass_audited_once_and_counted() {
        let refused_rule = cel_rule(json!({ "program": HEAVY }));
        let mut other_driver = cel_rule(json!({ "languages": ["sh"] }));
        other_driver.driver = "block_code_execution".to_owned();
        let config = snapshot(
            vec![
                refused_rule.clone(),
                cel_rule(json!({ "program": r#"{"action": "allow"}"# })),
                other_driver,
            ],
            vec![
                policy("stale", "secret == 'x'"),
                policy("fine", "'eu' in tags"),
            ],
        );
        let route = Ulid::new();
        let org = OrgId::new(Ulid::new());
        let filters = Filters(vec![
            StoredFilter {
                owner: FilterOwner::Route,
                id: route,
                org: Some(org),
                source: "size(alert_type) > 3".to_owned(),
            },
            StoredFilter {
                owner: FilterOwner::Silence,
                id: Ulid::new(),
                org: None,
                source: r#"level == "high""#.to_owned(),
            },
        ]);
        let recorded = Arc::new(Recorded::default());
        let refusals = CelRefusals::default();
        let source = CelRefusalSource::new(refusals.clone());
        assert!(
            source.collect().await.is_empty(),
            "no series before a pass completed"
        );
        let sweep = CelSweep::new(CelSweepParts {
            filters: Arc::new(filters),
            checker: Arc::new(CelAlertFilter::new()),
            ops: Arc::clone(&recorded) as Arc<dyn OpsAlertWriter>,
            audit: Arc::clone(&recorded) as Arc<dyn AuditSink>,
            refusals,
        });

        for _ in 0..2 {
            let found = sweep.sweep(&config).await;
            let mut named: Vec<(CelEntry, String)> = found
                .iter()
                .map(|refused| (refused.entry, refused.target.clone()))
                .collect();
            named.sort();
            assert_eq!(
                named,
                [
                    (CelEntry::Guardrail, refused_rule.id.to_string()),
                    (CelEntry::Policy, "stale".to_owned()),
                    (CelEntry::AlertRoute, route.to_string()),
                ]
            );
        }

        let alerts = recorded
            .alerts
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        assert_eq!(alerts.len(), 6, "every pass alerts again");
        assert!(
            alerts
                .iter()
                .all(|alert| alert.alert_type == AlertType::CelExpressionRefused
                    && alert.level == AlertType::CelExpressionRefused.default_level())
        );
        assert!(
            alerts
                .iter()
                .any(|alert| alert.org == Some(org) && alert.summary.contains(&route.to_string()))
        );
        assert!(alerts.iter().any(|alert| alert.summary.contains("stale")));

        let audits = recorded
            .audits
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        assert_eq!(audits.len(), 3, "each refusal is audited once");
        assert!(
            audits
                .iter()
                .all(|entry| entry.action == CEL_REFUSED_ACTION && !entry.target_id.is_empty())
        );

        let mut gauge: Vec<(String, f64)> = source
            .collect()
            .await
            .into_iter()
            .map(|sample| {
                assert_eq!(sample.name, CEL_REFUSED_METRIC);
                (sample.labels[0].1.clone(), sample.value)
            })
            .collect();
        gauge.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(
            gauge,
            [
                ("alert_route".to_owned(), 1.0),
                ("alert_silence".to_owned(), 0.0),
                ("guardrail".to_owned(), 1.0),
                ("policy".to_owned(), 1.0),
            ]
        );
    }

    #[tokio::test]
    async fn an_expression_that_passes_again_is_audited_again_when_it_breaks_again() {
        let recorded = Arc::new(Recorded::default());
        let sweep = CelSweep::new(CelSweepParts {
            filters: Arc::new(Filters(Vec::new())),
            checker: Arc::new(CelAlertFilter::new()),
            ops: Arc::clone(&recorded) as Arc<dyn OpsAlertWriter>,
            audit: Arc::clone(&recorded) as Arc<dyn AuditSink>,
            refusals: CelRefusals::default(),
        });
        let broken = snapshot(Vec::new(), vec![policy("p", "secret == 'x'")]);
        let fixed = snapshot(Vec::new(), vec![policy("p", "'eu' in tags")]);
        sweep.sweep(&broken).await;
        assert!(sweep.sweep(&fixed).await.is_empty());
        sweep.sweep(&broken).await;
        let audits = recorded
            .audits
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len();
        assert_eq!(audits, 2);
    }
}
