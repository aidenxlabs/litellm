//! The compat endpoint families [协调方按推荐裁定 2026-12-07：ruling 153] built after ruling 142
//! left them not implemented: aiml image generation, fal_ai and stability image edit and runwayml
//! text to speech. Reference behaviour, not recorded: `litellm/llms/<provider>/<family>/` at git
//! a713ed6bab. The vendor answers are shaped from the references' parsing code.

use std::sync::Arc;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use bytes::Bytes;
use futures_util::StreamExt;
use litellm_domain::cost::bound::Unboundable;
use litellm_domain::router::UpstreamErrorClass;
use litellm_domain::usage::{ServiceUnit, Usage};
use litellm_ports::media::{MediaBody, Staged, StagedFile};
use litellm_ports::provider::{
    AudioProvider, CostBoundProvider, FrozenBody, ImagesProvider, Outcome, Upload, UploadPart,
    UpstreamError,
};
use litellm_protocol::{audio, images};
use litellm_test_suite::recording_server::Reply;
use rust_decimal::Decimal;
use serde_json::{Value, json};

use super::agent_platforms::prices;
use super::p5_services::{adapter, adapter_priced, frozen};
use super::wire::{SECRET, ServiceRig, Target, call, price};

const PNG_BYTES: &[u8] = b"\x89PNG\r\n\x1a\nfake-but-sniffable";

fn refusal(error: &UpstreamError) -> (UpstreamErrorClass, bool) {
    (error.class, error.sent)
}

fn counted(usage: &Usage) -> Decimal {
    usage
        .service
        .iter()
        .filter(|(unit, _)| matches!(unit, ServiceUnit::ImageCount { .. }))
        .map(|(_, quantity)| quantity.value())
        .sum()
}

fn part(field: &str, bytes: &[u8]) -> UploadPart {
    UploadPart {
        field: field.to_owned(),
        filename: Some("a.png".to_owned()),
        content_type: Some("image/png".to_owned()),
        body: futures_util::stream::once(std::future::ready(Ok(Bytes::from(bytes.to_vec()))))
            .boxed(),
    }
}

async fn generate(
    rig: &ServiceRig,
    extra: Value,
) -> Result<(images::Response, Usage), UpstreamError> {
    let span = tracing::Span::none();
    let view = rig.target.view();
    let mut body = json!({"model": "client", "prompt": "a cat"});
    body.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    let request: images::GenerateRequest = serde_json::from_value(body).unwrap();
    match rig
        .adapter
        .generate(call(request, &view, &rig.creds, &span))
        .await?
    {
        Outcome::Complete(response, usage) => Ok((response, usage)),
        Outcome::Stream(_) => panic!("a response, not a stream"),
    }
}

fn generation_bound(rig: &ServiceRig) -> Result<rust_decimal::Decimal, Unboundable> {
    let request: images::GenerateRequest =
        serde_json::from_value(json!({"model": "group", "prompt": "a cat"})).unwrap();
    rig.adapter
        .bound(
            &rig.target.view(),
            &frozen(FrozenBody::Media(MediaBody::ImageGeneration(request))),
            &price(),
        )
        .map(|bound| bound.amount.amount())
}

#[tokio::test]
async fn aiml_flux_generation_renames_the_openai_fields_and_meters_the_images_by_count() {
    let rig = ServiceRig::new("aiml", "/v1", "flux/dev").await;
    rig.server.queue(Reply::json(
        200,
        &json!({"images": [
            {"url": "https://cdn.aimlapi.test/a.png", "width": 512, "height": 512},
            {"url": "https://cdn.aimlapi.test/b.png"}
        ]}),
    ));
    let (response, usage) = generate(
        &rig,
        json!({"n": 2, "size": "512x768", "output_format": "png", "seed": 7, "enable_safety_checker": false}),
    )
    .await
    .unwrap();
    assert_eq!(
        response.data[1].url.as_deref(),
        Some("https://cdn.aimlapi.test/b.png")
    );
    assert_eq!(counted(&usage), Decimal::TWO);
    let sent = &rig.server.requests()[0];
    assert_eq!(
        (sent.method.as_str(), sent.path.as_str()),
        ("POST", "/v1/images/generations")
    );
    assert_eq!(
        sent.header("authorization"),
        Some(format!("Bearer {SECRET}").as_str())
    );
    assert_eq!(
        sent.json(),
        json!({
            "model": "flux/dev", "prompt": "a cat", "num_images": 2,
            "image_size": {"width": 512, "height": 768}, "output_format": "png",
            "seed": 7, "enable_safety_checker": false
        })
    );
}

