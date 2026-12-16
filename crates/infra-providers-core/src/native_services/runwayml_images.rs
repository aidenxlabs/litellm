use bytes::Bytes;
use litellm_domain::router::UpstreamErrorClass;
use litellm_ports::provider::UpstreamError;
use litellm_protocol::{Extra, audio, images};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use url::Url;

use crate::exchange::{malformed, refused, sent_failure};
use crate::services::{PollStep, PollTarget, ServiceImpl};
use crate::spec::SpecService;

const MODELS: [&str; 2] = ["gen4_image", "gemini_2.5_flash"];
const SUBMIT: &str = "text_to_image";
const TASKS: &str = "tasks";
const DEFAULT_RATIO: &str = "1920:1080";
const RATIOS: [(&str, &str); 5] = [
    ("1024x1024", "1024:1024"),
    ("1792x1024", "1792:1024"),
    ("1024x1792", "1024:1792"),
    ("1920x1080", "1920:1080"),
    ("1080x1920", "1080:1920"),
];
const MAX_ID_LEN: usize = 128;

pub(super) struct RunwaymlImages;

#[derive(Deserialize)]
struct Submitted {
    id: String,
}

#[derive(Deserialize)]
struct Task {
    status: String,
    output: Option<Vec<Value>>,
}

fn unsupported() -> UpstreamError {
    refused(UpstreamErrorClass::BadRequest)
}

fn model_name(model: &str) -> Result<String, UpstreamError> {
    let lower = model.to_ascii_lowercase();
    MODELS
        .contains(&lower.as_str())
        .then_some(lower)
        .ok_or_else(unsupported)
}

fn forwarded(wire: &mut Map<String, Value>, extra: &Extra) -> Result<(), UpstreamError> {
    for (name, value) in extra {
        if name != "seed" || !(value.is_i64() || value.is_u64()) {
            return Err(unsupported());
        }
        wire.insert(name.clone(), value.clone());
    }
    Ok(())
}

fn image_url(item: &Value) -> Result<Value, UpstreamError> {
    let text = match item {
        Value::String(text) => text,
        Value::Object(fields) => match fields.get("url") {
            Some(Value::String(text)) => text,
            _ => return Err(malformed()),
        },
        _ => return Err(malformed()),
    };
    let parsed = Url::parse(text).map_err(|_| malformed())?;
    if parsed.scheme() != "https" {
        return Err(malformed());
    }
    Ok(json!({"url": text}))
}

/// The task a submit answer names, polled at `tasks/{id}` below the deployment's service path; the
/// id must be a short run of letters, digits, dash or underscore.
fn task_target(submitted: &[u8]) -> Result<PollTarget, UpstreamError> {
    let submitted: Submitted = serde_json::from_slice(submitted).map_err(|_| malformed())?;
    let valid = !submitted.id.is_empty()
        && submitted.id.len() <= MAX_ID_LEN
        && submitted
            .id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    if !valid {
        return Err(malformed());
    }
    Ok(PollTarget::Under(vec![TASKS.to_owned(), submitted.id]))
}

impl ServiceImpl for RunwaymlImages {
    fn service(&self) -> SpecService {
        SpecService::ImagesGenerate
    }

    fn accepted_extra(&self) -> &'static [&'static str] {
        &["seed"]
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
        let model = model_name(&request.model)?;
        let unsupported_field = request.stream == Some(true)
            || request.n.is_some_and(|n| n != 1)
            || request
                .response_format
                .as_deref()
                .is_some_and(|f| f != "url")
            || request
                .quality
                .as_deref()
                .is_some_and(|q| !matches!(q, "standard" | "auto"))
            || request.output_format.is_some()
            || request.output_compression.is_some()
            || request.partial_images.is_some()
            || request.moderation.is_some()
            || request.background.is_some()
            || request.style.is_some()
            || request.safety_identifier.is_some();
        if unsupported_field {
            return Err(unsupported());
        }
        let ratio = match request.size.as_deref() {
            None => DEFAULT_RATIO,
            Some(size) => RATIOS
                .iter()
                .find(|(openai, _)| *openai == size)
                .map(|(_, ratio)| *ratio)
                .ok_or_else(unsupported)?,
        };
        let mut wire = Map::from_iter([
            ("model".to_owned(), Value::String(model)),
            ("promptText".to_owned(), Value::String(request.prompt)),
            ("ratio".to_owned(), Value::String(ratio.to_owned())),
        ]);
        forwarded(&mut wire, &request.extra)?;
        Ok(Value::Object(wire))
    }

    fn response(&self, _wire: Bytes) -> Result<Bytes, UpstreamError> {
        Err(refused(UpstreamErrorClass::Server))
    }

    fn submit_path(&self, model: &str) -> Result<Vec<String>, UpstreamError> {
        model_name(model).map(|_| vec![SUBMIT.to_owned()])
    }

    fn polling_url(&self, submitted: Bytes) -> Result<PollTarget, UpstreamError> {
        task_target(&submitted)
    }

    fn poll_result(&self, polled: Bytes) -> Result<PollStep, UpstreamError> {
        let task: Task = serde_json::from_slice(&polled).map_err(|_| malformed())?;
        match task.status.as_str() {
            "PENDING" | "RUNNING" | "THROTTLED" => Ok(PollStep::Running),
            "SUCCEEDED" => {
                let items = task
                    .output
                    .filter(|o| !o.is_empty())
                    .ok_or_else(malformed)?;
                let data = items.iter().map(image_url).collect::<Result<Vec<_>, _>>()?;
                serde_json::to_vec(&json!({"data": data}))
                    .map(|bytes| PollStep::Done(Bytes::from(bytes)))
                    .map_err(|_| malformed())
            }
            "FAILED" | "CANCELLED" => Err(sent_failure(UpstreamErrorClass::Server)),
            _ => Err(malformed()),
        }
    }
}

