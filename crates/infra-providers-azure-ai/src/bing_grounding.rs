//! Grounding with Bing Search as a search provider ([协调方按推荐裁定 2026-12-08：ruling 220]), per
//! the Python reference `litellm/llms/azure/search/transformation.py` (baseline `a713ed6bab`): a
//! search is one Microsoft Foundry Responses call, `POST {project}/openai/v1/responses`, the project
//! being the tool's `api_base` (`https://<account>.services.ai.azure.com/api/projects/<project>`,
//! cut to `/api/projects/<name>` as [`agents::responses_base`] cuts it), with `{"model", "input",
//! "tools": [{"type": "bing_grounding", ...}]}`: the model is the tool's `model` parameter (a model
//! deployment of the project), the input the queries joined by spaces, and the tool the
//! `bing_grounding` search configuration of the tool's `connection_id` parameter, with
//! `max_results` as its `count`. The reference's `web_search` mode (no connection id) is not
//! served: a tool without a connection id is refused before anything is sent.
//!
//! The call is bounded by what it sends, beyond the reference's body: `max_output_tokens`
//! [`MAX_OUTPUT_TOKENS`], `max_tool_calls` 1 and no parallel tool calls. Each `url_citation` of
//! the answer becomes one result (the first per URL, in answer order, at most `max_results`) whose
//! snippet is the claim the citation backs: the text of the marker's line before the marker, its
//! last 300 characters, else the first 300 characters of the answer. An answer whose `status` is
//! `failed`, or `incomplete` without a citation, is a failure.
//!
//! Billing bills two meters: the queries at the tool's catalog price (`bing_grounding/search`,
//! `input_cost_per_query`) and the tokens the answer reports at the price of the model the tool
//! names, looked up as `azure/<model>` ([`SearchProvider::grounding_model`]). Both must be priced
//! at admission (ruling 118); a tool that names no model, or a model the catalog does not price, is
//! refused as `price_missing`. The bound is every model pass (the tool call and the answer after
//! it) reading the model's whole context window and writing the capped answer, and the request's
//! queries; a model without a context window is refused as `bound_required`. An answer without
//! usage is unreadable and settles at its reservation.
//!
//! A stored key rides the `api-key` header; the host's Azure AD token of scope
//! [`agents::AD_SCOPE`] (gateway-wide tools only) goes as a bearer to an Azure AI host over https
//! only (`ad_host_allowed`).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, OnceLock};

use bytes::Bytes;
use futures_util::future::BoxFuture;
use http::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE};
use http::{HeaderMap, HeaderName, HeaderValue, Method};
use litellm_domain::cost::apply::PricingContext;
use litellm_domain::cost::bound::{
    BOUND_REQUIRED, BilledUnits, PRICE_MISSING, Unboundable, UpperBound, require_prices,
};
use litellm_domain::cost::catalog::CatalogEntry;
use litellm_domain::cost::version::PriceVersion;
use litellm_domain::credential::CredentialKind;
use litellm_domain::money::Quantity;
use litellm_domain::router::UpstreamErrorClass;
use litellm_domain::usage::{ServiceUnit, Usage, UsageSource};
use litellm_infra_cloud_auth::CloudAuthError;
use litellm_infra_cloud_auth::azure::AzureAuth;
use litellm_infra_providers_core::adapter::{BuildError, CompatDeps};
use litellm_infra_providers_core::agent_chat::with_segments;
use litellm_infra_providers_core::azure_hosts::ad_host_allowed;
use litellm_infra_providers_core::error::ErrorRule;
use litellm_infra_providers_core::exchange::{malformed, refused, sent_failure};
use litellm_infra_providers_core::responses_search::{Envelope, WireUsage};
use litellm_infra_providers_core::send::Sender;
use litellm_infra_providers_core::transport::PodRoute;
use litellm_ports::config::DeploymentRow;
use litellm_ports::provider::{
    Call, Capabilities, CostBoundProvider, CredentialOffer, DeploymentView, FamilyPorts,
    FrozenRequest, ParamMatrix, ProtocolSet, Provider, ProviderId, ProviderOffer, ProviderPorts,
    ProviderRegion, ResolvedCredentials, TokenSourceError, UnaryResult, UpstreamError,
};
use litellm_ports::search::SearchProvider;
use litellm_protocol::{Extra, search};
use litellm_util::secret::SecretValue;
use serde_json::{Value, json};

