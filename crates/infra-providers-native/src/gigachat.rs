//! GigaChat chat. Evidence is the reference gateway (`litellm/llms/gigachat/chat/transformation.py`,
//! `authenticator.py` and `utils.py`, read 2026-11-29, not recorded): `POST {base}/chat/completions`
//! with the body `{model, messages, temperature, top_p, max_tokens}`, a Bearer token and the answer
//! in the chat completion shape with `usage` carrying `precached_prompt_tokens`, which the input
//! count includes. The base is the deployment's, set by an administrator. A `developer` message is
//! sent as `system`, a `system` message after the first is sent as `user` (the service allows a
//! system message first only), a temperature of 0 is sent as `top_p` 0 and no temperature, and a
//! non-zero `top_p` beside it is refused. The token flow is in `litellm-infra-cloud-auth`
//! (`GigaChatAuth`). The service's certificate chains to a root the platform trust store does not
//! hold, so a global deployment's `ca_pem` parameter names the extra PEM roots its origin is
//! verified against: they are added to the platform roots and apply to this deployment's origin
//! only. An organization's deployment that names `ca_pem` is refused, and verification is never
//! switched off, where the reference does. NOT implemented: streaming, tools and functions,
//! `response_format`, `stop` (the reference drops it), images and files. Embeddings
//! [协调方按推荐裁定 2026-12-07：ruling 153] are `POST {base}/embeddings` (`embed`). An answer that
//! carries a function call, anything but one text choice or a finish reason other than `stop` and
//! `length` is a failure. The output cap is not treated as enforced.
//!
//! Cost bound evidence (design §7.3.8 and the P5 cost bound discipline, read 2026-12-11): the
//! vendor OpenAPI file https://developers.sber.ru/docs/files/openapi/gigachat/api.yml describes
//! `max_tokens` as "Максимальное количество токенов, которые будут использованы для создания
//! ответов." It does not say whether reasoning tokens count toward it or what applies when the
//! field is absent, and the REST API page
//! (https://developers.sber.ru/docs/ru/gigachat/api/reference/rest/post-chat) does not mention the
//! field. The cap therefore stays not enforced (matrix unverified) until the coordinator rules on
//! the matrix row.

use std::sync::Arc;

