//! `prompt_security` (§8.20.10): Prompt Security `POST {api_base}/api/protect` with the key in
//! the `APP-ID` header. A request sends its non-empty texts as user `messages` in one call and
//! reads `result.prompt`, a response sends each non-empty text as `response` in its own call and
//! reads `result.response`. The side's `action` decides: `allow` allows, `block` blocks, `modify`
//! rewrites (`modified_messages[].content` one per message sent, or `modified_text`) and is a
//! failure when the rewrite does not line up. An answer without the side's object or with any
//! other action is a failure, where the reference lets it through. `api_base` is the account's
//! own and required.
//!
//! The wire is from the reference implementation
//! (litellm/proxy/guardrails/guardrail_hooks/prompt_security/prompt_security.py, read
//! 2026-11-25). The two public integrations disagree on the answer shape (`result.prompt.action`
//! against `is_blocked`), and the `action` values other than `block` and `modify` are not
//! documented anywhere read, so only `allow` is accepted as a pass. The reference's key alias
//! header and tool-result scan are not implemented. Unverified: rate limits and the full set of
//! actions.
//!
//! Files and images (ruling 253, the reference's contract): before the texts of a request are
//! sent, every image of the request and every file it carries inline (a chat `file` part's
//! `file_data`, a Responses `input_file`, an Anthropic base64 `document`) is sanitized one by
//! one: `POST {api_base}/api/sanitizeFile` uploads the decoded bytes as the multipart field
//! `file` (named `image.<subtype>`, or `document.pdf`, `document.docx`, `document.xlsx`,
//! `document.<subtype>` as the reference names them) with the `APP-ID` key, the answer's
//! `jobId` is then polled with `GET {api_base}/api/sanitizeFile?jobId=...` every
//! `file_poll_interval_ms` (2000 by default) at most `file_poll_attempts` times (30 by default)
//! while the status is `created` or `in progress`. A `done` job's `metadata.action` decides:
//! `allow` lets the file through, `block` blocks, and `modify` blocks too, because an attachment
//! cannot be rewritten (the reference's default `block_on_file_modify`; `false` is not offered).
//! A missing or unknown action, a missing `jobId` and any other status are failures, where the
//! reference reads a missing action as `allow`. A job that is still running after the last poll
//! is `Unreachable`, so the instance's `on_unreachable` decides (closed by default; the
//! reference fails open by default, `file_sanitization_fail_open`). The framework's `timeout_ms`
//! bounds the whole check, polls included, so an instance that waits for files needs one above
//! the polling time. Images and files leave the gateway only when the instance declares the
//! `images` data category; a request that carries them when it does not, an image whose bytes
//! the request does not carry inline (a URL, a provider file id) and a payload that is not base64
//! are failures, never let through unseen (the reference skips an image URL). A file the request
//! names by id stays an unscanned attachment. Each upload counts against
//! `max_calls_per_request`. A response is not sanitized for files, as in the reference.

use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use bytes::Bytes;
use futures_util::future::BoxFuture;
use http::Method;
use http::header::{CONTENT_TYPE, HeaderName, HeaderValue};
use litellm_domain::guardrails::Mode;
use litellm_domain::guardrails::driver_kind::DriverKind;
use litellm_domain::guardrails::failure::DriverFailure;
use litellm_domain::guardrails::input::Direction;
use litellm_domain::guardrails::verdict::Verdict;
use litellm_domain::integrations::consent::{DataCategory, declared_categories};
use litellm_infra_guardrails_core::config::{invalid, parse};
use litellm_infra_guardrails_core::native::{
    blocked, checked_base, json_answer, max_calls, secret, send_json, within_bound,
};
use litellm_infra_guardrails_core::vendor_http::{endpoint, secret_header_value};
use litellm_ports::egress::EgressError;
use litellm_ports::guardrail::{
    Capabilities, DriverMetering, GuardrailCx, GuardrailDriver, ModeSet, ResolvedGuardrail,
    Unmetered,
};
use litellm_ports::integration::ConfigError;
use litellm_util::secret::SecretValue;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use url::Url;

use crate::chat::{edits_verdict, replace_at, sent_texts};

