//! The Perplexity search and embeddings routes of the built-in spec ([协调方按推荐裁定
//! 2026-12-07：ruling 142]). Reference behaviour, not recorded:
//! `litellm/llms/perplexity/{search,embedding}/transformation.py` (git a713ed6bab).

use std::sync::Arc;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use litellm_domain::usage::{ServiceUnit, Usage};
use litellm_infra_providers_compat::BUILTIN_SPECS;
use litellm_infra_providers_compat::spec::SpecProtocol;
use litellm_ports::provider::{CostBoundProvider, EmbeddingsProvider, FrozenBody, UpstreamError};
use litellm_ports::search::SearchProvider;
use litellm_protocol::{embeddings, search};
use litellm_test_suite::recording_server::{RecordingServer, Reply};
use litellm_util::secret::SecretValue;
use rust_decimal::Decimal;
use serde_json::{Value, json};

use super::agent_platforms::prices;
use super::p5_services::{adapter, adapter_priced, frozen};
use super::wire::{SECRET, Target, call, price};

const ID: &str = "perplexity";

fn spec_text() -> &'static str {
    BUILTIN_SPECS
        .iter()
        .find(|(spec, _)| *spec == ID)
        .map(|(_, text)| *text)
        .unwrap()
}

async fn search_once(
    reply: Reply,
    request: Value,
) -> (
    Result<(search::Response, Usage), UpstreamError>,
    RecordingServer,
) {
    let server = RecordingServer::start().await.unwrap();
    server.queue(reply);
    let target = Target::new(ID, &format!("{}/v1", server.base_url()), "search");
    let view = target.view();
    let adapter = adapter(spec_text());
    let creds = adapter
        .credentials_for(None, &SecretValue::new(SECRET))
        .unwrap();
    let span = tracing::Span::none();
    let request: search::Request = serde_json::from_value(request).unwrap();
    let result = adapter.search(call(request, &view, &creds, &span)).await;
    (result, server)
}

fn results_reply() -> Reply {
    Reply::json(
        200,
        &json!({"id": "s-1", "results": [
            {"title": "Rust", "url": "https://www.rust-lang.org", "snippet": "a language", "date": null}
        ]}),
    )
}

#[tokio::test]
async fn search_posts_the_request_as_it_is_at_the_server_root_and_bills_one_query() {
    let (result, server) = search_once(
        results_reply(),
        json!({"query": "rust", "max_results": 5, "search_domain_filter": ["rust-lang.org"],
            "max_tokens_per_page": 512, "country": "US"}),
    )
    .await;
    let (response, usage) = result.unwrap();
    assert_eq!(response.id.as_deref(), Some("s-1"));
    let results: Vec<Value> = serde_json::from_str(response.results.get()).unwrap();
    assert_eq!(results[0]["url"], "https://www.rust-lang.org");
    assert_eq!(
        usage
            .service
            .get(&ServiceUnit::SearchQueries { tier: None })
            .map(|quantity| quantity.value()),
        Some(Decimal::ONE)
    );
    let sent = server.requests();
    assert_eq!(sent.len(), 1);
    assert_eq!(
        (sent[0].method.as_str(), sent[0].path.as_str()),
        ("POST", "/search")
    );
    assert_eq!(
        sent[0].header("authorization"),
        Some(format!("Bearer {SECRET}").as_str())
    );
    assert_eq!(
        sent[0].json(),
        json!({"query": "rust", "max_results": 5, "search_domain_filter": ["rust-lang.org"],
            "max_tokens_per_page": 512, "country": "US"})
    );
}

#[tokio::test]
async fn search_refuses_several_queries_a_larger_count_and_unknown_fields_before_sending() {
    for request in [
        json!({"query": ["a", "b"]}),
        json!({"query": "rust", "max_results": 21}),
        json!({"query": "rust", "search_domain_filter": (0..21).map(|i| format!("d{i}.test")).collect::<Vec<_>>()}),
        json!({"query": "rust", "search_mode": "academic"}),
    ] {
        let (result, server) = search_once(results_reply(), request.clone()).await;
        assert!(result.is_err(), "{request}");
        assert!(server.requests().is_empty(), "{request}");
    }
}

#[tokio::test]
async fn a_search_answer_without_results_fails_after_the_send() {
    let (result, server) = search_once(
        Reply::json(200, &json!({"id": "s-1"})),
        json!({"query": "rust"}),
    )
    .await;
    let error = result.unwrap_err();
    assert!(error.sent);
    assert_eq!(server.requests().len(), 1);
}

