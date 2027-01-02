//! The data-plane detectors (design §8.22.2): outage, region outage, slow request and hanging
//! request alerts. The first three read the per-minute window counters the data plane feeds;
//! hanging requests are read from `billing_operations`, the truth about what is in flight. Each
//! runs on the instance leading its job and alerts through the ops writer, whose dedup key
//! (type, subject and the type's dedup window) keeps one alert per subject and window. The
//! periods and the hanging threshold are settings, read again at every wake of a job.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::time::Duration;

use jiff::Timestamp;
use litellm_domain::alerting::{AlertType, Level, Tier, hanging_cutoff, outage_tier};
use litellm_ports::alerting::{
    AlertAdminExtraRepo, AlertWindows, DetectorSetting, HangingRepo, OpsAlert, OpsAlertWriter,
    WindowCell, WindowKind,
};
use litellm_ports::clock::Clock;
use litellm_ports::config::DeploymentRow;
use litellm_ports::jobs::{JobError, JobName, LeaderLease};
use litellm_ports::platform::AdminReach;
use serde_json::json;

use crate::config::SnapshotHandle;
use crate::jobs::{Job, Schedule};

pub const OUTAGE_JOB: JobName = JobName("alert_detector_outage");
pub const SLOW_JOB: JobName = JobName("alert_detector_slow");
pub const HANGING_JOB: JobName = JobName("alert_detector_hanging");

/// How often a detector's job wakes to see whether its period has passed; no period is shorter.
pub const DETECTOR_TICK: Duration = Duration::from_secs(5);

const HANGING_BATCH: usize = 500;

/// Periods and thresholds of the detectors; the defaults are the designed ones.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DetectorSettings {
    pub outage_every: Duration,
    pub slow_every: Duration,
    pub hanging_every: Duration,
    pub hanging_after: Duration,
}

impl Default for DetectorSettings {
    fn default() -> DetectorSettings {
        DetectorSettings {
            outage_every: Duration::from_secs(15),
            slow_every: Duration::from_secs(60),
            hanging_every: Duration::from_secs(30),
            hanging_after: Duration::from_secs(300),
        }
    }
}

impl DetectorSettings {
    /// The settings the stored detector rows give (design §8.22.6 `alert-detectors`): a
    /// platform row (no org) of `outage`, `slow` or `hanging` overrides that detector's
    /// `every_s`, and `hanging` also its `after_s`, in whole seconds; organization rows, values
    /// that are not whole seconds and keys left out keep the designed defaults.
    pub fn from_rows(rows: &[DetectorSetting]) -> DetectorSettings {
        let mut settings = DetectorSettings::default();
        let seconds = |detector: &str, key: &str| {
            rows.iter()
                .find(|row| row.detector == detector && row.org.is_none())
                .and_then(|row| row.settings.get(key))
                .and_then(serde_json::Value::as_u64)
                .map(Duration::from_secs)
        };
        if let Some(every) = seconds("outage", "every_s") {
            settings.outage_every = every;
        }
        if let Some(every) = seconds("slow", "every_s") {
            settings.slow_every = every;
        }
        if let Some(every) = seconds("hanging", "every_s") {
            settings.hanging_every = every;
        }
        if let Some(after) = seconds("hanging", "after_s") {
            settings.hanging_after = after;
        }
        settings
    }
}

/// The detector settings in force on this instance: the detectors take their periods and the
/// hanging threshold from it, and the health view counts an attempt as slow by that threshold.
#[derive(Debug, Clone, Default)]
pub struct DetectorSettingsHandle(Arc<RwLock<DetectorSettings>>);

impl DetectorSettingsHandle {
    pub fn new(settings: DetectorSettings) -> DetectorSettingsHandle {
        DetectorSettingsHandle(Arc::new(RwLock::new(settings)))
    }

    pub fn load(&self) -> DetectorSettings {
        *self.0.read().unwrap_or_else(PoisonError::into_inner)
    }

    /// Takes over the stored settings; those in force stay when the stored ones cannot be read.
    pub async fn refresh(&self, repo: &dyn AlertAdminExtraRepo) {
        match repo.detector_settings(&AdminReach::All).await {
            Ok(rows) => {
                *self.0.write().unwrap_or_else(PoisonError::into_inner) =
                    DetectorSettings::from_rows(&rows);
            }
            Err(error) => {
                tracing::warn!(%error, "detector_settings_unavailable: those in force are kept");
            }
        }
    }
}

/// When a detector looks: once its period has passed since its last look, by the settings stored
/// at that moment. A look for hanging requests that failed is made again at the next wake; the other
/// two log a window they could not read and go on. The last look is kept in memory: a newly elected
/// leader looks at once, and the dedup window keeps that from alerting twice.
pub struct DetectorPace {
    repo: Arc<dyn AlertAdminExtraRepo>,
    settings: DetectorSettingsHandle,
    last: Mutex<Option<Timestamp>>,
}

