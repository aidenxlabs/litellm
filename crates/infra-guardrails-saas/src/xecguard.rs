//! `xecguard` (§8.20.10): CyCraft XecGuard `POST {api_base}/xecguard/v1/scan` with the key as a
//! bearer token. The conversation goes out as chat messages with `scan_type` `input` for a
//! request and `response` for a response, the instance's `model` and its `policy_names` (the
//! three default policies of the reference when it names none). `decision` `SAFE` allows and
//! `UNSAFE` blocks; an answer with any other or no decision is a failure (the reference lets
//! everything but `UNSAFE` through).
//!
//! Grounding (ruling 253, the reference's contract): a response whose request lists grounding
//! documents in its metadata (`litellm.metadata.xecguard_grounding_documents`, a list of
//! `{document_id, context}` objects; malformed entries are dropped as the reference drops them)
//! is also checked against them once the scan is `SAFE`: `POST {api_base}/xecguard/v1/grounding`
//! with the instance's `model`, the last user message of the request as `prompt`, the answer's
//! texts joined by a newline as `response`, the documents and `strictness` (`grounding_strictness`,
//! `BALANCED` by default or `STRICT`). `UNSAFE` blocks, `SAFE` allows, anything else is a
//! failure. The documents are sent as they are and nothing of them is ever rewritten. The answer
//! carries no prompt, so the request check of the same instance notes the last user message in
//! the request's vault when the metadata lists documents; a response whose request was not
//! checked by the instance (it is not mounted for `pre_call` or `during_call`) has no prompt, and
//! its grounding is a failure, never skipped.
//!
//! The wire is from the reference implementation
//! (litellm/proxy/guardrails/guardrail_hooks/xecguard/xecguard.py, read 2026-11-25 and again
//! 2026-12-11 for grounding) and its unit tests, which show the `SAFE` and `UNSAFE` decisions; no
//! vendor page was found. `block_on_error` of the reference is the framework's `on_error` and
//! `on_unreachable`. The `logging_only` scan is not implemented. Unverified: rate limits, the
//! shape of `xecguard_result` and whether the grounding endpoint answers `decision` as the scan
//! does (the reference reads it so).

use futures_util::future::BoxFuture;
use http::header::AUTHORIZATION;
use litellm_domain::guardrails::Mode;
use litellm_domain::guardrails::driver_kind::DriverKind;
use litellm_domain::guardrails::failure::DriverFailure;
use litellm_domain::guardrails::verdict::Verdict;
use litellm_infra_guardrails_core::config::{invalid, parse};
use litellm_infra_guardrails_core::native::{
    bearer_header, blocked, checked_base, json_answer, secret, send_json,
};
use litellm_infra_guardrails_core::vendor_http::endpoint;
use litellm_ports::guardrail::{
    Capabilities, DriverMetering, GuardrailCx, GuardrailDriver, ModeSet, ResolvedGuardrail,
    Unmetered,
};
use litellm_ports::integration::ConfigError;
use serde::Deserialize;
use serde_json::{Value, json};
use url::Url;

use crate::chat::{direction_scope, messages};
use litellm_domain::guardrails::input::{Direction, GuardrailInput, RequestFacts, Role};

const CATEGORY: &str = "xecguard";
const API_KEY: &str = "api_key";
const DEFAULT_MODEL: &str = "xecguard_v2";
const NAME_MAX: usize = 128;
const POLICIES_MAX: usize = 64;
const DEFAULT_POLICIES: [&str; 3] = [
    "Default_Policy_SystemPromptEnforcement",
    "Default_Policy_HarmfulContentProtection",
    "Default_Policy_GeneralPromptAttackProtection",
];

const GROUNDING_KEY: &str = "xecguard_grounding_documents";
const STRICTNESS: [&str; 2] = ["BALANCED", "STRICT"];

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    api_base: Option<String>,
    xecguard_model: Option<String>,
    policy_names: Option<Vec<String>>,
    grounding_strictness: Option<String>,
    #[serde(default)]
    allow_insecure_http: bool,
}

struct Settings {
    base: Url,
    model: String,
    policies: Vec<String>,
    strictness: &'static str,
}

fn name_ok(name: &str) -> bool {
    !name.is_empty() && name.len() <= NAME_MAX
}

fn settings(cfg: &ResolvedGuardrail) -> Result<Settings, ConfigError> {
    let wire: Config = parse(cfg)?;
    if secret(cfg, API_KEY).is_none() {
        return Err(invalid("secrets.api_key"));
    }
    let model = wire
        .xecguard_model
        .unwrap_or_else(|| DEFAULT_MODEL.to_owned());
    if !name_ok(&model) {
        return Err(invalid("xecguard_model"));
    }
    let policies = match wire.policy_names {
        Some(names) if names.is_empty() => return Err(invalid("policy_names")),
        Some(names) => names,
        None => DEFAULT_POLICIES.iter().map(|p| (*p).to_owned()).collect(),
    };
    if policies.len() > POLICIES_MAX || !policies.iter().all(|p| name_ok(p)) {
        return Err(invalid("policy_names"));
    }
    let strictness = match wire.grounding_strictness.as_deref() {
        None => STRICTNESS[0],
        Some(named) => STRICTNESS
            .into_iter()
            .find(|known| *known == named)
            .ok_or_else(|| invalid("grounding_strictness"))?,
    };
    let raw = wire
        .api_base
        .as_deref()
        .or(DriverKind::Xecguard.default_api_base())
        .ok_or_else(|| invalid("api_base"))?;
    Ok(Settings {
        base: checked_base(raw, wire.allow_insecure_http)?,
        model,
        policies,
        strictness,
    })
}

