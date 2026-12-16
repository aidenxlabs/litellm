use bytes::Bytes;
use litellm_domain::router::UpstreamErrorClass;
use litellm_ports::provider::UpstreamError;
use litellm_protocol::{Extra, images};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use url::Url;

use super::edit_wire::{data_url, edit_fields};
use crate::exchange::{malformed, refused, sent_failure};
use crate::services::{BufferedFile, PollStep, PollTarget, ServiceImpl};
use crate::spec::SpecService;

const MAX_IMAGES: u32 = 4;
const OUTPUT_FORMATS: [&str; 2] = ["jpeg", "png"];
const IMAGE_SIZES: [(&str, &str); 6] = [
    ("1024x1024", "square_hd"),
    ("512x512", "square"),
    ("1792x1024", "landscape_16_9"),
    ("1024x1792", "portrait_16_9"),
    ("1024x768", "landscape_4_3"),
    ("768x1024", "portrait_4_3"),
];
const ASPECT_RATIOS: [(&str, &str); 10] = [
    ("1024x1024", "1:1"),
    ("512x512", "1:1"),
    ("1792x1024", "16:9"),
    ("1024x1792", "9:16"),
    ("1024x768", "4:3"),
    ("768x1024", "3:4"),
    ("1536x1024", "3:2"),
    ("1024x1536", "2:3"),
    ("2048x876", "21:9"),
    ("876x2048", "9:21"),
];

pub(super) struct FalAiImages;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Family {
    Dev,
    Schnell,
    ProV11,
    Ultra,
}

#[derive(Deserialize)]
struct Submitted {
    status_url: String,
    response_url: String,
    cancel_url: String,
}

fn unsupported() -> UpstreamError {
    refused(UpstreamErrorClass::BadRequest)
}

fn family(model: &str) -> Result<Family, UpstreamError> {
    match model.to_ascii_lowercase().as_str() {
        "fal-ai/flux/dev" => Ok(Family::Dev),
        "fal-ai/flux/schnell" => Ok(Family::Schnell),
        "fal-ai/flux-pro/v1.1" => Ok(Family::ProV11),
        "fal-ai/flux-pro/v1.1-ultra" => Ok(Family::Ultra),
        _ => Err(unsupported()),
    }
}

