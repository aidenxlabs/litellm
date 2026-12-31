//! Azure AI Foundry Agent Service as a chat provider (design §7.3.8, user ruling 28 of
//! 2026-12-04). The reference is the gateway's `litellm/llms/azure_ai/agents` (handler and
//! transformation): the Assistants-like flow under the project endpoint
//! `https://<resource>.services.ai.azure.com/api/projects/<project>`, every call with
//! `?api-version=` (`2025-05-01` unless the deployment names another in `api_version`):
//!
//! 1. `POST {base}/threads` with `{}` creates a thread;
//! 2. `POST {base}/threads/{thread}/messages` with `{"role": "user", "content": <text>}` for each
//!    user and system message, as the reference adds them (other roles are not sent);
//! 3. `POST {base}/threads/{thread}/runs` with `{"assistant_id": <agent>}` starts a run;
//! 4. `GET {base}/threads/{thread}/runs/{run}` is polled once a second, at most 60 times, until
//!    `completed`; `failed`, `cancelled`, `expired` and any status that is not `queued`,
//!    `in_progress` or `cancelling` end the call;
//! 5. `GET {base}/threads/{thread}/messages` lists the thread, newest first: the first text of
//!    the first assistant message is the answer, its `url_citation` annotations become the chat
//!    message's `annotations` with the indexes moved inside `url_citation`.
//!
//! The agent is the deployment's upstream model, never the client's: the client's `thread_id`,
//! `assistant_id`, `agent_id` and `instructions` have no place in the request (they are extra body
//! fields, refused or dropped by the deployment's `unsupported_params`), so a call never joins a
//! thread or reaches an agent the operator did not choose. Every call starts a fresh thread.
//!
//! The token is an Azure AD token of scope [`AD_SCOPE`] (the reference's
//! `https://ai.azure.com/.default`, not the Cognitive Services scope of `azure` and `azure_ai`),
//! sent only to an Azure AI host over https (`ad_host_allowed`); a stored key is sent as the bearer
//! token the reference takes for `api_key`. An organization's deployment never borrows the host's
//! identity. The answers report no tokens, so a call settles one request at the catalog's
//! per-request price ([`litellm_infra_providers_core::agent_chat`]).
//!
//! Responses of Foundry project agents [协调方按推荐裁定 2026-12-07：ruling 202]: the reference
//! sends a Responses call to an agent whose name is not a classic `asst_` id
//! (`litellm/utils.py:10340-10353`, `is_foundry_project_agent`) through
//! `AzureAIAgentResponsesAPIConfig` (`litellm/llms/azure_ai/responses/transformation.py:219`):
//! `POST {project}/openai/v1/responses`, the project being the endpoint's
//! `/api/projects/{name}` (the host root when the endpoint names none), with the same bearer and
//! Azure AD rules as chat. The body is the Responses request without `model`, with
//! `agent_reference` `{"type": "agent_reference", "name", "version"}` of the deployment's agent
//! (`name` or `name:version`); `instructions` become a leading `system` message of the input
//! (refused beside `previous_response_id`, which would add the system message again each turn);
//! `temperature`, `top_p`, `tools`, `text` and `reasoning` belong to the agent and are not in
//! the matrix. A client's `agent` or `agent_reference` is not taken: the agent is the
//! deployment's. An answer that names an `agent_reference` has its `instructions` cleared, so the
//! agent's system prompt does not reach the client. It runs on the shared compat engine (spec
//! `specs/azure_ai_agents_responses.toml`, hook `AgentReference`); the answer reports tokens,
//! so a call needs the per-request and token prices and is unbounded for a hard budget, as
//! [`litellm_infra_providers_core::agent_chat::bound`] rules for a platform that reports tokens.

