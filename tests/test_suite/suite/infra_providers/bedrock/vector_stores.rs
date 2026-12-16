//! The aws crate's search-only vector stores (user rulings 2026-12-04 #24 and #25): Amazon S3
//! Vectors `QueryVectors` over the gateway's query vector, and Bedrock Knowledge Bases `Retrieve`.
//! The upstream is the `Fake` of the parent module (narrow D2 exception): request bodies follow
//! the Python reference at `a713ed6bab`, the replies are written by these tests and are not
//! claimed to be recorded. An organization's endpoint can only be an official host, so those
//! cases stop at a signer that records the scope it is asked for and then refuses.

use litellm_infra_providers_aws::S3VectorsAdapter;
use litellm_ports::provider::{
    PARAM_EMBEDDING_MODEL, ProviderResourceRef, VectorQuery, VectorStoresProvider,
};
use litellm_protocol::vector_stores::SearchRequest;

use super::p5_aws_services::{Rejecting, deps, organization, unsent};
use super::*;

const REGION: (&str, &str) = ("region", "us-east-1");
const BUCKET: (&str, &str) = ("vector_bucket_name", "bucket-1");
const KNOWLEDGE_BASE: &str = "KB12345";

fn search_request(body: Value) -> SearchRequest {
    serde_json::from_value(body).unwrap()
}

async fn query_vectors(
    target: &Target,
    store: &str,
    body: Value,
    credentials: &ResolvedCredentials,
) -> Result<Value, UpstreamError> {
    let adapter = S3VectorsAdapter::new(&deps());
    let view = target.view();
    let span = tracing::Span::none();
    let store = ProviderResourceRef::new(store);
    let request = search_request(body);
    let text = VectorQuery::text_of(&request).unwrap();
    let query = VectorQuery {
        request,
        text,
        vector: vec![0.25, -0.5],
    };
    let (page, _) = adapter
        .search_vector_on(&store, call(query, &view, credentials, &span))
        .await?;
    Ok(serde_json::to_value(&page).unwrap())
}

async fn retrieve(
    target: &Target,
    body: Value,
    credentials: &ResolvedCredentials,
) -> Result<Value, UpstreamError> {
    let view = target.view();
    let span = tracing::Span::none();
    let store = ProviderResourceRef::new(KNOWLEDGE_BASE);
    let (page, _) = target
        .adapter
        .search_on(
            &store,
            call(search_request(body), &view, credentials, &span),
        )
        .await?;
    Ok(serde_json::to_value(&page).unwrap())
}

// ---- S3 Vectors ----

#[tokio::test]
async fn s3_vectors_posts_the_signed_query_vector_and_keeps_only_hits_with_source_text() {
    let fake = Fake::start(vec![json_reply(&json!({"vectors": [
        {"key": "k1", "distance": 0.25, "metadata": {"source_text": "alpha chunk", "chunk_index": 3, "filename": "a.pdf"}},
        {"key": "k2", "distance": 0.1, "metadata": {"note": "no text"}},
        {"key": "k3", "distance": 1.5, "metadata": {"source_text": "far chunk", "chunk_index": "c9"}},
    ]}))])
    .await;
    let target = Target::new(&fake.base, "titan-embed", &[REGION, BUCKET]);
    let page = query_vectors(&target, "idx-1", json!({"query": "alpha"}), &sigv4())
        .await
        .unwrap();
    let sent = fake.only();
    assert_eq!(
        (sent.method.as_str(), sent.path.as_str()),
        ("POST", "/QueryVectors")
    );
    assert_eq!(
        sent.json(),
        json!({
            "vectorBucketName": "bucket-1",
            "indexName": "idx-1",
            "queryVector": {"float32": [0.25, -0.5]},
            "topK": 5,
            "returnDistance": true,
            "returnMetadata": true,
        })
    );
    assert!(
        sent.headers["authorization"].contains("/us-east-1/s3vectors/aws4_request"),
        "{:?}",
        sent.headers
    );
    let data = page["data"].as_array().unwrap();
    assert_eq!(data.len(), 2);
    assert_eq!(
        (
            data[0]["file_id"].clone(),
            data[0]["filename"].clone(),
            data[0]["score"].clone()
        ),
        (json!("s3-vectors-chunk-3"), json!("a.pdf"), json!(0.75))
    );
    assert_eq!(
        data[0]["content"],
        json!([{"type": "text", "text": "alpha chunk"}])
    );
    assert_eq!(
        (
            data[1]["file_id"].clone(),
            data[1]["filename"].clone(),
            data[1]["score"].clone()
        ),
        (
            json!("s3-vectors-chunk-c9"),
            json!("document-c9"),
            json!(0.0)
        )
    );
}