fn mapped(size: &str, table: &[(&str, &'static str)]) -> Option<&'static str> {
    table
        .iter()
        .find(|(openai, _)| *openai == size)
        .map(|(_, fal)| *fal)
}

fn image_size(size: &str) -> Result<Value, UpstreamError> {
    if let Some(named) = mapped(size, &IMAGE_SIZES) {
        return Ok(Value::String(named.to_owned()));
    }
    let (width, height) = size.split_once('x').ok_or_else(unsupported)?;
    let width = width.parse::<u32>().map_err(|_| unsupported())?;
    let height = height.parse::<u32>().map_err(|_| unsupported())?;
    if width == 0 || height == 0 {
        return Err(unsupported());
    }
    Ok(json!({"width": width, "height": height}))
}

fn forwarded(
    wire: &mut Map<String, Value>,
    extra: &Extra,
    family: Family,
) -> Result<(), UpstreamError> {
    let guided = matches!(family, Family::ProV11 | Family::Ultra);
    for (name, value) in extra {
        let typed = match name.as_str() {
            "seed" => value.is_i64() || value.is_u64(),
            "enable_safety_checker" => value.is_boolean(),
            "num_inference_steps" => {
                matches!(family, Family::Dev | Family::Schnell)
                    && (value.is_i64() || value.is_u64())
            }
            "guidance_scale" => family == Family::Dev && value.is_number(),
            "safety_tolerance" => guided && value.is_string(),
            "enhance_prompt" => guided && value.is_boolean(),
            "raw" => family == Family::Ultra && value.is_boolean(),
            _ => false,
        };
        if !typed {
            return Err(unsupported());
        }
        wire.insert(name.clone(), value.clone());
    }
    Ok(())
}

fn image_url(image: &Value) -> Result<Value, UpstreamError> {
    let Some(Value::String(text)) = image.get("url") else {
        return Err(malformed());
    };
    let parsed = Url::parse(text).map_err(|_| malformed())?;
    if parsed.scheme() != "https" {
        return Err(malformed());
    }
    Ok(json!({"url": text}))
}

fn done(images: &Value) -> Result<PollStep, UpstreamError> {
    let Value::Array(images) = images else {
        return Err(malformed());
    };
    if images.is_empty() {
        return Err(malformed());
    }
    let data = images
        .iter()
        .map(image_url)
        .collect::<Result<Vec<_>, _>>()?;
    serde_json::to_vec(&json!({"data": data}))
        .map(|bytes| PollStep::Done(Bytes::from(bytes)))
        .map_err(|_| malformed())
}

fn origin_of(text: &str) -> Result<url::Origin, UpstreamError> {
    let parsed = Url::parse(text).map_err(|_| malformed())?;
    Ok(parsed.origin())
}

/// The fal.ai image edit (reference `litellm/llms/fal_ai/image_edit`, git a713ed6bab;
/// [协调方按推荐裁定 2026-12-07：ruling 153]). A GPT Image model under `openai/gpt-image-` is
/// served at `{model}/edit` (the suffix added when the model lacks it) with the images as
/// `image_urls` data URLs and `n`, `size`, `quality` and `background` renamed as the reference
/// renames them; `fal-ai/flux-lora-depth` takes one control image as `image_url` with `n` and
/// `size` only. The job goes through the same queue host and polling as a generation, so the key
/// never leaves the deployment's origin. Every other model is refused. A mask is refused (the
/// reference sends it as `mask_url`), as are a quality outside the vendor's tiers (the reference
/// falls back to `auto`) and every field the reference does not map.
pub(super) struct FalAiImageEdit;

const EDIT_SUFFIX: &str = "edit";
const GPT_IMAGE_PREFIX: &str = "openai/gpt-image-";
const FLUX_LORA_DEPTH: &str = "fal-ai/flux-lora-depth";
const GPT_QUALITIES: [&str; 5] = ["low", "medium", "high", "xhigh", "auto"];

#[derive(Clone, Copy, PartialEq, Eq)]
enum EditModel {
    GptImage,
    FluxLoraDepth,
}

fn edit_model(model: &str) -> Result<(EditModel, Vec<String>), UpstreamError> {
    let lower = model.to_ascii_lowercase();
    let kind = if lower == FLUX_LORA_DEPTH {
        EditModel::FluxLoraDepth
    } else if lower.len() > GPT_IMAGE_PREFIX.len() && lower.starts_with(GPT_IMAGE_PREFIX) {
        EditModel::GptImage
    } else {
        return Err(unsupported());
    };
    let mut segments: Vec<String> = lower.split('/').map(str::to_owned).collect();
    let safe = segments.iter().all(|segment| {
        !segment.is_empty()
            && segment != "."
            && segment != ".."
            && segment
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte))
    });
    if !safe {
        return Err(unsupported());
    }
    if kind == EditModel::GptImage && segments.last().map(String::as_str) != Some(EDIT_SUFFIX) {
        segments.push(EDIT_SUFFIX.to_owned());
    }
    Ok((kind, segments))
}

/// `WIDTHxHEIGHT` as the vendor's `{width, height}`, or `auto`.
fn edit_size(size: &str) -> Result<Value, UpstreamError> {
    if size == "auto" {
        return Ok(Value::String(size.to_owned()));
    }
    let (width, height) = size.split_once('x').ok_or_else(unsupported)?;
    let width = width.parse::<u32>().map_err(|_| unsupported())?;
    let height = height.parse::<u32>().map_err(|_| unsupported())?;
    if width == 0 || height == 0 {
        return Err(unsupported());
    }
    Ok(json!({"width": width, "height": height}))
}

fn gpt_quality(quality: &str) -> Result<&str, UpstreamError> {
    let normalized = match quality {
        "hd" => "high",
        "standard" => "medium",
        other => other,
    };
    GPT_QUALITIES
        .iter()
        .find(|known| **known == normalized)
        .copied()
        .ok_or_else(unsupported)
}

impl FalAiImageEdit {
    fn wire(
        request: images::EditRequest,
        kind: EditModel,
        images: &[BufferedFile],
    ) -> Result<Value, UpstreamError> {
        let unsupported_field = request
            .response_format
            .as_deref()
            .is_some_and(|format| format != "url")
            || request.output_format.is_some()
            || request.output_compression.is_some()
            || request.input_fidelity.is_some()
            || request.stream.is_some()
            || request.partial_images.is_some()
            || request.user.is_some()
            || request.safety_identifier.is_some()
            || !request.extra.is_empty()
            || (kind == EditModel::FluxLoraDepth
                && (request.quality.is_some() || request.background.is_some()));
        if unsupported_field {
            return Err(unsupported());
        }
        let mut wire = Map::from_iter([("prompt".to_owned(), Value::String(request.prompt))]);
        match (kind, images) {
            (EditModel::FluxLoraDepth, [image]) => {
                wire.insert("image_url".to_owned(), Value::String(data_url(image)?));
            }
            (EditModel::GptImage, [_, ..]) => {
                let urls = images.iter().map(data_url).collect::<Result<Vec<_>, _>>()?;
                wire.insert("image_urls".to_owned(), json!(urls));
            }
            _ => return Err(unsupported()),
        }
        match request.n.unwrap_or(1) {
            1 => {}
            n @ 2..=MAX_IMAGES => {
                wire.insert("num_images".to_owned(), json!(n));
            }
            _ => return Err(unsupported()),
        }
        if let Some(size) = request.size.as_deref() {
            wire.insert("image_size".to_owned(), edit_size(size)?);
        }
        if let Some(quality) = request.quality.as_deref() {
            wire.insert("quality".to_owned(), json!(gpt_quality(quality)?));
        }
        if let Some(background) = request.background {
            wire.insert("background".to_owned(), Value::String(background));
        }
        Ok(Value::Object(wire))
    }
}

impl ServiceImpl for FalAiImageEdit {
    fn service(&self) -> SpecService {
        SpecService::ImagesEdit
    }

    fn bounded_by_request(&self) -> bool {
        true
    }

    fn polls(&self) -> bool {
        true
    }

    fn buffers_upload(&self) -> bool {
        true
    }

    fn request(&self, _request: Value) -> Result<Value, UpstreamError> {
        Err(unsupported())
    }

    fn edit_request(
        &self,
        fields: Value,
        images: Vec<BufferedFile>,
    ) -> Result<Value, UpstreamError> {
        let request = edit_fields(fields)?;
        let (kind, _) = edit_model(&request.model)?;
        FalAiImageEdit::wire(request, kind, &images)
    }

    fn response(&self, wire: Bytes) -> Result<Bytes, UpstreamError> {
        FalAiImages.response(wire)
    }

    fn submit_path(&self, model: &str) -> Result<Vec<String>, UpstreamError> {
        edit_model(model).map(|(_, segments)| segments)
    }

    fn polling_url(&self, submitted: Bytes) -> Result<PollTarget, UpstreamError> {
        FalAiImages.polling_url(submitted)
    }

    fn poll_result(&self, polled: Bytes) -> Result<PollStep, UpstreamError> {
        FalAiImages.poll_result(polled)
    }
}

impl ServiceImpl for FalAiImages {
    fn service(&self) -> SpecService {
        SpecService::ImagesGenerate
    }

    fn accepted_extra(&self) -> &'static [&'static str] {
        &[
            "seed",
            "enable_safety_checker",
            "num_inference_steps",
            "guidance_scale",
            "safety_tolerance",
            "enhance_prompt",
            "raw",
        ]
    }

    fn bounded_by_request(&self) -> bool {
        true
    }

    fn polls(&self) -> bool {
        true
    }

    fn request(&self, request: Value) -> Result<Value, UpstreamError> {
        let request: images::GenerateRequest =
            serde_json::from_value(request).map_err(|_| unsupported())?;
        let family = family(&request.model)?;
        let unsupported_field = request.stream == Some(true)
            || request
                .response_format
                .as_deref()
                .is_some_and(|f| f != "url")
            || request
                .quality
                .as_deref()
                .is_some_and(|q| !matches!(q, "standard" | "auto"))
            || request.output_compression.is_some()
            || request.partial_images.is_some()
            || request.moderation.is_some()
            || request.background.is_some()
            || request.style.is_some()
            || request.safety_identifier.is_some();
        if unsupported_field {
            return Err(unsupported());
        }
        let mut wire = Map::from_iter([("prompt".to_owned(), Value::String(request.prompt))]);
        if let Some(format) = request.output_format {
            if !OUTPUT_FORMATS.contains(&format.as_str()) {
                return Err(unsupported());
            }
            wire.insert("output_format".to_owned(), Value::String(format));
        }
        if let Some(size) = request.size.as_deref() {
            if family == Family::Ultra {
                let ratio = mapped(size, &ASPECT_RATIOS).ok_or_else(unsupported)?;
                wire.insert("aspect_ratio".to_owned(), json!(ratio));
            } else {
                wire.insert("image_size".to_owned(), image_size(size)?);
            }
        }
        match request.n.unwrap_or(1) {
            1 => {}
            n @ 2..=MAX_IMAGES => {
                wire.insert("num_images".to_owned(), json!(n));
            }
            _ => return Err(unsupported()),
        }
        forwarded(&mut wire, &request.extra, family)?;
        Ok(Value::Object(wire))
    }

    fn response(&self, _wire: Bytes) -> Result<Bytes, UpstreamError> {
        Err(refused(UpstreamErrorClass::Server))
    }

    fn submit_path(&self, model: &str) -> Result<Vec<String>, UpstreamError> {
        family(model)?;
        Ok(model
            .to_ascii_lowercase()
            .split('/')
            .map(str::to_owned)
            .collect())
    }

    fn polling_url(&self, submitted: Bytes) -> Result<PollTarget, UpstreamError> {
        let submitted: Submitted = serde_json::from_slice(&submitted).map_err(|_| malformed())?;
        let origin = origin_of(&submitted.status_url)?;
        let together = origin == origin_of(&submitted.response_url)?
            && origin == origin_of(&submitted.cancel_url)?;
        if !together {
            return Err(malformed());
        }
        Ok(PollTarget::Url(submitted.status_url))
    }

    fn poll_result(&self, polled: Bytes) -> Result<PollStep, UpstreamError> {
        let Value::Object(fields) = serde_json::from_slice(&polled).map_err(|_| malformed())?
        else {
            return Err(malformed());
        };
        if let Some(images) = fields.get("images") {
            return done(images);
        }
        match fields.get("status").and_then(Value::as_str) {
            Some("IN_QUEUE" | "IN_PROGRESS") => Ok(PollStep::Running),
            Some("COMPLETED") => {
                if fields.get("error").is_some_and(|error| !error.is_null()) {
                    return Err(sent_failure(UpstreamErrorClass::Server));
                }
                match fields.get("response_url") {
                    Some(Value::String(url)) => Ok(PollStep::Next(url.clone())),
                    _ => Err(malformed()),
                }
            }
            _ => Err(malformed()),
        }
    }
}
