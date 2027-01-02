//! The scheduled finops export job (design §8.19.1 FinOps, plan Task 30): which windows a
//! destination is due for, that the high water moves only with a done window, that a rerun
//! and a second instance never export a done window twice, and that a global destination
//! only gets the organizations that consented. The run ledger here is an in-memory twin of
//! `export_runs` with the same claim rules, the real table is covered by
//! `infra_postgres::export_runs`.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use futures_util::future::BoxFuture;
use jiff::{SignedDuration, Timestamp};
use litellm_app::integrations::{
    EXPORT_JOB, ExportJob, ExportRunError, ExportRunner, ExportServices, IntegrationRecord,
    IntegrationSecrets, QueuedExportRunner, SecretOpenError,
};
use litellm_app::jobs::Job;
use litellm_domain::alerting::AlertType;
use litellm_domain::ids::{EventId, InstanceId, IntegrationId, OrgId};
use litellm_domain::integrations::consent::DataCategory;
use litellm_domain::integrations::export::{Cadence, DayWindow, LastDone, plan};
use litellm_domain::integrations::policy::ContentMode;
use litellm_domain::integrations::{DeliveryError, IntegrationKind, IntegrationScope};
use litellm_domain::resilience::BreakerSnapshot;
use litellm_ports::alerting::{AlertWriteError, OpsAlert, OpsAlertWriter};
use litellm_ports::clock::Clock;
use litellm_ports::egress::{DriverRegistry, Egress, EgressError, EgressProvider, EgressResponse};
use litellm_ports::integration::{
    ClaimedCursor, CursorError, CursorRepo, CursorState, DeliveryCx, ExportDriver, ExportOutcome,
    ExportReceipt, ExportRequestStore, ExportRequested, ExportRow, ExportRowSource, ExportRunStore,
    ExportStoreError, ExportWindow, FailureRecord, IntegrationDriver, IntegrationRepo, RepoError,
};
use litellm_ports::jobs::{LeaderEpoch, LeaderLease};
use litellm_util::secret::SecretValue;
use serde_json::{Value, json};
use ulid::Ulid;

use crate::support::bounded;

fn at(text: &str) -> Timestamp {
    text.parse().unwrap()
}

fn day(text: &str) -> DayWindow {
    let start = at(&format!("{text}T00:00:00Z"));
    DayWindow {
        start,
        end: start.checked_add(SignedDuration::from_hours(24)).unwrap(),
    }
}

struct Clk(AtomicI64);

impl Clk {
    fn new(text: &str) -> Arc<Clk> {
        Arc::new(Clk(AtomicI64::new(at(text).as_second())))
    }

    fn set(&self, text: &str) {
        self.0.store(at(text).as_second(), Ordering::SeqCst);
    }
}

impl Clock for Clk {
    fn now(&self) -> Timestamp {
        Timestamp::from_second(self.0.load(Ordering::SeqCst)).unwrap()
    }
}

#[derive(Clone, PartialEq, Eq, Debug)]
struct Run {
    status: &'static str,
    window_end: Timestamp,
    started: Timestamp,
    finished: Option<Timestamp>,
}

#[derive(Default)]
struct Ledger {
    runs: Mutex<BTreeMap<(IntegrationId, Timestamp), Run>>,
    fail_finish: Mutex<bool>,
}

impl Ledger {
    fn statuses(&self, id: IntegrationId) -> Vec<(Timestamp, &'static str)> {
        self.runs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .filter(|((own, _), _)| *own == id)
            .map(|((_, start), run)| (*start, run.status))
            .collect()
    }
}

impl ExportRunStore for Ledger {
    fn last_done<'a>(
        &'a self,
        id: IntegrationId,
    ) -> BoxFuture<'a, Result<Option<LastDone>, ExportStoreError>> {
        Box::pin(async move {
            let runs = self.runs.lock().unwrap_or_else(PoisonError::into_inner);
            Ok(runs
                .iter()
                .rfind(|((own, _), run)| *own == id && run.status == "done")
                .and_then(|((_, start), run)| {
                    run.finished.map(|finished_at| LastDone {
                        window: DayWindow {
                            start: *start,
                            end: run.window_end,
                        },
                        finished_at,
                    })
                }))
        })
    }

    fn claim<'a>(
        &'a self,
        _lease: &'a LeaderLease,
        id: IntegrationId,
        window: DayWindow,
        refresh: bool,
        now: Timestamp,
    ) -> BoxFuture<'a, Result<bool, ExportStoreError>> {
        Box::pin(async move {
            let mut runs = self.runs.lock().unwrap_or_else(PoisonError::into_inner);
            let stale = now.checked_sub(SignedDuration::from_mins(15)).unwrap();
            let free = match runs.get(&(id, window.start)) {
                None => true,
                Some(run) => match run.status {
                    "failed" => true,
                    "running" => run.started < stale,
                    "done" => refresh,
                    _ => false,
                },
            };
            if free {
                runs.insert(
                    (id, window.start),
                    Run {
                        status: "running",
                        window_end: window.end,
                        started: now,
                        finished: None,
                    },
                );
            }
            Ok(free)
        })
    }

    fn finish<'a>(
        &'a self,
        _lease: &'a LeaderLease,
        id: IntegrationId,
        window: DayWindow,
        outcome: ExportOutcome,
        now: Timestamp,
    ) -> BoxFuture<'a, Result<(), ExportStoreError>> {
        Box::pin(async move {
            if *self
                .fail_finish
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
            {
                return Err(ExportStoreError::Db("down".to_owned()));
            }
            let mut runs = self.runs.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(run) = runs.get_mut(&(id, window.start))
                && run.status == "running"
            {
                run.status = match outcome {
                    ExportOutcome::Done { .. } => "done",
                    ExportOutcome::Failed => "failed",
                };
                run.finished = Some(now);
            }
            Ok(())
        })
    }
}

