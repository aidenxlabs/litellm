//! The deployment state gauges when the health store gives no usable answer (design §8.9): no
//! enabled deployment reads nothing, and a short or failed answer reports no series rather than a
//! state that belongs to another deployment.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use litellm_app::router::deployment_metrics::{DeploymentCapacitySource, DeploymentStateSource};
use litellm_domain::router::health::HealthState;
use litellm_ports::telemetry::ScrapeSource;

use super::stubs::ScriptedHealth;
use crate::app::router::fixture::World;
use crate::support::{bounded, capture_logs};

#[tokio::test]
async fn a_scrape_without_enabled_deployments_does_not_ask_the_store() {
    bounded(async {
        let mut w = World::new();
        let g = w.group("gpt", Default::default());
        w.deployment_with(g, "openai", |row| row.enabled = false);
        let handle = w.publish().await;
        let store = Arc::new(ScriptedHealth::answering(Some(Vec::new())));
        let source = DeploymentStateSource::new(store.clone(), handle, BTreeSet::new());

        assert!(source.collect().await.is_empty());
        assert_eq!(store.snapshots.load(Ordering::SeqCst), 0);
    })
    .await;
}

#[tokio::test]
async fn a_short_or_failed_health_answer_reports_no_series() {
    bounded(async {
        let mut w = World::new();
        let g = w.group("gpt", Default::default());
        w.deployment(g, "openai");
        w.deployment(g, "openai");
        let handle = w.publish().await;
        let store = Arc::new(ScriptedHealth::answering(Some(vec![HealthState::Healthy])));
        let state = DeploymentStateSource::new(store.clone(), handle.clone(), BTreeSet::new());
        let capacity = DeploymentCapacitySource::new(store.clone(), handle, BTreeSet::new());
        let (logs, _guard) = capture_logs();

        // One state for two deployments: which one it belongs to is unknown.
        assert!(state.collect().await.is_empty());
        assert!(capacity.collect().await.is_empty());
        assert!(
            logs.text().contains("deployment_health_scrape_mismatch"),
            "{}",
            logs.text()
        );

        store.set_states(None);
        assert!(state.collect().await.is_empty());
        assert!(
            logs.text().contains("deployment_health_scrape_failed"),
            "{}",
            logs.text()
        );

        store.set_states(Some(vec![HealthState::Healthy, HealthState::Probing]));
        let mut values: Vec<f64> = state
            .collect()
            .await
            .iter()
            .map(|sample| sample.value)
            .collect();
        values.sort_by(f64::total_cmp);
        assert_eq!(
            values,
            vec![0.0, 1.0],
            "a full answer gives one series per deployment"
        );
    })
    .await;
}