use futures_util::future::BoxFuture;
use http::Method;
use litellm_domain::credential::CredentialKind;
use litellm_domain::router::UpstreamErrorClass;
use litellm_infra_http::TrustRoots;
use litellm_ports::provider::{
    CredentialOffer, DeploymentField, DeploymentView, Need, ResolvedCredentials, UpstreamError,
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

pub const PROVIDER_ID: &str = "gigachat";
/// The address every customer of the vendor calls.
const API_BASE: &str = "https://gigachat.devices.sberbank.ru/api/v1";
/// Deployment parameter: extra PEM trust roots for the deployment's origin, global deployments only.
pub const PARAM_CA_PEM: &str = "ca_pem";
/// The editions of the API a client of the vendor is made for: a person's, a company's on prepaid
/// packages and a company's on postpayment.
const SCOPES: [&str; 3] = ["GIGACHAT_API_PERS", "GIGACHAT_API_B2B", "GIGACHAT_API_CORP"];
const JSON: &str = "application/json";
const FINISH_REASONS: [&str; 2] = ["stop", "length"];
const SUPPORTED: [&str; 4] = [
    "max_tokens",
    "max_completion_tokens",
    "temperature",
    "top_p",
];

#[derive(Deserialize)]
struct Reply {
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
    function_call: Option<Value>,
}

#[derive(Deserialize)]
struct Usage {
    prompt_tokens: Option<u64>,
    completion_tokens: Option<u64>,
    #[serde(default)]
    precached_prompt_tokens: Option<u64>,
}

struct GigaChat;

pub fn adapter(deps: RestDeps) -> PromptAdapter {
    PromptAdapter::new(deps, Arc::new(GigaChat))
}

fn messages(messages: &[chat::Message]) -> Result<Vec<Value>, UpstreamError> {
    messages
        .iter()
        .enumerate()
        .map(|(index, message)| {
            if message.tool_calls.is_some() {
                return Err(unexpressible(PROVIDER_ID, "message_role"));
            }
            let role = match (message.role.as_str(), index) {
                ("system", 0) | ("developer", _) => "system",
                ("system" | "user", _) => "user",
                ("assistant", _) => "assistant",
                _ => return Err(unexpressible(PROVIDER_ID, "message_role")),
            };
            let content =
                text_of(message).map_err(|_| unexpressible(PROVIDER_ID, "message_content"))?;
            Ok(json!({"role": role, "content": content}))
        })
        .collect()
}

fn body(job: &Job<'_>) -> Result<Value, UpstreamError> {
    let sampling = &job.sampling;
    let mut body = Map::new();
    body.insert("model".to_owned(), json!(job.model));
    body.insert("messages".to_owned(), Value::Array(messages(job.messages)?));
    if let Some(cap) = sampling.cap {
        body.insert("max_tokens".to_owned(), json!(cap));
    }
    match (sampling.temperature, sampling.top_p) {
        (Some(0.0), top_p) => {
            if top_p.is_some_and(|top_p| top_p != 0.0) {
                return Err(unexpressible(PROVIDER_ID, "top_p_with_zero_temperature"));
            }
            body.insert("top_p".to_owned(), json!(0));
        }
        (temperature, top_p) => {
            if let Some(temperature) = temperature {
                body.insert("temperature".to_owned(), json!(temperature));
            }
            if let Some(top_p) = top_p {
                body.insert("top_p".to_owned(), json!(top_p));
            }
        }
    }
    Ok(Value::Object(body))
}

fn generation(reply: Reply) -> Result<Generation, UpstreamError> {
    let mut choices = reply.choices.into_iter();
    let (Some(choice), None) = (choices.next(), choices.next()) else {
        return Err(malformed());
    };
    if choice.message.function_call.is_some() {
        tracing::debug!("gigachat_answer_with_a_function_call");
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
    let tokens = reply.usage.and_then(|usage| {
        let input = usage
            .prompt_tokens?
            .checked_add(usage.precached_prompt_tokens.unwrap_or(0))?;
        Some((input, usage.completion_tokens?))
    });
    Ok(Generation {
        tokens,
        finish_reason,
        ..Generation::text(choice.message.content.ok_or_else(malformed)?)
    })
}

impl Backend for GigaChat {
    fn credentials(&self) -> Vec<CredentialOffer> {
        vec![
            CredentialOffer::of(CredentialKind::OauthClientCredentials)
                .with_choices(&[("scope", &SCOPES)]),
            CredentialOffer::access_token(),
        ]
    }

    fn deployment_fields(&self) -> Vec<DeploymentField> {
        vec![DeploymentField::long(PARAM_CA_PEM, Need::Optional)]
    }

    fn id(&self) -> &'static str {
        PROVIDER_ID
    }

    fn display_name(&self) -> &'static str {
        "GigaChat"
    }

    fn public_address(&self) -> Option<&'static str> {
        Some(API_BASE)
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

    fn trust_roots(
        &self,
        deployment: &DeploymentView<'_>,
    ) -> Result<Option<Arc<TrustRoots>>, UpstreamError> {
        let Some(pem) = deployment.provider_params.get(PARAM_CA_PEM) else {
            return Ok(None);
        };
        if deployment.row.owner_org.is_some() {
            tracing::error!("an_organizations_gigachat_deployment_names_trust_roots");
            return Err(refused(UpstreamErrorClass::Server));
        }
        TrustRoots::from_pem(pem.as_bytes())
            .map(|roots| Some(Arc::new(roots)))
            .map_err(|error| {
                tracing::error!(%error, "gigachat_trust_root_bundle_is_unusable");
                refused(UpstreamErrorClass::Server)
            })
    }

    fn generate<'a>(
        &'a self,
        rest: &'a Rest,
        attempt: &'a Attempt<'a>,
        job: Job<'a>,
    ) -> BoxFuture<'a, Result<Generation, UpstreamError>> {
        Box::pin(async move {
            let request = Request {
                method: Method::POST,
                url: model_url(attempt.deployment.base_url, &["chat", "completions"])?,
                content_type: Some(JSON),
                headers: Vec::new(),
                body: serde_json::to_vec(&body(&job)?)
                    .map_err(|_| refused(UpstreamErrorClass::Server))?
                    .into(),
            };
            let bytes = rest.exchange(attempt, request, MAX_RESPONSE_BYTES).await?;
            let reply: Reply = serde_json::from_value(json_of(&bytes)?).map_err(|_| malformed())?;
            generation(reply)
        })
    }

    fn serves_embeddings(&self) -> bool {
        true
    }

    /// `POST {base}/embeddings` of `{model, input}` (reference `gigachat/embedding/
    /// transformation.py`), with the same token and trust roots as chat. The reference takes no
    /// optional parameter. The input tokens are the sum of each item's `usage.prompt_tokens`;
    /// an item without them settles the call on the gateway's estimate.
    fn embed<'a>(
        &'a self,
        rest: &'a Rest,
        attempt: &'a Attempt<'a>,
        job: EmbedJob<'a>,
    ) -> BoxFuture<'a, Result<Embedded, UpstreamError>> {
        Box::pin(async move {
            let count = job.texts.len();
            let body = json!({"model": job.model, "input": job.texts});
            let request = Request {
                method: Method::POST,
                url: model_url(attempt.deployment.base_url, &["embeddings"])?,
                content_type: Some(JSON),
                headers: Vec::new(),
                body: serde_json::to_vec(&body)
                    .map_err(|_| refused(UpstreamErrorClass::Server))?
                    .into(),
            };
            let bytes = rest.exchange(attempt, request, MAX_RESPONSE_BYTES).await?;
            let reply = json_of(&bytes)?;
            let data = reply
                .get("data")
                .and_then(Value::as_array)
                .ok_or_else(malformed)?;
            let vectors = openai_vectors(data, count)?;
            let prompt_tokens = data.iter().try_fold(0u64, |sum, item| {
                item.pointer("/usage/prompt_tokens")
                    .and_then(Value::as_u64)
                    .and_then(|tokens| sum.checked_add(tokens))
            });
            Ok(Embedded {
                vectors,
                prompt_tokens,
            })
        })
    }
}
