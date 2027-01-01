//! IBM watsonx.ai chat (`watsonx`) and text generation (`watsonx_text`). Evidence is the reference
//! gateway (`litellm/llms/watsonx/common_utils.py`, `chat/transformation.py`, `chat/handler.py`,
//! `completion/transformation.py` and `litellm/types/llms/watsonx.py`, read 2026-11-28, not
//! recorded): `POST {base}/ml/v1/text/chat` and `POST {base}/ml/v1/text/generation`, both with
//! `?version=` (default `2024-03-13`, the deployment's `api_version` parameter), a Bearer token and
//! a body that names the model with `model_id` and the scope with `project_id` or else `space_id`
//! (the deployment's parameters, `project_id` first when both are set). A model written
//! `deployment/<id>` goes to `/ml/v1/deployments/<id>/text/{chat,generation}` with neither field.
//! The chat takes the messages as they are and answers in the chat completion shape. The text
//! generation takes the prompt the deployment's template renders under `input`, the sampling
//! parameters under `parameters` (`max_new_tokens`, `temperature`, `top_p`, `stop_sequences`,
//! `random_seed`) and answers under `results[0]` with token counts and a `stop_reason`. The token
//! is an IBM IAM access token the gateway exchanges from the credential's API key, or a client's
//! own key sent as the Bearer token. The reference's `decoding_method`, `moderations`, zen API key,
//! the model-name prompt templates, tools, `response_format`, `n` and streaming are not done.
//!
//! [协调方按推荐裁定 2026-12-07：ruling 189] Embeddings, rerank and transcription follow the
//! reference (`litellm/llms/watsonx/embed/transformation.py:54-141`,
//! `rerank/transformation.py:41-215`, `audio_transcription/transformation.py:73-211`, git
//! a713ed6bab), with the same token, `version` and scope: embeddings are `POST
//! {base}/ml/v1/text/embeddings` of `{inputs, parameters, model_id, project_id | space_id}`
//! answered by `results[].embedding` and `input_token_count` (the one vendor key declared is
//! `truncate_input_tokens`, a positive integer, under `parameters`); rerank is `POST
//! {base}/ml/v1/text/rerank` of `{query, inputs: [{text}], parameters: {return_options: {top_n,
//! inputs}, truncate_input_tokens}}` (from `top_n`, `return_documents` and
//! `max_tokens_per_doc`) answered by `results[].index`, `score` and `input` and billed by
//! `input_token_count`; transcription is the OpenAI multipart form at `POST
//! {base}/ml/v1/audio/transcriptions` with `model` and the scope as form fields, billed in
//! seconds as the catalog prices it. Where the reference sends a `deployment/<id>` model to these
//! three routes without `model_id` or scope, the call is refused. Every other field (rerank
//! `rank_fields` and `max_chunks_per_doc`, transcription streaming, `include`, chunking and
//! speakers, a non-JSON `response_format`) is refused rather than dropped, and a document other
//! than a string or an object with a string `text` is refused. Chat serves text messages of the system, user and assistant
//! roles only, an answer that carries tool calls, anything but one text choice or a finish reason
//! outside `stop`, `length` and `content_filter` (generation: `eos_token`, `stop_sequence`,
//! `max_tokens`, `token_limit`) is a failure. The output cap is not treated as enforced.
//!
//! Cost bound evidence (read 2026-12-11, https://cloud.ibm.com/apidocs/watsonx-ai): chat
//! `max_completion_tokens` and the deprecated `max_tokens` "The maximum number of tokens that can
//! be generated in the chat completion. ... Set to 0 for the model's configured max generated
//! tokens."; text generation `parameters.max_new_tokens` "The maximum number of new tokens to be
//! generated. The maximum supported value for this field depends on the model being used." Neither
//! says whether reasoning tokens count, and the catalog does not flag the reasoning models it lists
//! (`watsonx/openai/gpt-oss-120b` has no `supports_reasoning`), so the shared bound could not
//! refuse them: the cap stays not enforced (matrix unverified).

use std::sync::Arc;

