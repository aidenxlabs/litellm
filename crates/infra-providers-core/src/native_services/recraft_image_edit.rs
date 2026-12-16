//! Recraft image-to-image (reference `litellm/llms/recraft/image_edit/transformation.py`, git
//! a713ed6bab; [协调方按推荐裁定 2026-12-07：ruling 142]): a multipart `POST
//! {base}/v1/images/imageToImage` of `model`, `prompt`, `strength` (0.2 when the request names
//! none), `n`, `response_format` and `style`, with the one image as the `image` part, answered
//! with the OpenAI `data[]`. The reference takes the first of several images; here a second
//! image, a mask and every field the vendor does not take are refused before anything is sent.

use bytes::Bytes;
use litellm_domain::router::UpstreamErrorClass;
use litellm_ports::provider::UpstreamError;
use serde_json::{Map, Value, json};

use super::edit_wire::edit_fields;
use crate::exchange::refused;
use crate::services::ServiceImpl;
use crate::spec::SpecService;

/// The reference's `DEFAULT_STRENGTH`.
const DEFAULT_STRENGTH: f64 = 0.2;
const IMAGE_PART: [&str; 1] = ["image"];
const RESPONSE_FORMATS: [&str; 2] = ["url", "b64_json"];

pub(super) struct RecraftImageEdit;

fn unsupported() -> UpstreamError {
    refused(UpstreamErrorClass::BadRequest)
}

/// A strength the vendor takes: a number from 0 to 1.
fn strength(value: &Value) -> Result<Value, UpstreamError> {
    value
        .as_f64()
        .filter(|strength| (0.0..=1.0).contains(strength))
        .map(|strength| json!(strength))
        .ok_or_else(unsupported)
}

impl ServiceImpl for RecraftImageEdit {
    fn service(&self) -> SpecService {
        SpecService::ImagesEdit
    }

    fn accepted_extra(&self) -> &'static [&'static str] {
        &["strength", "style"]
    }

    fn bounded_by_request(&self) -> bool {
        true
    }

    fn request(&self, _request: Value) -> Result<Value, UpstreamError> {
        Err(unsupported())
    }

    fn response(&self, wire: Bytes) -> Result<Bytes, UpstreamError> {
        Ok(wire)
    }

    fn form_fields(&self, fields: Value) -> Result<Value, UpstreamError> {
        let request = edit_fields(fields)?;
        let unsupported_field = request.size.is_some()
            || request.quality.is_some()
            || request
                .response_format
                .as_deref()
                .is_some_and(|format| !RESPONSE_FORMATS.contains(&format))
            || request.output_format.is_some()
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
        let mut form = Map::from_iter([
            ("model".to_owned(), Value::String(request.model)),
            ("prompt".to_owned(), Value::String(request.prompt)),
            ("strength".to_owned(), json!(DEFAULT_STRENGTH)),
        ]);
        if let Some(n) = request.n {
            form.insert("n".to_owned(), json!(n));
        }
        if let Some(format) = request.response_format {
            form.insert("response_format".to_owned(), Value::String(format));
        }
        for (name, value) in &request.extra {
            let value = match name.as_str() {
                "strength" => strength(value)?,
                "style" => value
                    .as_str()
                    .map(|style| json!(style))
                    .ok_or_else(unsupported)?,
                _ => return Err(unsupported()),
            };
            form.insert(name.clone(), value);
        }
        Ok(Value::Object(form))
    }

    /// One `image` part: no `image[]` list and no mask.
    fn edit_parts(&self) -> &'static [&'static str] {
        &IMAGE_PART
    }

    fn max_edit_images(&self) -> Option<usize> {
        Some(1)
    }
}