const CATEGORY: &str = "prompt_security";
const API_KEY: &str = "api_key";
const KEY_HEADER: &str = "app-id";
const TEXT_MAX: usize = 4096;
const DEFAULT_POLL_INTERVAL_MS: u64 = 2000;
const POLL_INTERVAL_RANGE: std::ops::RangeInclusive<u64> = 10..=60_000;
const DEFAULT_POLL_ATTEMPTS: u32 = 30;
const POLL_ATTEMPTS_RANGE: std::ops::RangeInclusive<u32> = 1..=300;
const JOB_ID_MAX: usize = 256;
const SANITIZE_PATH: &str = "/api/sanitizeFile";

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    api_base: String,
    user: Option<String>,
    system_prompt: Option<String>,
    max_calls_per_request: Option<usize>,
    file_poll_interval_ms: Option<u64>,
    file_poll_attempts: Option<u32>,
    #[serde(default)]
    allow_insecure_http: bool,
}

struct Settings {
    base: Url,
    user: Option<String>,
    system_prompt: Option<String>,
    max_calls: usize,
    poll_interval: Duration,
    poll_attempts: u32,
}

fn bounded(name: &str, value: Option<String>) -> Result<Option<String>, ConfigError> {
    match value {
        Some(v) if v.len() > TEXT_MAX => Err(invalid(name)),
        other => Ok(other),
    }
}

fn settings(cfg: &ResolvedGuardrail) -> Result<Settings, ConfigError> {
    let wire: Config = parse(cfg)?;
    if secret(cfg, API_KEY).is_none() {
        return Err(invalid("secrets.api_key"));
    }
    Ok(Settings {
        base: checked_base(&wire.api_base, wire.allow_insecure_http)?,
        user: bounded("user", wire.user)?,
        system_prompt: bounded("system_prompt", wire.system_prompt)?,
        max_calls: max_calls(wire.max_calls_per_request)?,
        poll_interval: Duration::from_millis(
            Some(
                wire.file_poll_interval_ms
                    .unwrap_or(DEFAULT_POLL_INTERVAL_MS),
            )
            .filter(|ms| POLL_INTERVAL_RANGE.contains(ms))
            .ok_or_else(|| invalid("file_poll_interval_ms"))?,
        ),
        poll_attempts: Some(wire.file_poll_attempts.unwrap_or(DEFAULT_POLL_ATTEMPTS))
            .filter(|n| POLL_ATTEMPTS_RANGE.contains(n))
            .ok_or_else(|| invalid("file_poll_attempts"))?,
    })
}

/// One image or inline file as it is uploaded.
struct Upload {
    name: String,
    media_type: String,
    bytes: Vec<u8>,
}

/// The subtype of `media_type` as a file name extension: only characters a name can hold.
fn extension(media_type: &str) -> String {
    let subtype: String = media_type
        .rsplit('/')
        .next()
        .unwrap_or_default()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '+' | '-'))
        .collect();
    if subtype.is_empty() {
        "bin".to_owned()
    } else {
        subtype
    }
}

/// The file name the reference gives a document of `media_type`.
fn document_name(media_type: &str) -> String {
    if media_type.contains("pdf") {
        "document.pdf".to_owned()
    } else if media_type.contains("word") || media_type.contains("docx") {
        "document.docx".to_owned()
    } else if media_type.contains("excel") || media_type.contains("xlsx") {
        "document.xlsx".to_owned()
    } else {
        format!("document.{}", extension(media_type))
    }
}

fn upload(name: String, media_type: &str, base64: &str) -> Result<Upload, DriverFailure> {
    Ok(Upload {
        name,
        media_type: media_type.to_owned(),
        bytes: STANDARD.decode(base64).map_err(|_| DriverFailure::Error)?,
    })
}

/// The images and inline files of a request as uploads. Fails closed on any the instance may
/// not send or cannot read: see the module documentation.
fn uploads(cx: &GuardrailCx<'_>) -> Result<Vec<Upload>, DriverFailure> {
    let files: Vec<_> = cx
        .input
        .unscannable
        .iter()
        .filter_map(|attachment| attachment.content.as_ref())
        .collect();
    if cx.input.images.is_empty() && files.is_empty() {
        return Ok(Vec::new());
    }
    let categories =
        declared_categories(DriverKind::PromptSecurity.data_categories(), &cx.cfg.config)
            .map_err(|_| DriverFailure::Error)?;
    if !categories.contains(&DataCategory::Images) {
        return Err(DriverFailure::Error);
    }
    let mut out = Vec::with_capacity(cx.input.images.len() + files.len());
    for image in &cx.input.images {
        let content = image.content.as_ref().ok_or(DriverFailure::Error)?;
        let name = format!("image.{}", extension(content.media_type()));
        out.push(upload(name, content.media_type(), content.base64())?);
    }
    for file in files {
        let name = document_name(file.media_type());
        out.push(upload(name, file.media_type(), file.base64())?);
    }
    Ok(out)
}

