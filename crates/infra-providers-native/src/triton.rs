//! NVIDIA Triton Inference Server, the generate extension
//! (https://docs.nvidia.com/deeplearning/triton-inference-server/user-guide/docs/protocol/extension_generate.html,
//! read 2026-11-21): `POST v2/models/${MODEL}/generate` takes `{"text_input", "parameters"}` and
//! answers `{"model_name", "model_version", "text_output"}`; the parameters are model specific and
//! the protocol names none. The gateway therefore maps no request parameter: the `parameters`
//! object is the deployment's, written by its administrator as the `parameters` provider
//! parameter, and the output cap lives there, so the cap is not enforced as far as the gateway
//! knows. The protocol defines no authentication, a bearer key is sent for a server behind a proxy
//! that wants one. Streaming (`generate_stream`) and `infer` for text are not served.
//!
//! Embeddings [协调方按推荐裁定 2026-12-07：ruling 189] follow the reference
//! (`litellm/llms/triton/embedding/transformation.py:64-118` and `149-154`, git a713ed6bab): the KServe v2
//! `infer` body `{"inputs": [{"name": "input_text", "shape": [n], "datatype": "BYTES", "data":
//! texts}]}`, answered by `outputs[].shape` `[n, dim]` and the flat `outputs[].data`, split into
//! `n` vectors of `dim` numbers. The reference posts to the deployment's `api_base` as it is
//! (`main.py:7415-7431`); here the base is the server root that text completion uses too, so the
//! call goes to `POST {base}/v2/models/{model}/infer`, the protocol's own path. The reference
//! takes no parameter, so every one is refused. The server reports no token count, so the call
//! settles on the gateway's estimate (the reference counts with its own tokenizer). An answer with
//! anything but one output whose shape is `[n, dim]` over exactly `n * dim` numbers is a failure,
//! where the reference re-numbers the vectors of every output from zero.
//!
//! Cost bound evidence (re-read 2026-12-11): the generate extension page above names no parameter,
//! the output cap is the model's own and the deployment's: no public evidence that it is enforced
//! (matrix unverified).

use std::sync::Arc;

use futures_util::future::BoxFuture;
use http::Method;
use litellm_domain::router::UpstreamErrorClass;
use litellm_ports::provider::{ResolvedCredentials, UpstreamError};
use litellm_util::secret::SecretValue;
use serde::Deserialize;
use serde_json::{Map, Value};

use crate::rest::{
    Attempt, Backend, EmbedJob, Embedded, Generation, Job, MAX_RESPONSE_BYTES, PromptAdapter,
    Request, Rest, RestDeps, header_credentials, json_of, malformed, model_url, refused,
    sent_failure,
};

pub const PROVIDER_ID: &str = "triton";
/// Deployment parameter: the JSON object sent as `parameters` of every call.
pub const PARAM_PARAMETERS: &str = "parameters";
const JSON: &str = "application/json";

/// The name and datatype of the one input tensor an embeddings call sends.
const EMBEDDING_INPUT: &str = "input_text";
const EMBEDDING_DATATYPE: &str = "BYTES";

#[derive(Deserialize)]
struct InferReply {
    outputs: Vec<InferOutput>,
}

#[derive(Deserialize)]
struct InferOutput {
    shape: Vec<u64>,
    data: Vec<f64>,
}

/// The `count` vectors of an `infer` answer: one output of shape `[count, dim]` holding
/// `count * dim` numbers.
fn infer_vectors(
    reply: InferReply,
    count: usize,
) -> Result<Vec<litellm_protocol::embeddings::Vector>, UpstreamError> {
    let mut outputs = reply.outputs.into_iter();
    let (Some(output), None) = (outputs.next(), outputs.next()) else {
        return Err(malformed());
    };
    let [rows, dim] = output.shape.as_slice() else {
        return Err(malformed());
    };
    let rows = usize::try_from(*rows).map_err(|_| malformed())?;
    let dim = usize::try_from(*dim).map_err(|_| malformed())?;
    let expected = rows.checked_mul(dim).ok_or_else(malformed)?;
    if rows != count || dim == 0 || output.data.len() != expected {
        return Err(malformed());
    }
    Ok(output
        .data
        .chunks(dim)
        .map(|vector| litellm_protocol::embeddings::Vector::Floats(vector.to_vec()))
        .collect())
}