use crate::agents;

pub const PROVIDER_ID: &str = "bing_grounding";
/// The tool parameter naming the model deployment of the project that runs the search.
pub const MODEL_PARAM: &str = "model";
/// The tool parameter naming the Grounding with Bing Search connection of the project.
pub const CONNECTION_PARAM: &str = "connection_id";
/// The provider whose catalog rows price the grounding model's tokens.
pub const MODEL_PROVIDER: &str = "azure";
/// The output tokens the answer may use; sent as `max_output_tokens`.
pub const MAX_OUTPUT_TOKENS: u64 = 4096;
/// The tool calls one search may make; sent as `max_tool_calls`.
const MAX_TOOL_CALLS: u64 = 1;
/// The longest snippet, in characters (the reference's `_SNIPPET_FALLBACK_LENGTH`).
pub const SNIPPET_CHARS: usize = 300;
const TOOL_PARAMS: [&str; 2] = [MODEL_PARAM, CONNECTION_PARAM];
const API_KEY_HEADER: &str = "api-key";
const JSON: &str = "application/json";
const MAX_RESPONSE_BYTES: usize = 16 * 1024 * 1024;
const NO_OWN_IDENTITY: &str =
    "an organization's bing grounding search tool has no azure identity of its own";
const FAILED: &str = "failed";
const INCOMPLETE: &str = "incomplete";

fn search_refused(what: &'static str) -> UpstreamError {
    tracing::debug!(what, "bing_grounding_search_refused");
    refused(UpstreamErrorClass::BadRequest)
}

/// The Responses body of `request` under the tool's `model` and `connection_id`. A field the
/// API cannot carry, a blank query and `max_results` 0 are the tenant's `BadRequest`; a tool
/// without its model or connection is the operator's, refused as a server fault. Nothing is sent.
pub fn request_body(
    request: &search::Request,
    params: &BTreeMap<String, String>,
) -> Result<Value, UpstreamError> {
    let other_field = request.max_tokens.is_some()
        || request.max_tokens_per_page.is_some()
        || request.country.is_some()
        || request.search_domain_filter.is_some()
        || request.search_recency_filter.is_some()
        || !request.extra.is_empty();
    if other_field {
        return Err(search_refused("bing_grounding_field_not_taken"));
    }
    let input = match &request.query {
        search::Query::One(query) => query.clone(),
        search::Query::Many(queries) => queries.join(" "),
    };
    let blank = match &request.query {
        search::Query::One(query) => query.trim().is_empty(),
        search::Query::Many(queries) => {
            queries.is_empty() || queries.iter().any(|query| query.trim().is_empty())
        }
    };
    if blank {
        return Err(search_refused("bing_grounding_blank_query"));
    }
    if request.max_results == Some(0) {
        return Err(search_refused("bing_grounding_zero_results"));
    }
    let named = |name: &str| {
        params
            .get(name)
            .map(|value| value.trim())
            .filter(|value| !value.is_empty())
    };
    let (Some(model), Some(connection)) = (named(MODEL_PARAM), named(CONNECTION_PARAM)) else {
        tracing::error!("bing_grounding_tool_names_no_model_or_connection");
        return Err(refused(UpstreamErrorClass::Server));
    };
    let mut configuration = json!({"project_connection_id": connection});
    if let (Some(count), Value::Object(fields)) = (request.max_results, &mut configuration) {
        fields.insert("count".to_owned(), json!(count));
    }
    Ok(json!({
        "model": model,
        "input": input,
        "tools": [{
            "type": "bing_grounding",
            "bing_grounding": {"search_configurations": [configuration]},
        }],
        "max_output_tokens": MAX_OUTPUT_TOKENS,
        "max_tool_calls": MAX_TOOL_CALLS,
        "parallel_tool_calls": false,
    }))
}

