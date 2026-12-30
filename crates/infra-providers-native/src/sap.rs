//! SAP AI Core generative AI hub, orchestration service. Evidence is the reference gateway
//! (`litellm/llms/sap/chat/transformation.py` and `credentials.py`, read 2026-11-27, not recorded):
//! `POST {orchestration deployment}/v2/completion` with the body
//! `{config: {modules: {prompt_templating: {prompt: {template}, model: {name, params, version}}}}}`,
//! the answer under `final_result` in the chat completion shape, and the headers
//! `Authorization: Bearer`, `AI-Resource-Group` and `AI-Client-Type`. The deployment's base URL is
//! the orchestration deployment's URL, set by an administrator: the reference's discovery of it
//! through `/lm/deployments` is not done, so nothing but the stored credential's token endpoint is
//! contacted besides that URL. The resource group is the deployment's `resource_group` parameter,
//! `default` when it names none. Text chat only: messages whose content is not text, tools,
//! `response_format`, `n`, the reference's fallback modules, masking, filtering and grounding
//! modules, and streaming are refused before sending. An answer that carries tool calls or
//! anything but one text choice is a failure. The output cap is not treated as enforced, the
//! vendor page was not read. Embeddings [协调方按推荐裁定 2026-12-07：ruling 153] are
//! `/v2/embeddings` (`embed`).
//!
//! Cost bound evidence (read 2026-12-11): the vendor page
//! https://help.sap.com/docs/sap-ai-core/sap-ai-core-service-guide/consume-generative-ai-models-using-sap-ai-core
//! returns no readable content without JavaScript, no other vendor source was found: no public
//! evidence that the orchestration service enforces the cap (matrix unverified).

use std::sync::Arc;

use futures_util::future::BoxFuture;
use http::Method;
use litellm_domain::credential::CredentialKind;
use litellm_domain::router::UpstreamErrorClass;
use litellm_ports::provider::{
    CredentialOffer, DeploymentField, Need, ResolvedCredentials, UpstreamError,
};
use litellm_protocol::chat;
use litellm_util::secret::SecretValue;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::prompt::text_of;
use crate::rest::{
    Attempt, Backend, EmbedJob, Embedded, Generation, Job, MAX_RESPONSE_BYTES, PromptAdapter,
    Request, Rest, RestDeps, header_credentials, json_of, malformed, model_url, openai_vectors,
    refused, unexpressible,
};

pub const PROVIDER_ID: &str = "sap";
/// Deployment parameter: the AI Core resource group the orchestration deployment lives in.
pub const PARAM_RESOURCE_GROUP: &str = "resource_group";
const DEFAULT_RESOURCE_GROUP: &str = "default";
const MODEL_VERSION: &str = "latest";
const CLIENT_TYPE: &str = "LiteLLM";
const JSON: &str = "application/json";
const ROLES: [&str; 3] = ["system", "user", "assistant"];
const FINISH_REASONS: [&str; 3] = ["stop", "length", "content_filter"];
/// The embeddings parameters: the input `type` (reference `EmbeddingInput`).
const EMBED_PARAMS: [&str; 1] = ["type"];
const INPUT_TYPES: [&str; 3] = ["text", "document", "query"];
const SUPPORTED: [&str; 5] = [
    "max_tokens",
    "max_completion_tokens",
    "temperature",
    "top_p",
    "stop",
];

#[derive(Deserialize)]
struct Reply {
    final_result: FinalResult,
}

#[derive(Deserialize)]
struct FinalResult {
    choices: Vec<Choice>,
    #[serde(default)]
    usage: Option<Usage>,
}

#[derive(Deserialize)]
struct Choice {
    message: Message,
    #[serde(default)]
    finish_reason: Option<String>,
}

#[derive(Deserialize)]
struct Message {
    content: Option<String>,
    #[serde(default)]
    tool_calls: Option<Vec<Value>>,
    #[serde(default)]
    function_call: Option<Value>,
}

#[derive(Deserialize)]
struct Usage {
    prompt_tokens: Option<u64>,
    completion_tokens: Option<u64>,
}

struct Sap;

pub fn adapter(deps: RestDeps) -> PromptAdapter {
    PromptAdapter::new(deps, Arc::new(Sap))
}

