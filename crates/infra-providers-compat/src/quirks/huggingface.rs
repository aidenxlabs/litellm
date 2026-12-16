//! Hugging Face Inference embeddings ([协调方按推荐裁定 2026-12-07：ruling 195]). Evidence is the
//! reference gateway (`litellm/llms/huggingface/embedding/handler.py` at a713ed6bab, read
//! 2026-12-07, not recorded); no vendor page was read. The reference looks the model's pipeline
//! task up on huggingface.co with no credential and reshapes the body by it; here only
//! `feature-extraction`, the one task that answers vectors, is served, and the deployment states
//! it (`[protocols.embeddings] task` of the spec), so no lookup is made. On the router host the
//! call is `POST https://router.huggingface.co/hf-inference/pipeline/feature-extraction/{model}`;
//! a dedicated endpoint is posted at the deployment's base as written, as the reference does with
//! an `api_base`. The body names the input `inputs`; token arrays and a model that is not a
//! plain repository path are refused. The answer is one float vector per input (a single text may
//! come back as one flat vector) and is rewritten into the OpenAI list; token-level answers, which
//! the reference flattens by taking the first token, and any other shape fail the call. The answer
//! carries no count: the spec counts the input at the gateway (`usage.embeddings_input =
//! "gateway"`). Chat passes unchanged.

use litellm_domain::router::policy::Endpoint;
use litellm_ports::provider::{FrozenBody, Protocol, ProtocolSet};
use litellm_protocol::embeddings::Input;
use serde_json::{Value, json};
use url::Url;

use super::{CompatQuirks, QuirkCx, QuirkError, QuirkReport, UpstreamRequest};

const ID: &str = "huggingface";
const ROUTER_HOST: &str = "router.huggingface.co";
const PIPELINE: [&str; 3] = ["hf-inference", "pipeline", "feature-extraction"];
const INPUT_RENAME: [(&str, &str); 1] = [("input", "inputs")];

pub struct Huggingface;

pub static HUGGINGFACE: Huggingface = Huggingface;

fn refused(reason: &str) -> QuirkError {
    QuirkError {
        quirk: ID,
        reason: reason.to_owned(),
    }
}

/// The path segments of a repository model name: none empty, `.` or `..`.
fn model_segments(model: &str) -> Option<Vec<&str>> {
    let segments: Vec<&str> = model.split('/').collect();
    segments
        .iter()
        .all(|segment| !segment.is_empty() && *segment != "." && *segment != "..")
        .then_some(segments)
}

/// A non-empty list of numbers.
fn is_vector(value: &Value) -> bool {
    value
        .as_array()
        .is_some_and(|items| !items.is_empty() && items.iter().all(Value::is_number))
}

impl CompatQuirks for Huggingface {
    fn id(&self) -> &'static str {
        ID
    }

    fn protocols(&self) -> ProtocolSet {
        ProtocolSet::EMPTY
            .with(Protocol::Chat)
            .with(Protocol::Embeddings)
    }

    fn rewrite_request(
        &self,
        cx: &QuirkCx<'_>,
        req: &mut UpstreamRequest,
    ) -> Result<QuirkReport, QuirkError> {
        let FrozenBody::Embeddings(body) = &req.body else {
            return Ok(QuirkReport::NONE);
        };
        if matches!(body.input, Input::Tokens(_) | Input::TokenArrays(_)) {
            return Err(refused("feature extraction takes text, not token arrays"));
        }
        if model_segments(cx.model).is_none() {
            return Err(refused("the model is not a plain repository path"));
        }
        Ok(QuirkReport::NONE)
    }

    fn resolve_url(&self, cx: &QuirkCx<'_>, endpoint: &Endpoint) -> Option<Url> {
        let Endpoint::Url { base_url } = endpoint else {
            return None;
        };
        if cx.protocol != Protocol::Embeddings {
            return None;
        }
        if base_url.host_str() != Some(ROUTER_HOST) {
            return Some(base_url.clone());
        }
        let segments = model_segments(cx.model)?;
        let mut url = base_url.clone();
        url.set_query(None);
        url.path_segments_mut()
            .ok()?
            .clear()
            .extend(PIPELINE)
            .extend(segments);
        Some(url)
    }

    fn wire_renames(&self, cx: &QuirkCx<'_>) -> &'static [(&'static str, &'static str)] {
        if cx.protocol == Protocol::Embeddings {
            &INPUT_RENAME
        } else {
            &[]
        }
    }

    fn rewrites_raw(&self, cx: &QuirkCx<'_>) -> bool {
        cx.protocol == Protocol::Embeddings
    }

    fn rewrite_raw(&self, cx: &QuirkCx<'_>, body: &mut Value) -> Result<(), QuirkError> {
        let vectors = match body.take() {
            flat if is_vector(&flat) => vec![flat],
            Value::Array(items) if !items.is_empty() && items.iter().all(is_vector) => items,
            _ => return Err(refused("the answer is not one float vector per input")),
        };
        let data: Vec<Value> = vectors
            .into_iter()
            .enumerate()
            .map(|(index, embedding)| {
                json!({"object": "embedding", "index": index, "embedding": embedding})
            })
            .collect();
        *body = json!({"object": "list", "data": data, "model": cx.model, "usage": {}});
        Ok(())
    }
}