/// The claim a citation backs (the reference's `_snippet`): the text of the marker's line before
/// the marker, its last [`SNIPPET_CHARS`] characters, else the first ones of `text`. Indexes are
/// characters; one outside the text points at its end.
pub fn snippet(text: &str, start_index: Option<i64>) -> String {
    let chars: Vec<char> = text.chars().collect();
    let marker = start_index
        .and_then(|start| usize::try_from(start).ok())
        .filter(|start| *start <= chars.len())
        .unwrap_or(chars.len());
    let before: String = chars.iter().take(marker).collect();
    let claim: Vec<char> = before
        .rsplit('\n')
        .next()
        .unwrap_or_default()
        .trim()
        .chars()
        .collect();
    if claim.is_empty() {
        return chars.iter().take(SNIPPET_CHARS).collect();
    }
    claim
        .iter()
        .skip(claim.len().saturating_sub(SNIPPET_CHARS))
        .collect()
}

/// The usage an answer bills: its tokens (reasoning apart from the visible output) and the
/// request's queries.
fn billed(usage: &WireUsage, queries: u64) -> Usage {
    let cached = usage
        .input_tokens_details
        .as_ref()
        .and_then(|details| details.cached_tokens)
        .unwrap_or(0)
        .min(usage.input_tokens);
    let reasoning = usage
        .output_tokens_details
        .as_ref()
        .and_then(|details| details.reasoning_tokens)
        .unwrap_or(0)
        .min(usage.output_tokens);
    let mut billed = Usage {
        input_uncached: usage.input_tokens - cached,
        cache_read: cached,
        output_text: usage.output_tokens - reasoning,
        output_reasoning: reasoning,
        requests: 1,
        usage_source: UsageSource::Upstream,
        ..Usage::default()
    };
    billed.service.insert(
        ServiceUnit::SearchQueries { tier: None },
        Quantity::from_u64(queries),
    );
    billed
}

/// The canonical answer of `wire` and its usage: one result per cited URL, at most
/// `max_results`. A body that is not a Responses answer, or carries no usage, is malformed; a
/// failed answer, or an incomplete one without a citation, is a failure as sent.
pub fn answer(
    wire: &[u8],
    max_results: Option<u32>,
    queries: u64,
) -> Result<(search::Response, Usage), UpstreamError> {
    let envelope = Envelope::parse(wire)?;
    if envelope.status.as_deref() == Some(FAILED) {
        tracing::warn!(event = "bing_grounding_answer_failed");
        return Err(sent_failure(UpstreamErrorClass::Server));
    }
    let usage = envelope
        .usage
        .as_ref()
        .map(|usage| billed(usage, queries))
        .ok_or_else(malformed)?;
    let limit = max_results.map_or(usize::MAX, |n| usize::try_from(n).unwrap_or(usize::MAX));
    let mut seen = BTreeSet::new();
    let results: Vec<Value> = envelope
        .citations()
        .filter(|(_, _, url)| seen.insert((*url).to_owned()))
        .map(|(part, annotation, url)| {
            json!({
                "title": annotation.title.as_deref().unwrap_or_default(),
                "url": url,
                "snippet": snippet(&part.text, annotation.start_index),
            })
        })
        .take(limit)
        .collect();
    if results.is_empty() && envelope.status.as_deref() == Some(INCOMPLETE) {
        tracing::warn!(event = "bing_grounding_answer_incomplete");
        return Err(sent_failure(UpstreamErrorClass::Server));
    }
    let results = serde_json::value::to_raw_value(&results).map_err(|_| malformed())?;
    Ok((
        search::Response {
            id: None,
            results,
            extra: Extra::new(),
        },
        usage,
    ))
}

/// The most one search of `queries` queries bills under `entry`, the grounding model's entry
/// with the tool's rates laid on it: each unit's price is checked first (ruling 118), then every
/// model pass reads the whole context window and writes the capped answer.
pub fn bound(
    queries: u64,
    entry: &CatalogEntry,
    ctx: &PricingContext,
) -> Result<Usage, Unboundable> {
    let unit = ServiceUnit::SearchQueries { tier: None };
    require_prices(
        &entry.lowered.prices,
        &entry.lowered.adjustments,
        &BilledUnits::of(&Usage::estimated())
            .input_tokens()
            .output_tokens()
            .service(unit.clone()),
        ctx,
    )?;
    let overflow = Unboundable {
        unit: "input_uncached",
        reason: BOUND_REQUIRED,
    };
    let context = entry.capabilities.max_input_tokens.ok_or(overflow)?;
    let passes = MAX_TOOL_CALLS + 1;
    let mut usage = Usage {
        input_uncached: context.checked_mul(passes).ok_or(overflow)?,
        output_text: MAX_OUTPUT_TOKENS * passes,
        requests: 1,
        ..Usage::estimated()
    };
    usage.service.insert(unit, Quantity::from_u64(queries));
    Ok(usage)
}

