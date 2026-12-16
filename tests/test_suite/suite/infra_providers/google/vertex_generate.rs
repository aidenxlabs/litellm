//! Native `generateContent` on Vertex AI ([协调方按推荐裁定 2026-12-07：ruling 189]): the client's
//! Gemini request goes as it is to the Google publisher path under the deployment's project and
//! location with the access token, as the Python reference
//! `litellm/llms/vertex_ai/google_genai/transformation.py` sends it (git a713ed6bab, not recorded
//! against the vendor); the stream and the bound share the Gemini API's code, with thinking outside
//! the cap on Vertex AI. The upstream is the local `Upstream` of the parent module.

use litellm_ports::provider::GeminiGenerateProvider;
use litellm_protocol::generate_content::{self, Invocation};
use litellm_test_suite::live;

use super::*;

fn invocation(extra: Value, stream: bool) -> Invocation {
    let mut body = json!({
        "model": "the-clients-group", "stream": stream,
        "contents": [{"role": "user", "parts": [{"text": "hi"}]}]
    });
    body.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    serde_json::from_value(body).unwrap()
}

async fn generate(
    target: &Target,
    credentials: &ResolvedCredentials,
    request: Invocation,
) -> Result<Outcome<generate_content::Response, generate_content::Chunk>, UpstreamError> {
    let adapter = VertexAdapter::new(deps());
    let (view, span) = (target.view(), tracing::Span::none());
    GeminiGenerateProvider::generate(&adapter, call(request, &view, credentials, &span)).await
}

#[tokio::test]
async fn vertex_generate_content_posts_the_request_to_the_publisher_path_with_the_token() {
    let upstream = Upstream::start(Reply::json(200, &gemini_answer())).await;
    let target = Target::vertex(&upstream.base(), GEMINI_MODEL, &[]);
    let (response, usage) = complete(
        generate(
            &target,
            &bearer(),
            invocation(json!({"generationConfig": {"maxOutputTokens": 64}}), false),
        )
        .await,
    );
    assert_eq!(response.response_id.as_deref(), Some("abc123"));
    assert_eq!(
        (
            usage.input_uncached,
            usage.output_text,
            usage.output_reasoning
        ),
        (6, 5, 7)
    );
    let seen = upstream.only_request();
    assert_eq!(
        seen.path,
        format!(
            "/v1/projects/proj-1/locations/us-central1/publishers/google/models/{GEMINI_MODEL}:generateContent"
        )
    );
    assert_eq!(seen.query, None);
    assert_eq!(
        seen.headers
            .get("authorization")
            .and_then(|v| v.to_str().ok()),
        Some(format!("Bearer {TOKEN}").as_str())
    );
    assert_eq!(
        seen.body,
        json!({
            "contents": [{"role": "user", "parts": [{"text": "hi"}]}],
            "generationConfig": {"maxOutputTokens": 64}
        })
    );
    let ports = VertexAdapter::new(deps()).ports();
    assert!(ports.families.gemini_generate.is_some());
    let caps = VertexAdapter::new(deps()).capabilities(&target.view());
    assert!(caps.native.contains(Protocol::GenerateContent));
}

#[tokio::test]
async fn vertex_stream_generate_content_reads_the_sse_chunks_and_ends_with_usage() {
    let frames = sse(&[
        text_chunk("Hel", None, false),
        text_chunk("lo", Some("STOP"), true),
    ]);
    let upstream = Upstream::start(Reply::sse(&frames)).await;
    let target = Target::vertex(&upstream.base(), GEMINI_MODEL, &[]);
    let items = items(generate(&target, &bearer(), invocation(json!({}), true)).await).await;
    let mut events = 0;
    let mut usage = None;
    for item in items {
        match item.unwrap() {
            StreamItem::Event(_) => events += 1,
            StreamItem::Usage(last) => usage = Some(last),
        }
    }
    assert_eq!(events, 2);
    let usage = usage.unwrap();
    assert_eq!((usage.input_uncached, usage.output_text), (11, 3));
    let seen = upstream.only_request();
    assert_eq!(
        seen.path,
        format!(
            "/v1/projects/proj-1/locations/us-central1/publishers/google/models/{GEMINI_MODEL}:streamGenerateContent"
        )
    );
    assert_eq!(seen.query.as_deref(), Some("alt=sse"));
}

