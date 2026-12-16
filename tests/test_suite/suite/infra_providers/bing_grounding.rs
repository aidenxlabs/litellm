//! Grounding with Bing Search as a search provider ([协调方按推荐裁定 2026-12-08：ruling 220]): the
//! Foundry Responses call it sends, how it reads the citations of the answer, the two meters it
//! bills and bounds, its credentials and what it refuses. The upstream is `RecordingServer`, whose
//! replies these tests write in the shapes the Python reference
//! `litellm/llms/azure/search/transformation.py` reads.

use std::collections::BTreeMap;
use std::sync::Arc;

use litellm_domain::cost::apply::PricingContext;
use litellm_domain::cost::bound::{BOUND_REQUIRED, PRICE_MISSING};
use litellm_domain::cost::catalog::{CatalogEntry, parse_document};
use litellm_domain::cost::version::{OverridesRevision, PriceVersion};
use litellm_domain::ids::CatalogVersionId;
use litellm_domain::router::UpstreamErrorClass;
use litellm_domain::router::policy::DeploymentParams;
use litellm_domain::usage::{ServiceUnit, Usage};
use litellm_infra_providers_azure_ai::agents::AD_SCOPE;
use litellm_infra_providers_azure_ai::bing_grounding::{
    BingGroundingAdapter, CONNECTION_PARAM, MAX_OUTPUT_TOKENS, MODEL_PARAM, MODEL_PROVIDER,
    PROVIDER_ID, snippet,
};
use litellm_infra_providers_azure_ai::{ad_scope, all};
use litellm_infra_providers_core::adapter::CompatDeps;
use litellm_ports::provider::{
    FrozenBody, NoBetaPlacements, Provider, ProviderId, ResolvedCredentials, UpstreamError,
};
use litellm_ports::search::SearchProvider;
use litellm_protocol::{chat, search};
use litellm_test_suite::recording_server::{RecordingServer, Reply};
use litellm_util::secret::SecretValue;
use rust_decimal::Decimal;
use serde_json::{Value, json};
use ulid::Ulid;

use super::agent_platforms::prices;
use super::azure_ai::{KEY, base_of, call, deployment_row, deployment_view};
use super::p5_services::frozen;
use super::wire::{FixedClock, Ulids, http, loopback};

const PROJECT: &str = "/api/projects/p1";
const MODEL: &str = "gpt-4o-mini";
const CONNECTION: &str = "/subscriptions/s/connections/bing";

fn deps() -> CompatDeps {
    CompatDeps {
        http: http(),
        global_policy: loopback(),
        quirks: litellm_infra_providers_compat::quirks::builtin_registry(),
        prices: Arc::new(prices(json!({}))),
        clock: Arc::new(FixedClock),
        estimate_margin_permille: 0,
        ids: Arc::new(Ulids),
        max_response_bytes: litellm_infra_providers_core::adapter::DEFAULT_MAX_RESPONSE_BYTES,
    }
}

fn adapter() -> BingGroundingAdapter {
    BingGroundingAdapter::new(&deps()).unwrap()
}

fn tool_params(pairs: &[(&str, &str)]) -> DeploymentParams {
    DeploymentParams {
        provider: pairs
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect(),
        ..DeploymentParams::default()
    }
}

fn key() -> ResolvedCredentials {
    adapter().credentials_for(&SecretValue::new(KEY)).unwrap()
}

fn request(body: Value) -> search::Request {
    serde_json::from_value(body).unwrap()
}

async fn search_with(
    base: &str,
    pairs: &[(&str, &str)],
    credentials: &ResolvedCredentials,
    body: Value,
) -> Result<(search::Response, Usage), UpstreamError> {
    let row = deployment_row(PROVIDER_ID, base, "search", tool_params(pairs));
    let base = base_of(&row);
    let view = deployment_view(&row, &base);
    let span = tracing::Span::none();
    adapter()
        .search(call(request(body), &view, credentials, &span))
        .await
}

async fn search(
    server: &RecordingServer,
    body: Value,
) -> Result<(search::Response, Usage), UpstreamError> {
    let base = format!("{}{PROJECT}", server.base_url());
    search_with(
        &base,
        &[(MODEL_PARAM, MODEL), (CONNECTION_PARAM, CONNECTION)],
        &key(),
        body,
    )
    .await
}

fn queries(usage: &Usage) -> Option<Decimal> {
    usage
        .service
        .get(&ServiceUnit::SearchQueries { tier: None })
        .map(|quantity| quantity.value())
}

fn results(response: &search::Response) -> Vec<Value> {
    serde_json::from_str(response.results.get()).unwrap()
}