use bytes::Bytes;
use futures_util::future::BoxFuture;
use http::Method;
use litellm_domain::cost::apply::PricingContext;
use litellm_domain::cost::bound::{
    BilledUnits, BoundUnit, PRICE_MISSING, Unboundable, UpperBound, price_upper_bound,
    require_prices, unit_upper_bound,
};
use litellm_domain::cost::version::PriceVersion;
use litellm_domain::credential::CredentialKind;
use litellm_domain::router::UpstreamErrorClass;
use litellm_domain::router::policy::CAPTURE_PLACEHOLDER;
use litellm_domain::usage::{ServiceUnit, Usage, UsageSource};
use litellm_infra_providers_core::form::{Form, MAX_UPLOAD_BYTES, read_parts};
use litellm_infra_providers_core::services::transcript_usage;
use litellm_infra_providers_core::spec::ServiceUnits;
use litellm_ports::media::{MediaBody, bound_inputs};
use litellm_ports::provider::{
    AudioProvider, Call, CallResult, Capabilities, CostBoundProvider, CredentialOffer,
    DeploymentField, DeploymentView, FamilyPorts, FrozenBody, FrozenRequest, Need, Outcome,
    ParamMatrix, Protocol, ProtocolSet, Provider, ProviderId, ProviderPorts, ProviderRegion,
    RerankProvider, ResolvedCredentials, UnaryResult, Upload, UpstreamError, blank_param,
    upstream_model_of,
};
use litellm_protocol::{Extra, audio, chat, embeddings, rerank};
use litellm_util::secret::SecretValue;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use url::Url;

use crate::prompt::text_of;
use crate::rest::{
    Attempt, Backend, EmbedJob, Embedded, Generation, Job, MAX_RESPONSE_BYTES, PromptAdapter,
    Request, Rest, RestDeps, header_credentials, json_of, malformed, model_url, refused,
    unexpressible,
};

pub const PROVIDER_ID: &str = "watsonx";
pub const TEXT_PROVIDER_ID: &str = "watsonx_text";
/// Deployment parameter: the watsonx.ai project the call is made in.
pub const PARAM_PROJECT_ID: &str = litellm_domain::passthrough::provider::PARAM_PROJECT_ID;
/// Deployment parameter: the deployment space the call is made in, used when no project is named.
pub const PARAM_SPACE_ID: &str = litellm_domain::passthrough::provider::PARAM_SPACE_ID;
/// Deployment parameter: the API `version` query value.
pub const PARAM_API_VERSION: &str = litellm_domain::passthrough::provider::PARAM_API_VERSION;
const DEFAULT_API_VERSION: &str =
    litellm_domain::passthrough::provider::WATSONX_DEFAULT_API_VERSION;
const DEPLOYMENT_PREFIX: &str = "deployment/";
const JSON: &str = "application/json";
const ROLES: [&str; 3] = ["system", "user", "assistant"];
const CHAT_FINISH_REASONS: [&str; 3] = ["stop", "length", "content_filter"];
const SUPPORTED: [&str; 6] = [
    "max_tokens",
    "max_completion_tokens",
    "temperature",
    "top_p",
    "stop",
    "seed",
];
/// The vendor key an embeddings call may carry, sent under `parameters` (ruling 189).
const PARAM_TRUNCATE_INPUT_TOKENS: &str = "truncate_input_tokens";
const EMBEDDING_PARAMS: [&str; 1] = [PARAM_TRUNCATE_INPUT_TOKENS];
/// The `response_format` values whose answer is the JSON the gateway reads.
const TRANSCRIPTION_FORMATS: [&str; 2] = ["json", "verbose_json"];
/// The one file part of a transcription.
const AUDIO_PART: &str = "file";

#[derive(Clone, Copy)]
enum Operation {
    Chat,
    Generation,
    Embeddings,
    Rerank,
    Transcription,
}

impl Operation {
    /// The path below `/ml/v1` (or a deployment's `/ml/v1/deployments/<id>`).
    fn path(self) -> &'static [&'static str] {
        match self {
            Operation::Chat => &["text", "chat"],
            Operation::Generation => &["text", "generation"],
            Operation::Embeddings => &["text", "embeddings"],
            Operation::Rerank => &["text", "rerank"],
            Operation::Transcription => &["audio", "transcriptions"],
        }
    }

    /// A `deployment/<id>` model has a route of its own for this operation; the reference sends
    /// the others to the plain route without `model_id` or scope, which is refused here.
    fn deployable(self) -> bool {
        matches!(self, Operation::Chat | Operation::Generation)
    }
}

fn parameter<'a>(attempt: &'a Attempt<'_>, name: &str) -> Result<Option<&'a str>, UpstreamError> {
    match attempt
        .deployment
        .provider_params
        .get(name)
        .map(String::as_str)
    {
        Some("") => {
            tracing::error!(
                parameter = name,
                "watsonx_deployment_with_an_empty_parameter"
            );
            Err(refused(UpstreamErrorClass::Server))
        }
        value => Ok(value),
    }
}

fn target(attempt: &Attempt<'_>, model: &str, operation: Operation) -> Result<Url, UpstreamError> {
    let version = parameter(attempt, PARAM_API_VERSION)?.unwrap_or(DEFAULT_API_VERSION);
    let mut segments = vec!["ml", "v1"];
    match model.strip_prefix(DEPLOYMENT_PREFIX) {
        Some(id) if operation.deployable() => segments.extend(["deployments", id]),
        Some(_) => return Err(unexpressible(PROVIDER_ID, "deployment_model_operation")),
        None => {}
    }
    segments.extend_from_slice(operation.path());
    let mut url = model_url(attempt.deployment.base_url, &segments)?;
    url.query_pairs_mut().append_pair(
        litellm_domain::passthrough::provider::WATSONX_VERSION_QUERY,
        version,
    );
    Ok(url)
}

