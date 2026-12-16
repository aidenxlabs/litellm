//! Bedrock embeddings [协调方按推荐裁定 2026-12-07：ruling 202]: the `InvokeModel` bodies of the
//! Titan, Cohere, Nova and Marengo families, what each answer settles, what is refused before
//! anything is sent, and the admission bound. The upstream is the `Fake` of the parent module;
//! request and reply shapes follow the reference `litellm/llms/bedrock/embed/` (git a713ed6bab),
//! nothing here is recorded (live case `e2e::provider_families_live::bedrock_embeddings`).

use std::collections::BTreeSet;
use std::str::FromStr;

use litellm_domain::cost::bound::{PRICE_MISSING, Unboundable, UpperBound};
use litellm_domain::usage::ServiceUnit;
use litellm_infra_providers_aws::family_protocols;
use litellm_ports::provider::EmbeddingsProvider;
use litellm_protocol::embeddings;
use rust_decimal::Decimal;

use super::*;

const TITAN_V2: &str = "amazon.titan-embed-text-v2:0";
const TITAN_V2_PATH: &str = "/model/amazon.titan-embed-text-v2%3A0/invoke";
const TITAN_G1: &str = "amazon.titan-embed-text-v1";
const TITAN_IMAGE: &str = "amazon.titan-embed-image-v1";
const COHERE: &str = "us.cohere.embed-v4:0";
const NOVA_EMBED: &str = "amazon.nova-2-multimodal-embeddings-v1:0";
const MARENGO_3: &str = "us.twelvelabs.marengo-embed-3-0-v1:0";
const MARENGO_2: &str = "twelvelabs.marengo-embed-2-7-v1:0";
const REGION: [(&str, &str); 1] = [("region", "us-east-1")];

fn request(body: Value) -> embeddings::Request {
    let mut body = body;
    body["model"] = json!("client");
    serde_json::from_value(body).unwrap()
}

async fn embed(
    target: &Target,
    body: Value,
) -> Result<(embeddings::Response, Usage), UpstreamError> {
    let view = target.view();
    let span = tracing::Span::none();
    let credentials = sigv4();
    target
        .adapter
        .embed(call(request(body), &view, &credentials, &span))
        .await
}

fn floats(response: &embeddings::Response) -> Vec<Vec<f64>> {
    response
        .data
        .iter()
        .map(|item| match &item.embedding {
            embeddings::Vector::Floats(vector) => vector.clone(),
            embeddings::Vector::Base64(_) => panic!("floats were expected"),
        })
        .collect()
}

fn bodies(fake: &Fake) -> Vec<Value> {
    fake.requests().iter().map(Recorded::json).collect()
}

fn dec(text: &str) -> Decimal {
    Decimal::from_str(text).unwrap()
}

#[tokio::test]
async fn titan_v2_embeds_each_text_in_its_own_signed_invoke_and_bills_the_reported_tokens() {
    let fake = Fake::start(vec![
        json_reply(&json!({"embedding": [0.1, 0.2], "inputTextTokenCount": 3})),
        json_reply(&json!({"embeddingsByType": {"float": [0.3, 0.4]}, "inputTextTokenCount": 4})),
    ])
    .await;
    let target = Target::new(&fake.base, TITAN_V2, &REGION);
    let (response, usage) = embed(
        &target,
        json!({"input": ["a", "b"], "dimensions": 256, "normalize": true, "user": "u",
            "encoding_format": "float"}),
    )
    .await
    .unwrap();
    assert_eq!(floats(&response), [vec![0.1, 0.2], vec![0.3, 0.4]]);
    let sent = fake.requests();
    assert_eq!(sent.len(), 2, "one invoke per text");
    for recorded in &sent {
        assert_eq!(
            (recorded.method.as_str(), recorded.path.as_str()),
            ("POST", TITAN_V2_PATH)
        );
        assert!(
            recorded.headers["authorization"].contains("/us-east-1/bedrock/aws4_request"),
            "{}",
            recorded.headers["authorization"]
        );
    }
    assert_eq!(
        bodies(&fake),
        [
            json!({"inputText": "a", "dimensions": 256, "normalize": true}),
            json!({"inputText": "b", "dimensions": 256, "normalize": true}),
        ],
        "user and encoding_format stay with the gateway"
    );
    assert_eq!(usage.usage_source, UsageSource::Upstream);
    assert_eq!((usage.input_uncached, usage.requests), (7, 1));
    assert_eq!(response.usage.prompt_tokens, Some(7));
}

