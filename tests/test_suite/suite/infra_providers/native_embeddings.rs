//! The embeddings of the native REST adapters [协调方按推荐裁定 2026-12-07：ruling 153]: gigachat,
//! oci, sagemaker and sap, and triton and watsonx [协调方按推荐裁定 2026-12-07：ruling 189], through the one embeddings port of `rest::PromptAdapter`. Reference
//! behaviour, not recorded: `litellm/llms/<provider>/embed*/` at git a713ed6bab. The upstream is
//! `RecordingServer`, whose replies are shaped from the references' parsing code.

use std::sync::Arc;

use litellm_domain::cost::bound::Unboundable;
use litellm_domain::router::UpstreamErrorClass;
use litellm_domain::router::policy::DeploymentParams;
use litellm_domain::usage::{Usage, UsageSource};
use litellm_infra_http::{HttpClients, HttpConfig};
use litellm_infra_providers_native::rest::{PromptAdapter, RestDeps};
use litellm_infra_providers_native::{gigachat, oci, sagemaker, sap, triton, watsonx};
use litellm_ports::provider::{
    CostBoundProvider, EmbeddingsProvider, FrozenBody, Protocol, Provider, ResolvedCredentials,
    UpstreamError,
};
use litellm_protocol::embeddings;
use litellm_test_suite::recording_server::{RecordingServer, Reply};
use litellm_util::secret::SecretValue;
use rust_decimal::Decimal;
use serde_json::{Value, json};

use super::agent_platforms::prices;
use super::azure_ai::{
    KEY, base_of, call, deployment_row, deployment_view, loopback, with_provider_params,
};
use super::p5_services::frozen;
use super::wire::{FixedClock, RealCatalog, price};

fn deps() -> RestDeps {
    RestDeps {
        http: HttpClients::new(HttpConfig::default()).unwrap(),
        global_policy: loopback(),
        prices: Arc::new(RealCatalog),
        clock: Arc::new(FixedClock),
        ids: Arc::new(litellm_app::UlidGen),
    }
}

fn request(body: Value) -> embeddings::Request {
    let mut full = json!({"model": "client", "input": ["a", "b"]});
    full.as_object_mut()
        .unwrap()
        .extend(body.as_object().unwrap().clone());
    serde_json::from_value(full).unwrap()
}

struct Deployment<'a> {
    provider: &'a str,
    base: String,
    model: String,
    params: DeploymentParams,
}

async fn embed(
    adapter: &PromptAdapter,
    deployment: Deployment<'_>,
    credentials: &ResolvedCredentials,
    body: Value,
) -> Result<(embeddings::Response, Usage), UpstreamError> {
    let row = deployment_row(
        deployment.provider,
        &deployment.base,
        &deployment.model,
        deployment.params,
    );
    let base = base_of(&row);
    let view = deployment_view(&row, &base);
    let span = tracing::Span::none();
    adapter
        .embed(call(request(body), &view, credentials, &span))
        .await
}

fn floats(response: &embeddings::Response) -> Vec<Vec<f64>> {
    response
        .data
        .iter()
        .map(|item| match &item.embedding {
            embeddings::Vector::Floats(values) => values.clone(),
            embeddings::Vector::Base64(_) => panic!("floats were asked"),
        })
        .collect()
}

fn refusal(error: &UpstreamError) -> (UpstreamErrorClass, bool) {
    (error.class, error.sent)
}

fn bound_of(
    adapter: &PromptAdapter,
    provider: &str,
    model: &str,
    params: DeploymentParams,
) -> Result<Decimal, Unboundable> {
    let row = deployment_row(provider, "http://127.0.0.1:1", model, params);
    let base = base_of(&row);
    let view = deployment_view(&row, &base);
    adapter
        .bound(
            &view,
            &frozen(FrozenBody::Embeddings(request(json!({})))),
            &price(),
        )
        .map(|bound| bound.amount.amount())
}

fn gigachat_deployment(server: &RecordingServer, model: &str) -> Deployment<'static> {
    Deployment {
        provider: "gigachat",
        base: format!("{}/api/v1", server.base_url()),
        model: model.to_owned(),
        params: DeploymentParams::default(),
    }
}

#[tokio::test]
async fn gigachat_embeddings_post_model_and_input_and_sum_the_items_tokens() {
    let adapter = gigachat::adapter(deps());
    let credentials = adapter.credentials_for(&SecretValue::new(KEY)).unwrap();
    let server = RecordingServer::start().await.unwrap();
    server.queue(Reply::json(
        200,
        &json!({"object": "list", "model": "Embeddings", "data": [
            {"object": "embedding", "index": 1, "embedding": [0.3, 0.4], "usage": {"prompt_tokens": 2}},
            {"object": "embedding", "index": 0, "embedding": [0.1, 0.2], "usage": {"prompt_tokens": 3}}
        ]}),
    ));
    let (response, usage) = embed(
        &adapter,
        gigachat_deployment(&server, "Embeddings"),
        &credentials,
        json!({}),
    )
    .await
    .unwrap();
    assert_eq!(floats(&response), [vec![0.1, 0.2], vec![0.3, 0.4]]);
    assert_eq!(
        (usage.input_uncached, usage.usage_source),
        (5, UsageSource::Upstream)
    );
    assert_eq!(response.usage.prompt_tokens, Some(5));
    let sent = &server.requests()[0];
    assert_eq!(
        (sent.method.as_str(), sent.path.as_str()),
        ("POST", "/api/v1/embeddings")
    );
    assert_eq!(
        sent.header("authorization"),
        Some(format!("Bearer {KEY}").as_str())
    );
    assert_eq!(
        sent.json(),
        json!({"model": "Embeddings", "input": ["a", "b"]})
    );
}

