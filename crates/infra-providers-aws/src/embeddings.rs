//! Bedrock embeddings through `InvokeModel` (`POST /model/{modelId}/invoke`), signed with SigV4
//! service `bedrock` or a Bedrock API key, under the deployment's egress policy like every other
//! Bedrock call. [协调方按推荐裁定 2026-12-07：ruling 202] The reference is
//! `litellm/llms/bedrock/embed/embedding.py:418-560` with its family transformations (git
//! a713ed6bab):
//!
//! - Titan text G1 (`amazon.titan-embed-text-v1`, `amazon.titan-embed-g1-text-02`): one call per
//!   text, `{"inputText"}`, no parameter;
//! - Titan text V2 (`amazon.titan-embed-text-v2:0`): one call per text, `dimensions` and the vendor
//!   key `normalize`;
//! - Titan multimodal (`amazon.titan-embed-image-v1`): one call per text, `dimensions` as
//!   `embeddingConfig.outputEmbeddingLength`;
//! - Cohere (`cohere.embed-*`): one call for up to [`COHERE_MAX_TEXTS`] texts, `input_type`
//!   (`search_document` unless the client names another), `truncate`, `dimensions` as
//!   `output_dimension`;
//! - Nova multimodal embeddings (`amazon.nova-*-multimodal-embeddings-*`): one `SINGLE_EMBEDDING`
//!   call per text, `dimensions` as `embeddingDimension` (3072 unless named), the vendor key
//!   `embeddingPurpose` (`GENERIC_INDEX` unless named), text truncated at its end;
//! - TwelveLabs Marengo (`twelvelabs.marengo-embed-2-*` and `-3-*`): one text call per text, in
//!   the 2.7 flat body or the 3.0 nested one, no parameter.
//!
//! A cross-region inference profile prefix (`us.`, `eu.`, `global.`, ...) names the same family;
//! any other model, an ARN among them, is not served. Only text is embedded. A `data:` input (an
//! image or media the reference sends inline) and an `s3://` input (an object the reference names
//! to the upstream under the deployment's identity) are refused before anything is sent, and so is
//! the reference's `async_invoke/` route: `StartAsyncInvoke` writes its vectors to a
//! client-named S3 prefix and returns only an invocation ARN, so the call can neither be bounded
//! nor settled when it ends. `encoding_format` is the gateway's (it converts the float vectors);
//! `user` is not sent, as in the reference.
//!
//! Billing: Titan answers its `inputTextTokenCount`, summed into the upstream usage; Cohere and
//! Nova answer no count, so the call settles on the gateway's estimate; Marengo is priced per text
//! query (`input_cost_per_query`), one query per text. The admission bound is the catalog context
//! window of every text at the input price, or the queries at the query price; an unpriced unit is
//! refused at admission (ruling 118).

use std::collections::BTreeSet;

use bytes::Bytes;
use futures_util::future::BoxFuture;
use litellm_domain::cost::apply::PricingContext;
use litellm_domain::cost::bound::{
    BilledUnits, Unboundable, UpperBound, price_upper_bound, require_prices,
};
use litellm_domain::cost::catalog::CatalogEntry;
use litellm_domain::money::Quantity;
use litellm_domain::router::UpstreamErrorClass;
use litellm_domain::usage::{ServiceUnit, Usage, UsageSource};
use litellm_infra_providers_core::bound::{embedding_input_count, embeddings_bound};
use litellm_ports::provider::{Call, EmbeddingsProvider, UpstreamError, upstream_model_of};
use litellm_protocol::{Extra, embeddings};
use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::bound::fail;
use crate::transport::{ACCEPT_JSON, Attempt};
use crate::{
    BedrockAdapter, MAX_RESPONSE_BYTES, check_params, malformed, refused, set_names, unexpressible,
};

