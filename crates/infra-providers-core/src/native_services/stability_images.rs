use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use bytes::Bytes;
use jiff::Timestamp;
use litellm_domain::router::UpstreamErrorClass;
use litellm_ports::provider::UpstreamError;
use litellm_protocol::images;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::edit_wire::{edit_fields, whole};
use crate::exchange::{malformed, refused, sent_failure};
use crate::services::{ServiceImpl, ServiceTarget};
use crate::spec::SpecService;

const SUCCESS: &str = "SUCCESS";
const CONTENT_FILTERED: &str = "CONTENT_FILTERED";
const GENERATE: [&str; 3] = ["v2beta", "stable-image", "generate"];
const SD3: &str = "sd3";
const SD3_VARIANTS: [&str; 6] = [
    "sd3.5-large",
    "sd3.5-large-turbo",
    "sd3.5-medium",
    "sd3-large",
    "sd3-large-turbo",
    "sd3-medium",
];
const ULTRA_MODEL: &str = "stable-image-ultra";
const CORE_MODEL: &str = "stable-image-core";
const OUTPUT_FORMATS: [&str; 3] = ["jpeg", "png", "webp"];
const DEFAULT_FORMAT: &str = "png";
const SIZES: [(&str, &str); 5] = [
    ("1024x1024", "1:1"),
    ("1792x1024", "16:9"),
    ("1024x1792", "9:16"),
    ("512x512", "1:1"),
    ("256x256", "1:1"),
];
const ASPECT_RATIOS: [&str; 11] = [
    "1:1", "16:9", "9:16", "4:3", "3:4", "21:9", "9:21", "3:2", "2:3", "5:4", "4:5",
];
const MAX_SEED: u64 = 4_294_967_294;
const MAX_NEGATIVE_PROMPT_BYTES: usize = 10_000;
const MAX_STYLE_PRESET_LEN: usize = 32;
const MAX_IMAGE_BYTES: usize = 32 * 1024 * 1024;
const WEBP: &[u8] = b"WEBP";
const IMAGE_MAGIC: [&[u8]; 2] = [b"\xff\xd8\xff", b"\x89PNG\r\n\x1a\n"];

pub(super) struct StabilityImages;

#[derive(Deserialize)]
struct Wire {
    image: Option<String>,
    finish_reason: Option<String>,
    errors: Option<Value>,
}

fn unsupported() -> UpstreamError {
    refused(UpstreamErrorClass::BadRequest)
}

fn endpoint(model: &str) -> Result<(&'static str, bool), UpstreamError> {
    let name = model.to_ascii_lowercase();
    match name.as_str() {
        SD3 => Ok(("sd3", false)),
        ULTRA_MODEL => Ok(("ultra", false)),
        CORE_MODEL => Ok(("core", false)),
        variant if SD3_VARIANTS.contains(&variant) => Ok(("sd3", true)),
        _ => Err(unsupported()),
    }
}

fn parse(request: &Value) -> Result<images::GenerateRequest, UpstreamError> {
    serde_json::from_value(request.clone()).map_err(|_| unsupported())
}