#[tokio::test]
async fn gigachat_embeddings_refuse_every_parameter_and_token_input_before_sending() {
    let adapter = gigachat::adapter(deps());
    let credentials = adapter.credentials_for(&SecretValue::new(KEY)).unwrap();
    for body in [
        json!({"dimensions": 256}),
        json!({"encoding_format": "base64"}),
        json!({"input_type": "query"}),
        json!({"input": [1, 2, 3]}),
        json!({"input": []}),
    ] {
        let server = RecordingServer::start().await.unwrap();
        let error = embed(
            &adapter,
            gigachat_deployment(&server, "Embeddings"),
            &credentials,
            body.clone(),
        )
        .await
        .unwrap_err();
        assert_eq!(
            refusal(&error),
            (UpstreamErrorClass::BadRequest, false),
            "{body}"
        );
        assert!(server.requests().is_empty(), "{body}");
    }
}

#[tokio::test]
async fn gigachat_embeddings_fail_closed_on_an_answer_that_does_not_match_the_texts() {
    let adapter = gigachat::adapter(deps());
    let credentials = adapter.credentials_for(&SecretValue::new(KEY)).unwrap();
    for answer in [
        json!({"data": [{"index": 0, "embedding": [0.1]}]}),
        json!({"data": [{"index": 0, "embedding": [0.1]}, {"index": 0, "embedding": [0.2]}]}),
        json!({"data": [{"index": 0, "embedding": []}, {"index": 1, "embedding": [0.2]}]}),
        json!({"data": [{"index": 0, "embedding": ["x"]}, {"index": 1, "embedding": [0.2]}]}),
        json!({"object": "list"}),
    ] {
        let server = RecordingServer::start().await.unwrap();
        server.queue(Reply::json(200, &answer));
        let error = embed(
            &adapter,
            gigachat_deployment(&server, "Embeddings"),
            &credentials,
            json!({}),
        )
        .await
        .unwrap_err();
        assert_eq!(
            refusal(&error),
            (UpstreamErrorClass::Server, true),
            "{answer}"
        );
    }
}

#[tokio::test]
async fn gigachat_embeddings_without_item_tokens_settle_on_the_estimate() {
    let adapter = gigachat::adapter(deps());
    let credentials = adapter.credentials_for(&SecretValue::new(KEY)).unwrap();
    let server = RecordingServer::start().await.unwrap();
    server.queue(Reply::json(
        200,
        &json!({"data": [{"embedding": [0.1]}, {"embedding": [0.2], "usage": {"prompt_tokens": 1}}]}),
    ));
    let (_, usage) = embed(
        &adapter,
        gigachat_deployment(&server, "EmbeddingsGigaR"),
        &credentials,
        json!({}),
    )
    .await
    .unwrap();
    assert_eq!(usage.usage_source, UsageSource::Estimated);
}

/// The catalog states the GigaChat embedding models free (0.0), so the bound is zero; a model
/// the catalog does not price is refused at admission (ruling 118).
#[test]
fn gigachat_embeddings_are_bounded_at_the_stated_free_price_and_an_unpriced_model_is_refused() {
    let adapter = gigachat::adapter(deps());
    assert_eq!(
        bound_of(
            &adapter,
            "gigachat",
            "Embeddings",
            DeploymentParams::default()
        ),
        Ok(Decimal::ZERO)
    );
    assert_eq!(
        bound_of(
            &adapter,
            "gigachat",
            "NoSuchEmbeddings",
            DeploymentParams::default()
        )
        .unwrap_err()
        .reason,
        "price_missing"
    );
    let row = deployment_row(
        "gigachat",
        "http://127.0.0.1:1",
        "Embeddings",
        with_provider_params(&[]),
    );
    let base = base_of(&row);
    let view = deployment_view(&row, &base);
    assert!(
        adapter
            .capabilities(&view)
            .native
            .contains(Protocol::Embeddings)
    );
    assert!(
        adapter
            .accepted_extra(Protocol::Embeddings, &view)
            .is_empty()
    );
    assert!(gigachat::adapter(deps()).ports().embeddings.is_some());
}

#[derive(Default)]
struct RecordingOciSigner(std::sync::Mutex<Vec<(String, Vec<u8>)>>);

impl litellm_ports::provider::OciSigner for RecordingOciSigner {
    fn sign(
        &self,
        request: &mut http::Request<bytes::Bytes>,
    ) -> Result<(), litellm_ports::provider::SigningError> {
        self.0
            .lock()
            .unwrap()
            .push((request.uri().path().to_owned(), request.body().to_vec()));
        request
            .headers_mut()
            .insert("authorization", "OCI-TEST".parse().unwrap());
        Ok(())
    }
}

