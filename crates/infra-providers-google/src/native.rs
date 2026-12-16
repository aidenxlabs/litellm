//! `GoogleAdapter`: the Gemini API (`{base}/v1beta/models/{model}:generateContent`, and
//! `:streamGenerateContent?alt=sse`). A call without credentials is refused, never sent with the
//! host's identity.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use bytes::Bytes;
use futures_util::StreamExt;
use http::header::{ACCEPT, CONTENT_TYPE};
use http::{HeaderMap, HeaderValue, Method};
use litellm_domain::cost::apply::PricingContext;
use litellm_domain::cost::bound::{
    BilledUnits, BoundInputs, PRICE_MISSING, Unboundable, UpperBound, output_cap,
    price_upper_bound, require_prices, token_bound_usage,
};
use litellm_domain::cost::version::PriceVersion;
use litellm_domain::router::UpstreamErrorClass;
use litellm_domain::usage::normalize::GeminiUsageMetadata;
use litellm_domain::usage::{Usage, UsageSource};
use litellm_infra_http::{HttpClients, UrlPolicy};
use litellm_infra_providers_core::deadline::stream_by;
use litellm_infra_providers_core::events::{Parsed, sse_items};
use litellm_infra_providers_core::exchange::{
    body_of, build_request, open_stream, parse_json, refused,
};
use litellm_infra_providers_core::transport::{PodRoute, Transport};
use litellm_ports::clock::Clock;
use litellm_ports::media::MediaBody;
use litellm_ports::provider::{
    Call, CallResult, Capabilities, CostBoundProvider, DeploymentView, FamilyPorts, FrozenBody,
    FrozenRequest, GeminiGenerateProvider, Outcome, ParamMatrix, PriceLookup, Protocol,
    ProtocolSet, Provider, ProviderId, ProviderPorts, ResolvedCredentials, StreamItem,
    UpstreamError, upstream_model_of,
};
use litellm_ports::session::{RealtimeProvider, SocketDialer};
use litellm_protocol::generate_content::{self, Invocation};
use url::Url;

const API_VERSION: &str = "v1beta";
const JSON: &str = "application/json";
const EVENT_STREAM: &str = "text/event-stream";
const MODEL_PREFIX: &str = "models/";
/// Statuses the Gemini API documents as rejections before execution (user ruling 260,
/// 2026-12-12). Source read 2026-12-12: https://aistudio.google.com/docs/api-errors
/// "`invalid_request` | 400 Bad Request | The request payload is malformed or contains invalid
/// parameters."; "`authentication` | 401 Unauthorized | The API key is missing, invalid, or
/// expired."; "`permission_denied` | 403 Forbidden | Your API key lacks permission for this
/// resource"; "`not_found` | 404 Not Found | The requested resource was not found.";
/// "`rate_limit_exceeded` | 429 Too Many Requests | You have exceeded the per-minute or per-second
/// request or token limit."
const PROVEN_ZERO: [u16; 5] = [400, 401, 403, 404, 429];

#[derive(Clone)]
pub struct GoogleNativeDeps {
    pub http: HttpClients,
    /// The URL policy of gateway-wide deployments.
    pub global_policy: UrlPolicy,
    pub sockets: Arc<dyn SocketDialer>,
    pub prices: Arc<dyn PriceLookup>,
    pub clock: Arc<dyn Clock>,
}

pub struct GoogleAdapter {
    pub(crate) deps: GoogleNativeDeps,
}

impl GoogleAdapter {
    pub fn new(deps: GoogleNativeDeps) -> GoogleAdapter {
        GoogleAdapter { deps }
    }

