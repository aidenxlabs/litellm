//! The provider calls of the files kind on one deployment, the way the resource service calls
//! them: a read by the upstream id, the update the kind does not have, and a deployment whose
//! adapter or credentials cannot be had. The files port is the typed `StubFiles` of the support
//! library, which answers the file the case gives and imitates no provider's wire.

use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;

use futures_util::future::BoxFuture;
use litellm_app::error::AppError;
use litellm_app::inference::CredentialResolver;
use litellm_app::resources::files::FilesEndpoint;
use litellm_app::resources::{BindingTarget, ResourceEndpoint};
use litellm_domain::ids::{DeploymentId, ModelGroupId, OrgId};
use litellm_domain::router::policy::{DeploymentParams, Endpoint};
use litellm_domain::router::{Timeouts, UpstreamErrorClass};
use litellm_ports::config::DeploymentRow;
use litellm_ports::provider::{
    Created, DeleteOutcome, FamilyPorts, FilesProvider, ProviderPorts, ProviderRegistry,
    ProviderResourceRef, ResolvedCredentials, UpstreamError,
};
use litellm_protocol::files;
use litellm_test_suite::stubs::{StubBound, StubFiles};
use serde_json::json;
use ulid::Ulid;
use url::Url;

const PROVIDER: &str = "openai";
const UPSTREAM_ID: &str = "file-up-7";

struct NoCredentials;

impl CredentialResolver for NoCredentials {
    fn resolve<'a>(
        &'a self,
        _: &'a DeploymentRow,
        _: Option<&'a litellm_util::secret::SecretValue>,
    ) -> BoxFuture<'a, Result<ResolvedCredentials, AppError>> {
        Box::pin(std::future::ready(Ok(ResolvedCredentials::None)))
    }
}

/// A credential store that cannot be read.
struct RefusedCredentials;

impl CredentialResolver for RefusedCredentials {
    fn resolve<'a>(
        &'a self,
        _: &'a DeploymentRow,
        _: Option<&'a litellm_util::secret::SecretValue>,
    ) -> BoxFuture<'a, Result<ResolvedCredentials, AppError>> {
        Box::pin(std::future::ready(Err(AppError::Internal(
            "the credential store is unreachable",
        ))))
    }
}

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

fn stored_file() -> files::File {
    serde_json::from_value(json!({"id": UPSTREAM_ID, "purpose": "assistants"})).unwrap()
}

fn endpoint_over(with_port: bool, credentials: Arc<dyn CredentialResolver>) -> FilesEndpoint {
    let entries: Vec<ProviderPorts> = with_port
        .then(|| ProviderPorts {
            chat: None,
            messages: None,
            responses: None,
            completions: None,
            embeddings: None,
            count_tokens: None,
            models: None,
            families: FamilyPorts {
                files: Some(Arc::new(StubFiles {
                    id: PROVIDER,
                    reference: UPSTREAM_ID,
                    file: stored_file(),
                    content: Vec::new(),
                    delete: DeleteOutcome::Deleted,
                }) as Arc<dyn FilesProvider>),
                ..FamilyPorts::default()
            },
            bound: Arc::new(StubBound { id: PROVIDER }),
        })
        .into_iter()
        .collect();
    FilesEndpoint::new(
        Arc::new(ProviderRegistry::new(entries).unwrap()),
        credentials,
        Timeouts::default(),
        Duration::from_secs(5),
    )
}

#[tokio::test]
async fn a_file_is_read_on_its_deployment_by_its_upstream_id() {
    let endpoint = endpoint_over(true, Arc::new(NoCredentials));
    let deployment = row();
    let target = BindingTarget {
        deployment: &deployment,
        org: OrgId::new(Ulid::new()),
    };
    let read = endpoint
        .get_on(&target, &ProviderResourceRef::new(UPSTREAM_ID))
        .await
        .unwrap();
    assert_eq!(read.id, UPSTREAM_ID);
}

#[tokio::test]
async fn a_file_has_no_update_and_the_refusal_is_never_sent() {
    let endpoint = endpoint_over(true, Arc::new(NoCredentials));
    let deployment = row();
    let target = BindingTarget {
        deployment: &deployment,
        org: OrgId::new(Ulid::new()),
    };
    let refused = endpoint
        .update_on(&target, &ProviderResourceRef::new(UPSTREAM_ID), &())
        .await
        .unwrap_err();
    assert!(
        matches!(refused.class, UpstreamErrorClass::BadRequest),
        "{refused:?}"
    );
    assert!(!refused.sent);
    assert_eq!(refused.status, None);
}

/// A kind that is only read: it leaves `delete_on` to the trait's default.
struct ReadOnlyKind;

impl ResourceEndpoint for ReadOnlyKind {
    type Create = Infallible;
    type Update = Infallible;
    type View = ();
    const KIND: &'static str = "read_only";
    const PREFIX: &'static str = "readonly";

    fn create_on<'a>(
        &'a self,
        _: &'a BindingTarget<'a>,
        req: &'a Infallible,
    ) -> BoxFuture<'a, Result<Created<()>, UpstreamError>> {
        match *req {}
    }

    fn get_on<'a>(
        &'a self,
        _: &'a BindingTarget<'a>,
        _: &'a ProviderResourceRef,
    ) -> BoxFuture<'a, Result<(), UpstreamError>> {
        Box::pin(std::future::ready(Ok(())))
    }

    fn update_on<'a>(
        &'a self,
        _: &'a BindingTarget<'a>,
        _: &'a ProviderResourceRef,
        req: &'a Infallible,
    ) -> BoxFuture<'a, Result<(), UpstreamError>> {
        match *req {}
    }
}

#[tokio::test]
async fn a_kind_without_a_delete_refuses_it_like_the_update_files_do_not_have() {
    let deployment = row();
    let target = BindingTarget {
        deployment: &deployment,
        org: OrgId::new(Ulid::new()),
    };
    let reference = ProviderResourceRef::new(UPSTREAM_ID);
    let refused = ReadOnlyKind
        .delete_on(&target, &reference)
        .await
        .unwrap_err();
    let files_refusal = endpoint_over(true, Arc::new(NoCredentials))
        .update_on(&target, &reference, &())
        .await
        .unwrap_err();
    assert_eq!(refused, files_refusal);
    assert_eq!(refused.class, UpstreamErrorClass::BadRequest);
    assert!(!refused.sent);
    ReadOnlyKind.get_on(&target, &reference).await.unwrap();
}

#[tokio::test]
async fn a_read_without_a_files_port_or_a_readable_credential_is_refused_unsent() {
    let deployment = row();
    let target = BindingTarget {
        deployment: &deployment,
        org: OrgId::new(Ulid::new()),
    };
    let cases: [(&str, FilesEndpoint, UpstreamErrorClass); 2] = [
        (
            "no files port",
            endpoint_over(false, Arc::new(NoCredentials)),
            UpstreamErrorClass::BadRequest,
        ),
        (
            "no readable credential",
            endpoint_over(true, Arc::new(RefusedCredentials)),
            UpstreamErrorClass::Auth,
        ),
    ];
    for (label, endpoint, class) in cases {
        let refused = endpoint
            .get_on(&target, &ProviderResourceRef::new(UPSTREAM_ID))
            .await
            .unwrap_err();
        assert_eq!(
            std::mem::discriminant(&refused.class),
            std::mem::discriminant(&class),
            "{label}: {refused:?}"
        );
        assert!(!refused.sent, "{label}");
    }
}