/// The grounding documents the request's metadata lists, the well-formed ones only (the
/// reference drops the others). `None` when it lists none, so the check is not run.
fn grounding_documents(facts: &RequestFacts) -> Option<Vec<Value>> {
    let listed: Value = serde_json::from_str(facts.metadata.get(GROUNDING_KEY)?).ok()?;
    let documents: Vec<Value> = listed
        .as_array()?
        .iter()
        .filter_map(|doc| {
            let id = doc.get("document_id")?.as_str()?;
            let context = doc.get("context")?.as_str()?;
            Some(json!({ "document_id": id, "context": context }))
        })
        .collect();
    (!documents.is_empty()).then_some(documents)
}

/// The last user message of a request, `None` when it is empty (the reference's rule).
fn last_user_message(input: &GuardrailInput) -> Option<String> {
    let last = match input.structured_messages.as_deref() {
        Some(structured) if !structured.is_empty() => structured
            .iter()
            .rev()
            .find(|m| m.role == Role::User)
            .map(|m| m.text.clone()),
        _ => input.texts.last().map(|t| t.text.clone()),
    };
    last.filter(|text| !text.is_empty())
}

/// Where the request check of an instance notes the prompt its response check grounds against.
fn prompt_note(cfg: &ResolvedGuardrail) -> String {
    format!("xecguard:{}:prompt", cfg.id)
}

#[derive(Debug, Default)]
pub struct XecGuardDriver;

impl XecGuardDriver {
    pub fn new() -> Self {
        Self
    }

    /// The grounding check of an answer against the documents its request listed.
    async fn grounding(
        &self,
        cx: &GuardrailCx<'_>,
        s: &Settings,
        documents: Vec<Value>,
    ) -> Result<Verdict, DriverFailure> {
        let answer: Vec<&str> = cx
            .input
            .texts
            .iter()
            .map(|t| t.text.as_str())
            .filter(|text| !text.is_empty())
            .collect();
        if answer.is_empty() {
            return Ok(Verdict::Allow);
        }
        let prompt = cx
            .vault
            .noted(&prompt_note(cx.cfg))
            .ok_or(DriverFailure::Error)?;
        let body = json!({
            "model": s.model,
            "prompt": prompt,
            "response": answer.join("\n"),
            "documents": documents,
            "strictness": s.strictness,
        });
        let key = secret(cx.cfg, API_KEY).ok_or(DriverFailure::Error)?;
        let url = endpoint(&s.base, "/xecguard/v1/grounding")?;
        let response = send_json(
            cx.egress,
            &url,
            vec![(AUTHORIZATION, bearer_header(key)?)],
            &body,
        )
        .await?;
        let verdict = json_answer(&response)?;
        match verdict.get("decision").and_then(Value::as_str) {
            Some("SAFE") => Ok(Verdict::Allow),
            Some("UNSAFE") => Ok(blocked(self.name(), CATEGORY)),
            _ => Err(DriverFailure::Error),
        }
    }
}

impl GuardrailDriver for XecGuardDriver {
    fn name(&self) -> &'static str {
        "xecguard"
    }

    fn supported_modes(&self) -> ModeSet {
        ModeSet::of(&[Mode::PreCall, Mode::PostCall, Mode::DuringCall])
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            block: true,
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
            let documents = grounding_documents(cx.request);
            if cx.input.direction == Direction::Request
                && documents.is_some()
                && let Some(prompt) = last_user_message(cx.input)
            {
                cx.vault.note(&prompt_note(cx.cfg), prompt);
            }
            let chat = messages(cx.input, "user");
            if chat.is_empty() {
                return Ok(Verdict::Allow);
            }
            let body = json!({
                "model": s.model,
                "scan_type": direction_scope(cx.input.direction, "input", "response"),
                "messages": chat,
                "policy_names": s.policies,
            });
            let key = secret(cx.cfg, API_KEY).ok_or(DriverFailure::Error)?;
            let url = endpoint(&s.base, "/xecguard/v1/scan")?;
            let response = send_json(
                cx.egress,
                &url,
                vec![(AUTHORIZATION, bearer_header(key)?)],
                &body,
            )
            .await?;
            let answer = json_answer(&response)?;
            match answer.get("decision").and_then(Value::as_str) {
                Some("SAFE") => {}
                Some("UNSAFE") => return Ok(blocked(self.name(), CATEGORY)),
                _ => return Err(DriverFailure::Error),
            }
            match (cx.input.direction, documents) {
                (Direction::Response, Some(documents)) => self.grounding(cx, &s, documents).await,
                _ => Ok(Verdict::Allow),
            }
        })
    }

    fn validate<'a>(
        &'a self,
        cfg: &'a ResolvedGuardrail,
    ) -> BoxFuture<'a, Result<(), ConfigError>> {
        Box::pin(async move { settings(cfg).map(|_| ()) })
    }
}
