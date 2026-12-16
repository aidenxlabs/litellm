//! P5 Task 23: cohere rerank (design §7.4.2 E-P5T23-3). The request is observed on the wire through
//! a `FaultProxy`, the answers are read from `DocServer` bodies built from the fields of
//! https://docs.cohere.com/reference/rerank (checked 2026-11-12, doc example, not recorded). The
//! facts not verified live are in live register 43. Cohere Parse OCR
//! ([协调方按推荐裁定 2026-12-07：ruling 189]) is checked the same way, against bodies shaped by the
//! reference's own tests (`litellm-rust/crates/llms/src/cohere/ocr/transformation.rs`, git
//! a713ed6bab).

use litellm_ports::media::{MediaBody, OcrCall};
use litellm_ports::provider::{OcrProvider, RerankProvider};
use litellm_protocol::{ocr, rerank};

use super::*;

const RERANK_MODEL: &str = "rerank-v3.5";

fn request(extra: Value) -> rerank::Request {
    let mut body = json!({
        "model": "client",
        "query": "which is best",
        "documents": ["alpha", {"text": "beta"}, "gamma"]
    });
    body.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    serde_json::from_value(body).unwrap()
}

async fn rerank_once(
    server: &DocServer,
    request: rerank::Request,
) -> Result<(rerank::Response, Usage), UpstreamError> {
    let row = deployment_row(
        "cohere",
        &server.base(""),
        RERANK_MODEL,
        DeploymentParams::default(),
    );
    let base = base_of(&row);
    let view = deployment_view(&row, &base);
    let span = tracing::Span::none();
    let creds = key();
    adapter().rerank(call(request, &view, &creds, &span)).await
}

async fn captured(request: rerank::Request) -> (Result<(), UpstreamError>, Vec<Sent>) {
    let proxy = FaultProxy::start(unused_target(), Fault::CaptureThenReset)
        .await
        .unwrap();
    let row = deployment_row(
        "cohere",
        &format!("http://{}", proxy.addr()),
        RERANK_MODEL,
        DeploymentParams::default(),
    );
    let base = base_of(&row);
    let view = deployment_view(&row, &base);
    let span = tracing::Span::none();
    let creds = key();
    let result = adapter()
        .rerank(call(request, &view, &creds, &span))
        .await
        .map(|_| ());
    (
        result,
        proxy.captured_requests().iter().map(parsed).collect(),
    )
}

#[tokio::test]
async fn the_request_goes_to_v2_rerank_with_string_documents_and_the_forwarded_limits() {
    let (result, mut sent) =
        captured(request(json!({"top_n": 2, "max_tokens_per_doc": 512}))).await;
    let error = result.unwrap_err();
    assert_eq!(
        (error.class, error.sent),
        (UpstreamErrorClass::Connection, true)
    );
    let sent = sent.remove(0);
    assert_eq!(sent.path(), "/v2/rerank");
    assert_eq!(
        sent.body,
        json!({
            "model": RERANK_MODEL,
            "query": "which is best",
            "documents": ["alpha", "beta", "gamma"],
            "top_n": 2,
            "max_tokens_per_doc": 512
        })
    );
}

#[tokio::test]
async fn a_request_the_v2_wire_cannot_express_is_refused_before_anything_is_sent() {
    let cases = [
        json!({"documents": []}),
        json!({"documents": [7]}),
        json!({"documents": [{"text": "a", "title": "b"}]}),
        json!({"documents": [{"title": "b"}]}),
        json!({"top_n": 0}),
        json!({"rank_fields": ["title"]}),
        json!({"max_chunks_per_doc": 2}),
        json!({"priority_hint": 1}),
    ];
    for extra in cases {
        let (result, sent) = captured(request(extra.clone())).await;
        let error = result.unwrap_err();
        assert_eq!(
            (error.class, error.sent),
            (UpstreamErrorClass::BadRequest, false),
            "{extra}"
        );
        assert!(sent.is_empty(), "{extra}");
    }
}

const RESULTS: &str = r#"{
  "id": "07734bd2-2473-4f8a-af92-a1e1bd2dbd1d",
  "results": [{"index": 2, "relevance_score": 0.91}, {"index": 0, "relevance_score": 0.12}],
  "meta": {"api_version": {"version": "2"}, "billed_units": {"search_units": 2, "input_tokens": 7}}
}"#;

