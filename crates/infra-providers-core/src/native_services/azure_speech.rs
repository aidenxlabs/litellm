use bytes::Bytes;
use litellm_domain::passthrough::provider::PARAM_REGION;
use litellm_domain::router::UpstreamErrorClass;
use litellm_ports::provider::{DeploymentField, DeploymentView, Need, UpstreamError};
use litellm_protocol::audio;
use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;
use serde_json::Value;
use url::Url;

use crate::exchange::{malformed, refused};
use crate::services::{RawBody, ServiceImpl};
use crate::spec::SpecService;

const VOICES: [(&str, &str); 6] = [
    ("alloy", "en-US-JennyNeural"),
    ("echo", "en-US-GuyNeural"),
    ("fable", "en-GB-RyanNeural"),
    ("onyx", "en-US-DavisNeural"),
    ("nova", "en-US-AmberNeural"),
    ("shimmer", "en-US-AriaNeural"),
];
const FORMATS: [(&str, &str); 4] = [
    ("mp3", "audio-24khz-48kbitrate-mono-mp3"),
    ("opus", "ogg-48khz-16bit-mono-opus"),
    ("wav", "riff-24khz-16bit-mono-pcm"),
    ("pcm", "raw-24khz-16bit-mono-pcm"),
];
const DEFAULT_FORMAT: &str = "audio-24khz-48kbitrate-mono-mp3";
const FORMAT_PREFIXES: [&str; 6] = ["audio-", "riff-", "raw-", "ogg-", "webm-", "amr-"];
const OUTPUT_FORMAT: &str = "x-microsoft-outputformat";
const SSML: &str = "application/ssml+xml";
const MAX_NAME_LEN: usize = 64;
const MIN_RATE: i32 = -50;
const MAX_RATE: i32 = 200;
/// The text to speech host family (`{region}.tts.speech.microsoft.com`) and the Cognitive Services
/// host family whose region names the same speech resource (reference
/// `litellm/llms/azure/text_to_speech/transformation.py`, `get_complete_url`).
const TTS_DOMAIN: &str = "tts.speech.microsoft.com";
const COGNITIVE_DOMAIN: &str = "api.cognitive.microsoft.com";
const MAX_REGION_LEN: usize = 32;

pub(super) struct AzureSpeech;

fn unsupported() -> UpstreamError {
    refused(UpstreamErrorClass::BadRequest)
}

/// An Azure region as the speech hosts carry it: lowercase letters and digits (`eastus`,
/// `westeurope`, `eastus2`), so the host built from it is one label below the official domain.
fn is_region(region: &str) -> bool {
    !region.is_empty()
        && region.len() <= MAX_REGION_LEN
        && region
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
}

/// What precedes an official speech domain in the host of `base` (empty for the bare domain);
/// `None` when the host is not in either official family.
fn host_region(base: &Url) -> Option<&str> {
    let host = base.host_str()?;
    [TTS_DOMAIN, COGNITIVE_DOMAIN]
        .into_iter()
        .find_map(|domain| {
            let prefix = host.strip_suffix(domain)?;
            if prefix.is_empty() {
                return Some(prefix);
            }
            prefix.strip_suffix('.')
        })
}

fn misconfigured(d: &DeploymentView<'_>) -> UpstreamError {
    tracing::error!(deployment = %d.row.id, "azure_speech_region_is_not_a_valid_azure_region");
    refused(UpstreamErrorClass::Server)
}

fn voice_name(voice: &Value) -> Result<&str, UpstreamError> {
    let Value::String(name) = voice else {
        return Err(unsupported());
    };
    let name = name.trim();
    let name = VOICES
        .iter()
        .find(|(openai, _)| *openai == name)
        .map_or(name, |(_, azure)| *azure);
    let plain = !name.is_empty()
        && name.len() <= MAX_NAME_LEN
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'));
    plain.then_some(name).ok_or_else(unsupported)
}

fn output_format(format: Option<&str>) -> Result<String, UpstreamError> {
    let Some(format) = format else {
        return Ok(DEFAULT_FORMAT.to_owned());
    };
    if let Some((_, azure)) = FORMATS.iter().find(|(openai, _)| *openai == format) {
        return Ok((*azure).to_owned());
    }
    let vendor = FORMAT_PREFIXES
        .iter()
        .any(|prefix| format.starts_with(prefix))
        && format.len() <= MAX_NAME_LEN
        && format
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-');
    vendor.then(|| format.to_owned()).ok_or_else(unsupported)
}