#[derive(Default)]
struct Rows {
    asked: Mutex<Vec<(DayWindow, Option<BTreeSet<OrgId>>)>>,
}

impl ExportRowSource for Rows {
    fn org_rows<'a>(
        &'a self,
        window: DayWindow,
        orgs: Option<&'a BTreeSet<OrgId>>,
    ) -> BoxFuture<'a, Result<Vec<ExportRow>, ExportStoreError>> {
        Box::pin(async move {
            self.asked
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push((window, orgs.cloned()));
            Ok(vec![ExportRow {
                event_id: EventId::new(Ulid::from_parts(1, 1)),
                at: window.start,
                values: json!({ "day": "x" }),
            }])
        })
    }
}

struct Driver {
    calls: Mutex<Vec<ExportWindow>>,
    fail_on: Mutex<BTreeSet<Timestamp>>,
    /// Windows the destination refuses for good (`PermanentBatch`).
    refuse_on: Mutex<BTreeSet<Timestamp>>,
    hold: Arc<tokio::sync::Semaphore>,
}

impl ExportDriver for Driver {
    fn kind(&self) -> IntegrationKind {
        IntegrationKind::Focus
    }

    fn export<'a>(
        &'a self,
        _cx: &'a DeliveryCx<'a>,
        window: ExportWindow,
        rows: &'a [ExportRow],
    ) -> BoxFuture<'a, Result<ExportReceipt, DeliveryError>> {
        Box::pin(async move {
            let _permit = self.hold.acquire().await.unwrap();
            self.calls
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(window);
            if self
                .fail_on
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .contains(&window.from)
            {
                return Err(DeliveryError::Retryable { retry_after: None });
            }
            if self
                .refuse_on
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .contains(&window.from)
            {
                return Err(DeliveryError::PermanentBatch {
                    reason: "unauthorized",
                });
            }
            Ok(ExportReceipt {
                rows: u64::try_from(rows.len()).unwrap(),
                remote_ref: None,
            })
        })
    }
}

struct Registry(Arc<Driver>);

impl DriverRegistry for Registry {
    fn integration(&self, _kind: IntegrationKind) -> Option<Arc<dyn IntegrationDriver>> {
        None
    }

    fn export(&self, kind: IntegrationKind) -> Option<Arc<dyn ExportDriver>> {
        (kind == IntegrationKind::Focus).then(|| Arc::clone(&self.0) as Arc<dyn ExportDriver>)
    }
}

struct Wire;

impl Egress for Wire {
    fn send<'a>(
        &'a self,
        _req: http::Request<bytes::Bytes>,
    ) -> BoxFuture<'a, Result<EgressResponse, EgressError>> {
        Box::pin(async { Err(EgressError::Connect) })
    }
}

impl EgressProvider for Wire {
    fn egress_for(
        &self,
        _scope: &IntegrationScope,
        _endpoint: &url::Url,
        _credential: Option<litellm_domain::ids::CredentialId>,
    ) -> Result<Arc<dyn Egress>, EgressError> {
        Ok(Arc::new(Wire))
    }
}

struct NoSecrets;

impl IntegrationSecrets for NoSecrets {
    fn authorize<'a>(
        &'a self,
        _rec: &'a IntegrationRecord,
    ) -> BoxFuture<'a, Result<(), SecretOpenError>> {
        Box::pin(async { Ok(()) })
    }

    fn open<'a>(
        &'a self,
        _rec: &'a IntegrationRecord,
    ) -> BoxFuture<'a, Result<BTreeMap<String, SecretValue>, SecretOpenError>> {
        Box::pin(async { Ok(BTreeMap::new()) })
    }
}

/// Secrets that cannot be opened: `Unavailable` (passing) or `Invalid` (the destination's fault).
struct FailingSecrets {
    passing: bool,
}

impl IntegrationSecrets for FailingSecrets {
    fn authorize<'a>(
        &'a self,
        _rec: &'a IntegrationRecord,
    ) -> BoxFuture<'a, Result<(), SecretOpenError>> {
        Box::pin(async { Ok(()) })
    }

    fn open<'a>(
        &'a self,
        _rec: &'a IntegrationRecord,
    ) -> BoxFuture<'a, Result<BTreeMap<String, SecretValue>, SecretOpenError>> {
        let passing = self.passing;
        Box::pin(async move {
            Err(if passing {
                SecretOpenError::Unavailable
            } else {
                SecretOpenError::Invalid
            })
        })
    }
}