#[tokio::test]
async fn search_units_are_billed_alone_when_the_response_also_reports_input_tokens() {
    let server = DocServer::json(200, RESULTS).await;
    let (response, usage) = rerank_once(&server, request(json!({}))).await.unwrap();
    assert_eq!(server.paths(), ["/v2/rerank"]);
    assert_eq!(
        response.id.as_deref(),
        Some("07734bd2-2473-4f8a-af92-a1e1bd2dbd1d")
    );
    let order: Vec<(u32, f64)> = response
        .results
        .iter()
        .map(|result| (result.index, result.relevance_score))
        .collect();
    assert_eq!(order, [(2, 0.91), (0, 0.12)]);
    assert_eq!(usage.requests, 1);
    assert_eq!(usage.input_uncached, 0);
    assert_eq!(
        usage.service.get(&ServiceUnit::RerankSearchUnits).copied(),
        Some(litellm_domain::money::Quantity::from_u64(2))
    );
    let billed = response.meta.unwrap().billed_units.unwrap();
    assert_eq!(
        (billed.search_units, billed.input_tokens),
        (Some(2), Some(7))
    );
}

#[tokio::test]
async fn a_response_that_reports_only_input_tokens_bills_those_tokens() {
    let body = r#"{"results":[{"index":0,"relevance_score":0.5}],"meta":{"billed_units":{"input_tokens":192}}}"#;
    let server = DocServer::json(200, body).await;
    let (_, usage) = rerank_once(&server, request(json!({}))).await.unwrap();
    assert_eq!(usage.input_uncached, 192);
    assert!(usage.service.is_empty());
}

#[tokio::test]
async fn a_response_without_a_billed_figure_reports_only_the_request() {
    let body = r#"{"results":[{"index":0,"relevance_score":0.5}]}"#;
    let server = DocServer::json(200, body).await;
    let (_, usage) = rerank_once(&server, request(json!({}))).await.unwrap();
    assert_eq!(usage.requests, 1);
    assert_eq!(usage.input_uncached, 0);
    assert!(usage.service.is_empty());
}

#[tokio::test]
async fn a_result_that_names_no_document_or_a_document_twice_is_malformed() {
    for body in [
        r#"{"results":[{"index":3,"relevance_score":0.5}]}"#,
        r#"{"results":[{"index":1,"relevance_score":0.5},{"index":1,"relevance_score":0.4}]}"#,
        r#"{"results":[{"index":-1,"relevance_score":0.5}]}"#,
        r#"{"not":"a rerank answer"}"#,
    ] {
        let server = DocServer::json(200, body).await;
        let error = rerank_once(&server, request(json!({}))).await.unwrap_err();
        assert_eq!(error.class, UpstreamErrorClass::Server, "{body}");
    }
}

#[tokio::test]
async fn returned_documents_are_echoed_from_the_request_not_the_upstream() {
    let server = DocServer::json(200, RESULTS).await;
    let (response, _) = rerank_once(&server, request(json!({"return_documents": true})))
        .await
        .unwrap();
    assert_eq!(response.results[0].document, Some(json!({"text": "gamma"})));
    assert_eq!(response.results[1].document, Some(json!({"text": "alpha"})));
    let (plain, _) = rerank_once(&server, request(json!({"return_documents": false})))
        .await
        .unwrap();
    assert!(plain.results.iter().all(|result| result.document.is_none()));
}

#[test]
fn the_bound_is_one_search_unit_per_started_hundred_documents() {
    let adapter = adapter();
    let base = Url::parse("https://api.cohere.com").unwrap();
    let row = deployment_row(
        "cohere",
        base.as_str(),
        RERANK_MODEL,
        DeploymentParams::default(),
    );
    let view = deployment_view(&row, &base);
    let bound = |documents: usize| {
        let docs: Vec<Value> = (0..documents).map(|n| json!(format!("doc {n}"))).collect();
        let request: rerank::Request =
            serde_json::from_value(json!({"model": "client", "query": "q", "documents": docs}))
                .unwrap();
        adapter
            .bound(
                &view,
                &frozen(FrozenBody::Media(MediaBody::Rerank(request))),
                &price(),
            )
            .unwrap()
            .amount
    };
    assert_eq!(bound(1), bound(100));
    assert!(bound(100) < bound(101));
    assert_eq!(bound(101), bound(200));
    assert!(bound(200) < bound(201));
    assert_eq!(bound(201), bound(300));
}

