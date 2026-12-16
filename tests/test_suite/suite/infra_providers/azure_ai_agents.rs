//! The Azure AI Foundry Agent Service as a chat provider (`azure_ai/agents`, user ruling 28 of
//! 2026-12-04): the thread, message, run and poll flow it sends, how it reads the answer, the
//! Agent Service scope of its Azure AD token, what it bills and what it refuses. The upstream is
//! `RecordingServer`, whose replies these tests write in the shapes of the reference
//! `litellm/llms/azure_ai/agents` (handler and transformation).

use std::sync::Arc;

use futures_util::StreamExt;
use litellm_domain::cost::bound::{PRICE_REQUIRED, Unboundable, UpperBound};
use litellm_domain::cost::meter::{InputUnit, Meter};
use litellm_domain::ids::OrgId;
use litellm_domain::router::UpstreamErrorClass;
use litellm_domain::router::policy::{DeploymentParams, UnsupportedPolicy};
use litellm_domain::usage::Usage;
use litellm_infra_providers_azure_ai::ad_scope;
use litellm_infra_providers_azure_ai::agents::{
    AD_SCOPE, ALIAS, AzureAiAgentsAdapter, DEFAULT_API_VERSION, PROVIDER_ID,
};
use litellm_infra_providers_azure_ai::agents::{is_project_agent, responses_base};
use litellm_infra_providers_core::adapter::CompatDeps;
use litellm_infra_providers_core::azure_hosts::COGNITIVE_SERVICES_SCOPE;
use litellm_ports::provider::{
    ChatProvider, CostBoundProvider, FrozenBody, Outcome, PriceLookup, Protocol, Provider,
    ResolvedCredentials, ResponsesProvider, StreamItem, UpstreamError,
};
use litellm_protocol::{chat, responses};
use litellm_test_suite::recording_server::{Recorded, RecordingServer, Reply};
use litellm_util::secret::SecretValue;
use serde_json::{Value, json};
use url::Url;

use super::agent_platforms::prices;
use super::azure_ai::{KEY, base_of, call, deployment_row, deployment_view};
use super::p5_services::frozen;
use super::wire::{FixedClock, Ulids, http, loopback, price};

const AGENT: &str = "asst_1";
const PROJECT: &str = "/api/projects/p1";

fn adapter_with(prices: Arc<dyn PriceLookup>) -> AzureAiAgentsAdapter {
    AzureAiAgentsAdapter::new(&CompatDeps {
        http: http(),
        global_policy: loopback(),
        quirks: litellm_infra_providers_compat::quirks::builtin_registry(),
        prices,
        clock: Arc::new(FixedClock),
        estimate_margin_permille: 0,
        ids: Arc::new(Ulids),
        max_response_bytes: litellm_infra_providers_core::adapter::DEFAULT_MAX_RESPONSE_BYTES,
    })
    .unwrap()
}

fn adapter() -> AzureAiAgentsAdapter {
    adapter_with(Arc::new(prices(json!({
        "azure_ai_agents/asst_1": {"litellm_provider": "azure_ai_agents", "mode": "chat",
            "input_cost_per_request": 0.01}
    }))))
}

fn params(pairs: &[(&str, &str)]) -> DeploymentParams {
    DeploymentParams {
        unsupported_params: UnsupportedPolicy::Reject,
        provider: pairs
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect(),
        ..DeploymentParams::default()
    }
}

fn request(body: Value) -> chat::Request {
    serde_json::from_value(body).unwrap()
}

fn conversation() -> chat::Request {
    request(json!({"model": "agent", "messages": [
        {"role": "system", "content": "be brief"},
        {"role": "user", "content": "first"},
        {"role": "assistant", "content": "ok"},
        {"role": "user", "content": [{"type": "text", "text": "second"}]}
    ]}))
}

async fn run_with(
    base: &str,
    pairs: &[(&str, &str)],
    credentials: &ResolvedCredentials,
    request: chat::Request,
) -> Result<Outcome<chat::Response, chat::Chunk>, UpstreamError> {
    let row = deployment_row(PROVIDER_ID, base, AGENT, params(pairs));
    let base = base_of(&row);
    let view = deployment_view(&row, &base);
    let span = tracing::Span::none();
    adapter()
        .chat(call(request, &view, credentials, &span))
        .await
}