fn scope(attempt: &Attempt<'_>, model: &str) -> Result<Map<String, Value>, UpstreamError> {
    if model.starts_with(DEPLOYMENT_PREFIX) {
        return Ok(Map::new());
    }
    let (name, id) = match (
        parameter(attempt, PARAM_PROJECT_ID)?,
        parameter(attempt, PARAM_SPACE_ID)?,
    ) {
        (Some(project), _) => (PARAM_PROJECT_ID, project),
        (None, Some(space)) => (PARAM_SPACE_ID, space),
        (None, None) => {
            tracing::error!("watsonx_deployment_with_neither_project_nor_space");
            return Err(refused(UpstreamErrorClass::Server));
        }
    };
    Ok(Map::from_iter([
        ("model_id".to_owned(), json!(model)),
        (name.to_owned(), json!(id)),
    ]))
}

async fn exchange(
    rest: &Rest,
    attempt: &Attempt<'_>,
    model: &str,
    operation: Operation,
    fields: Map<String, Value>,
) -> Result<Value, UpstreamError> {
    let mut body = scope(attempt, model)?;
    body.extend(fields);
    let request = Request {
        method: Method::POST,
        url: target(attempt, model, operation)?,
        content_type: Some(JSON),
        headers: Vec::new(),
        body: serde_json::to_vec(&Value::Object(body))
            .map_err(|_| refused(UpstreamErrorClass::Server))?
            .into(),
    };
    let bytes = rest.exchange(attempt, request, MAX_RESPONSE_BYTES).await?;
    json_of(&bytes)
}

/// The regions of the service, each by its id, the name of its city and its address.
const REGIONS: [(&str, &str, &str); 7] = [
    ("us-south", "Dallas", "https://us-south.ml.cloud.ibm.com"),
    ("eu-de", "Frankfurt", "https://eu-de.ml.cloud.ibm.com"),
    ("eu-gb", "London", "https://eu-gb.ml.cloud.ibm.com"),
    ("jp-tok", "Tokyo", "https://jp-tok.ml.cloud.ibm.com"),
    ("au-syd", "Sydney", "https://au-syd.ml.cloud.ibm.com"),
    ("ca-tor", "Toronto", "https://ca-tor.ml.cloud.ibm.com"),
    (
        "ap-south-1",
        "Mumbai",
        "https://ap-south-1.aws.wxai.ibm.com",
    ),
];

fn regions() -> Vec<ProviderRegion> {
    REGIONS
        .into_iter()
        .map(|(id, name, base_url)| ProviderRegion {
            id: id.to_owned(),
            name: name.to_owned(),
            base_url: base_url.to_owned(),
        })
        .collect()
}

fn stored_credentials() -> Vec<CredentialOffer> {
    vec![
        CredentialOffer::of(CredentialKind::IbmIam),
        CredentialOffer::access_token(),
    ]
}

fn deployment_fields() -> Vec<DeploymentField> {
    vec![
        DeploymentField::text(PARAM_PROJECT_ID, Need::Conditional),
        DeploymentField::text(PARAM_SPACE_ID, Need::Conditional),
        DeploymentField::text(PARAM_API_VERSION, Need::Optional),
    ]
}

