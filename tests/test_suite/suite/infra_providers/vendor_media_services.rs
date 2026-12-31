//! The image, rerank and speech services of DashScope, MiniMax, Tencent TokenHub and OpenRouter
//! (references `litellm/llms/dashscope`, `litellm/llms/minimax/text_to_speech`,
//! `litellm/llms/tencent/image_generation` and `litellm/llms/openrouter/image_generation`, read
//! 2026-12-04), and the OpenAI-shaped image and audio services of CometAPI, ModelScope, Eden AI,
//! LiteLLM Proxy and hosted vLLM (references `litellm/llms/{cometapi,modelscope,edenai,
//! litellm_proxy,hosted_vllm}`, read 2026-12-05). The vendor answers are shaped from the
//! references' parsing code, not recorded; those of BytePlus from its image page
//! (https://ai.byteplus.com/ark/region:ap-southeast-1/docs/image-generation-api, read 2026-12-31).

use bytes::Bytes;
use futures_util::StreamExt;
use litellm_domain::cost::apply::{PricingContext, apply};
use litellm_domain::cost::bound::{PRICE_MISSING, Unboundable, exceeds};
use litellm_domain::money::Quantity;
use litellm_domain::router::UpstreamErrorClass;
use litellm_domain::usage::{ServiceUnit, Usage};
use litellm_infra_providers_core::services::MAX_BUFFERED_EDIT_BYTES;
use litellm_ports::media::{MediaBody, image_unit};
use litellm_ports::provider::{
    AudioProvider, CostBoundProvider, FrozenBody, ImagesProvider, Outcome, PriceLookup, ProviderId,
    RerankProvider, Upload, UploadPart, UpstreamError,
};
use litellm_protocol::{audio, images, rerank};
use litellm_test_suite::recording_server::Reply;
use rust_decimal::Decimal;
use serde_json::{Value, json};

use super::image_edit_natives::staged;
use super::p5_services::frozen;
use super::wire::{RealCatalog, SECRET, ServiceRig, call, price};

/// The BytePlus image model priced by the pixels it renders.
const ARK_IMAGE: &str = "dola-seedream-5-5-261028";

impl ServiceRig {
    async fn generate(&self, extra: Value) -> Result<(images::Response, Usage), UpstreamError> {
        let span = tracing::Span::none();
        let view = self.target.view();
        let mut body = json!({"model": "client", "prompt": "a cat"});
        body.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let request: images::GenerateRequest = serde_json::from_value(body).unwrap();
        match self
            .adapter
            .generate(call(request, &view, &self.creds, &span))
            .await?
        {
            Outcome::Complete(response, usage) => Ok((response, usage)),
            Outcome::Stream(_) => panic!("a response, not a stream"),
        }
    }

    async fn speak(&self, extra: Value) -> Result<(Vec<u8>, Usage), UpstreamError> {
        let span = tracing::Span::none();
        let view = self.target.view();
        let mut body = json!({"model": "client", "input": "hello", "voice": "alloy"});
        body.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let request: audio::SpeechRequest = serde_json::from_value(body).unwrap();
        match self
            .adapter
            .speech(call(request, &view, &self.creds, &span))
            .await?
        {
            Outcome::Complete(bytes, usage) => Ok((bytes.to_vec(), usage)),
            Outcome::Stream(_) => panic!("a response, not a stream"),
        }
    }

    async fn rerank(&self, extra: Value) -> Result<(rerank::Response, Usage), UpstreamError> {
        let span = tracing::Span::none();
        let view = self.target.view();
        let mut body = json!({"model": "client", "query": "q", "documents": ["a", {"text": "b"}]});
        body.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let request: rerank::Request = serde_json::from_value(body).unwrap();
        self.adapter
            .rerank(call(request, &view, &self.creds, &span))
            .await
    }
}

fn counted(usage: &Usage) -> Decimal {
    usage
        .service
        .iter()
        .filter(|(unit, _)| matches!(unit, ServiceUnit::ImageCount { .. }))
        .map(|(_, quantity)| quantity.value())
        .sum()
}

fn refused(error: &UpstreamError) -> (UpstreamErrorClass, bool) {
    (error.class, error.sent)
}

#[tokio::test]
async fn dashscope_image_is_generated_at_the_host_root_and_returns_the_urls_and_the_size() {
    let rig = ServiceRig::new("dashscope", "/compatible-mode/v1", "qwen-image-2.0").await;
    rig.server.queue(Reply::json(
        200,
        &json!({
            "output": {"choices": [{"message": {"content": [{"image": "https://oss.example/a.png"}]}}]},
            "usage": {"output_width": 1024, "output_height": 768, "output_image_count": 1}
        }),
    ));
    let (response, usage) = rig
        .generate(json!({"n": 1, "size": "1024x768"}))
        .await
        .unwrap();
    assert_eq!(
        response.data[0].url.as_deref(),
        Some("https://oss.example/a.png")
    );
    assert_eq!(response.extra["size"], "1024x768");
    assert_eq!(counted(&usage), Decimal::from(1));
    let sent = &rig.server.requests()[0];
    assert_eq!(
        (sent.method.as_str(), sent.path.as_str()),
        (
            "POST",
            "/api/v1/services/aigc/multimodal-generation/generation"
        )
    );
    assert_eq!(
        sent.header("authorization"),
        Some(format!("Bearer {SECRET}").as_str())
    );
    assert_eq!(
        sent.json(),
        json!({
            "model": "qwen-image-2.0",
            "input": {"messages": [{"role": "user", "content": [{"text": "a cat"}]}]},
            "parameters": {"size": "1024*768", "n": 1}
        })
    );
}

#[tokio::test]
async fn dashscope_image_refuses_a_field_its_wire_cannot_carry_and_an_error_body() {
    let rig = ServiceRig::new("dashscope", "/compatible-mode/v1", "qwen-image-2.0").await;
    for extra in [
        json!({"quality": "hd"}),
        json!({"response_format": "b64_json"}),
        json!({"size": "big"}),
        json!({"size": "0x10"}),
        json!({"style": "vivid"}),
        json!({"negative_prompt": "x"}),
    ] {
        let error = rig.generate(extra.clone()).await.unwrap_err();
        assert_eq!(
            refused(&error),
            (UpstreamErrorClass::BadRequest, false),
            "{extra}"
        );
    }
    assert!(rig.server.requests().is_empty());
    rig.server.queue(Reply::json(
        200,
        &json!({"code": "InvalidParameter", "message": "Size not supported"}),
    ));
    let error = rig.generate(json!({})).await.unwrap_err();
    assert_eq!(refused(&error), (UpstreamErrorClass::BadRequest, true));
}

#[tokio::test]
async fn dashscope_rerank_posts_at_the_compatible_api_route_and_bills_the_total_tokens() {
    let rig = ServiceRig::new("dashscope", "/compatible-mode/v1", "qwen3-rerank").await;
    rig.server.queue(Reply::json(
        200,
        &json!({
            "id": "r-1",
            "results": [{"index": 1, "relevance_score": 0.9, "document": {"text": "b"}},
                {"index": 0, "relevance_score": 0.1}],
            "usage": {"total_tokens": 23}
        }),
    ));
    let (response, usage) = rig
        .rerank(json!({"top_n": 2, "return_documents": true}))
        .await
        .unwrap();
    assert_eq!(response.id.as_deref(), Some("r-1"));
    assert_eq!(response.results[0].document, Some(json!({"text": "b"})));
    assert_eq!(usage.input_uncached, 23);
    let sent = &rig.server.requests()[0];
    assert_eq!(
        (sent.method.as_str(), sent.path.as_str()),
        ("POST", "/compatible-api/v1/reranks")
    );
    assert_eq!(
        sent.json(),
        json!({
            "model": "qwen3-rerank", "query": "q", "documents": ["a", "b"], "top_n": 2,
            "return_documents": true
        })
    );
}