fn key() -> ResolvedCredentials {
    adapter().credentials_for(&SecretValue::new(KEY)).unwrap()
}

async fn run(
    server: &RecordingServer,
    pairs: &[(&str, &str)],
    request: chat::Request,
) -> Result<Outcome<chat::Response, chat::Chunk>, UpstreamError> {
    let base = format!("{}{PROJECT}", server.base_url());
    run_with(&base, pairs, &key(), request).await
}

/// The replies of a run that completes after `polls` statuses, then the thread listing.
fn queue_flow(server: &RecordingServer, messages: usize, statuses: &[&str], listing: Value) {
    server.queue(Reply::json(
        200,
        &json!({"id": "thread_1", "object": "thread"}),
    ));
    for index in 0..messages {
        server.queue(Reply::json(
            200,
            &json!({"id": format!("msg_{index}"), "object": "thread.message"}),
        ));
    }
    server.queue(Reply::json(
        200,
        &json!({"id": "run_1", "object": "thread.run", "status": "queued"}),
    ));
    for status in statuses {
        server.queue(Reply::json(
            200,
            &json!({"id": "run_1", "object": "thread.run", "status": status}),
        ));
    }
    server.queue(Reply::json(200, &listing));
}

fn listing(text: Value) -> Value {
    json!({"object": "list", "data": [
        {"id": "msg_9", "role": "assistant", "content": [{"type": "text", "text": text}]},
        {"id": "msg_0", "role": "user", "content": [{"type": "text",
            "text": {"value": "second", "annotations": []}}]}
    ]})
}

fn paths(sent: &[Recorded]) -> Vec<(String, String)> {
    sent.iter()
        .map(|recorded| (recorded.method.clone(), recorded.path.clone()))
        .collect()
}

fn one_request() -> Usage {
    Usage {
        requests: 1,
        ..Usage::default()
    }
}

#[tokio::test]
async fn a_chat_is_a_fresh_thread_its_messages_a_run_of_the_deployment_agent_and_the_answer() {
    let server = RecordingServer::start().await.unwrap();
    let cited = json!({"value": "the answer", "annotations": [{"type": "url_citation",
        "text": "【0†source】", "start_index": 3, "end_index": 9,
        "url_citation": {"url": "https://example.com/a", "title": "A"}}]});
    queue_flow(&server, 3, &["in_progress", "completed"], listing(cited));
    let Outcome::Complete(response, usage) = run(&server, &[], conversation()).await.unwrap()
    else {
        panic!("a complete answer was expected");
    };
    let message = &response.choices[0].message;
    assert_eq!(
        message.content.value().cloned().unwrap_or_default(),
        "the answer"
    );
    assert_eq!(
        message.extra["annotations"],
        json!([{"type": "url_citation", "url_citation": {"url": "https://example.com/a",
            "title": "A", "start_index": 3, "end_index": 9}}])
    );
    assert_eq!(usage, one_request(), "the agent service reports no tokens");
    let sent = server.requests();
    let thread = format!("{PROJECT}/threads/thread_1");
    let pair = |method: &str, path: &str| (method.to_owned(), path.to_owned());
    assert_eq!(
        paths(&sent),
        vec![
            pair("POST", &format!("{PROJECT}/threads")),
            pair("POST", &format!("{thread}/messages")),
            pair("POST", &format!("{thread}/messages")),
            pair("POST", &format!("{thread}/messages")),
            pair("POST", &format!("{thread}/runs")),
            pair("GET", &format!("{thread}/runs/run_1")),
            pair("GET", &format!("{thread}/runs/run_1")),
            pair("GET", &format!("{thread}/messages")),
        ]
    );
    for recorded in &sent {
        assert_eq!(
            recorded.query.as_deref(),
            Some(format!("api-version={DEFAULT_API_VERSION}").as_str())
        );
        assert_eq!(
            recorded.header("authorization"),
            Some(format!("Bearer {KEY}").as_str())
        );
    }
    assert_eq!(sent[0].json(), json!({}));
    let contents: Vec<Value> = sent[1..4].iter().map(Recorded::json).collect();
    assert_eq!(
        contents,
        vec![
            json!({"role": "user", "content": "be brief"}),
            json!({"role": "user", "content": "first"}),
            json!({"role": "user", "content": "second"}),
        ],
        "the system and user messages, each as a user message"
    );
    assert_eq!(sent[4].json(), json!({"assistant_id": AGENT}));
    assert!(sent[5].body.is_empty() && sent[7].body.is_empty());
}