impl DetectorPace {
    pub fn new(
        repo: Arc<dyn AlertAdminExtraRepo>,
        settings: DetectorSettingsHandle,
    ) -> DetectorPace {
        DetectorPace {
            repo,
            settings,
            last: Mutex::new(None),
        }
    }

    /// Whether a look is due at `now`; `every` picks the period from the stored settings.
    async fn due(&self, now: Timestamp, every: fn(&DetectorSettings) -> Duration) -> bool {
        self.settings.refresh(self.repo.as_ref()).await;
        let period = every(&self.settings.load()).as_secs();
        let last = *self.last.lock().unwrap_or_else(PoisonError::into_inner);
        last.is_none_or(|at| {
            u64::try_from(now.as_second().saturating_sub(at.as_second()))
                .is_ok_and(|passed| passed >= period)
        })
    }

    /// Records a look made at `now`.
    fn looked(&self, now: Timestamp) {
        *self.last.lock().unwrap_or_else(PoisonError::into_inner) = Some(now);
    }
}

fn minute_of(clock: &dyn Clock) -> i64 {
    clock.now().as_second().div_euclid(60)
}

fn deployments(snapshot: &SnapshotHandle) -> Vec<DeploymentRow> {
    let snapshot = snapshot.load();
    snapshot
        .global
        .deployments
        .iter()
        .chain(snapshot.orgs.values().flat_map(|org| &org.deployments))
        .cloned()
        .collect()
}

fn total(cells: &[(i64, WindowCell)]) -> u64 {
    cells
        .iter()
        .fold(0u64, |sum, (_, cell)| sum.saturating_add(cell.count))
}

fn tier_level(tier: Tier) -> Level {
    match tier {
        Tier::Minor => Level::Medium,
        Tier::Major => Level::High,
    }
}

fn tier_name(tier: Tier) -> &'static str {
    match tier {
        Tier::Minor => "minor",
        Tier::Major => "major",
    }
}

pub(super) async fn emit(ops: &dyn OpsAlertWriter, alert: OpsAlert) {
    if let Err(error) = ops.emit(&alert).await {
        tracing::warn!(%error, alert_type = alert.alert_type.name(), "detector alert was not written");
    }
}

/// `outage_alerts` and `region_outage_alerts`: errors of the last 60 seconds, 5 is a minor and
/// 10 a major outage.
pub struct OutageDetector {
    windows: Arc<dyn AlertWindows>,
    snapshot: SnapshotHandle,
    ops: Arc<dyn OpsAlertWriter>,
    clock: Arc<dyn Clock>,
    pace: DetectorPace,
}

impl OutageDetector {
    pub fn new(
        windows: Arc<dyn AlertWindows>,
        snapshot: SnapshotHandle,
        ops: Arc<dyn OpsAlertWriter>,
        clock: Arc<dyn Clock>,
        pace: DetectorPace,
    ) -> OutageDetector {
        OutageDetector {
            windows,
            snapshot,
            ops,
            clock,
            pace,
        }
    }

    async fn recent(&self, kind: WindowKind, subject: &str) -> Vec<(i64, WindowCell)> {
        let now = minute_of(self.clock.as_ref());
        match self.windows.read(kind, subject, now - 1, now).await {
            Ok(cells) => cells,
            Err(error) => {
                tracing::warn!(%error, subject, "outage window could not be read");
                Vec::new()
            }
        }
    }

    pub async fn detect(&self) {
        let rows = deployments(&self.snapshot);
        let mut regions: BTreeMap<String, Vec<(String, u64)>> = BTreeMap::new();
        for row in &rows {
            let subject = row.id.to_string();
            let count = total(&self.recent(WindowKind::Err5xx, &subject).await);
            if let Some(tier) = u32::try_from(count).ok().and_then(outage_tier) {
                emit(
                    self.ops.as_ref(),
                    OpsAlert {
                        alert_type: AlertType::OutageAlerts,
                        level: tier_level(tier),
                        org: row.owner_org,
                        summary: format!("deployment {subject} {} outage", tier_name(tier)),
                        detail: json!({
                            "deployment": subject,
                            "provider": row.provider,
                            "errors": count,
                        }),
                    },
                )
                .await;
            }
            if let Some(region) = &row.region {
                regions
                    .entry(format!("{}:{region}", row.provider))
                    .or_default()
                    .push((subject, count));
            }
        }
        for (subject, members) in regions {
            let count = total(&self.recent(WindowKind::RegionErr, &subject).await);
            let Some(tier) = u32::try_from(count).ok().and_then(outage_tier) else {
                continue;
            };
            let affected: Vec<&str> = members
                .iter()
                .filter(|(_, errors)| *errors > 0)
                .map(|(id, _)| id.as_str())
                .collect();
            emit(
                self.ops.as_ref(),
                OpsAlert {
                    alert_type: AlertType::RegionOutageAlerts,
                    level: tier_level(tier),
                    org: None,
                    summary: format!("region {subject} {} outage", tier_name(tier)),
                    detail: json!({ "region": subject, "errors": count, "deployments": affected }),
                },
            )
            .await;
        }
    }
}

