//! AWS SageMaker real-time endpoints, Hugging Face TGI payload. Evidence is the reference gateway
//! (`litellm/llms/sagemaker/completion/transformation.py` and `handler.py`, read 2026-11-27, not
//! recorded): `POST https://runtime.sagemaker.{region}.amazonaws.com/endpoints/{endpoint}/invocations`
//! signed with SigV4 (service `sagemaker`), the body `{inputs, parameters}` with `inputs` the prompt
//! the deployment's template renders and `parameters` of `temperature`, `top_p`, `max_new_tokens`
//! and `stop`, and the answer `generation` or `generated_text`, alone or as the first item of a
//! list. An echo of the prompt is cut from the answer when the prompt carries `<s>`, as the
//! reference does. The container behind an endpoint decides its real payload, so this is the
//! reference's default shape only. The endpoint is the deployment's upstream model, the region the
//! deployment's `region` parameter, else the one in the endpoint host. An organization's
//! deployment reaches only an official `runtime.sagemaker` host over https in that region, and a
//! request is signed only for such a host or for a gateway-wide deployment's own endpoint. A
//! credential must be an AWS identity: a client key, a missing credential and the host's own
//! identity are refused. NOT implemented: streaming (`invocations-response-stream`), `n` (the
//! reference maps it to `best_of`), a zero temperature (the reference rewrites it to 0.01), the
//! inference component and custom attribute headers, the Messages API variant
//! (`sagemaker_chat`) and Nova (`sagemaker_nova`) here: both are `infra-providers-aws`. Usage is estimated, the cap is not treated as
//! enforced. Embeddings [协调方按推荐裁定 2026-12-07：ruling 153] are the same invocations
//! (`embed`).
//!
//! Cost bound evidence (2026-12-11): the container behind the endpoint decides the payload and
//! whether `max_new_tokens` is honoured, and AWS documents no such guarantee for an arbitrary
//! container: no public evidence, the cap stays not enforced (matrix unverified).

use std::sync::Arc;

use futures_util::future::BoxFuture;
use http::Method;
use litellm_domain::credential::CredentialKind;
use litellm_domain::router::UpstreamErrorClass;
use litellm_ports::provider::{
    CredentialOffer, DeploymentField, DeploymentView, Need, ProviderRegion, ResolvedCredentials,
    UpstreamError, blank_param,
};
use litellm_util::secret::SecretValue;
use serde_json::{Map, Value, json};

use crate::rest::{
    Attempt, Backend, EmbedJob, Embedded, Generation, Job, MAX_RESPONSE_BYTES, PromptAdapter,
    Request, Rest, RestDeps, Signing, float_vectors, json_of, malformed, model_url, openai_vectors,
    refused, unexpressible,
};

pub const PROVIDER_ID: &str = "sagemaker";
/// Deployment parameter: the AWS region requests are signed for.
pub const PARAM_REGION: &str = "region";
const SERVICE: &str = "sagemaker";
const JSON: &str = "application/json";
const BOS: &str = "<s>";
const MAX_REGION_BYTES: usize = 32;
/// The model prefix of an endpoint whose container serves the OpenAI embeddings API.
const OPENAI_ROUTE: &str = "openai/";
const OPENAI_EMBED_PARAMS: [&str; 2] = ["dimensions", "encoding_format"];
const COHERE_EMBED_PARAMS: [&str; 2] = ["dimensions", "input_type"];
/// Texts per Cohere embed call (the Cohere limit the reference's Cohere configs follow).
const COHERE_MAX_BATCH: usize = 96;
const DEFAULT_INPUT_TYPE: &str = "search_document";
const INPUT_TYPES: [&str; 4] = [
    "search_document",
    "search_query",
    "classification",
    "clustering",
];
const SUPPORTED: [&str; 5] = [
    "max_tokens",
    "max_completion_tokens",
    "temperature",
    "top_p",
    "stop",
];

struct Sagemaker;

