//! `hiddenlayer` (§8.20.10): HiddenLayer runtime detection v2, `POST
//! {api_base}/detection/v2/request-evaluations` for a request (the conversation as chat messages)
//! and `POST {api_base}/detection/v2/response-evaluations` for a response (one call per non-empty
//! text, as one assistant choice). The verdict is the `hl-runtime-action` response header: `block`
//! blocks, `alert` flags, `allow` allows and `redact` rewrites the texts with the answer's
//! `messages` (request, one per message sent) or `choices[last].message.content` (response). A
//! missing header, any other value, and a redaction that does not line up are failures, where the
//! reference lets everything but `block` through. The constant headers `hl-runtime-edge-provider`
//! and `hl-runtime-edge-provider-version` are sent, `hl-requester-id` and `hl-project-id` come
//! from the instance (`requester_id`, `project_id`), never from the client's own `hl-*` headers.
//! `api_base` is the runtime's own and required.
//!
//! The wire is from the reference implementation
//! (litellm/proxy/guardrails/guardrail_hooks/hiddenlayer/hiddenlayer.py, read 2026-11-25). Only
//! `block` is documented publicly as a header value, `allow`, `alert` and `redact` are
//! unverified. An optional `api_key` is sent as a bearer token to a runtime that wants one.
//!
//! Token refresh (ruling 253, the reference's contract): an instance that names `auth_url` (the
//! SaaS runtime) carries the secrets `client_id` and `client_secret` instead of `api_key`, and the
//! driver mints its bearer token with the OAuth client credentials grant, `POST
//! {auth_url}/oauth2/token?grant_type=client_credentials` with HTTP Basic client authentication,
//! the answer's `access_token` (and `expires_in` when the answer states it, otherwise a
//! five-minute lifetime the gateway chooses). The token is kept per token endpoint and client
//! (a digest of the three, never the values) and refreshed before it expires (when less than the
//! larger of one minute and a tenth of its lifetime is left) and when the runtime answers 401, in
//! which case the call is sent once more with a fresh token. Concurrent checks share one refresh
//! (single flight, `litellm_infra_cloud_auth::cache::TokenCache`). A token endpoint that does not
//! issue a token fails the check (closed by default: transport trouble and a 502, 503 or 504 are
//! `Unreachable`, any other answer an `Error`), and a second 401 is a failure too. A refresh that
//! fails while the cached token has not expired yet serves that token (with a warning). The token
//! endpoint is reached through the instance's egress: the runner binds a second handle to the
//! `auth_url` origin under the same scope, URL policy and credential (whose `allowed_origins`
//! must name both origins). Neither the client secret nor the token reaches a log, a span or an
//! error: the headers carrying them are marked sensitive and the failures carry no text. The v1
//! interactions endpoint is not implemented. Unverified: rate limits, the token lifetime and
//! whether the token endpoint states `expires_in`.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use bytes::Bytes;
use futures_util::future::BoxFuture;
use http::Method;
use http::header::{ACCEPT, AUTHORIZATION, HeaderName, HeaderValue};
use jiff::{SignedDuration, Timestamp};
use litellm_domain::guardrails::Mode;
use litellm_domain::guardrails::failure::DriverFailure;
use litellm_domain::guardrails::input::Direction;
use litellm_domain::guardrails::verdict::Verdict;
use litellm_infra_cloud_auth::cache::{Fetched, TokenCache};
use litellm_infra_guardrails_core::config::{invalid, parse};
use litellm_infra_guardrails_core::native::{
    bearer_header, blocked, checked_base, flagged, json_answer, max_calls, secret, send_json,
    within_bound,
};
use litellm_infra_guardrails_core::vendor_http::endpoint;
use litellm_ports::egress::{EgressError, EgressResponse};
use litellm_ports::guardrail::{
    Capabilities, DriverMetering, GuardrailCx, GuardrailDriver, ModeSet, ResolvedGuardrail,
    Unmetered,
};
use litellm_ports::integration::ConfigError;
use litellm_util::secret::SecretValue;
use moka::sync::Cache;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use url::Url;

use crate::chat::{edits_verdict, messages, replace_at, sent_texts};

const CATEGORY: &str = "hiddenlayer";
const API_KEY: &str = "api_key";
const CLIENT_ID: &str = "client_id";
const CLIENT_SECRET: &str = "client_secret";
const TOKEN_PATH: &str = "/oauth2/token";
/// The lifetime of a token whose answer states none: the gateway's own bound, unverified as a
/// vendor fact (the reference says an hour in a comment and refreshes on 401 only).
const DEFAULT_TOKEN_LIFETIME: SignedDuration = SignedDuration::from_secs(300);
const MAX_TOKEN_LIFETIME: SignedDuration = SignedDuration::from_hours(24);
const TOKEN_CLIENTS: u64 = 1024;
const TOKEN_IDLE: Duration = Duration::from_secs(3600);
const ID_MAX: usize = 128;
const DEFAULT_REQUESTER: &str = "LiteLLM";

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    api_base: String,
    auth_url: Option<String>,
    requester_id: Option<String>,
    project_id: Option<String>,
    max_calls_per_request: Option<usize>,
    #[serde(default)]
    allow_insecure_http: bool,
}