const OCI_COMPARTMENT: &str = "ocid1.compartment.oc1..aaaa";

fn oci_deployment(base: String) -> Deployment<'static> {
    Deployment {
        provider: "oci",
        base,
        model: "cohere.embed-english-v3.0".to_owned(),
        params: with_provider_params(&[("compartment_id", OCI_COMPARTMENT)]),
    }
}

#[tokio::test]
async fn oci_embeddings_sign_and_post_embed_text_and_sum_the_input_token_counts() {
    let adapter = oci::adapter(deps());
    let signer = Arc::new(RecordingOciSigner::default());
    let credentials = ResolvedCredentials::OciSignature(signer.clone());
    let server = RecordingServer::start().await.unwrap();
    server.queue(Reply::json(
        200,
        &json!({"id": "x", "modelId": "cohere.embed-english-v3.0", "modelVersion": "3",
                "embeddings": [[0.1, 0.2], [0.3, 0.4]], "inputTextTokenCounts": [2, 4]}),
    ));
    let (response, usage) = embed(
        &adapter,
        oci_deployment(server.base_url()),
        &credentials,
        json!({"dimensions": 256, "input_type": "search_query", "truncate": "START"}),
    )
    .await
    .unwrap();
    assert_eq!(floats(&response), [vec![0.1, 0.2], vec![0.3, 0.4]]);
    assert_eq!(
        (usage.input_uncached, usage.usage_source),
        (6, UsageSource::Upstream)
    );
    let sent = &server.requests()[0];
    assert_eq!(
        (sent.method.as_str(), sent.path.as_str()),
        ("POST", "/20231130/actions/embedText")
    );
    assert_eq!(sent.header("authorization"), Some("OCI-TEST"));
    let expected = json!({
        "compartmentId": OCI_COMPARTMENT,
        "servingMode": {"servingType": "ON_DEMAND", "modelId": "cohere.embed-english-v3.0"},
        "inputs": ["a", "b"],
        "truncate": "START",
        "inputType": "SEARCH_QUERY",
        "outputDimensions": 256
    });
    assert_eq!(sent.json(), expected);
    let signed = signer.0.lock().unwrap();
    assert_eq!(signed[0].0, "/20231130/actions/embedText");
    assert_eq!(
        serde_json::from_slice::<Value>(&signed[0].1).unwrap(),
        expected
    );
}

#[tokio::test]
async fn oci_embeddings_default_the_truncation_and_settle_on_the_estimate_without_counts() {
    let adapter = oci::adapter(deps());
    let credentials = ResolvedCredentials::OciSignature(Arc::new(RecordingOciSigner::default()));
    let server = RecordingServer::start().await.unwrap();
    server.queue(Reply::json(
        200,
        &json!({"modelId": "m", "modelVersion": "1", "embeddings": [[0.1], [0.2]]}),
    ));
    let (_, usage) = embed(
        &adapter,
        oci_deployment(server.base_url()),
        &credentials,
        json!({}),
    )
    .await
    .unwrap();
    assert_eq!(usage.usage_source, UsageSource::Estimated);
    assert_eq!(server.requests()[0].json()["truncate"], json!("END"));
}

#[tokio::test]
async fn oci_embeddings_refuse_what_the_wire_cannot_carry_and_sign_only_under_an_oci_identity() {
    let adapter = oci::adapter(deps());
    let credentials = ResolvedCredentials::OciSignature(Arc::new(RecordingOciSigner::default()));
    let many: Vec<String> = (0..97).map(|i| i.to_string()).collect();
    for body in [
        json!({"encoding_format": "base64"}),
        json!({"input_type": "image"}),
        json!({"truncate": "MIDDLE"}),
        json!({"user_field": 1}),
        json!({"input": [[1, 2]]}),
        json!({"input": many}),
    ] {
        let server = RecordingServer::start().await.unwrap();
        let error = embed(
            &adapter,
            oci_deployment(server.base_url()),
            &credentials,
            body.clone(),
        )
        .await
        .unwrap_err();
        assert_eq!(
            refusal(&error),
            (UpstreamErrorClass::BadRequest, false),
            "{body}"
        );
        assert!(server.requests().is_empty(), "{body}");
    }
    let server = RecordingServer::start().await.unwrap();
    let header = ResolvedCredentials::Header {
        name: http::HeaderName::from_static("authorization"),
        value: SecretValue::new("Bearer x"),
    };
    let error = embed(
        &adapter,
        oci_deployment(server.base_url()),
        &header,
        json!({}),
    )
    .await
    .unwrap_err();
    assert_eq!(refusal(&error), (UpstreamErrorClass::Auth, false));
    assert!(server.requests().is_empty());
}

