//! Edges of gateway-executed batches: the input files the runner refuses before anything is
//! reserved (over the real ledger, PostgreSQL and Redis of the parent module's rig), what the
//! poller reads back from a run's metadata, and `ProviderOutput`, which stores the results as a
//! file through the files port of the deployment's provider. The files port is the typed
//! `RecordingFiles` stub, which keeps what it is sent and imitates no provider's wire.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use bytes::Bytes;
use futures_util::StreamExt;
use futures_util::future::BoxFuture;
use futures_util::stream::BoxStream;
use litellm_app::error::AppError;
use litellm_app::inference::CredentialResolver;
use litellm_app::jobs::async_jobs::{JobEndpoint, JobTarget};
use litellm_app::jobs::executed_batch::{
    BatchOutput, ExecutedBatchConfig, ExecutedBatchEndpoint, ProviderOutput,
};
use litellm_domain::ids::{DeploymentId, ModelGroupId, OrgId};
use litellm_domain::router::policy::{DeploymentParams, Endpoint};
use litellm_domain::router::{Timeouts, UpstreamErrorClass};
use litellm_ports::config::DeploymentRow;
use litellm_ports::provider::{
    Call, Capabilities, Created, DeleteOutcome, DeploymentView, FamilyPorts, FilesProvider,
    JobPoll, Provider, ProviderFuture, ProviderId, ProviderJobRef, ProviderPorts, ProviderRegistry,
    ProviderResourceRef, ResolvedCredentials, Upload, UpstreamError,
};
use litellm_protocol::files;
use litellm_test_suite::stubs::{StubBound, no_capabilities, refusal};
use serde_json::json;
use ulid::Ulid;
use url::Url;

use super::{LINE_MODEL, chat_line, config, file_of, plain};
use crate::support::bounded;

const PROVIDER: &str = "openai";
const STORED: &str = "file-stored-1";

fn locked<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// One file part the files port was sent, with the purpose of its upload.
#[derive(Debug, Clone, PartialEq, Eq)]
struct StoredPart {
    purpose: String,
    field: String,
    filename: Option<String>,
    content_type: Option<String>,
    body: Vec<u8>,
}

/// A files port that keeps every upload it is sent and answers it with `STORED`.
#[derive(Default)]
struct RecordingFiles {
    uploads: Mutex<Vec<StoredPart>>,
}

impl Provider for RecordingFiles {
    fn id(&self) -> ProviderId {
        ProviderId(PROVIDER.to_owned())
    }

    fn capabilities(&self, _: &DeploymentView<'_>) -> Capabilities {
        no_capabilities()
    }
}

impl FilesProvider for RecordingFiles {
    fn create_on<'a>(
        &'a self,
        call: Call<'a, Upload<files::CreateRequest>>,
    ) -> ProviderFuture<'a, Created<files::File>> {
        let purpose = call.request.fields.purpose.clone();
        let parts = call.request.files;
        Box::pin(async move {
            for mut part in parts {
                let mut body = Vec::new();
                while let Some(chunk) = part.body.next().await {
                    body.extend_from_slice(&chunk.map_err(|_| refusal())?);
                }
                locked(&self.uploads).push(StoredPart {
                    purpose: purpose.clone(),
                    field: part.field,
                    filename: part.filename,
                    content_type: part.content_type,
                    body,
                });
            }
            Ok(Created {
                reference: ProviderResourceRef::new(STORED),
                view: serde_json::from_value(json!({"id": STORED, "purpose": purpose})).unwrap(),
            })
        })
    }

    fn get_on<'a>(
        &'a self,
        _: &'a DeploymentView<'a>,
        _: &'a ResolvedCredentials,
        _: &'a ProviderResourceRef,
    ) -> ProviderFuture<'a, files::File> {
        Box::pin(std::future::ready(Err(refusal())))
    }

    fn delete_on<'a>(
        &'a self,
        _: &'a DeploymentView<'a>,
        _: &'a ResolvedCredentials,
        _: &'a ProviderResourceRef,
    ) -> ProviderFuture<'a, DeleteOutcome> {
        Box::pin(std::future::ready(Err(refusal())))
    }

    fn content_on<'a>(
        &'a self,
        _: &'a DeploymentView<'a>,
        _: &'a ResolvedCredentials,
        _: &'a ProviderResourceRef,
    ) -> ProviderFuture<'a, BoxStream<'static, Result<Bytes, UpstreamError>>> {
        Box::pin(std::future::ready(Err(refusal())))
    }
}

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

