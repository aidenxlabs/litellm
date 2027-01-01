//! OCI Generative AI chat. Evidence is the reference gateway (`litellm/llms/oci/chat/transformation.py`,
//! `generic.py`, `cohere.py` and `common_utils.py`, read 2026-11-28, not recorded):
//! `POST {inference host}/20231130/actions/chat` signed with the OCI HTTP signature
//! (`rsa-sha256`) of an `oci_api_key` credential, the body
//! `{compartmentId, servingMode, chatRequest}` with `chatRequest` in the `GENERIC` shape (messages
//! of text parts) or, for a `cohere.*` model, the `COHERE` shape (`message`, `chatHistory`,
//! `preambleOverride`), and the answer under `chatResponse`. The compartment is the deployment's
//! `compartment_id` parameter, the serving mode its `serving_mode` (`ON_DEMAND`, default, or
//! `DEDICATED` with `endpoint_id`, default the model). The request is signed only for an endpoint
//! this adapter may sign for: an organization's endpoint must be an official
//! `inference.generativeai.<region>.oci.<realm domain>` host over https without port or user
//! information, in the region its `region` parameter names when it names one, and a gateway-wide
//! deployment's own endpoint (set by an administrator, never by a client) is signed as it is. A
//! credential must be an OCI identity: a client key, a missing credential and the host's own
//! identity are refused. NOT implemented: streaming, tools and tool results, images, `n`, `seed`,
//! `response_format`, reasoning effort and the reference's region discovery. Embeddings
//! [协调方按推荐裁定 2026-12-07：ruling 153] are `/20231130/actions/embedText` (`embed`). An answer
//! with tool calls, non-text parts or a finish reason other than `COMPLETE` and `MAX_TOKENS` is a
//! failure, where the reference maps any other reason to a stop. A call with no output cap is sent
//! the reference's default cap. `maxCompletionTokens` is used for `openai.*` models other than
//! `openai.gpt-oss*`, the reference also consults the catalog's reasoning flag, which is not done
//! here. The cap is not treated as enforced.
//!
//! Cost bound evidence (read 2026-12-11; the API reference pages at docs.oracle.com render nothing
//! without JavaScript, so the source is the vendor's own SDK,
//! https://github.com/oracle/oci-python-sdk `generic_chat_request.py` and
//! `cohere_chat_request.py`): `maxTokens` "The maximum number of tokens that can be generated per
//! output sequence. ... For on-demand inferencing, the response length is capped at 4,000 tokens
//! for each run." (the Cohere shape: "The maximum number of output tokens that the model will
//! generate for the response."), `maxCompletionTokens` "An upper bound for the number of tokens
//! that can be generated for a completion, including visible output tokens and reasoning tokens."
//! The cap stays not enforced (matrix unverified): reasoning in `maxTokens` is undeclared, and a
//! call without a cap is sent `DEFAULT_CAP`, which the shared bound does not read.

use std::sync::Arc;

use futures_util::future::BoxFuture;
use http::Method;
use litellm_domain::credential::CredentialKind;
use litellm_domain::router::UpstreamErrorClass;
use litellm_ports::provider::{
    CredentialOffer, DeploymentField, DeploymentView, Need, ProviderRegion, ResolvedCredentials,
    UpstreamError,
};
use litellm_protocol::chat;
use litellm_util::secret::SecretValue;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::prompt::text_of;
use crate::rest::{
    Attempt, Backend, EmbedJob, Embedded, Generation, Job, MAX_RESPONSE_BYTES, PromptAdapter,
    Request, Rest, RestDeps, Signing, float_vectors, json_of, malformed, model_url, refused,
    unexpressible,
};

