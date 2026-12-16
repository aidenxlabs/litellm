//! Cohere Parse as the OCR endpoint of `cohere` ([协调方按推荐裁定 2026-12-07：ruling 189]). The
//! reference serves it from its Rust bridge
//! (`litellm-rust/crates/llms/src/cohere/ocr/transformation.rs`, git a713ed6bab, reached through
//! `litellm/ocr/dispatch.py`): `POST /v2/parse` of `{model, document: {type: image_url,
//! image_url}, output_format}` with the Bearer key, `output_format` `markdown` (the default) or
//! `blocks`, answered by `pages[]` (`index`, `markdown.content`, `markdown.images`, `blocks`)
//! and `meta.billed_units.pages`. Only an image document is taken, as in the reference; the
//! pipeline has already inlined it, so it is a `data:image/...;base64` URL and the gateway never
//! hands the vendor an address to fetch. The one option is `output_format`; the reference's
//! `req_format` (a response control) and every other field are refused. A page's images (with
//! `bounding_box` copied to `bbox`, as the reference does) and blocks are kept beside its
//! markdown. Pages are billed at the catalog's `ocr_cost_per_page`: the billed pages the answer
//! reports, else the pages it lists (the reference's fallback); the bound is the page count the
//! pipeline computed for the document.

use bytes::Bytes;
use litellm_domain::cost::apply::PricingContext;
use litellm_domain::cost::bound::{
    BilledUnits, BoundUnit, PRICE_MISSING, Unboundable, UpperBound, price_upper_bound,
    require_prices, unit_upper_bound,
};
use litellm_domain::cost::version::PriceVersion;
use litellm_domain::money::Quantity;
use litellm_domain::router::UpstreamErrorClass;
use litellm_domain::usage::{ServiceUnit, Usage, UsageSource};
use litellm_infra_providers_core::transport::PodRoute;
use litellm_ports::media::{MediaBody, bound_inputs};
use litellm_ports::provider::{
    Call, DeploymentView, OcrProvider, Provider, UnaryResult, UpstreamError, upstream_model_of,
};
use litellm_protocol::{Extra, Nullable, ocr};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{CohereAdapter, MAX_RESPONSE_BYTES, fail, malformed, refused};

const PARSE_PATH: &str = "/v2/parse";
/// The one option an OCR call may carry.
pub(super) const PARAM_OUTPUT_FORMAT: &str = "output_format";
const OUTPUT_FORMATS: [&str; 2] = ["markdown", "blocks"];
const DEFAULT_OUTPUT_FORMAT: &str = "markdown";
const IMAGE_DOCUMENT: &str = "image_url";
const INLINE_IMAGE: &str = "data:image/";
const BASE64_MARKER: &str = ";base64";

fn bad_request() -> UpstreamError {
    refused(UpstreamErrorClass::BadRequest)
}

/// The inlined image URL of an `image_url` document; any other document is refused.
fn image_url(document: &Value) -> Result<&str, UpstreamError> {
    if document.get("type").and_then(Value::as_str) != Some(IMAGE_DOCUMENT) {
        return Err(bad_request());
    }
    let field = document.get(IMAGE_DOCUMENT).ok_or_else(bad_request)?;
    let url = field
        .as_str()
        .or_else(|| field.get("url").and_then(Value::as_str))
        .ok_or_else(bad_request)?;
    let inline = url
        .strip_prefix(INLINE_IMAGE)
        .and_then(|rest| rest.split_once(','))
        .is_some_and(|(head, payload)| head.ends_with(BASE64_MARKER) && !payload.is_empty());
    if inline { Ok(url) } else { Err(bad_request()) }
}

fn wire_body(request: &ocr::Request, model: &str) -> Result<Value, UpstreamError> {
    let unsupported = request.pages.is_some()
        || request.include_image_base64.is_some()
        || request.image_limit.is_some()
        || request.image_min_size.is_some()
        || request.extra.keys().any(|name| name != PARAM_OUTPUT_FORMAT);
    if unsupported {
        return Err(bad_request());
    }
    let output_format = match request.extra.get(PARAM_OUTPUT_FORMAT) {
        None => DEFAULT_OUTPUT_FORMAT,
        Some(Value::String(format)) if OUTPUT_FORMATS.contains(&format.as_str()) => format.as_str(),
        Some(_) => return Err(bad_request()),
    };
    Ok(json!({
        "model": model,
        "document": {"type": IMAGE_DOCUMENT, "image_url": image_url(&request.document)?},
        "output_format": output_format,
    }))
}

#[derive(Deserialize)]
struct Parsed {
    #[serde(default)]
    pages: Vec<ParsedPage>,
    #[serde(default)]
    meta: Option<ParsedMeta>,
}

#[derive(Deserialize)]
struct ParsedPage {
    #[serde(default)]
    index: Option<Value>,
    #[serde(default)]
    markdown: Option<ParsedMarkdown>,
    #[serde(default)]
    blocks: Option<Vec<Value>>,
}

#[derive(Deserialize)]
struct ParsedMarkdown {
    #[serde(default)]
    content: String,
    #[serde(default)]
    images: Option<Vec<Value>>,
}

#[derive(Deserialize)]
struct ParsedMeta {
    #[serde(default)]
    billed_units: Option<ParsedBilled>,
}

#[derive(Deserialize)]
struct ParsedBilled {
    #[serde(default)]
    pages: Option<Value>,
}