    /// The families this adapter serves: native `generateContent` and Live sessions.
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
                gemini_generate: Some(Arc::clone(&adapter) as Arc<dyn GeminiGenerateProvider>),
                realtime: Some(Arc::clone(&adapter) as Arc<dyn RealtimeProvider>),
                ..FamilyPorts::default()
            },
            bound: adapter,
        }
    }

    /// Adds the credentials to a request: a header, or the `key` query parameter.
    pub(crate) fn authorize(
        headers: &mut HeaderMap,
        url: &mut Url,
        credentials: &ResolvedCredentials,
    ) -> Result<(), UpstreamError> {
        match credentials {
            ResolvedCredentials::Header { name, value } => {
                let mut value = HeaderValue::from_str(value.expose())
                    .map_err(|_| refused(UpstreamErrorClass::Auth))?;
                value.set_sensitive(true);
                headers.insert(name.clone(), value);
            }
            ResolvedCredentials::Query { name, value } => {
                url.query_pairs_mut().append_pair(name, value.expose());
            }
            ResolvedCredentials::AwsSigV4(_)
            | ResolvedCredentials::OciSignature(_)
            | ResolvedCredentials::GcpToken(_)
            | ResolvedCredentials::AzureAd(_)
            | ResolvedCredentials::None => return Err(refused(UpstreamErrorClass::Auth)),
        }
        Ok(())
    }

    /// `{base}/v1beta/models/{model}:{method}`; a model name that is not one path segment of
    /// plain characters is refused.
    fn url(d: &DeploymentView<'_>, method: &str, stream: bool) -> Result<Url, UpstreamError> {
        let model = upstream_model_of(d.row, d.captured_model);
        let model = model.strip_prefix(MODEL_PREFIX).unwrap_or(&model);
        let plain = !model.is_empty()
            && model
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'));
        if !plain {
            return Err(refused(UpstreamErrorClass::BadRequest));
        }
        let mut url = d.base_url.clone();
        url.set_query(None);
        url.set_fragment(None);
        url.path_segments_mut()
            .map_err(|()| refused(UpstreamErrorClass::Server))?
            .pop_if_empty()
            .extend([API_VERSION, "models", &format!("{model}:{method}")]);
        if stream {
            url.query_pairs_mut().append_pair("alt", "sse");
        }
        Ok(url)
    }

    /// The Gemini API URL of `call` and its credential, as a header or the `key` query parameter.
    fn target(call: &Call<'_, Invocation>) -> Result<(Url, HeaderMap), UpstreamError> {
        let stream = call.request.stream;
        let mut url = Self::url(call.deployment, generate_method(stream), stream)?;
        let mut headers = HeaderMap::new();
        Self::authorize(&mut headers, &mut url, call.credentials)?;
        Ok((url, headers))
    }
}

/// The `generateContent` method of a call, streamed or not.
pub(crate) fn generate_method(stream: bool) -> &'static str {
    if stream {
        "streamGenerateContent"
    } else {
        "generateContent"
    }
}

/// One `generateContent` exchange of `call` at `url` with the credential `headers`: the answer
/// and its usage, or the stream of its chunks. The Gemini API and Vertex AI
/// ([协调方按推荐裁定 2026-12-07：ruling 189]) share it.
pub(crate) async fn send_generate(
    http: &HttpClients,
    policy: &UrlPolicy,
    clock: &dyn Clock,
    call: &Call<'_, Invocation>,
    url: &Url,
    mut headers: HeaderMap,
) -> Result<Outcome<generate_content::Response, generate_content::Chunk>, UpstreamError> {
    let stream = call.request.stream;
    let body = serde_json::to_vec(&call.request.request)
        .map_err(|_| refused(UpstreamErrorClass::Server))?;
    headers.insert(CONTENT_TYPE, HeaderValue::from_static(JSON));
    headers.insert(
        ACCEPT,
        HeaderValue::from_static(if stream { EVENT_STREAM } else { JSON }),
    );
    let request = build_request(Method::POST, url, headers, Bytes::from(body))?;
    let transport = Transport::new(
        http.clone(),
        policy.clone(),
        call.deployment,
        PodRoute::of(call),
    )?;
    let now = clock.now();
    if !stream {
        let (_, body) = body_of(
            &transport,
            request,
            &call.timeouts,
            call.request_budget,
            now,
            &[],
        )
        .await?;
        let response: generate_content::Response = parse_json(&body)?;
        let usage = usage_of(&response).unwrap_or_else(|| Usage {
            requests: 1,
            ..Usage::default()
        });
        return Ok(Outcome::Complete(response, usage));
    }
    let (response, first_by) = open_stream(
        &transport,
        request,
        &call.timeouts,
        call.request_budget,
        now,
        &[],
    )
    .await?;
    let events = sse_items(response, event);
    Ok(Outcome::Stream(
        stream_by(events, first_by, call.timeouts.idle, |item| {
            matches!(item, StreamItem::Event(_))
        })
        .boxed(),
    ))
}