#[tokio::test]
async fn oci_embeddings_fail_closed_on_a_vector_count_that_does_not_match_the_texts() {
    let adapter = oci::adapter(deps());
    let credentials = ResolvedCredentials::OciSignature(Arc::new(RecordingOciSigner::default()));
    for answer in [
        json!({"embeddings": [[0.1]]}),
        json!({"embeddings": [[0.1], []]}),
        json!({"modelId": "m"}),
    ] {
        let server = RecordingServer::start().await.unwrap();
        server.queue(Reply::json(200, &answer));
        let error = embed(
            &adapter,
            oci_deployment(server.base_url()),
            &credentials,
            json!({}),
        )
        .await
        .unwrap_err();
        assert_eq!(
            refusal(&error),
            (UpstreamErrorClass::Server, true),
            "{answer}"
        );
    }
}

#[test]
fn oci_embeddings_are_bounded_by_the_window_of_every_text_at_the_catalog_input_price() {
    let adapter = oci::adapter(deps());
    // Two texts of the 512-token window at 1e-7 per token.
    assert_eq!(
        bound_of(
            &adapter,
            "oci",
            "cohere.embed-english-v3.0",
            with_provider_params(&[])
        ),
        Ok("0.0001024".parse::<Decimal>().unwrap())
    );
    assert_eq!(
        bound_of(
            &adapter,
            "oci",
            "cohere.embed-unknown",
            with_provider_params(&[])
        )
        .unwrap_err()
        .reason,
        "price_missing"
    );
}

fn sap_deployment(server: &RecordingServer, pairs: &[(&str, &str)]) -> Deployment<'static> {
    Deployment {
        provider: "sap",
        base: format!("{}/v2/inference/deployments/d1", server.base_url()),
        model: "text-embedding-3-small".to_owned(),
        params: with_provider_params(pairs),
    }
}

#[tokio::test]
async fn sap_embeddings_post_the_embeddings_module_to_the_orchestration_deployment() {
    let adapter = sap::adapter(deps());
    let credentials = adapter.credentials_for(&SecretValue::new(KEY)).unwrap();
    let server = RecordingServer::start().await.unwrap();
    server.queue(Reply::json(
        200,
        &json!({"request_id": "r1", "final_result": {"object": "list", "model": "m",
            "data": [{"object": "embedding", "index": 0, "embedding": [0.1]},
                     {"object": "embedding", "index": 1, "embedding": [0.2]}],
            "usage": {"prompt_tokens": 4, "total_tokens": 4}}}),
    ));
    let (response, usage) = embed(
        &adapter,
        sap_deployment(&server, &[("resource_group", "team-a")]),
        &credentials,
        json!({"type": "query"}),
    )
    .await
    .unwrap();
    assert_eq!(floats(&response), [vec![0.1], vec![0.2]]);
    assert_eq!(
        (usage.input_uncached, usage.usage_source),
        (4, UsageSource::Upstream)
    );
    let sent = &server.requests()[0];
    assert_eq!(
        (sent.method.as_str(), sent.path.as_str()),
        ("POST", "/v2/inference/deployments/d1/v2/embeddings")
    );
    assert_eq!(
        sent.header("authorization"),
        Some(format!("Bearer {KEY}").as_str())
    );
    assert_eq!(sent.header("ai-resource-group"), Some("team-a"));
    assert_eq!(sent.header("ai-client-type"), Some("LiteLLM"));
    assert_eq!(
        sent.json(),
        json!({
            "config": {"modules": {"embeddings": {"model": {
                "name": "text-embedding-3-small", "version": "latest", "params": {}
            }}}},
            "input": {"text": ["a", "b"], "type": "query"}
        })
    );
}

#[tokio::test]
async fn sap_embeddings_refuse_what_the_reference_never_sends_and_an_empty_resource_group() {
    let adapter = sap::adapter(deps());
    let credentials = adapter.credentials_for(&SecretValue::new(KEY)).unwrap();
    for (pairs, body, class) in [
        (
            vec![],
            json!({"dimensions": 256}),
            UpstreamErrorClass::BadRequest,
        ),
        (
            vec![],
            json!({"encoding_format": "float"}),
            UpstreamErrorClass::BadRequest,
        ),
        (
            vec![],
            json!({"type": "image"}),
            UpstreamErrorClass::BadRequest,
        ),
        (
            vec![],
            json!({"masking": {}}),
            UpstreamErrorClass::BadRequest,
        ),
        (
            vec![("resource_group", "")],
            json!({}),
            UpstreamErrorClass::Server,
        ),
    ] {
        let server = RecordingServer::start().await.unwrap();
        let error = embed(
            &adapter,
            sap_deployment(&server, &pairs),
            &credentials,
            body.clone(),
        )
        .await
        .unwrap_err();
        assert_eq!(refusal(&error), (class, false), "{body}");
        assert!(server.requests().is_empty(), "{body}");
    }
}

#[tokio::test]
async fn sap_embeddings_fail_closed_on_an_answer_without_its_vectors() {
    let adapter = sap::adapter(deps());
    let credentials = adapter.credentials_for(&SecretValue::new(KEY)).unwrap();
    for answer in [
        json!({"final_result": {"data": [{"index": 0, "embedding": [0.1]}]}}),
        json!({"data": [{"index": 0, "embedding": [0.1]}, {"index": 1, "embedding": [0.2]}]}),
        json!({"final_result": {"data": [{"index": 0, "embedding": [0.1]}, {"index": 5, "embedding": [0.2]}]}}),
    ] {
        let server = RecordingServer::start().await.unwrap();
        server.queue(Reply::json(200, &answer));
        let error = embed(
            &adapter,
            sap_deployment(&server, &[]),
            &credentials,
            json!({}),
        )
        .await
        .unwrap_err();
        assert_eq!(
            refusal(&error),
            (UpstreamErrorClass::Server, true),
            "{answer}"
        );
    }
}

