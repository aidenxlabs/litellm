//! The OpenAI and Azure OpenAI adapters: the compat adapter of the provider's spec (request
//! matrix, wire parsing, usage normalization, cost bound) behind the provider's addressing and its
//! credential forms. The `service_tier` the upstream billed under is read by the compat adapter's
//! usage normalization, the one path (an unknown tier settles estimated at Priority, plan P5 Task 3).

use std::collections::BTreeSet;
use std::sync::Arc;

use futures_util::future::BoxFuture;
use litellm_domain::cost::bound::{Unboundable, UpperBound};
use litellm_domain::cost::version::PriceVersion;
use litellm_domain::credential::CredentialKind;
use litellm_domain::usage::Usage;
pub use litellm_infra_providers_core::adapter::BuildError;
use litellm_infra_providers_core::adapter::{CompatAdapter, CompatDeps, build_builtin};
use litellm_infra_providers_core::quirks::QuirkRegistry;
use litellm_ports::provider::{
    Call, CallResult, Capabilities, ChatProvider, CompletionProvider, CostBoundProvider,
    CredentialOffer, DeploymentField, DeploymentView, EmbeddingsProvider, FamilyPorts,
    FrozenRequest, ListedModel, ModelListingProvider, Need, Protocol, Provider, ProviderId,
    ProviderOffer, ProviderPorts, ProviderRegion, ResolvedCredentials, ResponsesProvider,
    Retirement, UpstreamError, upstream_model_of,
};
use litellm_protocol::{chat, completions, embeddings, responses};
use litellm_util::secret::SecretValue;
use url::Url;

use crate::azure::{self, Target};

pub const TOKENIZERS: [&str; 2] = ["o200k_base", "cl100k_base"];
const OPENAI_SPEC: &str = include_str!("../specs/openai.toml");
const AZURE_SPEC: &str = include_str!("../specs/azure.toml");

/// How one provider addresses a call and formats credentials.
pub trait Scheme: Send + Sync + 'static {
    const SPEC: &'static str;
    /// Whether every customer calls the address of the spec; it is a placeholder where each one has
    /// a resource of its own.
    const SHARED_ADDRESS: bool;

    fn base_url(
        d: &DeploymentView<'_>,
        target: Target,
        credentials: &ResolvedCredentials,
        client_version: Option<&str>,
    ) -> Result<Url, UpstreamError>;

    /// [`Provider::credentials`].
    fn stored_credentials() -> Vec<CredentialOffer>;

    /// [`Provider::deployment_fields`].
    fn deployment_fields() -> Vec<DeploymentField>;

    /// The credentials the compat adapter sends in place of `credentials`, when they differ.
    fn credentials(credentials: &ResolvedCredentials) -> Option<ResolvedCredentials>;
}

pub struct OpenAi;

impl Scheme for OpenAi {
    const SPEC: &'static str = OPENAI_SPEC;
    const SHARED_ADDRESS: bool = true;

    fn base_url(
        d: &DeploymentView<'_>,
        _target: Target,
        _credentials: &ResolvedCredentials,
        _client_version: Option<&str>,
    ) -> Result<Url, UpstreamError> {
        Ok(d.base_url.clone())
    }

    fn stored_credentials() -> Vec<CredentialOffer> {
        vec![
            CredentialOffer::of(CredentialKind::ApiKey),
            CredentialOffer::of(CredentialKind::WorkloadIdentity)
                .with_choices(&[("provider", &[crate::OPENAI_ID])]),
        ]
    }

    fn deployment_fields() -> Vec<DeploymentField> {
        Vec::new()
    }

    fn credentials(_credentials: &ResolvedCredentials) -> Option<ResolvedCredentials> {
        None
    }
}

pub struct Azure;

impl Scheme for Azure {
    const SPEC: &'static str = AZURE_SPEC;
    const SHARED_ADDRESS: bool = false;

    fn base_url(
        d: &DeploymentView<'_>,
        target: Target,
        credentials: &ResolvedCredentials,
        client_version: Option<&str>,
    ) -> Result<Url, UpstreamError> {
        azure::base_url(d, target, credentials, client_version)
    }