#[tokio::test]
async fn titan_g1_and_multimodal_send_their_documented_text_bodies() {
    let reply = || json_reply(&json!({"embedding": [0.5], "inputTextTokenCount": 1}));
    let fake = Fake::start(vec![reply()]).await;
    embed(
        &Target::new(&fake.base, TITAN_G1, &REGION),
        json!({"input": "a"}),
    )
    .await
    .unwrap();
    assert_eq!(bodies(&fake), [json!({"inputText": "a"})]);
    let fake = Fake::start(vec![reply()]).await;
    embed(
        &Target::new(&fake.base, TITAN_IMAGE, &REGION),
        json!({"input": "a", "dimensions": 384}),
    )
    .await
    .unwrap();
    assert_eq!(
        bodies(&fake),
        [json!({"inputText": "a", "embeddingConfig": {"outputEmbeddingLength": 384}})]
    );
}

#[tokio::test]
async fn cohere_embeds_every_text_in_one_call_and_settles_on_the_estimate() {
    let fake = Fake::start(vec![json_reply(
        &json!({"id": "e", "response_type": "embeddings_by_type",
        "embeddings": {"float": [[0.1, 0.2], [0.3, 0.4]]}, "texts": ["a", "b"]}),
    )])
    .await;
    let target = Target::new(&fake.base, COHERE, &REGION);
    let (response, usage) = embed(
        &target,
        json!({"input": ["a", "b"], "dimensions": 1024, "truncate": "END"}),
    )
    .await
    .unwrap();
    assert_eq!(floats(&response), [vec![0.1, 0.2], vec![0.3, 0.4]]);
    let sent = fake.only();
    assert_eq!(sent.path, "/model/us.cohere.embed-v4%3A0/invoke");
    assert_eq!(
        sent.json(),
        json!({"texts": ["a", "b"], "input_type": "search_document", "truncate": "END",
            "output_dimension": 1024})
    );
    assert_eq!(usage.usage_source, UsageSource::Estimated);
    assert_eq!(response.usage.prompt_tokens, None);

    let fake = Fake::start(vec![json_reply(&json!({"embeddings": [[0.5]]}))]).await;
    let target = Target::new(&fake.base, COHERE, &REGION);
    embed(&target, json!({"input": "q", "input_type": "search_query"}))
        .await
        .unwrap();
    assert_eq!(
        fake.only().json(),
        json!({"texts": ["q"], "input_type": "search_query"})
    );
}

#[tokio::test]
async fn nova_sends_one_single_embedding_call_per_text_with_its_defaults() {
    let reply = json_reply(&json!({"embeddings": [{"embeddingType": "TEXT", "embedding": [0.1]}]}));
    let fake = Fake::start(vec![reply.clone()]).await;
    let target = Target::new(&fake.base, NOVA_EMBED, &REGION);
    let (response, usage) = embed(&target, json!({"input": "a"})).await.unwrap();
    assert_eq!(floats(&response), [vec![0.1]]);
    assert_eq!(usage.usage_source, UsageSource::Estimated);
    assert_eq!(
        fake.only().json(),
        json!({"schemaVersion": "nova-multimodal-embed-v1", "taskType": "SINGLE_EMBEDDING",
            "singleEmbeddingParams": {"embeddingPurpose": "GENERIC_INDEX",
                "embeddingDimension": 3072,
                "text": {"value": "a", "truncationMode": "END"}}})
    );
    let fake = Fake::start(vec![reply]).await;
    let target = Target::new(&fake.base, NOVA_EMBED, &REGION);
    embed(
        &target,
        json!({"input": "a", "dimensions": 256, "embeddingPurpose": "TEXT_RETRIEVAL"}),
    )
    .await
    .unwrap();
    let params = &fake.only().json()["singleEmbeddingParams"];
    assert_eq!(params["embeddingPurpose"], "TEXT_RETRIEVAL");
    assert_eq!(params["embeddingDimension"], 256);
}