#[tokio::test]
async fn s3_vectors_store_may_name_its_bucket_and_otherwise_needs_the_deployment_bucket() {
    let fake = Fake::start(vec![json_reply(&json!({"vectors": []}))]).await;
    let target = Target::new(&fake.base, "titan-embed", &[REGION]);
    let body = json!({"query": "q", "max_num_results": 7});
    query_vectors(&target, "bucket-2:idx-2", body, &sigv4())
        .await
        .unwrap();
    let sent = fake.only().json();
    assert_eq!(
        (
            sent["vectorBucketName"].clone(),
            sent["indexName"].clone(),
            sent["topK"].clone()
        ),
        (json!("bucket-2"), json!("idx-2"), json!(7))
    );
    for store in ["idx-2", "bucket-2:idx:extra", "bucket/2:idx-2", ":idx-2"] {
        let error = query_vectors(&target, store, json!({"query": "q"}), &sigv4())
            .await
            .unwrap_err();
        assert_eq!(
            unsent(&error),
            (UpstreamErrorClass::Server, false),
            "{store}"
        );
    }
    assert_eq!(fake.requests().len(), 1);
}

#[tokio::test]
async fn s3_vectors_without_a_valid_region_or_with_a_result_count_over_the_cap_is_refused() {
    let fake = Fake::start(vec![json_reply(&json!({"vectors": []}))]).await;
    for pairs in [vec![BUCKET], vec![BUCKET, ("region", "US-EAST-1")]] {
        let target = Target::new(&fake.base, "titan-embed", &pairs);
        let error = query_vectors(&target, "idx-1", json!({"query": "q"}), &sigv4())
            .await
            .unwrap_err();
        assert_eq!(
            unsent(&error),
            (UpstreamErrorClass::Server, false),
            "{pairs:?}"
        );
    }
    let target = Target::new(&fake.base, "titan-embed", &[REGION, BUCKET]);
    for body in [
        json!({"query": "q", "max_num_results": 51}),
        json!({"query": "q", "filters": {"key": "a", "type": "eq", "value": 1}}),
    ] {
        let error = query_vectors(&target, "idx-1", body.clone(), &sigv4())
            .await
            .unwrap_err();
        assert_eq!(
            unsent(&error),
            (UpstreamErrorClass::BadRequest, false),
            "{body}"
        );
    }
    assert!(fake.requests().is_empty());
}

#[tokio::test]
async fn s3_vectors_organization_endpoint_must_be_exactly_the_official_regional_host() {
    for base in [
        "https://evil.example.com",
        "https://s3vectors.us-west-2.api.aws",
        "http://s3vectors.us-east-1.api.aws",
        "https://s3vectors.us-east-1.api.aws:8443",
        "https://s3vectors.us-east-1.api.aws/prefix",
        "https://user@s3vectors.us-east-1.api.aws",
    ] {
        let mut target = Target::new(base, "titan-embed", &[REGION, BUCKET]);
        organization(&mut target);
        let (signer, credentials) = Rejecting::new();
        let error = query_vectors(&target, "idx-1", json!({"query": "q"}), &credentials)
            .await
            .unwrap_err();
        assert_eq!(
            unsent(&error),
            (UpstreamErrorClass::Server, false),
            "{base}"
        );
        assert!(signer.seen().is_empty(), "{base}");
    }
    let mut target = Target::new(
        "https://s3vectors.us-east-1.api.aws",
        "titan-embed",
        &[REGION, BUCKET],
    );
    organization(&mut target);
    let (signer, credentials) = Rejecting::new();
    let error = query_vectors(&target, "idx-1", json!({"query": "q"}), &credentials)
        .await
        .unwrap_err();
    assert_eq!(unsent(&error), (UpstreamErrorClass::Auth, false));
    assert_eq!(
        signer.seen(),
        [(
            "s3vectors".to_owned(),
            "us-east-1".to_owned(),
            "s3vectors.us-east-1.api.aws".to_owned()
        )]
    );
}

