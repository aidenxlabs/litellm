//! The budget windows when something cannot be read or computed (design §8.24.8): unreadable
//! stored budgets keep the last state, a window the clock cannot place judges nothing, the gauge
//! leaves out what it cannot state, and a settlement adds nothing it cannot attribute or write.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use jiff::Timestamp;
use litellm_app::SystemClock;
use litellm_app::router::budget_window::BudgetWindows;
use litellm_domain::ids::DeploymentId;
use litellm_ports::budget_window::{DeploymentSpend, SettledSpend};
use litellm_ports::telemetry::ScrapeSource;
use rust_decimal::Decimal;
use tokio_util::task::TaskTracker;
use ulid::Ulid;

use super::stubs::{Budgets, Counters, deployment_key, own_budget, provider_budget, provider_key};
use crate::app::router::fixture::{FixedClock, World};
use crate::support::{bounded, capture_logs};

const NOW_MS: i64 = 1_793_491_200_000;

#[tokio::test]
async fn unreadable_budgets_keep_the_last_state_and_the_refresh_reports_it() {
    bounded(async {
        let mut w = World::new();
        let g = w.group("gpt", Default::default());
        let capped = w.deployment_with(g, "openai", |row| row.params = own_budget(1));
        let row = w.deployments[0].clone();
        let handle = w.publish().await;
        let counters = Arc::new(Counters::default());
        let windows = BudgetWindows::new(
            counters.clone(),
            handle,
            Arc::new(SystemClock),
            TaskTracker::new(),
        );
        counters.spend(deployment_key(capped), Decimal::new(5, 0));
        assert!(windows.refresh(&Budgets(Some(Vec::new()))).await);
        assert!(windows.excludes(&row));

        let (logs, _guard) = capture_logs();
        assert!(
            !windows.refresh(&Budgets(None)).await,
            "unreadable budgets are a failed refresh"
        );
        assert!(
            windows.excludes(&row),
            "the counters and budgets of the last refresh stand"
        );
        assert!(
            logs.text().contains("provider budgets unreadable"),
            "{}",
            logs.text()
        );
    })
    .await;
}

#[tokio::test]
async fn a_window_the_clock_cannot_place_neither_filters_nor_reports_a_remainder() {
    bounded(async {
        let clock = FixedClock::at_ms(NOW_MS);
        let mut w = World::new();
        let g = w.group("gpt", Default::default());
        let capped = w.deployment_with(g, "openai", |row| row.params = own_budget(1));
        let row = w.deployments[0].clone();
        let handle = w.publish().await;
        let counters = Arc::new(Counters::default());
        let windows =
            BudgetWindows::new(counters.clone(), handle, clock.clone(), TaskTracker::new());
        counters.spend(deployment_key(capped), Decimal::new(5, 0));
        counters.spend(provider_key(None, "openai"), Decimal::new(30, 0));
        let budgets = Budgets(Some(vec![provider_budget(
            None,
            "openai",
            Some(Decimal::new(100, 0)),
        )]));
        assert!(windows.refresh(&budgets).await);
        assert!(windows.excludes(&row));
        assert_eq!(windows.collect().await.len(), 1);

        // At the earliest moment the clock can show, the window of the period would start before
        // any representable moment.
        clock.set_ms(Timestamp::MIN.as_millisecond());
        let (logs, _guard) = capture_logs();
        assert!(
            !windows.excludes(&row),
            "a counter whose window cannot be computed excludes nothing"
        );
        assert!(windows.collect().await.is_empty());
        assert_eq!(
            logs.text()
                .matches("budget window cannot be computed")
                .count(),
            3,
            "the deployment budget, the provider budget it is judged by and the gauge: {}",
            logs.text()
        );
    })
    .await;
}

#[tokio::test]
async fn the_gauge_leaves_out_an_unread_window_and_an_overflowing_remainder() {
    bounded(async {
        let mut w = World::new();
        let g = w.group("gpt", Default::default());
        w.deployment(g, "openai");
        w.deployment(g, "azure");
        let handle = w.publish().await;
        let counters = Arc::new(Counters::default());
        let windows = BudgetWindows::new(
            counters.clone(),
            handle,
            Arc::new(SystemClock),
            TaskTracker::new(),
        );
        counters.spend(provider_key(None, "openai"), Decimal::MAX);
        counters.spend(provider_key(None, "azure"), Decimal::new(30, 0));
        assert!(
            windows
                .refresh(&Budgets(Some(vec![
                    // limit - spent does not fit a decimal
                    provider_budget(None, "openai", Some(Decimal::MIN)),
                    provider_budget(None, "azure", Some(Decimal::new(100, 0))),
                    // no deployment of the provider, so the refresh read no counter for it
                    provider_budget(None, "anthropic", Some(Decimal::new(50, 0))),
                ])))
                .await
        );

        let (logs, _guard) = capture_logs();
        let samples = windows.collect().await;
        let series: Vec<(Vec<(&str, String)>, f64)> = samples
            .iter()
            .map(|sample| (sample.labels.clone(), sample.value))
            .collect();
        assert_eq!(series, vec![(vec![("provider", "azure".to_owned())], 70.0)]);
        assert!(
            logs.text().contains("provider budget remainder overflows"),
            "{}",
            logs.text()
        );
    })
    .await;
}

#[tokio::test]
async fn settled_spend_of_an_unknown_deployment_or_an_unwritable_counter_adds_nothing() {
    bounded(async {
        let mut w = World::new();
        let g = w.group("gpt", Default::default());
        let known = w.deployment_with(g, "openai", |row| row.params = own_budget(100));
        let handle = w.publish().await;
        let counters = Arc::new(Counters::default());
        let tasks = TaskTracker::new();
        let windows = BudgetWindows::new(
            counters.clone(),
            handle,
            Arc::new(SystemClock),
            tasks.clone(),
        );
        assert!(windows.refresh(&Budgets(Some(Vec::new()))).await);
        counters.fail_add.store(true, Ordering::SeqCst);

        let (logs, _guard) = capture_logs();
        windows.settled(vec![
            DeploymentSpend {
                deployment: DeploymentId::new(Ulid::new()),
                amount: Decimal::new(3, 0),
            },
            DeploymentSpend {
                deployment: known,
                amount: Decimal::new(2, 0),
            },
        ]);
        tasks.close();
        tasks.wait().await;

        assert_eq!(
            counters.adds.load(Ordering::SeqCst),
            1,
            "only the counter of the deployment the snapshot knows is attempted"
        );
        assert_eq!(counters.value(&deployment_key(known)), None);
        assert!(
            logs.text().contains("window counter not added"),
            "{}",
            logs.text()
        );
    })
    .await;
}