pub fn adapter(deps: RestDeps) -> PromptAdapter {
    PromptAdapter::new(deps, Arc::new(Sagemaker))
}

fn valid_region(region: &str) -> bool {
    !region.is_empty()
        && region.len() <= MAX_REGION_BYTES
        && region
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

/// The region of a `runtime[-fips].sagemaker.<region>.amazonaws.com[.cn]` host.
fn region_of_host(host: &str) -> Option<&str> {
    let labels: Vec<&str> = host.split('.').collect();
    let (runtime, region, domain) = match labels.as_slice() {
        [runtime, "sagemaker", region, domain @ ..] => (*runtime, *region, domain),
        _ => return None,
    };
    (matches!(runtime, "runtime" | "runtime-fips")
        && matches!(domain, ["amazonaws", "com"] | ["amazonaws", "com", "cn"])
        && valid_region(region))
    .then_some(region)
}

/// The signing region of `d`, or `None` when the endpoint may not be signed for. An
/// organization's endpoint must be an official https host in the region it names.
fn signing_region(d: &DeploymentView<'_>) -> Option<String> {
    let host_region = d.base_url.host_str().and_then(region_of_host);
    let named = d.provider_params.get(PARAM_REGION).map(String::as_str);
    if d.row.owner_org.is_some() {
        let url = d.base_url;
        let official = url.scheme() == "https"
            && url.port().is_none()
            && url.username().is_empty()
            && url.password().is_none();
        let region = host_region?;
        return (official && named.is_none_or(|named| named == region)).then(|| region.to_owned());
    }
    named
        .or(host_region)
        .filter(|region| valid_region(region))
        .map(str::to_owned)
}

fn parameters(job: &Job<'_>) -> Result<Value, UpstreamError> {
    let sampling = &job.sampling;
    let mut parameters = Map::new();
    if let Some(cap) = sampling.cap {
        if cap == 0 {
            return Err(unexpressible(PROVIDER_ID, "max_tokens"));
        }
        parameters.insert("max_new_tokens".to_owned(), json!(cap));
    }
    if let Some(temperature) = sampling.temperature {
        if temperature <= 0.0 {
            return Err(unexpressible(PROVIDER_ID, "temperature"));
        }
        parameters.insert("temperature".to_owned(), json!(temperature));
    }
    if let Some(top_p) = sampling.top_p {
        parameters.insert("top_p".to_owned(), json!(top_p));
    }
    if !sampling.stop.is_empty() {
        parameters.insert("stop".to_owned(), json!(sampling.stop));
    }
    Ok(Value::Object(parameters))
}

fn text_of(value: Value) -> Result<String, UpstreamError> {
    let item = match value {
        Value::Array(items) => items.into_iter().next().ok_or_else(malformed)?,
        other => other,
    };
    let Value::Object(mut fields) = item else {
        return Err(malformed());
    };
    match fields
        .remove("generation")
        .or_else(|| fields.remove("generated_text"))
    {
        Some(Value::String(text)) => Ok(text),
        _ => Err(malformed()),
    }
}

fn without_echo(text: String, prompt: &str) -> String {
    if prompt.contains(BOS) && text.starts_with(prompt) {
        text.replacen(prompt, "", 1)
    } else {
        text
    }
}

impl Backend for Sagemaker {
    fn credentials(&self) -> Vec<CredentialOffer> {
        vec![CredentialOffer::of(CredentialKind::Aws)]
    }

    fn deployment_fields(&self) -> Vec<DeploymentField> {
        vec![DeploymentField::text(PARAM_REGION, Need::Conditional)]
    }

    fn missing_fields(
        &self,
        d: &DeploymentView<'_>,
        _: Option<CredentialKind>,
    ) -> Vec<&'static str> {
        if blank_param(d, PARAM_REGION) && signing_region(d).is_none() {
            vec![PARAM_REGION]
        } else {
            Vec::new()
        }
    }

    fn id(&self) -> &'static str {
        PROVIDER_ID
    }

    fn display_name(&self) -> &'static str {
        "Amazon SageMaker"
    }

    fn regions(&self) -> Vec<ProviderRegion> {
        vec![ProviderRegion {
            id: "regional".to_owned(),
            name: "Regional".to_owned(),
            base_url: "https://runtime.sagemaker.{region}.amazonaws.com".to_owned(),
        }]
    }

    fn credentials_for(&self, _: &SecretValue) -> Option<ResolvedCredentials> {
        None
    }

    fn supported(&self) -> &'static [&'static str] {
        &SUPPORTED
    }

    fn enforces_cap(&self) -> bool {
        false
    }

    fn generate<'a>(
        &'a self,
        rest: &'a Rest,
        attempt: &'a Attempt<'a>,
        job: Job<'a>,
    ) -> BoxFuture<'a, Result<Generation, UpstreamError>> {
        Box::pin(async move {
            let body = json!({"inputs": job.prompt, "parameters": parameters(&job)?});
            let bytes = invoke(rest, attempt, job.model, &body).await?;
            let text = text_of(json_of(&bytes)?)?;
            Ok(Generation::text(without_echo(text, job.prompt)))
        })
    }

    fn serves_embeddings(&self) -> bool {
        true
    }

    fn embedding_params(&self, model: &str) -> &'static [&'static str] {
        match EmbedWire::of(model) {
            Some(EmbedWire::OpenAi(_)) => &OPENAI_EMBED_PARAMS,
            Some(EmbedWire::Cohere) => &COHERE_EMBED_PARAMS,
            Some(EmbedWire::Tgi) | None => &[],
        }
    }

    fn embedding_batch(&self, model: &str) -> Option<usize> {
        matches!(EmbedWire::of(model), Some(EmbedWire::Cohere)).then_some(COHERE_MAX_BATCH)
    }

    /// The endpoint's invocations, signed like chat (reference `sagemaker/embedding/*`), in the
    /// payload the model names: an `openai/` model the OpenAI body (`input`, `dimensions`,
    /// `encoding_format`) to the endpoint after the prefix, read as `data[]` and `usage`; a model
    /// whose name holds `cohere` the Cohere body (`texts`, `input_type`, `output_dimension`), read
    /// as `embeddings` (a list, or its `float` list) and `meta.billed_units.input_tokens`; any
    /// other model the TGI body `{inputs}`, read as a list of vectors or `embedding`, settled on
    /// the gateway's estimate where the reference counts words. A `voyage` model, which the
    /// reference sends in Voyage's shape, is refused. The reference passes the caller's extra
    /// body fields to an OpenAI container; here every key it does not name is refused.
    fn embed<'a>(
        &'a self,
        rest: &'a Rest,
        attempt: &'a Attempt<'a>,
        job: EmbedJob<'a>,
    ) -> BoxFuture<'a, Result<Embedded, UpstreamError>> {
        Box::pin(async move {
            let wire = EmbedWire::of(job.model)
                .ok_or_else(|| unexpressible(PROVIDER_ID, "embedding_model"))?;
            let count = job.texts.len();
            let (endpoint, body) = match wire {
                EmbedWire::OpenAi(endpoint) => {
                    let mut body = Map::from_iter([("input".to_owned(), json!(job.texts))]);
                    if let Some(dimensions) = job.dimensions {
                        body.insert("dimensions".to_owned(), json!(dimensions));
                    }
                    if job.base64 {
                        body.insert("encoding_format".to_owned(), json!("base64"));
                    }
                    (endpoint, Value::Object(body))
                }
                EmbedWire::Cohere => {
                    let input_type = match job.extra.get("input_type") {
                        None => DEFAULT_INPUT_TYPE,
                        Some(value) => value
                            .as_str()
                            .and_then(|kind| INPUT_TYPES.iter().find(|known| **known == kind))
                            .copied()
                            .ok_or_else(|| unexpressible(PROVIDER_ID, "input_type"))?,
                    };
                    let mut body = Map::from_iter([
                        ("texts".to_owned(), json!(job.texts)),
                        ("input_type".to_owned(), json!(input_type)),
                    ]);
                    if let Some(dimensions) = job.dimensions {
                        body.insert("output_dimension".to_owned(), json!(dimensions));
                    }
                    (job.model, Value::Object(body))
                }
                EmbedWire::Tgi => (job.model, json!({"inputs": job.texts})),
            };
            let reply = json_of(&invoke(rest, attempt, endpoint, &body).await?)?;
            match wire {
                EmbedWire::OpenAi(_) => {
                    let data = reply
                        .get("data")
                        .and_then(Value::as_array)
                        .ok_or_else(malformed)?;
                    Ok(Embedded {
                        vectors: openai_vectors(data, count)?,
                        prompt_tokens: reply
                            .pointer("/usage/prompt_tokens")
                            .and_then(Value::as_u64),
                    })
                }
                EmbedWire::Cohere => {
                    let raw = match reply.get("embeddings") {
                        Some(Value::Object(kinds)) => kinds.get("float"),
                        other => other,
                    };
                    Ok(Embedded {
                        vectors: float_vectors(raw.ok_or_else(malformed)?, count)?,
                        prompt_tokens: reply
                            .pointer("/meta/billed_units/input_tokens")
                            .and_then(Value::as_u64),
                    })
                }
                EmbedWire::Tgi => {
                    let raw = match &reply {
                        Value::Array(_) => &reply,
                        other => other.get("embedding").ok_or_else(malformed)?,
                    };
                    Ok(Embedded {
                        vectors: float_vectors(raw, count)?,
                        prompt_tokens: None,
                    })
                }
            }
        })
    }
}