pub const PROVIDER_ID: &str = "oci";
/// Deployment parameter: the compartment the call is made in.
pub const PARAM_COMPARTMENT_ID: &str = "compartment_id";
/// Deployment parameter: `ON_DEMAND` (default) or `DEDICATED`.
pub const PARAM_SERVING_MODE: &str = "serving_mode";
/// Deployment parameter: the dedicated endpoint, default the upstream model.
pub const PARAM_ENDPOINT_ID: &str = "endpoint_id";
/// Deployment parameter: the region an organization's endpoint must be in.
pub const PARAM_REGION: &str = "region";
const SERVICE: &str = "generativeai";
const JSON: &str = "application/json";
const API_VERSION: &str = "20231130";
const HOST_PREFIX: &str = "inference.generativeai.";
const DEFAULT_CAP: u64 = 4096;
const MAX_REGION_BYTES: usize = 32;
const MAX_FIELD_BYTES: usize = 512;
const ON_DEMAND: &str = "ON_DEMAND";
const DEDICATED: &str = "DEDICATED";
const COHERE_VENDOR: &str = "cohere";
const ROLES: [&str; 3] = ["system", "user", "assistant"];
const REALM_DOMAINS: [&str; 19] = [
    "oraclecloud.com",
    "oraclegovcloud.com",
    "oraclegovcloud.uk",
    "oraclecloud8.com",
    "oraclecloud9.com",
    "oraclecloud10.com",
    "oraclecloud14.com",
    "oraclecloud15.com",
    "oraclecloud.eu",
    "oraclecloud20.com",
    "oraclecloud21.com",
    "oraclecloud23.com",
    "oraclecloud24.com",
    "oraclecloud26.com",
    "oraclecloud29.com",
    "oraclecloud35.com",
    "oraclecloud42.com",
    "oraclecloud51.com",
    "oraclecloud52.com",
];
/// The embeddings parameters (reference `OCIEmbedConfig`): `dimensions` and the vendor's
/// `input_type` and `truncate`.
const EMBED_PARAMS: [&str; 3] = ["dimensions", "input_type", "truncate"];
/// Texts per `embedText` call (reference `OCI_EMBED_BATCH_LIMIT`).
const EMBED_MAX_BATCH: usize = 96;
const DEFAULT_TRUNCATE: &str = "END";
const TRUNCATIONS: [&str; 3] = ["NONE", "START", "END"];
const INPUT_TYPES: [(&str, &str); 4] = [
    ("search_document", "SEARCH_DOCUMENT"),
    ("search_query", "SEARCH_QUERY"),
    ("classification", "CLASSIFICATION"),
    ("clustering", "CLUSTERING"),
];
const SUPPORTED: [&str; 5] = [
    "max_tokens",
    "max_completion_tokens",
    "temperature",
    "top_p",
    "stop",
];

#[derive(Deserialize)]
struct Reply {
    #[serde(rename = "chatResponse")]
    chat_response: ChatResponse,
    #[serde(default)]
    error: Option<Value>,
}

#[derive(Deserialize)]
struct ChatResponse {
    #[serde(default)]
    choices: Option<Vec<Choice>>,
    #[serde(default)]
    text: Option<String>,
    #[serde(default, rename = "finishReason")]
    finish_reason: Option<String>,
    #[serde(default, rename = "toolCalls")]
    tool_calls: Option<Vec<Value>>,
    #[serde(default)]
    usage: Option<Usage>,
}

#[derive(Deserialize)]
struct Choice {
    message: Option<Message>,
    #[serde(default, rename = "finishReason")]
    finish_reason: Option<String>,
}

#[derive(Deserialize)]
struct Message {
    #[serde(default)]
    content: Option<Vec<Part>>,
    #[serde(default, rename = "toolCalls")]
    tool_calls: Option<Vec<Value>>,
}

#[derive(Deserialize)]
struct Part {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    text: Option<String>,
}

#[derive(Deserialize)]
struct Usage {
    #[serde(rename = "promptTokens")]
    prompt: Option<u64>,
    #[serde(rename = "completionTokens")]
    completion: Option<u64>,
}

struct Oci;

pub fn adapter(deps: RestDeps) -> PromptAdapter {
    PromptAdapter::new(deps, Arc::new(Oci))
}

fn valid_region(region: &str) -> bool {
    let bytes = region.as_bytes();
    let (Some(first), Some(last)) = (bytes.first(), bytes.last()) else {
        return false;
    };
    region.len() <= MAX_REGION_BYTES
        && first.is_ascii_lowercase()
        && (last.is_ascii_lowercase() || last.is_ascii_digit())
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || *byte == b'-')
}

/// The region of an `inference.generativeai.<region>.oci.<realm domain>` host.
fn region_of_host(host: &str) -> Option<&str> {
    let rest = host.strip_prefix(HOST_PREFIX)?;
    REALM_DOMAINS
        .iter()
        .find_map(|domain| rest.strip_suffix(domain)?.strip_suffix(".oci."))
        .filter(|region| valid_region(region))
}

/// Whether a signature may be made for the endpoint of `d`. An organization's endpoint must be an
/// official https host in the region it names.
fn signable(d: &DeploymentView<'_>) -> bool {
    if d.row.owner_org.is_none() {
        return true;
    }
    let url = d.base_url;
    let official = url.scheme() == "https"
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none();
    let Some(region) = url.host_str().and_then(region_of_host) else {
        return false;
    };
    let named = d.provider_params.get(PARAM_REGION).map(String::as_str);
    official && named.is_none_or(|named| named == region)
}