    fn stored_credentials() -> Vec<CredentialOffer> {
        vec![
            CredentialOffer::of(CredentialKind::AzureApiKey),
            CredentialOffer::of(CredentialKind::AzureClientSecret),
        ]
    }

    fn deployment_fields() -> Vec<DeploymentField> {
        vec![
            DeploymentField::text(azure::VERSION_KEY, Need::Optional),
            DeploymentField::text(azure::RESPONSES_VERSION_KEY, Need::Optional),
        ]
    }

    fn credentials(credentials: &ResolvedCredentials) -> Option<ResolvedCredentials> {
        match credentials {
            ResolvedCredentials::AzureAd(token) => Some(azure::bearer(token)),
            _ => None,
        }
    }
}

pub type OpenAiAdapter = Adapter<OpenAi>;
pub type AzureOpenAiAdapter = Adapter<Azure>;

pub struct Adapter<S: Scheme> {
    inner: Arc<CompatAdapter>,
    scheme: std::marker::PhantomData<fn() -> S>,
}

impl<S: Scheme> Adapter<S> {
    pub fn new(
        deps: &CompatDeps,
        quirks: &'static QuirkRegistry,
    ) -> Result<Adapter<S>, BuildError> {
        Ok(Adapter {
            inner: Arc::new(build_builtin(S::SPEC, &TOKENIZERS, deps, quirks)?),
            scheme: std::marker::PhantomData,
        })
    }

    /// `key` as the provider's api-key credential.
    pub fn credentials_for(&self, key: &SecretValue) -> Option<ResolvedCredentials> {
        self.inner.credentials_for(None, key)
    }

    pub fn ports(self) -> ProviderPorts {
        let adapter = Arc::new(self);
        ProviderPorts {
            chat: Some(Arc::clone(&adapter) as Arc<dyn ChatProvider>),
            messages: None,
            responses: Some(Arc::clone(&adapter) as Arc<dyn ResponsesProvider>),
            completions: Some(Arc::clone(&adapter) as Arc<dyn CompletionProvider>),
            embeddings: Some(Arc::clone(&adapter) as Arc<dyn EmbeddingsProvider>),
            count_tokens: None,
            models: Some(Arc::clone(&adapter) as Arc<dyn ModelListingProvider>),
            families: FamilyPorts::default(),
            bound: adapter,
        }
    }
}

macro_rules! retarget {
    ($adapter:ident, $call:ident, $target:expr, $method:ident) => {{
        let Call {
            request,
            deployment,
            credentials,
            timeouts,
            request_budget,
            cancel,
            span,
            attempt_index,
            session_id,
            client_headers,
        } = $call;
        let base = S::base_url(
            deployment,
            $target,
            credentials,
            client_headers.api_version.as_deref(),
        )?;
        let view = DeploymentView {
            base_url: &base,
            client_base: false,
            ..*deployment
        };
        let mapped = S::credentials(credentials);
        $adapter
            .inner
            .$method(Call {
                request,
                deployment: &view,
                credentials: mapped.as_ref().unwrap_or(credentials),
                timeouts,
                request_budget,
                cancel,
                span,
                attempt_index,
                session_id,
                client_headers,
            })
            .await
    }};
}

/// The tokenizer that counts a model's input (matrix note O11); a model outside the mapping is
/// bounded by its context window instead.
pub fn tokenizer_for(model: &str) -> Option<&'static str> {
    const O200K: [&str; 8] = [
        "gpt-4o",
        "gpt-4.1",
        "gpt-4.5",
        "gpt-5",
        "chatgpt-4o",
        "o1",
        "o3",
        "o4",
    ];
    const CL100K: [&str; 3] = ["gpt-4", "gpt-3.5", "text-embedding-"];
    let starts = |prefixes: &[&str]| prefixes.iter().any(|prefix| model.starts_with(prefix));
    if starts(&O200K) {
        Some(TOKENIZERS[0])
    } else if starts(&CL100K) {
        Some(TOKENIZERS[1])
    } else {
        None
    }
}