fn template(messages: &[chat::Message]) -> Result<Vec<Value>, UpstreamError> {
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

fn model_params(job: &Job<'_>) -> Map<String, Value> {
    let sampling = &job.sampling;
    let mut params = Map::new();
    if let Some(cap) = sampling.cap {
        params.insert("max_tokens".to_owned(), json!(cap));
    }
    if let Some(temperature) = sampling.temperature {
        params.insert("temperature".to_owned(), json!(temperature));
    }
    if let Some(top_p) = sampling.top_p {
        params.insert("top_p".to_owned(), json!(top_p));
    }
    if !sampling.stop.is_empty() {
        params.insert("stop".to_owned(), json!(sampling.stop));
    }
    params
}

fn body(job: &Job<'_>) -> Result<Value, UpstreamError> {
    Ok(json!({
        "config": {"modules": {"prompt_templating": {
            "prompt": {"template": template(job.messages)?},
            "model": {"name": job.model, "params": model_params(job), "version": MODEL_VERSION},
        }}}
    }))
}

fn generation(reply: Reply) -> Result<Generation, UpstreamError> {
    let mut choices = reply.final_result.choices.into_iter();
    let (Some(choice), None) = (choices.next(), choices.next()) else {
        return Err(malformed());
    };
    let message = choice.message;
    if message.function_call.is_some() || message.tool_calls.is_some_and(|calls| !calls.is_empty())
    {
        tracing::debug!("sap_answer_with_tool_calls");
        return Err(malformed());
    }
    let finish_reason = match choice.finish_reason.as_deref() {
        None => None,
        Some(reason) => Some(
            *FINISH_REASONS
                .iter()
                .find(|known| **known == reason)
                .ok_or_else(malformed)?,
        ),
    };
    let tokens = reply
        .final_result
        .usage
        .and_then(|usage| usage.prompt_tokens.zip(usage.completion_tokens));
    Ok(Generation {
        tokens,
        finish_reason,
        ..Generation::text(message.content.ok_or_else(malformed)?)
    })
}

impl Backend for Sap {
    fn credentials(&self) -> Vec<CredentialOffer> {
        vec![
            CredentialOffer::of(CredentialKind::OauthClientCredentials),
            CredentialOffer::access_token(),
        ]
    }

    fn deployment_fields(&self) -> Vec<DeploymentField> {
        vec![DeploymentField::text(PARAM_RESOURCE_GROUP, Need::Optional)]
    }

    fn id(&self) -> &'static str {
        PROVIDER_ID
    }

    fn display_name(&self) -> &'static str {
        "SAP Generative AI Hub"
    }

    fn credentials_for(&self, key: &SecretValue) -> Option<ResolvedCredentials> {
        Some(header_credentials(
            "authorization",
            format!("Bearer {}", key.expose()),
        ))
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
            let bytes = orchestration(rest, attempt, "completion", &body(&job)?).await?;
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

    /// `POST {orchestration deployment}/v2/embeddings` (reference `sap/embed/transformation.py`)
    /// of `{config: {modules: {embeddings: {model: {name, version, params}}}}, input: {text,
    /// type}}`, with the headers of chat, answered under `final_result` in the OpenAI shape. The
    /// reference lists `encoding_format` (and `dimensions` for `text-embedding-3`) but never sends
    /// them, so they are refused here; the input `type` is the request's `type` key. Masking and
    /// the reference's per-call `version`, timeout and retry fields are not carried.
    fn embed<'a>(
        &'a self,
        rest: &'a Rest,
        attempt: &'a Attempt<'a>,
        job: EmbedJob<'a>,
    ) -> BoxFuture<'a, Result<Embedded, UpstreamError>> {
        Box::pin(async move {
            let count = job.texts.len();
            let mut input = Map::from_iter([("text".to_owned(), json!(job.texts))]);
            if let Some(value) = job.extra.get("type") {
                let kind = value
                    .as_str()
                    .filter(|kind| INPUT_TYPES.contains(kind))
                    .ok_or_else(|| unexpressible(PROVIDER_ID, "type"))?;
                input.insert("type".to_owned(), json!(kind));
            }
            let body = json!({
                "config": {"modules": {"embeddings": {"model": {
                    "name": job.model, "version": MODEL_VERSION, "params": {}
                }}}},
                "input": input,
            });
            let bytes = orchestration(rest, attempt, "embeddings", &body).await?;
            let reply = json_of(&bytes)?;
            let data = reply
                .pointer("/final_result/data")
                .and_then(Value::as_array)
                .ok_or_else(malformed)?;
            Ok(Embedded {
                vectors: openai_vectors(data, count)?,
                prompt_tokens: reply
                    .pointer("/final_result/usage/prompt_tokens")
                    .and_then(Value::as_u64),
            })
        })
    }
}

/// `POST {orchestration deployment}/v2/{route}` of `body` with the deployment's resource group.
async fn orchestration(
    rest: &Rest,
    attempt: &Attempt<'_>,
    route: &str,
    body: &Value,
) -> Result<bytes::Bytes, UpstreamError> {
    let resource_group = attempt
        .deployment
        .provider_params
        .get(PARAM_RESOURCE_GROUP)
        .map_or(DEFAULT_RESOURCE_GROUP, String::as_str);
    if resource_group.is_empty() {
        tracing::error!("sap_deployment_with_an_empty_resource_group");
        return Err(refused(UpstreamErrorClass::Server));
    }
    let request = Request {
        method: Method::POST,
        url: model_url(attempt.deployment.base_url, &["v2", route])?,
        content_type: Some(JSON),
        headers: vec![
            ("ai-resource-group", resource_group.to_owned()),
            ("ai-client-type", CLIENT_TYPE.to_owned()),
        ],
        body: serde_json::to_vec(body)
            .map_err(|_| refused(UpstreamErrorClass::Server))?
            .into(),
    };
    rest.exchange(attempt, request, MAX_RESPONSE_BYTES).await
}