fn field<'a>(d: &'a DeploymentView<'_>, name: &str) -> Option<&'a str> {
    d.provider_params
        .get(name)
        .map(String::as_str)
        .filter(|value| !value.is_empty() && value.len() <= MAX_FIELD_BYTES)
}

fn serving_mode(d: &DeploymentView<'_>, model: &str) -> Option<Value> {
    match d
        .provider_params
        .get(PARAM_SERVING_MODE)
        .map(String::as_str)
    {
        None | Some(ON_DEMAND) => Some(json!({"servingType": ON_DEMAND, "modelId": model})),
        Some(DEDICATED) => {
            let endpoint = match d.provider_params.get(PARAM_ENDPOINT_ID) {
                None => model,
                Some(_) => field(d, PARAM_ENDPOINT_ID)?,
            };
            Some(json!({"servingType": DEDICATED, "endpointId": endpoint}))
        }
        Some(_) => None,
    }
}

fn is_cohere(model: &str) -> bool {
    model
        .split('.')
        .next()
        .is_some_and(|vendor| vendor.eq_ignore_ascii_case(COHERE_VENDOR))
}

fn cap_key(model: &str) -> &'static str {
    let lowered = model.to_ascii_lowercase();
    if lowered.starts_with("openai.") && !lowered.starts_with("openai.gpt-oss") {
        "maxCompletionTokens"
    } else {
        "maxTokens"
    }
}

fn text(message: &chat::Message) -> Result<String, UpstreamError> {
    if !ROLES.contains(&message.role.as_str()) || message.tool_calls.is_some() {
        return Err(unexpressible(PROVIDER_ID, "message_role"));
    }
    text_of(message).map_err(|_| unexpressible(PROVIDER_ID, "message_content"))
}

fn sampling(
    job: &Job<'_>,
    cap_key: &str,
    stop_key: &str,
) -> Result<Map<String, Value>, UpstreamError> {
    let sampling = &job.sampling;
    let cap = sampling.cap.unwrap_or(DEFAULT_CAP);
    if cap == 0 {
        return Err(unexpressible(PROVIDER_ID, "max_tokens"));
    }
    let mut params = Map::new();
    params.insert(cap_key.to_owned(), json!(cap));
    if let Some(temperature) = sampling.temperature {
        params.insert("temperature".to_owned(), json!(temperature));
    }
    if let Some(top_p) = sampling.top_p {
        params.insert("topP".to_owned(), json!(top_p));
    }
    if !sampling.stop.is_empty() {
        params.insert(stop_key.to_owned(), json!(sampling.stop));
    }
    Ok(params)
}

fn generic_request(job: &Job<'_>) -> Result<Value, UpstreamError> {
    let messages = job
        .messages
        .iter()
        .map(|message| {
            let role = message.role.as_str().to_ascii_uppercase();
            Ok(json!({"role": role, "content": [{"type": "TEXT", "text": text(message)?}]}))
        })
        .collect::<Result<Vec<Value>, UpstreamError>>()?;
    let mut request = sampling(job, cap_key(job.model), "stop")?;
    request.insert("apiFormat".to_owned(), json!("GENERIC"));
    request.insert("messages".to_owned(), Value::Array(messages));
    Ok(Value::Object(request))
}

fn cohere_request(job: &Job<'_>) -> Result<Value, UpstreamError> {
    let last_user = job
        .messages
        .iter()
        .rposition(|message| message.role == "user")
        .ok_or_else(|| unexpressible(PROVIDER_ID, "no_user_message"))?;
    let mut history = Vec::new();
    let mut system = Vec::new();
    let mut current = String::new();
    for (index, message) in job.messages.iter().enumerate() {
        let body = text(message)?;
        match message.role.as_str() {
            "system" => system.push(body),
            _ if index == last_user => current = body,
            "user" => history.push(json!({"role": "USER", "message": body})),
            _ => history.push(json!({"role": "CHATBOT", "message": body})),
        }
    }
    let mut request = sampling(job, "maxTokens", "stopSequences")?;
    request.insert("apiFormat".to_owned(), json!("COHERE"));
    request.insert("message".to_owned(), json!(current));
    request.insert("chatHistory".to_owned(), Value::Array(history));
    let preamble = system.join("\n");
    if !preamble.is_empty() {
        request.insert("preambleOverride".to_owned(), json!(preamble));
    }
    Ok(Value::Object(request))
}