#[tokio::test]
async fn dashscope_rerank_refuses_an_unsupported_field_and_an_error_body() {
    let rig = ServiceRig::new("dashscope", "/compatible-mode/v1", "qwen3-rerank").await;
    for extra in [
        json!({"rank_fields": ["t"]}),
        json!({"instruction": "x"}),
        json!({"documents": [7]}),
    ] {
        let error = rig.rerank(extra.clone()).await.unwrap_err();
        assert_eq!(
            refused(&error),
            (UpstreamErrorClass::BadRequest, false),
            "{extra}"
        );
    }
    assert!(rig.server.requests().is_empty());
    rig.server.queue(Reply::json(
        200,
        &json!({"code": "InvalidApiKey", "message": "bad"}),
    ));
    let error = rig.rerank(json!({})).await.unwrap_err();
    assert_eq!(refused(&error), (UpstreamErrorClass::BadRequest, true));
}

/// The DashScope brands ([协调方按推荐裁定 2026-12-07：ruling 189]): the DashScope image and rerank
/// natives on the root of the brand deployment's host.
const DASHSCOPE_BRANDS: [&str; 2] = ["qwen_ai_platform", "qwencloud"];

#[tokio::test]
async fn the_dashscope_brands_generate_images_and_rerank_at_their_host_root_like_dashscope() {
    for id in DASHSCOPE_BRANDS {
        let rig = ServiceRig::new(id, "/compatible-mode/v1", "qwen-image-2.0").await;
        rig.server.queue(Reply::json(
            200,
            &json!({"output": {"choices": [{"message": {"content": [{"image": "https://oss.example/a.png"}]}}]}}),
        ));
        let (response, usage) = rig.generate(json!({"n": 1})).await.unwrap();
        assert_eq!(
            response.data[0].url.as_deref(),
            Some("https://oss.example/a.png"),
            "{id}"
        );
        assert_eq!(counted(&usage), Decimal::from(1), "{id}");
        let sent = &rig.server.requests()[0];
        assert_eq!(
            (sent.method.as_str(), sent.path.as_str()),
            (
                "POST",
                "/api/v1/services/aigc/multimodal-generation/generation"
            ),
            "{id}"
        );
        assert_eq!(
            sent.header("authorization"),
            Some(format!("Bearer {SECRET}").as_str()),
            "{id}"
        );
        let rig = ServiceRig::new(id, "/compatible-mode/v1", "qwen3-rerank").await;
        rig.server.queue(Reply::json(
            200,
            &json!({"results": [{"index": 0, "relevance_score": 0.5}], "usage": {"total_tokens": 9}}),
        ));
        let (_, usage) = rig.rerank(json!({})).await.unwrap();
        assert_eq!(usage.input_uncached, 9, "{id}");
        let sent = &rig.server.requests()[0];
        assert_eq!(
            (sent.method.as_str(), sent.path.as_str()),
            ("POST", "/compatible-api/v1/reranks"),
            "{id}"
        );
    }
}

#[tokio::test]
async fn the_dashscope_brands_refuse_an_unpriced_image_or_rerank_at_admission() {
    for id in DASHSCOPE_BRANDS {
        let rig = ServiceRig::new(id, "/compatible-mode/v1", "qwen-image-2.0").await;
        let request: images::GenerateRequest =
            serde_json::from_value(json!({"model": "group", "prompt": "a cat"})).unwrap();
        let image = rig.adapter.bound(
            &rig.target.view(),
            &frozen(FrozenBody::Media(MediaBody::ImageGeneration(request))),
            &price(),
        );
        let rig = ServiceRig::new(id, "/compatible-mode/v1", "qwen3-rerank").await;
        let request: rerank::Request =
            serde_json::from_value(json!({"model": "group", "query": "q", "documents": ["a"]}))
                .unwrap();
        let ranked = rig.adapter.bound(
            &rig.target.view(),
            &frozen(FrozenBody::Media(MediaBody::Rerank(request))),
            &price(),
        );
        // Ruling 118 pins the reason: the unit named is the first unpriced one, which depends on
        // whether the brand's catalog row exists without a price or is missing.
        assert_eq!(
            image.map_err(|refusal| refusal.reason),
            Err(PRICE_MISSING),
            "{id}"
        );
        assert_eq!(
            ranked.err(),
            Some(Unboundable {
                unit: "cost",
                reason: PRICE_MISSING,
            }),
            "{id}"
        );
    }
}

#[tokio::test]
async fn minimax_speech_posts_voice_and_audio_settings_and_decodes_the_hex_audio() {
    let rig = ServiceRig::new("minimax", "/v1", "speech-02-hd").await;
    rig.server.queue(Reply::json(
        200,
        &json!({"data": {"audio": "49443341"}, "base_resp": {"status_code": 0, "status_msg": "success"}}),
    ));
    let (audio, _) = rig
        .speak(json!({"response_format": "wav", "speed": 3.0, "vol": 2, "sample_rate": 24000}))
        .await
        .unwrap();
    assert_eq!(audio, b"ID3A");
    let sent = &rig.server.requests()[0];
    assert_eq!(
        (sent.method.as_str(), sent.path.as_str()),
        ("POST", "/v1/t2a_v2")
    );
    assert_eq!(
        sent.json(),
        json!({
            "model": "speech-02-hd", "text": "hello", "stream": false, "output_format": "hex",
            "voice_setting": {"voice_id": "male-qn-qingse", "speed": 2.0, "vol": 2, "pitch": 0},
            "audio_setting": {"sample_rate": 24000, "bitrate": 128_000, "format": "wav", "channel": 1}
        })
    );
}

#[tokio::test]
async fn minimax_speech_refuses_what_its_wire_cannot_carry_and_a_failed_or_unreadable_answer() {
    let rig = ServiceRig::new("minimax", "/v1", "speech-02-hd").await;
    for extra in [
        json!({"response_format": "opus"}),
        json!({"instructions": "calm"}),
        json!({"stream_format": "sse"}),
        json!({"output_format": "url"}),
        json!({"vol": "loud"}),
        json!({"voice": 3}),
    ] {
        let error = rig.speak(extra.clone()).await.unwrap_err();
        assert_eq!(
            refused(&error),
            (UpstreamErrorClass::BadRequest, false),
            "{extra}"
        );
    }
    assert!(rig.server.requests().is_empty());
    for (answer, class) in [
        (
            json!({"base_resp": {"status_code": 1004, "status_msg": "auth"}}),
            UpstreamErrorClass::BadRequest,
        ),
        (json!({"status": 2}), UpstreamErrorClass::BadRequest),
        (json!({"data": {"audio": "zz"}}), UpstreamErrorClass::Server),
        (
            json!({"data": {"audio": "abc"}}),
            UpstreamErrorClass::Server,
        ),
        (json!({"data": {}}), UpstreamErrorClass::Server),
    ] {
        rig.server.queue(Reply::json(200, &answer));
        let error = rig.speak(json!({})).await.unwrap_err();
        assert_eq!(refused(&error), (class, true), "{answer}");
    }
}