/// The payload an embeddings model takes (reference `sagemaker/embedding/transformation.py`
/// `_model_specific_config`); `None` for a Voyage model, which is not served.
#[derive(Clone, Copy)]
enum EmbedWire<'a> {
    /// The endpoint after the `openai/` prefix.
    OpenAi(&'a str),
    Cohere,
    Tgi,
}

impl<'a> EmbedWire<'a> {
    fn of(model: &'a str) -> Option<EmbedWire<'a>> {
        if let Some(endpoint) = model.strip_prefix(OPENAI_ROUTE) {
            return Some(EmbedWire::OpenAi(endpoint));
        }
        let lower = model.to_ascii_lowercase();
        if lower.contains("voyage") {
            None
        } else if lower.contains("cohere") {
            Some(EmbedWire::Cohere)
        } else {
            Some(EmbedWire::Tgi)
        }
    }
}

/// The signed `POST {base}/endpoints/{endpoint}/invocations` of `body`, under an AWS identity and
/// for an endpoint this adapter may sign for.
async fn invoke(
    rest: &Rest,
    attempt: &Attempt<'_>,
    endpoint: &str,
    body: &Value,
) -> Result<bytes::Bytes, UpstreamError> {
    if !matches!(attempt.credentials, ResolvedCredentials::AwsSigV4(_)) {
        tracing::error!("sagemaker_call_without_an_aws_identity");
        return Err(refused(UpstreamErrorClass::Auth));
    }
    let Some(region) = signing_region(attempt.deployment) else {
        tracing::error!(
            deployment = %attempt.deployment.row.id,
            "sagemaker_endpoint_is_not_signable"
        );
        return Err(refused(UpstreamErrorClass::Server));
    };
    let request = Request {
        method: Method::POST,
        url: model_url(
            attempt.deployment.base_url,
            &["endpoints", endpoint, "invocations"],
        )?,
        content_type: Some(JSON),
        headers: Vec::new(),
        body: serde_json::to_vec(body)
            .map_err(|_| refused(UpstreamErrorClass::Server))?
            .into(),
    };
    let signing = Signing {
        service: SERVICE,
        region,
    };
    rest.exchange_signed(attempt, request, signing, MAX_RESPONSE_BYTES)
        .await
}