struct Settings {
    base: Url,
    /// `{auth_url}/oauth2/token?grant_type=client_credentials` when the instance names one.
    token_url: Option<Url>,
    requester: HeaderValue,
    project: Option<HeaderValue>,
    max_calls: usize,
}

fn header_id(name: &str, value: &str) -> Result<HeaderValue, ConfigError> {
    if value.is_empty() || value.len() > ID_MAX {
        return Err(invalid(name));
    }
    HeaderValue::from_str(value).map_err(|_| invalid(name))
}

fn settings(cfg: &ResolvedGuardrail) -> Result<Settings, ConfigError> {
    let wire: Config = parse(cfg)?;
    let project = wire
        .project_id
        .as_deref()
        .map(|id| header_id("project_id", id))
        .transpose()?;
    let token_url = wire
        .auth_url
        .as_deref()
        .map(|raw| {
            let auth =
                checked_base(raw, wire.allow_insecure_http).map_err(|_| invalid("auth_url"))?;
            let mut url = endpoint(&auth, TOKEN_PATH).map_err(|_| invalid("auth_url"))?;
            url.set_query(Some("grant_type=client_credentials"));
            Ok::<Url, ConfigError>(url)
        })
        .transpose()?;
    Ok(Settings {
        base: checked_base(&wire.api_base, wire.allow_insecure_http)?,
        token_url,
        requester: header_id(
            "requester_id",
            wire.requester_id.as_deref().unwrap_or(DEFAULT_REQUESTER),
        )?,
        project,
        max_calls: max_calls(wire.max_calls_per_request)?,
    })
}

#[derive(Debug, PartialEq, Eq)]
enum Action {
    Allow,
    Alert,
    Redact,
    Block,
}

fn action_of(response: &EgressResponse) -> Result<Action, DriverFailure> {
    let value = response
        .headers
        .get("hl-runtime-action")
        .and_then(|v| v.to_str().ok())
        .ok_or(DriverFailure::Error)?;
    match value.to_ascii_lowercase().as_str() {
        "allow" => Ok(Action::Allow),
        "alert" => Ok(Action::Alert),
        "redact" => Ok(Action::Redact),
        "block" => Ok(Action::Block),
        _ => Err(DriverFailure::Error),
    }
}

fn redacted_messages(answer: &Value, sent: usize) -> Option<Vec<String>> {
    let list = answer.get("messages")?.as_array()?;
    if list.len() != sent {
        return None;
    }
    list.iter()
        .map(|m| m.get("content")?.as_str().map(str::to_owned))
        .collect()
}

fn redacted_choice(answer: &Value) -> Option<String> {
    let choices = answer.get("choices")?.as_array()?;
    Some(
        choices
            .last()?
            .get("message")?
            .get("content")?
            .as_str()?
            .to_owned(),
    )
}

/// How the instance authenticates to its runtime.
enum Credential<'a> {
    None,
    Key(&'a SecretValue),
    Client {
        token_url: &'a Url,
        id: &'a SecretValue,
        secret: &'a SecretValue,
    },
}

/// The client credentials go with `auth_url` and only with it, and never next to `api_key`, so
/// which credential goes out is never a guess.
fn credential<'a>(
    cfg: &'a ResolvedGuardrail,
    s: &'a Settings,
) -> Result<Credential<'a>, ConfigError> {
    let key = secret(cfg, API_KEY);
    let client = (secret(cfg, CLIENT_ID), secret(cfg, CLIENT_SECRET));
    match (&s.token_url, key, client) {
        (None, None, (None, None)) => Ok(Credential::None),
        (None, Some(key), (None, None)) => Ok(Credential::Key(key)),
        (Some(token_url), None, (Some(id), Some(secret))) => Ok(Credential::Client {
            token_url,
            id,
            secret,
        }),
        (Some(_), Some(_), _) => Err(invalid("secrets.api_key")),
        (Some(_), None, (None, _)) => Err(invalid("secrets.client_id")),
        (Some(_), None, (Some(_), None)) => Err(invalid("secrets.client_secret")),
        (None, _, _) => Err(invalid("auth_url")),
    }
}