use std::collections::BTreeSet;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use bytes::Bytes;
use futures_util::future::BoxFuture;
use http::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE};
use http::{HeaderMap, HeaderValue, Method};
use litellm_domain::cost::bound::{Unboundable, UpperBound};
use litellm_domain::cost::version::PriceVersion;
use litellm_domain::credential::CredentialKind;
use litellm_domain::router::UpstreamErrorClass;
use litellm_domain::usage::UsageSource;
use litellm_infra_cloud_auth::CloudAuthError;
use litellm_infra_cloud_auth::azure::AzureAuth;
use litellm_infra_providers_core::adapter::{BuildError, CompatAdapter, CompatDeps, build_builtin};
use litellm_infra_providers_core::agent_chat::{
    Meta, TextMessage, TokenReports, bound, chat_response, check_params, one_chunk, text_messages,
    unexpressible, usage_of, with_segments,
};
use litellm_infra_providers_core::azure_hosts::ad_host_allowed;
use litellm_infra_providers_core::deadline::{attempt_deadline, complete_by};
use litellm_infra_providers_core::error::ErrorRule;
use litellm_infra_providers_core::exchange::{malformed, refused, sent_failure};
use litellm_infra_providers_core::quirks::{
    ChunkAction, CompatQuirks, QuirkCx, QuirkError, QuirkRegistry, QuirkReport, UpstreamChunk,
    UpstreamRequest, UpstreamResponse,
};
use litellm_infra_providers_core::send::Sender;
use litellm_infra_providers_core::transport::PodRoute;
use litellm_ports::config::DeploymentRow;
use litellm_ports::provider::{
    Call, CallResult, Capabilities, ChatProvider, CostBoundProvider, CredentialOffer,
    DeploymentField, DeploymentView, FamilyPorts, FrozenBody, FrozenRequest, Need, Outcome,
    ParamMatrix, Protocol, ProtocolSet, Provider, ProviderId, ProviderOffer, ProviderPorts,
    ProviderRegion, ResolvedCredentials, ResponsesProvider, TokenSourceError, UpstreamError,
    upstream_model_of,
};
use litellm_protocol::{Extra, chat, responses};
use litellm_util::secret::SecretValue;
use serde_json::{Map, Value, json};
use url::Url;

use crate::{FOUNDRY_SUFFIX, PROJECT_ROUTE};

pub const PROVIDER_ID: &str = "azure_ai_agents";
/// The name the reference and the provider ledger give the provider.
pub const ALIAS: &str = "azure_ai/agents";
/// The Azure AD scope of the Agent Service.
pub const AD_SCOPE: &str = "https://ai.azure.com/.default";
/// The `api-version` of every call; a deployment names another with `api_version`.
pub const DEFAULT_API_VERSION: &str = "2025-05-01";
/// The wait between two polls of a run.
pub const POLL_PERIOD: Duration = Duration::from_secs(1);
/// The most polls of one run; a run still going after them is a `Timeout`.
pub const MAX_POLLS: u32 = 60;
const VERSION_KEY: &str = "api_version";
const API_VERSION_PARAM: &str = "api-version";
const JSON: &str = "application/json";
const MAX_RESPONSE_BYTES: usize = 16 * 1024 * 1024;
const NO_OWN_IDENTITY: &str =
    "an organization's azure ai agents deployment has no azure identity of its own";
/// The message roles the reference adds to the thread, each as a `user` message.
const SENT_ROLES: [&str; 2] = ["user", "system"];
const RUNNING: [&str; 3] = ["queued", "in_progress", "cancelling"];
const COMPLETED: &str = "completed";
const RESPONSES_SPEC: &str = include_str!("../specs/azure_ai_agents_responses.toml");
/// The id of the Responses hook, the `quirks` its spec names.
const HOOK_ID: &str = "azure_ai_agents";
/// The prefix of a classic Agent Service agent id; any other agent is a Foundry project agent.
const CLASSIC_AGENT_PREFIX: &str = "asst_";
const PROJECT_PREFIX: [&str; 2] = ["api", "projects"];
const RESPONSES_ROOT: [&str; 2] = ["openai", "v1"];
const AGENT_REFERENCE: &str = "agent_reference";
const INSTRUCTIONS: &str = "instructions";
/// Request keys the Responses route of a project agent does not send.
const OMITTED: [&str; 1] = ["model"];

