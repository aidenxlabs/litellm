#![deny(warnings)]
#![forbid(unsafe_code)]
//! `BedrockAdapter`: AWS Bedrock Runtime (design §7.3.8 #5, D23). Chat is the Converse API
//! (`/converse`, `/converse-stream`), messages is InvokeModel with an Anthropic body (`/invoke`,
//! `/invoke-with-response-stream`), token counting is `/count-tokens`, all under
//! `/model/{modelId}`. Requests are signed with SigV4 (service `bedrock`) through
//! `litellm-infra-cloud-auth`, or carry a Bedrock API key as a bearer token. The same transport
//! serves Amazon Polly speech and Amazon Textract OCR; an organization's endpoint must be an
//! official host of the service its adapter declares (`transport::Host`). The deployment's
//! `base_url` is the runtime endpoint; the signing region is the deployment parameter `region`,
//! else the one in the endpoint host, else the one in an ARN model id. Streams are AWS
//! event-stream frames, cut by the shared framer (frame length bounded, prelude and message CRC
//! checked), then limited again here to [`event_stream::MAX_EVENT_PAYLOAD_BYTES`] per event.
//! Usage comes from the Converse `metadata` event and from Anthropic's `message_start` and
//! `message_delta` events; a stream that ends without it is an error, never an estimate.

mod agentcore;
mod batches;
mod bidi;
mod bound;
mod converse;
mod count_tokens;
mod decider;
mod embeddings;
pub mod event_stream;
mod files;
mod images;
mod invoke;
mod knowledge_base;
mod listing;
mod nova_sonic;
mod polly;
mod rerank;
mod responses;
mod s3;
mod s3_vectors;
mod sagemaker_chat;
pub mod sigv4;
mod textract;
mod transcription;
mod transport;

use std::collections::BTreeSet;
use std::sync::Arc;

use futures_util::future::BoxFuture;
use http::HeaderName;
use litellm_domain::credential::CredentialKind;
use litellm_domain::router::UpstreamErrorClass;
use litellm_domain::usage::UsageSource;
use litellm_infra_cloud_auth::aws::AwsAuth;
use litellm_infra_http::{HttpClients, UrlPolicy};
pub use litellm_infra_providers_core::adapter::BuildError;
use litellm_infra_providers_core::adapter::CompatAdapter;
use litellm_infra_providers_core::params::MESSAGES_NESTED_EXTRA;
use litellm_infra_providers_core::vector_search::{PARAM_VECTOR_STORE_ID, ports_of};
use litellm_ports::clock::{Clock, IdGen};
use litellm_ports::provider::Outcome;
use litellm_ports::provider::{
    AudioProvider, BatchesProvider, BetaPlacements, Call, CallResult, Capabilities, ChatProvider,
    CountTokensProvider, CredentialOffer, DeploymentField, DeploymentView, EmbeddingsProvider,
    FamilyPorts, FilesProvider, ImagesProvider, MessagesProvider, ModelListingProvider, Need,
    NoBetaPlacements, PARAM_PUBLISHER, ParamMatrix, PriceLookup, Protocol, ProtocolSet, Provider,
    ProviderId, ProviderOffer, ProviderPorts, ProviderRegion, RerankProvider, ResolvedCredentials,
    ResponsesProvider, UnaryResult, Upload, UpstreamError, VectorStoresProvider, signature_family,
    upstream_model_of,
};
use litellm_ports::session::RealtimeProvider;
use litellm_protocol::{audio, chat, messages};
use litellm_util::secret::SecretValue;

use crate::sigv4::SigV4Signer;
use crate::transport::{Host, missing_region};