#[tokio::test]
async fn s3_vectors_registration_needs_the_region_and_the_embedding_model_and_text_search_is_refused()
 {
    let adapter = S3VectorsAdapter::new(&deps());
    assert!(adapter.searches_by_vector());
    let credentials = ResolvedCredentials::None;
    let span = tracing::Span::none();
    let cases = [
        (
            vec![
                ("vector_store_id", "idx-1"),
                (PARAM_EMBEDDING_MODEL, "embedder"),
                REGION,
            ],
            true,
        ),
        (
            vec![
                ("vector_store_id", "idx-1"),
                (PARAM_EMBEDDING_MODEL, "embedder"),
            ],
            false,
        ),
        (vec![("vector_store_id", "idx-1"), REGION], false),
    ];
    for (pairs, registers) in cases {
        let target = Target::new("https://s3vectors.us-east-1.api.aws", "titan-embed", &pairs);
        let view = target.view();
        let request = serde_json::from_value(json!({"name": "Docs"})).unwrap();
        let created = adapter
            .create_on(call(request, &view, &credentials, &span))
            .await;
        match created {
            Ok(created) => {
                assert!(registers, "{pairs:?}");
                assert_eq!(created.reference.expose(), "idx-1");
            }
            Err(error) => {
                assert!(!registers, "{pairs:?}");
                assert_eq!(unsent(&error), (UpstreamErrorClass::Server, false));
            }
        }
    }
    let target = Target::new(
        "https://s3vectors.us-east-1.api.aws",
        "titan-embed",
        &[REGION],
    );
    let view = target.view();
    let store = ProviderResourceRef::new("idx-1");
    let request = search_request(json!({"query": "q"}));
    let error = adapter
        .search_on(&store, call(request, &view, &credentials, &span))
        .await
        .unwrap_err();
    assert_eq!(unsent(&error), (UpstreamErrorClass::BadRequest, false));
}

// ---- Knowledge Bases ----

#[tokio::test]
async fn knowledge_base_retrieve_posts_the_query_to_its_path_and_maps_the_results() {
    let fake = Fake::start(vec![json_reply(&json!({"retrievalResults": [
        {
            "content": {"text": "chunk one"},
            "score": 0.7,
            "metadata": {"x-amz-bedrock-kb-source-uri": "s3://bucket/docs/a.pdf", "x-amz-bedrock-kb-chunk-id": "c1"},
        },
        {
            "content": {"text": "chunk two"},
            "score": 0.5,
            "metadata": {"x-amz-bedrock-kb-chunk-id": "c2", "x-amz-bedrock-kb-data-source-id": "ds9"},
        },
        {"score": 0.1},
    ]}))])
    .await;
    let target = Target::new(&fake.base, "kb", &[REGION]);
    let body = json!({"query": "how do refunds work", "max_num_results": 3});
    let page = retrieve(&target, body, &sigv4()).await.unwrap();
    let sent = fake.only();
    assert_eq!(
        (sent.method.as_str(), sent.path.as_str()),
        ("POST", "/knowledgebases/KB12345/retrieve")
    );
    assert_eq!(
        sent.json(),
        json!({
            "retrievalQuery": {"text": "how do refunds work"},
            "retrievalConfiguration": {"vectorSearchConfiguration": {"numberOfResults": 3}},
        })
    );
    assert!(
        sent.headers["authorization"].contains("/us-east-1/bedrock/aws4_request"),
        "{:?}",
        sent.headers
    );
    let data = page["data"].as_array().unwrap();
    assert_eq!(data.len(), 2);
    assert_eq!(
        (
            data[0]["file_id"].clone(),
            data[0]["filename"].clone(),
            data[0]["score"].clone()
        ),
        (json!("s3://bucket/docs/a.pdf"), json!("a.pdf"), json!(0.7))
    );
    assert_eq!(
        data[0]["content"],
        json!([{"type": "text", "text": "chunk one"}])
    );
    assert_eq!(
        data[0]["attributes"],
        json!({"x-amz-bedrock-kb-source-uri": "s3://bucket/docs/a.pdf", "x-amz-bedrock-kb-chunk-id": "c1"})
    );
    assert_eq!(
        (data[1]["file_id"].clone(), data[1]["filename"].clone()),
        (json!("bedrock-kb-c2"), json!("bedrock-kb-document-ds9"))
    );
}

