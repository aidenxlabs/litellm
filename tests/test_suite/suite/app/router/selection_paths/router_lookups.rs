//! Lookups of the router beyond the selection pipeline: a router group in a fallback chain, a
//! deployment an organization owns, and the deployment type the `lar1` strategy looks for.

use litellm_app::router::deployment_row;
use litellm_domain::admission::models::ResolvedModel;
use litellm_domain::ids::OrgId;
use litellm_domain::router::UpstreamErrorClass;
use litellm_domain::router::lar1::Lar1Meta;
use litellm_domain::router::strategy::Strategy;
use serde_json::json;
use ulid::Ulid;

use crate::app::router::fixture::{World, ask, routing};
use crate::support::{bounded, capture_logs};

#[tokio::test]
async fn a_smart_router_group_in_a_fallback_chain_is_skipped() {
    bounded(async {
        let mut w = World::new();
        let smart = w.smart_router_group("auto", &[]);
        let backup = w.group("backup", Default::default());
        let source = w.group(
            "source",
            routing(|r| r.fallbacks.generic = vec![smart, backup]),
        );
        let fx = w.start("router_fallback_smart_target").await;
        let (logs, _guard) = capture_logs();

        let targets = fx.router.fallback_targets(
            &fx.principal,
            source,
            UpstreamErrorClass::Server,
            None,
            &[],
        );

        assert_eq!(
            targets,
            vec![ResolvedModel {
                group: backup,
                captured: None
            }]
        );
        let text = logs.text();
        assert_eq!(text.matches("fallback target skipped").count(), 1, "{text}");
        assert!(text.contains("Unavailable"), "{text}");
    })
    .await;
}

#[tokio::test]
async fn an_organizations_own_deployment_is_found_for_it_and_for_no_other_organization() {
    bounded(async {
        let mut w = World::new();
        let org = w.org;
        let private = w.private_group(None, "private");
        let own = w.deployment(private, "openai");
        let snapshot = w.publish().await.load();

        assert_eq!(
            deployment_row(&snapshot, org, own).map(|row| row.id),
            Some(own)
        );
        assert!(deployment_row(&snapshot, OrgId::new(Ulid::new()), own).is_none());
    })
    .await;
}

fn confident(confidence: f64) -> Option<Lar1Meta> {
    Some(Lar1Meta {
        confidence,
        ..Lar1Meta::default()
    })
}

#[tokio::test]
async fn the_lar1_strategy_routes_to_the_deployment_type_the_confidence_calls_for() {
    bounded(async {
        let mut w = World::new();
        let defaults = w.group("lar1", routing(|r| r.strategy = Strategy::Lar1));
        let deep = w.deployment_with(defaults, "openai", |row| {
            row.lar1_type = Some("deep".to_owned());
        });
        let smart = w.deployment_with(defaults, "openai", |row| {
            row.lar1_type = Some("cloud-smart".to_owned());
        });
        let tuned = w.group(
            "lar1-tuned",
            routing(|r| {
                r.strategy = Strategy::Lar1;
                r.strategy_args = json!({
                    "confidence_threshold_low": 0.1,
                    "confidence_threshold_medium": 0.2,
                    "confidence_threshold_high": 0.3
                })
                .as_object()
                .cloned()
                .unwrap();
            }),
        );
        let local = w.deployment_with(tuned, "openai", |row| {
            row.lar1_type = Some("local".to_owned());
        });
        let tuned_deep = w.deployment_with(tuned, "openai", |row| {
            row.lar1_type = Some("deep".to_owned());
        });
        let fx = w.start("router_lar1_target").await;
        let chosen = |group, lar1: Option<Lar1Meta>| {
            let mut request = ask(group);
            request.lar1 = lar1;
            let fx = &fx;
            async move { fx.route(&request).await.unwrap().deployment.id }
        };

        // Default thresholds 0.3 / 0.5 / 0.7.
        assert_eq!(chosen(defaults, confident(0.9)).await, deep);
        assert_eq!(chosen(defaults, confident(0.1)).await, smart);
        // The group's own thresholds: 0.25 is below its high mark, and a request without
        // metadata has the default confidence 0.5, above it.
        assert_eq!(chosen(tuned, confident(0.25)).await, local);
        assert_eq!(chosen(tuned, None).await, tuned_deep);
    })
    .await;
}