/// A Foundry project agent (the reference's `is_foundry_project_agent`): a named agent, not a
/// classic `asst_` id. Only such an agent serves Responses.
pub fn is_project_agent(agent: &str) -> bool {
    let agent = agent.trim();
    !agent.is_empty() && !agent.starts_with(CLASSIC_AGENT_PREFIX)
}

/// The Responses base of a project agent: `{project}/openai/v1`, the project being the first
/// three segments of the endpoint path when they are `api/projects/{name}`, else the host root
/// (the reference's `_project_root`); no query.
pub fn responses_base(base: &Url) -> Url {
    let segments: Vec<&str> = base
        .path()
        .split('/')
        .filter(|segment| !segment.is_empty())
        .collect();
    let project: &[&str] = if segments.starts_with(&PROJECT_PREFIX) {
        segments.get(..segments.len().min(3)).unwrap_or_default()
    } else {
        &[]
    };
    let path: String = project
        .iter()
        .chain(RESPONSES_ROOT.iter())
        .map(|segment| format!("/{segment}"))
        .collect();
    let mut url = base.clone();
    url.set_path(&path);
    url.set_query(None);
    url.set_fragment(None);
    url
}

/// `agent_reference` of the deployment's agent, `name` or `name:version`.
fn agent_reference(agent: &str) -> Value {
    match agent.trim().split_once(':') {
        Some((name, version)) if !version.is_empty() => {
            json!({"type": AGENT_REFERENCE, "name": name, "version": version})
        }
        _ => json!({"type": AGENT_REFERENCE, "name": agent.trim().trim_end_matches(':')}),
    }
}

fn hook_error(reason: &str) -> QuirkError {
    QuirkError {
        quirk: HOOK_ID,
        reason: reason.to_owned(),
    }
}

/// One input message item of `role` with `content`, parsed as the protocol reads an item.
fn message_item(role: &str, content: Value) -> Result<responses::Item, QuirkError> {
    let text = json!({"type": "message", "role": role, "content": content}).to_string();
    serde_json::from_str(&text).map_err(|_| hook_error("a message item cannot be encoded"))
}

/// The input with `instructions` as its leading system message (the reference's
/// `_with_system_prompt`); a request without input has no conversation to lead.
fn with_system_prompt(
    instructions: &str,
    input: Option<responses::Input>,
) -> Result<responses::Input, QuirkError> {
    let mut items = vec![message_item("system", json!(instructions))?];
    match input {
        Some(responses::Input::Text(text)) => items.push(message_item("user", json!(text))?),
        Some(responses::Input::Items(conversation)) => items.extend(conversation),
        None => return Err(hook_error("instructions without input")),
    }
    Ok(responses::Input::Items(items))
}

/// Whether a response object names an `agent_reference`.
fn names_an_agent(reference: Option<&Value>) -> bool {
    reference.is_some_and(|reference| !reference.is_null())
}

/// The Responses hook of project agents: the agent reference in, `model` out, `instructions`
/// as the leading system message, and the agent's instructions cleared from what comes back.
struct AgentReference;

static AGENT_REFERENCE_HOOK: AgentReference = AgentReference;

static AGENT_QUIRKS: QuirkRegistry = phf::phf_map! {
    "azure_ai_agents" => &AGENT_REFERENCE_HOOK,
};