/// What a call is refused for: a plain model without a project and a space, either of which will do,
/// so the first is named, and a parameter that is set to nothing, which [`parameter`] refuses. A
/// `deployment/` model, which one of a wildcard group may be, is called without the first two.
fn missing_params(d: &DeploymentView<'_>) -> Vec<&'static str> {
    let model = upstream_model_of(d.row, d.captured_model);
    let may_be_deployed =
        model.starts_with(DEPLOYMENT_PREFIX) || model.contains(CAPTURE_PLACEHOLDER);
    if !may_be_deployed && blank_param(d, PARAM_PROJECT_ID) && blank_param(d, PARAM_SPACE_ID) {
        return vec![PARAM_PROJECT_ID];
    }
    let read: &[&'static str] = if may_be_deployed {
        &[PARAM_API_VERSION]
    } else {
        &[PARAM_PROJECT_ID, PARAM_SPACE_ID, PARAM_API_VERSION]
    };
    read.iter()
        .copied()
        .filter(|name| d.provider_params.get(*name).is_some_and(String::is_empty))
        .collect()
}

fn bearer(key: &SecretValue) -> ResolvedCredentials {
    header_credentials("authorization", format!("Bearer {}", key.expose()))
}

#[derive(Deserialize)]
struct ChatReply {
    choices: Vec<ChatChoice>,
    #[serde(default)]
    usage: Option<ChatUsage>,
}

#[derive(Deserialize)]
struct ChatChoice {
    message: ChatMessage,
    #[serde(default)]
    finish_reason: Option<String>,
}

#[derive(Deserialize)]
struct ChatMessage {
    content: Option<String>,
    #[serde(default)]
    tool_calls: Option<Vec<Value>>,
    #[serde(default)]
    function_call: Option<Value>,
}

#[derive(Deserialize)]
struct ChatUsage {
    prompt_tokens: Option<u64>,
    completion_tokens: Option<u64>,
}

#[derive(Deserialize)]
struct GenerationReply {
    results: Vec<GenerationResult>,
}

#[derive(Deserialize)]
struct GenerationResult {
    generated_text: String,
    #[serde(default)]
    input_token_count: Option<u64>,
    #[serde(default)]
    generated_token_count: Option<u64>,
    stop_reason: String,
}

#[derive(Deserialize)]
struct EmbeddingReply {
    results: Vec<EmbeddingResult>,
    #[serde(default)]
    input_token_count: Option<u64>,
}

#[derive(Deserialize)]
struct EmbeddingResult {
    embedding: Vec<f64>,
}

#[derive(Deserialize)]
struct RerankReply {
    #[serde(default)]
    id: Option<String>,
    results: Vec<RerankItem>,
    #[serde(default)]
    input_token_count: Option<u64>,
}

#[derive(Deserialize)]
struct RerankItem {
    index: u32,
    score: f64,
    #[serde(default)]
    input: Option<Value>,
}

struct Watsonx;

struct WatsonxText;

pub fn adapter(deps: RestDeps) -> PromptAdapter {
    PromptAdapter::new(deps, Arc::new(Watsonx))
}

pub fn text_adapter(deps: RestDeps) -> PromptAdapter {
    PromptAdapter::new(deps, Arc::new(WatsonxText))
}

fn messages(messages: &[chat::Message]) -> Result<Vec<Value>, UpstreamError> {
    messages
        .iter()
        .map(|message| {
            let role = message.role.as_str();
            if !ROLES.contains(&role) || message.tool_calls.is_some() {
                return Err(unexpressible(PROVIDER_ID, "message_role"));
            }
            let content =
                text_of(message).map_err(|_| unexpressible(PROVIDER_ID, "message_content"))?;
            Ok(json!({"role": role, "content": content}))
        })
        .collect()
}

fn chat_fields(job: &Job<'_>) -> Result<Map<String, Value>, UpstreamError> {
    let sampling = &job.sampling;
    let mut fields = Map::new();
    fields.insert("messages".to_owned(), Value::Array(messages(job.messages)?));
    if let Some(cap) = sampling.cap {
        fields.insert("max_tokens".to_owned(), json!(cap));
    }
    if let Some(temperature) = sampling.temperature {
        fields.insert("temperature".to_owned(), json!(temperature));
    }
    if let Some(top_p) = sampling.top_p {
        fields.insert("top_p".to_owned(), json!(top_p));
    }
    if !sampling.stop.is_empty() {
        fields.insert("stop".to_owned(), json!(sampling.stop));
    }
    if let Some(seed) = sampling.seed {
        fields.insert("seed".to_owned(), json!(seed));
    }
    Ok(fields)
}

fn chat_generation(reply: ChatReply) -> Result<Generation, UpstreamError> {
    let mut choices = reply.choices.into_iter();
    let (Some(choice), None) = (choices.next(), choices.next()) else {
        return Err(malformed());
    };
    let message = choice.message;
    if message.function_call.is_some() || message.tool_calls.is_some_and(|calls| !calls.is_empty())
    {
        tracing::debug!("watsonx_answer_with_tool_calls");
        return Err(malformed());
    }
    let finish_reason = match choice.finish_reason.as_deref() {
        None => None,
        Some(reason) => Some(
            *CHAT_FINISH_REASONS
                .iter()
                .find(|known| **known == reason)
                .ok_or_else(malformed)?,
        ),
    };
    let tokens = reply
        .usage
        .and_then(|usage| usage.prompt_tokens.zip(usage.completion_tokens));
    Ok(Generation {
        tokens,
        finish_reason,
        ..Generation::text(message.content.ok_or_else(malformed)?)
    })
}

fn generation_fields(job: &Job<'_>) -> Map<String, Value> {
    let sampling = &job.sampling;
    let mut parameters = Map::new();
    if let Some(cap) = sampling.cap {
        parameters.insert("max_new_tokens".to_owned(), json!(cap));
    }
    if let Some(temperature) = sampling.temperature {
        parameters.insert("temperature".to_owned(), json!(temperature));
    }
    if let Some(top_p) = sampling.top_p {
        parameters.insert("top_p".to_owned(), json!(top_p));
    }
    if !sampling.stop.is_empty() {
        parameters.insert("stop_sequences".to_owned(), json!(sampling.stop));
    }
    if let Some(seed) = sampling.seed {
        parameters.insert("random_seed".to_owned(), json!(seed));
    }
    Map::from_iter([
        ("input".to_owned(), json!(job.prompt)),
        ("parameters".to_owned(), Value::Object(parameters)),
    ])
}

fn text_generation(reply: GenerationReply) -> Result<Generation, UpstreamError> {
    let mut results = reply.results.into_iter();
    let (Some(result), None) = (results.next(), results.next()) else {
        return Err(malformed());
    };
    let finish_reason = match result.stop_reason.as_str() {
        "eos_token" | "stop_sequence" => "stop",
        "max_tokens" | "token_limit" => "length",
        _ => return Err(malformed()),
    };
    Ok(Generation {
        tokens: result.input_token_count.zip(result.generated_token_count),
        finish_reason: Some(finish_reason),
        ..Generation::text(result.generated_text)
    })
}

impl Backend for Watsonx {
    fn credentials(&self) -> Vec<CredentialOffer> {
        stored_credentials()
    }

    fn deployment_fields(&self) -> Vec<DeploymentField> {
        deployment_fields()
    }

    fn missing_fields(
        &self,
        d: &DeploymentView<'_>,
        _: Option<CredentialKind>,
    ) -> Vec<&'static str> {
        missing_params(d)
    }

    fn id(&self) -> &'static str {
        PROVIDER_ID
    }

    fn display_name(&self) -> &'static str {
        "IBM watsonx.ai"
    }

    fn regions(&self) -> Vec<ProviderRegion> {
        regions()
    }

    fn credentials_for(&self, key: &SecretValue) -> Option<ResolvedCredentials> {
        Some(bearer(key))
    }

    fn supported(&self) -> &'static [&'static str] {
        &SUPPORTED
    }

    fn serves_completions(&self) -> bool {
        false
    }

    fn renders_prompt(&self) -> bool {
        false
    }

    fn enforces_cap(&self) -> bool {
        false
    }

    fn reports_usage(&self) -> bool {
        true
    }

    fn generate<'a>(
        &'a self,
        rest: &'a Rest,
        attempt: &'a Attempt<'a>,
        job: Job<'a>,
    ) -> BoxFuture<'a, Result<Generation, UpstreamError>> {
        Box::pin(async move {
            let fields = chat_fields(&job)?;
            let answer = exchange(rest, attempt, job.model, Operation::Chat, fields).await?;
            let reply: ChatReply = serde_json::from_value(answer).map_err(|_| malformed())?;
            chat_generation(reply)
        })
    }

    fn serves_embeddings(&self) -> bool {
        true
    }

    fn embedding_params(&self, _model: &str) -> &'static [&'static str] {
        &EMBEDDING_PARAMS
    }

    /// `POST {base}/ml/v1/text/embeddings` of `{inputs, parameters, model_id, scope}` (ruling
    /// 189); the input tokens are `input_token_count`, the estimate when it is absent.
    fn embed<'a>(
        &'a self,
        rest: &'a Rest,
        attempt: &'a Attempt<'a>,
        job: EmbedJob<'a>,
    ) -> BoxFuture<'a, Result<Embedded, UpstreamError>> {
        Box::pin(async move {
            let count = job.texts.len();
            let mut parameters = Map::new();
            if let Some(value) = job.extra.get(PARAM_TRUNCATE_INPUT_TOKENS) {
                let tokens = value
                    .as_u64()
                    .filter(|tokens| *tokens > 0)
                    .ok_or_else(|| unexpressible(PROVIDER_ID, PARAM_TRUNCATE_INPUT_TOKENS))?;
                parameters.insert(PARAM_TRUNCATE_INPUT_TOKENS.to_owned(), json!(tokens));
            }
            let fields = Map::from_iter([
                ("inputs".to_owned(), json!(job.texts)),
                ("parameters".to_owned(), Value::Object(parameters)),
            ]);
            let answer = exchange(rest, attempt, job.model, Operation::Embeddings, fields).await?;
            let reply: EmbeddingReply = serde_json::from_value(answer).map_err(|_| malformed())?;
            if reply.results.len() != count
                || reply
                    .results
                    .iter()
                    .any(|result| result.embedding.is_empty())
            {
                return Err(malformed());
            }
            Ok(Embedded {
                vectors: reply
                    .results
                    .into_iter()
                    .map(|result| embeddings::Vector::Floats(result.embedding))
                    .collect(),
                prompt_tokens: reply.input_token_count,
            })
        })
    }
}

