//! The write points of the operational alert types (design §8.22.3 ops group, plan Task 65b,
//! D26): a sweeper that replays the cursor states that need an operator, a watch over the job
//! ledger for a job that keeps failing, and a sweeper that checks every stored CEL expression
//! again with the running engine (design §8.20.8, ruling 192). They read the stored truth every
//! pass, so an alert whose write was lost is written again by the next pass.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use futures_util::future::BoxFuture;
use litellm_domain::alerting::AlertType;
use litellm_domain::guardrails::cel_cost::CelLimits;
use litellm_domain::ids::{EventId, OrgId};
use litellm_domain::platform::policy::condition::check_cel;
use litellm_ports::alerting::{
    AlertAdminRepo, AlertFilter, FailedJobs, FilterOwner, OpsAlert, OpsAlertWriter, ProblemCursors,
    ProblemState, StoredFilter, StoredFilters,
};
use litellm_ports::audit::{AuditEntry, AuditSink};
use litellm_ports::config::GuardrailConfigRow;
use litellm_ports::integration::RepoError;
use litellm_ports::jobs::{JobError, JobName, LeaderLease};
use litellm_ports::platform::AdminReach;
use litellm_ports::telemetry::{GaugeSample, ScrapeSource};
use litellm_ports::tenancy::AuditActorKind;
use serde_json::{Value, json};

use super::admin::scope_org;
use super::detectors::emit;
use crate::config::{Snapshot, SnapshotHandle};
use crate::guardrails::admin::cel_cost_estimate;
use crate::jobs::{Job, Schedule};

pub const STATE_SWEEP_JOB: JobName = JobName("alert_state_sweeper");
pub const JOB_FAILURE_JOB: JobName = JobName("alert_job_failures");
pub const CEL_SWEEP_JOB: JobName = JobName("cel_expression_sweeper");

/// The gauge of the stored CEL expressions the last pass of [`CelExpressionSweeper`] refused, by
/// `entry` ([`CelEntry::name`]).
pub const CEL_REFUSED_METRIC: &str = "litellm_cel_expressions_refused";

/// The audit action of a stored CEL expression the running engine refuses.
pub const CEL_REFUSED_ACTION: &str = "cel_expression.refused";

const CEL_SWEEP_EVERY: Duration = Duration::from_secs(3600);
const SILENCE_PAGE: u32 = 500;

/// Consecutive failed runs after which a job raises `job_failed`.
pub const JOB_FAILED_AFTER: u32 = 3;

const STATE_SWEEP_EVERY: Duration = Duration::from_secs(3600);
const JOB_FAILURE_EVERY: Duration = Duration::from_secs(60);

/// Ops alert types whose writer lives in a later phase, with the phase that owns it. Every other
/// ops type has a write point in this crate set (see [`WRITTEN_HERE`]).
pub const EXTERNAL_WRITERS: &[(AlertType, &str)] = &[(AlertType::RequestLogWriteFailing, "P10")];