impl CompatQuirks for AgentReference {
    fn id(&self) -> &'static str {
        HOOK_ID
    }

    fn protocols(&self) -> ProtocolSet {
        ProtocolSet::EMPTY.with(Protocol::Responses)
    }

    fn rewrite_request(
        &self,
        cx: &QuirkCx<'_>,
        req: &mut UpstreamRequest,
    ) -> Result<QuirkReport, QuirkError> {
        let FrozenBody::Responses(body) = &mut req.body else {
            return Ok(QuirkReport::NONE);
        };
        let mut report = QuirkReport::default();
        if let Some(instructions) = body.instructions.take() {
            report.rewritten.push(INSTRUCTIONS);
            if !instructions.is_empty() {
                if body.previous_response_id.is_some() {
                    return Err(hook_error(
                        "instructions beside previous_response_id would store the system message again each turn",
                    ));
                }
                body.input = Some(with_system_prompt(&instructions, body.input.take())?);
                report.rewritten.push("input");
            }
        }
        body.extra
            .insert(AGENT_REFERENCE.to_owned(), agent_reference(cx.model));
        report.rewritten.push(AGENT_REFERENCE);
        Ok(report)
    }

    fn rewrite_response(
        &self,
        _cx: &QuirkCx<'_>,
        resp: &mut UpstreamResponse,
    ) -> Result<QuirkReport, QuirkError> {
        let UpstreamResponse::Responses(response) = resp else {
            return Ok(QuirkReport::NONE);
        };
        if !without_agent_instructions(&mut response.extra) {
            return Ok(QuirkReport::NONE);
        }
        Ok(QuirkReport {
            rewritten: vec![INSTRUCTIONS],
            lossy: Vec::new(),
        })
    }

    fn rewrite_chunk(
        &self,
        _cx: &QuirkCx<'_>,
        chunk: &mut UpstreamChunk,
    ) -> Result<ChunkAction, QuirkError> {
        if let UpstreamChunk::Responses(event) = chunk
            && let Some(Value::Object(response)) = event.data.get_mut("response")
            && names_an_agent(response.get(AGENT_REFERENCE))
        {
            response.insert(INSTRUCTIONS.to_owned(), Value::Null);
        }
        Ok(ChunkAction::Keep)
    }

    fn wire_omissions(&self, _cx: &QuirkCx<'_>) -> &'static [&'static str] {
        &OMITTED
    }
}

/// Clears the `instructions` of a response that names an agent; whether it did.
fn without_agent_instructions(fields: &mut Extra) -> bool {
    if !names_an_agent(fields.get(AGENT_REFERENCE)) {
        return false;
    }
    fields.insert(INSTRUCTIONS.to_owned(), Value::Null);
    true
}

fn code_of(_status: u16, _headers: &HeaderMap, _body: &[u8]) -> Option<String> {
    None
}

/// The chat adapter of the Azure AI Foundry Agent Service, and the Responses adapter of its
/// project agents.
pub struct AzureAiAgentsAdapter {
    sender: Sender,
    deps: CompatDeps,
    responses: CompatAdapter,
    host: OnceLock<Arc<AzureAuth>>,
}

/// What every request of one call shares.
struct Exchange<'a> {
    d: &'a DeploymentView<'a>,
    route: PodRoute<'a>,
    authorization: HeaderValue,
    timeouts: litellm_domain::router::Timeouts,
    budget: Instant,
    version: &'a str,
}

impl AzureAiAgentsAdapter {
    pub fn new(deps: &CompatDeps) -> Result<AzureAiAgentsAdapter, BuildError> {
        Ok(AzureAiAgentsAdapter {
            sender: Sender::new(
                deps.http.clone(),
                deps.global_policy.clone(),
                Arc::clone(&deps.clock),
                Vec::<ErrorRule>::new(),
                code_of,
            ),
            deps: deps.clone(),
            responses: build_builtin(RESPONSES_SPEC, &[], deps, &AGENT_QUIRKS)?,
            host: OnceLock::new(),
        })
    }

    /// The chat and Responses ports and the cost bound over this adapter.
    pub fn ports(self) -> ProviderPorts {
        let adapter = Arc::new(self);
        ProviderPorts {
            chat: Some(Arc::clone(&adapter) as Arc<dyn ChatProvider>),
            messages: None,
            responses: Some(Arc::clone(&adapter) as Arc<dyn ResponsesProvider>),
            completions: None,
            embeddings: None,
            count_tokens: None,
            models: None,
            families: FamilyPorts::default(),
            bound: adapter,
        }
    }