pub use crate::agentcore::{AgentCoreAdapter, PROVIDER_ID as AGENTCORE_ID};
pub use crate::batches::PARAM_ROLE_ARN;
pub use crate::batches::control_url as control_url_of;
pub use crate::bidi::{BidiEvents, BidiTarget, BidiTransport, SdkBidiTransport};
pub use crate::decider::{
    DeciderAdapter, PARAM_RUNTIME_ARN, PARAM_SESSION_ID, PROVIDER_ID as DECIDER_ID,
};
pub use crate::polly::{PROVIDER_ID as POLLY_ID, PollyAdapter};
pub use crate::s3::PARAM_S3_BUCKET;
pub use crate::s3::object_url as s3_object_url;
pub use crate::s3_vectors::{PROVIDER_ID as S3_VECTORS_ID, S3VectorsAdapter};
pub use crate::sagemaker_chat::{
    CHAT_ID as SAGEMAKER_CHAT_ID, NOVA_ID as SAGEMAKER_NOVA_ID, PARAM_HF_MODEL_NAME,
    PARAM_INFERENCE_COMPONENT, SagemakerChatAdapter,
};
pub use crate::textract::{MODEL as TEXTRACT_MODEL, PROVIDER_ID as TEXTRACT_ID, TextractAdapter};
pub use crate::transport::{MAX_RESPONSE_BYTES, PARAM_REGION, SERVICE, agent_runtime_url};

pub const PROVIDER_ID: &str = "bedrock";
/// The public tokenizer that estimates the input of a model Bedrock cannot count (D33).
pub const TOKENIZER: &str = "cl100k_base";
/// Deployment parameter: the output cap used when a call carries none.
pub const PARAM_DEFAULT_MAX_TOKENS: &str = "default_max_tokens";
/// Deployment parameter: `anthropic_version` of InvokeModel bodies.
pub const PARAM_ANTHROPIC_VERSION: &str = "anthropic_version";
/// The `anthropic_version` an InvokeModel body carries unless the deployment names another.
pub const DEFAULT_ANTHROPIC_VERSION: &str = "bedrock-2023-05-31";
/// Statuses Bedrock documents as not billed (design §7.3.8): validation, access, not found and
/// throttling. 408 and 424 are excluded because the model may have run. User ruling 260
/// (2026-12-12): each is a rejection before execution on the pages read 2026-12-12:
/// https://docs.aws.amazon.com/bedrock/latest/APIReference/API_runtime_InvokeModel.html and
/// https://docs.aws.amazon.com/bedrock/latest/APIReference/API_runtime_Converse.html
/// "ValidationException The input fails to satisfy the constraints specified by Amazon Bedrock .
/// ... HTTP Status Code: 400"; "AccessDeniedException The request is denied because you do not
/// have sufficient permissions to perform the requested action. ... HTTP Status Code: 403";
/// "ResourceNotFoundException The specified resource ARN was not found. ... HTTP Status Code: 404";
/// "ThrottlingException Your request was denied due to exceeding the account quotas for Amazon
/// Bedrock . ... HTTP Status Code: 429". The AgentCore runtimes (`agentcore`, `decider`) share
/// the set: https://docs.aws.amazon.com/bedrock-agentcore/latest/APIReference/API_InvokeAgentRuntime.html
/// "ValidationException The exception that occurs when the input fails to satisfy the constraints
/// specified by the service. ... HTTP Status Code: 400"; "AccessDeniedException The exception that
/// occurs when you do not have sufficient permissions to perform an action. ... HTTP Status Code:
/// 403"; "ResourceNotFoundException The exception that occurs when the specified resource does not
/// exist. ... HTTP Status Code: 404"; "ThrottlingException The exception that occurs when the
/// request was denied due to request throttling. ... HTTP Status Code: 429". Polly and Textract
/// keep their own pages' sets, and a Responses deployment its spec's.
const PROVEN_ZERO: [u16; 4] = [400, 403, 404, 429];

/// What every adapter of one gateway shares.
#[derive(Clone)]
pub struct BedrockDeps {
    pub http: HttpClients,
    /// The URL policy of gateway-wide deployments (E-T5-1 7); an organization's deployment
    /// reaches public addresses only.
    pub global_policy: UrlPolicy,
    pub prices: Arc<dyn PriceLookup>,
    pub clock: Arc<dyn Clock>,
    pub ids: Arc<dyn IdGen>,
    /// `cost_bound.estimate_margin_permille` of the shared engine that serves Responses.
    pub estimate_margin_permille: u32,
}