const ACTION: &str = "invoke";
const OBJECT_LIST: &str = "list";
const OBJECT_EMBEDDING: &str = "embedding";
/// The most texts one Cohere embed call on Bedrock takes.
pub const COHERE_MAX_TEXTS: u32 = 96;
/// The vendor prefixes of the embedding families; a cross-region inference profile adds one
/// label before them.
const VENDORS: [&str; 3] = ["amazon.", "cohere.", "twelvelabs."];
const TITAN_G1: [&str; 2] = [
    "amazon.titan-embed-text-v1",
    "amazon.titan-embed-g1-text-02",
];
const TITAN_V2: &str = "amazon.titan-embed-text-v2:0";
const TITAN_MULTIMODAL: &str = "amazon.titan-embed-image-v1";
const COHERE_PREFIX: &str = "cohere.embed-";
const NOVA_PREFIX: &str = "amazon.nova-";
const NOVA_MARKER: &str = "-multimodal-embeddings-";
const MARENGO_2_PREFIX: &str = "twelvelabs.marengo-embed-2-";
const MARENGO_3_PREFIX: &str = "twelvelabs.marengo-embed-3-";
/// Inputs the reference sends as media rather than text.
const MEDIA_PREFIXES: [&str; 2] = ["data:", "s3://"];
/// Request fields the gateway handles itself and never forwards.
const GATEWAY_LEVEL: [&str; 2] = ["encoding_format", "user"];
const DIMENSIONS: &str = "dimensions";
const NORMALIZE: &str = "normalize";
const INPUT_TYPE: &str = "input_type";
const TRUNCATE: &str = "truncate";
const EMBEDDING_PURPOSE: &str = "embeddingPurpose";
const COHERE_DEFAULT_INPUT_TYPE: &str = "search_document";
const COHERE_INPUT_TYPES: [&str; 4] = [
    "search_document",
    "search_query",
    "classification",
    "clustering",
];
const COHERE_TRUNCATE: [&str; 3] = ["NONE", "START", "END"];
const NOVA_SCHEMA: &str = "nova-multimodal-embed-v1";
const NOVA_DEFAULT_PURPOSE: &str = "GENERIC_INDEX";
const NOVA_DEFAULT_DIMENSION: u32 = 3072;
const MAX_PURPOSE_BYTES: usize = 64;

/// The embedding model families Bedrock serves through `InvokeModel`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Family {
    TitanG1,
    TitanV2,
    TitanMultimodal,
    Cohere,
    Nova,
    Marengo2,
    Marengo3,
}

impl Family {
    /// The OpenAI parameters and vendor keys a family takes.
    fn supported(self) -> &'static [&'static str] {
        match self {
            Family::TitanG1 | Family::Marengo2 | Family::Marengo3 => &[],
            Family::TitanV2 => &[DIMENSIONS, NORMALIZE],
            Family::TitanMultimodal => &[DIMENSIONS],
            Family::Cohere => &[DIMENSIONS, INPUT_TYPE, TRUNCATE],
            Family::Nova => &[DIMENSIONS, EMBEDDING_PURPOSE],
        }
    }

    /// The vendor keys among them, the client keys outside the protocol's own fields.
    fn vendor_keys(self) -> impl Iterator<Item = &'static str> {
        self.supported()
            .iter()
            .copied()
            .filter(|name| *name != DIMENSIONS)
    }

    fn is_titan(self) -> bool {
        matches!(
            self,
            Family::TitanG1 | Family::TitanV2 | Family::TitanMultimodal
        )
    }

    fn is_marengo(self) -> bool {
        matches!(self, Family::Marengo2 | Family::Marengo3)
    }
}

/// The model id without a cross-region inference profile prefix.
fn base_id(model: &str) -> &str {
    let vendor = |id: &str| VENDORS.iter().any(|prefix| id.starts_with(prefix));
    if vendor(model) {
        return model;
    }
    model
        .split_once('.')
        .map(|(_, rest)| rest)
        .filter(|rest| vendor(rest))
        .unwrap_or(model)
}