#[test]
fn a_rerank_model_the_catalog_does_not_price_has_no_bound() {
    let adapter = adapter();
    let base = Url::parse("https://api.cohere.com").unwrap();
    let row = deployment_row(
        "cohere",
        base.as_str(),
        "rerank-unknown-9",
        DeploymentParams::default(),
    );
    let view = deployment_view(&row, &base);
    let request: rerank::Request =
        serde_json::from_value(json!({"model": "client", "query": "q", "documents": ["a"]}))
            .unwrap();
    let error = adapter
        .bound(
            &view,
            &frozen(FrozenBody::Media(MediaBody::Rerank(request))),
            &price(),
        )
        .unwrap_err();
    assert_eq!(error.reason, "price_missing");
}

const PARSE_MODEL: &str = "parse-v5.0";
const PNG_DATA_URL: &str = "data:image/png;base64,iVBORw0KGgo=";

fn ocr_request(extra: Value) -> ocr::Request {
    let mut body = json!({
        "model": "client",
        "document": {"type": "image_url", "image_url": PNG_DATA_URL}
    });
    body.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    serde_json::from_value(body).unwrap()
}

async fn ocr_once(
    server: &DocServer,
    request: ocr::Request,
) -> Result<(ocr::Response, Usage), UpstreamError> {
    let row = deployment_row(
        "cohere",
        &server.base(""),
        PARSE_MODEL,
        DeploymentParams::default(),
    );
    let base = base_of(&row);
    let view = deployment_view(&row, &base);
    let span = tracing::Span::none();
    let creds = key();
    adapter().ocr(call(request, &view, &creds, &span)).await
}

async fn ocr_captured(request: ocr::Request) -> (Result<(), UpstreamError>, Vec<Sent>) {
    let proxy = FaultProxy::start(unused_target(), Fault::CaptureThenReset)
        .await
        .unwrap();
    let row = deployment_row(
        "cohere",
        &format!("http://{}", proxy.addr()),
        PARSE_MODEL,
        DeploymentParams::default(),
    );
    let base = base_of(&row);
    let view = deployment_view(&row, &base);
    let span = tracing::Span::none();
    let creds = key();
    let result = adapter()
        .ocr(call(request, &view, &creds, &span))
        .await
        .map(|_| ());
    (
        result,
        proxy.captured_requests().iter().map(parsed).collect(),
    )
}

#[tokio::test]
async fn parse_posts_the_inlined_image_to_v2_parse_with_the_output_format() {
    let (result, mut sent) = ocr_captured(ocr_request(json!({"output_format": "blocks"}))).await;
    let error = result.unwrap_err();
    assert_eq!(
        (error.class, error.sent),
        (UpstreamErrorClass::Connection, true)
    );
    let sent = sent.remove(0);
    assert_eq!(sent.path(), "/v2/parse");
    assert_eq!(
        sent.body,
        json!({
            "model": PARSE_MODEL,
            "document": {"type": "image_url", "image_url": PNG_DATA_URL},
            "output_format": "blocks"
        })
    );
    let (_, mut sent) = ocr_captured(ocr_request(json!({}))).await;
    assert_eq!(sent.remove(0).body["output_format"], "markdown");
}

#[tokio::test]
async fn parse_refuses_what_the_reference_does_not_take_before_anything_is_sent() {
    for extra in [
        json!({"document": {"type": "document_url", "document_url": "data:application/pdf;base64,YQ=="}}),
        json!({"document": {"type": "image_url", "image_url": "https://example.test/a.png"}}),
        json!({"document": {"type": "image_url", "image_url": "data:application/pdf;base64,YQ=="}}),
        json!({"document": {"type": "image_url", "image_url": ""}}),
        json!({"output_format": "html"}),
        json!({"req_format": "native"}),
        json!({"pages": [0]}),
        json!({"include_image_base64": true}),
    ] {
        let (result, sent) = ocr_captured(ocr_request(extra.clone())).await;
        let error = result.unwrap_err();
        assert_eq!(
            (error.class, error.sent),
            (UpstreamErrorClass::BadRequest, false),
            "{extra}"
        );
        assert!(sent.is_empty(), "{extra}");
    }
}