fn is_plain(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= MAX_STYLE_PRESET_LEN
        && text
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

fn forwarded(
    wire: &mut Map<String, Value>,
    request: &images::GenerateRequest,
) -> Result<(), UpstreamError> {
    for (name, value) in &request.extra {
        let typed = match name.as_str() {
            "negative_prompt" => value
                .as_str()
                .is_some_and(|text| text.len() <= MAX_NEGATIVE_PROMPT_BYTES),
            "seed" => value.as_u64().is_some_and(|seed| seed <= MAX_SEED),
            "style_preset" => value.as_str().is_some_and(is_plain),
            "aspect_ratio" => {
                request.size.is_none()
                    && value
                        .as_str()
                        .is_some_and(|ratio| ASPECT_RATIOS.contains(&ratio))
            }
            _ => false,
        };
        if !typed {
            return Err(unsupported());
        }
        wire.insert(name.clone(), value.clone());
    }
    Ok(())
}

fn is_image(bytes: &[u8]) -> bool {
    let riff = bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(WEBP);
    riff || IMAGE_MAGIC.iter().any(|magic| bytes.starts_with(magic))
}

impl ServiceImpl for StabilityImages {
    fn service(&self) -> SpecService {
        SpecService::ImagesGenerate
    }

    fn accepted_extra(&self) -> &'static [&'static str] {
        &["negative_prompt", "seed", "style_preset", "aspect_ratio"]
    }

    fn bounded_by_request(&self) -> bool {
        true
    }

    fn request(&self, request: Value) -> Result<Value, UpstreamError> {
        Ok(request)
    }

    fn target(&self, request: &Value) -> Result<ServiceTarget, UpstreamError> {
        let (last, _) = endpoint(&parse(request)?.model)?;
        Ok(ServiceTarget {
            segments: GENERATE
                .iter()
                .chain([&last])
                .map(|segment| (*segment).to_owned())
                .collect(),
            query: Vec::new(),
        })
    }

    fn form_request(&self, request: &Value) -> Result<Option<Value>, UpstreamError> {
        let request = parse(request)?;
        let (_, named) = endpoint(&request.model)?;
        let unsupported_field = request.n.is_some_and(|n| n != 1)
            || request.stream == Some(true)
            || request
                .response_format
                .as_deref()
                .is_some_and(|format| format != "b64_json")
            || request
                .quality
                .as_deref()
                .is_some_and(|quality| !matches!(quality, "standard" | "auto"))
            || request.output_compression.is_some()
            || request.partial_images.is_some()
            || request.moderation.is_some()
            || request.background.is_some()
            || request.style.is_some()
            || request.safety_identifier.is_some();
        if unsupported_field {
            return Err(unsupported());
        }
        let format = request.output_format.as_deref().unwrap_or(DEFAULT_FORMAT);
        if !OUTPUT_FORMATS.contains(&format) {
            return Err(unsupported());
        }
        let mut wire = Map::from_iter([
            ("prompt".to_owned(), Value::String(request.prompt.clone())),
            ("output_format".to_owned(), Value::String(format.to_owned())),
        ]);
        if named {
            wire.insert(
                "model".to_owned(),
                Value::String(request.model.to_ascii_lowercase()),
            );
        }
        if let Some(size) = request.size.as_deref() {
            let (_, ratio) = SIZES
                .iter()
                .find(|(openai, _)| *openai == size)
                .ok_or_else(unsupported)?;
            wire.insert("aspect_ratio".to_owned(), json!(ratio));
        }
        forwarded(&mut wire, &request)?;
        Ok(Some(Value::Object(wire)))
    }

    fn response(&self, wire: Bytes) -> Result<Bytes, UpstreamError> {
        let wire: Wire = serde_json::from_slice(&wire).map_err(|_| malformed())?;
        if wire.errors.is_some() {
            return Err(malformed());
        }
        match wire.finish_reason.as_deref() {
            Some(SUCCESS) => {}
            Some(CONTENT_FILTERED) => return Err(sent_failure(UpstreamErrorClass::BadRequest)),
            _ => return Err(malformed()),
        }
        let image = wire.image.ok_or_else(malformed)?;
        let decoded = STANDARD.decode(&image).map_err(|_| malformed())?;
        if decoded.len() > MAX_IMAGE_BYTES || !is_image(&decoded) {
            return Err(malformed());
        }
        let body = json!({
            "created": Timestamp::now().as_second(),
            "data": [{"b64_json": image}],
        });
        serde_json::to_vec(&body)
            .map(Bytes::from)
            .map_err(|_| malformed())
    }
}

/// The Stability AI image edits (reference `litellm/llms/stability/image_edit` and
/// `litellm/types/llms/stability.py` `STABILITY_EDIT_ENDPOINTS`, git a713ed6bab;
/// [协调方按推荐裁定 2026-12-07：ruling 153]): a multipart `POST {base}/v2beta/stable-image/
/// {edit|upscale|control}/{model}` of the text fields below and the `image`, `mask`, `init_image`
/// and `style_image` parts, answered like a generation (JSON with a base64 image). The model picks
/// the route from an exact list of the fourteen; the reference's substring match and its fallback
/// to inpaint for any other model are refused. `size` becomes `aspect_ratio` for the reference's
/// five sizes, `n` must be 1 (the vendor answers one image) and the answer is `b64_json` only; the
/// vendor fields are the reference's list, each checked for its type, every other field refused.
pub(super) struct StabilityImageEdit;

const EDIT_ROUTES: [(&str, &str); 14] = [
    ("inpaint", "edit"),
    ("outpaint", "edit"),
    ("erase", "edit"),
    ("search-and-replace", "edit"),
    ("search-and-recolor", "edit"),
    ("remove-background", "edit"),
    ("replace-background-and-relight", "edit"),
    ("fast", "upscale"),
    ("conservative", "upscale"),
    ("creative", "upscale"),
    ("sketch", "control"),
    ("structure", "control"),
    ("style", "control"),
    ("style-transfer", "control"),
];
const EDIT_PARTS: [&str; 4] = ["image", "mask", "init_image", "style_image"];
/// The image parts besides the mask: the image, or the init and style images of a transfer.
const MAX_EDIT_IMAGES: usize = 2;
const EDIT_TEXT: [&str; 5] = [
    "negative_prompt",
    "mode",
    "style_preset",
    "search_prompt",
    "select_prompt",
];
const EDIT_WHOLE: [&str; 5] = ["left", "bottom", "right", "top", "grow_mask"];
const EDIT_FRACTIONS: [&str; 5] = [
    "strength",
    "creativity",
    "control_strength",
    "composition_fidelity",
    "change_strength",
];
const EDIT_EXTRA: [&str; 17] = [
    "negative_prompt",
    "mode",
    "style_preset",
    "search_prompt",
    "select_prompt",
    "left",
    "bottom",
    "right",
    "top",
    "grow_mask",
    "strength",
    "creativity",
    "control_strength",
    "composition_fidelity",
    "change_strength",
    "seed",
    "aspect_ratio",
];