#[tokio::test]
async fn tencent_image_posts_one_image_request_and_bills_the_image_output_tokens() {
    let rig = ServiceRig::new("tencent", "/v1", "seedream-image-v5.0-lite").await;
    rig.server.queue(Reply::json(
        200,
        &json!({
            "created": 1_700_000_000,
            "data": [{"url": "https://cdn.example/i.png", "size": "2048x2048", "output_format": "png"}],
            "tokenhub_usage": {"total_tokens": 16384}
        }),
    ));
    let (response, usage) = rig
        .generate(json!({"n": 1, "size": "2048x2048", "background": "auto", "user": "u"}))
        .await
        .unwrap();
    assert_eq!(
        response.data[0].url.as_deref(),
        Some("https://cdn.example/i.png")
    );
    assert_eq!(usage.image_out, 16384);
    let sent = &rig.server.requests()[0];
    assert_eq!(
        (sent.method.as_str(), sent.path.as_str()),
        ("POST", "/v1/wand/si-image/generation")
    );
    assert_eq!(
        sent.json(),
        json!({
            "model": "seedream-image-v5.0-lite", "prompt": "a cat", "size": "2048x2048", "user": "u"
        })
    );
}

#[tokio::test]
async fn tencent_image_without_a_token_count_is_billed_per_image_and_refuses_more_than_one() {
    let rig = ServiceRig::new("tencent", "/v1", "seedream-image-v5.0-lite").await;
    for extra in [
        json!({"n": 2}),
        json!({"quality": "hd"}),
        json!({"stream": true}),
        json!({"seed": 1}),
    ] {
        let error = rig.generate(extra.clone()).await.unwrap_err();
        assert_eq!(
            refused(&error),
            (UpstreamErrorClass::BadRequest, false),
            "{extra}"
        );
    }
    assert!(rig.server.requests().is_empty());
    rig.server.queue(Reply::json(
        200,
        &json!({"created": 1, "data": [{"b64_json": "aGk="}]}),
    ));
    let (_, usage) = rig.generate(json!({})).await.unwrap();
    assert_eq!(usage.image_out, 0);
    assert_eq!(counted(&usage), Decimal::from(1));
}

#[tokio::test]
async fn openrouter_image_is_a_chat_call_that_maps_size_and_quality_and_reads_the_images() {
    let rig = ServiceRig::new("openrouter", "/api/v1", "google/gemini-2.5-flash-image").await;
    rig.server.queue(Reply::json(
        200,
        &json!({
            "choices": [{"message": {"content": "here", "images": [
                {"type": "image_url", "image_url": {"url": "data:image/png;base64,aGk="}, "index": 0},
                {"type": "image_url", "image_url": {"url": "https://cdn.example/b.png"}, "index": 1}
            ]}}],
            "usage": {"prompt_tokens": 6, "total_tokens": 1305,
                "completion_tokens_details": {"image_tokens": 1290}, "cost": 0.0387}
        }),
    ));
    let (response, usage) = rig
        .generate(json!({"size": "1792x1024", "quality": "hd", "n": 2}))
        .await
        .unwrap();
    assert_eq!(response.data[0].b64_json.as_deref(), Some("aGk="));
    assert_eq!(response.data[0].url, None);
    assert_eq!(
        response.data[1].url.as_deref(),
        Some("https://cdn.example/b.png")
    );
    assert_eq!((usage.input_uncached, usage.image_out), (6, 1290));
    let sent = &rig.server.requests()[0];
    assert_eq!(
        (sent.method.as_str(), sent.path.as_str()),
        ("POST", "/api/v1/chat/completions")
    );
    assert_eq!(
        sent.json(),
        json!({
            "model": "google/gemini-2.5-flash-image",
            "messages": [{"role": "user", "content": "a cat"}],
            "image_config": {"aspect_ratio": "16:9", "image_size": "4K"},
            "n": 2
        })
    );
}

#[tokio::test]
async fn openrouter_image_without_image_tokens_is_billed_per_image_and_refuses_what_it_cannot_carry()
 {
    let rig = ServiceRig::new("openrouter", "/api/v1", "google/gemini-2.5-flash-image").await;
    for extra in [
        json!({"response_format": "b64_json"}),
        json!({"user": "u"}),
        json!({"stream": true}),
        json!({"seed": 1}),
    ] {
        let error = rig.generate(extra.clone()).await.unwrap_err();
        assert_eq!(
            refused(&error),
            (UpstreamErrorClass::BadRequest, false),
            "{extra}"
        );
    }
    assert!(rig.server.requests().is_empty());
    rig.server.queue(Reply::json(
        200,
        &json!({
            "choices": [{"message": {"images": [{"image_url": {"url": "https://cdn.example/b.png"}}]}}],
            "usage": {"prompt_tokens": 6, "total_tokens": 6}
        }),
    ));
    let (_, usage) = rig.generate(json!({})).await.unwrap();
    assert_eq!((usage.input_uncached, usage.image_out), (0, 0));
    assert_eq!(counted(&usage), Decimal::from(1));
    rig.server.queue(Reply::json(
        200,
        &json!({"choices": [{"message": {"content": "no image"}}]}),
    ));
    let error = rig.generate(json!({})).await.unwrap_err();
    assert_eq!(refused(&error), (UpstreamErrorClass::Server, true));
}

const PNG_BYTES: &[u8] = b"\x89PNG\r\n\x1a\nfake-but-sniffable";

fn part(field: &str, bytes: Vec<u8>) -> UploadPart {
    UploadPart {
        field: field.to_owned(),
        filename: Some("a.png".to_owned()),
        content_type: Some("application/octet-stream".to_owned()),
        body: futures_util::stream::once(std::future::ready(Ok(Bytes::from(bytes)))).boxed(),
    }
}

impl ServiceRig {
    async fn edit(
        &self,
        files: Vec<UploadPart>,
        extra: Value,
    ) -> Result<(images::Response, Usage), UpstreamError> {
        let span = tracing::Span::none();
        let view = self.target.view();
        let mut body = json!({"model": "client", "prompt": "make it blue"});
        body.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let fields: images::EditRequest = serde_json::from_value(body).unwrap();
        match self
            .adapter
            .edit(call(Upload { fields, files }, &view, &self.creds, &span))
            .await?
        {
            Outcome::Complete(response, usage) => Ok((response, usage)),
            Outcome::Stream(_) => panic!("a response, not a stream"),
        }
    }
}

fn data_url_of(bytes: &[u8]) -> String {
    use base64::Engine;
    format!(
        "data:image/png;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(bytes)
    )
}