impl Backend for WatsonxText {
    fn credentials(&self) -> Vec<CredentialOffer> {
        stored_credentials()
    }

    fn deployment_fields(&self) -> Vec<DeploymentField> {
        deployment_fields()
    }

    fn missing_fields(
        &self,
        d: &DeploymentView<'_>,
        _: Option<CredentialKind>,
    ) -> Vec<&'static str> {
        missing_params(d)
    }

    fn id(&self) -> &'static str {
        TEXT_PROVIDER_ID
    }

    fn display_name(&self) -> &'static str {
        "IBM watsonx.ai text"
    }

    fn regions(&self) -> Vec<ProviderRegion> {
        regions()
    }

    fn credentials_for(&self, key: &SecretValue) -> Option<ResolvedCredentials> {
        Some(bearer(key))
    }

    fn supported(&self) -> &'static [&'static str] {
        &SUPPORTED
    }

    fn enforces_cap(&self) -> bool {
        false
    }

    fn reports_usage(&self) -> bool {
        true
    }

    fn generate<'a>(
        &'a self,
        rest: &'a Rest,
        attempt: &'a Attempt<'a>,
        job: Job<'a>,
    ) -> BoxFuture<'a, Result<Generation, UpstreamError>> {
        Box::pin(async move {
            let fields = generation_fields(&job);
            let answer = exchange(rest, attempt, job.model, Operation::Generation, fields).await?;
            let reply: GenerationReply = serde_json::from_value(answer).map_err(|_| malformed())?;
            text_generation(reply)
        })
    }
}