/// Ops alert types and the code that writes each of them.
pub const WRITTEN_HERE: &[(AlertType, &str)] = &[
    (
        AlertType::IntegrationMisconfigured,
        "integrations::delivery and StateAlertSweeper",
    ),
    (
        AlertType::IntegrationStalled,
        "integrations::retention and StateAlertSweeper",
    ),
    (
        AlertType::GuardrailUnavailable,
        "guardrails::runner breaker open",
    ),
    (AlertType::JobFailed, "JobFailureWatch"),
    (
        AlertType::BreakGlassUsed,
        "alert router mapping of master_key.break_glass",
    ),
    (
        AlertType::UncertainBacklog,
        "alert router mapping of the P2 outbox row",
    ),
    (
        AlertType::FailedTrackingSpend,
        "alert router mapping and the spend detectors",
    ),
    (
        AlertType::LicenseExpiring,
        "alert router mapping of the P6 outbox rows",
    ),
    (
        AlertType::LicenseGrace,
        "alert router mapping of the P6 outbox rows",
    ),
    (
        AlertType::LicenseOverLimit,
        "alert router mapping of the P6 outbox rows",
    ),
    (
        AlertType::LicenseLapsed,
        "alert router mapping of the P6 outbox rows",
    ),
    (
        AlertType::LicenseClockRollback,
        "alert router mapping of the P6 outbox rows",
    ),
    (
        AlertType::LicenseFeatureBlocked,
        "alert router mapping of the P6 outbox rows",
    ),
    (
        AlertType::LicenseFeatureSkipped,
        "alert router mapping of the P6 outbox rows",
    ),
    (
        AlertType::LicenseUsageDrift,
        "alert router mapping of the P6 outbox rows",
    ),
    (
        AlertType::ScimChangeGuardTripped,
        "alert router mapping of the P6 outbox rows",
    ),
    (
        AlertType::KekRotationBlocked,
        "secrets::kek rotation refusal",
    ),
    (
        AlertType::OpsAlertChannelDown,
        "alerting::channels breaker open",
    ),
    (
        AlertType::AppendedSpecAttestationBreached,
        "server providers::reload_once, once per breach of a running appended spec",
    ),
    (AlertType::CelExpressionRefused, "CelExpressionSweeper"),
    (
        AlertType::RateLimitCompensationFailed,
        "admission CompensationAlarm through BillingRepo::alert",
    ),
    (
        AlertType::RatelimitDegraded,
        "admission degraded limiter through BillingRepo::alert",
    ),
    (
        AlertType::McpServerCredentialRejected,
        "mcp::jobs HealthFaults (tool calls) and McpHealthCheck",
    ),
    (
        AlertType::SandboxRunnerUnavailable,
        "mcp::jobs HealthFaults (tool calls) and McpHealthCheck",
    ),
    (
        AlertType::ContractOverage,
        "billing settlement S4 (infra_postgres::billing::settle), one row per overrunning operation",
    ),
];

/// Replays, every hour, the integrations whose cursor is `misconfigured` or `stalled`. The first
/// alert of such a state is written where the state is entered; this pass repeats it from the
/// stored state, so a write that was lost is not lost for good.
pub struct StateAlertSweeper {
    cursors: Arc<dyn ProblemCursors>,
    ops: Arc<dyn OpsAlertWriter>,
}

impl StateAlertSweeper {
    pub fn new(
        cursors: Arc<dyn ProblemCursors>,
        ops: Arc<dyn OpsAlertWriter>,
    ) -> StateAlertSweeper {
        StateAlertSweeper { cursors, ops }
    }

    /// One pass; returns how many alerts it wrote.
    pub async fn sweep(&self) -> usize {
        let problems = match self.cursors.problem_cursors().await {
            Ok(problems) => problems,
            Err(error) => {
                tracing::warn!(%error, "problem cursors could not be read");
                return 0;
            }
        };
        let count = problems.len();
        for problem in problems {
            let alert_type = match problem.state {
                ProblemState::Misconfigured => AlertType::IntegrationMisconfigured,
                ProblemState::Stalled => AlertType::IntegrationStalled,
            };
            emit(
                self.ops.as_ref(),
                OpsAlert {
                    alert_type,
                    level: alert_type.default_level(),
                    org: problem.org,
                    summary: format!(
                        "integration {} ({}) is {}",
                        problem.integration,
                        problem.kind,
                        problem.state.name()
                    ),
                    detail: json!({
                        "integration_id": problem.integration.to_string(),
                        "kind": problem.kind,
                        "state": problem.state.name(),
                    }),
                },
            )
            .await;
        }
        count
    }
}

impl Job for StateAlertSweeper {
    fn name(&self) -> JobName {
        STATE_SWEEP_JOB
    }

    fn schedule(&self) -> Schedule {
        Schedule::Every(STATE_SWEEP_EVERY)
    }

    fn admin_only(&self) -> bool {
        true
    }

    async fn run_once(&self, _lease: &LeaderLease) -> Result<(), JobError> {
        self.sweep().await;
        Ok(())
    }
}

/// Raises `job_failed` for every job whose last [`JOB_FAILED_AFTER`] runs all failed. The job's
/// error text is never part of the alert: it can carry what the failing code was handling.
pub struct JobFailureWatch {
    jobs: Arc<dyn FailedJobs>,
    ops: Arc<dyn OpsAlertWriter>,
}

impl JobFailureWatch {
    pub fn new(jobs: Arc<dyn FailedJobs>, ops: Arc<dyn OpsAlertWriter>) -> JobFailureWatch {
        JobFailureWatch { jobs, ops }
    }