/// A token endpoint that issued no token. It carries no text of the exchange: neither the
/// client secret nor a token can reach a log through it.
#[derive(Debug, Clone, Copy)]
struct TokenFailure(DriverFailure);

impl fmt::Display for TokenFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "the hiddenlayer token endpoint issued no token ({:?})",
            self.0
        )
    }
}

type Tokens = TokenCache<SecretValue, TokenFailure>;

/// The cache key of a client: a digest of the endpoint and both credentials, so a changed secret
/// never reuses a token minted with the old one, and no value is held as a key.
fn client_key(token_url: &Url, id: &SecretValue, secret: &SecretValue) -> [u8; 32] {
    let mut hasher = Sha256::new();
    for part in [token_url.as_str(), id.expose(), secret.expose()] {
        hasher.update(part.len().to_be_bytes());
        hasher.update(part.as_bytes());
    }
    hasher.finalize().into()
}

fn basic_header(id: &SecretValue, secret: &SecretValue) -> Result<HeaderValue, DriverFailure> {
    let encoded = STANDARD.encode(format!("{}:{}", id.expose(), secret.expose()));
    let mut value =
        HeaderValue::from_str(&format!("Basic {encoded}")).map_err(|_| DriverFailure::Error)?;
    value.set_sensitive(true);
    Ok(value)
}

/// One client credentials exchange through the instance's egress.
async fn mint(
    cx: &GuardrailCx<'_>,
    token_url: &Url,
    id: &SecretValue,
    secret: &SecretValue,
) -> Result<Fetched<SecretValue>, TokenFailure> {
    let mut request = http::Request::builder()
        .method(Method::POST)
        .uri(token_url.as_str())
        .header(ACCEPT, "application/json")
        .body(Bytes::new())
        .map_err(|_| TokenFailure(DriverFailure::Error))?;
    request.headers_mut().insert(
        AUTHORIZATION,
        basic_header(id, secret).map_err(TokenFailure)?,
    );
    let issued_at = Timestamp::now();
    let response = cx
        .egress
        .send(request)
        .await
        .map_err(|error| TokenFailure(EgressError::driver_failure(error)))?;
    let answer = json_answer(&response).map_err(TokenFailure)?;
    let token = answer
        .get("access_token")
        .and_then(Value::as_str)
        .filter(|token| !token.is_empty())
        .ok_or(TokenFailure(DriverFailure::Error))?;
    let lifetime = answer
        .get("expires_in")
        .and_then(Value::as_u64)
        .filter(|seconds| *seconds > 0)
        .and_then(|seconds| i64::try_from(seconds).ok())
        .map_or(DEFAULT_TOKEN_LIFETIME, SignedDuration::from_secs)
        .min(MAX_TOKEN_LIFETIME);
    Ok(Fetched {
        value: SecretValue::new(token.to_owned()),
        issued_at,
        expires_at: issued_at.checked_add(lifetime).ok(),
    })
}

pub struct HiddenLayerDriver {
    /// The bearer token of each client in use, one single-flight cache per client.
    tokens: Cache<[u8; 32], Arc<Tokens>>,
}

impl fmt::Debug for HiddenLayerDriver {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HiddenLayerDriver")
            .field("clients", &self.tokens.entry_count())
            .finish()
    }
}

impl Default for HiddenLayerDriver {
    fn default() -> Self {
        Self::new()
    }
}

impl HiddenLayerDriver {
    pub fn new() -> Self {
        Self {
            tokens: Cache::builder()
                .max_capacity(TOKEN_CLIENTS)
                .time_to_idle(TOKEN_IDLE)
                .build(),
        }
    }

    /// The `Authorization` value of the next call, and the token it carries when it was minted.
    async fn authorization(
        &self,
        cx: &GuardrailCx<'_>,
        credential: &Credential<'_>,
    ) -> Result<Option<(HeaderValue, Option<SecretValue>)>, DriverFailure> {
        match credential {
            Credential::None => Ok(None),
            Credential::Key(key) => Ok(Some((bearer_header(key)?, None))),
            Credential::Client {
                token_url,
                id,
                secret,
            } => {
                let tokens = self.tokens.get_with(client_key(token_url, id, secret), || {
                    Arc::new(Tokens::new())
                });
                let token = tokens
                    .get_or_refresh(|| mint(cx, token_url, id, secret))
                    .await
                    .map_err(|TokenFailure(failure)| failure)?;
                Ok(Some((bearer_header(&token)?, Some(token))))
            }
        }
    }