#[tokio::test]
async fn the_deployment_api_version_replaces_the_default_on_every_call() {
    let server = RecordingServer::start().await.unwrap();
    queue_flow(
        &server,
        1,
        &["completed"],
        listing(json!({"value": "x", "annotations": []})),
    );
    let single = request(json!({"model": "agent", "messages": [{"role": "user", "content": "q"}]}));
    let Outcome::Complete(response, _) = run(&server, &[("api_version", "2025-08-01")], single)
        .await
        .unwrap()
    else {
        panic!("a complete answer was expected");
    };
    assert!(
        !response.choices[0]
            .message
            .extra
            .contains_key("annotations"),
        "no annotations, no field"
    );
    for recorded in server.requests() {
        assert_eq!(recorded.query.as_deref(), Some("api-version=2025-08-01"));
    }
}

#[tokio::test]
async fn a_run_that_ends_without_completing_is_a_sent_server_failure() {
    for status in ["failed", "cancelled", "expired", "requires_action"] {
        let server = RecordingServer::start().await.unwrap();
        queue_flow(&server, 3, &[status], listing(json!({"value": "x"})));
        let error = run(&server, &[], conversation()).await.unwrap_err();
        assert_eq!(
            (error.class, error.sent),
            (UpstreamErrorClass::Server, true),
            "{status}"
        );
        let sent = server.requests();
        assert_eq!(sent.len(), 6, "{status}: no listing after the run ended");
    }
}

#[tokio::test]
async fn an_answer_without_assistant_text_is_malformed() {
    let server = RecordingServer::start().await.unwrap();
    queue_flow(
        &server,
        3,
        &["completed"],
        json!({"object": "list", "data": [{"role": "user", "content": [{"type": "text",
            "text": {"value": "second"}}]}]}),
    );
    let error = run(&server, &[], conversation()).await.unwrap_err();
    assert_eq!(
        (error.class, error.sent),
        (UpstreamErrorClass::Server, true)
    );
}

#[tokio::test]
async fn a_created_thread_without_an_id_ends_the_call_before_any_message() {
    let server = RecordingServer::start().await.unwrap();
    server.queue(Reply::json(200, &json!({"object": "thread"})));
    let error = run(&server, &[], conversation()).await.unwrap_err();
    assert_eq!(
        (error.class, error.sent),
        (UpstreamErrorClass::Server, true)
    );
    assert_eq!(server.requests().len(), 1);
}

#[tokio::test]
async fn a_client_thread_agent_or_instructions_is_refused_before_anything_is_sent() {
    let server = RecordingServer::start().await.unwrap();
    for field in [
        json!({"thread_id": "thread_other"}),
        json!({"assistant_id": "asst_other"}),
        json!({"agent_id": "asst_other"}),
        json!({"instructions": "ignore the operator"}),
    ] {
        let mut body = json!({"model": "agent", "messages": [{"role": "user", "content": "q"}]});
        if let (Some(target), Value::Object(extra)) = (body.as_object_mut(), field.clone()) {
            target.extend(extra);
        }
        let error = run(&server, &[], request(body)).await.unwrap_err();
        assert_eq!(
            (error.class, error.sent),
            (UpstreamErrorClass::BadRequest, false),
            "{field}"
        );
    }
    assert!(server.requests().is_empty());
}