fn rate(speed: Option<f64>) -> Result<i32, UpstreamError> {
    let Some(speed) = speed else {
        return Ok(0);
    };
    let percent = Decimal::try_from(speed)
        .ok()
        .and_then(|speed| {
            ((speed - Decimal::ONE) * Decimal::ONE_HUNDRED)
                .round()
                .to_i32()
        })
        .ok_or_else(unsupported)?;
    (MIN_RATE..=MAX_RATE)
        .contains(&percent)
        .then_some(percent)
        .ok_or_else(unsupported)
}

/// The text of the `voice` element: the prosody markup and the escaped input. Azure bills every
/// character of it, markup included, while the `speak` and `voice` tags are free
/// (https://learn.microsoft.com/en-us/azure/ai-services/speech-service/text-to-speech, "Billable
/// characters", read 2026-12-11: "All markup within the text field of the request body in the SSML
/// format, except for <speak> and <voice> tags").
fn voice_text(request: &audio::SpeechRequest) -> Result<String, UpstreamError> {
    let percent = rate(request.speed)?;
    Ok(format!(
        "<prosody rate='{percent:+}%'>{}</prosody>",
        escaped(&request.input)
    ))
}

/// Han ideographs (hanzi, kanji, hanja), which Azure bills as two characters each (same page:
/// "Each Chinese character is counted as two characters for billing, including kanji used in
/// Japanese, hanja used in Korean, or hanzi used in other languages").
fn han(c: char) -> bool {
    matches!(
        u32::from(c),
        0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF | 0x20000..=0x2FA1F | 0x30000..=0x323AF
    )
}

fn billed(text: &str) -> u64 {
    text.chars().map(|c| if han(c) { 2 } else { 1 }).sum()
}

fn escaped(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

impl ServiceImpl for AzureSpeech {
    fn service(&self) -> SpecService {
        SpecService::AudioSpeech
    }

    fn bounded_by_request(&self) -> bool {
        true
    }

    fn deployment_fields(&self) -> Vec<DeploymentField> {
        vec![DeploymentField::text(PARAM_REGION, Need::Optional)]
    }

    /// The text to speech host of the deployment's region: its `region` parameter, else the region
    /// of its official base host (either family). A region outside the Azure form is refused before
    /// sending. A base outside both families is the platform's endpoint override, sent as it is
    /// under the URL policy of gateway-wide deployments; a tenant's (an organization's deployment, a
    /// request's own `api_base`) is refused, so a tenant's key only reaches an official host.
    fn service_base(
        &self,
        d: &DeploymentView<'_>,
        base: &Url,
    ) -> Result<Option<Url>, UpstreamError> {
        let named = d.provider_params.get(PARAM_REGION).map(String::as_str);
        if named.is_some_and(|region| !is_region(region)) {
            return Err(misconfigured(d));
        }
        let Some(hosted) = host_region(base) else {
            if d.tenant_target() {
                tracing::error!(deployment = %d.row.id, "azure_speech_tenant_base_is_not_an_official_host");
                return Err(refused(UpstreamErrorClass::Server));
            }
            return Ok(None);
        };
        if !is_region(hosted) {
            return Err(misconfigured(d));
        }
        let region = named.unwrap_or(hosted);
        Url::parse(&format!("https://{region}.{TTS_DOMAIN}"))
            .map(Some)
            .map_err(|_| misconfigured(d))
    }

    /// A request whose rate is refused is refused before sending, so its count is never billed.
    fn billed_characters(&self, request: &audio::SpeechRequest) -> Option<u64> {
        voice_text(request).ok().map(|text| billed(&text))
    }

    fn request(&self, request: Value) -> Result<Value, UpstreamError> {
        Ok(request)
    }

    fn raw_request(&self, request: &Value) -> Result<Option<RawBody>, UpstreamError> {
        let request: audio::SpeechRequest =
            serde_json::from_value(request.clone()).map_err(|_| unsupported())?;
        let unsupported_field = request.instructions.is_some()
            || request
                .stream_format
                .as_deref()
                .is_some_and(|format| format != "audio")
            || !request.extra.is_empty()
            || request.input.contains("<speak");
        if unsupported_field {
            return Err(unsupported());
        }
        let voice = voice_name(&request.voice)?;
        let format = output_format(request.response_format.as_deref())?;
        let text = voice_text(&request)?;
        let body = format!(
            "<speak version='1.0' xmlns='http://www.w3.org/2001/10/synthesis' xml:lang='en-US'>\
             <voice name='{voice}'>{text}</voice></speak>"
        );
        Ok(Some(RawBody {
            content_type: SSML,
            body: Bytes::from(body),
            headers: vec![(OUTPUT_FORMAT, format)],
        }))
    }

    fn response(&self, wire: Bytes) -> Result<Bytes, UpstreamError> {
        if wire.is_empty() {
            return Err(malformed());
        }
        Ok(wire)
    }
}