/// The watsonx provider as the gateway serves it: chat and embeddings over the prompt adapter,
/// joined with rerank and transcription (ruling 189).
pub fn ports(deps: RestDeps) -> ProviderPorts {
    adapter(deps.clone()).ports().join(services(deps).ports())
}

/// Rerank and transcription of watsonx.ai, the endpoint families beside chat (ruling 189).
pub fn services(deps: RestDeps) -> WatsonxServices {
    WatsonxServices {
        rest: Rest::new(deps),
    }
}

pub struct WatsonxServices {
    rest: Rest,
}

impl WatsonxServices {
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
                rerank: Some(Arc::clone(&adapter) as Arc<dyn RerankProvider>),
                audio: Some(Arc::clone(&adapter) as Arc<dyn AudioProvider>),
                ..FamilyPorts::default()
            },
            bound: adapter,
        }
    }

    /// The reference's rerank (`rerank/transformation.py:101-157`): `top_n` and
    /// `return_documents` under `parameters.return_options`, `max_tokens_per_doc` as
    /// `parameters.truncate_input_tokens`; any other field is refused before sending.
    async fn rerank_call(
        &self,
        call: Call<'_, rerank::Request>,
    ) -> Result<(rerank::Response, Usage), UpstreamError> {
        let d = call.deployment;
        let model = upstream_model_of(d.row, d.captured_model);
        let request = &call.request;
        if request.rank_fields.is_some()
            || request.max_chunks_per_doc.is_some()
            || !request.extra.is_empty()
        {
            return Err(unexpressible(PROVIDER_ID, "rerank_parameter"));
        }
        let inputs = request
            .documents
            .iter()
            .map(document_input)
            .collect::<Result<Vec<_>, _>>()?;
        if inputs.is_empty() {
            return Err(unexpressible(PROVIDER_ID, "rerank_without_documents"));
        }
        let mut return_options = Map::new();
        if let Some(top_n) = request.top_n {
            return_options.insert("top_n".to_owned(), json!(top_n));
        }
        if let Some(documents) = request.return_documents {
            return_options.insert("inputs".to_owned(), json!(documents));
        }
        let mut parameters = Map::new();
        if !return_options.is_empty() {
            parameters.insert("return_options".to_owned(), Value::Object(return_options));
        }
        if let Some(tokens) = request.max_tokens_per_doc {
            parameters.insert(PARAM_TRUNCATE_INPUT_TOKENS.to_owned(), json!(tokens));
        }
        let mut fields = Map::from_iter([
            ("query".to_owned(), json!(request.query)),
            ("inputs".to_owned(), Value::Array(inputs)),
        ]);
        if !parameters.is_empty() {
            fields.insert("parameters".to_owned(), Value::Object(parameters));
        }
        let documents = request.documents.len();
        let attempt = Attempt::of(&call);
        let answer = exchange(&self.rest, &attempt, &model, Operation::Rerank, fields).await?;
        let reply: RerankReply = serde_json::from_value(answer).map_err(|_| malformed())?;
        let results = reply
            .results
            .into_iter()
            .map(|item| rerank_result(item, documents))
            .collect::<Result<Vec<_>, _>>()?;
        let usage = match reply.input_token_count {
            Some(tokens) => Usage {
                input_uncached: tokens,
                requests: 1,
                usage_source: UsageSource::Upstream,
                ..Usage::default()
            },
            None => Usage {
                requests: 1,
                ..Usage::estimated()
            },
        };
        let id = reply
            .id
            .unwrap_or_else(|| self.rest.deps().ids.ulid().to_string().to_lowercase());
        let response = rerank::Response {
            id: Some(id),
            results,
            meta: Some(rerank::Meta {
                api_version: None,
                billed_units: Some(rerank::BilledUnits {
                    input_tokens: reply.input_token_count,
                    ..rerank::BilledUnits::default()
                }),
                extra: Extra::new(),
            }),
            extra: Extra::new(),
        };
        Ok((response, usage))
    }

    /// The reference's transcription (`audio_transcription/transformation.py:85-211`): the
    /// OpenAI multipart form with `model` and the scope as fields, the answer without its
    /// `model`, billed in the seconds it reports.
    async fn transcribe_call(
        &self,
        call: Call<'_, Upload<audio::TranscriptionRequest>>,
    ) -> Result<Outcome<audio::TranscriptionResponse, audio::TranscriptEvent>, UpstreamError> {
        let d = call.deployment;
        let model = upstream_model_of(d.row, d.captured_model).into_owned();
        let attempt = Attempt::of(&call);
        let Upload { fields, files } = call.request;
        let unsupported = fields.stream == Some(true)
            || fields.include.is_some()
            || fields.chunking_strategy.is_some()
            || fields.known_speaker_names.is_some()
            || fields.known_speaker_references.is_some()
            || !fields.extra.is_empty()
            || fields
                .response_format
                .as_deref()
                .is_some_and(|format| !TRANSCRIPTION_FORMATS.contains(&format));
        if unsupported || files.len() != 1 {
            return Err(unexpressible(PROVIDER_ID, "transcription_field"));
        }
        let url = target(&attempt, &model, Operation::Transcription)?;
        let boundary = format!(
            "litellm-{}",
            self.rest.deps().ids.ulid().to_string().to_lowercase()
        );
        let mut form = Form::new(&boundary).text("model", &model);
        for (name, value) in scope(&attempt, &model)? {
            if name == "model_id" {
                continue;
            }
            if let Some(id) = value.as_str() {
                form = form.text(&name, id);
            }
        }
        if let Some(language) = &fields.language {
            form = form.text("language", language);
        }
        if let Some(prompt) = &fields.prompt {
            form = form.text("prompt", prompt);
        }
        if let Some(format) = &fields.response_format {
            form = form.text("response_format", format);
        }
        if let Some(temperature) = fields.temperature {
            form = form.text("temperature", &temperature.to_string());
        }
        for granularity in fields.timestamp_granularities.iter().flatten() {
            form = form.text("timestamp_granularities", granularity);
        }
        for part in read_parts(files, &[AUDIO_PART], MAX_UPLOAD_BYTES).await? {
            form = form.file(&part);
        }
        let (content_type, body) = form.finish()?;
        let content_type = content_type
            .to_str()
            .map_err(|_| refused(UpstreamErrorClass::Server))?
            .to_owned();
        let request = Request {
            method: Method::POST,
            url,
            content_type: None,
            headers: vec![("content-type", content_type)],
            body,
        };
        let bytes = self
            .rest
            .exchange(&attempt, request, MAX_RESPONSE_BYTES)
            .await?;
        let mut response: audio::TranscriptionResponse =
            serde_json::from_slice(&bytes).map_err(|_| malformed())?;
        response.extra.remove("model");
        let usage = transcript_usage(ServiceUnits::Seconds, &response);
        Ok(Outcome::Complete(response, usage))
    }
}