#[derive(Clone)]
pub struct BedrockAdapter {
    pub(crate) deps: BedrockDeps,
    pub(crate) responses: Arc<CompatAdapter>,
    /// Places the `anthropic-beta` values of a Claude call (design §8.23.19); without a catalog
    /// no beta is sent.
    pub(crate) betas: Arc<dyn BetaPlacements>,
    pub(crate) sender: Arc<litellm_infra_providers_core::send::Sender>,
    /// Opens the bidirectional streams of Nova Sonic sessions.
    pub(crate) bidi: Arc<dyn BidiTransport>,
}

impl BedrockAdapter {
    pub fn new(deps: BedrockDeps) -> Result<BedrockAdapter, BuildError> {
        let responses = Arc::new(responses::build(&deps)?);
        let sender = Arc::new(crate::transport::sender(&deps));
        Ok(BedrockAdapter {
            deps,
            responses,
            betas: Arc::new(NoBetaPlacements),
            sender,
            bidi: Arc::new(SdkBidiTransport),
        })
    }

    /// This adapter placing the betas of Claude calls by `betas`.
    pub fn with_betas(mut self, betas: Arc<dyn BetaPlacements>) -> BedrockAdapter {
        self.betas = betas;
        self
    }

    /// This adapter opening Nova Sonic streams through `bidi` (a recorded upstream in tests).
    pub fn with_bidi(mut self, bidi: Arc<dyn BidiTransport>) -> BedrockAdapter {
        self.bidi = bidi;
        self
    }

    /// Every port the adapter serves natively: chat, messages (Claude on InvokeModel), token
    /// counting, embeddings of the embedding families and the family endpoints. Responses of a
    /// model that is not on the runtime's OpenAI endpoint and text completion calls reach it
    /// through the pipeline's bridges.
    pub fn ports(self) -> ProviderPorts {
        let adapter = Arc::new(self);
        ProviderPorts {
            chat: Some(Arc::clone(&adapter) as Arc<dyn ChatProvider>),
            messages: Some(Arc::clone(&adapter) as Arc<dyn MessagesProvider>),
            responses: Some(Arc::clone(&adapter) as Arc<dyn ResponsesProvider>),
            completions: None,
            embeddings: Some(Arc::clone(&adapter) as Arc<dyn EmbeddingsProvider>),
            count_tokens: Some(Arc::clone(&adapter) as Arc<dyn CountTokensProvider>),
            models: Some(Arc::clone(&adapter) as Arc<dyn ModelListingProvider>),
            families: FamilyPorts {
                images: Some(Arc::clone(&adapter) as Arc<dyn ImagesProvider>),
                files: Some(Arc::clone(&adapter) as Arc<dyn FilesProvider>),
                batches: Some(Arc::clone(&adapter) as Arc<dyn BatchesProvider>),
                rerank: Some(Arc::clone(&adapter) as Arc<dyn RerankProvider>),
                vector_stores: Some(Arc::clone(&adapter) as Arc<dyn VectorStoresProvider>),
                audio: Some(Arc::clone(&adapter) as Arc<dyn AudioProvider>),
                realtime: Some(Arc::clone(&adapter) as Arc<dyn RealtimeProvider>),
                ..FamilyPorts::default()
            },
            bound: adapter,
        }
    }

    /// The credentials of a Bedrock API key: a bearer token.
    pub fn credentials_for(&self, key: &SecretValue) -> Option<ResolvedCredentials> {
        Some(ResolvedCredentials::Header {
            name: HeaderName::from_static("authorization"),
            value: SecretValue::new(format!("Bearer {}", key.expose())),
        })
    }

    /// The credentials of an AWS identity: every request is signed with SigV4.
    pub fn sigv4_credentials(auth: Arc<AwsAuth>) -> ResolvedCredentials {
        ResolvedCredentials::AwsSigV4(Arc::new(SigV4Signer::new(auth)))
    }
}

/// The addresses of a service AWS runs in every region at the same host pattern.
pub(crate) fn regional(base_url: &str) -> Vec<ProviderRegion> {
    vec![ProviderRegion {
        id: "regional".to_owned(),
        name: "Regional".to_owned(),
        base_url: base_url.to_owned(),
    }]
}

/// A failure before anything was sent.
pub(crate) fn refused(class: UpstreamErrorClass) -> UpstreamError {
    UpstreamError {
        class,
        status: None,
        provider_code: None,
        retry_after: None,
        sent: false,
    }
}