#[tokio::test]
async fn dashscope_edit_sends_the_images_as_data_urls_before_the_prompt_at_the_host_root() {
    let rig = ServiceRig::new("dashscope", "/compatible-mode/v1", "qwen-image-edit").await;
    rig.server.queue(Reply::json(
        200,
        &json!({
            "output": {"choices": [{"message": {"content": [{"image": "https://oss.example/e.png"}]}}]},
            "usage": {"output_width": 512, "output_height": 512}
        }),
    ));
    let (response, usage) = rig
        .edit(
            vec![
                part("image", PNG_BYTES.to_vec()),
                part("image[]", PNG_BYTES.to_vec()),
            ],
            json!({"size": "512x512", "seed": "7", "prompt_extend": "false"}),
        )
        .await
        .unwrap();
    assert_eq!(
        response.data[0].url.as_deref(),
        Some("https://oss.example/e.png")
    );
    assert_eq!(counted(&usage), Decimal::from(1));
    let sent = &rig.server.requests()[0];
    assert_eq!(
        sent.path,
        "/api/v1/services/aigc/multimodal-generation/generation"
    );
    assert_eq!(
        sent.json(),
        json!({
            "model": "qwen-image-edit",
            "input": {"messages": [{"role": "user", "content": [
                {"image": data_url_of(PNG_BYTES)},
                {"image": data_url_of(PNG_BYTES)},
                {"text": "make it blue"}
            ]}]},
            "parameters": {"size": "512*512", "seed": 7, "prompt_extend": false}
        })
    );
}

#[tokio::test]
async fn dashscope_edit_refuses_what_its_wire_cannot_carry_before_sending() {
    let rig = ServiceRig::new("dashscope", "/compatible-mode/v1", "qwen-image-edit").await;
    let png = || part("image", PNG_BYTES.to_vec());
    let attempts: Vec<(Vec<UploadPart>, Value)> = vec![
        (vec![png(), png(), png(), png()], json!({})),
        (vec![png(), part("mask", PNG_BYTES.to_vec())], json!({})),
        (vec![part("image", b"not an image".to_vec())], json!({})),
        (vec![png()], json!({"quality": "high"})),
        (vec![png()], json!({"seed": "x"})),
        (vec![png()], json!({"style": "oil"})),
    ];
    for (files, extra) in attempts {
        let error = rig.edit(files, extra.clone()).await.unwrap_err();
        assert_eq!(
            refused(&error),
            (UpstreamErrorClass::BadRequest, false),
            "{extra}"
        );
    }
    assert!(rig.server.requests().is_empty());
}

#[tokio::test]
async fn an_edit_over_the_buffer_cap_is_refused_and_nothing_is_sent() {
    let rig = ServiceRig::new("dashscope", "/compatible-mode/v1", "qwen-image-edit").await;
    let mut huge = PNG_BYTES.to_vec();
    huge.resize(MAX_BUFFERED_EDIT_BYTES + 1, 0);
    let error = rig
        .edit(vec![part("image", huge)], json!({}))
        .await
        .unwrap_err();
    assert_eq!(refused(&error), (UpstreamErrorClass::BadRequest, false));
    assert!(rig.server.requests().is_empty());
}

#[tokio::test]
async fn tencent_edit_posts_the_images_beside_the_generation_body() {
    let rig = ServiceRig::new("tencent", "/v1", "seedream-image-v5.0-lite").await;
    rig.server.queue(Reply::json(
        200,
        &json!({"created": 5, "data": [{"url": "https://cdn.example/e.png"}],
            "tokenhub_usage": {"total_tokens": 30}}),
    ));
    let (response, usage) = rig
        .edit(
            vec![part("image", PNG_BYTES.to_vec())],
            json!({"size": "1024x1024", "background": "auto"}),
        )
        .await
        .unwrap();
    assert_eq!(response.data.len(), 1);
    assert_eq!(usage.image_out, 30);
    let sent = &rig.server.requests()[0];
    assert_eq!(sent.path, "/v1/wand/si-image/generation");
    assert_eq!(
        sent.json(),
        json!({
            "model": "seedream-image-v5.0-lite", "prompt": "make it blue",
            "images": [data_url_of(PNG_BYTES)], "size": "1024x1024"
        })
    );
    let error = rig
        .edit(vec![part("image", PNG_BYTES.to_vec())], json!({"n": 2}))
        .await
        .unwrap_err();
    assert_eq!(refused(&error), (UpstreamErrorClass::BadRequest, false));
}

async fn byteplus_images() -> ServiceRig {
    ServiceRig::new("byteplus", "/api/v3", ARK_IMAGE).await
}

fn one_image() -> Reply {
    Reply::json(
        200,
        &json!({"created": 1, "data": [{"url": "https://cdn.example/i.png"}]}),
    )
}

#[tokio::test]
async fn byteplus_images_are_billed_by_the_pixels_they_render() {
    let rig = byteplus_images().await;
    rig.server.queue(one_image());
    let billed = [
        (Some("1K"), "1.5K"),
        (Some("1.5K"), "1.5K"),
        (Some("1024x1024"), "1.5K"),
        (Some("1x2601123"), "1.5K"),
        (None, "2K"),
        (Some("auto"), "2K"),
        (Some("2K"), "2K"),
        (Some("1x2601124"), "2K"),
        (Some("2048x2048"), "2K"),
        (Some("1x4624220"), "2K"),
        (Some("2880x2880"), "2880x2880"),
        (Some("1x4624221"), "1x4624221"),
        (Some("4K"), "4K"),
        (Some("2k"), "2k"),
        (Some("1024*1024"), "1024*1024"),
        (Some("0x0"), "0x0"),
        (Some("99999999999x99999999999"), "99999999999x99999999999"),
    ];
    for (size, label) in billed {
        let extra = size.map_or(json!({}), |size| json!({ "size": size }));
        let one = Some(Quantity::from_u64(1));
        let unit = image_unit(Some(label), None);
        let (_, usage) = rig.generate(extra.clone()).await.unwrap();
        assert_eq!(usage.service.get(&unit).copied(), one, "{size:?}");
        assert_eq!(usage.service.len(), 1, "{size:?}");
        let png = vec![part("image", PNG_BYTES.to_vec())];
        let (_, usage) = rig.edit(png, extra).await.unwrap();
        assert_eq!(usage.service.get(&unit).copied(), one, "edit {size:?}");
        assert_eq!(counted(&usage), Decimal::from(1), "edit {size:?}");
    }
}

#[tokio::test]
async fn byteplus_images_send_only_documented_fields() {
    let rig = byteplus_images().await;
    rig.server.queue(one_image());
    let documented = json!({
        "size": "2K", "response_format": "url", "output_format": "png", "background": "auto",
        "safety_identifier": "end-user", "watermark": false
    });
    rig.generate(documented.clone()).await.unwrap();
    rig.generate(json!({"size": "auto", "n": 1})).await.unwrap();
    let requests = rig.server.requests();
    let [full, bare] = requests.as_slice() else {
        panic!("two requests, not {}", requests.len());
    };
    assert_eq!(
        (full.method.as_str(), full.path.as_str()),
        ("POST", "/api/v3/images/generations")
    );
    let bearer = format!("Bearer {SECRET}");
    assert_eq!(full.header("authorization"), Some(bearer.as_str()));
    let mut expected = documented;
    expected.as_object_mut().unwrap().extend([
        ("model".to_owned(), json!(ARK_IMAGE)),
        ("prompt".to_owned(), json!("a cat")),
    ]);
    assert_eq!(full.json(), expected);
    assert_eq!(bare.json(), json!({"model": ARK_IMAGE, "prompt": "a cat"}));
    for extra in [
        json!({"n": 2}),
        json!({"stream": true}),
        json!({"user": "u"}),
        json!({"quality": "hd"}),
        json!({"style": "vivid"}),
        json!({"moderation": "low"}),
        json!({"output_compression": 50}),
        json!({"partial_images": 1}),
        json!({"watermark": "no"}),
        json!({"seed": 1}),
    ] {
        let error = rig.generate(extra.clone()).await.unwrap_err();
        assert_eq!(
            refused(&error),
            (UpstreamErrorClass::BadRequest, false),
            "{extra}"
        );
    }
    assert_eq!(rig.server.requests().len(), 2);
}