fn edit_route(model: &str) -> Result<[&'static str; 4], UpstreamError> {
    let name = model.to_ascii_lowercase();
    EDIT_ROUTES
        .iter()
        .find(|(route, _)| *route == name)
        .map(|&(route, group)| ["v2beta", "stable-image", group, route])
        .ok_or_else(unsupported)
}

/// A number from a JSON number or its text in a form, within 0 to 1.
fn fraction(value: &Value) -> Option<f64> {
    match value {
        Value::Number(number) => number.as_f64(),
        Value::String(text) => text.parse::<f64>().ok(),
        _ => None,
    }
    .filter(|fraction| (0.0..=1.0).contains(fraction))
}

fn edit_value(name: &str, value: &Value, sized: bool) -> Result<Value, UpstreamError> {
    let text = |value: &Value| value.as_str().map(|text| Value::String(text.to_owned()));
    let typed = if EDIT_TEXT.contains(&name) {
        text(value).filter(|text| {
            text.as_str()
                .is_some_and(|text| text.len() <= MAX_NEGATIVE_PROMPT_BYTES)
        })
    } else if EDIT_WHOLE.contains(&name) {
        whole(value).map(|number| json!(number))
    } else if EDIT_FRACTIONS.contains(&name) {
        fraction(value).map(|number| json!(number))
    } else if name == "seed" {
        whole(value)
            .filter(|seed| *seed <= MAX_SEED)
            .map(|seed| json!(seed))
    } else if name == "aspect_ratio" && !sized {
        text(value).filter(|ratio| {
            ratio
                .as_str()
                .is_some_and(|ratio| ASPECT_RATIOS.contains(&ratio))
        })
    } else {
        None
    };
    typed.ok_or_else(unsupported)
}

impl ServiceImpl for StabilityImageEdit {
    fn service(&self) -> SpecService {
        SpecService::ImagesEdit
    }

    fn accepted_extra(&self) -> &'static [&'static str] {
        &EDIT_EXTRA
    }

    fn bounded_by_request(&self) -> bool {
        true
    }

    fn request(&self, _request: Value) -> Result<Value, UpstreamError> {
        Err(unsupported())
    }

    fn response(&self, wire: Bytes) -> Result<Bytes, UpstreamError> {
        StabilityImages.response(wire)
    }

    fn model_segments(&self, model: &str) -> Vec<String> {
        edit_route(model).map_or_else(
            |_| Vec::new(),
            |route| route.iter().map(|segment| (*segment).to_owned()).collect(),
        )
    }

    fn serves_model(&self, model: &str) -> bool {
        edit_route(model).is_ok()
    }

    fn form_fields(&self, fields: Value) -> Result<Value, UpstreamError> {
        let request = edit_fields(fields)?;
        edit_route(&request.model)?;
        let unsupported_field = request.n.is_some_and(|n| n != 1)
            || request
                .response_format
                .as_deref()
                .is_some_and(|format| format != "b64_json")
            || request.quality.is_some()
            || request.output_compression.is_some()
            || request.background.is_some()
            || request.input_fidelity.is_some()
            || request.stream.is_some()
            || request.partial_images.is_some()
            || request.user.is_some()
            || request.safety_identifier.is_some();
        if unsupported_field {
            return Err(unsupported());
        }
        let format = request.output_format.as_deref().unwrap_or(DEFAULT_FORMAT);
        if !OUTPUT_FORMATS.contains(&format) {
            return Err(unsupported());
        }
        let mut form =
            Map::from_iter([("output_format".to_owned(), Value::String(format.to_owned()))]);
        if !request.prompt.is_empty() {
            form.insert("prompt".to_owned(), Value::String(request.prompt.clone()));
        }
        if let Some(size) = request.size.as_deref() {
            let (_, ratio) = SIZES
                .iter()
                .find(|(openai, _)| *openai == size)
                .ok_or_else(unsupported)?;
            form.insert("aspect_ratio".to_owned(), json!(ratio));
        }
        for (name, value) in &request.extra {
            let value = edit_value(name, value, request.size.is_some())?;
            form.insert(name.clone(), value);
        }
        Ok(Value::Object(form))
    }

    fn edit_parts(&self) -> &'static [&'static str] {
        &EDIT_PARTS
    }

    fn max_edit_images(&self) -> Option<usize> {
        Some(MAX_EDIT_IMAGES)
    }
}