#[tokio::test]
async fn vertex_generate_content_refuses_a_key_a_foreign_host_and_a_claude_model_before_sending() {
    let upstream = Upstream::start(Reply::json(200, &gemini_answer())).await;
    let cases = [
        (
            "an api key",
            Target::vertex(&upstream.base(), GEMINI_MODEL, &[]),
            api_key(),
            UpstreamErrorClass::Auth,
        ),
        (
            "a host that is not Google's",
            Target::vertex("https://aiplatform.example.com", GEMINI_MODEL, &[]),
            bearer(),
            UpstreamErrorClass::Server,
        ),
        (
            "a Claude model",
            Target::vertex(&upstream.base(), CLAUDE_MODEL, &[]),
            bearer(),
            UpstreamErrorClass::BadRequest,
        ),
    ];
    for (case, target, credentials, class) in cases {
        let Err(error) = generate(&target, &credentials, invocation(json!({}), false)).await else {
            panic!("{case} was sent");
        };
        assert_eq!((error.class, error.sent), (class, false), "{case}");
    }
    assert_eq!(upstream.requests(), 0);
}

fn frozen_generate(extra: Value) -> FrozenRequest {
    FrozenRequest {
        priced_at: jiff::Timestamp::UNIX_EPOCH,
        body: FrozenBody::GenerateContent(invocation(extra, false)),
        raw: bytes::Bytes::new(),
        input_tokens: None,
        n: 1,
        has_images: false,
        image_count: 0,
        tool_schema_bytes: 0,
        streaming: false,
    }
}

/// A `generateContent` call to an image generation model is unboundable: its image tokens are
/// outside `maxOutputTokens` (Gemini API thinking page, read 2026-12-11).
#[test]
fn vertex_generate_content_to_an_image_generation_model_is_unboundable() {
    let image_model = Target::vertex("http://127.0.0.1:1", "gemini-2.5-flash-image", &[]);
    let error = VertexAdapter::new(deps())
        .bound(
            &image_model.view(),
            &frozen_generate(json!({"generationConfig": {"maxOutputTokens": 64}})),
            &price(),
        )
        .unwrap_err();
    assert_eq!(
        (error.unit, error.reason),
        ("output_image", "output_cap_not_enforced")
    );
}

/// Vertex AI counts thinking in `maxOutputTokens` and cuts there (V5, the Vertex thinking page read
/// 2026-12-11), so a reasoning model's `generateContent` call is bounded by its cap, as for chat.
/// An unpriced model is refused as such first (ruling 118).
#[test]
fn vertex_generate_content_bound_counts_thinking_in_the_cap() {
    let adapter = VertexAdapter::new(deps());
    let target = Target::vertex("http://127.0.0.1:1", GEMINI_MODEL, &[]);
    let bound = adapter.bound(
        &target.view(),
        &frozen_generate(json!({"generationConfig": {"maxOutputTokens": 64}})),
        &price(),
    );
    assert!(bound.is_ok(), "{bound:?}");
    let unpriced = Target::vertex("http://127.0.0.1:1", "gemini-no-such-model", &[]);
    assert_eq!(
        adapter
            .bound(&unpriced.view(), &frozen_generate(json!({})), &price())
            .unwrap_err()
            .reason,
        "price_missing"
    );
}

/// Live: Vertex AI answers a native `generateContent` of a Google model under the service account's
/// token. Skipped without the service account, project, location and model.
#[tokio::test]
async fn vertex_generate_content_live_answers_with_usage_metadata() {
    let case = litellm_test_suite::test_id!();
    let Some(vars) = live::require(
        &case,
        &[
            "LITELLM_TEST_GCP_SA_JSON_PATH",
            "LITELLM_TEST_VERTEX_PROJECT",
            "LITELLM_TEST_VERTEX_LOCATION",
            "LITELLM_TEST_VERTEX_GEMINI_MODEL",
        ],
    )
    .unwrap() else {
        return;
    };
    let json = std::fs::read_to_string(&vars["LITELLM_TEST_GCP_SA_JSON_PATH"]).unwrap();
    let adapter = VertexAdapter::new(deps());
    let creds = adapter
        .service_account_credentials(&SecretValue::new(json))
        .await
        .unwrap();
    let location = vars["LITELLM_TEST_VERTEX_LOCATION"].clone();
    let base = if location == "global" {
        "https://aiplatform.googleapis.com".to_owned()
    } else {
        format!("https://{location}-aiplatform.googleapis.com")
    };
    let target = Target::vertex(
        &base,
        &vars["LITELLM_TEST_VERTEX_GEMINI_MODEL"],
        &[
            ("project", vars["LITELLM_TEST_VERTEX_PROJECT"].as_str()),
            ("location", location.as_str()),
        ],
    );
    let (view, span) = (target.view(), tracing::Span::none());
    let request = invocation(json!({"generationConfig": {"maxOutputTokens": 16}}), false);
    let (response, usage) = complete(
        GeminiGenerateProvider::generate(&adapter, call(request, &view, &creds, &span)).await,
    );
    assert!(response.candidates.is_some(), "{case}: no candidates");
    assert!(usage.input_uncached > 0, "{case}: no usage metadata");
}