/// The catalog prices no SAP model: an embeddings call is refused at admission unless the
/// deployment's price override names one, which then bounds it.
#[test]
fn sap_embeddings_are_refused_without_a_price_and_bounded_by_a_stated_one() {
    assert_eq!(
        bound_of(
            &sap::adapter(deps()),
            "sap",
            "text-embedding-3-small",
            with_provider_params(&[])
        )
        .unwrap_err()
        .reason,
        "price_missing"
    );
    let priced = sap::adapter(RestDeps {
        prices: Arc::new(prices(json!({"sap/text-embedding-3-small": {
            "litellm_provider": "sap", "mode": "embedding",
            "input_cost_per_token": 0.00000002, "max_input_tokens": 8191
        }}))),
        ..deps()
    });
    assert_eq!(
        bound_of(
            &priced,
            "sap",
            "text-embedding-3-small",
            with_provider_params(&[])
        ),
        Ok("0.00032764".parse::<Decimal>().unwrap())
    );
}

#[derive(Default)]
struct RecordingAwsSigner(std::sync::Mutex<Vec<(String, String, String)>>);

impl litellm_ports::provider::AwsCredentials for RecordingAwsSigner {
    fn sign<'a>(
        &'a self,
        req: &'a mut http::Request<bytes::Bytes>,
        service: &'a str,
        region: &'a str,
        _: std::time::SystemTime,
    ) -> futures_util::future::BoxFuture<'a, Result<(), litellm_ports::provider::SigningError>>
    {
        Box::pin(async move {
            self.0.lock().unwrap().push((
                service.to_owned(),
                region.to_owned(),
                req.uri().path().to_owned(),
            ));
            req.headers_mut()
                .insert("authorization", "AWS4-TEST".parse().unwrap());
            Ok(())
        })
    }

    fn session_keys(
        &self,
    ) -> futures_util::future::BoxFuture<
        '_,
        Result<litellm_ports::provider::AwsSessionKeys, litellm_ports::provider::SigningError>,
    > {
        Box::pin(std::future::ready(Err(
            litellm_ports::provider::SigningError("test signer has no session keys".to_owned()),
        )))
    }
}

fn sagemaker_deployment(server: &RecordingServer, model: &str) -> Deployment<'static> {
    Deployment {
        provider: "sagemaker",
        base: server.base_url(),
        model: model.to_owned(),
        params: with_provider_params(&[("region", "eu-west-1")]),
    }
}

#[tokio::test]
async fn sagemaker_embeddings_send_the_payload_the_model_names_and_sign_the_invocations() {
    for (model, path, body, answer, expected, tokens) in [
        (
            "openai/my-endpoint",
            "/endpoints/my-endpoint/invocations",
            json!({"dimensions": 64}),
            json!({"data": [{"index": 0, "embedding": [0.1]}, {"index": 1, "embedding": [0.2]}],
                   "usage": {"prompt_tokens": 3}}),
            json!({"input": ["a", "b"], "dimensions": 64}),
            Some(3),
        ),
        (
            "cohere-embed-v3",
            "/endpoints/cohere-embed-v3/invocations",
            json!({"input_type": "search_query", "dimensions": 256}),
            json!({"embeddings": {"float": [[0.1], [0.2]]}, "meta": {"billed_units": {"input_tokens": 5}}}),
            json!({"texts": ["a", "b"], "input_type": "search_query", "output_dimension": 256}),
            Some(5),
        ),
        (
            "bge-endpoint",
            "/endpoints/bge-endpoint/invocations",
            json!({}),
            json!([[0.1], [0.2]]),
            json!({"inputs": ["a", "b"]}),
            None,
        ),
    ] {
        let adapter = sagemaker::adapter(deps());
        let signer = Arc::new(RecordingAwsSigner::default());
        let credentials = ResolvedCredentials::AwsSigV4(signer.clone());
        let server = RecordingServer::start().await.unwrap();
        server.queue(Reply::json(200, &answer));
        let (response, usage) = embed(
            &adapter,
            sagemaker_deployment(&server, model),
            &credentials,
            body,
        )
        .await
        .unwrap();
        assert_eq!(floats(&response), [vec![0.1], vec![0.2]], "{model}");
        match tokens {
            Some(tokens) => assert_eq!(
                (usage.input_uncached, usage.usage_source),
                (tokens, UsageSource::Upstream),
                "{model}"
            ),
            None => assert_eq!(usage.usage_source, UsageSource::Estimated, "{model}"),
        }
        let sent = &server.requests()[0];
        assert_eq!((sent.method.as_str(), sent.path.as_str()), ("POST", path));
        assert_eq!(sent.header("authorization"), Some("AWS4-TEST"));
        assert_eq!(sent.json(), expected, "{model}");
        assert_eq!(
            *signer.0.lock().unwrap(),
            vec![(
                "sagemaker".to_owned(),
                "eu-west-1".to_owned(),
                path.to_owned()
            )]
        );
    }
}

