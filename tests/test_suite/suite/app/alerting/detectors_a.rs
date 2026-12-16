//! The data-plane detectors (plan Task 66, design §8.22.2): outage, region outage and slow
//! alerts read from the per-minute windows, written through the real ops writer so its dedup
//! window decides how many alerts a sustained outage produces.

use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::Duration;

use futures_util::future::BoxFuture;
use jiff::Timestamp;
use litellm_app::alerting::{DetectorSettings, HangingDetector, OutageDetector, SlowDetector};
use litellm_domain::alerting::detectors::{MAJOR_OUTAGE_ERRORS, MINOR_OUTAGE_ERRORS};
use litellm_domain::alerting::{Tier, outage_tier};
use litellm_domain::ids::{DeploymentId, OperationId, OrgId};
use litellm_domain::router::policy::RoutingPolicy;
use litellm_infra_postgres::integrations::PgOpsAlertWriter;
use litellm_infra_redis::{KeySpace, RedisAlertWindows};
use litellm_ports::alerting::{
    AlertWindows, DetectorSetting, HangingOperation, HangingRepo, WindowKind,
};
use litellm_ports::clock::Clock;
use litellm_ports::integration::RepoError;
use litellm_test_suite::redis::TestRedis;
use serde_json::{Value, json};
use ulid::Ulid;

use crate::app::router::fixture::World;
use crate::infra_alerting::basic::Db;
use crate::infra_redis::limiter::connect;
use crate::support::bounded;

struct Manual(AtomicI64);

impl Clock for Manual {
    fn now(&self) -> Timestamp {
        Timestamp::from_second(self.0.load(Ordering::SeqCst)).unwrap()
    }
}

struct Rig {
    db: Db,
    _redis: TestRedis,
    windows: Arc<RedisAlertWindows>,
    clock: Arc<Manual>,
    outage: OutageDetector,
    slow: SlowDetector,
    deployments: Vec<DeploymentId>,
}

const T0: i64 = 1_800_000_000;

async fn rig(case: &str, regions: &[Option<&str>]) -> Rig {
    let db = Db::open(case).await;
    let redis = TestRedis::new(case).unwrap();
    let windows = Arc::new(RedisAlertWindows::new(
        connect(&redis).await,
        KeySpace::new(redis.prefix()),
    ));
    let mut world = World::new();
    let group = world.group("g", RoutingPolicy::default());
    let deployments: Vec<DeploymentId> = regions
        .iter()
        .map(|region| {
            let region = region.map(str::to_owned);
            world.deployment_with(group, "openai", move |row| row.region = region)
        })
        .collect();
    let snapshot = world.publish().await;
    let clock = Arc::new(Manual(AtomicI64::new(T0)));
    let dyn_clock: Arc<dyn Clock> = clock.clone();
    let ops = Arc::new(PgOpsAlertWriter::new(&db.pools, dyn_clock.clone()));
    let settings = DetectorSettings::default();
    let outage = OutageDetector::new(
        windows.clone(),
        snapshot.clone(),
        ops.clone(),
        dyn_clock.clone(),
        &settings,
    );
    let slow = SlowDetector::new(windows.clone(), snapshot, ops, dyn_clock, &settings);
    Rig {
        db,
        _redis: redis,
        windows,
        clock,
        outage,
        slow,
        deployments,
    }
}

impl Rig {
    fn minute(&self) -> i64 {
        self.clock.0.load(Ordering::SeqCst).div_euclid(60)
    }

    async fn errors(&self, deployment: usize, count: u64) {
        self.windows
            .incr(
                WindowKind::Err5xx,
                &self.deployments[deployment].to_string(),
                self.minute(),
                count,
                count,
                None,
            )
            .await
            .unwrap();
    }

    async fn alerts(&self, alert_type: &str) -> Vec<Value> {
        ops_alerts(&self.db, alert_type).await
    }
}