#[tokio::test]
async fn byteplus_image_edits_send_data_urls() {
    let rig = byteplus_images().await;
    rig.server.queue(one_image());
    let second = [PNG_BYTES, b"-second"].concat();
    let files = vec![
        part("image", PNG_BYTES.to_vec()),
        part("image", second.clone()),
    ];
    let (_, usage) = rig
        .edit(files, json!({"size": "1K", "watermark": "false"}))
        .await
        .unwrap();
    assert_eq!(
        usage.service.get(&ServiceUnit::ImageInCount),
        Some(&Quantity::from_u64(2))
    );
    let sent = &rig.server.requests()[0];
    assert_eq!(
        (sent.method.as_str(), sent.path.as_str()),
        ("POST", "/api/v3/images/generations")
    );
    assert_eq!(
        sent.json(),
        json!({
            "model": ARK_IMAGE, "prompt": "make it blue", "size": "1K", "watermark": false,
            "image": [data_url_of(PNG_BYTES), data_url_of(&second)]
        })
    );
    let pngs = |count: usize| -> Vec<UploadPart> {
        (0..count)
            .map(|_| part("image", PNG_BYTES.to_vec()))
            .collect()
    };
    rig.edit(pngs(14), json!({})).await.unwrap();
    let masked = vec![
        part("image", PNG_BYTES.to_vec()),
        part("mask", PNG_BYTES.to_vec()),
    ];
    let attempts = [
        (masked, json!({})),
        (pngs(15), json!({})),
        (pngs(1), json!({"n": 2})),
        (pngs(1), json!({"input_fidelity": "high"})),
        (pngs(1), json!({"quality": "high"})),
        (pngs(1), json!({"watermark": "no"})),
    ];
    for (files, extra) in attempts {
        let count = files.len();
        let error = rig.edit(files, extra.clone()).await.unwrap_err();
        assert_eq!(
            refused(&error),
            (UpstreamErrorClass::BadRequest, false),
            "{count} files {extra}"
        );
    }
    assert_eq!(rig.server.requests().len(), 2);
}

#[tokio::test]
async fn a_byteplus_answer_bills_only_the_images_it_holds() {
    let rig = byteplus_images().await;
    let failed = json!({"code": "OutputImageSensitiveContentDetected", "message": "blocked"});
    let tokens = json!({"generated_images": 1, "output_tokens": 16384, "total_tokens": 16384});
    rig.server.queue(Reply::json(
        200,
        &json!({
            "model": "upstream-name", "created": 7,
            "data": [
                {"error": failed},
                {"b64_json": "aGk=", "size": "2048x2048", "output_format": "png"}
            ],
            "usage": tokens
        }),
    ));
    let (response, usage) = rig.generate(json!({})).await.unwrap();
    assert_eq!(counted(&usage), Decimal::from(1));
    assert_eq!((usage.image_out, usage.input_uncached), (0, 0));
    assert_eq!(
        serde_json::to_value(&response).unwrap(),
        json!({
            "created": 7, "data": [{"b64_json": "aGk="}], "size": "2048x2048",
            "output_format": "png"
        })
    );
    for answer in [
        json!({"created": 7, "data": [], "error": failed, "usage": tokens}),
        json!({"created": 7, "error": failed}),
        json!({"created": 7, "data": [{"error": failed}], "usage": tokens}),
    ] {
        rig.server.queue(Reply::json(200, &answer));
        let error = rig.generate(json!({})).await.unwrap_err();
        assert_eq!(
            refused(&error),
            (UpstreamErrorClass::Server, true),
            "{answer}"
        );
    }
}

/// What `usage` comes to at the catalog's price of a BytePlus model.
fn byteplus_cost(model: &str, usage: &Usage) -> Decimal {
    let provider = ProviderId("byteplus".to_owned());
    let entry = RealCatalog.model(&price(), &provider, model).unwrap();
    let ctx = PricingContext {
        at: jiff::Timestamp::UNIX_EPOCH,
        explicit_cache: false,
        price_version: price(),
    };
    let lowered = &entry.lowered;
    let cost = apply(&lowered.prices, &lowered.adjustments, usage, &ctx).unwrap();
    assert!(cost.is_complete(), "{model} {:?}", cost.price_missing);
    cost.total.amount()
}

/// The reservation holds the dearest rate of the model whatever the size (design of 2026-12-30,
/// §4.4), so no tier settles above it.
#[tokio::test]
async fn a_byteplus_image_never_settles_above_its_reservation() {
    let rig = byteplus_images().await;
    rig.server.queue(one_image());
    for (size, settled) in [
        (None, "0.035"),
        (Some("auto"), "0.035"),
        (Some("1024x1024"), "0.020"),
        (Some("2K"), "0.035"),
        (Some("2880x2880"), "0.079"),
        (Some("1024*1024"), "0.079"),
    ] {
        let extra = size.map_or(json!({}), |size| json!({ "size": size }));
        let mut body = json!({"model": "group", "prompt": "a cat"});
        body.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let request: images::GenerateRequest = serde_json::from_value(body).unwrap();
        let bound = rig
            .adapter
            .bound(
                &rig.target.view(),
                &frozen(FrozenBody::Media(MediaBody::ImageGeneration(request))),
                &price(),
            )
            .unwrap();
        assert_eq!(bound.amount.amount(), Decimal::new(79, 3), "{size:?}");
        let (_, usage) = rig.generate(extra).await.unwrap();
        assert_eq!(exceeds(&bound, &usage), [], "{size:?}");
        assert_eq!(
            byteplus_cost(ARK_IMAGE, &usage),
            settled.parse::<Decimal>().unwrap(),
            "{size:?}"
        );
    }
}

/// An edit bills each image it is given beside the one it draws. A model that takes them for free
/// says so in the catalog: without a rate the edit is refused as unpriced.
#[tokio::test]
async fn a_byteplus_edit_bills_its_input_images_within_its_reservation() {
    for (model, size, settled, reserved) in [
        (ARK_IMAGE, None, "0.051", "0.095"),
        (ARK_IMAGE, Some("1K"), "0.036", "0.095"),
        (ARK_IMAGE, Some("2880x2880"), "0.095", "0.095"),
        ("dola-seedream-5-0-pro-260628", None, "0.096", "0.096"),
        ("dola-seedream-5-0-pro-260628", Some("1K"), "0.051", "0.096"),
        ("dola-seedream-5-0-flash-260915", None, "0.018", "0.018"),
        ("seedream-5-0-lite-260128", None, "0.035", "0.035"),
        ("seedream-4-5-251128", None, "0.04", "0.04"),
        ("seedream-4-0-250828", None, "0.03", "0.03"),
        ("seededit-3-0-i2i-250628", None, "0.03", "0.03"),
    ] {
        let rig = ServiceRig::new("byteplus", "/api/v3", model).await;
        rig.server.queue(one_image());
        let extra = size.map_or(json!({}), |size| json!({ "size": size }));
        let mut body = staged(extra.clone());
        let FrozenBody::Media(MediaBody::ImageEdit(upload)) = &mut body else {
            panic!("an edit");
        };
        upload.files.extend_from_within(..);
        assert_eq!(upload.files.len(), 2);
        let bound = rig
            .adapter
            .bound(&rig.target.view(), &frozen(body), &price())
            .unwrap();
        assert_eq!(
            bound.amount.amount(),
            reserved.parse::<Decimal>().unwrap(),
            "{model} {size:?}"
        );
        let files = vec![
            part("image", PNG_BYTES.to_vec()),
            part("image", PNG_BYTES.to_vec()),
        ];
        let (_, usage) = rig.edit(files, extra).await.unwrap();
        assert_eq!(
            usage.service.get(&ServiceUnit::ImageInCount),
            Some(&Quantity::from_u64(2)),
            "{model} {size:?}"
        );
        assert_eq!(exceeds(&bound, &usage), [], "{model} {size:?}");
        assert_eq!(
            byteplus_cost(model, &usage),
            settled.parse::<Decimal>().unwrap(),
            "{model} {size:?}"
        );
    }
}