pub(crate) fn sent_failure(class: UpstreamErrorClass) -> UpstreamError {
    UpstreamError {
        sent: true,
        ..refused(class)
    }
}

/// The upstream answered with bytes that are not the protocol's shape.
pub(crate) fn malformed() -> UpstreamError {
    sent_failure(UpstreamErrorClass::Server)
}

/// The upstream closed the connection cleanly before the event that ends a stream.
pub(crate) fn truncated() -> UpstreamError {
    sent_failure(UpstreamErrorClass::Connection)
}

/// A request the gateway cannot express to Bedrock; the tenant's `BadRequest`.
pub(crate) fn unexpressible(what: &'static str) -> UpstreamError {
    tracing::debug!(what, "bedrock_request_not_expressible");
    refused(UpstreamErrorClass::BadRequest)
}

/// Claude models, on Bedrock or behind an `anthropic` publisher parameter: the one derivation
/// the signature family uses.
pub(crate) fn is_claude(d: &DeploymentView<'_>) -> bool {
    signature_family(d) == "anthropic"
}

/// The output cap the deployment names for a call that carries none.
pub(crate) fn default_max_tokens(d: &DeploymentView<'_>) -> Option<u64> {
    d.provider_params
        .get(PARAM_DEFAULT_MAX_TOKENS)
        .and_then(|raw| raw.parse::<u64>().ok())
}

pub(crate) fn smaller(a: Option<u64>, b: Option<u64>) -> Option<u64> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

/// Refuses an unsupported parameter under the `reject` policy and returns, under `drop`, the
/// names to leave out.
pub(crate) fn check_params(
    supported: &[&str],
    present: &[String],
    d: &DeploymentView<'_>,
) -> Result<Vec<String>, UpstreamError> {
    let matrix = ParamMatrix {
        supported: supported.iter().map(|name| (*name).to_owned()).collect(),
    };
    let names: Vec<&str> = present.iter().map(String::as_str).collect();
    matrix
        .check(&names, d.row.params.unsupported_params)
        .map_err(|unsupported| {
            tracing::debug!(param = %unsupported.name, "bedrock_parameter_refused");
            refused(UpstreamErrorClass::BadRequest)
        })
}

/// Facts of one response that every chunk of it repeats.
pub(crate) struct Meta {
    pub(crate) id: String,
    pub(crate) created: u64,
    pub(crate) model: String,
}

impl Meta {
    pub(crate) fn new(deps: &BedrockDeps, model: &str) -> Meta {
        Meta {
            id: deps.ids.ulid().to_string().to_lowercase(),
            created: u64::try_from(deps.clock.now().as_second()).unwrap_or_default(),
            model: model.to_owned(),
        }
    }
}

/// The parameter names the Converse mapping forwards.
pub(crate) fn chat_supported(claude: bool) -> Vec<&'static str> {
    let mut names = vec![
        "temperature",
        "top_p",
        "max_tokens",
        "max_completion_tokens",
        "stop",
        "stream",
        "tools",
        "tool_choice",
    ];
    if claude {
        names.extend(["top_k", "thinking", "reasoning_effort"]);
    }
    names
}

/// The body fields of an InvokeModel Claude request Bedrock accepts.
pub(crate) const INVOKE_SUPPORTED: [&str; 12] = [
    "messages",
    "max_tokens",
    "system",
    "stop_sequences",
    "stream",
    "temperature",
    "top_k",
    "top_p",
    "tool_choice",
    "tools",
    "thinking",
    "output_config",
];

/// The endpoints beyond chat, messages and token counting a model serves: rerank for the Amazon and
/// Cohere rerank models, images for Titan Image Generator and Nova Canvas, Responses for the OpenAI
/// models of the runtime endpoint, embeddings for the Titan, Cohere, Nova and Marengo embedding
/// models. Any other model serves none of them.
pub fn family_protocols(model: &str) -> ProtocolSet {
    if rerank::serves(model) {
        ProtocolSet::EMPTY.with(Protocol::Rerank)
    } else if images::serves(model) {
        [Protocol::ImageGeneration, Protocol::ImageEdit]
            .into_iter()
            .collect()
    } else if responses::serves(model) {
        ProtocolSet::EMPTY.with(Protocol::Responses)
    } else if transcription::serves(model) {
        ProtocolSet::EMPTY.with(Protocol::Transcription)
    } else if embeddings::serves(model) {
        ProtocolSet::EMPTY.with(Protocol::Embeddings)
    } else {
        ProtocolSet::EMPTY
    }
}

