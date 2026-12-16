//! The provider calls of the batch job endpoint on one deployment, the way the poller calls them:
//! a cancel reaches the deployment's batches port, and a deployment whose adapter has no such port
//! is refused before anything is sent. The ports are the typed stubs of the support library
//! (`StubJobs` answers a cancel as accepted, `StubRefusing` refuses every call), which imitate no
//! provider's wire.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use litellm_app::jobs::async_jobs::{JobEndpoint, JobTarget};
use litellm_app::jobs::batches::BatchesEndpoint;
use litellm_domain::ids::{DeploymentId, ModelGroupId, OrgId};
use litellm_domain::router::policy::{DeploymentParams, Endpoint};
use litellm_domain::router::{Timeouts, UpstreamErrorClass};
use litellm_domain::usage::Usage;
use litellm_ports::config::DeploymentRow;
use litellm_ports::provider::{
    BatchesProvider, CancelAck, FamilyPorts, FineTuningProvider, ProviderJobRef, ProviderPorts,
    ProviderRegistry, ResolvedCredentials, UpstreamError, VideoProvider,
};
use litellm_test_suite::stubs::{StubBound, StubJobs, StubRefusing};
use serde_json::{Value, json};
use ulid::Ulid;
use url::Url;

pub(super) const PROVIDER: &str = "openai";

pub(super) fn row() -> DeploymentRow {
    DeploymentRow {
        id: DeploymentId::new(Ulid::new()),
        model_group_id: ModelGroupId::new(Ulid::new()),
        owner_org: None,
        provider: PROVIDER.to_owned(),
        endpoint: Endpoint::Url {
            base_url: Url::parse("http://127.0.0.1:1/").unwrap(),
        },
        upstream_model: "m".to_owned(),
        protocol: None,
        weight: 1,
        region: None,
        tags: Vec::new(),
        params: DeploymentParams::default(),
        credential_id: None,
        enabled: true,
        version: 1,
        rpm: None,
        tpm: None,
        ptu_count: None,
        cost_per_ptu_per_hour: None,
        subscription_account: None,
        lar1_type: None,
    }
}

/// A registry whose one adapter holds a batches port that accepts cancels and fine-tuning and
/// video ports that refuse every call; with `ports` false, an adapter-less registry.
pub(super) fn registry(ports: bool) -> Arc<ProviderRegistry> {
    let entries: Vec<ProviderPorts> = ports
        .then(|| ProviderPorts {
            chat: None,
            messages: None,
            responses: None,
            completions: None,
            embeddings: None,
            count_tokens: None,
            models: None,
            families: FamilyPorts {
                batches: Some(Arc::new(StubJobs {
                    id: PROVIDER,
                    job: "batch-up-1",
                    polls: Mutex::new(VecDeque::new()),
                    usage: Usage::default(),
                }) as Arc<dyn BatchesProvider>),
                fine_tuning: Some(
                    Arc::new(StubRefusing { id: PROVIDER }) as Arc<dyn FineTuningProvider>
                ),
                video: Some(Arc::new(StubRefusing { id: PROVIDER }) as Arc<dyn VideoProvider>),
                ..FamilyPorts::default()
            },
            bound: Arc::new(StubBound { id: PROVIDER }),
        })
        .into_iter()
        .collect();
    Arc::new(ProviderRegistry::new(entries).unwrap())
}

pub(super) fn budget() -> Duration {
    Duration::from_secs(5)
}

/// The refusal of a call that was expected to fail.
pub(super) fn refused<T>(result: Result<T, UpstreamError>) -> UpstreamError {
    match result {
        Err(error) => error,
        Ok(_) => panic!("the call was answered"),
    }
}

pub(super) fn target<'a>(
    deployment: &'a DeploymentRow,
    credentials: &'a ResolvedCredentials,
    metadata: &'a Value,
) -> JobTarget<'a> {
    JobTarget {
        deployment,
        credentials,
        org: OrgId::new(Ulid::new()),
        metadata,
    }
}

#[tokio::test]
async fn a_batch_cancel_reaches_the_deployments_batches_port() {
    let endpoint = BatchesEndpoint::new(registry(true), Timeouts::default(), budget());
    let deployment = row();
    let credentials = ResolvedCredentials::None;
    let metadata = json!({});
    let ack = endpoint
        .cancel(
            &target(&deployment, &credentials, &metadata),
            &ProviderJobRef::new("batch-up-1"),
        )
        .await
        .unwrap();
    assert!(matches!(ack, CancelAck::Accepted));
}

#[tokio::test]
async fn a_batch_poll_or_cancel_without_a_batches_port_is_refused_unsent() {
    let endpoint = BatchesEndpoint::new(registry(false), Timeouts::default(), budget());
    let deployment = row();
    let credentials = ResolvedCredentials::None;
    let metadata = json!({});
    let target = target(&deployment, &credentials, &metadata);
    let job = ProviderJobRef::new("batch-up-1");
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