/// The cursor states of the destinations: an in-memory twin of `integration_cursors.state` and
/// `last_error` with the rules of `PgIntegrations::pause` (the table is covered by
/// `infra_postgres::integrations`).
#[derive(Default)]
struct Cursors {
    states: Mutex<BTreeMap<IntegrationId, (CursorState, Option<String>)>>,
}

impl Cursors {
    fn of(&self, id: IntegrationId) -> Option<(CursorState, Option<String>)> {
        self.states
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&id)
            .cloned()
    }

    fn set(&self, id: IntegrationId, state: CursorState) {
        self.states
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(id, (state, None));
    }
}

fn unused<'a, T: Send + 'a>() -> BoxFuture<'a, Result<T, CursorError>> {
    Box::pin(async { Err(CursorError::Db("not used by the export job".to_owned())) })
}

impl CursorRepo for Cursors {
    fn claim(
        &self,
        _instance: InstanceId,
        _slots: u32,
        _now: Timestamp,
    ) -> BoxFuture<'_, Result<Vec<ClaimedCursor>, CursorError>> {
        unused()
    }

    fn advance<'a>(
        &'a self,
        _c: &'a ClaimedCursor,
        _to_seq: u64,
        _breaker: BreakerSnapshot,
    ) -> BoxFuture<'a, Result<(), CursorError>> {
        unused()
    }

    fn fail<'a>(
        &'a self,
        _c: &'a ClaimedCursor,
        _outcome: FailureRecord,
    ) -> BoxFuture<'a, Result<(), CursorError>> {
        unused()
    }

    fn renew<'a>(
        &'a self,
        _c: &'a ClaimedCursor,
        _now: Timestamp,
    ) -> BoxFuture<'a, Result<(), CursorError>> {
        unused()
    }

    fn release<'a>(&'a self, _c: &'a ClaimedCursor) -> BoxFuture<'a, Result<(), CursorError>> {
        unused()
    }

    fn rewind(
        &self,
        _integration: IntegrationId,
        _to_seq: u64,
    ) -> BoxFuture<'_, Result<(), CursorError>> {
        unused()
    }

    fn resume(
        &self,
        _integration: IntegrationId,
        _now: Timestamp,
    ) -> BoxFuture<'_, Result<(), CursorError>> {
        unused()
    }

    fn pause<'a>(
        &'a self,
        integration: IntegrationId,
        error: &'a str,
    ) -> BoxFuture<'a, Result<bool, CursorError>> {
        Box::pin(async move {
            let mut states = self.states.lock().unwrap_or_else(PoisonError::into_inner);
            let entry = states.get_mut(&integration).ok_or(CursorError::NotFound)?;
            if entry.0 == CursorState::Misconfigured {
                return Ok(false);
            }
            *entry = (CursorState::Misconfigured, Some(error.to_owned()));
            Ok(true)
        })
    }

    fn state(&self, integration: IntegrationId) -> BoxFuture<'_, Result<CursorState, CursorError>> {
        Box::pin(async move {
            self.of(integration)
                .map(|(state, _)| state)
                .ok_or(CursorError::NotFound)
        })
    }
}

#[derive(Default)]
struct Alerts(Mutex<Vec<OpsAlert>>);

impl Alerts {
    /// `(integration_id, reason)` of every `integration_misconfigured` alert raised.
    fn misconfigured(&self) -> Vec<(String, String)> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .filter(|alert| alert.alert_type == AlertType::IntegrationMisconfigured)
            .map(|alert| {
                (
                    alert.detail["integration_id"].as_str().unwrap().to_owned(),
                    alert.detail["reason"].as_str().unwrap().to_owned(),
                )
            })
            .collect()
    }
}

impl OpsAlertWriter for Alerts {
    fn emit<'a>(&'a self, a: &'a OpsAlert) -> BoxFuture<'a, Result<(), AlertWriteError>> {
        Box::pin(async move {
            self.0
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(a.clone());
            Ok(())
        })
    }
}

struct Repo {
    records: Vec<IntegrationRecord>,
    consenting: BTreeSet<OrgId>,
}

impl IntegrationRepo for Repo {
    fn create<'a>(&'a self, _rec: &'a IntegrationRecord) -> BoxFuture<'a, Result<(), RepoError>> {
        Box::pin(async { Err(RepoError::Conflict) })
    }