/// The usage a response reports; `None` when it reports none the gateway can read.
fn usage_of(response: &generate_content::Response) -> Option<Usage> {
    let metadata = serde_json::to_value(response.usage_metadata.as_ref()?).ok()?;
    serde_json::from_value::<GeminiUsageMetadata>(metadata)
        .ok()?
        .normalize()
        .ok()
}

fn event(data: &str) -> Result<Parsed<generate_content::Chunk>, UpstreamError> {
    let chunk: generate_content::Chunk = parse_json(data.as_bytes())?;
    let terminal = usage_of(&chunk);
    Ok(Parsed::Event { chunk, terminal })
}

impl Provider for GoogleAdapter {
    fn id(&self) -> ProviderId {
        ProviderId(crate::gemini::PROVIDER_ID.to_owned())
    }

    fn capabilities(&self, _: &DeploymentView<'_>) -> Capabilities {
        let native: ProtocolSet = [Protocol::GenerateContent].into_iter().collect();
        let usage_source: BTreeMap<Protocol, UsageSource> =
            [(Protocol::GenerateContent, UsageSource::Upstream)]
                .into_iter()
                .collect();
        Capabilities {
            native,
            params: ParamMatrix::default(),
            usage_source,
            max_batch: None,
            tokenizer: None,
            count_tokens_native: false,
            assistant_prefill: false,
        }
    }

    fn proven_zero_statuses(&self, _: &DeploymentView<'_>) -> BTreeSet<u16> {
        PROVEN_ZERO.into_iter().collect()
    }
}

impl GeminiGenerateProvider for GoogleAdapter {
    fn generate<'a>(
        &'a self,
        call: Call<'a, Invocation>,
    ) -> CallResult<'a, generate_content::Response, generate_content::Chunk> {
        Box::pin(async move {
            let (url, headers) = Self::target(&call)?;
            let deps = &self.deps;
            send_generate(
                &deps.http,
                &deps.global_policy,
                &*deps.clock,
                &call,
                &url,
                headers,
            )
            .await
        })
    }
}

const fn fail(unit: &'static str, reason: &'static str) -> Unboundable {
    Unboundable { unit, reason }
}

impl CostBoundProvider for GoogleAdapter {
    /// A `generateContent` call is bounded by [`generate_bound`], thinking within the cap (G2).
    /// The joined gemini provider sends every family body here, so an interaction of the Gemini API
    /// is bounded here too, by `interactions::bound`, and a transcription by
    /// `gemini_transcription::bound`.
    fn bound(
        &self,
        d: &DeploymentView<'_>,
        req: &FrozenRequest,
        price: &PriceVersion,
    ) -> Result<UpperBound, Unboundable> {
        let model = upstream_model_of(d.row, d.captured_model);
        let entry_of = || {
            self.deps
                .prices
                .model_for(price, d.row, &self.id(), &model, req.priced_at)
                .ok_or(fail("cost", PRICE_MISSING))
        };
        let invocation = match &req.body {
            FrozenBody::GenerateContent(invocation) => invocation,
            FrozenBody::Interactions(request) => {
                return crate::interactions::bound(
                    &*self.deps.prices,
                    &*self.deps.clock,
                    &self.id(),
                    true,
                    d,
                    req,
                    request,
                    price,
                );
            }
            FrozenBody::Media(MediaBody::Transcription(_)) => {
                return crate::gemini_transcription::bound(
                    &*self.deps.prices,
                    &*self.deps.clock,
                    &self.id(),
                    d,
                    req.priced_at,
                    price,
                );
            }
            // Ruling 118: an unpriced model is refused as such before its protocol is.
            _ => {
                entry_of()?;
                return Err(fail("cost", "protocol_not_served"));
            }
        };
        generate_bound(
            &*self.deps.prices,
            &*self.deps.clock,
            &self.id(),
            true,
            d,
            req,
            invocation,
            price,
        )
    }
}