#[tokio::test]
async fn aiml_openai_model_takes_the_openai_body_and_reads_base64_from_any_answer_shape() {
    for answer in [
        json!({"data": [{"b64_json": "QUJD"}]}),
        json!({"output": {"choices": [{"image_base64": "QUJD"}]}}),
        json!({"images": [{"image_base64": "QUJD"}]}),
    ] {
        let rig = ServiceRig::new("aiml", "/v1", "openai/gpt-image-2").await;
        rig.server.queue(Reply::json(200, &answer));
        let (response, usage) = generate(
            &rig,
            json!({"size": "1024x1024", "quality": "high", "background": "transparent"}),
        )
        .await
        .unwrap();
        assert_eq!(
            response.data[0].b64_json.as_deref(),
            Some("QUJD"),
            "{answer}"
        );
        assert_eq!(counted(&usage), Decimal::ONE, "{answer}");
        assert_eq!(
            rig.server.requests()[0].json(),
            json!({
                "model": "openai/gpt-image-2", "prompt": "a cat", "size": "1024x1024",
                "quality": "high", "background": "transparent"
            })
        );
    }
}

#[tokio::test]
async fn aiml_refuses_before_sending_what_neither_wire_carries() {
    for (model, extra) in [
        ("dall-e-3", json!({})),
        ("google/imagen-4.0-ultra-generate-001", json!({})),
        ("openai/", json!({})),
        ("flux/dev", json!({"response_format": "b64_json"})),
        ("flux/dev", json!({"quality": "hd"})),
        ("flux/dev", json!({"output_format": "webp"})),
        ("flux/dev", json!({"n": 5})),
        ("flux/dev", json!({"size": "auto"})),
        ("flux/dev", json!({"seed": 0})),
        ("flux/dev", json!({"guidance_scale": 3})),
        ("openai/gpt-image-2", json!({"seed": 1})),
        ("openai/gpt-image-2", json!({"style": "vivid"})),
        ("openai/gpt-image-2", json!({"stream": true})),
        ("openai/gpt-image-2", json!({"user": "u"})),
    ] {
        let rig = ServiceRig::new("aiml", "/v1", model).await;
        let error = generate(&rig, extra.clone()).await.unwrap_err();
        assert_eq!(
            refusal(&error),
            (UpstreamErrorClass::BadRequest, false),
            "{model} {extra}"
        );
        assert!(rig.server.requests().is_empty(), "{model} {extra}");
    }
}

#[tokio::test]
async fn aiml_fails_closed_on_an_answer_without_a_readable_https_image() {
    for answer in [
        json!({"data": []}),
        json!({"images": [{"url": "http://cdn.aimlapi.test/a.png"}]}),
        json!({"images": [{"width": 1}]}),
        json!({"status": "ok"}),
    ] {
        let rig = ServiceRig::new("aiml", "/v1", "flux/schnell").await;
        rig.server.queue(Reply::json(200, &answer));
        let error = generate(&rig, json!({})).await.unwrap_err();
        assert_eq!(
            refusal(&error),
            (UpstreamErrorClass::Server, true),
            "{answer}"
        );
    }
}

/// [协调方按推荐裁定 2026-12-07：ruling 161] A non-polled native image service refuses an answer
/// with more images than asked, so nothing above the bound admitted at the requested count is
/// settled: the attempt fails as a sent failure and yields no usage.
#[tokio::test]
async fn aiml_answer_with_more_images_than_asked_fails_and_settles_nothing_above_the_bound() {
    for (extra, answered) in [(json!({}), 2), (json!({"n": 2}), 3)] {
        let rig = ServiceRig::new("aiml", "/v1", "flux/schnell").await;
        let images: Vec<Value> = (0..answered)
            .map(|i| json!({"url": format!("https://cdn.aimlapi.test/{i}.png")}))
            .collect();
        rig.server
            .queue(Reply::json(200, &json!({"images": images})));
        let error = generate(&rig, extra.clone()).await.unwrap_err();
        assert_eq!(
            refusal(&error),
            (UpstreamErrorClass::Server, true),
            "{extra}"
        );
        assert_eq!(rig.server.requests().len(), 1, "{extra}");
    }
}