    fn by_id(
        &self,
        id: IntegrationId,
    ) -> BoxFuture<'_, Result<Option<IntegrationRecord>, RepoError>> {
        Box::pin(async move { Ok(self.records.iter().find(|rec| rec.id == id).cloned()) })
    }

    fn list(&self) -> BoxFuture<'_, Result<Vec<IntegrationRecord>, RepoError>> {
        Box::pin(async move { Ok(self.records.clone()) })
    }

    fn update<'a>(&'a self, _rec: &'a IntegrationRecord) -> BoxFuture<'a, Result<(), RepoError>> {
        Box::pin(async { Err(RepoError::Conflict) })
    }

    fn delete(&self, _id: IntegrationId) -> BoxFuture<'_, Result<(), RepoError>> {
        Box::pin(async { Err(RepoError::NotFound) })
    }

    fn consenting_orgs(
        &self,
        _id: IntegrationId,
    ) -> BoxFuture<'_, Result<BTreeMap<OrgId, BTreeSet<DataCategory>>, RepoError>> {
        Box::pin(async move {
            Ok(self
                .consenting
                .iter()
                .map(|org| (*org, BTreeSet::new()))
                .collect())
        })
    }
}

fn record(scope: IntegrationScope, config: Value) -> IntegrationRecord {
    IntegrationRecord {
        id: IntegrationId::new(Ulid::new()),
        kind: IntegrationKind::Focus,
        scope,
        name: "focus".to_owned(),
        enabled: true,
        config,
        credential_id: None,
        event_kinds: Vec::new(),
        suppress_inherited: false,
        content: ContentMode::None,
        version: 1,
        created_by: "test".to_owned(),
    }
}

fn config() -> Value {
    json!({ "endpoint": "https://storage.example.org" })
}

fn lease() -> LeaderLease {
    LeaderLease {
        job: EXPORT_JOB,
        epoch: LeaderEpoch(1),
        instance: InstanceId::new(Ulid::new()),
        last_started: None,
    }
}

struct Site {
    requests: Arc<Requests>,
    job: ExportJob,
    ledger: Arc<Ledger>,
    rows: Arc<Rows>,
    driver: Arc<Driver>,
    clock: Arc<Clk>,
    cursors: Arc<Cursors>,
    alerts: Arc<Alerts>,
}

fn site(records: Vec<IntegrationRecord>, consenting: BTreeSet<OrgId>, now: &str) -> Site {
    site_with(records, consenting, now, Arc::new(NoSecrets))
}

/// As [`site`] with `secrets`; every record starts with an `active` cursor, as created.
fn site_with(
    records: Vec<IntegrationRecord>,
    consenting: BTreeSet<OrgId>,
    now: &str,
    secrets: Arc<dyn IntegrationSecrets>,
) -> Site {
    let ledger = Arc::new(Ledger::default());
    let rows = Arc::new(Rows::default());
    let driver = Arc::new(Driver {
        calls: Mutex::new(Vec::new()),
        fail_on: Mutex::new(BTreeSet::new()),
        refuse_on: Mutex::new(BTreeSet::new()),
        hold: Arc::new(tokio::sync::Semaphore::new(1000)),
    });
    let requests = Arc::new(Requests::default());
    let clock = Clk::new(now);
    let cursors = Arc::new(Cursors::default());
    for rec in &records {
        cursors.set(rec.id, CursorState::Active);
    }
    let alerts = Arc::new(Alerts::default());
    let job = ExportJob::new(
        Arc::new(Repo {
            records,
            consenting,
        }),
        Arc::clone(&ledger) as Arc<dyn ExportRunStore>,
        Arc::clone(&rows) as Arc<dyn ExportRowSource>,
        ExportServices {
            drivers: Arc::new(Registry(Arc::clone(&driver))),
            egress: Arc::new(Wire),
            secrets,
            clock: Arc::clone(&clock) as Arc<dyn Clock>,
            cursors: Arc::clone(&cursors) as Arc<dyn CursorRepo>,
            ops: Arc::clone(&alerts) as Arc<dyn OpsAlertWriter>,
        },
    )
    .with_requests(Arc::clone(&requests) as Arc<dyn ExportRequestStore>);
    Site {
        requests,
        job,
        ledger,
        rows,
        driver,
        clock,
        cursors,
        alerts,
    }
}

impl Site {
    fn exported(&self) -> Vec<Timestamp> {
        self.driver
            .calls
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .map(|window| window.from)
            .collect()
    }
}

#[tokio::test]
async fn missed_windows_are_backfilled_in_order() {
    bounded(async {
        let rec = record(IntegrationScope::Org(OrgId::new(Ulid::from_parts(5, 5))), {
            let mut config = config();
            config["backfill_days"] = json!(5);
            config
        });
        let site = site(vec![rec], BTreeSet::new(), "2026-11-09T10:00:00Z");
        site.job.run_once(&lease()).await.unwrap();
        let starts: Vec<Timestamp> = (4..=9)
            .map(|d| at(&format!("2026-11-0{d}T00:00:00Z")))
            .collect();
        assert_eq!(
            site.exported(),
            starts,
            "five days back to today, oldest first"
        );

        site.clock.set("2026-11-12T10:00:00Z");
        site.job.run_once(&lease()).await.unwrap();
        let later = site.exported();
        assert_eq!(
            &later[starts.len()..],
            [
                at("2026-11-09T00:00:00Z"),
                at("2026-11-10T00:00:00Z"),
                at("2026-11-11T00:00:00Z"),
                at("2026-11-12T00:00:00Z")
            ],
            "the three days missed are exported in order and the day that was open is closed first"
        );
    })
    .await;
}

