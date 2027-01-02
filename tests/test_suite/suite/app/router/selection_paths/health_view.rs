//! `HealthView` when what it writes beside the store fails, and when the store refuses reports
//! and reads (design §8.3, §8.22.1): every failure is logged once per outage, the alert writes are
//! best effort, and the view keeps its last state.

use std::num::NonZeroU64;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use futures_util::future::BoxFuture;
use litellm_app::alerting::DetectorSettingsHandle;
use litellm_app::router::health::{Failure, HealthView, Outcome};
use litellm_domain::ids::DeploymentId;
use litellm_domain::router::UpstreamErrorClass;
use litellm_domain::router::health::HealthState;
use litellm_ports::alerting::{
    AlertWindows, AlertWriteError, OpsAlert, OpsAlertWriter, WindowCell, WindowError, WindowKind,
};
use litellm_ports::health::{BreakerScope, CooldownOpened, HealthKey};
use ulid::Ulid;

use super::stubs::ScriptedHealth;
use crate::app::router::fixture::{FixedClock, World};
use crate::support::{bounded, capture_logs};

const START_MS: i64 = 1_800_000_000_000;

/// An alert outbox that refuses every alert and keeps what it was asked to write.
#[derive(Default)]
struct RefusingAlerts {
    asked: Mutex<Vec<OpsAlert>>,
}

impl OpsAlertWriter for RefusingAlerts {
    fn emit<'a>(&'a self, a: &'a OpsAlert) -> BoxFuture<'a, Result<(), AlertWriteError>> {
        self.asked
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(a.clone());
        Box::pin(async { Err(AlertWriteError::Db("outbox down".to_owned())) })
    }
}

/// Alert windows that refuse every count.
#[derive(Default)]
struct RefusingWindows {
    increments: AtomicUsize,
}

impl AlertWindows for RefusingWindows {
    fn incr<'a>(
        &'a self,
        _kind: WindowKind,
        _subject: &'a str,
        _minute: i64,
        _count: u64,
        _max: u64,
        _sample: Option<&'a str>,
    ) -> BoxFuture<'a, Result<(), WindowError>> {
        self.increments.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Err(WindowError::Unavailable) })
    }

    fn read<'a>(
        &'a self,
        _kind: WindowKind,
        _subject: &'a str,
        _from: i64,
        _to: i64,
    ) -> BoxFuture<'a, Result<Vec<(i64, WindowCell)>, WindowError>> {
        Box::pin(async { Ok(Vec::new()) })
    }
}

fn key() -> HealthKey {
    HealthKey {
        deployment: DeploymentId::new(Ulid::new()),
        captured: None,
        org: None,
    }
}

fn server_error() -> Outcome {
    Outcome::Failure {
        failure: Failure {
            status: 500,
            class: UpstreamErrorClass::Server,
            single: false,
            lone: false,
            allowed_fails: None,
            cooldown_ms: NonZeroU64::new(5_000).unwrap(),
        },
        probe: false,
    }
}

#[tokio::test]
async fn a_report_outage_is_logged_once_and_its_end_once_and_refused_alert_writes_are_logged() {
    bounded(async {
        let store = Arc::new(ScriptedHealth::answering(Some(vec![HealthState::Healthy])));
        store.set_opened(None);
        let alerts = Arc::new(RefusingAlerts::default());
        let windows = Arc::new(RefusingWindows::default());
        let view = HealthView::new(store.clone(), FixedClock::at_ms(START_MS))
            .with_cooldown_alerts(alerts.clone())
            .with_recovery_alerts()
            .with_alert_windows(
                windows.clone(),
                World::new().publish().await,
                DetectorSettingsHandle::default(),
            );
        let k = key();
        let (logs, _guard) = capture_logs();

        view.record(&k, server_error());
        view.flush().await;
        view.record(&k, server_error());
        view.flush().await;
        let text = logs.text();
        assert_eq!(store.reports.load(Ordering::SeqCst), 2);
        assert_eq!(text.matches("health report failed").count(), 1, "{text}");
        assert!(windows.increments.load(Ordering::SeqCst) >= 1);
        assert!(
            text.contains("alert window counts were not written"),
            "{text}"
        );

        store.set_opened(Some(vec![CooldownOpened {
            key: k.clone(),
            scope: BreakerScope::Total,
            until_ms: 7,
        }]));
        view.record(&k, Outcome::Success { probe: true });
        view.flush().await;

        let text = logs.text();
        assert_eq!(store.reports.load(Ordering::SeqCst), 3);
        assert_eq!(
            text.matches("health reports reach the store again").count(),
            1,
            "{text}"
        );
        assert!(text.contains("cooldown alert was not written"), "{text}");
        assert!(
            text.contains("cooldown recovery alert was not written"),
            "{text}"
        );
        let asked = alerts.asked.lock().unwrap_or_else(PoisonError::into_inner);
        assert_eq!(
            asked.len(),
            2,
            "one opening and one recovery were attempted"
        );
        assert_eq!(asked[0].detail["scope"], "total");
        assert_eq!(asked[1].detail["resolved"], true);
    })
    .await;
}

#[tokio::test]
async fn a_failing_snapshot_is_logged_once_keeps_the_last_state_and_its_return_is_logged() {
    bounded(async {
        let store = Arc::new(ScriptedHealth::answering(None));
        let clock = FixedClock::at_ms(START_MS);
        let view = HealthView::new(store.clone(), clock.clone());
        let k = key();
        let (logs, _guard) = capture_logs();

        assert_eq!(view.state(&k).await, HealthState::Healthy);
        clock.set_ms(START_MS + 2_000);
        assert_eq!(view.state(&k).await, HealthState::Healthy);
        assert_eq!(store.snapshots.load(Ordering::SeqCst), 2);
        assert_eq!(
            logs.text().matches("health snapshot failed").count(),
            1,
            "{}",
            logs.text()
        );

        let cooling = HealthState::CoolingDown { until_ms: u64::MAX };
        store.set_states(Some(vec![cooling]));
        clock.set_ms(START_MS + 4_000);
        assert_eq!(view.state(&k).await, cooling);
        assert!(
            logs.text().contains("health snapshot answers again"),
            "{}",
            logs.text()
        );
    })
    .await;
}