fn finish_reason(raw: Option<&str>) -> Result<Option<&'static str>, UpstreamError> {
    match raw {
        None => Ok(None),
        Some("COMPLETE") => Ok(Some("stop")),
        Some("MAX_TOKENS") => Ok(Some("length")),
        Some(_) => Err(malformed()),
    }
}

fn generic_text(message: Option<Message>) -> Result<String, UpstreamError> {
    let message = message.ok_or_else(malformed)?;
    if message.tool_calls.is_some_and(|calls| !calls.is_empty()) {
        tracing::debug!("oci_answer_with_tool_calls");
        return Err(malformed());
    }
    message
        .content
        .ok_or_else(malformed)?
        .into_iter()
        .map(|part| match (part.kind.as_str(), part.text) {
            ("TEXT", Some(text)) => Ok(text),
            _ => Err(malformed()),
        })
        .collect()
}

fn generation(reply: Reply) -> Result<Generation, UpstreamError> {
    if reply.error.is_some_and(|error| !error.is_null()) {
        return Err(malformed());
    }
    let response = reply.chat_response;
    let tokens = response
        .usage
        .and_then(|usage| usage.prompt.zip(usage.completion));
    let (text, raw_finish) = match response.choices {
        Some(choices) => {
            let mut choices = choices.into_iter();
            let (Some(choice), None) = (choices.next(), choices.next()) else {
                return Err(malformed());
            };
            (generic_text(choice.message)?, choice.finish_reason)
        }
        None => {
            if response.tool_calls.is_some_and(|calls| !calls.is_empty()) {
                tracing::debug!("oci_answer_with_tool_calls");
                return Err(malformed());
            }
            (response.text.ok_or_else(malformed)?, response.finish_reason)
        }
    };
    Ok(Generation {
        tokens,
        finish_reason: finish_reason(raw_finish.as_deref())?,
        ..Generation::text(text)
    })
}

impl Backend for Oci {
    fn credentials(&self) -> Vec<CredentialOffer> {
        vec![CredentialOffer::of(CredentialKind::OciApiKey)]
    }

    fn deployment_fields(&self) -> Vec<DeploymentField> {
        vec![
            DeploymentField::text(PARAM_COMPARTMENT_ID, Need::Required),
            DeploymentField::choice(PARAM_SERVING_MODE, &[ON_DEMAND, DEDICATED], Need::Optional),
            DeploymentField::text(PARAM_ENDPOINT_ID, Need::Optional),
        ]
    }