impl<S: Scheme> Provider for Adapter<S> {
    fn credentials(&self) -> Vec<CredentialOffer> {
        S::stored_credentials()
    }

    fn deployment_fields(&self) -> Vec<DeploymentField> {
        S::deployment_fields()
    }

    fn credentials_for(
        &self,
        key: &litellm_util::secret::SecretValue,
    ) -> Option<litellm_ports::provider::ResolvedCredentials> {
        self.inner.credentials_for(None, key)
    }

    fn id(&self) -> ProviderId {
        self.inner.id()
    }

    fn offer(&self) -> ProviderOffer {
        let of_spec = self.inner.offer();
        ProviderOffer {
            base_url: of_spec.base_url.filter(|_| S::SHARED_ADDRESS),
            ..of_spec
        }
    }

    fn regions(&self) -> Vec<ProviderRegion> {
        self.inner.regions()
    }

    fn retirement(&self) -> Option<Retirement> {
        self.inner.retirement()
    }

    fn capabilities(&self, d: &DeploymentView<'_>) -> Capabilities {
        let inner = self.inner.capabilities(d);
        Capabilities {
            tokenizer: tokenizer_for(&upstream_model_of(d.row, d.captured_model)),
            // The assistants port is a family of its own, not a spec protocol: a streamed run is a
            // call this adapter serves natively.
            native: inner.native.with(Protocol::AssistantsRuns),
            ..inner
        }
    }

    fn proven_zero_statuses(&self, d: &DeploymentView<'_>) -> BTreeSet<u16> {
        self.inner.proven_zero_statuses(d)
    }
}

impl<S: Scheme> ChatProvider for Adapter<S> {
    fn chat<'a>(
        &'a self,
        call: Call<'a, chat::Request>,
    ) -> CallResult<'a, chat::Response, chat::Chunk> {
        Box::pin(async move { retarget!(self, call, Target::Deployment, chat) })
    }
}

impl<S: Scheme> CompletionProvider for Adapter<S> {
    fn complete<'a>(
        &'a self,
        call: Call<'a, completions::Request>,
    ) -> CallResult<'a, completions::Response, completions::Chunk> {
        Box::pin(async move { retarget!(self, call, Target::Deployment, complete) })
    }
}

impl<S: Scheme> ResponsesProvider for Adapter<S> {
    fn responses<'a>(
        &'a self,
        call: Call<'a, responses::Request>,
    ) -> CallResult<'a, responses::Response, responses::StreamEvent> {
        Box::pin(async move { retarget!(self, call, Target::Responses, responses) })
    }
}

impl<S: Scheme> EmbeddingsProvider for Adapter<S> {
    fn embed<'a>(
        &'a self,
        call: Call<'a, embeddings::Request>,
    ) -> BoxFuture<'a, Result<(embeddings::Response, Usage), UpstreamError>> {
        Box::pin(async move { retarget!(self, call, Target::Deployment, embed) })
    }
}

impl<S: Scheme> ModelListingProvider for Adapter<S> {
    fn list_models<'a>(
        &'a self,
        d: &'a DeploymentView<'a>,
        c: &'a ResolvedCredentials,
    ) -> BoxFuture<'a, Result<Vec<ListedModel>, UpstreamError>> {
        Box::pin(async move {
            let base = S::base_url(d, Target::Resource, c, None)?;
            let view = DeploymentView {
                base_url: &base,
                client_base: false,
                ..*d
            };
            let mapped = S::credentials(c);
            self.inner
                .list_models(&view, mapped.as_ref().unwrap_or(c))
                .await
        })
    }
}

impl<S: Scheme> CostBoundProvider for Adapter<S> {
    fn bound(
        &self,
        d: &DeploymentView<'_>,
        req: &FrozenRequest,
        price: &PriceVersion,
    ) -> Result<UpperBound, Unboundable> {
        self.inner.bound(d, req, price)
    }
}