#[tokio::test]
async fn sagemaker_embeddings_refuse_what_the_payload_cannot_carry_before_signing() {
    for (model, body) in [
        ("voyage-endpoint", json!({})),
        ("bge-endpoint", json!({"dimensions": 64})),
        ("bge-endpoint", json!({"encoding_format": "base64"})),
        ("cohere-embed-v3", json!({"encoding_format": "base64"})),
        ("cohere-embed-v3", json!({"input_type": "image"})),
        ("openai/my-endpoint", json!({"extra_body": {"x": 1}})),
        ("openai/", json!({})),
    ] {
        let adapter = sagemaker::adapter(deps());
        let signer = Arc::new(RecordingAwsSigner::default());
        let credentials = ResolvedCredentials::AwsSigV4(signer.clone());
        let server = RecordingServer::start().await.unwrap();
        let error = embed(
            &adapter,
            sagemaker_deployment(&server, model),
            &credentials,
            body.clone(),
        )
        .await
        .unwrap_err();
        assert_eq!(
            refusal(&error),
            (UpstreamErrorClass::BadRequest, false),
            "{model} {body}"
        );
        assert!(server.requests().is_empty(), "{model} {body}");
        assert!(signer.0.lock().unwrap().is_empty(), "{model} {body}");
    }
    let server = RecordingServer::start().await.unwrap();
    let error = embed(
        &sagemaker::adapter(deps()),
        sagemaker_deployment(&server, "bge-endpoint"),
        &ResolvedCredentials::None,
        json!({}),
    )
    .await
    .unwrap_err();
    assert_eq!(refusal(&error), (UpstreamErrorClass::Auth, false));
    assert!(server.requests().is_empty());
}

#[tokio::test]
async fn sagemaker_embeddings_fail_closed_on_an_answer_that_does_not_match_the_texts() {
    for (model, answer) in [
        ("bge-endpoint", json!([[0.1]])),
        ("bge-endpoint", json!({"vectors": [[0.1], [0.2]]})),
        (
            "cohere-embed-v3",
            json!({"embeddings": {"int8": [[1], [2]]}}),
        ),
        (
            "openai/my-endpoint",
            json!({"data": [{"embedding": [0.1]}]}),
        ),
    ] {
        let signer = Arc::new(RecordingAwsSigner::default());
        let credentials = ResolvedCredentials::AwsSigV4(signer);
        let server = RecordingServer::start().await.unwrap();
        server.queue(Reply::json(200, &answer));
        let error = embed(
            &sagemaker::adapter(deps()),
            sagemaker_deployment(&server, model),
            &credentials,
            json!({}),
        )
        .await
        .unwrap_err();
        assert_eq!(
            refusal(&error),
            (UpstreamErrorClass::Server, true),
            "{model} {answer}"
        );
    }
}

/// The catalog prices no SageMaker endpoint: an embeddings call is refused at admission unless
/// the deployment's price override names one.
#[test]
fn sagemaker_embeddings_are_refused_at_admission_without_a_price() {
    assert_eq!(
        bound_of(
            &sagemaker::adapter(deps()),
            "sagemaker",
            "bge-endpoint",
            with_provider_params(&[])
        )
        .unwrap_err()
        .reason,
        "price_missing"
    );
}

fn triton_deployment(server: &RecordingServer) -> Deployment<'static> {
    Deployment {
        provider: "triton",
        base: server.base_url().to_string(),
        model: "bge-small".to_owned(),
        params: DeploymentParams::default(),
    }
}

/// [协调方按推荐裁定 2026-12-07：ruling 189] The reference's `infer` body: the texts as one `BYTES`
/// tensor, the answer one flat output split by its `[n, dim]` shape; no token count, so the
/// call settles on the estimate.
#[tokio::test]
async fn triton_embeddings_post_one_bytes_tensor_to_the_infer_route_and_split_the_output() {
    let adapter = triton::adapter(deps());
    let credentials = adapter.credentials_for(&SecretValue::new(KEY)).unwrap();
    let server = RecordingServer::start().await.unwrap();
    server.queue(Reply::json(
        200,
        &json!({"model_name": "bge-small", "outputs": [
            {"name": "embedding", "datatype": "FP32", "shape": [2, 3],
             "data": [0.1, 0.2, 0.3, 0.4, 0.5, 0.6]}
        ]}),
    ));
    let (response, usage) = embed(
        &adapter,
        triton_deployment(&server),
        &credentials,
        json!({}),
    )
    .await
    .unwrap();
    assert_eq!(
        floats(&response),
        [vec![0.1, 0.2, 0.3], vec![0.4, 0.5, 0.6]]
    );
    assert_eq!(usage.usage_source, UsageSource::Estimated);
    let sent = &server.requests()[0];
    assert_eq!(
        (sent.method.as_str(), sent.path.as_str()),
        ("POST", "/v2/models/bge-small/infer")
    );
    assert_eq!(
        sent.json(),
        json!({"inputs": [{"name": "input_text", "shape": [2], "datatype": "BYTES", "data": ["a", "b"]}]})
    );
    assert!(triton::adapter(deps()).ports().embeddings.is_some());
}