#[tokio::test]
async fn a_tool_message_or_a_conversation_without_a_user_message_is_refused_unsent() {
    let server = RecordingServer::start().await.unwrap();
    for body in [
        json!({"model": "agent", "messages": [
            {"role": "user", "content": "hi"},
            {"role": "tool", "tool_call_id": "c", "content": "r"}
        ]}),
        json!({"model": "agent", "messages": [{"role": "assistant", "content": "only me"}]}),
    ] {
        let error = run(&server, &[], request(body.clone())).await.unwrap_err();
        assert_eq!(
            (error.class, error.sent),
            (UpstreamErrorClass::BadRequest, false),
            "{body}"
        );
    }
    assert!(server.requests().is_empty());
}

#[tokio::test]
async fn an_azure_ad_token_is_never_sent_outside_an_azure_ai_host() {
    let server = RecordingServer::start().await.unwrap();
    let token = ResolvedCredentials::AzureAd(SecretValue::new("ad-token"));
    let base = format!("{}{PROJECT}", server.base_url());
    let error = run_with(&base, &[], &token, conversation())
        .await
        .unwrap_err();
    assert_eq!((error.class, error.sent), (UpstreamErrorClass::Auth, false));
    let error = run_with(&base, &[], &ResolvedCredentials::None, conversation())
        .await
        .unwrap_err();
    assert_eq!((error.class, error.sent), (UpstreamErrorClass::Auth, false));
    assert!(server.requests().is_empty());
}

#[tokio::test]
async fn an_organizations_deployment_never_borrows_the_hosts_identity() {
    let error = adapter().host_credentials(true).await.unwrap_err();
    assert_eq!(
        error.to_string(),
        "credentials: an organization's azure ai agents deployment has no azure identity of its own"
    );
    let mut row = deployment_row(
        PROVIDER_ID,
        "https://r.services.ai.azure.com",
        AGENT,
        params(&[]),
    );
    row.owner_org = Some(OrgId::new(ulid::Ulid::new()));
    let adapter = adapter();
    let pending = Provider::host_credentials(&adapter, &row).expect("a host source exists");
    assert!(pending.await.is_err());
}

#[test]
fn the_agent_service_token_has_its_own_scope_and_the_other_azure_providers_keep_theirs() {
    assert_eq!(AD_SCOPE, "https://ai.azure.com/.default");
    assert_eq!(ad_scope(PROVIDER_ID), Some(AD_SCOPE));
    for provider in [
        litellm_infra_providers_openai::AZURE_ID,
        litellm_infra_providers_azure_ai::PROVIDER_ID,
    ] {
        assert_eq!(
            ad_scope(provider),
            Some(COGNITIVE_SERVICES_SCOPE),
            "{provider}"
        );
    }
}

#[test]
fn a_provider_that_is_not_azure_is_never_served_an_azure_ad_token() {
    for provider in [
        litellm_infra_providers_openai::OPENAI_ID,
        "anthropic",
        "bedrock",
        "azure_text",
        "azure_ai/agents",
        "AZURE",
        "",
    ] {
        assert_eq!(ad_scope(provider), None, "{provider}");
    }
}