fn int8_base64(values: &[i8]) -> String {
    STANDARD.encode(
        values
            .iter()
            .map(|value| value.to_ne_bytes()[0])
            .collect::<Vec<u8>>(),
    )
}

async fn embed_once(
    reply: Reply,
    extra: Value,
) -> (
    Result<(embeddings::Response, Usage), UpstreamError>,
    RecordingServer,
) {
    let server = RecordingServer::start().await.unwrap();
    server.queue(reply);
    let target = Target::new(
        ID,
        &format!("{}/v1", server.base_url()),
        "pplx-embed-v1-0.6b",
    );
    let view = target.view();
    let adapter = adapter(spec_text());
    let creds = adapter
        .credentials_for(Some(SpecProtocol::Embeddings), &SecretValue::new(SECRET))
        .unwrap();
    let span = tracing::Span::none();
    let mut body = json!({"model": "client-name", "input": "hi"});
    body.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    let request: embeddings::Request = serde_json::from_value(body).unwrap();
    let result = adapter.embed(call(request, &view, &creds, &span)).await;
    (result, server)
}

fn embedding_reply(embedding: Value) -> Reply {
    Reply::json(
        200,
        &json!({
            "object": "list", "model": "pplx-embed-v1-0.6b",
            "data": [{"object": "embedding", "index": 0, "embedding": embedding}],
            "usage": {"prompt_tokens": 3, "total_tokens": 3}
        }),
    )
}

#[tokio::test]
async fn embeddings_decode_the_signed_int8_vector_to_floats_and_bill_the_prompt_tokens() {
    let (result, server) = embed_once(
        embedding_reply(json!(int8_base64(&[127, -127, 0]))),
        json!({"dimensions": 3}),
    )
    .await;
    let (response, usage) = result.unwrap();
    let decoded = serde_json::to_value(&response.data[0].embedding).unwrap();
    assert_eq!(decoded, json!([1.0, -1.0, 0.0]));
    assert_eq!(usage.input_uncached, 3);
    let sent = server.requests();
    assert_eq!(
        (sent[0].method.as_str(), sent[0].path.as_str()),
        ("POST", "/v1/embeddings")
    );
    assert_eq!(
        sent[0].header("authorization"),
        Some(format!("Bearer {SECRET}").as_str())
    );
    assert_eq!(
        sent[0].json(),
        json!({"model": "pplx-embed-v1-0.6b", "input": "hi", "dimensions": 3})
    );
}

#[tokio::test]
async fn an_embedding_that_is_not_base64_fails_closed_after_the_send() {
    let (result, server) = embed_once(embedding_reply(json!("%%not base64%%")), json!({})).await;
    assert!(result.unwrap_err().sent);
    assert_eq!(server.requests().len(), 1);
}

#[tokio::test]
async fn embeddings_refuse_a_client_encoding_format_before_sending() {
    let (result, server) = embed_once(
        embedding_reply(json!([0.5])),
        json!({"encoding_format": "float"}),
    )
    .await;
    assert!(result.is_err());
    assert!(server.requests().is_empty());
}

#[test]
fn an_unpriced_embedding_model_is_refused_at_admission_and_a_priced_one_is_bounded() {
    let body = || {
        frozen(FrozenBody::Embeddings(
            serde_json::from_value(json!({"model": "client-name", "input": "hi"})).unwrap(),
        ))
    };
    let unpriced = Target::new(ID, "https://api.perplexity.ai/v1", "pplx-embed-unlisted");
    let refused = adapter(spec_text())
        .bound(&unpriced.view(), &body(), &price())
        .unwrap_err();
    assert_eq!(refused.reason, "price_missing");
    let priced_target = Target::new(ID, "https://api.perplexity.ai/v1", "pplx-embed-v1-0.6b");
    let priced = adapter_priced(
        spec_text(),
        Arc::new(prices(json!({
            "perplexity/pplx-embed-v1-0.6b": {
                "litellm_provider": "perplexity", "mode": "embedding",
                "max_input_tokens": 32768, "input_cost_per_token": 0.000000004
            }
        }))),
    );
    assert!(
        priced
            .bound(&priced_target.view(), &body(), &price())
            .is_ok()
    );
}