#[tokio::test]
async fn marengo_sends_text_queries_and_bills_one_query_per_text() {
    let fake = Fake::start(vec![json_reply(&json!({"data": [{"embedding": [0.1]}]}))]).await;
    let target = Target::new(&fake.base, MARENGO_3, &REGION);
    let (response, usage) = embed(&target, json!({"input": ["a", "b"]})).await.unwrap();
    assert_eq!(floats(&response), [vec![0.1], vec![0.1]]);
    assert_eq!(
        bodies(&fake),
        [
            json!({"inputType": "text", "text": {"inputText": "a"}}),
            json!({"inputType": "text", "text": {"inputText": "b"}}),
        ]
    );
    assert_eq!(usage.usage_source, UsageSource::Estimated);
    assert_eq!(
        usage
            .service
            .get(&ServiceUnit::SearchQueries { tier: None })
            .map(|quantity| quantity.value()),
        Some(dec("2"))
    );

    let fake = Fake::start(vec![json_reply(&json!({"embedding": [0.2]}))]).await;
    let target = Target::new(&fake.base, MARENGO_2, &REGION);
    embed(&target, json!({"input": "a"})).await.unwrap();
    assert_eq!(
        fake.only().json(),
        json!({"inputType": "text", "inputText": "a", "textTruncate": "end"})
    );
}

#[tokio::test]
async fn media_token_and_foreign_inputs_are_refused_before_anything_is_sent() {
    let fake = Fake::start(vec![json_reply(&json!({}))]).await;
    let titan = Target::new(&fake.base, TITAN_V2, &REGION);
    let g1 = Target::new(&fake.base, TITAN_G1, &REGION);
    let cohere = Target::new(&fake.base, COHERE, &REGION);
    let nova = Target::new(&fake.base, NOVA_EMBED, &REGION);
    let chat_model = Target::new(&fake.base, NOVA, &REGION);
    let async_route = Target::new(&fake.base, &format!("async_invoke/{NOVA_EMBED}"), &REGION);
    let too_many: Vec<String> = (0..97).map(|index| format!("t{index}")).collect();
    let cases = [
        (
            &titan,
            json!({"input": "data:image/png;base64,iVBORw0KGgo="}),
        ),
        (&nova, json!({"input": "s3://bucket/video.mp4"})),
        (&titan, json!({"input": [1, 2, 3]})),
        (&titan, json!({"input": []})),
        (&titan, json!({"input": "a", "input_type": "search_query"})),
        (&titan, json!({"input": "a", "normalize": "yes"})),
        (&g1, json!({"input": "a", "dimensions": 256})),
        (&cohere, json!({"input": "a", "input_type": "image"})),
        (&cohere, json!({"input": "a", "truncate": "MIDDLE"})),
        (&cohere, json!({"input": too_many})),
        (
            &nova,
            json!({"input": "a", "embeddingPurpose": "lower case"}),
        ),
        (&chat_model, json!({"input": "a"})),
        (&async_route, json!({"input": "a"})),
    ];
    for (index, (target, body)) in cases.into_iter().enumerate() {
        let error = embed(target, body.clone()).await.unwrap_err();
        assert_eq!(
            (error.class, error.sent),
            (UpstreamErrorClass::BadRequest, false),
            "{index}: {body}"
        );
    }
    assert!(fake.requests().is_empty());
}

#[tokio::test]
async fn embeddings_leave_out_what_the_deployment_lets_them_drop() {
    let fake = Fake::start(vec![json_reply(
        &json!({"embedding": [0.5], "inputTextTokenCount": 1}),
    )])
    .await;
    let target = Target::with_policy(&fake.base, TITAN_G1, &REGION, UnsupportedPolicy::Drop);
    embed(
        &target,
        json!({"input": "a", "dimensions": 256, "normalize": true}),
    )
    .await
    .unwrap();
    assert_eq!(fake.only().json(), json!({"inputText": "a"}));
}

