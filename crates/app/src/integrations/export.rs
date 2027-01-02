//! The scheduled finops exports (design §8.19.1 FinOps): one led job walks the enabled
//! destinations whose kind delivers on a schedule and exports, oldest first, the windows each of
//! them is due for. A window is a UTC day of organization rollups ([`plan`] decides which are
//! due). The next window is derived from the destination's latest done run in `export_runs` and
//! `(integration, window start)` is the idempotency key, so a rerun or a second instance never
//! exports a done window twice and a failure ends the destination's turn without moving its high
//! water. A global destination receives the organizations that consented to it, an organization
//! destination its own rows, any narrower scope is not exported.

use std::collections::BTreeSet;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use futures_util::future::BoxFuture;
use jiff::Timestamp;
use litellm_domain::ids::{IntegrationId, OrgId};
use litellm_domain::integrations::binding::endpoint_of;
use litellm_domain::integrations::export::{
    Cadence, DEFAULT_BACKFILL_DAYS, DayWindow, MAX_BACKFILL_DAYS, plan, with_open_day,
};
use litellm_domain::integrations::{DeliveryError, DeliveryMode, IntegrationScope};
use litellm_ports::alerting::OpsAlertWriter;
use litellm_ports::clock::Clock;
use litellm_ports::egress::{DriverRegistry, Egress, EgressError, EgressProvider};
use litellm_ports::integration::{
    CursorError, CursorRepo, CursorState, DeliveryCx, ExportDriver, ExportOutcome,
    ExportRequestStore, ExportRequested, ExportRowSource, ExportRunStore, ExportStoreError,
    ExportWindow, IntegrationRecord, IntegrationRepo, ResolvedConfig,
};
use litellm_ports::jobs::{JobError, JobName, LeaderLease};
use serde_json::Value;

use super::admin::{ExportRunError, ExportRunner};
use super::delivery::{misconfigured_error, raise_misconfigured, secret_failure};
use super::secret_opener::IntegrationSecrets;
use crate::jobs::{Job, Schedule};

/// A destination has one job slot for all of them: [`JobName`] is a static name, so the
/// destinations are walked inside one run instead of getting one job each.
pub const EXPORT_JOB: JobName = JobName("finops_export");

/// How often the job looks for due windows; each destination's own cadence decides which of
/// those looks export.
pub const EXPORT_CHECK_EVERY: Duration = Duration::from_secs(300);

/// The collaborators that are not export repositories. `cursors` and `ops` are where a
/// destination that cannot be exported is paused and alerted, as the delivery worker does.
pub struct ExportServices {
    pub drivers: Arc<dyn DriverRegistry>,
    pub egress: Arc<dyn EgressProvider>,
    pub secrets: Arc<dyn IntegrationSecrets>,
    pub clock: Arc<dyn Clock>,
    pub cursors: Arc<dyn CursorRepo>,
    pub ops: Arc<dyn OpsAlertWriter>,
}

pub struct ExportJob {
    integrations: Arc<dyn IntegrationRepo>,
    runs: Arc<dyn ExportRunStore>,
    rows: Arc<dyn ExportRowSource>,
    requests: Option<Arc<dyn ExportRequestStore>>,
    svc: ExportServices,
}

struct Settings {
    cadence: Cadence,
    backfill_days: u32,
}

/// What a destination needs before any window is exported.
struct Prepared {
    driver: Arc<dyn ExportDriver>,
    settings: Settings,
    orgs: BTreeSet<OrgId>,
    cfg: ResolvedConfig,
    egress: Arc<dyn Egress>,
}

/// What a destination's configuration says about its schedule: `cadence` (`hourly` or `daily`,
/// the kind's default otherwise) and `backfill_days` (days before today a destination without a
/// run starts at, at most [`MAX_BACKFILL_DAYS`]).
fn settings(rec: &IntegrationRecord) -> Option<Settings> {
    let cadence = match rec.config.get("cadence") {
        None | Some(Value::Null) => Cadence::default_for(rec.kind),
        Some(value) => Cadence::from_name(value.as_str()?)?,
    };
    let backfill_days = match rec.config.get("backfill_days") {
        None | Some(Value::Null) => DEFAULT_BACKFILL_DAYS,
        Some(value) => u32::try_from(value.as_u64()?)
            .ok()
            .filter(|days| *days <= MAX_BACKFILL_DAYS)?,
    };
    Some(Settings {
        cadence,
        backfill_days,
    })
}

/// Why a window was not exported: the rollups could not be read, or the destination refused.
enum WindowFailure {
    Rows(String),
    Destination(DeliveryError),
}

impl fmt::Display for WindowFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WindowFailure::Rows(reason) => write!(f, "rollups unreadable: {reason}"),
            WindowFailure::Destination(error) => write!(f, "{error}"),
        }
    }
}

fn permanent(reason: &'static str) -> DeliveryError {
    DeliveryError::PermanentBatch { reason }
}