fn registry_with(files: Option<&Arc<RecordingFiles>>) -> Arc<ProviderRegistry> {
    let entries: Vec<ProviderPorts> = files
        .map(|files| ProviderPorts {
            chat: None,
            messages: None,
            responses: None,
            completions: None,
            embeddings: None,
            count_tokens: None,
            models: None,
            families: FamilyPorts {
                files: Some(Arc::clone(files) as Arc<dyn FilesProvider>),
                ..FamilyPorts::default()
            },
            bound: Arc::new(StubBound { id: PROVIDER }),
        })
        .into_iter()
        .collect();
    Arc::new(ProviderRegistry::new(entries).unwrap())
}

fn output_over(
    registry: Arc<ProviderRegistry>,
    credentials: Arc<dyn CredentialResolver>,
) -> ProviderOutput {
    ProviderOutput::new(
        registry,
        credentials,
        Timeouts::default(),
        Duration::from_secs(5),
    )
}

#[tokio::test]
async fn provider_output_stores_the_results_as_one_batch_file_on_the_deployment() {
    let files = Arc::new(RecordingFiles::default());
    let output = output_over(registry_with(Some(&files)), Arc::new(NoCredentials));
    let deployment = row();
    assert!(
        output.serves(&deployment),
        "the provider holds a files port"
    );
    let results = b"{\"custom_id\":\"a\"}\n".to_vec();
    let stored = output
        .put(
            &deployment,
            "batch_output.jsonl",
            Bytes::from(results.clone()),
        )
        .await
        .unwrap();
    assert_eq!(stored.expose(), STORED, "the provider's id of the file");
    assert_eq!(
        *locked(&files.uploads),
        vec![StoredPart {
            purpose: "batch".to_owned(),
            field: "file".to_owned(),
            filename: Some("batch_output.jsonl".to_owned()),
            content_type: Some("application/jsonl".to_owned()),
            body: results,
        }]
    );
}

#[tokio::test]
async fn provider_output_without_a_files_port_serves_nothing_and_refuses_unsent() {
    let output = output_over(registry_with(None), Arc::new(NoCredentials));
    let deployment = row();
    assert!(!output.serves(&deployment));
    let refused = output
        .put(
            &deployment,
            "batch_output.jsonl",
            Bytes::from_static(b"x\n"),
        )
        .await
        .unwrap_err();
    assert!(
        matches!(refused.class, UpstreamErrorClass::BadRequest),
        "{refused:?}"
    );
    assert!(!refused.sent, "nothing was sent");
    assert_eq!(refused.status, None);
}

#[tokio::test]
async fn provider_output_whose_credentials_cannot_be_read_refuses_before_the_upload() {
    let files = Arc::new(RecordingFiles::default());
    let output = output_over(registry_with(Some(&files)), Arc::new(RefusedCredentials));
    let deployment = row();
    let refused = output
        .put(
            &deployment,
            "batch_errors.jsonl",
            Bytes::from_static(b"x\n"),
        )
        .await
        .unwrap_err();
    assert!(
        matches!(refused.class, UpstreamErrorClass::Auth),
        "{refused:?}"
    );
    assert!(!refused.sent);
    assert!(locked(&files.uploads).is_empty(), "nothing was uploaded");
}