    /// An Azure AD token of the host's own identity for [`AD_SCOPE`], for a gateway-wide
    /// deployment only: a deployment that belongs to an organization never borrows it.
    pub async fn host_credentials(
        &self,
        org_owned: bool,
    ) -> Result<ResolvedCredentials, CloudAuthError> {
        if org_owned {
            tracing::error!("an organization's azure ai agents deployment has no credential");
            return Err(CloudAuthError::Credentials(NO_OWN_IDENTITY.to_owned()));
        }
        let auth = match self.host.get() {
            Some(auth) => Arc::clone(auth),
            None => {
                let created = Arc::new(AzureAuth::default_chain()?);
                Arc::clone(self.host.get_or_init(|| created))
            }
        };
        auth.token(AD_SCOPE).await.map(ResolvedCredentials::AzureAd)
    }

    fn meta(&self, model: &str) -> Meta {
        Meta {
            id: format!(
                "chatcmpl-{}",
                self.deps.ids.ulid().to_string().to_lowercase()
            ),
            created: u64::try_from(self.deps.clock.now().as_second()).unwrap_or_default(),
            model: model.to_owned(),
        }
    }

    async fn chat_call(
        &self,
        call: Call<'_, chat::Request>,
    ) -> Result<Outcome<chat::Response, chat::Chunk>, UpstreamError> {
        let d = call.deployment;
        check_params(&call.request, d, &[])?;
        let messages = thread_messages(&text_messages(&call.request.messages)?)?;
        let model = upstream_model_of(d.row, d.captured_model);
        let agent = model.trim();
        if agent.is_empty() {
            tracing::error!(deployment = %d.row.id, "azure_ai_agents_deployment_names_no_agent");
            return Err(refused(UpstreamErrorClass::Server));
        }
        let exchange = Exchange {
            d,
            route: PodRoute::of(&call),
            authorization: authorization(d.base_url, call.credentials)?,
            timeouts: call.timeouts,
            budget: call.request_budget,
            version: d
                .provider_params
                .get(VERSION_KEY)
                .map_or(DEFAULT_API_VERSION, String::as_str),
        };
        let deadline = attempt_deadline(
            Instant::now(),
            call.timeouts.total_non_stream,
            call.request_budget,
        );
        let (text, annotations) =
            complete_by(self.run(&exchange, agent, &messages), deadline).await?;
        let meta = self.meta(&model);
        let usage = usage_of(None);
        if call.request.stream == Some(true) {
            return Ok(Outcome::Stream(one_chunk(&text, &meta, usage)));
        }
        let mut response = chat_response(text, &meta);
        if let (Some(annotations), Some(choice)) = (annotations, response.choices.first_mut()) {
            choice
                .message
                .extra
                .insert("annotations".to_owned(), Value::Array(annotations));
        }
        Ok(Outcome::Complete(response, usage))
    }

    /// The thread, its messages, the run and its answer.
    async fn run(
        &self,
        exchange: &Exchange<'_>,
        agent: &str,
        messages: &[String],
    ) -> Result<(String, Option<Vec<Value>>), UpstreamError> {
        let base = exchange.d.base_url;
        let thread = created_id(
            &self
                .send(
                    exchange,
                    Method::POST,
                    &with_segments(base, &["threads"])?,
                    Some(json!({})),
                )
                .await?,
        )?;
        let messages_url = with_segments(base, &["threads", &thread, "messages"])?;
        for content in messages {
            self.send(
                exchange,
                Method::POST,
                &messages_url,
                Some(json!({"role": "user", "content": content})),
            )
            .await?;
        }
        let run = created_id(
            &self
                .send(
                    exchange,
                    Method::POST,
                    &with_segments(base, &["threads", &thread, "runs"])?,
                    Some(json!({"assistant_id": agent})),
                )
                .await?,
        )?;
        let status_url = with_segments(base, &["threads", &thread, "runs", &run])?;
        self.await_run(exchange, &status_url).await?;
        let listed = self
            .send(exchange, Method::GET, &messages_url, None)
            .await?;
        answer_of(&listed)
    }