fn cursor_failed(error: &CursorError) -> JobError {
    JobError::Job(format!("finops_export: {error}"))
}

fn failed(error: ExportStoreError) -> JobError {
    match error {
        ExportStoreError::Fenced(fenced) => fenced,
        ExportStoreError::Db(reason) => JobError::Job(format!("finops_export: {reason}")),
    }
}

impl ExportJob {
    pub fn new(
        integrations: Arc<dyn IntegrationRepo>,
        runs: Arc<dyn ExportRunStore>,
        rows: Arc<dyn ExportRowSource>,
        svc: ExportServices,
    ) -> Self {
        Self {
            integrations,
            runs,
            rows,
            requests: None,
            svc,
        }
    }

    pub fn with_requests(mut self, requests: Arc<dyn ExportRequestStore>) -> Self {
        self.requests = Some(requests);
        self
    }

    async fn audience(&self, rec: &IntegrationRecord) -> Result<Option<BTreeSet<OrgId>>, JobError> {
        match rec.scope {
            IntegrationScope::Global => self
                .integrations
                .consenting_orgs(rec.id)
                .await
                .map(|consents| Some(consents.into_keys().collect()))
                .map_err(|error| JobError::Job(format!("finops_export: {error}"))),
            IntegrationScope::Org(org) => Ok(Some(BTreeSet::from([org]))),
            IntegrationScope::Team { .. } | IntegrationScope::Key { .. } => Ok(None),
        }
    }

    async fn export_destination(
        &self,
        lease: &LeaderLease,
        rec: &IntegrationRecord,
        forced: bool,
        now: Timestamp,
    ) -> Result<(), JobError> {
        if self.paused(rec).await? {
            return Ok(());
        }
        let ready = match self.prepare(rec).await? {
            Ok(ready) => ready,
            Err(error) => return self.refuse(rec, error).await,
        };
        let last = self.runs.last_done(rec.id).await.map_err(failed)?;
        let mut windows = plan(
            now,
            last,
            ready.settings.cadence,
            ready.settings.backfill_days,
        );
        if forced {
            windows = with_open_day(now, windows);
        }
        for planned in windows {
            let window = planned.window;
            let refresh = last.is_some_and(|done| done.window.start == window.start);
            let taken = self
                .runs
                .claim(lease, rec.id, window, refresh, self.svc.clock.now())
                .await
                .map_err(failed)?;
            if !taken {
                return Ok(());
            }
            let outcome = self.export_window(&ready, window).await;
            let ended = match &outcome {
                Ok(rows) => ExportOutcome::Done { rows: *rows },
                Err(reason) => {
                    tracing::warn!(event = "export_failed", integration = %rec.id, %reason);
                    ExportOutcome::Failed
                }
            };
            self.runs
                .finish(lease, rec.id, window, ended, self.svc.clock.now())
                .await
                .map_err(failed)?;
            if let Err(failure) = outcome {
                return match failure {
                    WindowFailure::Destination(error) => self.refuse(rec, error).await,
                    WindowFailure::Rows(_) => Ok(()),
                };
            }
        }
        Ok(())
    }

    /// Whether the destination is paused as `misconfigured`: it is not exported until an admin
    /// update resumes it, as the delivery worker leaves a paused destination alone. A destination
    /// without a cursor is not exported either.
    async fn paused(&self, rec: &IntegrationRecord) -> Result<bool, JobError> {
        match self.svc.cursors.state(rec.id).await {
            Ok(state) => Ok(state == CursorState::Misconfigured),
            Err(CursorError::NotFound) => {
                tracing::warn!(event = "export_cursor_missing", integration = %rec.id);
                Ok(true)
            }
            Err(error) => Err(cursor_failed(&error)),
        }
    }

    /// The driver, schedule, audience, endpoint, secrets and egress of a destination, or the
    /// [`DeliveryError`] the delivery worker would stop on for the same fault (§8.19.3).
    async fn prepare(
        &self,
        rec: &IntegrationRecord,
    ) -> Result<Result<Prepared, DeliveryError>, JobError> {
        let Some(driver) = self.svc.drivers.export(rec.kind) else {
            return Ok(Err(permanent("no_driver")));
        };
        let Some(settings) = settings(rec) else {
            return Ok(Err(permanent("bad_schedule")));
        };
        let Some(orgs) = self.audience(rec).await? else {
            return Ok(Err(permanent("scope_unsupported")));
        };
        let Some(endpoint) = endpoint_of(&rec.config) else {
            return Ok(Err(permanent("endpoint_missing")));
        };
        let secrets = match self.svc.secrets.open(rec).await {
            Ok(secrets) => secrets,
            Err(error) => return Ok(Err(secret_failure(error))),
        };
        let egress = match self
            .svc
            .egress
            .egress_for(&rec.scope, &endpoint, rec.credential_id)
        {
            Ok(egress) => egress,
            Err(error) => return Ok(Err(EgressError::delivery_error(error))),
        };
        let cfg = ResolvedConfig {
            id: rec.id,
            kind: rec.kind,
            scope: rec.scope,
            config: rec.config.clone(),
            secrets,
        };
        Ok(Ok(Prepared {
            driver,
            settings,
            orgs,
            cfg,
            egress,
        }))
    }