#[tokio::test]
async fn a_run_that_has_not_ended_polls_as_in_progress_with_the_counts_it_recorded() {
    let deployment = row();
    let credentials = ResolvedCredentials::None;
    let endpoint = ExecutedBatchEndpoint;
    let job = ProviderJobRef::new("gateway");
    let running = json!({"gateway_run": {"total": 3, "completed": 1, "failed": 1}});
    let unrecorded = json!({});
    for (metadata, counts) in [(&running, (3, 1, 1)), (&unrecorded, (0, 0, 0))] {
        let target = JobTarget {
            deployment: &deployment,
            credentials: &credentials,
            org: OrgId::new(Ulid::new()),
            metadata,
        };
        assert!(
            format!("{target:?}").starts_with("JobTarget"),
            "the target prints without its credentials"
        );
        let polled = endpoint.poll(&target, &job).await.unwrap();
        let JobPoll::Running(batch) = polled else {
            panic!("a run without an end is still running: {metadata}");
        };
        assert_eq!(batch.status, "in_progress", "{metadata}");
        let recorded = batch.request_counts.unwrap();
        assert_eq!(
            (recorded.total, recorded.completed, recorded.failed),
            counts,
            "{metadata}"
        );
    }
}

#[tokio::test]
async fn an_input_file_over_the_byte_limit_is_refused_before_anything_is_reserved() {
    bounded(async {
        let cfg = ExecutedBatchConfig {
            max_input_bytes: 64,
            ..config(1000, 1)
        };
        let e = plain("exec_edges_input_bytes", cfg).await;
        let owner = e.w.owner().await;
        let (made, request) = e.submit(&owner, &[chat_line("big", LINE_MODEL)]).await;
        let refused = made.unwrap_err();
        assert!(
            matches!(refused, AppError::InvalidRequest { ref reason }
                if reason == "the input file is too large for the gateway to run"),
            "{refused:?}"
        );
        assert!(e.ops(request).await.is_empty());
        assert_eq!(e.jobs_of_kind().await, 0);
        e.w.close().await;
    })
    .await;
}

#[tokio::test]
async fn an_input_line_over_the_byte_limit_is_refused_before_anything_is_reserved() {
    bounded(async {
        let cfg = ExecutedBatchConfig {
            max_line_bytes: 50,
            ..config(1000, 1)
        };
        let e = plain("exec_edges_line_bytes", cfg).await;
        let owner = e.w.owner().await;
        let (made, request) = e.submit(&owner, &[chat_line("long", LINE_MODEL)]).await;
        let refused = made.unwrap_err();
        assert!(
            matches!(refused, AppError::InvalidRequest { ref reason }
                if reason == "a line of the input file is too long"),
            "{refused:?}"
        );
        assert!(e.ops(request).await.is_empty());
        assert_eq!(e.jobs_of_kind().await, 0);
        e.w.close().await;
    })
    .await;
}

#[tokio::test]
async fn an_empty_input_file_or_a_line_for_another_endpoint_is_refused() {
    bounded(async {
        let e = plain("exec_edges_empty_or_other_endpoint", config(1000, 1)).await;
        let owner = e.w.owner().await;
        let (made, _) = e.submit(&owner, &[]).await;
        let refused = made.unwrap_err();
        assert!(
            matches!(refused, AppError::InvalidRequest { ref reason }
                if reason == "the batch file has no requests"),
            "{refused:?}"
        );
        let file = e
            .file(&owner, file_of(&[chat_line("chat", LINE_MODEL)]))
            .await;
        let (made, request) = e.submit_file(&owner, &file, "/v1/embeddings").await;
        let refused = made.unwrap_err();
        assert!(
            matches!(refused, AppError::InvalidRequest { ref reason }
                if reason == "line 1: the request is for another endpoint than the batch"),
            "{refused:?}"
        );
        assert!(e.ops(request).await.is_empty());
        assert_eq!(e.jobs_of_kind().await, 0);
        e.w.close().await;
    })
    .await;
}