/// The ops alerts of `alert_type` in the outbox, oldest first.
async fn ops_alerts(db: &Db, alert_type: &str) -> Vec<Value> {
    sqlx::query_scalar!(
        r#"SELECT metadata AS "metadata!" FROM event_outbox
                WHERE kind = 'ops' AND metadata->>'alert_type' = $1 ORDER BY created_seq"#,
        alert_type
    )
    .fetch_all(&db.pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn outage_alert_fires_once_per_window_at_5_and_10() {
    bounded(async {
        let rig = rig("detectors_outage", &[None]).await;
        rig.errors(0, 4).await;
        rig.outage.detect().await;
        assert!(rig.alerts("outage_alerts").await.is_empty());
        rig.errors(0, 1).await;
        for _ in 0..4 {
            rig.outage.detect().await;
        }
        let alerts = rig.alerts("outage_alerts").await;
        assert_eq!(alerts.len(), 1);
        assert_eq!(alerts[0]["level"], "medium");
        assert_eq!(alerts[0]["detail"]["errors"], 5);
        rig.errors(0, 5).await;
        for _ in 0..4 {
            rig.outage.detect().await;
        }
        let alerts = rig.alerts("outage_alerts").await;
        assert_eq!(alerts.len(), 2);
        assert_eq!(alerts[1]["level"], "high");
        rig.clock.0.fetch_add(60, Ordering::SeqCst);
        for _ in 0..4 {
            rig.outage.detect().await;
        }
        assert_eq!(rig.alerts("outage_alerts").await.len(), 3);
        rig.clock.0.fetch_add(120, Ordering::SeqCst);
        rig.outage.detect().await;
        assert_eq!(rig.alerts("outage_alerts").await.len(), 3);
        rig.db.close().await;
    })
    .await;
}

#[tokio::test]
async fn region_outage_aggregates_deployments_and_dedups_per_window() {
    bounded(async {
        let rig = rig("detectors_region", &[Some("eu"), Some("eu"), Some("us")]).await;
        for deployment in 0..2 {
            rig.errors(deployment, 3).await;
        }
        rig.windows
            .incr(WindowKind::RegionErr, "openai:eu", rig.minute(), 6, 6, None)
            .await
            .unwrap();
        for _ in 0..3 {
            rig.outage.detect().await;
        }
        let regional = rig.alerts("region_outage_alerts").await;
        assert_eq!(regional.len(), 1);
        assert_eq!(regional[0]["detail"]["region"], "openai:eu");
        let mut listed: Vec<String> = regional[0]["detail"]["deployments"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_owned())
            .collect();
        listed.sort();
        let mut expected = vec![
            rig.deployments[0].to_string(),
            rig.deployments[1].to_string(),
        ];
        expected.sort();
        assert_eq!(listed, expected);
        assert!(rig.alerts("outage_alerts").await.is_empty());
        rig.db.close().await;
    })
    .await;
}

#[tokio::test]
async fn slow_alert_reports_counts_and_the_slowest_never_a_prompt() {
    bounded(async {
        let rig = rig("detectors_slow", &[None]).await;
        let subject = rig.deployments[0].to_string();
        let closed = rig.minute() - 1;
        for ms in [3_100_u64, 4_200, 3_900] {
            rig.windows
                .incr(WindowKind::Slow, &subject, closed, 1, ms, None)
                .await
                .unwrap();
        }
        rig.slow.detect().await;
        rig.slow.detect().await;
        let alerts = rig.alerts("llm_too_slow").await;
        assert_eq!(alerts.len(), 1);
        assert_eq!(alerts[0]["level"], "low");
        assert_eq!(alerts[0]["detail"]["slow_requests"], 3);
        assert_eq!(alerts[0]["detail"]["max_ms"], 4_200);
        let keys: std::collections::BTreeSet<&str> = alerts[0]["detail"]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            keys,
            std::collections::BTreeSet::from(["deployment", "max_ms", "provider", "slow_requests"])
        );
        rig.db.close().await;
    })
    .await;
}

/// The detectors' periods and the hanging threshold come from the platform `alert-detectors`
/// rows, and what no row sets is the designed value (design §8.22.2: 60 s outage window read every
/// 15 s with 5 errors a minor and 10 a major outage, slow alerts every 60 s, hanging after 300 s).
#[test]
fn detector_thresholds_come_from_config_with_design_defaults() {
    let designed = DetectorSettings {
        outage_every: Duration::from_secs(15),
        slow_every: Duration::from_secs(60),
        hanging_every: Duration::from_secs(30),
        hanging_after: Duration::from_secs(300),
    };
    assert_eq!(DetectorSettings::default(), designed);
    assert_eq!(DetectorSettings::from_rows(&[]), designed);
    assert_eq!((MINOR_OUTAGE_ERRORS, MAJOR_OUTAGE_ERRORS), (5, 10));
    assert_eq!(outage_tier(4), None);
    assert_eq!(outage_tier(5), Some(Tier::Minor));
    assert_eq!(outage_tier(9), Some(Tier::Minor));
    assert_eq!(outage_tier(10), Some(Tier::Major));

    let row = |detector: &str, org: Option<OrgId>, settings: Value| DetectorSetting {
        detector: detector.to_owned(),
        org,
        settings,
    };
    let configured = DetectorSettings::from_rows(&[
        row(
            "hanging",
            Some(OrgId::new(ulid::Ulid::new())),
            json!({ "every_s": 7, "after_s": 45 }),
        ),
        row("outage", None, json!({ "every_s": 20 })),
        row("hanging", None, json!({ "every_s": 40, "after_s": 600 })),
        row("budget_alerts", None, json!({ "thresholds_pct": [50, 90] })),
    ]);
    assert_eq!(
        configured,
        DetectorSettings {
            outage_every: Duration::from_secs(20),
            hanging_every: Duration::from_secs(40),
            hanging_after: Duration::from_secs(600),
            ..designed
        },
        "a platform row overrides its keys, an organization's row and other detectors do not"
    );
    let unreadable =
        DetectorSettings::from_rows(&[row("slow", None, json!({ "every_s": "fast" }))]);
    assert_eq!(
        unreadable, designed,
        "a value that is not seconds keeps the default"
    );
}

fn setting(detector: &str, org: Option<OrgId>, settings: Value) -> DetectorSetting {
    DetectorSetting {
        detector: detector.to_owned(),
        org,
        settings,
    }
}

/// Design A.3.14 `general_settings.alerting_args` / `general_settings.alerting_threshold`: the
/// stored `alert-detectors` rows set the detector periods and the hanging threshold. A platform
/// row's whole seconds replace the default; an organization row (even listed first), a value
/// that is not whole seconds and a key left out keep the designed default.
#[test]
fn platform_detector_rows_override_defaults_and_org_rows_or_non_numbers_do_not() {
    assert_eq!(
        DetectorSettings::from_rows(&[]),
        DetectorSettings::default()
    );
    let org = OrgId::new(Ulid::new());
    let settings = DetectorSettings::from_rows(&[
        setting("outage", None, json!({ "every_s": 5 })),
        setting("slow", None, json!({ "every_s": "7" })),
        setting("hanging", Some(org), json!({ "every_s": 1, "after_s": 1 })),
        setting("hanging", None, json!({ "after_s": 120 })),
    ]);
    let defaults = DetectorSettings::default();
    assert_eq!(settings.outage_every, Duration::from_secs(5));
    assert_eq!(settings.slow_every, defaults.slow_every);
    assert_eq!(settings.hanging_every, defaults.hanging_every);
    assert_eq!(settings.hanging_after, Duration::from_secs(120));
    let only_org =
        DetectorSettings::from_rows(&[setting("outage", Some(org), json!({ "every_s": 2 }))]);
    assert_eq!(only_org, defaults);
}

/// Operations still dispatched, answered as the port's contract reads them: those dispatched
/// before the cutoff.
struct InFlight(Vec<HangingOperation>);

impl HangingRepo for InFlight {
    fn hanging(
        &self,
        cutoff: Timestamp,
        limit: usize,
    ) -> BoxFuture<'_, Result<Vec<HangingOperation>, RepoError>> {
        Box::pin(async move {
            Ok(self
                .0
                .iter()
                .filter(|op| op.dispatched_at < cutoff)
                .take(limit)
                .cloned()
                .collect())
        })
    }
}