#[tokio::test]
async fn knowledge_base_of_an_organization_is_signed_for_the_agent_runtime_host_of_its_region() {
    let mut target = Target::new(
        "https://bedrock-runtime.us-east-1.amazonaws.com",
        "kb",
        &[REGION],
    );
    organization(&mut target);
    let (signer, credentials) = Rejecting::new();
    let error = retrieve(&target, json!({"query": "q"}), &credentials)
        .await
        .unwrap_err();
    assert_eq!(unsent(&error), (UpstreamErrorClass::Auth, false));
    assert_eq!(
        signer.seen(),
        [(
            "bedrock".to_owned(),
            "us-east-1".to_owned(),
            "bedrock-agent-runtime.us-east-1.amazonaws.com".to_owned()
        )]
    );
}

/// A Bedrock-form filter nesting `andAll` `depth` times.
fn nested(depth: usize) -> Value {
    (0..depth).fold(
        json!({"equals": {"key": "k", "value": 1}}),
        |inner, _| json!({"andAll": [inner, {"equals": {"key": "k", "value": 2}}]}),
    )
}

#[tokio::test]
async fn knowledge_base_filters_become_bedrock_retrieval_filters_as_the_reference_maps_them() {
    let fake = Fake::start(vec![json_reply(&json!({"retrievalResults": []}))]).await;
    let target = Target::new(&fake.base, "kb", &[REGION]);
    let bedrock_form = json!({"orAll": [
        {"startsWith": {"key": "path", "value": "docs/"}},
        {"listContains": {"key": "tags", "value": "faq"}},
    ]});
    let cases = [
        (
            json!({"key": "year", "value": 2020, "operator": "gte"}),
            json!({"greaterThanOrEquals": {"key": "year", "value": 2020}}),
        ),
        (
            json!({"and": [
                {"key": "team", "value": "a", "operator": "eq"},
                {"key": "tag", "value": ["x"], "operator": "nin"},
            ]}),
            json!({"andAll": [
                {"equals": {"key": "team", "value": "a"}},
                {"notIn": {"key": "tag", "value": ["x"]}},
            ]}),
        ),
        (
            json!({"or": [{"key": "team", "value": "a", "operator": "ne"}]}),
            json!({"notEquals": {"key": "team", "value": "a"}}),
        ),
        (
            json!({"key": "title", "value": "refund", "operator": "stringContains"}),
            json!({"stringContains": {"key": "title", "value": "refund"}}),
        ),
        (bedrock_form.clone(), bedrock_form),
        (nested(5), nested(5)),
    ];
    for (index, (filters, expected)) in cases.into_iter().enumerate() {
        let body = json!({"query": "q", "filters": filters.clone()});
        retrieve(&target, body, &sigv4()).await.unwrap();
        let sent = fake.requests();
        assert_eq!(
            sent[index].json()["retrievalConfiguration"]["vectorSearchConfiguration"]["filter"],
            expected,
            "{filters}"
        );
    }
}