#[tokio::test]
async fn high_water_advances_only_after_a_successful_window() {
    bounded(async {
        let rec = record(IntegrationScope::Org(OrgId::new(Ulid::from_parts(5, 5))), {
            let mut config = config();
            config["backfill_days"] = json!(3);
            config
        });
        let id = rec.id;
        let site = site(vec![rec], BTreeSet::new(), "2026-11-09T10:00:00Z");
        site.driver
            .fail_on
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(at("2026-11-07T00:00:00Z"));
        site.job.run_once(&lease()).await.unwrap();
        assert_eq!(
            site.ledger.statuses(id),
            [
                (at("2026-11-06T00:00:00Z"), "done"),
                (at("2026-11-07T00:00:00Z"), "failed")
            ],
            "the failure ends the destination's turn, later windows wait"
        );
        assert_eq!(
            site.exported(),
            [at("2026-11-06T00:00:00Z"), at("2026-11-07T00:00:00Z")]
        );
        assert_eq!(
            site.cursors.of(id),
            Some((CursorState::Active, None)),
            "a passing failure does not pause the destination"
        );
        assert!(site.alerts.misconfigured().is_empty());

        site.driver
            .fail_on
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
        site.clock.set("2026-11-09T10:30:00Z");
        site.job.run_once(&lease()).await.unwrap();
        let after: Vec<Timestamp> = site.exported().split_off(2);
        assert_eq!(
            after,
            [
                at("2026-11-07T00:00:00Z"),
                at("2026-11-08T00:00:00Z"),
                at("2026-11-09T00:00:00Z")
            ],
            "the failed window is retried first, the one before it is not exported again"
        );
    })
    .await;
}

#[tokio::test]
async fn rerun_of_a_window_is_idempotent_by_export_runs_key() {
    bounded(async {
        let rec = record(
            IntegrationScope::Org(OrgId::new(Ulid::from_parts(5, 5))),
            config(),
        );
        let id = rec.id;
        let site = site(vec![rec], BTreeSet::new(), "2026-11-09T10:00:00Z");
        site.job.run_once(&lease()).await.unwrap();
        let first = site.exported().len();
        assert_eq!(first, 2, "yesterday and today");
        site.clock.set("2026-11-09T10:20:00Z");
        site.job.run_once(&lease()).await.unwrap();
        assert_eq!(
            site.exported().len(),
            first,
            "nothing is due within the cadence"
        );
        assert_eq!(
            site.ledger.statuses(id),
            [
                (at("2026-11-08T00:00:00Z"), "done"),
                (at("2026-11-09T00:00:00Z"), "done")
            ],
            "one row per window"
        );

        site.clock.set("2026-11-09T12:00:00Z");
        site.job.run_once(&lease()).await.unwrap();
        assert_eq!(
            site.exported().split_off(first),
            [at("2026-11-09T00:00:00Z")],
            "the open day alone is refreshed once its cadence passed"
        );
        assert_eq!(site.ledger.statuses(id).len(), 2, "under the same key");
    })
    .await;
}

#[tokio::test]
async fn two_instances_run_one_window_once() {
    bounded(async {
        let rec = record(
            IntegrationScope::Org(OrgId::new(Ulid::from_parts(5, 5))),
            config(),
        );
        let id = rec.id;
        let site = Arc::new(site(vec![rec], BTreeSet::new(), "2026-11-09T10:00:00Z"));
        let one = lease();
        let two = lease();
        let (a, b) = tokio::join!(site.job.run_once(&one), site.job.run_once(&two));
        a.unwrap();
        b.unwrap();
        let mut seen = site.exported();
        seen.sort();
        seen.dedup();
        assert_eq!(seen.len(), site.exported().len(), "no window twice");
        assert_eq!(site.ledger.statuses(id).len(), 2);
    })
    .await;
}

#[tokio::test]
async fn a_global_destination_gets_only_the_consenting_organizations() {
    bounded(async {
        let consenting = OrgId::new(Ulid::from_parts(8, 8));
        let global = record(IntegrationScope::Global, config());
        let org = OrgId::new(Ulid::from_parts(9, 9));
        let own = record(IntegrationScope::Org(org), config());
        let site = site(
            vec![global, own],
            BTreeSet::from([consenting]),
            "2026-11-09T10:00:00Z",
        );
        site.job.run_once(&lease()).await.unwrap();
        let asked = site
            .rows
            .asked
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let audiences: BTreeSet<BTreeSet<OrgId>> =
            asked.into_iter().map(|(_, orgs)| orgs.unwrap()).collect();
        assert_eq!(
            audiences,
            BTreeSet::from([BTreeSet::from([consenting]), BTreeSet::from([org])])
        );
    })
    .await;
}