#[tokio::test]
async fn openrouter_edit_is_a_chat_call_with_image_url_parts_and_image_modalities() {
    let rig = ServiceRig::new("openrouter", "/api/v1", "google/gemini-2.5-flash-image").await;
    rig.server.queue(Reply::json(
        200,
        &json!({"choices": [{"message": {"images": [{"image_url": {"url": "data:image/png;base64,QUJD"}}]}}],
            "usage": {"prompt_tokens": 10, "total_tokens": 1310,
                "completion_tokens_details": {"image_tokens": 1300}}}),
    ));
    let (response, usage) = rig
        .edit(
            vec![part("image", PNG_BYTES.to_vec())],
            json!({"size": "1792x1024", "quality": "high"}),
        )
        .await
        .unwrap();
    assert_eq!(response.data[0].b64_json.as_deref(), Some("QUJD"));
    assert_eq!(usage.image_out, 1300);
    let sent = &rig.server.requests()[0];
    assert_eq!(sent.path, "/api/v1/chat/completions");
    assert_eq!(
        sent.json(),
        json!({
            "model": "google/gemini-2.5-flash-image",
            "messages": [{"role": "user", "content": [
                {"type": "image_url", "image_url": {"url": data_url_of(PNG_BYTES)}},
                {"type": "text", "text": "make it blue"}
            ]}],
            "modalities": ["image", "text"],
            "image_config": {"aspect_ratio": "16:9", "image_size": "4K"}
        })
    );
}

#[tokio::test]
async fn dashscope_speech_posts_the_family_path_and_body_chosen_by_the_model() {
    for (model, path, extra, body) in [
        (
            "qwen-audio-tts",
            "/api/v1/services/audio/tts/SpeechSynthesizer",
            json!({"response_format": "mp3", "instructions": "calm"}),
            json!({"model": "qwen-audio-tts", "input": {
                "text": "hello", "voice": "alloy", "format": "mp3", "instruction": "calm"}}),
        ),
        (
            "qwen3-tts-flash",
            "/api/v1/services/aigc/multimodal-generation/generation",
            json!({"response_format": "wav"}),
            json!({"model": "qwen3-tts-flash", "input": {"text": "hello", "voice": "alloy"}}),
        ),
    ] {
        let rig = ServiceRig::new("dashscope", "/compatible-mode/v1", model).await;
        rig.server.queue(Reply::json(
            200,
            &json!({"output": {"audio": {"url": "https://example.com/a.wav"}}}),
        ));
        let error = rig.speak(extra).await.unwrap_err();
        assert_eq!(
            refused(&error),
            (UpstreamErrorClass::Server, true),
            "{model}"
        );
        let sent = rig.server.requests();
        assert_eq!(sent.len(), 1, "{model}");
        assert_eq!(
            (sent[0].method.as_str(), sent[0].path.as_str()),
            ("POST", path)
        );
        assert_eq!(sent[0].json(), body, "{model}");
    }
}

#[tokio::test]
async fn dashscope_speech_never_fetches_an_audio_address_off_aliyuncs_nor_sends_the_key_there() {
    for url in [
        "https://attacker.example/a.wav",
        "http://attacker.example/a.wav",
        "https://aliyuncs.com.attacker.example/a.wav",
        "https://user:pw@oss.aliyuncs.com/a.wav",
        "https://oss.aliyuncs.com:8443/a.wav",
        "file:///etc/passwd",
    ] {
        let rig = ServiceRig::new("dashscope", "/compatible-mode/v1", "qwen3-tts-flash").await;
        rig.server.queue(Reply::json(
            200,
            &json!({"output": {"audio": {"url": url}}}),
        ));
        let error = rig.speak(json!({})).await.unwrap_err();
        assert_eq!(refused(&error), (UpstreamErrorClass::Server, true), "{url}");
        assert_eq!(rig.server.requests().len(), 1, "{url}");
    }
}

#[tokio::test]
async fn dashscope_speech_refuses_what_its_wire_cannot_carry_and_an_answer_without_audio() {
    let rig = ServiceRig::new("dashscope", "/compatible-mode/v1", "qwen3-tts-flash").await;
    for extra in [
        json!({"speed": 1.5}),
        json!({"response_format": "mp3"}),
        json!({"instructions": "calm"}),
        json!({"stream_format": "sse"}),
        json!({"vol": 2}),
    ] {
        let error = rig.speak(extra.clone()).await.unwrap_err();
        assert_eq!(
            refused(&error),
            (UpstreamErrorClass::BadRequest, false),
            "{extra}"
        );
    }
    assert!(rig.server.requests().is_empty());
    rig.server.queue(Reply::json(
        200,
        &json!({"code": "InvalidParameter", "message": "bad voice"}),
    ));
    let error = rig.speak(json!({})).await.unwrap_err();
    assert_eq!(refused(&error), (UpstreamErrorClass::BadRequest, true));
}

/// The providers whose image generation takes part of the OpenAI field set: their chat base and
/// the route their images are posted at (xinference by [协调方按推荐裁定 2026-12-07：ruling 189]).
const IMAGE_FIELD_PROVIDERS: [(&str, &str, &str); 4] = [
    ("cometapi", "/v1", "/v1/images/generations"),
    ("modelscope", "/v1", "/v1/images/generations"),
    ("edenai", "/v3", "/v3/images/generations"),
    ("xinference", "/v1", "/v1/images/generations"),
];

#[tokio::test]
async fn the_partial_field_image_services_post_the_openai_body_below_the_base_and_bill_per_image() {
    for (id, base, path) in IMAGE_FIELD_PROVIDERS {
        let rig = ServiceRig::new(id, base, "vendor-image-model").await;
        rig.server.queue(Reply::json(
            200,
            &json!({"created": 1, "data": [{"url": "https://cdn.example/a.png"}], "cost": 0.5}),
        ));
        let (response, usage) = rig
            .generate(json!({"n": 1, "size": "1024x1024", "response_format": "url"}))
            .await
            .unwrap();
        assert_eq!(
            response.data[0].url.as_deref(),
            Some("https://cdn.example/a.png"),
            "{id}"
        );
        assert_eq!(counted(&usage), Decimal::from(1), "{id}");
        assert_eq!(
            usage.service.len(),
            1,
            "{id}: the vendor's own cost is never a billed unit"
        );
        let sent = &rig.server.requests()[0];
        assert_eq!(
            (sent.method.as_str(), sent.path.as_str()),
            ("POST", path),
            "{id}"
        );
        assert_eq!(
            sent.header("authorization"),
            Some(format!("Bearer {SECRET}").as_str()),
            "{id}"
        );
        assert_eq!(
            sent.json(),
            json!({
                "model": "vendor-image-model", "prompt": "a cat", "n": 1, "size": "1024x1024",
                "response_format": "url"
            }),
            "{id}"
        );
    }
}