#[tokio::test]
async fn knowledge_base_unknown_operators_malformed_filters_and_unpriced_options_are_refused() {
    let fake = Fake::start(vec![json_reply(&json!({"retrievalResults": []}))]).await;
    let target = Target::new(&fake.base, "kb", &[REGION]);
    let equals = json!({"key": "k", "value": 1, "operator": "eq"});
    for filters in [
        json!({"key": "k", "value": 1, "operator": "regex"}),
        json!({"and": [{"key": "k", "value": 1, "operator": "like"}, equals.clone()]}),
        json!({"and": []}),
        json!({"and": [equals.clone()], "or": [equals.clone()]}),
        json!({"key": "k", "operator": "eq"}),
        json!({"andAll": [{"equals": {"key": "k", "value": 1}}]}),
        json!({"equals": {"key": "k"}}),
        json!({"equals": {"key": "k", "value": 1, "extra": 2}}),
        json!({"equals": {"key": 1, "value": 1}}),
        json!({"bogus": {"key": "k", "value": 1}}),
        json!({"equals": {"key": "k", "value": 1}, "notEquals": {"key": "k", "value": 2}}),
        nested(6),
        json!("year"),
    ] {
        let body = json!({"query": "q", "filters": filters.clone()});
        let error = retrieve(&target, body, &sigv4()).await.unwrap_err();
        assert_eq!(
            unsent(&error),
            (UpstreamErrorClass::BadRequest, false),
            "{filters}"
        );
    }
    for body in [
        json!({"query": "q", "ranking_options": {"ranker": "auto"}}),
        json!({"query": "q", "rewrite_query": true}),
        json!({"query": "q", "retrievalConfiguration": {}}),
        json!({"query": "q", "userContext": {}}),
        json!({"query": "q", "max_num_results": 51}),
        json!({"query": "  "}),
    ] {
        let error = retrieve(&target, body.clone(), &sigv4()).await.unwrap_err();
        assert_eq!(
            unsent(&error),
            (UpstreamErrorClass::BadRequest, false),
            "{body}"
        );
    }
    assert!(fake.requests().is_empty());
}

#[test]
fn an_s3_vectors_store_is_never_bounded_as_a_model_call() {
    let target = Target::new("http://127.0.0.1:1", "titan-embed", &[REGION, BUCKET]);
    let request: chat::Request = serde_json::from_value(json!({
        "model": "titan-embed", "messages": [{"role": "user", "content": "q"}]
    }))
    .unwrap();
    let frozen = FrozenRequest {
        priced_at: jiff::Timestamp::UNIX_EPOCH,
        body: FrozenBody::Chat(request),
        raw: Bytes::new(),
        input_tokens: Some(1),
        n: 1,
        has_images: false,
        image_count: 0,
        tool_schema_bytes: 0,
        streaming: false,
    };
    let refusal = S3VectorsAdapter::new(&deps())
        .bound(&target.view(), &frozen, &price())
        .unwrap_err();
    assert_eq!(
        refusal,
        litellm_domain::cost::bound::Unboundable {
            unit: "vector_store",
            reason: "not_a_model_call"
        }
    );
}

/// The two search-only stores against AWS (plan P9 live table, RAG vector backends): one signed
/// `Retrieve` on a real Knowledge Base and one signed `QueryVectors` on a real S3 Vectors index,
/// at the official regional hosts, under static keys. Without the variables a case is skipped and
/// recorded in `skipped.tsv`; each is a debt in `docs/parity/live_debts.toml` until it runs.
mod live {
    use std::collections::BTreeMap;
    use std::time::Duration;

    use litellm_domain::router::Timeouts;
    use litellm_test_suite::live;

    use super::*;

    const KEYS: [&str; 3] = [
        "LITELLM_TEST_AWS_REGION",
        "LITELLM_TEST_AWS_ACCESS_KEY_ID",
        "LITELLM_TEST_AWS_SECRET_ACCESS_KEY",
    ];