/// The authorization header of a call: a stored key as `api-key`, the Azure AD token as a bearer
/// to an Azure AI host over https only.
fn authorization(
    base: &url::Url,
    credentials: &ResolvedCredentials,
) -> Result<(HeaderName, HeaderValue), UpstreamError> {
    let (name, raw) = match credentials {
        ResolvedCredentials::Header { name, value } if name.as_str() == API_KEY_HEADER => {
            (name.clone(), value.expose().to_owned())
        }
        ResolvedCredentials::AzureAd(token) if ad_host_allowed(base) => {
            (AUTHORIZATION, format!("Bearer {}", token.expose()))
        }
        ResolvedCredentials::AzureAd(_) => {
            tracing::error!("bing_grounding_token_for_a_host_outside_azure_ai");
            return Err(refused(UpstreamErrorClass::Auth));
        }
        _ => return Err(refused(UpstreamErrorClass::Auth)),
    };
    let mut value = HeaderValue::from_str(&raw).map_err(|_| refused(UpstreamErrorClass::Auth))?;
    value.set_sensitive(true);
    Ok((name, value))
}

fn code_of(_status: u16, _headers: &HeaderMap, _body: &[u8]) -> Option<String> {
    None
}

/// The search adapter of Grounding with Bing Search.
pub struct BingGroundingAdapter {
    sender: Sender,
    host: OnceLock<Arc<AzureAuth>>,
}

impl BingGroundingAdapter {
    pub fn new(deps: &CompatDeps) -> Result<BingGroundingAdapter, BuildError> {
        Ok(BingGroundingAdapter {
            sender: Sender::new(
                deps.http.clone(),
                deps.global_policy.clone(),
                Arc::clone(&deps.clock),
                Vec::<ErrorRule>::new(),
                code_of,
            ),
            host: OnceLock::new(),
        })
    }

    /// The search port and the cost bound over this adapter.
    pub fn ports(self) -> ProviderPorts {
        let adapter = Arc::new(self);
        ProviderPorts {
            chat: None,
            messages: None,
            responses: None,
            completions: None,
            embeddings: None,
            count_tokens: None,
            models: None,
            families: FamilyPorts {
                search: Some(Arc::clone(&adapter) as Arc<dyn SearchProvider>),
                ..FamilyPorts::default()
            },
            bound: adapter,
        }
    }

    /// An Azure AD token of the host's own identity for [`agents::AD_SCOPE`], for a gateway-wide
    /// tool only: a tool that belongs to an organization never borrows it.
    pub async fn host_credentials(
        &self,
        org_owned: bool,
    ) -> Result<ResolvedCredentials, CloudAuthError> {
        if org_owned {
            tracing::error!("an organization's bing grounding search tool has no credential");
            return Err(CloudAuthError::Credentials(NO_OWN_IDENTITY.to_owned()));
        }
        let auth = match self.host.get() {
            Some(auth) => Arc::clone(auth),
            None => {
                let created = Arc::new(AzureAuth::default_chain()?);
                Arc::clone(self.host.get_or_init(|| created))
            }
        };
        auth.token(agents::AD_SCOPE)
            .await
            .map(ResolvedCredentials::AzureAd)
    }