#[tokio::test]
async fn triton_embeddings_refuse_every_parameter_and_token_input_before_sending() {
    let adapter = triton::adapter(deps());
    let credentials = adapter.credentials_for(&SecretValue::new(KEY)).unwrap();
    for body in [
        json!({"dimensions": 256}),
        json!({"encoding_format": "base64"}),
        json!({"parameters": {"x": 1}}),
        json!({"input": [1, 2, 3]}),
    ] {
        let server = RecordingServer::start().await.unwrap();
        let error = embed(
            &adapter,
            triton_deployment(&server),
            &credentials,
            body.clone(),
        )
        .await
        .unwrap_err();
        assert_eq!(
            refusal(&error),
            (UpstreamErrorClass::BadRequest, false),
            "{body}"
        );
        assert!(server.requests().is_empty(), "{body}");
    }
}

#[tokio::test]
async fn triton_embeddings_fail_closed_on_an_output_that_does_not_split_into_the_texts() {
    let adapter = triton::adapter(deps());
    let credentials = adapter.credentials_for(&SecretValue::new(KEY)).unwrap();
    for answer in [
        json!({"outputs": [{"shape": [1, 2], "data": [0.1, 0.2]}]}),
        json!({"outputs": [{"shape": [2, 2], "data": [0.1, 0.2, 0.3]}]}),
        json!({"outputs": [{"shape": [2, 0], "data": []}]}),
        json!({"outputs": [{"shape": [4], "data": [0.1, 0.2, 0.3, 0.4]}]}),
        json!({"outputs": [
            {"shape": [2, 1], "data": [0.1, 0.2]},
            {"shape": [2, 1], "data": [0.3, 0.4]}
        ]}),
        json!({"outputs": []}),
        json!({"error": "model not ready"}),
    ] {
        let server = RecordingServer::start().await.unwrap();
        server.queue(Reply::json(200, &answer));
        let error = embed(
            &adapter,
            triton_deployment(&server),
            &credentials,
            json!({}),
        )
        .await
        .unwrap_err();
        assert_eq!(
            refusal(&error),
            (UpstreamErrorClass::Server, true),
            "{answer}"
        );
    }
}

/// The catalog prices no Triton model: an embeddings call is refused at admission unless the
/// deployment's price override names one (ruling 118).
#[test]
fn triton_embeddings_are_refused_at_admission_without_a_price() {
    assert_eq!(
        bound_of(
            &triton::adapter(deps()),
            "triton",
            "bge-small",
            DeploymentParams::default()
        )
        .unwrap_err()
        .reason,
        "price_missing"
    );
}

fn watsonx_deployment(
    server: &RecordingServer,
    model: &str,
    pairs: &[(&str, &str)],
) -> Deployment<'static> {
    Deployment {
        provider: "watsonx",
        base: server.base_url(),
        model: model.to_owned(),
        params: with_provider_params(pairs),
    }
}

/// [协调方按推荐裁定 2026-12-07：ruling 189] The reference's `/ml/v1/text/embeddings` body: the
/// texts as `inputs`, the one declared vendor key under `parameters`, the model and scope as in
/// chat; the input tokens are `input_token_count`.
#[tokio::test]
async fn watsonx_embeddings_post_the_inputs_with_the_scope_and_settle_on_the_input_token_count() {
    let adapter = watsonx::adapter(deps());
    let credentials = adapter.credentials_for(&SecretValue::new(KEY)).unwrap();
    let server = RecordingServer::start().await.unwrap();
    server.queue(Reply::json(
        200,
        &json!({"model_id": "ibm/slate-30m-english-rtrvr", "results": [
            {"embedding": [0.1, 0.2]}, {"embedding": [0.3, 0.4]}
        ], "input_token_count": 6}),
    ));
    let (response, usage) = embed(
        &adapter,
        watsonx_deployment(
            &server,
            "ibm/slate-30m-english-rtrvr",
            &[("project_id", "p1")],
        ),
        &credentials,
        json!({"truncate_input_tokens": 128}),
    )
    .await
    .unwrap();
    assert_eq!(floats(&response), [vec![0.1, 0.2], vec![0.3, 0.4]]);
    assert_eq!(
        (usage.input_uncached, usage.usage_source),
        (6, UsageSource::Upstream)
    );
    let sent = &server.requests()[0];
    assert_eq!(
        (
            sent.method.as_str(),
            sent.path.as_str(),
            sent.query.as_deref()
        ),
        ("POST", "/ml/v1/text/embeddings", Some("version=2024-03-13"))
    );
    assert_eq!(
        sent.header("authorization"),
        Some(format!("Bearer {KEY}").as_str())
    );
    assert_eq!(
        sent.json(),
        json!({
            "model_id": "ibm/slate-30m-english-rtrvr", "project_id": "p1",
            "inputs": ["a", "b"], "parameters": {"truncate_input_tokens": 128}
        })
    );
    let row = deployment_row(
        "watsonx",
        "http://127.0.0.1:1",
        "m",
        with_provider_params(&[]),
    );
    let base = base_of(&row);
    let view = deployment_view(&row, &base);
    assert_eq!(
        adapter.accepted_extra(Protocol::Embeddings, &view),
        std::collections::BTreeSet::from(["truncate_input_tokens".to_owned()])
    );
}