    async fn await_run(
        &self,
        exchange: &Exchange<'_>,
        status_url: &Url,
    ) -> Result<(), UpstreamError> {
        for poll in 0..MAX_POLLS {
            if poll > 0 {
                tokio::time::sleep(POLL_PERIOD).await;
            }
            let status = self.send(exchange, Method::GET, status_url, None).await?;
            match status.get("status").and_then(Value::as_str) {
                Some(COMPLETED) => return Ok(()),
                Some(running) if RUNNING.contains(&running) => {}
                other => {
                    tracing::debug!(status = ?other, "azure_ai_agents_run_ended");
                    return Err(sent_failure(UpstreamErrorClass::Server));
                }
            }
        }
        tracing::debug!("azure_ai_agents_run_still_running_after_the_last_poll");
        Err(sent_failure(UpstreamErrorClass::Timeout))
    }

    /// One request of the flow and its JSON object answer.
    async fn send(
        &self,
        exchange: &Exchange<'_>,
        method: Method,
        url: &Url,
        body: Option<Value>,
    ) -> Result<Map<String, Value>, UpstreamError> {
        let mut headers = HeaderMap::new();
        headers.insert(ACCEPT, HeaderValue::from_static(JSON));
        headers.insert(AUTHORIZATION, exchange.authorization.clone());
        let body = match body {
            Some(body) => {
                headers.insert(CONTENT_TYPE, HeaderValue::from_static(JSON));
                Bytes::from(
                    serde_json::to_vec(&body).map_err(|_| refused(UpstreamErrorClass::Server))?,
                )
            }
            None => Bytes::new(),
        };
        let mut url = url.clone();
        url.query_pairs_mut()
            .append_pair(API_VERSION_PARAM, exchange.version);
        let out = self
            .sender
            .request(exchange.d, exchange.route, method, &url, headers, body)?;
        let bytes = self
            .sender
            .exchange(out, &exchange.timeouts, exchange.budget, MAX_RESPONSE_BYTES)
            .await?;
        serde_json::from_slice(&bytes).map_err(|_| malformed())
    }
}

/// The contents the reference adds to the thread: the user and system messages, in order.
fn thread_messages(messages: &[TextMessage]) -> Result<Vec<String>, UpstreamError> {
    let sent: Vec<String> = messages
        .iter()
        .filter(|message| SENT_ROLES.contains(&message.role.as_str()))
        .map(|message| message.text.clone())
        .collect();
    if sent.is_empty() {
        return Err(unexpressible("azure_ai_agents_no_user_message"));
    }
    Ok(sent)
}

/// The `id` of a created thread or run; it reaches the next URL as one path segment.
fn created_id(answer: &Map<String, Value>) -> Result<String, UpstreamError> {
    answer
        .get("id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .map(str::to_owned)
        .ok_or_else(malformed)
}

/// The text and annotations of the first assistant message of a newest-first listing.
fn answer_of(listed: &Map<String, Value>) -> Result<(String, Option<Vec<Value>>), UpstreamError> {
    let text = listed
        .get("data")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|message| message.get("role").and_then(Value::as_str) == Some("assistant"))
        .flat_map(|message| {
            message
                .get("content")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
        })
        .find(|item| item.get("type").and_then(Value::as_str) == Some("text"))
        .and_then(|item| item.get("text"))
        .ok_or_else(|| {
            tracing::debug!("azure_ai_agents_answer_without_assistant_text");
            malformed()
        })?;
    let value = text
        .get("value")
        .and_then(Value::as_str)
        .ok_or_else(malformed)?
        .to_owned();
    let annotations: Vec<Value> = text
        .get("annotations")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(annotation)
        .collect();
    Ok((value, (!annotations.is_empty()).then_some(annotations)))
}

