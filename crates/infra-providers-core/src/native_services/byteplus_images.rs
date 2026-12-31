//! BytePlus ModelArk image generation
//! (https://ai.byteplus.com/ark/region:ap-southeast-1/docs/image-generation-api, read 2026-12-31,
//! not recorded): `POST {base}/images/generations` for one image. An edit is the same body plus
//! `image`, its uploaded images read whole within the edit cap as `data:` URLs. The vendor's own
//! token counts are left out of the answer: an image is billed by its pixels, not by tokens.

use bytes::Bytes;
use litellm_ports::media::pixels_of;
use litellm_ports::provider::UpstreamError;
use litellm_protocol::{Extra, images};
use serde::Deserialize;
use serde_json::{Map, Value};

use super::edit_wire::{data_url, flag};
use super::video_wire::unsupported;
use crate::exchange::{malformed, parse_json};
use crate::services::{BufferedFile, ServiceImpl};
use crate::spec::SpecService;

const AUTO: &str = "auto";
const WATERMARK: &str = "watermark";
const MAX_EDIT_IMAGES: usize = 14;

/// The most pixels of the two lower price tiers: whole pixels within the 2,601,123.84 and
/// 4,624,220.16 of https://ai.byteplus.com/ark/region:ap-southeast-1/docs/model-pricing (read
/// 2026-12-31).
const MAX_1_5K_PIXELS: u64 = 2_601_123;
const MAX_2K_PIXELS: u64 = 4_624_220;

#[derive(Deserialize)]
struct Wire {
    created: Option<u64>,
    data: Vec<Item>,
}

/// One image, or with neither `url` nor `b64_json` the `error` of an image that failed.
#[derive(Deserialize)]
struct Item {
    url: Option<String>,
    b64_json: Option<String>,
    size: Option<String>,
    output_format: Option<String>,
}

/// The price tier of an image of `size`; the vendor renders 2K when the request leaves the size
/// open. A size above the tiers, or one that cannot be read, keeps its own text, which has no rate
/// of its own and is billed at the model's flat, highest one.
fn price_tier(size: Option<&str>) -> &str {
    match size {
        None | Some(AUTO | "2K") => "2K",
        Some("1K" | "1.5K") => "1.5K",
        Some(size) => match pixels(size) {
            Some(pixels) if pixels <= MAX_1_5K_PIXELS => "1.5K",
            Some(pixels) if pixels <= MAX_2K_PIXELS => "2K",
            Some(_) | None => size,
        },
    }
}

fn pixels(size: &str) -> Option<u64> {
    let (width, height) = pixels_of(size)?;
    u64::from(width)
        .checked_mul(u64::from(height))
        .filter(|pixels| *pixels > 0)
}

/// The body of a generation, or of an edit without its images: an edit carries the same fields, and
/// one a generation does not name is refused like any other unknown field.
fn body(request: Value) -> Result<Map<String, Value>, UpstreamError> {
    let request: images::GenerateRequest =
        serde_json::from_value(request).map_err(|_| unsupported())?;
    let unsupported_field = request.n.is_some_and(|n| n != 1)
        || request.quality.is_some()
        || request.output_compression.is_some()
        || request.stream.is_some()
        || request.partial_images.is_some()
        || request.moderation.is_some()
        || request.style.is_some()
        || request.user.is_some()
        || request.extra.keys().any(|name| name != WATERMARK);
    if unsupported_field {
        return Err(unsupported());
    }
    let mut wire = Map::from_iter([
        ("model".to_owned(), Value::String(request.model)),
        ("prompt".to_owned(), Value::String(request.prompt)),
    ]);
    let optional = [
        ("size", request.size.filter(|size| size != AUTO)),
        ("response_format", request.response_format),
        ("output_format", request.output_format),
        ("background", request.background),
        ("safety_identifier", request.safety_identifier),
    ];
    for (name, value) in optional {
        if let Some(value) = value {
            wire.insert(name.to_owned(), Value::String(value));
        }
    }
    if let Some(watermark) = request.extra.get(WATERMARK) {
        let watermark = flag(watermark).ok_or_else(unsupported)?;
        wire.insert(WATERMARK.to_owned(), Value::Bool(watermark));
    }
    Ok(wire)
}

pub(super) struct ByteplusImages;

impl ServiceImpl for ByteplusImages {
    fn service(&self) -> SpecService {
        SpecService::ImagesGenerate
    }

    fn bounded_by_request(&self) -> bool {
        true
    }

    fn accepted_extra(&self) -> &'static [&'static str] {
        &[WATERMARK]
    }

    fn billed_size(&self, size: Option<&str>) -> Option<String> {
        Some(price_tier(size).to_owned())
    }

    fn request(&self, request: Value) -> Result<Value, UpstreamError> {
        body(request).map(Value::Object)
    }

    /// The images that were made; an answer that holds none is a failed call.
    fn response(&self, wire: Bytes) -> Result<Bytes, UpstreamError> {
        let wire: Wire = parse_json(&wire)?;
        let made: Vec<Item> = wire
            .data
            .into_iter()
            .filter(|item| item.url.is_some() || item.b64_json.is_some())
            .collect();
        let first = made.first().ok_or_else(malformed)?;
        let mut extra = Extra::new();
        for (name, value) in [
            ("size", &first.size),
            ("output_format", &first.output_format),
        ] {
            if let Some(value) = value {
                extra.insert(name.to_owned(), Value::String(value.clone()));
            }
        }
        let canonical = images::Response {
            created: wire.created,
            data: made
                .into_iter()
                .map(|item| images::ImageData {
                    b64_json: item.b64_json,
                    url: item.url,
                    revised_prompt: None,
                    extra: Extra::new(),
                })
                .collect(),
            usage: None,
            extra,
        };
        serde_json::to_vec(&canonical)
            .map(Bytes::from)
            .map_err(|_| malformed())
    }
}

pub(super) struct ByteplusImageEdit;

impl ServiceImpl for ByteplusImageEdit {
    fn service(&self) -> SpecService {
        SpecService::ImagesEdit
    }

    fn bounded_by_request(&self) -> bool {
        true
    }

    fn accepted_extra(&self) -> &'static [&'static str] {
        ByteplusImages.accepted_extra()
    }

    fn billed_size(&self, size: Option<&str>) -> Option<String> {
        ByteplusImages.billed_size(size)
    }

    fn request(&self, _request: Value) -> Result<Value, UpstreamError> {
        Err(unsupported())
    }

    fn buffers_upload(&self) -> bool {
        true
    }

    fn max_edit_images(&self) -> Option<usize> {
        Some(MAX_EDIT_IMAGES)
    }

    fn edit_request(
        &self,
        fields: Value,
        images: Vec<BufferedFile>,
    ) -> Result<Value, UpstreamError> {
        let mut wire = body(fields)?;
        let urls = images
            .iter()
            .map(|image| data_url(image).map(Value::String))
            .collect::<Result<Vec<_>, _>>()?;
        wire.insert("image".to_owned(), Value::Array(urls));
        Ok(Value::Object(wire))
    }

    fn response(&self, wire: Bytes) -> Result<Bytes, UpstreamError> {
        ByteplusImages.response(wire)
    }
}