/// A completed answer whose text cites `citations` (url, title, start index), with `usage`.
fn answer(text: &str, citations: &[(&str, &str, i64)], usage: Value) -> Value {
    let annotations: Vec<Value> = citations
        .iter()
        .map(|(url, title, start)| {
            json!({"type": "url_citation", "url": url, "title": title, "start_index": start,
                "end_index": start + 5})
        })
        .collect();
    json!({
        "id": "resp_1", "status": "completed",
        "output": [
            {"type": "bing_grounding_call", "id": "call_1"},
            {"type": "message", "role": "assistant", "content": [{
                "type": "output_text", "text": text, "annotations": annotations,
            }]}
        ],
        "usage": usage,
    })
}

fn small_usage() -> Value {
    json!({"input_tokens": 10, "output_tokens": 5})
}

fn ctx() -> PricingContext {
    PricingContext {
        at: jiff::Timestamp::now(),
        explicit_cache: false,
        price_version: PriceVersion {
            catalog: CatalogVersionId::new(Ulid::new()),
            overrides: OverridesRevision(0),
        },
    }
}

fn entry(fields: Value) -> CatalogEntry {
    let doc = parse_document(
        json!({ "azure/gpt-4o-mini": fields })
            .to_string()
            .as_bytes(),
    )
    .unwrap();
    doc.entry("azure/gpt-4o-mini").unwrap().clone()
}

#[tokio::test]
async fn bing_grounding_search_posts_one_responses_call_with_the_tool_s_model_and_connection() {
    let server = RecordingServer::start().await.unwrap();
    server.queue(Reply::json(200, &answer("text", &[], small_usage())));
    search(
        &server,
        json!({"query": ["rust", "tokio"], "max_results": 3}),
    )
    .await
    .unwrap();
    let sent = &server.requests()[0];
    assert_eq!(
        (sent.method.as_str(), sent.path.as_str()),
        ("POST", "/api/projects/p1/openai/v1/responses")
    );
    assert_eq!(sent.query, None, "the v1 route takes no api-version");
    assert_eq!(sent.header("api-key"), Some(KEY));
    assert_eq!(sent.header("authorization"), None);
    assert_eq!(
        sent.json(),
        json!({
            "model": MODEL,
            "input": "rust tokio",
            "tools": [{"type": "bing_grounding", "bing_grounding": {"search_configurations": [
                {"project_connection_id": CONNECTION, "count": 3}
            ]}}],
            "max_output_tokens": MAX_OUTPUT_TOKENS,
            "max_tool_calls": 1,
            "parallel_tool_calls": false,
        })
    );
}

#[tokio::test]
async fn bing_grounding_search_without_max_results_sends_no_count() {
    let server = RecordingServer::start().await.unwrap();
    server.queue(Reply::json(200, &answer("text", &[], small_usage())));
    search(&server, json!({"query": "rust"})).await.unwrap();
    assert_eq!(
        server.requests()[0].json()["tools"][0]["bing_grounding"]["search_configurations"],
        json!([{"project_connection_id": CONNECTION}])
    );
}

#[tokio::test]
async fn bing_grounding_results_are_the_cited_urls_once_each_with_the_claim_each_backs() {
    let server = RecordingServer::start().await.unwrap();
    let text =
        "Intro line.\nRust 2.0 shipped ([a](https://a.example)) and more ([b](https://b.example))";
    let first = i64::try_from(text.find("([a]").unwrap()).unwrap();
    let second = i64::try_from(text.find("([b]").unwrap()).unwrap();
    server.queue(Reply::json(
        200,
        &answer(
            text,
            &[
                ("https://a.example", "A", first),
                ("https://b.example", "B", second),
                ("https://a.example", "A again", second),
            ],
            small_usage(),
        ),
    ));
    let (response, _) = search(&server, json!({"query": "rust"})).await.unwrap();
    assert_eq!(
        results(&response),
        [
            json!({"title": "A", "url": "https://a.example", "snippet": "Rust 2.0 shipped"}),
            json!({"title": "B", "url": "https://b.example",
                "snippet": "Rust 2.0 shipped ([a](https://a.example)) and more"}),
        ],
        "the first citation of a url wins, in answer order"
    );
    server.queue(Reply::json(
        200,
        &answer(
            text,
            &[
                ("https://a.example", "A", first),
                ("https://b.example", "B", second),
            ],
            small_usage(),
        ),
    ));
    let (response, _) = search(&server, json!({"query": "rust", "max_results": 1}))
        .await
        .unwrap();
    assert_eq!(results(&response).len(), 1, "max_results caps the results");
}