/// RunwayML text to speech (reference `litellm/llms/runwayml/text_to_speech/transformation.py`,
/// git a713ed6bab; [协调方按推荐裁定 2026-12-07：ruling 153]): `POST {base}/v1/text_to_speech` of
/// `{model, promptText, voice: {type: "runway-preset", presetId}}` answers a task, polled at
/// `GET {base}/v1/tasks/{id}` until `SUCCEEDED`; the first `output` item is the address of the
/// audio, which the engine fetches with no credential through the outbound URL policy, and only
/// from an https address on the hosts below. An OpenAI voice is mapped to the reference's preset,
/// any other voice name is sent as the preset id, and a voice object must be the preset shape.
/// Only `eleven_multilingual_v2`, the model the catalog prices, is declared. The reference sends
/// every other parameter through unread; here `response_format`, `speed`, `instructions`, a
/// stream and every vendor field are refused. Billed per input character at the catalog price.
pub(super) struct RunwaymlTts;

const TTS_MODELS: [&str; 1] = ["eleven_multilingual_v2"];
const TTS_SUBMIT: &str = "text_to_speech";
const VOICE_TYPE: &str = "runway-preset";
const MAX_PRESET_LEN: usize = 64;
/// The reference's `VOICE_MAPPINGS` of the OpenAI voices.
const VOICES: [(&str, &str); 6] = [
    ("alloy", "Maya"),
    ("echo", "James"),
    ("fable", "Bernard"),
    ("onyx", "Vincent"),
    ("nova", "Serene"),
    ("shimmer", "Ella"),
];
/// The hosts the audio is fetched from: the delivery hosts the reference's examples name.
const AUDIO_HOSTS: [&str; 2] = ["cloudfront.net", "storage.googleapis.com"];

fn tts_model(model: &str) -> Result<&'static str, UpstreamError> {
    TTS_MODELS
        .iter()
        .find(|known| **known == model)
        .copied()
        .ok_or_else(unsupported)
}

fn preset(id: &str) -> Result<Value, UpstreamError> {
    let plain = !id.is_empty()
        && id.len() <= MAX_PRESET_LEN
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == ' ');
    if !plain {
        return Err(unsupported());
    }
    Ok(json!({"type": VOICE_TYPE, "presetId": id}))
}

fn voice(voice: &Value) -> Result<Value, UpstreamError> {
    match voice {
        Value::String(name) => {
            let mapped = VOICES
                .iter()
                .find(|(openai, _)| *openai == name.as_str())
                .map_or(name.as_str(), |(_, preset)| *preset);
            preset(mapped)
        }
        Value::Object(fields) => {
            let shaped =
                fields.len() == 2 && fields.get("type").and_then(Value::as_str) == Some(VOICE_TYPE);
            match fields.get("presetId").and_then(Value::as_str) {
                Some(id) if shaped => preset(id),
                _ => Err(unsupported()),
            }
        }
        _ => Err(unsupported()),
    }
}

fn host_allowed(host: &str) -> bool {
    AUDIO_HOSTS
        .iter()
        .any(|allowed| host == *allowed || host.ends_with(&format!(".{allowed}")))
}

impl ServiceImpl for RunwaymlTts {
    fn service(&self) -> SpecService {
        SpecService::AudioSpeech
    }

    fn bounded_by_request(&self) -> bool {
        true
    }

    fn polls(&self) -> bool {
        true
    }

    fn request(&self, request: Value) -> Result<Value, UpstreamError> {
        let request: audio::SpeechRequest =
            serde_json::from_value(request).map_err(|_| unsupported())?;
        let model = tts_model(&request.model)?;
        let unsupported_field = request.response_format.is_some()
            || request.speed.is_some()
            || request.instructions.is_some()
            || request.stream_format.is_some()
            || !request.extra.is_empty();
        if unsupported_field {
            return Err(unsupported());
        }
        Ok(json!({
            "model": model,
            "promptText": request.input,
            "voice": voice(&request.voice)?,
        }))
    }

    fn response(&self, _wire: Bytes) -> Result<Bytes, UpstreamError> {
        Err(refused(UpstreamErrorClass::Server))
    }

    fn submit_path(&self, model: &str) -> Result<Vec<String>, UpstreamError> {
        tts_model(model).map(|_| vec![TTS_SUBMIT.to_owned()])
    }

    fn polling_url(&self, submitted: Bytes) -> Result<PollTarget, UpstreamError> {
        task_target(&submitted)
    }

    /// The address of the audio, as text, for the engine to fetch.
    fn poll_result(&self, polled: Bytes) -> Result<PollStep, UpstreamError> {
        let task: Task = serde_json::from_slice(&polled).map_err(|_| malformed())?;
        match task.status.as_str() {
            "PENDING" | "RUNNING" | "THROTTLED" => Ok(PollStep::Running),
            "SUCCEEDED" => match task.output.as_deref() {
                Some([Value::String(url), ..]) => Ok(PollStep::Done(Bytes::from(url.clone()))),
                _ => Err(malformed()),
            },
            "FAILED" | "CANCELLED" => Err(sent_failure(UpstreamErrorClass::Server)),
            _ => Err(malformed()),
        }
    }

    fn fetches_result(&self) -> bool {
        true
    }

    fn result_url_allowed(&self, url: &Url) -> bool {
        url.scheme() == "https"
            && url.username().is_empty()
            && url.password().is_none()
            && url.port().is_none()
            && url.host_str().is_some_and(host_allowed)
    }
}