#[tokio::test]
async fn answers_that_do_not_hold_one_vector_per_text_are_malformed() {
    let cases = [
        (TITAN_V2, json!({"embedding": [0.1]}), json!({"input": "a"})),
        (
            TITAN_V2,
            json!({"inputTextTokenCount": 1}),
            json!({"input": "a"}),
        ),
        (
            NOVA_EMBED,
            json!({"embeddings": [{"embedding": [0.1]}, {"embedding": [0.2]}]}),
            json!({"input": "a"}),
        ),
        (
            COHERE,
            json!({"embeddings": [[0.1]]}),
            json!({"input": ["a", "b"]}),
        ),
        (
            COHERE,
            json!({"embeddings": {"int8": [[1], [2]]}}),
            json!({"input": ["a", "b"]}),
        ),
        (MARENGO_3, json!({"data": []}), json!({"input": "a"})),
    ];
    for (model, answer, body) in cases {
        let fake = Fake::start(vec![json_reply(&answer)]).await;
        let target = Target::new(&fake.base, model, &REGION);
        let error = embed(&target, body).await.unwrap_err();
        assert_eq!(
            (error.class, error.sent),
            (UpstreamErrorClass::Server, true),
            "{model}: {answer}"
        );
    }
}

fn bound_of(model: &str, body: Value) -> Result<UpperBound, Unboundable> {
    Target::new("http://127.0.0.1:1", model, &REGION)
        .bound(FrozenBody::Embeddings(request(body)), None)
}

#[test]
fn embeddings_are_bounded_by_the_window_of_every_text_or_by_their_queries() {
    let tokens = bound_of(TITAN_V2, json!({"input": ["a", "b"]})).unwrap();
    assert_eq!(tokens.amount.amount(), dec("0.00032768"), "2 x 8192 x 2e-8");
    let queries = bound_of(
        "twelvelabs.marengo-embed-3-0-v1:0",
        json!({"input": ["a", "b"]}),
    )
    .unwrap();
    assert_eq!(queries.amount.amount(), dec("0.00014"), "2 x 0.00007");
}

#[test]
fn embeddings_of_an_unpriced_or_foreign_model_are_refused_at_admission() {
    let unpriced = bound_of("cohere.embed-unpriced-v9", json!({"input": "a"})).unwrap_err();
    assert_eq!(unpriced.reason, PRICE_MISSING);
    let foreign = bound_of(NOVA, json!({"input": "a"})).unwrap_err();
    assert_eq!(foreign.reason, "protocol_not_served");
}

#[test]
fn embedding_models_serve_embeddings_with_their_vendor_keys_and_cohere_batches_of_96() {
    for model in [
        TITAN_V2,
        TITAN_G1,
        TITAN_IMAGE,
        COHERE,
        NOVA_EMBED,
        MARENGO_3,
        MARENGO_2,
    ] {
        assert!(
            family_protocols(model).contains(Protocol::Embeddings),
            "{model}"
        );
    }
    assert!(!family_protocols(NOVA).contains(Protocol::Embeddings));
    let accepted = |model: &str| {
        let target = Target::new("http://127.0.0.1:1", model, &REGION);
        target
            .adapter
            .accepted_extra(Protocol::Embeddings, &target.view())
    };
    assert_eq!(accepted(TITAN_V2), BTreeSet::from(["normalize".to_owned()]));
    assert_eq!(
        accepted(COHERE),
        BTreeSet::from(["input_type".to_owned(), "truncate".to_owned()])
    );
    assert_eq!(
        accepted(NOVA_EMBED),
        BTreeSet::from(["embeddingPurpose".to_owned()])
    );
    assert!(accepted(MARENGO_3).is_empty());
    let capabilities = |model: &str| {
        let target = Target::new("http://127.0.0.1:1", model, &REGION);
        target.adapter.capabilities(&target.view())
    };
    assert_eq!(capabilities(COHERE).max_batch, Some(96));
    assert_eq!(capabilities(TITAN_V2).max_batch, None);
    assert_eq!(
        capabilities(TITAN_V2)
            .usage_source
            .get(&Protocol::Embeddings),
        Some(&UsageSource::Upstream)
    );
    assert_eq!(
        capabilities(COHERE).usage_source.get(&Protocol::Embeddings),
        Some(&UsageSource::Estimated)
    );
    assert!(adapter().ports().embeddings.is_some());
}