    /// A destination that cannot be exported. A permanent fault pauses it as `misconfigured`
    /// through its cursor, the state the delivery worker's pause leaves, and raises
    /// `integration_misconfigured` once per pause ([协调方按推荐裁定 2026-12-08：ruling 214] G6);
    /// a passing fault waits for the next pass.
    async fn refuse(&self, rec: &IntegrationRecord, error: DeliveryError) -> Result<(), JobError> {
        let DeliveryError::PermanentBatch { reason } = error else {
            tracing::warn!(event = "export_deferred", integration = %rec.id, %error);
            return Ok(());
        };
        tracing::warn!(
            event = "export_misconfigured",
            integration = %rec.id,
            kind = rec.kind.id(),
            reason
        );
        let paused = self
            .svc
            .cursors
            .pause(rec.id, &misconfigured_error(reason))
            .await
            .map_err(|error| cursor_failed(&error))?;
        if paused {
            raise_misconfigured(self.svc.ops.as_ref(), rec, reason).await;
        }
        Ok(())
    }

    async fn export_window(
        &self,
        ready: &Prepared,
        window: DayWindow,
    ) -> Result<u64, WindowFailure> {
        let rows = self
            .rows
            .org_rows(window, Some(&ready.orgs))
            .await
            .map_err(|error| WindowFailure::Rows(error.to_string()))?;
        let cx = DeliveryCx {
            cfg: &ready.cfg,
            egress: ready.egress.as_ref(),
            now: self.svc.clock.now(),
        };
        let receipt = ready
            .driver
            .export(
                &cx,
                ExportWindow {
                    from: window.start,
                    to: window.end,
                },
                &rows,
            )
            .await
            .map_err(WindowFailure::Destination)?;
        Ok(receipt.rows)
    }
}

impl Job for ExportJob {
    fn name(&self) -> JobName {
        EXPORT_JOB
    }

    fn schedule(&self) -> Schedule {
        Schedule::Every(EXPORT_CHECK_EVERY)
    }

    fn admin_only(&self) -> bool {
        true
    }

    async fn run_once(&self, lease: &LeaderLease) -> Result<(), JobError> {
        let now = self.svc.clock.now();
        let destinations = self
            .integrations
            .list()
            .await
            .map_err(|error| JobError::Job(format!("finops_export: {error}")))?;
        let forced = match &self.requests {
            Some(requests) => requests.take(lease).await.map_err(failed)?,
            None => Vec::new(),
        };
        for rec in destinations
            .iter()
            .filter(|rec| rec.enabled && rec.kind.delivery() == DeliveryMode::Scheduled)
        {
            self.export_destination(lease, rec, forced.contains(&rec.id), now)
                .await?;
        }
        Ok(())
    }
}

/// The manual export run: queues a request that the export job takes under its leader lease, so
/// it works from any instance. The run itself happens on the leader's next pass. A paused
/// destination is refused: the job would take its request and export nothing.
pub struct QueuedExportRunner {
    integrations: Arc<dyn IntegrationRepo>,
    cursors: Arc<dyn CursorRepo>,
    requests: Arc<dyn ExportRequestStore>,
    clock: Arc<dyn Clock>,
}

impl QueuedExportRunner {
    pub fn new(
        integrations: Arc<dyn IntegrationRepo>,
        cursors: Arc<dyn CursorRepo>,
        requests: Arc<dyn ExportRequestStore>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            integrations,
            cursors,
            requests,
            clock,
        }
    }

    async fn queue(&self, id: IntegrationId) -> Result<(), ExportRunError> {
        let record = self
            .integrations
            .by_id(id)
            .await
            .map_err(|e| ExportRunError::from_cause(&e))?
            .ok_or(ExportRunError::NotScheduled)?;
        if record.kind.delivery() != DeliveryMode::Scheduled {
            return Err(ExportRunError::NotScheduled);
        }
        let state = match self.cursors.state(id).await {
            Ok(state) => state,
            // A destination and its cursor are deleted together.
            Err(CursorError::NotFound) => return Err(ExportRunError::NotScheduled),
            Err(error) => return Err(ExportRunError::from_cause(&error)),
        };
        if !record.enabled || state == CursorState::Misconfigured {
            return Err(ExportRunError::Paused);
        }
        match self
            .requests
            .request(id, self.clock.now())
            .await
            .map_err(|e| ExportRunError::from_cause(&e))?
        {
            ExportRequested::Queued => Ok(()),
            ExportRequested::Running => Err(ExportRunError::Running),
        }
    }
}

impl ExportRunner for QueuedExportRunner {
    fn run_now(&self, integration: IntegrationId) -> BoxFuture<'_, Result<(), ExportRunError>> {
        Box::pin(self.queue(integration))
    }
}