    /// One pass; returns how many jobs are failing.
    pub async fn check(&self) -> usize {
        let failing = match self.jobs.failed_jobs(JOB_FAILED_AFTER).await {
            Ok(failing) => failing,
            Err(error) => {
                tracing::warn!(%error, "failed jobs could not be read");
                return 0;
            }
        };
        let count = failing.len();
        for job in failing {
            emit(
                self.ops.as_ref(),
                OpsAlert {
                    alert_type: AlertType::JobFailed,
                    level: AlertType::JobFailed.default_level(),
                    org: None,
                    summary: format!("job {} keeps failing", job.name),
                    detail: json!({ "job": job.name, "consecutive_failures": job.failures }),
                },
            )
            .await;
        }
        count
    }
}

impl Job for JobFailureWatch {
    fn name(&self) -> JobName {
        JOB_FAILURE_JOB
    }

    fn schedule(&self) -> Schedule {
        Schedule::Every(JOB_FAILURE_EVERY)
    }

    fn admin_only(&self) -> bool {
        true
    }

    async fn run_once(&self, _lease: &LeaderLease) -> Result<(), JobError> {
        self.check().await;
        Ok(())
    }
}

/// Where a stored CEL expression is kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum CelEntry {
    Guardrail,
    Policy,
    AlertRoute,
    AlertSilence,
}

impl CelEntry {
    pub const ALL: [CelEntry; 4] = [
        CelEntry::Guardrail,
        CelEntry::Policy,
        CelEntry::AlertRoute,
        CelEntry::AlertSilence,
    ];

    pub fn name(self) -> &'static str {
        match self {
            CelEntry::Guardrail => "guardrail",
            CelEntry::Policy => "policy",
            CelEntry::AlertRoute => "alert_route",
            CelEntry::AlertSilence => "alert_silence",
        }
    }
}

/// A stored CEL expression the checks of the running engine refuse. `target` is the guardrail id,
/// the policy name, or the route or silence id; `reason` is the check's refusal, never content.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefusedCel {
    pub entry: CelEntry,
    pub target: String,
    pub org: Option<OrgId>,
    pub reason: String,
}

/// Why a stored `cel_rule` instance is refused: the save-time check of its program or rules, and
/// their total cost against the instance's `max_cost`. `None` for any other driver.
fn guardrail_refusal(row: &GuardrailConfigRow) -> Option<String> {
    match cel_cost_estimate(row) {
        Ok(None) => None,
        Ok(Some(cost)) => {
            let max = row
                .params
                .get("max_cost")
                .and_then(Value::as_u64)
                .unwrap_or_else(|| CelLimits::default().max_cost);
            (cost > max).then(|| format!("estimated cost {cost} exceeds the maximum {max}"))
        }
        Err(error) => Some(error.to_string()),
    }
}

/// The stored `cel_rule` instances and production policy conditions of `snapshot`, gateway-wide
/// and of every organization, that the checks a save applies now refuse.
pub fn stored_config_refusals(snapshot: &Snapshot) -> Vec<RefusedCel> {
    let global = std::iter::once((&snapshot.global.guardrails, &snapshot.global.policies));
    let orgs = snapshot
        .orgs
        .values()
        .map(|config| (&config.guardrails, &config.policies));
    let mut found = Vec::new();
    for (guardrails, policies) in global.chain(orgs) {
        for row in &guardrails.instances {
            if let Some(reason) = guardrail_refusal(row) {
                found.push(RefusedCel {
                    entry: CelEntry::Guardrail,
                    target: row.id.to_string(),
                    org: row.owner_org,
                    reason,
                });
            }
        }
        for row in &policies.production {
            let Some(source) = row.condition.as_ref().and_then(|c| c.cel.as_deref()) else {
                continue;
            };
            if let Err(why) = check_cel(source) {
                found.push(RefusedCel {
                    entry: CelEntry::Policy,
                    target: row.name.clone(),
                    org: row.owner_org,
                    reason: why.to_string(),
                });
            }
        }
    }
    found
}

/// The stored filters read through the management repository: every route, then every silence
/// page by page.
pub struct AdminRepoFilters {
    repo: Arc<dyn AlertAdminRepo>,
}