#[tokio::test]
async fn aiml_generation_is_bounded_by_the_catalog_image_price_and_an_unpriced_model_is_refused() {
    let rig = ServiceRig::new("aiml", "/v1", "flux/schnell").await;
    assert_eq!(
        generation_bound(&rig).unwrap(),
        "0.004".parse::<Decimal>().unwrap()
    );
    let unpriced = ServiceRig::new("aiml", "/v1", "flux/not-in-catalog").await;
    let refused = generation_bound(&unpriced).unwrap_err();
    assert_eq!(
        refused,
        Unboundable {
            unit: "cost",
            reason: "price_missing"
        }
    );
    assert!(refused.refused_under_every_scope());
}

async fn edit(
    rig: &ServiceRig,
    files: Vec<UploadPart>,
    extra: Value,
) -> Result<(images::Response, Usage), UpstreamError> {
    let span = tracing::Span::none();
    let view = rig.target.view();
    let mut body = json!({"model": "client", "prompt": "make it blue"});
    body.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    let fields: images::EditRequest = serde_json::from_value(body).unwrap();
    match rig
        .adapter
        .edit(call(Upload { fields, files }, &view, &rig.creds, &span))
        .await?
    {
        Outcome::Complete(response, usage) => Ok((response, usage)),
        Outcome::Stream(_) => panic!("a response, not a stream"),
    }
}

fn png_data_url() -> String {
    format!("data:image/png;base64,{}", STANDARD.encode(PNG_BYTES))
}

/// The queue answers of one fal.ai job in the rig's origin: submitted, completed, its images.
fn fal_job(rig: &ServiceRig, model_path: &str) {
    let url = |tail: &str| {
        format!(
            "{}/{model_path}/requests/req-1{tail}",
            rig.server.base_url()
        )
    };
    rig.server.queue(Reply::json(
        200,
        &json!({"status": "IN_QUEUE", "status_url": url("/status"), "response_url": url(""), "cancel_url": url("/cancel")}),
    ));
    rig.server.queue(Reply::json(
        200,
        &json!({"status": "COMPLETED", "response_url": url("")}),
    ));
    rig.server.queue(Reply::json(
        200,
        &json!({"images": [{"url": "https://v3.fal.media/e.png", "width": 1024, "height": 1024}]}),
    ));
}

#[tokio::test]
async fn fal_ai_gpt_image_edit_queues_the_images_as_data_urls_below_the_edit_route() {
    let rig = ServiceRig::new("fal_ai", "", "openai/gpt-image-2").await;
    fal_job(&rig, "openai/gpt-image-2/edit");
    let (response, usage) = edit(
        &rig,
        vec![part("image[]", PNG_BYTES), part("image[]", PNG_BYTES)],
        json!({"n": 1, "size": "1024x1536", "quality": "hd", "background": "opaque"}),
    )
    .await
    .unwrap();
    assert_eq!(
        response.data[0].url.as_deref(),
        Some("https://v3.fal.media/e.png")
    );
    assert_eq!(counted(&usage), Decimal::ONE);
    assert_eq!(
        usage
            .service
            .get(&ServiceUnit::ImageInCount)
            .map(|quantity| quantity.value()),
        Some(Decimal::TWO)
    );
    let sent = rig.server.requests();
    assert_eq!(
        (sent[0].method.as_str(), sent[0].path.as_str()),
        ("POST", "/openai/gpt-image-2/edit")
    );
    assert_eq!(
        sent[0].json(),
        json!({
            "prompt": "make it blue",
            "image_urls": [png_data_url(), png_data_url()],
            "image_size": {"width": 1024, "height": 1536},
            "quality": "high",
            "background": "opaque"
        })
    );
    for request in &sent {
        assert_eq!(
            request.header("authorization"),
            Some(format!("Key {SECRET}").as_str())
        );
    }
    assert_eq!(sent.len(), 3);
}

#[tokio::test]
async fn fal_ai_flux_lora_depth_edit_sends_one_control_image_without_the_edit_suffix() {
    let rig = ServiceRig::new("fal_ai", "", "fal-ai/flux-lora-depth").await;
    fal_job(&rig, "fal-ai/flux-lora-depth");
    edit(
        &rig,
        vec![part("image", PNG_BYTES)],
        json!({"n": 2, "size": "auto"}),
    )
    .await
    .unwrap();
    let sent = rig.server.requests();
    assert_eq!(sent[0].path, "/fal-ai/flux-lora-depth");
    assert_eq!(
        sent[0].json(),
        json!({"prompt": "make it blue", "image_url": png_data_url(), "num_images": 2, "image_size": "auto"})
    );
}