    fn id(&self) -> &'static str {
        PROVIDER_ID
    }

    fn display_name(&self) -> &'static str {
        "Oracle Cloud Infrastructure (OCI)"
    }

    fn regions(&self) -> Vec<ProviderRegion> {
        vec![ProviderRegion {
            id: "regional".to_owned(),
            name: "Regional".to_owned(),
            base_url: "https://inference.generativeai.{region}.oci.oraclecloud.com".to_owned(),
        }]
    }

    fn credentials_for(&self, _: &SecretValue) -> Option<ResolvedCredentials> {
        None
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
            let (compartment, mode) = target(attempt, job.model)?;
            let chat_request = if is_cohere(job.model) {
                cohere_request(&job)?
            } else {
                generic_request(&job)?
            };
            let body = json!({
                "compartmentId": compartment,
                "servingMode": mode,
                "chatRequest": chat_request,
            });
            let bytes = signed_action(rest, attempt, "chat", &body).await?;
            let reply: Reply = serde_json::from_value(json_of(&bytes)?).map_err(|_| malformed())?;
            generation(reply)
        })
    }

    fn serves_embeddings(&self) -> bool {
        true
    }

    fn embedding_params(&self, _model: &str) -> &'static [&'static str] {
        &EMBED_PARAMS
    }

    fn embedding_batch(&self, _model: &str) -> Option<usize> {
        Some(EMBED_MAX_BATCH)
    }

    /// `POST {base}/20231130/actions/embedText` (reference `oci/embed/transformation.py`),
    /// signed and scoped like chat: `{compartmentId, servingMode, inputs, truncate}` with
    /// `dimensions` as `outputDimensions` and the request's `input_type` (the OpenAI style lower
    /// case names or the vendor's) as `inputType`. The input tokens are the sum of
    /// `inputTextTokenCounts`, else `usage.promptTokens`; with neither the call settles on the
    /// gateway's estimate, where the reference reports zero.
    fn embed<'a>(
        &'a self,
        rest: &'a Rest,
        attempt: &'a Attempt<'a>,
        job: EmbedJob<'a>,
    ) -> BoxFuture<'a, Result<Embedded, UpstreamError>> {
        Box::pin(async move {
            let (compartment, mode) = target(attempt, job.model)?;
            let count = job.texts.len();
            let mut body = Map::from_iter([
                ("compartmentId".to_owned(), json!(compartment)),
                ("servingMode".to_owned(), mode),
                ("inputs".to_owned(), json!(job.texts)),
            ]);
            let truncate = match job.extra.get("truncate") {
                None => DEFAULT_TRUNCATE,
                Some(value) => value
                    .as_str()
                    .filter(|choice| TRUNCATIONS.contains(choice))
                    .ok_or_else(|| unexpressible(PROVIDER_ID, "truncate"))?,
            };
            body.insert("truncate".to_owned(), json!(truncate));
            if let Some(value) = job.extra.get("input_type") {
                body.insert("inputType".to_owned(), json!(input_type(value)?));
            }
            if let Some(dimensions) = job.dimensions {
                body.insert("outputDimensions".to_owned(), json!(dimensions));
            }
            let bytes = signed_action(rest, attempt, "embedText", &Value::Object(body)).await?;
            let reply = json_of(&bytes)?;
            let vectors = float_vectors(reply.get("embeddings").ok_or_else(malformed)?, count)?;
            let prompt_tokens = match reply.get("inputTextTokenCounts") {
                Some(Value::Array(counts)) => counts.iter().try_fold(0u64, |sum, tokens| {
                    tokens.as_u64().and_then(|tokens| sum.checked_add(tokens))
                }),
                _ => reply.pointer("/usage/promptTokens").and_then(Value::as_u64),
            };
            Ok(Embedded {
                vectors,
                prompt_tokens,
            })
        })
    }
}

/// The OCI `inputType` of a request's `input_type`: the reference's four lower case names, or the
/// vendor's own upper case ones.
fn input_type(value: &Value) -> Result<&'static str, UpstreamError> {
    let name = value
        .as_str()
        .ok_or_else(|| unexpressible(PROVIDER_ID, "input_type"))?;
    INPUT_TYPES
        .iter()
        .find(|(lower, upper)| *lower == name || *upper == name)
        .map(|(_, upper)| *upper)
        .ok_or_else(|| unexpressible(PROVIDER_ID, "input_type"))
}

/// The compartment and serving mode of a call that may be signed: an OCI identity, an endpoint
/// this adapter may sign for and a configured compartment.
fn target(attempt: &Attempt<'_>, model: &str) -> Result<(String, Value), UpstreamError> {
    if !matches!(attempt.credentials, ResolvedCredentials::OciSignature(_)) {
        tracing::error!("oci_call_without_an_oci_identity");
        return Err(refused(UpstreamErrorClass::Auth));
    }
    let d = attempt.deployment;
    if !signable(d) {
        tracing::error!(deployment = %d.row.id, "oci_endpoint_is_not_signable");
        return Err(refused(UpstreamErrorClass::Server));
    }
    let (Some(compartment), Some(mode)) = (field(d, PARAM_COMPARTMENT_ID), serving_mode(d, model))
    else {
        tracing::error!(deployment = %d.row.id, "oci_deployment_is_misconfigured");
        return Err(refused(UpstreamErrorClass::Server));
    };
    Ok((compartment.to_owned(), mode))
}

/// The signed `POST {base}/20231130/actions/{action}` of `body`.
async fn signed_action(
    rest: &Rest,
    attempt: &Attempt<'_>,
    action: &str,
    body: &Value,
) -> Result<bytes::Bytes, UpstreamError> {
    let d = attempt.deployment;
    let request = Request {
        method: Method::POST,
        url: model_url(d.base_url, &[API_VERSION, "actions", action])?,
        content_type: Some(JSON),
        headers: Vec::new(),
        body: serde_json::to_vec(body)
            .map_err(|_| refused(UpstreamErrorClass::Server))?
            .into(),
    };
    let signing = Signing {
        service: SERVICE,
        region: d
            .base_url
            .host_str()
            .and_then(region_of_host)
            .unwrap_or_default()
            .to_owned(),
    };
    rest.exchange_signed(attempt, request, signing, MAX_RESPONSE_BYTES)
        .await
}