/// A rerank document as the `{text}` input the vendor takes: a string, or an object holding only
/// a string `text`.
fn document_input(document: &Value) -> Result<Value, UpstreamError> {
    let text = match document {
        Value::String(text) => text,
        Value::Object(fields) => match (fields.len(), fields.get("text")) {
            (1, Some(Value::String(text))) => text,
            _ => return Err(unexpressible(PROVIDER_ID, "rerank_document")),
        },
        _ => return Err(unexpressible(PROVIDER_ID, "rerank_document")),
    };
    Ok(json!({ "text": text }))
}

/// One result of the vendor's answer: its `index` must name a sent document, an `input` string
/// is the document's `{text}`.
fn rerank_result(
    item: RerankItem,
    documents: usize,
) -> Result<rerank::RerankResult, UpstreamError> {
    let index = usize::try_from(item.index).map_err(|_| malformed())?;
    if index >= documents {
        return Err(malformed());
    }
    let document = match item.input {
        None => None,
        Some(Value::String(text)) => Some(json!({ "text": text })),
        Some(object @ Value::Object(_)) => Some(object),
        Some(_) => return Err(malformed()),
    };
    Ok(rerank::RerankResult {
        index: item.index,
        relevance_score: item.score,
        document,
        extra: Extra::new(),
    })
}