/// [协调方按推荐裁定 2026-12-07：ruling 161] An edit answered with more images than asked fails as
/// a sent failure, as a generation does, so nothing above the bound admitted at the requested
/// count is settled.
#[tokio::test]
async fn fal_ai_edit_answer_with_more_images_than_asked_fails_and_settles_nothing_above_the_bound()
{
    for (extra, answered) in [(json!({}), 2), (json!({"n": 2}), 3)] {
        let rig = ServiceRig::new("fal_ai", "", "fal-ai/flux-lora-depth").await;
        let url = |tail: &str| {
            format!(
                "{}/fal-ai/flux-lora-depth/requests/req-1{tail}",
                rig.server.base_url()
            )
        };
        rig.server.queue(Reply::json(
            200,
            &json!({"status": "IN_QUEUE", "status_url": url("/status"), "response_url": url(""), "cancel_url": url("/cancel")}),
        ));
        rig.server.queue(Reply::json(
            200,
            &json!({"status": "COMPLETED", "response_url": url("")}),
        ));
        let images: Vec<Value> = (0..answered)
            .map(|i| json!({"url": format!("https://v3.fal.media/{i}.png")}))
            .collect();
        rig.server
            .queue(Reply::json(200, &json!({"images": images})));
        let error = edit(&rig, vec![part("image", PNG_BYTES)], extra.clone())
            .await
            .unwrap_err();
        assert_eq!(
            refusal(&error),
            (UpstreamErrorClass::Server, true),
            "{extra}"
        );
        assert_eq!(rig.server.requests().len(), 3, "{extra}");
    }
}

#[tokio::test]
async fn fal_ai_edit_refuses_before_sending_what_its_wire_cannot_carry() {
    let attempts: Vec<(&str, Vec<UploadPart>, Value)> = vec![
        ("fal-ai/flux/dev", vec![part("image", PNG_BYTES)], json!({})),
        ("openai/dall-e-2", vec![part("image", PNG_BYTES)], json!({})),
        (
            "openai/gpt-image-2/../x",
            vec![part("image", PNG_BYTES)],
            json!({}),
        ),
        (
            "openai/gpt-image-2",
            vec![part("image", PNG_BYTES), part("mask", PNG_BYTES)],
            json!({}),
        ),
        (
            "openai/gpt-image-2",
            vec![part("image", PNG_BYTES)],
            json!({"quality": "ultra"}),
        ),
        (
            "openai/gpt-image-2",
            vec![part("image", PNG_BYTES)],
            json!({"n": 5}),
        ),
        (
            "openai/gpt-image-2",
            vec![part("image", PNG_BYTES)],
            json!({"size": "big"}),
        ),
        (
            "openai/gpt-image-2",
            vec![part("image", PNG_BYTES)],
            json!({"response_format": "b64_json"}),
        ),
        (
            "openai/gpt-image-2",
            vec![part("image", PNG_BYTES)],
            json!({"seed": 1}),
        ),
        (
            "fal-ai/flux-lora-depth",
            vec![part("image[]", PNG_BYTES), part("image[]", PNG_BYTES)],
            json!({}),
        ),
        (
            "fal-ai/flux-lora-depth",
            vec![part("image", PNG_BYTES)],
            json!({"quality": "high"}),
        ),
    ];
    for (model, files, extra) in attempts {
        let rig = ServiceRig::new("fal_ai", "", model).await;
        let error = edit(&rig, files, extra.clone()).await.unwrap_err();
        assert_eq!(
            refusal(&error),
            (UpstreamErrorClass::BadRequest, false),
            "{model} {extra}"
        );
        assert!(rig.server.requests().is_empty(), "{model} {extra}");
    }
}

fn staged_edit(model_fields: Value) -> FrozenBody {
    let mut fields = json!({"model": "client", "prompt": "p"});
    fields
        .as_object_mut()
        .unwrap()
        .extend(model_fields.as_object().unwrap().clone());
    FrozenBody::Media(MediaBody::ImageEdit(Staged {
        fields: serde_json::from_value(fields).unwrap(),
        files: vec![StagedFile {
            field: "image".to_owned(),
            filename: Some("a.png".to_owned()),
            content_type: Some("image/png".to_owned()),
            data: Bytes::from_static(PNG_BYTES),
            duration_seconds: None,
            dimensions: None,
        }],
    }))
}