    async fn search_call(
        &self,
        call: Call<'_, search::Request>,
    ) -> Result<(search::Response, Usage), UpstreamError> {
        let d = call.deployment;
        let body = request_body(&call.request, d.provider_params)?;
        let url = with_segments(&agents::responses_base(d.base_url), &["responses"])?;
        let (name, value) = authorization(&url, call.credentials)?;
        let mut headers = HeaderMap::new();
        headers.insert(ACCEPT, HeaderValue::from_static(JSON));
        headers.insert(CONTENT_TYPE, HeaderValue::from_static(JSON));
        headers.insert(name, value);
        let body = serde_json::to_vec(&body).map_err(|_| refused(UpstreamErrorClass::Server))?;
        let body = Bytes::from(body);
        let out = self
            .sender
            .request(d, PodRoute::of(&call), Method::POST, &url, headers, body)?;
        let wire = self
            .sender
            .exchange(out, &call.timeouts, call.request_budget, MAX_RESPONSE_BYTES)
            .await?;
        answer(&wire, call.request.max_results, call.request.query_count())
    }
}

impl Provider for BingGroundingAdapter {
    fn credentials(&self) -> Vec<CredentialOffer> {
        vec![
            CredentialOffer::of(CredentialKind::AzureApiKey),
            CredentialOffer::of(CredentialKind::AzureClientSecret),
        ]
    }

    fn id(&self) -> ProviderId {
        ProviderId(PROVIDER_ID.to_owned())
    }

    fn offer(&self) -> ProviderOffer {
        ProviderOffer {
            display_name: "Grounding with Bing Search".to_owned(),
            base_url: None,
        }
    }

    fn regions(&self) -> Vec<ProviderRegion> {
        agents::projects()
    }

    /// A stored key is an Azure key, sent in the `api-key` header.
    fn credentials_for(&self, key: &SecretValue) -> Option<ResolvedCredentials> {
        Some(ResolvedCredentials::Header {
            name: HeaderName::from_static(API_KEY_HEADER),
            value: key.clone(),
        })
    }

    fn host_credentials<'a>(
        &'a self,
        d: &'a DeploymentRow,
    ) -> Option<BoxFuture<'a, Result<ResolvedCredentials, TokenSourceError>>> {
        Some(Box::pin(async move {
            Self::host_credentials(self, d.owner_org.is_some())
                .await
                .map_err(|error| {
                    tracing::error!(%error, "an azure ad token cannot be obtained");
                    TokenSourceError("an azure ad token cannot be obtained")
                })
        }))
    }

    /// No model protocol: the provider serves search only.
    fn capabilities(&self, _: &DeploymentView<'_>) -> Capabilities {
        Capabilities {
            native: ProtocolSet::EMPTY,
            params: ParamMatrix::default(),
            usage_source: BTreeMap::new(),
            max_batch: None,
            tokenizer: None,
            count_tokens_native: false,
            assistant_prefill: false,
        }
    }
}

impl CostBoundProvider for BingGroundingAdapter {
    /// No model protocol is served, so no model call is ever bounded.
    fn bound(
        &self,
        _d: &DeploymentView<'_>,
        _req: &FrozenRequest,
        _price: &PriceVersion,
    ) -> Result<UpperBound, Unboundable> {
        Err(Unboundable {
            unit: "output_text",
            reason: "protocol_not_served",
        })
    }
}

impl SearchProvider for BingGroundingAdapter {
    fn search<'a>(&'a self, call: Call<'a, search::Request>) -> UnaryResult<'a, search::Response> {
        Box::pin(self.search_call(call))
    }

    fn tool_params(&self) -> &'static [&'static str] {
        &TOOL_PARAMS
    }

    /// The tool's `model` as an `azure` model; a tool that names none is refused as
    /// `price_missing`, its tokens having no price.
    fn grounding_model(
        &self,
        params: &BTreeMap<String, String>,
    ) -> Option<Result<(ProviderId, String), Unboundable>> {
        let model = params
            .get(MODEL_PARAM)
            .map(|model| model.trim())
            .filter(|model| !model.is_empty());
        Some(
            model
                .map(|model| (ProviderId(MODEL_PROVIDER.to_owned()), model.to_owned()))
                .ok_or(Unboundable {
                    unit: "input_uncached",
                    reason: PRICE_MISSING,
                }),
        )
    }

    fn bound_units(
        &self,
        queries: u64,
        entry: &CatalogEntry,
        ctx: &PricingContext,
    ) -> Option<Result<Usage, Unboundable>> {
        Some(bound(queries, entry, ctx))
    }
}
