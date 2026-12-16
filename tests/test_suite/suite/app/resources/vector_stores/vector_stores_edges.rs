//! The provider calls of the vector store kinds, called on one deployment the way the resource
//! service calls them, over the parent module's typed port stub `StubStores` (which imitates no
//! provider's bytes): reads by the upstream ids, the refusals before anything is sent, and a
//! deployment whose adapter or credentials cannot be had.

use std::sync::Arc;

use litellm_app::inference::CredentialResolver;
use litellm_app::resources::vector_stores::{
    VectorStoreFilesEndpoint, VectorStoreUpstream, VectorStoresEndpoint,
};
use litellm_app::resources::{BindingTarget, ResourceEndpoint};
use litellm_domain::ids::{DeploymentId, ModelGroupId, OrgId};
use litellm_domain::router::policy::{DeploymentParams, Endpoint};
use litellm_domain::router::{Timeouts, UpstreamErrorClass};
use litellm_ports::config::DeploymentRow;
use litellm_ports::provider::{ProviderPorts, ProviderRegistry, ProviderResourceRef};
use ulid::Ulid;
use url::Url;

use super::{Gate, NoCredentials, PROVIDER, StubStores, create_req, locked};

fn row() -> DeploymentRow {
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

fn upstream_over(
    stub: Option<&Arc<StubStores>>,
    credentials: Arc<dyn CredentialResolver>,
) -> Arc<VectorStoreUpstream> {
    let entries: Vec<ProviderPorts> = stub.map(StubStores::ports).into_iter().collect();
    Arc::new(VectorStoreUpstream::new(
        Arc::new(ProviderRegistry::new(entries).unwrap()),
        credentials,
        Timeouts::default(),
    ))
}

#[tokio::test]
async fn a_store_and_its_file_are_read_on_their_deployment_by_their_upstream_ids() {
    let stub = Arc::new(StubStores::default());
    let upstream = upstream_over(Some(&stub), Arc::new(NoCredentials));
    let deployment = row();
    let target = BindingTarget {
        deployment: &deployment,
        org: OrgId::new(Ulid::new()),
    };
    let stores = VectorStoresEndpoint::new(Arc::clone(&upstream));
    let store = stores
        .get_on(&target, &ProviderResourceRef::new("pvs-7"))
        .await
        .unwrap();
    assert_eq!(store.id, "pvs-7");
    let files = VectorStoreFilesEndpoint::new(upstream);
    let binding = ProviderResourceRef::new(r#"{"store":"pvs-7","file":"pvf-9"}"#);
    let file = files.get_on(&target, &binding).await.unwrap();
    assert_eq!(file.id, "pvf-9");
    assert_eq!(file.vector_store_id.as_deref(), Some("pvs-7"));
    assert_eq!(stub.calls(), 2, "one provider read each");
}

#[tokio::test]
async fn a_store_creation_with_client_file_ids_or_an_unreadable_file_binding_is_refused_unsent() {
    let stub = Arc::new(StubStores::default());
    let upstream = upstream_over(Some(&stub), Arc::new(NoCredentials));
    let deployment = row();
    let target = BindingTarget {
        deployment: &deployment,
        org: OrgId::new(Ulid::new()),
    };
    let stores = VectorStoresEndpoint::new(Arc::clone(&upstream));
    let refused = stores
        .create_on(&target, &create_req("docs", &["file-client-id"]))
        .await
        .unwrap_err();
    assert!(
        matches!(refused.class, UpstreamErrorClass::BadRequest),
        "{refused:?}"
    );
    assert!(!refused.sent);
    let files = VectorStoreFilesEndpoint::new(upstream);
    let unreadable = files
        .get_on(&target, &ProviderResourceRef::new("not-a-binding"))
        .await
        .unwrap_err();
    assert!(
        matches!(unreadable.class, UpstreamErrorClass::Server),
        "{unreadable:?}"
    );
    assert!(!unreadable.sent);
    assert_eq!(stub.calls(), 0, "nothing reached the provider");
    assert!(locked(&stub.created).is_empty());
}

#[tokio::test]
async fn a_deployment_without_the_port_or_a_readable_credential_is_unavailable_unsent() {
    let stub = Arc::new(StubStores::default());
    let deployment = row();
    let target = BindingTarget {
        deployment: &deployment,
        org: OrgId::new(Ulid::new()),
    };
    let gate = Gate::default();
    locked(&gate.denied).insert(deployment.id);
    for (label, upstream) in [
        (
            "no vector store port",
            upstream_over(None, Arc::new(NoCredentials)),
        ),
        (
            "no readable credential",
            upstream_over(Some(&stub), Arc::new(gate)),
        ),
    ] {
        let stores = VectorStoresEndpoint::new(upstream);
        let failed = stores
            .get_on(&target, &ProviderResourceRef::new("pvs-1"))
            .await
            .unwrap_err();
        assert!(
            matches!(failed.class, UpstreamErrorClass::Server),
            "{label}: {failed:?}"
        );
        assert!(!failed.sent, "{label}");
        assert_eq!(failed.status, None, "{label}");
    }
    assert_eq!(stub.calls(), 0, "nothing reached the provider");
}