#[tokio::test]
async fn parse_pages_keep_their_images_and_blocks_and_bill_the_billed_pages() {
    let body = r#"{
      "pages": [
        {"type": "markdown", "index": 4, "markdown": {"content": "receipt", "images": [
          {"id": "image", "bounding_box": {"top_left_x": 1}, "category": "logo"}
        ]}},
        {"type": "blocks", "blocks": [{"type": "text", "text": {"content": "total"}}]}
      ],
      "meta": {"api_version": {"version": "2"}, "billed_units": {"pages": 3}}
    }"#;
    let server = DocServer::json(200, body).await;
    let (response, usage) = ocr_once(&server, ocr_request(json!({}))).await.unwrap();
    assert_eq!(server.paths(), ["/v2/parse"]);
    assert_eq!(
        (response.pages[0].index, response.pages[0].markdown.as_str()),
        (4, "receipt")
    );
    let image = &response.pages[0].extra["images"][0];
    assert_eq!(image["bbox"], json!({"top_left_x": 1}));
    assert_eq!(image["category"], "logo");
    assert_eq!(
        (response.pages[1].index, response.pages[1].markdown.as_str()),
        (1, "")
    );
    assert_eq!(
        response.pages[1].extra["blocks"][0]["text"]["content"],
        "total"
    );
    assert_eq!(response.usage_info.unwrap().pages_processed, 3);
    assert_eq!(
        usage.service.get(&ServiceUnit::OcrPages).copied(),
        Some(litellm_domain::money::Quantity::from_u64(3))
    );
    assert_eq!(usage.usage_source, UsageSource::Upstream);
    let ports = adapter().ports();
    assert!(ports.families.ocr.is_some() && ports.families.rerank.is_some());
}

#[tokio::test]
async fn parse_without_billed_pages_bills_the_pages_it_lists_and_an_unreadable_answer_fails() {
    let server = DocServer::json(200, r#"{"pages": [{"markdown": null}], "meta": null}"#).await;
    let (_, usage) = ocr_once(&server, ocr_request(json!({}))).await.unwrap();
    assert_eq!(
        usage.service.get(&ServiceUnit::OcrPages).copied(),
        Some(litellm_domain::money::Quantity::from_u64(1))
    );
    for body in [
        r#"{"pages": null}"#,
        r#"{"pages": [{"markdown": "text"}]}"#,
        r#"{"pages": [{"index": "bad"}]}"#,
        r#"{"pages": [], "meta": {"billed_units": {"pages": 1.5}}}"#,
    ] {
        let server = DocServer::json(200, body).await;
        let error = ocr_once(&server, ocr_request(json!({}))).await.unwrap_err();
        assert_eq!(error.class, UpstreamErrorClass::Server, "{body}");
    }
}

/// The catalog prices `cohere/parse-v5.0` per page: the bound is the pages the pipeline counted
/// at that price; an unpriced model is refused at admission (ruling 118).
#[test]
fn parse_is_bounded_by_the_counted_pages_and_an_unpriced_model_is_refused() {
    // The catalog row is `cohere/parse-v5.0`: priced through the provider-qualified lookup the
    // gateway uses (`litellm_app::catalog::lookup`), not a bare model name.
    let adapter = CohereAdapter::new(CohereDeps {
        http: HttpClients::new(HttpConfig::default()).unwrap(),
        global_policy: loopback(),
        prices: Arc::new(crate::infra_providers::wire::RealCatalog),
        clock: Arc::new(FixedClock),
    });
    let base = Url::parse("https://api.cohere.com").unwrap();
    let bound = |model: &str, pages: Option<u64>| {
        let row = deployment_row("cohere", base.as_str(), model, DeploymentParams::default());
        let view = deployment_view(&row, &base);
        adapter.bound(
            &view,
            &frozen(FrozenBody::Media(MediaBody::Ocr(OcrCall {
                request: ocr_request(json!({})),
                pages,
            }))),
            &price(),
        )
    };
    assert_eq!(
        bound(PARSE_MODEL, Some(2)).unwrap().amount.amount(),
        rust_decimal::Decimal::new(3, 3)
    );
    assert!(bound(PARSE_MODEL, None).is_err());
    assert_eq!(
        bound("parse-unknown-9", Some(1)).unwrap_err().reason,
        "price_missing"
    );
    let row = deployment_row(
        "cohere",
        base.as_str(),
        PARSE_MODEL,
        DeploymentParams::default(),
    );
    let view = deployment_view(&row, &base);
    assert_eq!(
        adapter.accepted_extra(litellm_ports::provider::Protocol::Ocr, &view),
        std::collections::BTreeSet::from(["output_format".to_owned()])
    );
}