pub(crate) fn family(model: &str) -> Option<Family> {
    let id = base_id(model);
    if TITAN_G1.contains(&id) {
        Some(Family::TitanG1)
    } else if id == TITAN_V2 {
        Some(Family::TitanV2)
    } else if id == TITAN_MULTIMODAL {
        Some(Family::TitanMultimodal)
    } else if id.starts_with(COHERE_PREFIX) {
        Some(Family::Cohere)
    } else if id.starts_with(NOVA_PREFIX) && id.contains(NOVA_MARKER) {
        Some(Family::Nova)
    } else if id.starts_with(MARENGO_2_PREFIX) {
        Some(Family::Marengo2)
    } else if id.starts_with(MARENGO_3_PREFIX) {
        Some(Family::Marengo3)
    } else {
        None
    }
}

pub(crate) fn serves(model: &str) -> bool {
    family(model).is_some()
}

/// The vendor keys an embeddings call to `model` takes (user ruling 122).
pub(crate) fn accepted_extra(model: &str) -> BTreeSet<String> {
    family(model)
        .into_iter()
        .flat_map(Family::vendor_keys)
        .map(str::to_owned)
        .collect()
}

/// The most inputs one call to `model` carries; the gateway splits a larger request.
pub(crate) fn max_batch(model: &str) -> Option<u32> {
    (family(model) == Some(Family::Cohere)).then_some(COHERE_MAX_TEXTS)
}

/// Where the usage of an embeddings call to `model` comes from.
pub(crate) fn usage_source(model: &str) -> UsageSource {
    if family(model).is_some_and(Family::is_titan) {
        UsageSource::Upstream
    } else {
        UsageSource::Estimated
    }
}

/// The unit a Marengo text query is billed in: the catalog's `input_cost_per_query`.
fn query_unit() -> ServiceUnit {
    ServiceUnit::SearchQueries { tier: None }
}

fn query_usage(queries: u64) -> Usage {
    let mut usage = Usage {
        requests: 1,
        ..Usage::estimated()
    };
    usage
        .service
        .insert(query_unit(), Quantity::from_u64(queries));
    usage
}

/// The admission bound of an embeddings call: the queries at the query price for Marengo, else the
/// context window of every input at the input price. The unit's price is required first (ruling
/// 118); a model of no family is not served.
pub(crate) fn bound(
    entry: &CatalogEntry,
    body: &embeddings::Request,
    model: &str,
    ctx: &PricingContext,
) -> Result<UpperBound, Unboundable> {
    let family = family(model).ok_or(fail("input_uncached", "protocol_not_served"))?;
    let prices = &entry.lowered.prices;
    let adjustments = &entry.lowered.adjustments;
    if family.is_marengo() {
        let billed = BilledUnits::of(&Usage::estimated()).service(query_unit());
        require_prices(prices, adjustments, &billed, ctx)?;
        let usage = query_usage(embedding_input_count(&body.input));
        return price_upper_bound(prices, adjustments, &usage, ctx);
    }
    let billed = BilledUnits::of(&Usage::estimated()).input_tokens();
    require_prices(prices, adjustments, &billed, ctx)?;
    embeddings_bound(entry, body, ctx)
}

/// The names of the parameters and vendor keys a request sets, without the gateway's own.
fn present(request: &embeddings::Request) -> Vec<String> {
    set_names(
        &[(DIMENSIONS, request.dimensions.is_some())],
        request
            .extra
            .keys()
            .filter(|name| !GATEWAY_LEVEL.contains(&name.as_str())),
    )
}