impl AdminRepoFilters {
    pub fn new(repo: Arc<dyn AlertAdminRepo>) -> AdminRepoFilters {
        AdminRepoFilters { repo }
    }
}

impl StoredFilters for AdminRepoFilters {
    fn stored_filters(&self) -> BoxFuture<'_, Result<Vec<StoredFilter>, RepoError>> {
        Box::pin(async move {
            let reach = AdminReach::All;
            let mut found: Vec<StoredFilter> = self
                .repo
                .stored_routes(&reach)
                .await?
                .into_iter()
                .filter_map(|stored| {
                    let org = scope_org(&stored.route.scope);
                    Some(StoredFilter {
                        owner: FilterOwner::Route,
                        id: stored.id,
                        org,
                        source: stored.route.filter?,
                    })
                })
                .collect();
            let mut after = None;
            loop {
                let page = self
                    .repo
                    .stored_silences(&reach, after, SILENCE_PAGE)
                    .await?;
                let full = u32::try_from(page.len()).is_ok_and(|len| len >= SILENCE_PAGE);
                after = page.last().map(|row| row.id);
                found.extend(page.into_iter().filter_map(|row| {
                    let stored = row.stored?;
                    let org = scope_org(&stored.silence.scope);
                    Some(StoredFilter {
                        owner: FilterOwner::Silence,
                        id: row.id,
                        org,
                        source: stored.silence.filter?,
                    })
                }));
                if !full {
                    return Ok(found);
                }
            }
        })
    }
}

/// The counts of the last completed pass, by entry; `None` until a pass completed here.
#[derive(Clone, Default)]
pub struct CelRefusals {
    last: Arc<Mutex<Option<BTreeMap<CelEntry, u32>>>>,
}

impl CelRefusals {
    fn publish(&self, found: &[RefusedCel]) {
        let mut counts: BTreeMap<CelEntry, u32> =
            CelEntry::ALL.iter().map(|entry| (*entry, 0)).collect();
        for refused in found {
            if let Some(count) = counts.get_mut(&refused.entry) {
                *count = count.saturating_add(1);
            }
        }
        *self.last.lock().unwrap_or_else(PoisonError::into_inner) = Some(counts);
    }

    fn counts(&self) -> Option<BTreeMap<CelEntry, u32>> {
        self.last
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

/// [`CEL_REFUSED_METRIC`] of every entry, once a pass completed on this instance (the leader of
/// [`CEL_SWEEP_JOB`]); other instances report no series.
pub struct CelRefusalSource {
    refusals: CelRefusals,
}

impl CelRefusalSource {
    pub fn new(refusals: CelRefusals) -> CelRefusalSource {
        CelRefusalSource { refusals }
    }
}

impl ScrapeSource for CelRefusalSource {
    fn collect(&self) -> BoxFuture<'_, Vec<GaugeSample>> {
        Box::pin(async move {
            self.refusals.counts().map_or_else(Vec::new, |counts| {
                counts
                    .into_iter()
                    .map(|(entry, count)| GaugeSample {
                        name: CEL_REFUSED_METRIC,
                        labels: vec![("entry", entry.name().to_owned())],
                        value: f64::from(count),
                    })
                    .collect()
            })
        })
    }
}

/// What a [`CelSweep`] reads and writes.
pub struct CelSweepParts {
    pub filters: Arc<dyn StoredFilters>,
    pub checker: Arc<dyn AlertFilter>,
    pub ops: Arc<dyn OpsAlertWriter>,
    pub audit: Arc<dyn AuditSink>,
    pub refusals: CelRefusals,
}

/// One pass over every stored CEL expression with the checks of the running engine. Each refused
/// expression raises `cel_expression_refused` every pass (the type's daily window keeps one alert
/// a day) and is audited once when it is first found refused; the request paths fail it closed
/// on their own (design §8.20.8, ruling 190).
pub struct CelSweep {
    parts: CelSweepParts,
    audited: Mutex<BTreeSet<(CelEntry, String)>>,
}

fn refusal_alert(refused: &RefusedCel) -> OpsAlert {
    let alert_type = AlertType::CelExpressionRefused;
    OpsAlert {
        alert_type,
        level: alert_type.default_level(),
        org: refused.org,
        summary: format!(
            "stored {} {} fails the checks of the CEL engine and fails closed",
            refused.entry.name(),
            refused.target
        ),
        detail: json!({
            "entry": refused.entry.name(),
            "target": refused.target,
            "reason": refused.reason,
        }),
    }
}

impl CelSweep {
    pub fn new(parts: CelSweepParts) -> CelSweep {
        CelSweep {
            parts,
            audited: Mutex::new(BTreeSet::new()),
        }
    }