/// The deployment serves the Responses API of the runtime endpoint: an OpenAI model of that
/// endpoint deployed with the `responses` protocol.
fn serves_responses(d: &DeploymentView<'_>) -> bool {
    family_protocols(&upstream_model_of(d.row, d.captured_model)).contains(Protocol::Responses)
        && d.row.protocol.as_deref() == Some("responses")
}

fn family_usage_source(protocol: Protocol, model: &str) -> UsageSource {
    match protocol {
        Protocol::Embeddings => embeddings::usage_source(model),
        Protocol::Rerank
        | Protocol::ImageGeneration
        | Protocol::ImageEdit
        | Protocol::Transcription => UsageSource::Estimated,
        _ => UsageSource::Upstream,
    }
}

/// The names of the fields a request sets, with its unknown ones.
pub(crate) fn set_names<'a>(
    fields: &[(&str, bool)],
    extra: impl Iterator<Item = &'a String>,
) -> Vec<String> {
    fields
        .iter()
        .filter(|(_, set)| *set)
        .map(|(name, _)| (*name).to_owned())
        .chain(extra.cloned())
        .collect()
}

impl Provider for BedrockAdapter {
    fn credentials(&self) -> Vec<CredentialOffer> {
        vec![
            CredentialOffer::of(CredentialKind::Aws),
            CredentialOffer::of(CredentialKind::ApiKey),
        ]
    }

    fn deployment_fields(&self) -> Vec<DeploymentField> {
        vec![
            DeploymentField::text(PARAM_REGION, Need::Conditional),
            DeploymentField::text(PARAM_S3_BUCKET, Need::Feature),
            DeploymentField::text(PARAM_ROLE_ARN, Need::Feature),
            DeploymentField::text(PARAM_VECTOR_STORE_ID, Need::Feature),
            DeploymentField::text(PARAM_PUBLISHER, Need::Optional),
        ]
    }

    fn missing_fields(
        &self,
        d: &DeploymentView<'_>,
        credential: Option<CredentialKind>,
    ) -> Vec<&'static str> {
        if credential == Some(CredentialKind::Aws) {
            missing_region(Host::BedrockRuntime, d)
        } else {
            Vec::new()
        }
    }

    fn credentials_for(
        &self,
        key: &litellm_util::secret::SecretValue,
    ) -> Option<litellm_ports::provider::ResolvedCredentials> {
        Self::credentials_for(self, key)
    }

    fn id(&self) -> ProviderId {
        ProviderId(PROVIDER_ID.to_owned())
    }

    fn offer(&self) -> ProviderOffer {
        ProviderOffer {
            display_name: "Amazon Bedrock".to_owned(),
            base_url: None,
        }
    }

    fn regions(&self) -> Vec<ProviderRegion> {
        regional("https://bedrock-runtime.{region}.amazonaws.com")
    }

    fn capabilities(&self, d: &DeploymentView<'_>) -> Capabilities {
        let claude = is_claude(d);
        let chat = if claude {
            ProtocolSet::EMPTY
                .with(Protocol::Chat)
                .with(Protocol::Messages)
        } else {
            ProtocolSet::EMPTY.with(Protocol::Chat)
        };
        let model = upstream_model_of(d.row, d.captured_model);
        let family = family_protocols(&model);
        let native = family.iter().fold(chat, ProtocolSet::with);
        let supported = if serves_responses(d) {
            self.responses.capabilities(d).params.supported
        } else {
            chat_supported(claude)
                .into_iter()
                .chain(INVOKE_SUPPORTED)
                .map(str::to_owned)
                .collect()
        };
        Capabilities {
            native,
            params: ParamMatrix { supported },
            usage_source: native
                .iter()
                .map(|protocol| (protocol, family_usage_source(protocol, &model)))
                .collect(),
            max_batch: embeddings::max_batch(&model),
            tokenizer: Some(TOKENIZER),
            count_tokens_native: claude,
            assistant_prefill: claude,
        }
    }

    /// Responses takes what its spec lists; embeddings the vendor keys of the model's family;
    /// Messages to a Claude model also takes the nested keys Anthropic documents, and an image
    /// edit its `mask_prompt` (user ruling 122).
    fn accepted_extra(&self, protocol: Protocol, d: &DeploymentView<'_>) -> BTreeSet<String> {
        if protocol == Protocol::Responses {
            return self.responses.accepted_extra(protocol, d);
        }
        if protocol == Protocol::Embeddings {
            return embeddings::accepted_extra(&upstream_model_of(d.row, d.captured_model));
        }
        let mut accepted = self.capabilities(d).params.supported;
        match protocol {
            Protocol::Messages => {
                accepted.extend(MESSAGES_NESTED_EXTRA.iter().map(|name| (*name).to_owned()));
            }
            Protocol::ImageEdit => {
                accepted.insert(images::MASK_PROMPT.to_owned());
            }
            _ => {}
        }
        accepted
    }

    /// A Responses deployment settles by its spec's statuses (`specs/bedrock_responses.toml`), any
    /// other by the runtime's.
    fn proven_zero_statuses(&self, d: &DeploymentView<'_>) -> BTreeSet<u16> {
        if serves_responses(d) {
            return self.responses.proven_zero_statuses(d);
        }
        PROVEN_ZERO.into_iter().collect()
    }
}