#[derive(Deserialize)]
struct Reply {
    #[serde(default)]
    text_output: Option<String>,
    #[serde(default)]
    error: Option<Value>,
}

struct Triton;

pub fn adapter(deps: RestDeps) -> PromptAdapter {
    PromptAdapter::new(deps, Arc::new(Triton))
}

/// The deployment's `parameters`: an object of strings, numbers and booleans, the types the
/// protocol allows. A misconfigured deployment is the gateway's failure, never the tenant's.
fn parameters(raw: Option<&String>) -> Result<Option<Map<String, Value>>, UpstreamError> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    let invalid = || {
        tracing::error!("triton_parameters_are_not_an_object_of_scalars");
        refused(UpstreamErrorClass::Server)
    };
    match serde_json::from_str::<Value>(raw).map_err(|_| invalid())? {
        Value::Object(map)
            if map
                .values()
                .all(|v| v.is_string() || v.is_number() || v.is_boolean())
                && !map.contains_key("stream") =>
        {
            Ok(Some(map))
        }
        _ => Err(invalid()),
    }
}

impl Backend for Triton {
    fn id(&self) -> &'static str {
        PROVIDER_ID
    }

    fn display_name(&self) -> &'static str {
        "NVIDIA Triton"
    }

    fn credentials_for(&self, key: &SecretValue) -> Option<ResolvedCredentials> {
        Some(header_credentials(
            "authorization",
            format!("Bearer {}", key.expose()),
        ))
    }

    fn supported(&self) -> &'static [&'static str] {
        &[]
    }

    fn serves_chat(&self) -> bool {
        false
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
            let parameters = parameters(attempt.deployment.provider_params.get(PARAM_PARAMETERS))?;
            let mut body = Map::new();
            body.insert("text_input".to_owned(), Value::from(job.prompt));
            if let Some(parameters) = parameters {
                body.insert("parameters".to_owned(), Value::Object(parameters));
            }
            let request = Request {
                method: Method::POST,
                url: model_url(
                    attempt.deployment.base_url,
                    &["v2", "models", job.model, "generate"],
                )?,
                content_type: Some(JSON),
                headers: Vec::new(),
                body: serde_json::to_vec(&Value::Object(body))
                    .map_err(|_| refused(UpstreamErrorClass::Server))?
                    .into(),
            };
            let bytes = rest.exchange(attempt, request, MAX_RESPONSE_BYTES).await?;
            let reply: Reply = serde_json::from_value(json_of(&bytes)?).map_err(|_| malformed())?;
            match (reply.error, reply.text_output) {
                (None | Some(Value::Null), Some(text)) => Ok(Generation::text(text)),
                (None | Some(Value::Null), None) => Err(malformed()),
                (Some(_), _) => {
                    tracing::debug!("triton_error_in_a_response_body");
                    Err(sent_failure(UpstreamErrorClass::Server))
                }
            }
        })
    }

    fn serves_embeddings(&self) -> bool {
        true
    }

    /// `POST {base}/v2/models/{model}/infer` with the texts as one `BYTES` input tensor
    /// (ruling 189); no parameter is declared and the call settles on the gateway's estimate.
    fn embed<'a>(
        &'a self,
        rest: &'a Rest,
        attempt: &'a Attempt<'a>,
        job: EmbedJob<'a>,
    ) -> BoxFuture<'a, Result<Embedded, UpstreamError>> {
        Box::pin(async move {
            let count = job.texts.len();
            let body = serde_json::json!({"inputs": [{
                "name": EMBEDDING_INPUT,
                "shape": [count],
                "datatype": EMBEDDING_DATATYPE,
                "data": job.texts,
            }]});
            let request = Request {
                method: Method::POST,
                url: model_url(
                    attempt.deployment.base_url,
                    &["v2", "models", job.model, "infer"],
                )?,
                content_type: Some(JSON),
                headers: Vec::new(),
                body: serde_json::to_vec(&body)
                    .map_err(|_| refused(UpstreamErrorClass::Server))?
                    .into(),
            };
            let bytes = rest.exchange(attempt, request, MAX_RESPONSE_BYTES).await?;
            let reply: InferReply =
                serde_json::from_value(json_of(&bytes)?).map_err(|_| malformed())?;
            Ok(Embedded {
                vectors: infer_vectors(reply, count)?,
                prompt_tokens: None,
            })
        })
    }
}