/// `upload` as a `multipart/form-data` body with its one field `file`, and the boundary. The
/// boundary is derived from the bytes, so no upload can contain its own.
fn multipart(upload: &Upload) -> (String, Bytes) {
    let digest = Sha256::digest(&upload.bytes);
    let hex: String = digest.iter().take(16).map(|b| format!("{b:02x}")).collect();
    let boundary = format!("litellm-{hex}");
    let mut body = format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{}\"\r\nContent-Type: {}\r\n\r\n",
        upload.name, upload.media_type
    )
    .into_bytes();
    body.extend_from_slice(&upload.bytes);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    (boundary, Bytes::from(body))
}

fn key_header(key: &SecretValue) -> Result<(HeaderName, HeaderValue), DriverFailure> {
    Ok((
        HeaderName::from_static(KEY_HEADER),
        secret_header_value(key)?,
    ))
}

#[derive(Debug, PartialEq, Eq)]
enum FileAction {
    Allow,
    Block,
}

/// What a finished sanitization job decided. `modify` blocks: an attachment cannot be rewritten.
fn file_action(job: &Value) -> Result<FileAction, DriverFailure> {
    match job
        .get("metadata")
        .and_then(|m| m.get("action"))
        .and_then(Value::as_str)
    {
        Some("allow") => Ok(FileAction::Allow),
        Some("block" | "modify") => Ok(FileAction::Block),
        _ => Err(DriverFailure::Error),
    }
}

/// Uploads one file and polls its job until it is done.
async fn sanitize(
    cx: &GuardrailCx<'_>,
    s: &Settings,
    key: &SecretValue,
    upload: &Upload,
) -> Result<FileAction, DriverFailure> {
    let url = endpoint(&s.base, SANITIZE_PATH)?;
    let (boundary, body) = multipart(upload);
    let (name, value) = key_header(key)?;
    let request = http::Request::builder()
        .method(Method::POST)
        .uri(url.as_str())
        .header(
            CONTENT_TYPE,
            format!("multipart/form-data; boundary={boundary}"),
        )
        .header(name, value)
        .body(body)
        .map_err(|_| DriverFailure::Error)?;
    let response = cx
        .egress
        .send(request)
        .await
        .map_err(EgressError::driver_failure)?;
    let answer = json_answer(&response)?;
    let job = answer
        .get("jobId")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty() && id.len() <= JOB_ID_MAX)
        .ok_or(DriverFailure::Error)?;
    let mut poll = url.clone();
    poll.query_pairs_mut().append_pair("jobId", job);
    for _ in 0..s.poll_attempts {
        tokio::time::sleep(s.poll_interval).await;
        let (name, value) = key_header(key)?;
        let request = http::Request::builder()
            .method(Method::GET)
            .uri(poll.as_str())
            .header(name, value)
            .body(Bytes::new())
            .map_err(|_| DriverFailure::Error)?;
        let response = cx
            .egress
            .send(request)
            .await
            .map_err(EgressError::driver_failure)?;
        let status = json_answer(&response)?;
        match status.get("status").and_then(Value::as_str) {
            Some("done") => return file_action(&status),
            Some("created" | "in progress") => {}
            _ => return Err(DriverFailure::Error),
        }
    }
    Err(DriverFailure::Unreachable)
}

enum Side<'a> {
    Block,
    Allow,
    Modify(&'a Value),
}

fn side<'a>(answer: &'a Value, name: &str) -> Result<Side<'a>, DriverFailure> {
    let side = answer
        .get("result")
        .and_then(|r| r.get(name))
        .filter(|s| s.is_object())
        .ok_or(DriverFailure::Error)?;
    match side.get("action").and_then(Value::as_str) {
        Some("allow") => Ok(Side::Allow),
        Some("block") => Ok(Side::Block),
        Some("modify") => Ok(Side::Modify(side)),
        _ => Err(DriverFailure::Error),
    }
}

#[derive(Debug, Default)]
pub struct PromptSecurityDriver;