impl ChatProvider for BedrockAdapter {
    fn chat<'a>(
        &'a self,
        call: Call<'a, chat::Request>,
    ) -> CallResult<'a, chat::Response, chat::Chunk> {
        Box::pin(self.chat_call(call))
    }
}

impl MessagesProvider for BedrockAdapter {
    fn messages<'a>(
        &'a self,
        call: Call<'a, messages::Request>,
    ) -> CallResult<'a, messages::Response, messages::StreamEvent> {
        Box::pin(self.messages_call(call))
    }
}

impl AudioProvider for BedrockAdapter {
    fn transcribe<'a>(
        &'a self,
        call: Call<'a, Upload<audio::TranscriptionRequest>>,
    ) -> CallResult<'a, audio::TranscriptionResponse, audio::TranscriptEvent> {
        Box::pin(async move {
            let (response, usage) = self.transcribe_call(call).await?;
            Ok(Outcome::Complete(response, usage))
        })
    }

    fn translate<'a>(
        &'a self,
        _: Call<'a, Upload<audio::TranslationRequest>>,
    ) -> UnaryResult<'a, audio::TranscriptionResponse> {
        Box::pin(std::future::ready(Err(refused(
            UpstreamErrorClass::BadRequest,
        ))))
    }

    fn speech<'a>(
        &'a self,
        _: Call<'a, audio::SpeechRequest>,
    ) -> CallResult<'a, bytes::Bytes, bytes::Bytes> {
        Box::pin(std::future::ready(Err(refused(
            UpstreamErrorClass::BadRequest,
        ))))
    }
}

impl CountTokensProvider for BedrockAdapter {
    fn count_tokens<'a>(
        &'a self,
        call: Call<'a, messages::CountTokensRequest>,
    ) -> BoxFuture<'a, Result<messages::CountTokensResponse, UpstreamError>> {
        Box::pin(self.count_call(call))
    }
}

pub fn all(
    deps: BedrockDeps,
    betas: Arc<dyn BetaPlacements>,
) -> Result<Vec<ProviderPorts>, BuildError> {
    Ok(vec![
        BedrockAdapter::new(deps.clone())?.with_betas(betas).ports(),
        PollyAdapter::new(deps.clone())?.ports(),
        DeciderAdapter::new(deps.clone())?.ports(),
        AgentCoreAdapter::new(deps.clone())?.ports(),
        TextractAdapter::new(deps.clone())?.ports(),
        SagemakerChatAdapter::chat(deps.clone())?.ports(),
        ports_of(S3VectorsAdapter::new(&deps)),
        SagemakerChatAdapter::nova(deps)?.ports(),
    ])
}
