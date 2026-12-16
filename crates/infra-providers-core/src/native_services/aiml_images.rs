//! AI/ML API image generation (reference `litellm/llms/aiml/image_generation` and
//! `litellm/types/llms/aiml.py`, git a713ed6bab; [协调方按推荐裁定 2026-12-07：ruling 153]):
//! `POST {base}/images/generations` with a Bearer key. A model under `openai/` takes the OpenAI
//! image body with the reference's eight fields (`n`, `size`, `quality`, `response_format`,
//! `output_format`, `background`, `moderation`, `output_compression`); a `flux` model takes the
//! flux body, where `n` is `num_images` (1 to 4), `size` is `image_size` (`{width, height}`),
//! `output_format` is jpeg or png, and `seed`, `safety_tolerance` and `enable_safety_checker` are
//! the vendor fields the reference's request type names. The reference also sends a flux
//! request's `response_format` as `output_format`, which the vendor reads as an image format;
//! here a flux request that names a response format other than `url` is refused. Every other
//! model is refused before sending, where the reference sends the flux body to any model.
//!
//! The answer's images are read from `data[]`, `output.choices[]` or `images[]` (a URL, or
//! base64 under `b64_json` or `image_base64`), the three shapes the reference reads; an answer
//! with none, an image that is neither or a URL that is not https fails closed. Any usage the
//! answer reports is not read: images are metered by count at the catalog's output image price,
//! and a model the catalog does not price is refused at admission.

use bytes::Bytes;
use litellm_domain::router::UpstreamErrorClass;
use litellm_ports::provider::UpstreamError;
use litellm_protocol::images;
use serde_json::{Map, Value, json};
use url::Url;

use crate::exchange::{malformed, refused};
use crate::services::ServiceImpl;
use crate::spec::SpecService;

const OPENAI_PREFIX: &str = "openai/";
const FLUX_PREFIX: &str = "flux";
const MAX_IMAGES: u32 = 4;
const FLUX_FORMATS: [&str; 2] = ["jpeg", "png"];
/// The vendor fields of a flux request (reference `AimlImageGenerationRequestParams`).
const FLUX_EXTRA: [&str; 3] = ["seed", "safety_tolerance", "enable_safety_checker"];
/// Where the answer's images are, in the order the reference looks.
const IMAGE_LISTS: [&str; 3] = ["/data", "/output/choices", "/images"];
const BASE64_KEYS: [&str; 2] = ["b64_json", "image_base64"];

pub(super) struct AimlImages;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Wire {
    OpenAi,
    Flux,
}

fn unsupported() -> UpstreamError {
    refused(UpstreamErrorClass::BadRequest)
}

fn wire_of(model: &str) -> Result<Wire, UpstreamError> {
    if model.len() > OPENAI_PREFIX.len() && model.starts_with(OPENAI_PREFIX) {
        Ok(Wire::OpenAi)
    } else if model.starts_with(FLUX_PREFIX) {
        Ok(Wire::Flux)
    } else {
        Err(unsupported())
    }
}

fn count(n: Option<u32>) -> Result<Option<u32>, UpstreamError> {
    match n {
        None | Some(1) => Ok(None),
        Some(n @ 2..=MAX_IMAGES) => Ok(Some(n)),
        Some(_) => Err(unsupported()),
    }
}

fn insert_some<T: Into<Value>>(wire: &mut Map<String, Value>, name: &str, value: Option<T>) {
    if let Some(value) = value {
        wire.insert(name.to_owned(), value.into());
    }
}

/// The OpenAI body of an `openai/` model: the reference's eight fields and no vendor field.
fn openai_body(request: images::GenerateRequest) -> Result<Value, UpstreamError> {
    if !request.extra.is_empty() {
        return Err(unsupported());
    }
    let mut wire = Map::from_iter([
        ("model".to_owned(), Value::String(request.model)),
        ("prompt".to_owned(), Value::String(request.prompt)),
    ]);
    insert_some(&mut wire, "n", count(request.n)?);
    insert_some(&mut wire, "size", request.size);
    insert_some(&mut wire, "quality", request.quality);
    insert_some(&mut wire, "response_format", request.response_format);
    insert_some(&mut wire, "output_format", request.output_format);
    insert_some(&mut wire, "background", request.background);
    insert_some(&mut wire, "moderation", request.moderation);
    insert_some(&mut wire, "output_compression", request.output_compression);
    Ok(Value::Object(wire))
}

