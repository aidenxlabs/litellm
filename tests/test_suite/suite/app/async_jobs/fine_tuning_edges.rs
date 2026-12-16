//! The provider calls of the fine-tuning job endpoint on one deployment, the way the poller calls
//! them, over the typed stubs of the support library (see `batches_edges`).

use litellm_app::jobs::async_jobs::JobEndpoint;
use litellm_app::jobs::fine_tuning::FineTuningEndpoint;
use litellm_domain::router::{Timeouts, UpstreamErrorClass};
use litellm_ports::provider::{ProviderJobRef, ResolvedCredentials};
use serde_json::json;

use super::batches_edges::{budget, refused, registry, row, target};

#[tokio::test]
async fn a_fine_tuning_cancel_reaches_the_deployments_port_and_carries_its_refusal() {
    let endpoint = FineTuningEndpoint::new(registry(true), Timeouts::default(), budget());
    let deployment = row();
    let credentials = ResolvedCredentials::None;
    let metadata = json!({});
    let error = refused(
        endpoint
            .cancel(
                &target(&deployment, &credentials, &metadata),
                &ProviderJobRef::new("ftjob-up-1"),
            )
            .await,
    );
    assert!(
        matches!(error.class, UpstreamErrorClass::Connection),
        "the port's own refusal comes back: {error:?}"
    );
}

#[tokio::test]
async fn a_fine_tuning_poll_or_cancel_without_the_port_is_refused_unsent() {
    let endpoint = FineTuningEndpoint::new(registry(false), Timeouts::default(), budget());
    let deployment = row();
    let credentials = ResolvedCredentials::None;
    let metadata = json!({});
    let target = target(&deployment, &credentials, &metadata);
    let job = ProviderJobRef::new("ftjob-up-1");
    for (label, error) in [
        ("poll", refused(endpoint.poll(&target, &job).await)),
        ("cancel", refused(endpoint.cancel(&target, &job).await)),
    ] {
        assert!(
            matches!(error.class, UpstreamErrorClass::BadRequest),
            "{label}: {error:?}"
        );
        assert!(!error.sent, "{label}");
    }
}