/// The texts of a request: token input, an empty batch and a media input are refused.
fn texts(input: &embeddings::Input) -> Result<Vec<&str>, UpstreamError> {
    let texts: Vec<&str> = match input {
        embeddings::Input::Text(text) => vec![text.as_str()],
        embeddings::Input::Texts(texts) => texts.iter().map(String::as_str).collect(),
        embeddings::Input::Tokens(_) | embeddings::Input::TokenArrays(_) => {
            return Err(unexpressible("embeddings_token_input"));
        }
    };
    if texts.is_empty() {
        return Err(unexpressible("embeddings_empty_input"));
    }
    if texts
        .iter()
        .any(|text| MEDIA_PREFIXES.iter().any(|prefix| text.starts_with(prefix)))
    {
        return Err(unexpressible("embeddings_media_input"));
    }
    Ok(texts)
}

/// What a call sends besides its texts: the parameters the deployment's policy kept, checked.
struct Options {
    dimensions: Option<u32>,
    vendor: Map<String, Value>,
}

fn valid_vendor_value(name: &str, value: &Value) -> bool {
    match name {
        NORMALIZE => value.is_boolean(),
        INPUT_TYPE => value
            .as_str()
            .is_some_and(|kind| COHERE_INPUT_TYPES.contains(&kind)),
        TRUNCATE => value
            .as_str()
            .is_some_and(|mode| COHERE_TRUNCATE.contains(&mode)),
        EMBEDDING_PURPOSE => value.as_str().is_some_and(|purpose| {
            !purpose.is_empty()
                && purpose.len() <= MAX_PURPOSE_BYTES
                && purpose.bytes().all(|b| b.is_ascii_uppercase() || b == b'_')
        }),
        _ => false,
    }
}

impl Options {
    fn of(
        family: Family,
        request: &embeddings::Request,
        dropped: &[String],
    ) -> Result<Options, UpstreamError> {
        let kept = |name: &str| !dropped.iter().any(|left_out| left_out == name);
        let mut vendor = Map::new();
        for name in family.vendor_keys() {
            let Some(value) = request.extra.get(name).filter(|_| kept(name)) else {
                continue;
            };
            if !valid_vendor_value(name, value) {
                return Err(unexpressible("embeddings_vendor_value"));
            }
            vendor.insert(name.to_owned(), value.clone());
        }
        Ok(Options {
            dimensions: request.dimensions.filter(|_| kept(DIMENSIONS)),
            vendor,
        })
    }

    fn vendor_str(&self, name: &str) -> Option<&str> {
        self.vendor.get(name).and_then(Value::as_str)
    }
}

/// The `InvokeModel` body of one text for a family that embeds one text per call.
fn one_text_body(family: Family, text: &str, options: &Options) -> Value {
    match family {
        Family::TitanV2 => {
            let mut body = Map::new();
            body.insert("inputText".to_owned(), json!(text));
            if let Some(dimensions) = options.dimensions {
                body.insert(DIMENSIONS.to_owned(), json!(dimensions));
            }
            if let Some(normalize) = options.vendor.get(NORMALIZE) {
                body.insert(NORMALIZE.to_owned(), normalize.clone());
            }
            Value::Object(body)
        }
        Family::TitanMultimodal => match options.dimensions {
            Some(length) => json!({
                "inputText": text,
                "embeddingConfig": {"outputEmbeddingLength": length}
            }),
            None => json!({"inputText": text}),
        },
        Family::Nova => json!({
            "schemaVersion": NOVA_SCHEMA,
            "taskType": "SINGLE_EMBEDDING",
            "singleEmbeddingParams": {
                "embeddingPurpose": options.vendor_str(EMBEDDING_PURPOSE).unwrap_or(NOVA_DEFAULT_PURPOSE),
                "embeddingDimension": options.dimensions.unwrap_or(NOVA_DEFAULT_DIMENSION),
                "text": {"value": text, "truncationMode": "END"}
            }
        }),
        Family::Marengo2 => json!({"inputType": "text", "inputText": text, "textTruncate": "end"}),
        Family::Marengo3 => json!({"inputType": "text", "text": {"inputText": text}}),
        Family::TitanG1 | Family::Cohere => json!({"inputText": text}),
    }
}