#[tokio::test]
async fn disabled_and_malformed_destinations_export_nothing() {
    bounded(async {
        let org = OrgId::new(Ulid::from_parts(5, 5));
        let mut disabled = record(IntegrationScope::Org(org), config());
        disabled.enabled = false;
        let bad_cadence = record(IntegrationScope::Org(org), {
            let mut config = config();
            config["cadence"] = json!("weekly");
            config
        });
        let bad_backfill = record(IntegrationScope::Org(org), {
            let mut config = config();
            config["backfill_days"] = json!(400);
            config
        });
        let team = record(
            IntegrationScope::Team {
                org,
                team: litellm_domain::ids::TeamId::new(Ulid::from_parts(6, 6)),
            },
            config(),
        );
        let site = site(
            vec![disabled, bad_cadence, bad_backfill, team],
            BTreeSet::new(),
            "2026-11-09T10:00:00Z",
        );
        site.job.run_once(&lease()).await.unwrap();
        assert!(site.exported().is_empty());
    })
    .await;
}

/// [协调方按推荐裁定 2026-12-08：ruling 214] (audit G6): a destination the export cannot serve
/// is paused as `misconfigured` through its cursor, the state the delivery worker's pause
/// leaves, and `integration_misconfigured` is raised once per pause, not once per pass.
#[tokio::test]
async fn a_destination_that_cannot_be_exported_is_paused_and_alerted_once() {
    bounded(async {
        let org = OrgId::new(Ulid::from_parts(5, 5));
        let with = |key: &str, value: Value| {
            let mut config = config();
            config[key] = value;
            record(IntegrationScope::Org(org), config)
        };
        let bad_cadence = with("cadence", json!("weekly"));
        let bad_backfill = with("backfill_days", json!(400));
        let no_endpoint = record(IntegrationScope::Org(org), json!({}));
        let team = record(
            IntegrationScope::Team {
                org,
                team: litellm_domain::ids::TeamId::new(Ulid::from_parts(6, 6)),
            },
            config(),
        );
        let mut no_driver = record(IntegrationScope::Org(org), config());
        no_driver.kind = IntegrationKind::Vantage;
        let expected = [
            (bad_cadence.id, "bad_schedule"),
            (bad_backfill.id, "bad_schedule"),
            (no_endpoint.id, "endpoint_missing"),
            (team.id, "scope_unsupported"),
            (no_driver.id, "no_driver"),
        ];
        let site = site(
            vec![bad_cadence, bad_backfill, no_endpoint, team, no_driver],
            BTreeSet::new(),
            "2026-11-09T10:00:00Z",
        );
        site.job.run_once(&lease()).await.unwrap();
        site.clock.set("2026-11-09T10:30:00Z");
        site.job.run_once(&lease()).await.unwrap();
        assert!(site.exported().is_empty());
        for (id, reason) in expected {
            assert_eq!(
                site.cursors.of(id),
                Some((
                    CursorState::Misconfigured,
                    Some(format!("permanent batch failure: {reason}"))
                )),
                "{reason}"
            );
        }
        let mut alerts = site.alerts.misconfigured();
        alerts.sort();
        let mut wanted: Vec<(String, String)> = expected
            .iter()
            .map(|(id, reason)| (id.to_string(), (*reason).to_owned()))
            .collect();
        wanted.sort();
        assert_eq!(alerts, wanted, "one alert per destination over two passes");
    })
    .await;
}

#[tokio::test]
async fn a_permanent_refusal_by_the_destination_pauses_it_until_it_is_resumed() {
    bounded(async {
        let rec = record(IntegrationScope::Org(OrgId::new(Ulid::from_parts(5, 5))), {
            let mut config = config();
            config["backfill_days"] = json!(2);
            config
        });
        let id = rec.id;
        let site = site(vec![rec], BTreeSet::new(), "2026-11-09T10:00:00Z");
        site.driver
            .refuse_on
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(at("2026-11-08T00:00:00Z"));
        site.job.run_once(&lease()).await.unwrap();
        assert_eq!(
            site.ledger.statuses(id),
            [
                (at("2026-11-07T00:00:00Z"), "done"),
                (at("2026-11-08T00:00:00Z"), "failed")
            ]
        );
        assert_eq!(
            site.cursors.of(id),
            Some((
                CursorState::Misconfigured,
                Some("permanent batch failure: unauthorized".to_owned())
            ))
        );
        assert_eq!(
            site.alerts.misconfigured(),
            [(id.to_string(), "unauthorized".to_owned())]
        );

        site.clock.set("2026-11-09T11:00:00Z");
        site.job.run_once(&lease()).await.unwrap();
        assert_eq!(site.exported().len(), 2, "a paused destination is skipped");

        site.driver
            .refuse_on
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
        site.cursors.set(id, CursorState::Active);
        site.job.run_once(&lease()).await.unwrap();
        assert_eq!(
            site.exported().split_off(2),
            [at("2026-11-08T00:00:00Z"), at("2026-11-09T00:00:00Z")],
            "once resumed the failed window is exported first"
        );
        assert_eq!(site.alerts.misconfigured().len(), 1);
    })
    .await;
}