    /// A real service answers within a minute; the suite's bounds are for local peers.
    fn live_timeouts() -> Timeouts {
        Timeouts {
            connect: Duration::from_secs(10),
            ttft: Duration::from_secs(60),
            idle: Duration::from_secs(60),
            total_non_stream: Duration::from_secs(90),
        }
    }

    fn signed(env: &BTreeMap<String, String>) -> ResolvedCredentials {
        let auth = AwsAuth::new(AwsAuthConfig {
            region: env[KEYS[0]].clone(),
            static_keys: Some((
                env[KEYS[1]].clone(),
                SecretValue::new(env[KEYS[2]].clone()),
                None,
            )),
            role_arn: None,
            external_id: None,
        })
        .unwrap();
        litellm_infra_providers_aws::BedrockAdapter::sigv4_credentials(Arc::new(auth))
    }

    #[tokio::test]
    async fn knowledge_base_retrieve_answers_from_a_real_knowledge_base() {
        let case = litellm_test_suite::test_id!();
        let store_var = "LITELLM_TEST_RAG_BEDROCK_KNOWLEDGE_BASE_ID";
        let Some(env) = live::require(&case, &[KEYS[0], KEYS[1], KEYS[2], store_var]).unwrap()
        else {
            return;
        };
        let region = env[KEYS[0]].as_str();
        let target = Target::new(
            &format!("https://bedrock-agent-runtime.{region}.amazonaws.com"),
            "kb",
            &[("region", region)],
        );
        let credentials = signed(&env);
        let view = target.view();
        let span = tracing::Span::none();
        let mut retrieve = call(
            search_request(json!({"query": "what does this knowledge base hold"})),
            &view,
            &credentials,
            &span,
        );
        retrieve.timeouts = live_timeouts();
        let (page, _) = target
            .adapter
            .search_on(&ProviderResourceRef::new(&env[store_var]), retrieve)
            .await
            .unwrap();
        let page = serde_json::to_value(&page).unwrap();
        assert!(page["data"].is_array(), "{page}");
    }

    /// The index's dimension sizes the query vector; the gateway computes it from the embedding
    /// model in production, here a constant vector of that size reaches the real index.
    #[tokio::test]
    async fn s3_vectors_query_answers_from_a_real_index() {
        let case = litellm_test_suite::test_id!();
        let vars = [
            "LITELLM_TEST_RAG_S3_VECTORS_BUCKET",
            "LITELLM_TEST_RAG_S3_VECTORS_INDEX",
            "LITELLM_TEST_RAG_S3_VECTORS_DIMENSION",
            "LITELLM_TEST_RAG_S3_VECTORS_EMBEDDING_MODEL",
        ];
        let Some(env) = live::require(
            &case,
            &[
                KEYS[0], KEYS[1], KEYS[2], vars[0], vars[1], vars[2], vars[3],
            ],
        )
        .unwrap() else {
            return;
        };
        let region = env[KEYS[0]].as_str();
        let target = Target::new(
            &format!("https://s3vectors.{region}.api.aws"),
            &env[vars[3]],
            &[
                ("region", region),
                ("vector_bucket_name", env[vars[0]].as_str()),
            ],
        );
        let dimension: usize = env[vars[2]].parse().unwrap();
        let request = search_request(json!({"query": "what does this index hold"}));
        let text = VectorQuery::text_of(&request).unwrap();
        let credentials = signed(&env);
        let view = target.view();
        let span = tracing::Span::none();
        let mut query = call(
            VectorQuery {
                request,
                text,
                vector: vec![0.01; dimension],
            },
            &view,
            &credentials,
            &span,
        );
        query.timeouts = live_timeouts();
        let (page, _) = S3VectorsAdapter::new(&deps())
            .search_vector_on(&ProviderResourceRef::new(&env[vars[1]]), query)
            .await
            .unwrap();
        let page = serde_json::to_value(&page).unwrap();
        assert!(page["data"].is_array(), "{page}");
    }
}