fn image_size(size: &str) -> Result<Value, UpstreamError> {
    let (width, height) = size.split_once('x').ok_or_else(unsupported)?;
    let width = width.parse::<u32>().map_err(|_| unsupported())?;
    let height = height.parse::<u32>().map_err(|_| unsupported())?;
    if width == 0 || height == 0 {
        return Err(unsupported());
    }
    Ok(json!({"width": width, "height": height}))
}

/// The flux body: the OpenAI fields renamed as the reference renames them and the vendor fields
/// with the types its request type names.
fn flux_body(request: images::GenerateRequest) -> Result<Value, UpstreamError> {
    let unsupported_field = request
        .response_format
        .as_deref()
        .is_some_and(|format| format != "url")
        || request.quality.is_some()
        || request.output_compression.is_some()
        || request.background.is_some()
        || request.moderation.is_some();
    if unsupported_field {
        return Err(unsupported());
    }
    let mut wire = Map::from_iter([
        ("model".to_owned(), Value::String(request.model)),
        ("prompt".to_owned(), Value::String(request.prompt)),
    ]);
    insert_some(&mut wire, "num_images", count(request.n)?);
    if let Some(size) = request.size.as_deref() {
        wire.insert("image_size".to_owned(), image_size(size)?);
    }
    if let Some(format) = request.output_format {
        if !FLUX_FORMATS.contains(&format.as_str()) {
            return Err(unsupported());
        }
        wire.insert("output_format".to_owned(), Value::String(format));
    }
    for (name, value) in &request.extra {
        let typed = match name.as_str() {
            "seed" => value.as_u64().is_some_and(|seed| seed >= 1),
            "safety_tolerance" => value.is_string(),
            "enable_safety_checker" => value.is_boolean(),
            _ => false,
        };
        if !typed {
            return Err(unsupported());
        }
        wire.insert(name.clone(), value.clone());
    }
    Ok(Value::Object(wire))
}

/// One image of the answer as the canonical `{url}` or `{b64_json}`.
fn image_of(item: &Value) -> Result<Value, UpstreamError> {
    if let Some(Value::String(text)) = item.get("url") {
        let parsed = Url::parse(text).map_err(|_| malformed())?;
        if parsed.scheme() != "https" {
            return Err(malformed());
        }
        return Ok(json!({"url": text}));
    }
    BASE64_KEYS
        .iter()
        .find_map(|key| match item.get(*key) {
            Some(Value::String(data)) if !data.is_empty() => Some(json!({"b64_json": data})),
            _ => None,
        })
        .ok_or_else(malformed)
}

impl ServiceImpl for AimlImages {
    fn service(&self) -> SpecService {
        SpecService::ImagesGenerate
    }

    fn accepted_extra(&self) -> &'static [&'static str] {
        &FLUX_EXTRA
    }

    fn bounded_by_request(&self) -> bool {
        true
    }

    fn request(&self, request: Value) -> Result<Value, UpstreamError> {
        let request: images::GenerateRequest =
            serde_json::from_value(request).map_err(|_| unsupported())?;
        let unsupported_field = request.stream == Some(true)
            || request.partial_images.is_some()
            || request.style.is_some()
            || request.user.is_some()
            || request.safety_identifier.is_some();
        if unsupported_field {
            return Err(unsupported());
        }
        match wire_of(&request.model)? {
            Wire::OpenAi => openai_body(request),
            Wire::Flux => flux_body(request),
        }
    }

    fn response(&self, wire: Bytes) -> Result<Bytes, UpstreamError> {
        let answer: Value = serde_json::from_slice(&wire).map_err(|_| malformed())?;
        let items = IMAGE_LISTS
            .iter()
            .find_map(|pointer| answer.pointer(pointer))
            .and_then(Value::as_array)
            .filter(|items| !items.is_empty())
            .ok_or_else(malformed)?;
        let data = items.iter().map(image_of).collect::<Result<Vec<_>, _>>()?;
        serde_json::to_vec(&json!({"data": data}))
            .map(Bytes::from)
            .map_err(|_| malformed())
    }
}