#[tokio::test]
async fn a_passing_fault_neither_pauses_nor_alerts_and_an_unusable_secret_does() {
    bounded(async {
        let org = IntegrationScope::Org(OrgId::new(Ulid::from_parts(5, 5)));
        let rec = record(org, config());
        let id = rec.id;
        let passing = site_with(
            vec![rec.clone()],
            BTreeSet::new(),
            "2026-11-09T10:00:00Z",
            Arc::new(FailingSecrets { passing: true }),
        );
        passing.job.run_once(&lease()).await.unwrap();
        assert!(passing.exported().is_empty());
        assert_eq!(passing.cursors.of(id), Some((CursorState::Active, None)));
        assert!(passing.alerts.misconfigured().is_empty());

        let unusable = site_with(
            vec![rec],
            BTreeSet::new(),
            "2026-11-09T10:00:00Z",
            Arc::new(FailingSecrets { passing: false }),
        );
        unusable.job.run_once(&lease()).await.unwrap();
        assert_eq!(
            unusable.cursors.of(id),
            Some((
                CursorState::Misconfigured,
                Some("permanent batch failure: credential_unusable".to_owned())
            ))
        );
        assert_eq!(
            unusable.alerts.misconfigured(),
            [(id.to_string(), "credential_unusable".to_owned())]
        );
    })
    .await;
}

#[tokio::test]
async fn a_destination_without_a_cursor_is_not_exported() {
    bounded(async {
        let rec = record(
            IntegrationScope::Org(OrgId::new(Ulid::from_parts(5, 5))),
            config(),
        );
        let id = rec.id;
        let site = site(vec![rec], BTreeSet::new(), "2026-11-09T10:00:00Z");
        site.cursors
            .states
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&id);
        site.job.run_once(&lease()).await.unwrap();
        assert!(site.exported().is_empty());
        assert!(site.alerts.misconfigured().is_empty());
    })
    .await;
}

#[test]
fn the_plan_follows_the_cadence_and_the_grace() {
    let done = |window: &str, finished: &str| {
        Some(LastDone {
            window: day(window),
            finished_at: at(finished),
        })
    };
    let starts =
        |planned: Vec<litellm_domain::integrations::export::Planned>| -> Vec<(Timestamp, bool)> {
            planned
                .into_iter()
                .map(|p| (p.window.start, p.closed))
                .collect()
        };
    let now = at("2026-11-09T10:00:00Z");

    assert_eq!(
        starts(plan(now, None, Cadence::Hourly, 0)),
        [(at("2026-11-09T00:00:00Z"), false)]
    );
    assert_eq!(
        starts(plan(
            now,
            done("2026-11-09", "2026-11-09T09:30:00Z"),
            Cadence::Hourly,
            1
        )),
        [],
        "an open day exported 30 minutes ago waits for its hour"
    );
    assert_eq!(
        starts(plan(
            now,
            done("2026-11-09", "2026-11-09T08:30:00Z"),
            Cadence::Hourly,
            1
        )),
        [(at("2026-11-09T00:00:00Z"), false)]
    );
    assert_eq!(
        starts(plan(
            now,
            done("2026-11-09", "2026-11-09T08:30:00Z"),
            Cadence::Daily,
            1
        )),
        [],
        "a daily destination does not refresh the open day within a day"
    );
    assert_eq!(
        starts(plan(
            at("2026-11-10T00:02:00Z"),
            done("2026-11-09", "2026-11-09T23:30:00Z"),
            Cadence::Daily,
            1
        )),
        [],
        "inside the grace the finished day is not closed and the new day is not started"
    );
    assert_eq!(
        starts(plan(
            at("2026-11-10T00:06:00Z"),
            done("2026-11-09", "2026-11-09T23:30:00Z"),
            Cadence::Daily,
            1
        )),
        [
            (at("2026-11-09T00:00:00Z"), true),
            (at("2026-11-10T00:00:00Z"), false)
        ],
        "past the grace the day is closed by one more export, then the new day follows"
    );
    assert_eq!(
        starts(plan(
            now,
            done("2026-11-05", "2026-11-06T00:30:00Z"),
            Cadence::Hourly,
            1
        )),
        [
            (at("2026-11-06T00:00:00Z"), true),
            (at("2026-11-07T00:00:00Z"), true),
            (at("2026-11-08T00:00:00Z"), true),
            (at("2026-11-09T00:00:00Z"), false)
        ]
    );
    assert_eq!(
        plan(at("2027-01-01T00:00:00Z"), None, Cadence::Daily, 31).len(),
        31,
        "a run exports at most 31 windows"
    );
    assert_eq!(
        Cadence::default_for(IntegrationKind::Focus),
        Cadence::Hourly
    );
}

#[derive(Default)]
struct Requests {
    queued: Mutex<BTreeSet<IntegrationId>>,
    running: Mutex<BTreeSet<IntegrationId>>,
}