#[tokio::test]
async fn watsonx_embeddings_refuse_what_the_reference_cannot_send_before_sending() {
    let adapter = watsonx::adapter(deps());
    let credentials = adapter.credentials_for(&SecretValue::new(KEY)).unwrap();
    for (model, body) in [
        ("m", json!({"dimensions": 256})),
        ("m", json!({"encoding_format": "base64"})),
        ("m", json!({"truncate_input_tokens": 0})),
        ("m", json!({"truncate_input_tokens": "128"})),
        ("m", json!({"return_options": {"input_text": true}})),
        ("m", json!({"input": [1, 2, 3]})),
        ("deployment/d1", json!({})),
    ] {
        let server = RecordingServer::start().await.unwrap();
        let error = embed(
            &adapter,
            watsonx_deployment(&server, model, &[("project_id", "p1")]),
            &credentials,
            body.clone(),
        )
        .await
        .unwrap_err();
        assert_eq!(
            refusal(&error),
            (UpstreamErrorClass::BadRequest, false),
            "{model} {body}"
        );
        assert!(server.requests().is_empty(), "{model} {body}");
    }
}

#[tokio::test]
async fn watsonx_embeddings_fail_closed_on_an_answer_that_does_not_match_the_texts() {
    let adapter = watsonx::adapter(deps());
    let credentials = adapter.credentials_for(&SecretValue::new(KEY)).unwrap();
    for answer in [
        json!({"results": [{"embedding": [0.1]}]}),
        json!({"results": [{"embedding": [0.1]}, {"embedding": []}]}),
        json!({"results": [{"embedding": [0.1]}, {"embedding": ["x"]}]}),
        json!({"input_token_count": 2}),
    ] {
        let server = RecordingServer::start().await.unwrap();
        server.queue(Reply::json(200, &answer));
        let error = embed(
            &adapter,
            watsonx_deployment(&server, "m", &[("space_id", "s1")]),
            &credentials,
            json!({}),
        )
        .await
        .unwrap_err();
        assert_eq!(
            refusal(&error),
            (UpstreamErrorClass::Server, true),
            "{answer}"
        );
    }
}

/// The catalog prices no watsonx embedding model: the call is refused at admission unless the
/// deployment's price override names one (ruling 118).
#[test]
fn watsonx_embeddings_are_refused_at_admission_without_a_price() {
    assert_eq!(
        bound_of(
            &watsonx::adapter(deps()),
            "watsonx",
            "ibm/slate-30m-english-rtrvr",
            with_provider_params(&[("project_id", "p1")])
        )
        .unwrap_err()
        .reason,
        "price_missing"
    );
}

/// Plan P5 Task 34: the KServe protocol leaves the batch size to each model's own configuration,
/// so the Triton adapter declares none and the deployment's `embeddings_max_batch` is the most
/// texts one call carries (D45); each part the gateway splits a request into is one `infer` call
/// whose tensor holds exactly that part's texts.
#[tokio::test]
async fn triton_embeddings_respect_max_batch() {
    let adapter = triton::adapter(deps());
    let credentials = adapter.credentials_for(&SecretValue::new(KEY)).unwrap();
    let server = RecordingServer::start().await.unwrap();
    let params = DeploymentParams {
        embeddings_max_batch: std::num::NonZeroU32::new(2),
        ..DeploymentParams::default()
    };
    let row = deployment_row("triton", &server.base_url(), "bge-small", params.clone());
    let base = base_of(&row);
    let capabilities = adapter.capabilities(&deployment_view(&row, &base));
    assert_eq!(capabilities.max_batch, None);
    let batch = litellm_app::inference::effective_batch(&capabilities, &row.params)
        .map(std::num::NonZeroU32::get);
    assert_eq!(batch, Some(2));

    let texts = ["a", "b", "c", "d", "e"];
    let parts = litellm_app::inference::split_embeddings(texts.len(), 2);
    assert_eq!(parts, vec![0..2, 2..4, 4..5]);
    for part in &parts {
        let width = part.len();
        let data: Vec<f64> = (0..width).map(|i| i as f64).collect();
        server.queue(Reply::json(
            200,
            &json!({"outputs": [
                {"name": "embedding", "datatype": "FP32", "shape": [width, 1], "data": data}
            ]}),
        ));
        let (response, _) = embed(
            &adapter,
            Deployment {
                provider: "triton",
                base: server.base_url(),
                model: "bge-small".to_owned(),
                params: params.clone(),
            },
            &credentials,
            json!({"input": &texts[part.clone()]}),
        )
        .await
        .unwrap();
        assert_eq!(response.data.len(), width);
    }
    let sent = server.requests();
    assert_eq!(sent.len(), parts.len());
    for (request, part) in sent.iter().zip(&parts) {
        let tensor = &request.json()["inputs"][0];
        assert_eq!(tensor["shape"], json!([part.len()]));
        assert_eq!(tensor["data"], json!(&texts[part.clone()]));
    }
}