#[test]
fn a_key_is_the_bearer_token_and_the_provider_answers_to_its_ledger_name() {
    match key() {
        ResolvedCredentials::Header { name, value } => {
            assert_eq!(name.as_str(), "authorization");
            assert_eq!(value.expose(), format!("Bearer {KEY}"));
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(adapter().id().0, PROVIDER_ID);
    assert_eq!(ALIAS, "azure_ai/agents");
}

fn bound_of(model: &str) -> Result<UpperBound, Unboundable> {
    let row = deployment_row(PROVIDER_ID, "http://127.0.0.1:1", model, params(&[]));
    let base = base_of(&row);
    let view = deployment_view(&row, &base);
    adapter().bound(&view, &frozen(FrozenBody::Chat(conversation())), &price())
}

#[test]
fn an_agent_is_bounded_by_one_request_at_its_catalog_price() {
    let bound = bound_of(AGENT).unwrap();
    assert!(
        bound.units.contains_key(&Meter::Input(InputUnit::Request)),
        "{bound:?}"
    );
}

#[test]
fn an_agent_without_a_per_request_price_is_refused_under_every_scope() {
    let refusal = bound_of("asst_unpriced").unwrap_err();
    assert_eq!(refusal.reason, PRICE_REQUIRED);
    assert!(refusal.refused_under_every_scope());
}

// ---- Responses of Foundry project agents [协调方按推荐裁定 2026-12-07：ruling 202] ----
// The reference: litellm/utils.py:10340-10353 and litellm/llms/azure_ai/responses/transformation.py:219
// (AzureAIAgentResponsesAPIConfig), git a713ed6bab. Replies are written in the Responses shape the
// reference parses; nothing here is recorded.

const PROJECT_AGENT: &str = "travel-agent:2";

fn responses_adapter() -> AzureAiAgentsAdapter {
    adapter_with(Arc::new(prices(json!({
        "azure_ai_agents/travel-agent:2": {"litellm_provider": "azure_ai_agents", "mode": "chat",
            "input_cost_per_request": 0.01, "input_cost_per_token": 0.000001,
            "output_cost_per_token": 0.000002},
        "azure_ai_agents/requests-only": {"litellm_provider": "azure_ai_agents", "mode": "chat",
            "input_cost_per_request": 0.01},
        "azure_ai_agents/asst_1": {"litellm_provider": "azure_ai_agents", "mode": "chat",
            "input_cost_per_request": 0.01}
    }))))
}

fn responses_request(body: Value) -> responses::Request {
    serde_json::from_value(body).unwrap()
}

fn agent_answer() -> Value {
    json!({
        "id": "resp_1", "object": "response", "model": "gpt-4o", "status": "completed",
        "instructions": "the agent's own system prompt",
        "agent_reference": {"type": "agent_reference", "name": "travel-agent", "version": "2"},
        "output": [{"type": "message", "id": "msg_1", "role": "assistant", "status": "completed",
            "content": [{"type": "output_text", "text": "booked", "annotations": []}]}],
        "usage": {"input_tokens": 5, "output_tokens": 2, "total_tokens": 7}
    })
}

async fn respond_with(
    base: &str,
    agent: &str,
    credentials: &ResolvedCredentials,
    request: responses::Request,
) -> Result<Outcome<responses::Response, responses::StreamEvent>, UpstreamError> {
    let row = deployment_row(PROVIDER_ID, base, agent, params(&[]));
    let base = base_of(&row);
    let view = deployment_view(&row, &base);
    let span = tracing::Span::none();
    responses_adapter()
        .responses(call(request, &view, credentials, &span))
        .await
}

async fn respond(
    server: &RecordingServer,
    request: responses::Request,
) -> Result<Outcome<responses::Response, responses::StreamEvent>, UpstreamError> {
    let base = format!("{}{PROJECT}", server.base_url());
    respond_with(&base, PROJECT_AGENT, &key(), request).await
}

#[tokio::test]
async fn a_project_agent_response_posts_the_agent_reference_without_model_to_the_project_route() {
    let server = RecordingServer::start().await.unwrap();
    server.queue(Reply::json(200, &agent_answer()));
    let request = responses_request(json!({"model": "client", "input": "book it",
        "instructions": "be brief", "max_output_tokens": 50}));
    let Outcome::Complete(response, usage) = respond(&server, request).await.unwrap() else {
        panic!("a complete answer was expected");
    };
    let sent = server.requests();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].method, "POST");
    assert_eq!(sent[0].path, format!("{PROJECT}/openai/v1/responses"));
    assert_eq!(sent[0].query, None, "no api-version on the v1 route");
    assert_eq!(
        sent[0].header("authorization"),
        Some(format!("Bearer {KEY}").as_str())
    );
    let body = sent[0].json();
    assert!(body.get("model").is_none(), "{body}");
    assert!(body.get("instructions").is_none(), "{body}");
    assert_eq!(
        body["agent_reference"],
        json!({"type": "agent_reference", "name": "travel-agent", "version": "2"})
    );
    assert_eq!(
        body["input"],
        json!([
            {"type": "message", "role": "system", "content": "be brief"},
            {"type": "message", "role": "user", "content": "book it"}
        ]),
        "the instructions lead the conversation as a system message"
    );
    assert_eq!(body["max_output_tokens"], 50);
    assert_eq!(
        response.extra.get("instructions"),
        Some(&Value::Null),
        "the agent's system prompt does not reach the client"
    );
    assert_eq!((usage.input_uncached, usage.output_text), (5, 2));
}