impl PromptSecurityDriver {
    pub fn new() -> Self {
        Self
    }
}

impl GuardrailDriver for PromptSecurityDriver {
    fn name(&self) -> &'static str {
        "prompt_security"
    }

    fn inspects_files(&self) -> bool {
        true
    }

    fn supported_modes(&self) -> ModeSet {
        ModeSet::of(&[Mode::PreCall, Mode::PostCall, Mode::DuringCall])
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            block: true,
            modify: true,
            ..Capabilities::default()
        }
    }

    /// The vendor's charge is the operator's, under its own contract or deployment (ruling 120).
    fn metering(&self, _cfg: &ResolvedGuardrail) -> DriverMetering {
        DriverMetering::Unmetered(Unmetered::OperatorBorne)
    }

    fn check<'a>(
        &'a self,
        cx: &'a GuardrailCx<'a>,
    ) -> BoxFuture<'a, Result<Verdict, DriverFailure>> {
        Box::pin(async move {
            let s = settings(cx.cfg).map_err(|_| DriverFailure::Error)?;
            let key = secret(cx.cfg, API_KEY).ok_or(DriverFailure::Error)?;
            if cx.input.direction == Direction::Request {
                let uploads = uploads(cx)?;
                within_bound(uploads.len(), s.max_calls)?;
                for upload in &uploads {
                    if sanitize(cx, &s, key, upload).await? == FileAction::Block {
                        return Ok(blocked(self.name(), CATEGORY));
                    }
                }
            }
            let sent = sent_texts(&cx.input.texts, false);
            if sent.is_empty() {
                return Ok(Verdict::Allow);
            }
            let url = endpoint(&s.base, "/api/protect")?;
            let headers = || -> Result<Vec<_>, DriverFailure> {
                Ok(vec![(
                    HeaderName::from_static(KEY_HEADER),
                    secret_header_value(key)?,
                )])
            };
            let mut replacements: Vec<String> =
                cx.input.texts.iter().map(|t| t.text.clone()).collect();
            match cx.input.direction {
                Direction::Request => {
                    let messages: Vec<Value> = sent
                        .iter()
                        .map(|(_, text)| json!({ "role": "user", "content": text }))
                        .collect();
                    let body = json!({
                        "messages": messages,
                        "user": s.user,
                        "system_prompt": s.system_prompt,
                    });
                    let response = send_json(cx.egress, &url, headers()?, &body).await?;
                    let answer = json_answer(&response)?;
                    match side(&answer, "prompt")? {
                        Side::Allow => return Ok(Verdict::Allow),
                        Side::Block => return Ok(blocked(self.name(), CATEGORY)),
                        Side::Modify(prompt) => {
                            let modified = prompt
                                .get("modified_messages")
                                .and_then(Value::as_array)
                                .filter(|m| m.len() == sent.len())
                                .ok_or(DriverFailure::Error)?;
                            for ((index, _), message) in sent.iter().zip(modified) {
                                let content = message
                                    .get("content")
                                    .and_then(Value::as_str)
                                    .ok_or(DriverFailure::Error)?;
                                replace_at(&mut replacements, *index, content.to_owned())?;
                            }
                        }
                    }
                }
                Direction::Response => {
                    within_bound(sent.len(), s.max_calls)?;
                    for (index, text) in sent {
                        let body = json!({
                            "response": text,
                            "user": s.user,
                            "system_prompt": s.system_prompt,
                        });
                        let response = send_json(cx.egress, &url, headers()?, &body).await?;
                        let answer = json_answer(&response)?;
                        match side(&answer, "response")? {
                            Side::Allow => {}
                            Side::Block => return Ok(blocked(self.name(), CATEGORY)),
                            Side::Modify(verdict) => {
                                let modified = verdict
                                    .get("modified_text")
                                    .and_then(Value::as_str)
                                    .ok_or(DriverFailure::Error)?;
                                replace_at(&mut replacements, index, modified.to_owned())?;
                            }
                        }
                    }
                }
            }
            Ok(edits_verdict(
                cx.mode,
                CATEGORY,
                &cx.input.texts,
                replacements,
            ))
        })
    }

    fn validate<'a>(
        &'a self,
        cfg: &'a ResolvedGuardrail,
    ) -> BoxFuture<'a, Result<(), ConfigError>> {
        Box::pin(async move { settings(cfg).map(|_| ()) })
    }
}