/// Ruling 153: the catalog prices these edit models per output image and states no input image
/// rate, so the edit is refused at admission; a document that states the input rate bounds it.
#[test]
fn an_edit_model_without_an_input_image_rate_is_refused_at_admission_and_a_stated_rate_bounds_it() {
    for (provider, model, catalog_key, rate) in [
        (
            "fal_ai",
            "openai/gpt-image-2/edit",
            "fal_ai/openai/gpt-image-2/edit",
            "0.151",
        ),
        ("stability", "inpaint", "stability/inpaint", "0.005"),
    ] {
        let target = Target::new(provider, "https://edit.example", model);
        let view = target.view();
        let text = litellm_infra_providers_compat::BUILTIN_SPECS
            .iter()
            .find(|(id, _)| *id == provider)
            .map(|(_, text)| *text)
            .unwrap();
        let refused = adapter(text)
            .bound(&view, &frozen(staged_edit(json!({}))), &price())
            .unwrap_err();
        assert_eq!(refused.reason, "price_missing", "{provider}");
        let mut document = serde_json::Map::new();
        document.insert(
            catalog_key.to_owned(),
            json!({
                "litellm_provider": provider, "mode": "image_edit",
                "output_cost_per_image": rate.parse::<f64>().unwrap(), "input_cost_per_image": 0.0
            }),
        );
        let priced = adapter_priced(text, Arc::new(prices(Value::Object(document))));
        let bound = priced
            .bound(&view, &frozen(staged_edit(json!({}))), &price())
            .unwrap();
        assert_eq!(
            bound.amount.amount(),
            rate.parse::<Decimal>().unwrap(),
            "{provider}"
        );
    }
}

async fn speak(rig: &ServiceRig, extra: Value) -> Result<(Vec<u8>, Usage), UpstreamError> {
    let span = tracing::Span::none();
    let view = rig.target.view();
    let mut body = json!({"model": "client", "input": "hello", "voice": "alloy"});
    body.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    let request: audio::SpeechRequest = serde_json::from_value(body).unwrap();
    match rig
        .adapter
        .speech(call(request, &view, &rig.creds, &span))
        .await?
    {
        Outcome::Complete(bytes, usage) => Ok((bytes.to_vec(), usage)),
        Outcome::Stream(_) => panic!("a response, not a stream"),
    }
}

fn runway_task(rig: &ServiceRig, output: &str) {
    rig.server.queue(Reply::json(
        200,
        &json!({"id": "task-7", "status": "PENDING"}),
    ));
    rig.server.queue(Reply::json(
        200,
        &json!({"id": "task-7", "status": "SUCCEEDED", "output": [output]}),
    ));
}

#[tokio::test]
async fn runwayml_speech_submits_the_preset_voice_polls_the_task_and_fetches_only_an_allowed_address()
 {
    let rig = ServiceRig::new("runwayml", "", "eleven_multilingual_v2").await;
    runway_task(&rig, "https://d1.cloudfront.net/tts/audio.mp3");
    // The allowed address is not reachable from the test, so the fetch itself fails as a sent
    // failure; what is pinned is what the vendor was sent and that the key went nowhere else.
    let error = speak(&rig, json!({})).await.unwrap_err();
    assert_eq!(refusal(&error), (UpstreamErrorClass::Server, true));
    let sent = rig.server.requests();
    let seen: Vec<(&str, &str)> = sent
        .iter()
        .map(|r| (r.method.as_str(), r.path.as_str()))
        .collect();
    assert_eq!(
        seen,
        [("POST", "/v1/text_to_speech"), ("GET", "/v1/tasks/task-7")]
    );
    assert_eq!(
        sent[0].json(),
        json!({"model": "eleven_multilingual_v2", "promptText": "hello",
               "voice": {"type": "runway-preset", "presetId": "Maya"}})
    );
    for request in &sent {
        assert_eq!(
            request.header("authorization"),
            Some(format!("Bearer {SECRET}").as_str())
        );
        assert_eq!(request.header("x-runway-version"), Some("2024-11-06"));
    }
}