#[test]
fn bing_grounding_snippet_is_the_claim_before_the_marker_else_the_head_of_the_text() {
    assert_eq!(snippet("one\n  two ([x](u))", Some(10)), "two");
    assert_eq!(
        snippet("([x](u)) after", Some(0)),
        "([x](u)) after",
        "a marker opening its line backs no claim: the head of the text"
    );
    assert_eq!(
        snippet("abc", Some(99)),
        "abc",
        "an index past the end is the end"
    );
    assert_eq!(snippet("abc", Some(-1)), "abc");
    assert_eq!(snippet("abc", None), "abc");
    let long: String = "é".repeat(400);
    assert_eq!(
        snippet(&long, None).chars().count(),
        300,
        "characters, not bytes"
    );
    let head: String = format!("{}{}", "x".repeat(400), "tail");
    assert!(snippet(&head, None).ends_with("tail"));
    assert_eq!(snippet(&head, None).chars().count(), 300);
}

#[tokio::test]
async fn bing_grounding_bills_the_answer_tokens_and_the_request_queries() {
    let server = RecordingServer::start().await.unwrap();
    server.queue(Reply::json(
        200,
        &answer(
            "text",
            &[],
            json!({"input_tokens": 100, "output_tokens": 30,
                "input_tokens_details": {"cached_tokens": 10},
                "output_tokens_details": {"reasoning_tokens": 8}}),
        ),
    ));
    let (_, usage) = search(&server, json!({"query": ["a", "b"]})).await.unwrap();
    assert_eq!(
        (
            usage.input_uncached,
            usage.cache_read,
            usage.output_text,
            usage.output_reasoning,
            usage.requests
        ),
        (90, 10, 22, 8, 1)
    );
    assert_eq!(queries(&usage), Some(Decimal::from(2)));
}

#[tokio::test]
async fn bing_grounding_failed_usage_less_or_empty_incomplete_answers_are_sent_failures() {
    let server = RecordingServer::start().await.unwrap();
    for body in [
        json!({"status": "failed", "output": [], "error": {"message": "connection refused"},
            "usage": small_usage()}),
        json!({"status": "incomplete", "output": [],
            "incomplete_details": {"reason": "max_output_tokens"}, "usage": small_usage()}),
        json!({"status": "completed", "output": []}),
        json!({"results": []}),
    ] {
        server.queue(Reply::json(200, &body));
        let error = search(&server, json!({"query": "rust"})).await.unwrap_err();
        assert!(error.sent, "{body}: the call was made and may be billed");
    }
    let mut incomplete = answer(
        "claim ([a](https://a.example))",
        &[("https://a.example", "A", 6)],
        small_usage(),
    );
    incomplete["status"] = json!("incomplete");
    server.queue(Reply::json(200, &incomplete));
    let (response, _) = search(&server, json!({"query": "rust"})).await.unwrap();
    assert_eq!(
        results(&response).len(),
        1,
        "an incomplete answer with citations is served"
    );
}

#[tokio::test]
async fn bing_grounding_refuses_what_its_wire_cannot_carry_before_sending() {
    let server = RecordingServer::start().await.unwrap();
    for body in [
        json!({"query": "rust", "max_tokens": 100}),
        json!({"query": "rust", "max_tokens_per_page": 100}),
        json!({"query": "rust", "country": "US"}),
        json!({"query": "rust", "search_domain_filter": ["example.com"]}),
        json!({"query": "rust", "search_recency_filter": "week"}),
        json!({"query": "rust", "market": "en-US"}),
        json!({"query": "rust", "max_results": 0}),
        json!({"query": "  "}),
        json!({"query": ["rust", ""]}),
    ] {
        let error = search(&server, body.clone()).await.unwrap_err();
        assert_eq!(
            (error.class, error.sent),
            (UpstreamErrorClass::BadRequest, false),
            "{body}"
        );
    }
    assert!(server.requests().is_empty());
}

#[tokio::test]
async fn bing_grounding_tool_without_its_model_or_connection_is_refused_before_sending() {
    let server = RecordingServer::start().await.unwrap();
    let base = format!("{}{PROJECT}", server.base_url());
    for pairs in [
        vec![(MODEL_PARAM, MODEL)],
        vec![(CONNECTION_PARAM, CONNECTION)],
        vec![(MODEL_PARAM, " "), (CONNECTION_PARAM, CONNECTION)],
    ] {
        let error = search_with(&base, &pairs, &key(), json!({"query": "rust"}))
            .await
            .unwrap_err();
        assert_eq!(
            (error.class, error.sent),
            (UpstreamErrorClass::Server, false),
            "{pairs:?}: the web_search mode is not served"
        );
    }
    assert!(server.requests().is_empty());
}