    /// Posts `body` with the instance's credential. A minted token the runtime answers 401 to is
    /// dropped and the call is sent once more with a fresh one.
    async fn post(
        &self,
        cx: &GuardrailCx<'_>,
        credential: &Credential<'_>,
        url: &Url,
        headers: &[(HeaderName, HeaderValue)],
        body: &Value,
    ) -> Result<EgressResponse, DriverFailure> {
        let send = |authorization: Option<HeaderValue>| {
            let mut all = headers.to_vec();
            all.extend(authorization.map(|value| (AUTHORIZATION, value)));
            send_json(cx.egress, url, all, body)
        };
        let first = self.authorization(cx, credential).await?;
        let (value, minted) = first.map_or((None, None), |(value, minted)| (Some(value), minted));
        let response = send(value).await?;
        let (
            Credential::Client {
                token_url,
                id,
                secret,
            },
            Some(used),
        ) = (credential, minted)
        else {
            return Ok(response);
        };
        if response.status != 401 {
            return Ok(response);
        }
        if let Some(tokens) = self.tokens.get(&client_key(token_url, id, secret)) {
            tokens
                .invalidate_if(|cached| cached.expose() == used.expose())
                .await;
        }
        let retry = self.authorization(cx, credential).await?;
        send(retry.map(|(value, _)| value)).await
    }
}

impl GuardrailDriver for HiddenLayerDriver {
    fn name(&self) -> &'static str {
        "hiddenlayer"
    }

    fn supported_modes(&self) -> ModeSet {
        ModeSet::of(&[Mode::PreCall, Mode::PostCall])
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            block: true,
            modify: true,
            flag: true,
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
            let credential = credential(cx.cfg, &s).map_err(|_| DriverFailure::Error)?;
            let sent = sent_texts(&cx.input.texts, false);
            if sent.is_empty() {
                return Ok(Verdict::Allow);
            }
            let mut headers = vec![
                (
                    HeaderName::from_static("hl-runtime-edge-provider"),
                    HeaderValue::from_static("litellm"),
                ),
                (
                    HeaderName::from_static("hl-runtime-edge-provider-version"),
                    HeaderValue::from_static("2"),
                ),
                (
                    HeaderName::from_static("hl-requester-id"),
                    s.requester.clone(),
                ),
            ];
            if let Some(project) = &s.project {
                headers.push((HeaderName::from_static("hl-project-id"), project.clone()));
            }
            let mut replacements: Vec<String> =
                cx.input.texts.iter().map(|t| t.text.clone()).collect();
            match cx.input.direction {
                Direction::Request => {
                    let chat = messages(cx.input, "user");
                    let body = json!({ "messages": chat, "model": null, "tools": [] });
                    let url = endpoint(&s.base, "/detection/v2/request-evaluations")?;
                    let response = self.post(cx, &credential, &url, &headers, &body).await?;
                    let answer = json_answer(&response)?;
                    let action = action_of(&response)?;
                    match action {
                        Action::Block => return Ok(blocked(self.name(), CATEGORY)),
                        Action::Allow => return Ok(Verdict::Allow),
                        Action::Alert => return Ok(flagged(CATEGORY)),
                        Action::Redact => {
                            if cx.input.structured_messages.is_some() || chat.len() != sent.len() {
                                return Err(DriverFailure::Error);
                            }
                            let new = redacted_messages(&answer, chat.len())
                                .ok_or(DriverFailure::Error)?;
                            for ((index, _), text) in sent.iter().zip(new) {
                                replace_at(&mut replacements, *index, text)?;
                            }
                        }
                    }
                }
                Direction::Response => {
                    within_bound(sent.len(), s.max_calls)?;
                    let url = endpoint(&s.base, "/detection/v2/response-evaluations")?;
                    let mut alerted = false;
                    for (index, text) in sent {
                        let body = json!({ "choices": [{
                            "index": 0,
                            "message": { "role": "assistant", "content": text },
                            "finish_reason": "stop",
                        }] });
                        let response = self.post(cx, &credential, &url, &headers, &body).await?;
                        let answer = json_answer(&response)?;
                        let action = action_of(&response)?;
                        match action {
                            Action::Block => return Ok(blocked(self.name(), CATEGORY)),
                            Action::Allow => {}
                            Action::Alert => alerted = true,
                            Action::Redact => {
                                let choice =
                                    redacted_choice(&answer).ok_or(DriverFailure::Error)?;
                                replace_at(&mut replacements, index, choice)?;
                            }
                        }
                    }
                    if alerted {
                        return Ok(
                            match edits_verdict(cx.mode, CATEGORY, &cx.input.texts, replacements) {
                                Verdict::Allow => flagged(CATEGORY),
                                redacted => redacted,
                            },
                        );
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
        Box::pin(async move {
            let s = settings(cfg)?;
            // An instance being saved carries no opened secrets yet; once they are, they must
            // match the instance's endpoints.
            if !cfg.secrets.is_empty() {
                credential(cfg, &s)?;
            }
            Ok(())
        })
    }
}