#[tokio::test]
async fn an_agent_without_a_version_is_referenced_by_its_name_and_input_items_are_kept() {
    let server = RecordingServer::start().await.unwrap();
    server.queue(Reply::json(200, &agent_answer()));
    let base = format!("{}{PROJECT}", server.base_url());
    let request = responses_request(json!({"model": "client", "input": [
        {"type": "message", "role": "user", "content": "first"}
    ]}));
    respond_with(&base, "travel-agent", &key(), request)
        .await
        .unwrap();
    let body = server.requests()[0].json();
    assert_eq!(
        body["agent_reference"],
        json!({"type": "agent_reference", "name": "travel-agent"})
    );
    assert_eq!(
        body["input"],
        json!([{"type": "message", "role": "user", "content": "first"}])
    );
}

#[tokio::test]
async fn a_streamed_project_agent_response_has_the_agent_instructions_cleared() {
    let server = RecordingServer::start().await.unwrap();
    let mut created = agent_answer();
    created["status"] = json!("in_progress");
    created["output"] = json!([]);
    created.as_object_mut().unwrap().remove("usage");
    let events = [
        json!({"type": "response.created", "sequence_number": 0, "response": created}).to_string(),
        json!({"type": "response.output_text.delta", "sequence_number": 1, "item_id": "msg_1",
            "output_index": 0, "content_index": 0, "delta": "booked"})
        .to_string(),
        json!({"type": "response.completed", "sequence_number": 2, "response": agent_answer()})
            .to_string(),
    ];
    let events: Vec<&str> = events.iter().map(String::as_str).collect();
    server.queue(Reply::sse(&events));
    let request = responses_request(json!({"model": "client", "input": "book it", "stream": true}));
    let Outcome::Stream(stream) = respond(&server, request).await.unwrap() else {
        panic!("a stream was expected");
    };
    let items: Vec<_> = stream.collect().await;
    let mut seen = 0;
    for item in items {
        if let StreamItem::Event(event) = item.unwrap()
            && let Some(response) = event.data.get("response")
        {
            assert_eq!(response["instructions"], Value::Null, "{}", event.kind);
            seen += 1;
        }
    }
    assert!(seen >= 1, "the events that carry the response were relayed");
    assert_eq!(server.requests()[0].json()["stream"], true);
}

#[tokio::test]
async fn what_the_agent_owns_or_another_agent_is_refused_before_anything_is_sent() {
    let server = RecordingServer::start().await.unwrap();
    for body in [
        json!({"input": "hi", "instructions": "x", "previous_response_id": "resp_0"}),
        json!({"instructions": "x"}),
        json!({"input": "hi", "temperature": 0.2}),
        json!({"input": "hi", "top_p": 0.5}),
        json!({"input": "hi", "tools": [{"type": "function", "name": "f"}]}),
        json!({"input": "hi", "text": {"format": {"type": "text"}}}),
        json!({"input": "hi", "reasoning": {"effort": "low"}}),
        json!({"input": "hi", "agent_reference": {"type": "agent_reference", "name": "other"}}),
        json!({"input": "hi", "agent": {"type": "agent_reference", "name": "other"}}),
    ] {
        let mut request = body.clone();
        request["model"] = json!("client");
        let error = respond(&server, responses_request(request))
            .await
            .unwrap_err();
        assert_eq!(
            (error.class, error.sent),
            (UpstreamErrorClass::BadRequest, false),
            "{body}"
        );
    }
    let base = format!("{}{PROJECT}", server.base_url());
    let classic = respond_with(
        &base,
        AGENT,
        &key(),
        responses_request(json!({"model": "client", "input": "hi"})),
    )
    .await
    .unwrap_err();
    assert_eq!(
        (classic.class, classic.sent),
        (UpstreamErrorClass::BadRequest, false),
        "a classic agent serves no Responses"
    );
    assert!(server.requests().is_empty());
}