#[tokio::test]
async fn bing_grounding_azure_ad_token_goes_only_to_an_azure_ai_host_over_https() {
    let server = RecordingServer::start().await.unwrap();
    let base = format!("{}{PROJECT}", server.base_url());
    let token = ResolvedCredentials::AzureAd(SecretValue::new("ad-token"));
    let error = search_with(
        &base,
        &[(MODEL_PARAM, MODEL), (CONNECTION_PARAM, CONNECTION)],
        &token,
        json!({"query": "rust"}),
    )
    .await
    .unwrap_err();
    assert_eq!((error.class, error.sent), (UpstreamErrorClass::Auth, false));
    assert!(server.requests().is_empty());
}

#[tokio::test]
async fn bing_grounding_key_rides_the_api_key_header_and_an_org_tool_borrows_no_host_identity() {
    let Some(ResolvedCredentials::Header { name, value }) =
        adapter().credentials_for(&SecretValue::new(KEY))
    else {
        panic!("a key is a header credential");
    };
    assert_eq!((name.as_str(), value.expose()), ("api-key", KEY));
    assert!(adapter().host_credentials(true).await.is_err());
    assert_eq!(ad_scope(PROVIDER_ID), Some(AD_SCOPE));
}

#[test]
fn bing_grounding_prices_the_tool_s_model_as_an_azure_model_and_refuses_a_tool_naming_none() {
    let adapter = adapter();
    assert_eq!(adapter.tool_params(), [MODEL_PARAM, CONNECTION_PARAM]);
    let named = BTreeMap::from([(MODEL_PARAM.to_owned(), MODEL.to_owned())]);
    assert_eq!(
        adapter.grounding_model(&named).unwrap().unwrap(),
        (ProviderId(MODEL_PROVIDER.to_owned()), MODEL.to_owned())
    );
    for params in [
        BTreeMap::new(),
        BTreeMap::from([(MODEL_PARAM.to_owned(), "  ".to_owned())]),
    ] {
        let refusal = adapter.grounding_model(&params).unwrap().unwrap_err();
        assert_eq!(refusal.reason, PRICE_MISSING);
        assert!(refusal.refused_under_every_scope());
    }
}

#[test]
fn bing_grounding_bound_is_two_passes_of_the_model_context_the_capped_answer_and_the_queries() {
    let priced = entry(json!({
        "litellm_provider": "azure", "mode": "search", "max_input_tokens": 1000,
        "input_cost_per_token": 0.000002, "output_cost_per_token": 0.000006,
        "input_cost_per_query": 0.014,
    }));
    let usage = adapter().bound_units(3, &priced, &ctx()).unwrap().unwrap();
    assert_eq!(
        (usage.input_uncached, usage.output_text),
        (2000, 2 * MAX_OUTPUT_TOKENS)
    );
    assert_eq!(queries(&usage), Some(Decimal::from(3)));
}

#[test]
fn bing_grounding_without_a_price_for_each_meter_or_a_context_window_is_refused_at_admission() {
    for (fields, reason) in [
        (
            json!({"litellm_provider": "azure", "mode": "search", "max_input_tokens": 1000,
                "input_cost_per_token": 0.000002, "output_cost_per_token": 0.000006}),
            PRICE_MISSING,
        ),
        (
            json!({"litellm_provider": "azure", "mode": "search", "max_input_tokens": 1000,
                "input_cost_per_query": 0.014}),
            PRICE_MISSING,
        ),
        (
            json!({"litellm_provider": "azure", "mode": "search",
                "input_cost_per_token": 0.000002, "output_cost_per_token": 0.000006,
                "input_cost_per_query": 0.014}),
            BOUND_REQUIRED,
        ),
    ] {
        let refusal = adapter()
            .bound_units(1, &entry(fields.clone()), &ctx())
            .unwrap()
            .unwrap_err();
        assert_eq!(refusal.reason, reason, "{fields}");
        assert!(refusal.refused_under_every_scope());
    }
}

#[test]
fn bing_grounding_serves_search_only_and_bounds_no_model_call() {
    let ports = adapter().ports();
    assert!(ports.chat.is_none() && ports.responses.is_none());
    assert!(ports.families.search.is_some());
    let row = deployment_row(
        PROVIDER_ID,
        "https://a.services.ai.azure.com",
        "search",
        DeploymentParams::default(),
    );
    let base = base_of(&row);
    let view = deployment_view(&row, &base);
    let chat: chat::Request = serde_json::from_value(
        json!({"model": "m", "messages": [{"role": "user", "content": "hi"}]}),
    )
    .unwrap();
    let refusal = ports
        .bound
        .bound(&view, &frozen(FrozenBody::Chat(chat)), &ctx().price_version)
        .unwrap_err();
    assert_eq!(refusal.reason, "protocol_not_served");
    let registered: Vec<String> = all(&deps(), Arc::new(NoBetaPlacements))
        .unwrap()
        .iter()
        .map(|ports| ports.bound.id().0)
        .collect();
    assert!(
        registered.iter().any(|id| id == PROVIDER_ID),
        "{registered:?}"
    );
}