/// The one Cohere body of every text.
fn cohere_body(texts: &[&str], options: &Options) -> Value {
    let mut body = Map::new();
    body.insert("texts".to_owned(), json!(texts));
    body.insert(
        INPUT_TYPE.to_owned(),
        json!(
            options
                .vendor_str(INPUT_TYPE)
                .unwrap_or(COHERE_DEFAULT_INPUT_TYPE)
        ),
    );
    if let Some(truncate) = options.vendor.get(TRUNCATE) {
        body.insert(TRUNCATE.to_owned(), truncate.clone());
    }
    if let Some(dimensions) = options.dimensions {
        body.insert("output_dimension".to_owned(), json!(dimensions));
    }
    Value::Object(body)
}

#[derive(Deserialize)]
struct TitanByType {
    float: Option<Vec<f64>>,
}

#[derive(Deserialize)]
struct TitanReply {
    embedding: Option<Vec<f64>>,
    #[serde(rename = "embeddingsByType")]
    by_type: Option<TitanByType>,
    #[serde(rename = "inputTextTokenCount")]
    input_tokens: u64,
}

#[derive(Deserialize)]
struct VectorItem {
    embedding: Option<Vec<f64>>,
}

#[derive(Deserialize)]
struct NovaReply {
    embeddings: Vec<VectorItem>,
}

#[derive(Deserialize)]
struct MarengoReply {
    #[serde(default)]
    data: Vec<VectorItem>,
    embedding: Option<Vec<f64>>,
    #[serde(default)]
    embeddings: Vec<VectorItem>,
}

/// Exactly one vector among `items`.
fn only_vector(items: Vec<VectorItem>) -> Result<Vec<f64>, UpstreamError> {
    let mut vectors = items.into_iter().filter_map(|item| item.embedding);
    match (vectors.next(), vectors.next()) {
        (Some(vector), None) => Ok(vector),
        _ => Err(malformed()),
    }
}

/// The vector of one single-text answer and the input tokens it reports.
fn one_text_vector(family: Family, bytes: &[u8]) -> Result<(Vec<f64>, Option<u64>), UpstreamError> {
    match family {
        Family::TitanG1 | Family::TitanV2 | Family::TitanMultimodal => {
            let reply: TitanReply = serde_json::from_slice(bytes).map_err(|_| malformed())?;
            let vector = reply
                .by_type
                .and_then(|by_type| by_type.float)
                .or(reply.embedding)
                .ok_or_else(malformed)?;
            Ok((vector, Some(reply.input_tokens)))
        }
        Family::Nova => {
            let reply: NovaReply = serde_json::from_slice(bytes).map_err(|_| malformed())?;
            Ok((only_vector(reply.embeddings)?, None))
        }
        Family::Marengo2 | Family::Marengo3 => {
            let reply: MarengoReply = serde_json::from_slice(bytes).map_err(|_| malformed())?;
            let vector = if !reply.data.is_empty() {
                only_vector(reply.data)?
            } else if let Some(vector) = reply.embedding {
                vector
            } else {
                only_vector(reply.embeddings)?
            };
            Ok((vector, None))
        }
        Family::Cohere => Err(malformed()),
    }
}

/// A float vector of a Cohere answer, read number by number (an untagged shape would lose the
/// floats under `arbitrary_precision`).
fn floats(value: &Value) -> Result<Vec<f64>, UpstreamError> {
    value
        .as_array()
        .ok_or_else(malformed)?
        .iter()
        .map(|number| number.as_f64().ok_or_else(malformed))
        .collect()
}

/// The `count` vectors of a Cohere answer: `embeddings` as a list of vectors, or by type with
/// only the `float` one read.
fn cohere_vectors(bytes: &[u8], count: usize) -> Result<Vec<Vec<f64>>, UpstreamError> {
    let reply: Map<String, Value> = serde_json::from_slice(bytes).map_err(|_| malformed())?;
    let embeddings = reply.get("embeddings").ok_or_else(malformed)?;
    let list = match embeddings {
        Value::Array(list) => list,
        Value::Object(by_type) => by_type
            .get("float")
            .and_then(Value::as_array)
            .ok_or_else(malformed)?,
        _ => return Err(malformed()),
    };
    if list.len() != count {
        return Err(malformed());
    }
    list.iter().map(floats).collect()
}