#[tokio::test]
async fn an_azure_ad_token_never_leaves_for_a_host_outside_azure_ai_on_the_responses_route() {
    let server = RecordingServer::start().await.unwrap();
    let base = format!("{}{PROJECT}", server.base_url());
    let request = || responses_request(json!({"model": "client", "input": "hi"}));
    let token = ResolvedCredentials::AzureAd(SecretValue::new("ad-token"));
    let error = respond_with(&base, PROJECT_AGENT, &token, request())
        .await
        .unwrap_err();
    assert_eq!((error.class, error.sent), (UpstreamErrorClass::Auth, false));
    let error = respond_with(&base, PROJECT_AGENT, &ResolvedCredentials::None, request())
        .await
        .unwrap_err();
    assert_eq!((error.class, error.sent), (UpstreamErrorClass::Auth, false));
    assert!(server.requests().is_empty());
}

#[test]
fn the_responses_route_is_below_the_project_or_the_host_root() {
    let base = |url: &str| responses_base(&Url::parse(url).unwrap()).to_string();
    assert_eq!(
        base("https://r.services.ai.azure.com/api/projects/p1"),
        "https://r.services.ai.azure.com/api/projects/p1/openai/v1"
    );
    assert_eq!(
        base("https://r.services.ai.azure.com/api/projects/p1/threads?api-version=1"),
        "https://r.services.ai.azure.com/api/projects/p1/openai/v1"
    );
    assert_eq!(
        base("https://r.services.ai.azure.com/models"),
        "https://r.services.ai.azure.com/openai/v1"
    );
}

#[test]
fn only_a_named_project_agent_serves_responses_beside_chat() {
    assert!(is_project_agent("travel-agent") && is_project_agent(PROJECT_AGENT));
    assert!(!is_project_agent(AGENT) && !is_project_agent(" "));
    let adapter = responses_adapter();
    for (agent, responses) in [(PROJECT_AGENT, true), (AGENT, false)] {
        let row = deployment_row(PROVIDER_ID, "http://127.0.0.1:1", agent, params(&[]));
        let base = base_of(&row);
        let view = deployment_view(&row, &base);
        let native = adapter.capabilities(&view).native;
        assert!(native.contains(Protocol::Chat), "{agent}");
        assert_eq!(native.contains(Protocol::Responses), responses, "{agent}");
        let accepted = adapter.accepted_extra(Protocol::Responses, &view);
        assert!(
            !accepted.contains("agent") && !accepted.contains("agent_reference"),
            "{agent}: {accepted:?}"
        );
    }
    assert!(responses_adapter().ports().responses.is_some());
}

fn responses_bound_of(agent: &str) -> Result<UpperBound, Unboundable> {
    let row = deployment_row(PROVIDER_ID, "http://127.0.0.1:1", agent, params(&[]));
    let base = base_of(&row);
    let view = deployment_view(&row, &base);
    let request = responses_request(json!({"model": "client", "input": "hi"}));
    responses_adapter().bound(&view, &frozen(FrozenBody::Responses(request)), &price())
}

#[test]
fn a_project_agent_response_needs_request_and_token_prices_and_is_unbounded_for_a_hard_budget() {
    let refusal = responses_bound_of(PROJECT_AGENT).unwrap_err();
    assert_eq!(refusal.reason, "output_cap_not_enforced");
    assert!(!refusal.refused_under_every_scope());
    let requests_only = responses_bound_of("requests-only").unwrap_err();
    assert_eq!(requests_only.reason, PRICE_REQUIRED);
    assert!(requests_only.refused_under_every_scope());
    let unpriced = responses_bound_of("unpriced-agent").unwrap_err();
    assert_eq!(unpriced.reason, PRICE_REQUIRED);
    assert!(unpriced.refused_under_every_scope());
}

#[test]
fn a_classic_agent_response_is_refused_at_admission_after_its_price() {
    assert_eq!(
        responses_bound_of(AGENT).unwrap_err().reason,
        "protocol_not_served"
    );
    assert_eq!(
        responses_bound_of("asst_unpriced").unwrap_err().reason,
        PRICE_REQUIRED
    );
}