#[tokio::test]
async fn the_partial_field_image_services_refuse_a_field_outside_the_reference_list_before_sending()
{
    let refused_by = [
        ("cometapi", json!({"user": "u"})),
        ("cometapi", json!({"output_format": "png"})),
        ("modelscope", json!({"quality": "hd"})),
        ("modelscope", json!({"style": "vivid"})),
        ("edenai", json!({"stream": true})),
        ("edenai", json!({"partial_images": 2})),
        ("edenai", json!({"seed": 7})),
        ("xinference", json!({"quality": "hd"})),
        ("xinference", json!({"user": "u"})),
    ];
    for (id, extra) in refused_by {
        let (_, base, _) = IMAGE_FIELD_PROVIDERS
            .into_iter()
            .find(|(provider, _, _)| *provider == id)
            .unwrap();
        let rig = ServiceRig::new(id, base, "vendor-image-model").await;
        let error = rig.generate(extra.clone()).await.unwrap_err();
        assert_eq!(
            refused(&error),
            (UpstreamErrorClass::BadRequest, false),
            "{id} {extra}"
        );
        assert!(rig.server.requests().is_empty(), "{id} {extra}");
    }
}

#[tokio::test]
async fn an_image_service_whose_model_has_no_catalog_price_is_refused_at_admission() {
    for (id, base) in [
        ("cometapi", "/v1"),
        ("modelscope", "/v1"),
        ("edenai", "/v3"),
        ("xinference", "/v1"),
        ("litellm_proxy", ""),
    ] {
        let rig = ServiceRig::new(id, base, "vendor-image-model").await;
        let request: images::GenerateRequest =
            serde_json::from_value(json!({"model": "group", "prompt": "a cat"})).unwrap();
        let bound = rig.adapter.bound(
            &rig.target.view(),
            &frozen(FrozenBody::Media(MediaBody::ImageGeneration(request))),
            &price(),
        );
        let refusal = bound.err();
        assert_eq!(
            refusal,
            Some(Unboundable {
                unit: "cost",
                reason: "price_missing"
            }),
            "{id}"
        );
        assert!(
            refusal.is_some_and(|refusal| refusal.refused_under_every_scope()),
            "{id}: refused at admission with or without a hard budget (user ruling 2026-12-06)"
        );
    }
}

#[tokio::test]
async fn litellm_proxy_images_generate_and_edit_below_the_deployment_base_as_openai() {
    let rig = ServiceRig::new("litellm_proxy", "/proxy", "gpt-image-1").await;
    rig.server.queue(Reply::json(
        200,
        &json!({"created": 1, "data": [{"b64_json": "aGk="}]}),
    ));
    let (_, usage) = rig.generate(json!({"quality": "high"})).await.unwrap();
    assert_eq!(counted(&usage), Decimal::from(1));
    let sent = &rig.server.requests()[0];
    assert_eq!(
        (sent.method.as_str(), sent.path.as_str()),
        ("POST", "/proxy/images/generations")
    );
    assert_eq!(
        sent.json(),
        json!({"model": "gpt-image-1", "prompt": "a cat", "quality": "high"})
    );
    rig.server.queue(Reply::json(
        200,
        &json!({"created": 2, "data": [{"b64_json": "aGk="}]}),
    ));
    rig.edit(
        vec![
            part("image", PNG_BYTES.to_vec()),
            part("mask", PNG_BYTES.to_vec()),
        ],
        json!({"n": 1}),
    )
    .await
    .unwrap();
    let sent = &rig.server.requests()[1];
    assert_eq!(
        (sent.method.as_str(), sent.path.as_str()),
        ("POST", "/proxy/images/edits")
    );
    let body = sent.text();
    assert!(
        body.contains("name=\"model\"\r\n\r\ngpt-image-1\r\n"),
        "{body}"
    );
    assert!(body.contains("name=\"mask\"; filename=\"a.png\""), "{body}");
}

#[tokio::test]
async fn hosted_vllm_edit_posts_the_image_parts_and_the_taken_fields_at_the_v1_route() {
    let rig = ServiceRig::new("hosted_vllm", "", "Qwen/Qwen-Image-Edit").await;
    rig.server.queue(Reply::json(
        200,
        &json!({"created": 3, "data": [{"b64_json": "aGk="}]}),
    ));
    let (_, usage) = rig
        .edit(
            vec![part("image", PNG_BYTES.to_vec())],
            json!({"size": "512x512", "response_format": "b64_json"}),
        )
        .await
        .unwrap();
    assert_eq!(counted(&usage), Decimal::from(1));
    let sent = &rig.server.requests()[0];
    assert_eq!(
        (sent.method.as_str(), sent.path.as_str()),
        ("POST", "/v1/images/edits")
    );
    let body = sent.text();
    for field in [
        "name=\"model\"\r\n\r\nQwen/Qwen-Image-Edit\r\n",
        "name=\"prompt\"\r\n\r\nmake it blue\r\n",
        "name=\"size\"\r\n\r\n512x512\r\n",
        "name=\"image\"; filename=\"a.png\"",
    ] {
        assert!(body.contains(field), "{field}: {body}");
    }
}

#[tokio::test]
async fn hosted_vllm_edit_refuses_a_mask_quality_input_fidelity_and_any_other_field_before_sending()
{
    let rig = ServiceRig::new("hosted_vllm", "", "Qwen/Qwen-Image-Edit").await;
    let png = || part("image", PNG_BYTES.to_vec());
    let attempts: Vec<(Vec<UploadPart>, Value)> = vec![
        (vec![png(), part("mask", PNG_BYTES.to_vec())], json!({})),
        (vec![png()], json!({"quality": "high"})),
        (vec![png()], json!({"input_fidelity": "high"})),
        (vec![png()], json!({"stream": true})),
        (vec![png()], json!({"output_format": "webp"})),
    ];
    for (files, extra) in attempts {
        let error = rig.edit(files, extra.clone()).await.unwrap_err();
        assert_eq!(
            refused(&error),
            (UpstreamErrorClass::BadRequest, false),
            "{extra}"
        );
    }
    assert!(rig.server.requests().is_empty());
}