fn in_flight(seconds_ago: i64) -> HangingOperation {
    HangingOperation {
        operation: OperationId::new(Ulid::new()),
        org: OrgId::new(Ulid::new()),
        deployment: None,
        request_id: format!("req-{seconds_ago}"),
        dispatched_at: Timestamp::from_second(T0 - seconds_ago).unwrap(),
    }
}

/// Design A.3.14 `general_settings.alerting_threshold`: the hanging threshold stored as the
/// platform `hanging` row's `after_s` is the one the hanging detector applies. With
/// `after_s = 120` an operation dispatched 121 s ago alerts and one dispatched 119 s ago does
/// not; with the designed 300 s default neither does.
#[tokio::test]
async fn stored_hanging_after_s_alerts_operations_past_it_and_not_those_short_of_it() {
    bounded(async {
        let db = Db::open("detectors_hanging_after_s").await;
        let clock: Arc<dyn Clock> = Arc::new(Manual(AtomicI64::new(T0)));
        let ops = Arc::new(PgOpsAlertWriter::new(&db.pools, clock.clone()));
        let stuck = in_flight(121);
        let fresh = in_flight(119);
        let operations = vec![stuck.clone(), fresh.clone()];

        HangingDetector::new(
            InFlight(operations.clone()),
            ops.clone(),
            clock.clone(),
            &DetectorSettings::default(),
        )
        .detect()
        .await
        .unwrap();
        assert!(ops_alerts(&db, "llm_requests_hanging").await.is_empty());

        let settings =
            DetectorSettings::from_rows(&[setting("hanging", None, json!({ "after_s": 120 }))]);
        assert_eq!(settings.hanging_after, Duration::from_secs(120));
        HangingDetector::new(InFlight(operations), ops, clock, &settings)
            .detect()
            .await
            .unwrap();
        let alerts = ops_alerts(&db, "llm_requests_hanging").await;
        assert_eq!(alerts.len(), 1);
        assert_eq!(
            alerts[0]["detail"]["operation"],
            stuck.operation.to_string()
        );
        assert_ne!(
            alerts[0]["detail"]["operation"],
            fresh.operation.to_string()
        );
        db.close().await;
    })
    .await;
}
