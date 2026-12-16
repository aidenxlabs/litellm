//! Perplexity Agent API (https://docs.perplexity.ai/api-reference/responses-post, read through the
//! reference gateway): a failed run is answered with HTTP 200 and `status: failed`, which is no
//! response and fails closed. Embeddings (reference `perplexity/embedding/transformation.py`,
//! [协调方按推荐裁定 2026-12-07：ruling 142]) arrive as base64 signed int8 values, decoded here
//! to floats (each value divided by 127) as the reference does; a vector that is not valid base64
//! fails closed.

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use litellm_ports::provider::{Protocol, ProtocolSet};
use litellm_protocol::responses::Status;
use serde_json::Value;

use super::{CompatQuirks, QuirkCx, QuirkError, QuirkReport, UpstreamResponse};

const ID: &str = "perplexity";
/// The scale of a signed int8 component (reference `_decode_base64_embedding`).
const INT8_SCALE: f64 = 127.0;

pub struct Perplexity;

pub static PERPLEXITY: Perplexity = Perplexity;

/// The floats of one base64 signed int8 vector.
fn decoded(encoded: &str) -> Result<Value, QuirkError> {
    let bytes = STANDARD.decode(encoded).map_err(|_| QuirkError {
        quirk: ID,
        reason: "an embedding is not valid base64".to_owned(),
    })?;
    Ok(Value::Array(
        bytes
            .into_iter()
            .map(|byte| Value::from(f64::from(i8::from_ne_bytes([byte])) / INT8_SCALE))
            .collect(),
    ))
}

impl CompatQuirks for Perplexity {
    fn id(&self) -> &'static str {
        ID
    }

    fn protocols(&self) -> ProtocolSet {
        ProtocolSet::EMPTY
            .with(Protocol::Responses)
            .with(Protocol::Embeddings)
    }

    fn rewrite_response(
        &self,
        _cx: &QuirkCx<'_>,
        resp: &mut UpstreamResponse,
    ) -> Result<QuirkReport, QuirkError> {
        match resp {
            UpstreamResponse::Responses(response) if response.status == Some(Status::Failed) => {
                Err(QuirkError {
                    quirk: ID,
                    reason: "the answer reports status failed".to_owned(),
                })
            }
            _ => Ok(QuirkReport::NONE),
        }
    }

    fn rewrites_raw(&self, cx: &QuirkCx<'_>) -> bool {
        cx.protocol == Protocol::Embeddings
    }

    fn rewrite_raw(&self, _cx: &QuirkCx<'_>, body: &mut Value) -> Result<(), QuirkError> {
        let Some(Value::Array(items)) = body.get_mut("data") else {
            return Ok(());
        };
        for item in items {
            let Some(embedding) = item.get_mut("embedding") else {
                continue;
            };
            let floats = match embedding.as_str() {
                Some(encoded) => decoded(encoded)?,
                None => continue,
            };
            *embedding = floats;
        }
        Ok(())
    }
}