impl Job for OutageDetector {
    fn name(&self) -> JobName {
        OUTAGE_JOB
    }

    fn schedule(&self) -> Schedule {
        Schedule::Every(DETECTOR_TICK)
    }

    fn admin_only(&self) -> bool {
        true
    }

    async fn run_once(&self, _lease: &LeaderLease) -> Result<(), JobError> {
        let now = self.clock.now();
        if self.pace.due(now, |s| s.outage_every).await {
            self.detect().await;
            self.pace.looked(now);
        }
        Ok(())
    }
}

/// `llm_too_slow`: one alert per deployment and minute that counted slow attempts.
pub struct SlowDetector {
    windows: Arc<dyn AlertWindows>,
    snapshot: SnapshotHandle,
    ops: Arc<dyn OpsAlertWriter>,
    clock: Arc<dyn Clock>,
    pace: DetectorPace,
}

impl SlowDetector {
    pub fn new(
        windows: Arc<dyn AlertWindows>,
        snapshot: SnapshotHandle,
        ops: Arc<dyn OpsAlertWriter>,
        clock: Arc<dyn Clock>,
        pace: DetectorPace,
    ) -> SlowDetector {
        SlowDetector {
            windows,
            snapshot,
            ops,
            clock,
            pace,
        }
    }

    pub async fn detect(&self) {
        let closed = minute_of(self.clock.as_ref()) - 1;
        for row in deployments(&self.snapshot) {
            let subject = row.id.to_string();
            let cells = match self
                .windows
                .read(WindowKind::Slow, &subject, closed, closed)
                .await
            {
                Ok(cells) => cells,
                Err(error) => {
                    tracing::warn!(%error, subject, "slow window could not be read");
                    continue;
                }
            };
            let count = total(&cells);
            if count == 0 {
                continue;
            }
            let slowest = cells.iter().map(|(_, cell)| cell.max).max().unwrap_or(0);
            emit(
                self.ops.as_ref(),
                OpsAlert {
                    alert_type: AlertType::LlmTooSlow,
                    level: Level::Low,
                    org: row.owner_org,
                    summary: format!("deployment {subject} slow requests, minute {closed}"),
                    detail: json!({
                        "deployment": subject,
                        "provider": row.provider,
                        "slow_requests": count,
                        "max_ms": slowest,
                    }),
                },
            )
            .await;
        }
    }
}

impl Job for SlowDetector {
    fn name(&self) -> JobName {
        SLOW_JOB
    }

    fn schedule(&self) -> Schedule {
        Schedule::Every(DETECTOR_TICK)
    }

    fn admin_only(&self) -> bool {
        true
    }

    async fn run_once(&self, _lease: &LeaderLease) -> Result<(), JobError> {
        let now = self.clock.now();
        if self.pace.due(now, |s| s.slow_every).await {
            self.detect().await;
            self.pace.looked(now);
        }
        Ok(())
    }
}

/// `llm_requests_hanging`: one alert for each operation still dispatched after the threshold.
pub struct HangingDetector<R> {
    repo: R,
    ops: Arc<dyn OpsAlertWriter>,
    clock: Arc<dyn Clock>,
    pace: DetectorPace,
}

impl<R: HangingRepo> HangingDetector<R> {
    pub fn new(
        repo: R,
        ops: Arc<dyn OpsAlertWriter>,
        clock: Arc<dyn Clock>,
        pace: DetectorPace,
    ) -> HangingDetector<R> {
        HangingDetector {
            repo,
            ops,
            clock,
            pace,
        }
    }

    pub async fn detect(&self) -> Result<(), JobError> {
        let after = self.pace.settings.load().hanging_after;
        let cutoff = hanging_cutoff(self.clock.now(), after);
        let hanging = self
            .repo
            .hanging(cutoff, HANGING_BATCH)
            .await
            .map_err(|error| JobError::Job(error.to_string()))?;
        for op in hanging {
            emit(
                self.ops.as_ref(),
                OpsAlert {
                    alert_type: AlertType::LlmRequestsHanging,
                    level: Level::Medium,
                    org: Some(op.org),
                    summary: format!("operation {} is hanging", op.operation),
                    detail: json!({
                        "operation": op.operation.to_string(),
                        "deployment": op.deployment.map(|d| d.to_string()),
                        "request_id": op.request_id,
                        "dispatched_at": op.dispatched_at.to_string(),
                    }),
                },
            )
            .await;
        }
        Ok(())
    }
}

impl<R: HangingRepo> Job for HangingDetector<R> {
    fn name(&self) -> JobName {
        HANGING_JOB
    }

    fn schedule(&self) -> Schedule {
        Schedule::Every(DETECTOR_TICK)
    }

    fn admin_only(&self) -> bool {
        true
    }

    async fn run_once(&self, _lease: &LeaderLease) -> Result<(), JobError> {
        let now = self.clock.now();
        if self.pace.due(now, |s| s.hanging_every).await {
            self.detect().await?;
            self.pace.looked(now);
        }
        Ok(())
    }
}