impl ExportRequestStore for Requests {
    fn request<'a>(
        &'a self,
        id: IntegrationId,
        _now: Timestamp,
    ) -> BoxFuture<'a, Result<ExportRequested, ExportStoreError>> {
        Box::pin(async move {
            if self
                .running
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .contains(&id)
            {
                return Ok(ExportRequested::Running);
            }
            self.queued
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(id);
            Ok(ExportRequested::Queued)
        })
    }

    fn take<'a>(
        &'a self,
        _lease: &'a LeaderLease,
    ) -> BoxFuture<'a, Result<Vec<IntegrationId>, ExportStoreError>> {
        Box::pin(async move {
            Ok(
                std::mem::take(&mut *self.queued.lock().unwrap_or_else(PoisonError::into_inner))
                    .into_iter()
                    .collect(),
            )
        })
    }
}

fn runner(site: &Site, rec: IntegrationRecord) -> QueuedExportRunner {
    QueuedExportRunner::new(
        Arc::new(Repo {
            records: vec![rec],
            consenting: BTreeSet::new(),
        }),
        Arc::clone(&site.cursors) as Arc<dyn CursorRepo>,
        Arc::clone(&site.requests) as Arc<dyn ExportRequestStore>,
        Arc::clone(&site.clock) as Arc<dyn Clock>,
    )
}

#[tokio::test]
async fn a_manual_request_exports_the_open_day_again_on_the_next_pass() {
    bounded(async {
        let rec = record(IntegrationScope::Org(OrgId::new(Ulid::from_parts(5, 5))), {
            let mut config = config();
            config["backfill_days"] = json!(0);
            config
        });
        let id = rec.id;
        let site = site(vec![rec.clone()], BTreeSet::new(), "2026-11-09T10:00:00Z");
        site.job.run_once(&lease()).await.unwrap();
        site.clock.set("2026-11-09T10:10:00Z");
        site.job.run_once(&lease()).await.unwrap();
        assert_eq!(site.exported().len(), 1, "nothing is due without a request");

        runner(&site, rec).run_now(id).await.unwrap();
        site.job.run_once(&lease()).await.unwrap();
        assert_eq!(
            site.exported(),
            [at("2026-11-09T00:00:00Z"), at("2026-11-09T00:00:00Z")]
        );

        site.job.run_once(&lease()).await.unwrap();
        assert_eq!(site.exported().len(), 2, "a request is taken once");
    })
    .await;
}

#[tokio::test]
async fn a_manual_request_for_another_destination_does_not_export_this_one() {
    bounded(async {
        let rec = record(IntegrationScope::Org(OrgId::new(Ulid::from_parts(5, 5))), {
            let mut config = config();
            config["backfill_days"] = json!(0);
            config
        });
        let site = site(vec![rec], BTreeSet::new(), "2026-11-09T10:00:00Z");
        site.job.run_once(&lease()).await.unwrap();
        site.requests
            .queued
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(IntegrationId::new(Ulid::from_parts(9, 9)));
        site.job.run_once(&lease()).await.unwrap();
        assert_eq!(site.exported().len(), 1);
    })
    .await;
}

/// The job leaves a paused destination alone, so a request for one would be taken and lost.
#[tokio::test]
async fn a_manual_run_of_a_paused_export_is_refused() {
    bounded(async {
        let scope = IntegrationScope::Org(OrgId::new(Ulid::from_parts(5, 5)));
        let rec = record(scope, config());
        let site = site(vec![rec.clone()], BTreeSet::new(), "2026-11-09T10:00:00Z");
        let queued = || {
            site.requests
                .queued
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .contains(&rec.id)
        };

        site.cursors.set(rec.id, CursorState::Misconfigured);
        assert_eq!(
            runner(&site, rec.clone()).run_now(rec.id).await,
            Err(ExportRunError::Paused),
            "stopped after a fault"
        );
        site.cursors.set(rec.id, CursorState::Active);
        let mut disabled = rec.clone();
        disabled.enabled = false;
        assert_eq!(
            runner(&site, disabled).run_now(rec.id).await,
            Err(ExportRunError::Paused),
            "paused by an administrator"
        );
        assert!(!queued(), "a refused request is not kept");

        runner(&site, rec.clone()).run_now(rec.id).await.unwrap();
        assert!(queued());
    })
    .await;
}

#[tokio::test]
async fn a_manual_run_is_refused_for_an_unknown_unscheduled_or_running_destination() {
    bounded(async {
        let scope = IntegrationScope::Org(OrgId::new(Ulid::from_parts(5, 5)));
        let rec = record(scope, config());
        let site = site(vec![rec.clone()], BTreeSet::new(), "2026-11-09T10:00:00Z");
        assert_eq!(
            runner(&site, rec.clone())
                .run_now(IntegrationId::new(Ulid::from_parts(9, 9)))
                .await,
            Err(ExportRunError::NotScheduled)
        );
        let mut event_based = rec.clone();
        event_based.kind = IntegrationKind::Internal;
        assert_eq!(
            runner(&site, event_based.clone())
                .run_now(event_based.id)
                .await,
            Err(ExportRunError::NotScheduled)
        );
        site.requests
            .running
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(rec.id);
        assert_eq!(
            runner(&site, rec.clone()).run_now(rec.id).await,
            Err(ExportRunError::Running)
        );
        assert!(
            site.requests
                .queued
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .is_empty()
        );
    })
    .await;
}