fn response_of(
    vectors: Vec<Vec<f64>>,
    model: &str,
    prompt_tokens: Option<u64>,
) -> embeddings::Response {
    let data = vectors
        .into_iter()
        .zip(0u32..)
        .map(|(vector, index)| embeddings::Embedding {
            object: OBJECT_EMBEDDING.to_owned(),
            index,
            embedding: embeddings::Vector::Floats(vector),
            extra: Extra::new(),
        })
        .collect();
    embeddings::Response {
        object: OBJECT_LIST.to_owned(),
        data,
        model: model.to_owned(),
        usage: embeddings::Usage {
            prompt_tokens,
            total_tokens: prompt_tokens,
            extra: Extra::new(),
        },
        extra: Extra::new(),
    }
}

impl EmbeddingsProvider for BedrockAdapter {
    fn embed<'a>(
        &'a self,
        call: Call<'a, embeddings::Request>,
    ) -> BoxFuture<'a, Result<(embeddings::Response, Usage), UpstreamError>> {
        Box::pin(self.embed_call(call))
    }
}

impl BedrockAdapter {
    async fn invoke_json(
        &self,
        attempt: &Attempt<'_>,
        model: &str,
        body: &Value,
    ) -> Result<Bytes, UpstreamError> {
        let bytes = serde_json::to_vec(body).map_err(|_| refused(UpstreamErrorClass::Server))?;
        let out = self
            .outbound(attempt, model, ACTION, Bytes::from(bytes), ACCEPT_JSON)
            .await?;
        self.exchange(out, attempt, MAX_RESPONSE_BYTES).await
    }

    async fn embed_call(
        &self,
        call: Call<'_, embeddings::Request>,
    ) -> Result<(embeddings::Response, Usage), UpstreamError> {
        let attempt = Attempt::of(&call);
        let d = call.deployment;
        let model = upstream_model_of(d.row, d.captured_model).into_owned();
        let request = call.request;
        let family = family(&model).ok_or_else(|| unexpressible("embeddings_model"))?;
        let dropped = check_params(family.supported(), &present(&request), d)?;
        let options = Options::of(family, &request, &dropped)?;
        let texts = texts(&request.input)?;
        let count = texts.len();
        if family == Family::Cohere {
            if count > usize::try_from(COHERE_MAX_TEXTS).unwrap_or(usize::MAX) {
                return Err(unexpressible("embeddings_batch_size"));
            }
            let bytes = self
                .invoke_json(&attempt, &model, &cohere_body(&texts, &options))
                .await?;
            let vectors = cohere_vectors(&bytes, count)?;
            return Ok((response_of(vectors, &model, None), Usage::estimated()));
        }
        let mut vectors = Vec::with_capacity(count);
        let mut reported: u64 = 0;
        for text in texts {
            let body = one_text_body(family, text, &options);
            let bytes = self.invoke_json(&attempt, &model, &body).await?;
            let (vector, tokens) = one_text_vector(family, &bytes)?;
            vectors.push(vector);
            reported = reported
                .checked_add(tokens.unwrap_or_default())
                .ok_or_else(malformed)?;
        }
        let queries = u64::try_from(count).unwrap_or(u64::MAX);
        let (prompt_tokens, usage) = if family.is_titan() {
            let usage = Usage {
                input_uncached: reported,
                requests: 1,
                usage_source: UsageSource::Upstream,
                ..Usage::default()
            };
            (Some(reported), usage)
        } else if family.is_marengo() {
            (None, query_usage(queries))
        } else {
            (None, Usage::estimated())
        };
        Ok((response_of(vectors, &model, prompt_tokens), usage))
    }
}