#[tokio::test]
async fn runwayml_speech_never_fetches_an_audio_address_off_its_delivery_hosts() {
    for url in [
        "https://attacker.example/a.mp3",
        "http://d1.cloudfront.net/a.mp3",
        "https://cloudfront.net.attacker.example/a.mp3",
        "https://user:pw@d1.cloudfront.net/a.mp3",
        "https://d1.cloudfront.net:8443/a.mp3",
        "file:///etc/passwd",
    ] {
        let rig = ServiceRig::new("runwayml", "", "eleven_multilingual_v2").await;
        runway_task(&rig, url);
        let error = speak(&rig, json!({})).await.unwrap_err();
        assert_eq!(refusal(&error), (UpstreamErrorClass::Server, true), "{url}");
        assert_eq!(rig.server.requests().len(), 2, "{url}");
    }
}

#[tokio::test]
async fn runwayml_speech_refuses_before_sending_what_its_wire_cannot_carry() {
    for (model, extra) in [
        ("gen4_image", json!({})),
        ("eleven_multilingual_v2", json!({"response_format": "wav"})),
        ("eleven_multilingual_v2", json!({"speed": 1.2})),
        ("eleven_multilingual_v2", json!({"instructions": "calm"})),
        ("eleven_multilingual_v2", json!({"stream_format": "sse"})),
        ("eleven_multilingual_v2", json!({"stability": 0.5})),
        (
            "eleven_multilingual_v2",
            json!({"voice": {"type": "custom", "id": "x"}}),
        ),
        ("eleven_multilingual_v2", json!({"voice": "../../x"})),
        ("eleven_multilingual_v2", json!({"voice": 3})),
    ] {
        let rig = ServiceRig::new("runwayml", "", model).await;
        let error = speak(&rig, extra.clone()).await.unwrap_err();
        assert_eq!(
            refusal(&error),
            (UpstreamErrorClass::BadRequest, false),
            "{model} {extra}"
        );
        assert!(rig.server.requests().is_empty(), "{model} {extra}");
    }
}

#[tokio::test]
async fn runwayml_speech_fails_closed_on_a_failed_task_or_one_without_audio() {
    for task in [
        json!({"id": "task-7", "status": "FAILED", "failure": "x"}),
        json!({"id": "task-7", "status": "SUCCEEDED", "output": []}),
        json!({"id": "task-7", "status": "SUCCEEDED", "output": [{"url": 1}]}),
        json!({"id": "task-7", "status": "LOST"}),
    ] {
        let rig = ServiceRig::new("runwayml", "", "eleven_multilingual_v2").await;
        rig.server.queue(Reply::json(
            200,
            &json!({"id": "task-7", "status": "PENDING"}),
        ));
        rig.server.queue(Reply::json(200, &task));
        let error = speak(&rig, json!({})).await.unwrap_err();
        assert_eq!(
            refusal(&error),
            (UpstreamErrorClass::Server, true),
            "{task}"
        );
    }
}

#[test]
fn runwayml_speech_is_bounded_per_character_and_an_unpriced_model_is_refused_at_admission() {
    for (model, priced) in [("eleven_multilingual_v2", true), ("eleven_v3", false)] {
        let target = Target::new("runwayml", "https://api.dev.runwayml.com", model);
        let text = litellm_infra_providers_compat::BUILTIN_SPECS
            .iter()
            .find(|(id, _)| *id == "runwayml")
            .map(|(_, text)| *text)
            .unwrap();
        let request: audio::SpeechRequest =
            serde_json::from_value(json!({"model": "group", "input": "hello", "voice": "alloy"}))
                .unwrap();
        let bound = adapter(text).bound(
            &target.view(),
            &frozen(FrozenBody::Media(MediaBody::Speech(request))),
            &price(),
        );
        match priced {
            true => assert!(bound.is_ok_and(|bound| bound.amount.amount() > Decimal::ZERO)),
            false => assert_eq!(bound.unwrap_err().reason, "price_missing"),
        }
    }
}

fn stability_answer() -> Reply {
    Reply::json(
        200,
        &json!({"image": STANDARD.encode(PNG_BYTES), "finish_reason": "SUCCESS", "seed": 3}),
    )
}