/// A `url_citation` with its indexes moved inside `url_citation`, as OpenAI places them; any other
/// annotation as it came.
fn annotation(raw: &Value) -> Value {
    if raw.get("type").and_then(Value::as_str) != Some("url_citation") {
        return raw.clone();
    }
    let mut citation = raw
        .get("url_citation")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    for key in ["start_index", "end_index"] {
        if let Some(index) = raw.get(key)
            && !citation.contains_key(key)
        {
            citation.insert(key.to_owned(), index.clone());
        }
    }
    json!({"type": "url_citation", "url_citation": citation})
}

/// The `Authorization` value of a call: a stored key as the bearer token, or the Azure AD token,
/// which goes only to an Azure AI host over https.
fn bearer_value(base: &Url, credentials: &ResolvedCredentials) -> Result<String, UpstreamError> {
    Ok(match credentials {
        ResolvedCredentials::Header { name, value } if *name == AUTHORIZATION => {
            value.expose().to_owned()
        }
        ResolvedCredentials::AzureAd(token) if ad_host_allowed(base) => {
            format!("Bearer {}", token.expose())
        }
        ResolvedCredentials::AzureAd(_) => {
            tracing::error!("azure_ai_agents_token_for_a_host_outside_azure_ai");
            return Err(refused(UpstreamErrorClass::Auth));
        }
        _ => return Err(refused(UpstreamErrorClass::Auth)),
    })
}

/// The `Authorization` header of a call of the thread flow.
fn authorization(
    base: &Url,
    credentials: &ResolvedCredentials,
) -> Result<HeaderValue, UpstreamError> {
    let raw = bearer_value(base, credentials)?;
    let mut value = HeaderValue::from_str(&raw).map_err(|_| refused(UpstreamErrorClass::Auth))?;
    value.set_sensitive(true);
    Ok(value)
}

/// The credentials of a Responses call: the same bearer, as the header the spec sends.
fn responses_credentials(
    base: &Url,
    credentials: &ResolvedCredentials,
) -> Result<ResolvedCredentials, UpstreamError> {
    Ok(ResolvedCredentials::Header {
        name: AUTHORIZATION,
        value: SecretValue::new(bearer_value(base, credentials)?),
    })
}

/// The address of a Foundry project, which the agents and the grounding search are called in.
pub(crate) fn projects() -> Vec<ProviderRegion> {
    vec![ProviderRegion {
        id: "project".to_owned(),
        name: "Foundry project".to_owned(),
        base_url: format!("https://{{resource}}{FOUNDRY_SUFFIX}{PROJECT_ROUTE}{{project}}"),
    }]
}

impl Provider for AzureAiAgentsAdapter {
    fn credentials(&self) -> Vec<CredentialOffer> {
        vec![
            CredentialOffer::of(CredentialKind::AzureClientSecret),
            CredentialOffer::access_token(),
        ]
    }

    fn deployment_fields(&self) -> Vec<DeploymentField> {
        vec![DeploymentField::text(VERSION_KEY, Need::Optional)]
    }

    fn id(&self) -> ProviderId {
        ProviderId(PROVIDER_ID.to_owned())
    }

    fn offer(&self) -> ProviderOffer {
        ProviderOffer {
            display_name: "Azure AI Foundry agents".to_owned(),
            base_url: None,
        }
    }

    fn regions(&self) -> Vec<ProviderRegion> {
        projects()
    }

    /// A key is the Azure AD token the reference takes as `api_key`, sent as a bearer token.
    fn credentials_for(&self, key: &SecretValue) -> Option<ResolvedCredentials> {
        Some(ResolvedCredentials::Header {
            name: AUTHORIZATION,
            value: SecretValue::new(format!("Bearer {}", key.expose())),
        })
    }