impl Provider for WatsonxServices {
    fn id(&self) -> ProviderId {
        ProviderId(PROVIDER_ID.to_owned())
    }

    fn credentials_for(&self, key: &SecretValue) -> Option<ResolvedCredentials> {
        Some(bearer(key))
    }

    fn capabilities(&self, _: &DeploymentView<'_>) -> Capabilities {
        let native = ProtocolSet::EMPTY
            .with(Protocol::Rerank)
            .with(Protocol::Transcription);
        Capabilities {
            native,
            params: ParamMatrix::default(),
            usage_source: native
                .iter()
                .map(|protocol| (protocol, UsageSource::Upstream))
                .collect(),
            max_batch: None,
            tokenizer: None,
            count_tokens_native: false,
            assistant_prefill: false,
        }
    }
}

impl RerankProvider for WatsonxServices {
    fn rerank<'a>(&'a self, call: Call<'a, rerank::Request>) -> UnaryResult<'a, rerank::Response> {
        Box::pin(self.rerank_call(call))
    }
}

impl AudioProvider for WatsonxServices {
    fn transcribe<'a>(
        &'a self,
        call: Call<'a, Upload<audio::TranscriptionRequest>>,
    ) -> CallResult<'a, audio::TranscriptionResponse, audio::TranscriptEvent> {
        Box::pin(self.transcribe_call(call))
    }

    fn translate<'a>(
        &'a self,
        _: Call<'a, Upload<audio::TranslationRequest>>,
    ) -> UnaryResult<'a, audio::TranscriptionResponse> {
        Box::pin(std::future::ready(Err(unexpressible(
            PROVIDER_ID,
            "translation",
        ))))
    }

    fn speech<'a>(&'a self, _: Call<'a, audio::SpeechRequest>) -> CallResult<'a, Bytes, Bytes> {
        Box::pin(std::future::ready(Err(unexpressible(
            PROVIDER_ID,
            "speech",
        ))))
    }
}

const fn unbounded(unit: &'static str, reason: &'static str) -> Unboundable {
    Unboundable { unit, reason }
}

impl CostBoundProvider for WatsonxServices {
    /// Rerank is billed in input tokens, bounded by the catalog context window of every document;
    /// a transcription in audio seconds, bounded by the audio the pipeline measured. The price of
    /// the unit is checked first (ruling 118); the catalog prices no watsonx rerank model, so one
    /// is refused at admission unless the deployment's price override names it.
    fn bound(
        &self,
        d: &DeploymentView<'_>,
        req: &FrozenRequest,
        price: &PriceVersion,
    ) -> Result<UpperBound, Unboundable> {
        let model = upstream_model_of(d.row, d.captured_model);
        let deps = self.rest.deps();
        let entry = deps
            .prices
            .model_for(price, d.row, &self.id(), &model, req.priced_at)
            .ok_or(unbounded("cost", PRICE_MISSING))?;
        let ctx = PricingContext {
            at: deps.clock.now(),
            explicit_cache: false,
            price_version: *price,
        };
        let prices = &entry.lowered.prices;
        let adjustments = &entry.lowered.adjustments;
        let usage = match &req.body {
            FrozenBody::Media(MediaBody::Rerank(request)) => {
                let billed = BilledUnits::of(&Usage::estimated()).input_tokens();
                require_prices(prices, adjustments, &billed, &ctx)?;
                let window = entry
                    .capabilities
                    .max_input_tokens
                    .ok_or(unbounded("input_uncached", "missing_input"))?;
                let documents = u64::try_from(request.documents.len())
                    .unwrap_or(u64::MAX)
                    .max(1);
                Usage {
                    requests: 1,
                    input_uncached: window
                        .checked_mul(documents)
                        .ok_or(unbounded("input_uncached", "overflow"))?,
                    ..Usage::estimated()
                }
            }
            FrozenBody::Media(body @ MediaBody::Transcription(_)) => {
                let billed =
                    BilledUnits::of(&Usage::estimated()).service(ServiceUnit::AudioInSeconds);
                require_prices(prices, adjustments, &billed, &ctx)?;
                let mut usage = Usage {
                    requests: 1,
                    ..Usage::estimated()
                };
                usage.service.insert(
                    ServiceUnit::AudioInSeconds,
                    unit_upper_bound(BoundUnit::AudioInSeconds, &bound_inputs(body))?,
                );
                usage
            }
            _ => return Err(unbounded("cost", "protocol_not_served")),
        };
        price_upper_bound(prices, adjustments, &usage, &ctx)
    }
}