#[tokio::test]
async fn stability_edit_posts_a_form_to_the_models_route_and_answers_the_base64_image() {
    for (model, path) in [
        ("inpaint", "/v2beta/stable-image/edit/inpaint"),
        (
            "search-and-replace",
            "/v2beta/stable-image/edit/search-and-replace",
        ),
        ("conservative", "/v2beta/stable-image/upscale/conservative"),
        (
            "style-transfer",
            "/v2beta/stable-image/control/style-transfer",
        ),
    ] {
        let rig = ServiceRig::new("stability", "", model).await;
        rig.server.queue(stability_answer());
        let (response, usage) = edit(
            &rig,
            vec![part("image", PNG_BYTES), part("mask", PNG_BYTES)],
            json!({"size": "1792x1024", "seed": "42", "grow_mask": 5, "search_prompt": "dog"}),
        )
        .await
        .unwrap();
        assert_eq!(
            response.data[0].b64_json.as_deref(),
            Some(STANDARD.encode(PNG_BYTES).as_str())
        );
        assert_eq!(counted(&usage), Decimal::ONE, "{model}");
        let sent = &rig.server.requests()[0];
        assert_eq!((sent.method.as_str(), sent.path.as_str()), ("POST", path));
        assert_eq!(
            sent.header("authorization"),
            Some(format!("Bearer {SECRET}").as_str())
        );
        let body = sent.text();
        for expected in [
            "name=\"output_format\"\r\n\r\npng\r\n",
            "name=\"prompt\"\r\n\r\nmake it blue\r\n",
            "name=\"aspect_ratio\"\r\n\r\n16:9\r\n",
            "name=\"seed\"\r\n\r\n42\r\n",
            "name=\"grow_mask\"\r\n\r\n5\r\n",
            "name=\"search_prompt\"\r\n\r\ndog\r\n",
            "name=\"image\"; filename=\"a.png\"",
            "name=\"mask\"; filename=\"a.png\"",
        ] {
            assert!(body.contains(expected), "{model}: {expected}");
        }
    }
}

#[tokio::test]
async fn stability_edit_refuses_before_sending_what_its_wire_cannot_carry() {
    let attempts: Vec<(&str, Vec<UploadPart>, Value)> = vec![
        ("sd3", vec![part("image", PNG_BYTES)], json!({})),
        (
            "my-inpaint-model",
            vec![part("image", PNG_BYTES)],
            json!({}),
        ),
        ("inpaint", vec![part("image", PNG_BYTES)], json!({"n": 2})),
        (
            "inpaint",
            vec![part("image", PNG_BYTES)],
            json!({"response_format": "url"}),
        ),
        (
            "inpaint",
            vec![part("image", PNG_BYTES)],
            json!({"size": "640x480"}),
        ),
        (
            "inpaint",
            vec![part("image", PNG_BYTES)],
            json!({"size": "1024x1024", "aspect_ratio": "1:1"}),
        ),
        (
            "inpaint",
            vec![part("image", PNG_BYTES)],
            json!({"strength": 2}),
        ),
        (
            "inpaint",
            vec![part("image", PNG_BYTES)],
            json!({"seed": -1}),
        ),
        (
            "inpaint",
            vec![part("image", PNG_BYTES)],
            json!({"output_format": "gif"}),
        ),
        (
            "inpaint",
            vec![part("image", PNG_BYTES)],
            json!({"guidance": 3}),
        ),
        (
            "inpaint",
            vec![
                part("image", PNG_BYTES),
                part("image", PNG_BYTES),
                part("image", PNG_BYTES),
            ],
            json!({}),
        ),
        ("inpaint", vec![part("reference", PNG_BYTES)], json!({})),
    ];
    for (model, files, extra) in attempts {
        let rig = ServiceRig::new("stability", "", model).await;
        let error = edit(&rig, files, extra.clone()).await.unwrap_err();
        assert_eq!(
            refusal(&error),
            (UpstreamErrorClass::BadRequest, false),
            "{model} {extra}"
        );
        assert!(rig.server.requests().is_empty(), "{model} {extra}");
    }
}

#[tokio::test]
async fn stability_edit_fails_closed_on_a_filtered_or_unreadable_answer() {
    for (answer, class) in [
        (
            json!({"finish_reason": "CONTENT_FILTERED"}),
            UpstreamErrorClass::BadRequest,
        ),
        (
            json!({"image": "bm90IGFuIGltYWdl", "finish_reason": "SUCCESS"}),
            UpstreamErrorClass::Server,
        ),
        (json!({"errors": ["bad"]}), UpstreamErrorClass::Server),
    ] {
        let rig = ServiceRig::new("stability", "", "erase").await;
        rig.server.queue(Reply::json(200, &answer));
        let error = edit(&rig, vec![part("image", PNG_BYTES)], json!({}))
            .await
            .unwrap_err();
        assert_eq!(refusal(&error), (class, true), "{answer}");
    }
}