/// A whole, non-negative count: an integer, an integral number or (for an index) its decimal
/// text, as the reference reads them.
fn count_of(value: &Value) -> Result<u64, UpstreamError> {
    match value {
        Value::Number(number) => number
            .as_u64()
            .or_else(|| {
                number
                    .as_f64()
                    .filter(|count| *count >= 0.0 && count.fract() == 0.0)
                    .and_then(|count| format!("{count:.0}").parse().ok())
            })
            .ok_or_else(malformed),
        Value::String(text) => text.trim().parse().map_err(|_| malformed()),
        _ => Err(malformed()),
    }
}

/// A page image with its `bounding_box` also under `bbox`, the name of the OCR response.
fn page_image(image: Value) -> Result<Value, UpstreamError> {
    let Value::Object(mut fields) = image else {
        return Err(malformed());
    };
    if let Some(bbox @ Value::Object(_)) = fields.get("bounding_box").cloned() {
        fields.insert("bbox".to_owned(), bbox);
    }
    Ok(Value::Object(fields))
}

fn page(parsed: ParsedPage, position: usize) -> Result<ocr::Page, UpstreamError> {
    let index = match &parsed.index {
        Some(index) => count_of(index)?,
        None => u64::try_from(position).map_err(|_| malformed())?,
    };
    let mut extra = Extra::new();
    let markdown = match parsed.markdown {
        Some(markdown) => {
            if let Some(images) = markdown.images.filter(|images| !images.is_empty()) {
                let images = images
                    .into_iter()
                    .map(page_image)
                    .collect::<Result<Vec<_>, _>>()?;
                extra.insert("images".to_owned(), Value::Array(images));
            }
            markdown.content
        }
        None => String::new(),
    };
    if let Some(blocks) = parsed.blocks {
        extra.insert("blocks".to_owned(), Value::Array(blocks));
    }
    Ok(ocr::Page {
        index: u32::try_from(index).map_err(|_| malformed())?,
        markdown,
        extra,
    })
}

fn response(bytes: &[u8], model: &str) -> Result<(ocr::Response, Usage), UpstreamError> {
    let parsed: Parsed = serde_json::from_slice(bytes).map_err(|_| malformed())?;
    let billed = parsed
        .meta
        .as_ref()
        .and_then(|meta| meta.billed_units.as_ref())
        .and_then(|billed| billed.pages.as_ref())
        .map(count_of)
        .transpose()?;
    let listed = u64::try_from(parsed.pages.len()).map_err(|_| malformed())?;
    let processed = billed.unwrap_or(listed);
    let pages = parsed
        .pages
        .into_iter()
        .enumerate()
        .map(|(position, parsed)| page(parsed, position))
        .collect::<Result<Vec<_>, _>>()?;
    let mut usage = Usage {
        requests: 1,
        usage_source: UsageSource::Upstream,
        ..Usage::default()
    };
    usage
        .service
        .insert(ServiceUnit::OcrPages, Quantity::from_u64(processed));
    let response = ocr::Response {
        pages,
        model: Some(model.to_owned()),
        usage_info: Some(ocr::UsageInfo {
            pages_processed: processed,
            doc_size_bytes: Nullable::Absent,
            extra: Extra::new(),
        }),
        extra: Extra::new(),
    };
    Ok((response, usage))
}

impl OcrProvider for CohereAdapter {
    fn ocr<'a>(&'a self, call: Call<'a, ocr::Request>) -> UnaryResult<'a, ocr::Response> {
        Box::pin(self.ocr_call(call))
    }
}

impl CohereAdapter {
    async fn ocr_call(
        &self,
        call: Call<'_, ocr::Request>,
    ) -> Result<(ocr::Response, Usage), UpstreamError> {
        let d = call.deployment;
        let model = upstream_model_of(d.row, d.captured_model).into_owned();
        let body = wire_body(&call.request, &model)?;
        let out = self.post(
            d,
            call.credentials,
            PodRoute::of(&call),
            PARSE_PATH,
            &body,
            false,
        )?;
        let bytes: Bytes = self
            .sender
            .exchange(out, &call.timeouts, call.request_budget, MAX_RESPONSE_BYTES)
            .await?;
        response(&bytes, &model)
    }

    /// The bound of an OCR call: the page price first (ruling 118), then the pages the pipeline
    /// computed for the document at that price; unbounded when it could not tell.
    pub(super) fn ocr_bound(
        &self,
        d: &DeploymentView<'_>,
        body: &MediaBody,
        price: &PriceVersion,
        priced_at: jiff::Timestamp,
    ) -> Result<UpperBound, Unboundable> {
        let model = upstream_model_of(d.row, d.captured_model);
        let entry = self
            .deps
            .prices
            .model_for(price, d.row, &self.id(), &model, priced_at)
            .ok_or(fail("cost", PRICE_MISSING))?;
        let ctx = PricingContext {
            at: self.deps.clock.now(),
            explicit_cache: false,
            price_version: *price,
        };
        require_prices(
            &entry.lowered.prices,
            &entry.lowered.adjustments,
            &BilledUnits::of(&Usage::estimated()).service(ServiceUnit::OcrPages),
            &ctx,
        )?;
        let MediaBody::Ocr(_) = body else {
            return Err(fail("media", "protocol_not_served"));
        };
        let mut usage = Usage {
            requests: 1,
            ..Usage::estimated()
        };
        usage.service.insert(
            ServiceUnit::OcrPages,
            unit_upper_bound(BoundUnit::OcrPages, &bound_inputs(body))?,
        );
        price_upper_bound(
            &entry.lowered.prices,
            &entry.lowered.adjustments,
            &usage,
            &ctx,
        )
    }
}