/// The bound of a `generateContent` call. Input: the counted tokens, else the catalog context
/// window (always the window when the request carries media, which a count does not cover);
/// output: the request's `maxOutputTokens` capped by the model's limit, for every candidate. A
/// request with a built-in tool (search, maps, code execution) bills calls the bound does not know,
/// and an image generation model's image tokens are outside the cap (`crate::image_output_bound`).
/// Where thinking does not count against the cap (`reasoning_in_cap` false), a reasoning model or a
/// request that turns thinking on is unboundable; the Gemini API (G2) and Vertex AI (V5) count it.
#[allow(clippy::too_many_arguments)]
pub(crate) fn generate_bound(
    prices: &dyn PriceLookup,
    clock: &dyn Clock,
    provider: &ProviderId,
    reasoning_in_cap: bool,
    d: &DeploymentView<'_>,
    req: &FrozenRequest,
    invocation: &Invocation,
    price: &PriceVersion,
) -> Result<UpperBound, Unboundable> {
    let model = upstream_model_of(d.row, d.captured_model);
    let request = &invocation.request;
    let entry = prices
        .model_for(price, d.row, provider, &model, req.priced_at)
        .ok_or(fail("cost", PRICE_MISSING))?;
    let ctx = PricingContext {
        at: clock.now(),
        explicit_cache: request.cached_content.is_some(),
        price_version: *price,
    };
    let prices = &entry.lowered.prices;
    let adjustments = &entry.lowered.adjustments;
    let billed = BilledUnits::of(&Usage::estimated())
        .input_tokens()
        .output_tokens();
    require_prices(prices, adjustments, &billed, &ctx)?;
    if request
        .tools
        .iter()
        .flatten()
        .any(|tool| !tool.extra.is_empty())
    {
        return Err(fail("server_tool", "unbounded"));
    }
    let caps = &entry.capabilities;
    crate::image_output_bound(caps)?;
    let config = request.generation_config.as_ref();
    let thinking = config
        .and_then(|c| c.thinking_config.as_ref())
        .is_some_and(|thinking| thinking.thinking_budget != Some(0));
    if !reasoning_in_cap && (caps.supports.contains(crate::REASONING) || thinking) {
        return Err(fail("output_reasoning", "reasoning_not_in_cap"));
    }
    let output = output_cap(
        config.and_then(|c| c.max_output_tokens),
        None,
        caps.max_output_tokens,
    )?;
    let input = match req.input_tokens {
        Some(tokens) if !req.has_images => tokens,
        _ => caps
            .max_input_tokens
            .ok_or(fail("input_uncached", "missing_input"))?,
    };
    let inputs = BoundInputs {
        input_tokens: Some(input),
        output_cap: Some(output),
        n: config.and_then(|c| c.candidate_count).unwrap_or(1),
        streaming: req.streaming,
        ..BoundInputs::default()
    };
    let usage = token_bound_usage(prices, adjustments, &inputs, &Usage::estimated(), &ctx)?;
    price_upper_bound(prices, adjustments, &usage, &ctx)
}