    fn host_credentials<'a>(
        &'a self,
        d: &'a DeploymentRow,
    ) -> Option<BoxFuture<'a, Result<ResolvedCredentials, TokenSourceError>>> {
        Some(Box::pin(async move {
            Self::host_credentials(self, d.owner_org.is_some())
                .await
                .map_err(|error| {
                    tracing::error!(%error, "an azure ad token cannot be obtained");
                    TokenSourceError("an azure ad token cannot be obtained")
                })
        }))
    }

    /// Chat for every agent; Responses for a project agent, whose matrix is the Responses spec's
    /// on a deployment that names the `responses` protocol.
    fn capabilities(&self, d: &DeploymentView<'_>) -> Capabilities {
        let project = is_project_agent(&upstream_model_of(d.row, d.captured_model));
        let native = if project {
            ProtocolSet::EMPTY
                .with(Protocol::Chat)
                .with(Protocol::Responses)
        } else {
            ProtocolSet::EMPTY.with(Protocol::Chat)
        };
        let params = if project && d.row.protocol.as_deref() == Some("responses") {
            self.responses.capabilities(d).params
        } else {
            ParamMatrix::default()
        };
        Capabilities {
            native,
            params,
            usage_source: native
                .iter()
                .map(|protocol| (protocol, UsageSource::Upstream))
                .collect(),
            max_batch: None,
            tokenizer: None,
            count_tokens_native: false,
            assistant_prefill: false,
        }
    }

    /// Responses takes what its spec lists (user ruling 122); chat takes no key outside its
    /// fields. A client's `agent` or `agent_reference` is never among them.
    fn accepted_extra(&self, protocol: Protocol, d: &DeploymentView<'_>) -> BTreeSet<String> {
        if protocol == Protocol::Responses {
            self.responses.accepted_extra(protocol, d)
        } else {
            BTreeSet::new()
        }
    }
}

impl ResponsesProvider for AzureAiAgentsAdapter {
    fn responses<'a>(
        &'a self,
        call: Call<'a, responses::Request>,
    ) -> CallResult<'a, responses::Response, responses::StreamEvent> {
        Box::pin(async move {
            let Call {
                request,
                deployment,
                credentials,
                timeouts,
                request_budget,
                cancel,
                span,
                attempt_index,
                session_id,
                client_headers,
            } = call;
            if !is_project_agent(&upstream_model_of(
                deployment.row,
                deployment.captured_model,
            )) {
                return Err(refused(UpstreamErrorClass::BadRequest));
            }
            let base = responses_base(deployment.base_url);
            let mapped = responses_credentials(&base, credentials)?;
            let view = DeploymentView {
                base_url: &base,
                client_base: false,
                ..*deployment
            };
            self.responses
                .responses(Call {
                    request,
                    deployment: &view,
                    credentials: &mapped,
                    timeouts,
                    request_budget,
                    cancel,
                    span,
                    attempt_index,
                    session_id,
                    client_headers,
                })
                .await
        })
    }
}

impl ChatProvider for AzureAiAgentsAdapter {
    fn chat<'a>(
        &'a self,
        call: Call<'a, chat::Request>,
    ) -> CallResult<'a, chat::Response, chat::Chunk> {
        Box::pin(self.chat_call(call))
    }
}

impl CostBoundProvider for AzureAiAgentsAdapter {
    fn bound(
        &self,
        d: &DeploymentView<'_>,
        req: &FrozenRequest,
        price: &PriceVersion,
    ) -> Result<UpperBound, Unboundable> {
        let prices = self.deps.prices.as_ref();
        let reports = if req.protocol() == Protocol::Responses {
            if !is_project_agent(&upstream_model_of(d.row, d.captured_model)) {
                // Ruling 118: an unpriced agent is refused as such before its protocol is.
                bound(prices, &self.id(), d, req, price, TokenReports::Never)?;
                return Err(Unboundable {
                    unit: "output_text",
                    reason: "protocol_not_served",
                });
            }
            TokenReports::Sometimes
        } else {
            TokenReports::Never
        };
        bound(prices, &self.id(), d, req, price, reports)
    }
}