#[tokio::test]
async fn edenai_transcription_and_speech_use_the_openai_routes_below_the_v3_base() {
    let rig = ServiceRig::new("edenai", "/v3", "openai/whisper-1").await;
    rig.server.queue(Reply::json(
        200,
        &json!({"text": "hello", "duration": 3.5, "cost": 0.01}),
    ));
    let span = tracing::Span::none();
    let view = rig.target.view();
    let upload = Upload {
        fields: serde_json::from_value::<audio::TranscriptionRequest>(
            json!({"model": "group", "language": "en"}),
        )
        .unwrap(),
        files: vec![part("file", b"RIFFdata".to_vec())],
    };
    let Outcome::Complete(response, usage) = rig
        .adapter
        .transcribe(call(upload, &view, &rig.creds, &span))
        .await
        .unwrap()
    else {
        panic!("a response, not a stream")
    };
    assert_eq!(response.text, "hello");
    assert_eq!(
        usage
            .service
            .get(&ServiceUnit::AudioInSeconds)
            .map(|quantity| quantity.value()),
        Some(Decimal::new(35, 1))
    );
    let sent = &rig.server.requests()[0];
    assert_eq!(
        (sent.method.as_str(), sent.path.as_str()),
        ("POST", "/v3/audio/transcriptions")
    );
    let body = sent.text();
    assert!(
        body.contains("name=\"model\"\r\n\r\nopenai/whisper-1\r\n"),
        "{body}"
    );
    assert!(body.contains("name=\"language\"\r\n\r\nen\r\n"), "{body}");

    rig.server
        .queue(Reply::bytes("audio/mpeg", b"ID3audio").with_header("x-edenai-cost", "0.02"));
    let (audio_bytes, _) = rig.speak(json!({"speed": 1.25})).await.unwrap();
    assert_eq!(audio_bytes, b"ID3audio");
    let sent = &rig.server.requests()[1];
    assert_eq!(
        (sent.method.as_str(), sent.path.as_str()),
        ("POST", "/v3/audio/speech")
    );
    assert_eq!(
        sent.json(),
        json!({"model": "openai/whisper-1", "input": "hello", "voice": "alloy", "speed": 1.25})
    );
}

/// An organization's deployment of each call-shape service of the D batch (plan P5 Task 33b) on a
/// loopback address: the service's request goes through the deployment's transport, whose URL
/// policy admits public addresses only for a tenant target, so every call is refused before a
/// connection and the server behind the base never sees a request (design §8.14, ruling 147).
#[tokio::test]
async fn the_d_batch_services_of_an_organizations_deployment_never_reach_a_private_address() {
    let unsent = (UpstreamErrorClass::Connection, false);
    let generations = [
        (
            "dashscope",
            "/compatible-mode/v1",
            "qwen-image-2.0",
            json!({"n": 1}),
        ),
        (
            "qwen_ai_platform",
            "/compatible-mode/v1",
            "qwen-image-2.0",
            json!({"n": 1}),
        ),
        (
            "qwencloud",
            "/compatible-mode/v1",
            "qwen-image-2.0",
            json!({"n": 1}),
        ),
        (
            "tencent",
            "/v1",
            "seedream-image-v5.0-lite",
            json!({"n": 1, "size": "2048x2048"}),
        ),
        ("byteplus", "/api/v3", ARK_IMAGE, json!({"size": "2K"})),
        (
            "openrouter",
            "/api/v1",
            "google/gemini-2.5-flash-image",
            json!({"size": "1792x1024"}),
        ),
        (
            "cometapi",
            "/v1",
            "vendor-image-model",
            json!({"n": 1, "size": "1024x1024"}),
        ),
        (
            "modelscope",
            "/v1",
            "vendor-image-model",
            json!({"n": 1, "size": "1024x1024"}),
        ),
        (
            "edenai",
            "/v3",
            "vendor-image-model",
            json!({"n": 1, "size": "1024x1024"}),
        ),
        (
            "xinference",
            "/v1",
            "vendor-image-model",
            json!({"n": 1, "size": "1024x1024"}),
        ),
        (
            "litellm_proxy",
            "/proxy",
            "gpt-image-1",
            json!({"quality": "high"}),
        ),
    ];
    for (id, base, model, extra) in generations {
        let rig = ServiceRig::owned_by_an_organization(id, base, model).await;
        let error = rig.generate(extra).await.unwrap_err();
        assert_eq!(refused(&error), unsent, "{id} images");
        assert!(rig.server.requests().is_empty(), "{id} images");
    }
    let edits = [
        (
            "dashscope",
            "/compatible-mode/v1",
            "qwen-image-edit",
            json!({"size": "512x512"}),
        ),
        (
            "tencent",
            "/v1",
            "seedream-image-v5.0-lite",
            json!({"size": "1024x1024"}),
        ),
        ("byteplus", "/api/v3", ARK_IMAGE, json!({"size": "2K"})),
        (
            "openrouter",
            "/api/v1",
            "google/gemini-2.5-flash-image",
            json!({"size": "1792x1024"}),
        ),
        (
            "hosted_vllm",
            "",
            "Qwen/Qwen-Image-Edit",
            json!({"size": "512x512"}),
        ),
        ("litellm_proxy", "/proxy", "gpt-image-1", json!({"n": 1})),
    ];
    for (id, base, model, extra) in edits {
        let rig = ServiceRig::owned_by_an_organization(id, base, model).await;
        let error = rig
            .edit(vec![part("image", PNG_BYTES.to_vec())], extra)
            .await
            .unwrap_err();
        assert_eq!(refused(&error), unsent, "{id} image edit");
        assert!(rig.server.requests().is_empty(), "{id} image edit");
    }
    let speech = [
        (
            "dashscope",
            "/compatible-mode/v1",
            "qwen3-tts-flash",
            json!({"response_format": "wav"}),
        ),
        (
            "minimax",
            "/v1",
            "speech-02-hd",
            json!({"response_format": "wav"}),
        ),
        ("edenai", "/v3", "openai/whisper-1", json!({})),
    ];
    for (id, base, model, extra) in speech {
        let rig = ServiceRig::owned_by_an_organization(id, base, model).await;
        let error = rig.speak(extra).await.unwrap_err();
        assert_eq!(refused(&error), unsent, "{id} speech");
        assert!(rig.server.requests().is_empty(), "{id} speech");
    }
    let reranks = [
        ("dashscope", "/compatible-mode/v1", "qwen3-rerank"),
        ("qwen_ai_platform", "/compatible-mode/v1", "qwen3-rerank"),
        ("qwencloud", "/compatible-mode/v1", "qwen3-rerank"),
        ("deepinfra", "/v1/openai", "Qwen/Qwen3-Reranker-4B"),
        ("huggingface", "", "reranker"),
        ("nvidia_nim", "/v1", "nvidia/llama-3_2-nv-rerankqa-1b-v2"),
    ];
    for (id, base, model) in reranks {
        let rig = ServiceRig::owned_by_an_organization(id, base, model).await;
        let error = rig.rerank(json!({})).await.unwrap_err();
        assert_eq!(refused(&error), unsent, "{id} rerank");
        assert!(rig.server.requests().is_empty(), "{id} rerank");
    }
    let rig = ServiceRig::owned_by_an_organization("edenai", "/v3", "openai/whisper-1").await;
    let span = tracing::Span::none();
    let view = rig.target.view();
    let upload = Upload {
        fields: serde_json::from_value::<audio::TranscriptionRequest>(json!({"model": "group"}))
            .unwrap(),
        files: vec![part("file", b"RIFFdata".to_vec())],
    };
    let Err(error) = rig
        .adapter
        .transcribe(call(upload, &view, &rig.creds, &span))
        .await
    else {
        panic!("a transcription of a private address is refused");
    };
    assert_eq!(refused(&error), unsent, "edenai transcription");
    assert!(rig.server.requests().is_empty(), "edenai transcription");
}