    async fn filter_refusals(&self) -> Vec<RefusedCel> {
        let filters = match self.parts.filters.stored_filters().await {
            Ok(filters) => filters,
            Err(error) => {
                tracing::warn!(%error, "stored alert filters could not be read");
                return Vec::new();
            }
        };
        filters
            .into_iter()
            .filter_map(|stored| {
                let rejection = self.parts.checker.check(&stored.source).err()?;
                Some(RefusedCel {
                    entry: match stored.owner {
                        FilterOwner::Route => CelEntry::AlertRoute,
                        FilterOwner::Silence => CelEntry::AlertSilence,
                    },
                    target: stored.id.to_string(),
                    org: stored.org,
                    reason: rejection.to_string(),
                })
            })
            .collect()
    }

    /// The refusals not audited yet; a target no longer refused is forgotten, so it is audited
    /// again if it breaks again.
    fn unaudited(&self, found: &[RefusedCel]) -> Vec<RefusedCel> {
        let mut audited = self.audited.lock().unwrap_or_else(PoisonError::into_inner);
        audited.retain(|(entry, target)| {
            found
                .iter()
                .any(|refused| refused.entry == *entry && refused.target == *target)
        });
        found
            .iter()
            .filter(|refused| audited.insert((refused.entry, refused.target.clone())))
            .cloned()
            .collect()
    }

    async fn audit(&self, refused: &RefusedCel) {
        let entry = AuditEntry {
            id: EventId::new(ulid::Ulid::new()),
            actor_kind: AuditActorKind::System,
            actor_id: CEL_SWEEP_JOB.0.to_owned(),
            jwt_subject: None,
            action: CEL_REFUSED_ACTION,
            target_kind: refused.entry.name(),
            target_id: refused.target.clone(),
            org: refused.org,
            details: json!({ "reason": refused.reason }),
        };
        if let Err(error) = self.parts.audit.record(entry).await {
            tracing::error!(
                event = "cel_refusal_unaudited",
                entry = refused.entry.name(),
                target = %refused.target,
                %error,
                "the refusal of a stored CEL expression could not be audited; the next pass retries"
            );
            self.audited
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(&(refused.entry, refused.target.clone()));
        }
    }

    /// One pass over the `cel_rule` instances and policy conditions of `snapshot` and over every
    /// stored alert filter; returns what it refused.
    pub async fn sweep(&self, snapshot: &Snapshot) -> Vec<RefusedCel> {
        let mut found = stored_config_refusals(snapshot);
        found.extend(self.filter_refusals().await);
        self.parts.refusals.publish(&found);
        let fresh = self.unaudited(&found);
        for refused in &found {
            tracing::error!(
                event = "cel_stored_expression_refused",
                entry = refused.entry.name(),
                target = %refused.target,
                reason = %refused.reason,
                "a stored CEL expression fails the checks of the running engine"
            );
            emit(self.parts.ops.as_ref(), refusal_alert(refused)).await;
        }
        for refused in &fresh {
            self.audit(refused).await;
        }
        found
    }
}

/// Runs a [`CelSweep`] over the current configuration snapshot every hour.
pub struct CelExpressionSweeper {
    snapshot: SnapshotHandle,
    sweep: CelSweep,
}

impl CelExpressionSweeper {
    pub fn new(snapshot: SnapshotHandle, sweep: CelSweep) -> CelExpressionSweeper {
        CelExpressionSweeper { snapshot, sweep }
    }
}

impl Job for CelExpressionSweeper {
    fn name(&self) -> JobName {
        CEL_SWEEP_JOB
    }

    fn schedule(&self) -> Schedule {
        Schedule::Every(CEL_SWEEP_EVERY)
    }

    fn admin_only(&self) -> bool {
        true
    }

    async fn run_once(&self, _lease: &LeaderLease) -> Result<(), JobError> {
        let snapshot = self.snapshot.load();
        self.sweep.sweep(&snapshot).await;
        Ok(())
    }
}
