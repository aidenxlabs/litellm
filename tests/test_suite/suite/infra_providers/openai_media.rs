//! Task 21d: the OpenAI images, audio, moderations and video adapters (plan Task 21d, design
//! §8.18.3 A table): the request each port builds, the usage it reads from a response, the
//! stream framing, and the cost bound. The upstream is a recording server whose answers the
//! tests write; event shapes follow the OpenAI API reference (image streaming
//! https://platform.openai.com/docs/api-reference/images-streaming, transcription and speech
//! streaming https://platform.openai.com/docs/api-reference/audio, checked 2026-11-08, doc
//! example, not recorded). Real provider bytes are `e2e::p4_openai_live`.

use bytes::Bytes;
use futures_util::StreamExt;
use litellm_domain::cost::bound::Unboundable;
use litellm_domain::router::UpstreamErrorClass;
use litellm_domain::usage::{ServiceUnit, Usage};
use litellm_infra_providers_openai::{Flavor, OpenAiFamilies};
use litellm_ports::media::{MediaBody, Staged, StagedFile};
use litellm_ports::passthrough::{FaultKind, UpstreamFault};
use litellm_ports::provider::{
    AudioProvider, CostBoundProvider, DeploymentView, FrozenBody, FrozenRequest, ImageStreamEvent,
    ImagesProvider, ModerationsProvider, Outcome, ProviderJobRef, ProviderResourceRef,
    ResolvedCredentials, StreamItem, Upload, UploadPart, VideoProvider, VideoRequest,
};
use litellm_protocol::{audio, images, moderations, video};
use litellm_test_suite::recording_server::{RecordingServer, Reply};
use rust_decimal::Decimal;
use serde_json::{Value, json};

use super::wire::{SECRET, ScriptedDialer, Target, bearer, call, openai_adapter, price};

struct Rig {
    server: RecordingServer,
    target: Target,
    adapter: OpenAiFamilies,
    creds: ResolvedCredentials,
}

impl Rig {
    async fn new(model: &str) -> Rig {
        let server = RecordingServer::start().await.unwrap();
        let base = format!("{}/v1", server.base_url());
        Rig {
            target: Target::new("openai", &base, model),
            server,
            adapter: openai_adapter(
                Flavor::OpenAi,
                ScriptedDialer::with(Err(UpstreamFault {
                    kind: FaultKind::Connect,
                    sent: false,
                })),
            ),
            creds: bearer(),
        }
    }

    async fn azure(model: &str) -> Rig {
        let rig = Rig::new(model).await;
        Rig {
            target: Target::new("azure", &rig.server.base_url(), model),
            adapter: openai_adapter(
                Flavor::Azure,
                ScriptedDialer::with(Err(UpstreamFault {
                    kind: FaultKind::Connect,
                    sent: false,
                })),
            ),
            ..rig
        }
    }
}

fn part(field: &str, name: &str, data: &'static [u8]) -> UploadPart {
    UploadPart {
        field: field.to_owned(),
        filename: Some(name.to_owned()),
        content_type: Some("application/octet-stream".to_owned()),
        body: futures_util::stream::once(std::future::ready(Ok(Bytes::from_static(data)))).boxed(),
    }
}

fn one_image() -> Value {
    json!({"created": 1, "data": [{"b64_json": "aGk="}]})
}

async fn drain<C>(
    outcome: Outcome<impl Sized, C>,
) -> Vec<Result<StreamItem<C>, litellm_ports::provider::UpstreamError>> {
    match outcome {
        Outcome::Stream(items) => items.collect().await,
        Outcome::Complete(..) => panic!("a response, not a stream"),
    }
}

#[tokio::test]
async fn images_generate_builds_json_with_the_deployments_model_and_reads_token_usage() {
    let rig = Rig::new("gpt-image-1").await;
    rig.server.queue(Reply::json(
        200,
        &json!({"created": 1, "data": [{"b64_json": "aGk="}],
            "usage": {"input_tokens": 50, "output_tokens": 1056, "total_tokens": 1106,
                "input_tokens_details": {"text_tokens": 10, "image_tokens": 40}}}),
    ));
    let view = rig.target.view();
    let span = tracing::Span::none();
    let request: images::GenerateRequest = serde_json::from_value(json!({
        "model": "the-clients-group", "prompt": "a cat", "n": 1, "size": "1024x1024", "quality": "low"
    }))
    .unwrap();
    let Outcome::Complete(response, usage) = rig
        .adapter
        .generate(call(request, &view, &rig.creds, &span))
        .await
        .unwrap()
    else {
        panic!("a response");
    };
    assert_eq!(response.data.len(), 1);
    assert_eq!(
        (
            usage.input_uncached,
            usage.image_in,
            usage.image_out,
            usage.requests
        ),
        (10, 40, 1056, 1)
    );
    let sent = &rig.server.requests()[0];
    assert_eq!(sent.path, "/v1/images/generations");
    assert_eq!(
        sent.json(),
        json!({"model": "gpt-image-1", "prompt": "a cat", "n": 1,
               "size": "1024x1024", "quality": "low"})
    );
    assert_eq!(sent.header("accept"), Some("application/json"));
}

#[tokio::test]
async fn images_generate_stream_frames_partials_and_ends_with_the_final_usage() {
    let rig = Rig::new("gpt-image-1").await;
    let partial = json!({"type": "image_generation.partial_image", "partial_image_index": 0, "b64_json": "AA=="});
    let completed = json!({"type": "image_generation.completed", "b64_json": "BB==",
        "usage": {"input_tokens": 7, "output_tokens": 100, "input_tokens_details": {"text_tokens": 7}}});
    rig.server
        .queue(Reply::sse(&[&partial.to_string(), &completed.to_string()]));
    let view = rig.target.view();
    let span = tracing::Span::none();
    let request: images::GenerateRequest = serde_json::from_value(json!({
        "model": "g", "prompt": "a cat", "stream": true, "partial_images": 1
    }))
    .unwrap();
    let outcome = rig
        .adapter
        .generate(call(request, &view, &rig.creds, &span))
        .await
        .unwrap();
    let items = drain(outcome).await;
    assert_eq!(items.len(), 3);
    assert!(matches!(
        items[0].as_ref().unwrap(),
        StreamItem::Event(ImageStreamEvent::Partial(event)) if event.partial_image_index == Some(0)
    ));
    assert!(matches!(
        items[1].as_ref().unwrap(),
        StreamItem::Event(ImageStreamEvent::Completed(_))
    ));
    let StreamItem::Usage(usage) = items[2].as_ref().unwrap() else {
        panic!("the stream ends with its usage");
    };
    assert_eq!((usage.input_uncached, usage.image_out), (7, 100));
    let sent = &rig.server.requests()[0];
    assert_eq!(sent.header("accept"), Some("text/event-stream"));
    assert_eq!(sent.json()["stream"], json!(true));
}

#[tokio::test]
async fn an_image_stream_cut_before_its_final_event_ends_with_an_error() {
    let rig = Rig::new("gpt-image-1").await;
    let partial = json!({"type": "image_generation.partial_image", "partial_image_index": 0, "b64_json": "AA=="});
    rig.server.queue(Reply::sse(&[&partial.to_string()]));
    let view = rig.target.view();
    let span = tracing::Span::none();
    let request: images::GenerateRequest =
        serde_json::from_value(json!({"model": "g", "prompt": "p", "stream": true})).unwrap();
    let outcome = rig
        .adapter
        .generate(call(request, &view, &rig.creds, &span))
        .await
        .unwrap();
    let items = drain(outcome).await;
    assert_eq!(items.len(), 2);
    assert!(items[0].is_ok());
    let cut = items[1].as_ref().unwrap_err();
    assert_eq!(cut.class, UpstreamErrorClass::Connection);
    assert!(cut.sent);
}

#[tokio::test]
async fn images_edit_builds_multipart_with_files_and_fields() {
    let rig = Rig::new("gpt-image-1").await;
    rig.server.queue(Reply::json(200, &one_image()));
    let view = rig.target.view();
    let span = tracing::Span::none();
    let fields: images::EditRequest = serde_json::from_value(json!({
        "model": "the-clients-group", "prompt": "add a hat", "n": 2, "size": "1024x1024"
    }))
    .unwrap();
    let request = Upload {
        fields,
        files: vec![
            part("image[]", "a.png", b"PNGA"),
            part("image[]", "b.png", b"PNGB"),
            part("mask", "m.png", b"MASK"),
        ],
    };
    let outcome = rig
        .adapter
        .edit(call(request, &view, &rig.creds, &span))
        .await
        .unwrap();
    assert!(matches!(outcome, Outcome::Complete(..)));
    let sent = &rig.server.requests()[0];
    assert_eq!(sent.path, "/v1/images/edits");
    let body = sent.text();
    for expected in [
        "name=\"model\"\r\n\r\ngpt-image-1\r\n",
        "name=\"prompt\"\r\n\r\nadd a hat\r\n",
        "name=\"n\"\r\n\r\n2\r\n",
        "name=\"image[]\"; filename=\"a.png\"",
        "name=\"image[]\"; filename=\"b.png\"",
        "name=\"mask\"; filename=\"m.png\"",
    ] {
        assert!(body.contains(expected), "{expected}");
    }
    assert!(!body.contains("the-clients-group"));
}

#[tokio::test]
async fn images_edit_and_variation_refuse_a_part_they_do_not_know() {
    let rig = Rig::new("gpt-image-1").await;
    let view = rig.target.view();
    let span = tracing::Span::none();
    let edit = Upload {
        fields: serde_json::from_value::<images::EditRequest>(json!({"model": "m", "prompt": "p"}))
            .unwrap(),
        files: vec![part("file", "a.png", b"x")],
    };
    let refused = rig
        .adapter
        .edit(call(edit, &view, &rig.creds, &span))
        .await
        .err()
        .unwrap();
    assert_eq!(refused.class, UpstreamErrorClass::BadRequest);
    let variation = Upload {
        fields: serde_json::from_value::<images::VariationRequest>(json!({})).unwrap(),
        files: vec![part("image", "a.png", b"x"), part("image", "b.png", b"y")],
    };
    let refused = rig
        .adapter
        .variation(call(variation, &view, &rig.creds, &span))
        .await
        .unwrap_err();
    assert_eq!(refused.class, UpstreamErrorClass::BadRequest);
    assert!(rig.server.requests().is_empty());
}

#[tokio::test]
async fn images_variation_leaves_an_absent_model_absent() {
    let rig = Rig::new("dall-e-2").await;
    rig.server.queue(Reply::json(200, &one_image()));
    let view = rig.target.view();
    let span = tracing::Span::none();
    let request = Upload {
        fields: serde_json::from_value::<images::VariationRequest>(json!({"n": 1})).unwrap(),
        files: vec![part("image", "a.png", b"PNG")],
    };
    rig.adapter
        .variation(call(request, &view, &rig.creds, &span))
        .await
        .unwrap();
    let sent = &rig.server.requests()[0];
    assert_eq!(sent.path, "/v1/images/variations");
    assert!(!sent.text().contains("name=\"model\""));
}

fn transcription(fields: Value) -> Upload<audio::TranscriptionRequest> {
    Upload {
        fields: serde_json::from_value(fields).unwrap(),
        files: vec![part("file", "a.wav", b"RIFF")],
    }
}

#[tokio::test]
async fn audio_transcribe_builds_multipart_and_reads_duration_and_token_usage() {
    let rig = Rig::new("whisper-1").await;
    rig.server.queue(Reply::json(
        200,
        &json!({"text": "hello", "usage": {"type": "duration", "seconds": 61.5}}),
    ));
    rig.server.queue(Reply::json(
        200,
        &json!({"text": "hello", "usage": {"type": "tokens", "input_tokens": 30,
            "output_tokens": 5, "total_tokens": 35,
            "input_token_details": {"text_tokens": 4, "audio_tokens": 26}}}),
    ));
    let view = rig.target.view();
    let span = tracing::Span::none();
    let fields = json!({"model": "the-clients-group", "language": "en",
        "timestamp_granularities": ["word", "segment"], "response_format": "verbose_json"});
    let Outcome::Complete(response, usage) = rig
        .adapter
        .transcribe(call(
            transcription(fields.clone()),
            &view,
            &rig.creds,
            &span,
        ))
        .await
        .unwrap()
    else {
        panic!("a response");
    };
    assert_eq!(response.text, "hello");
    let seconds = usage.service.get(&ServiceUnit::AudioInSeconds).unwrap();
    assert_eq!(seconds.value(), Decimal::new(615, 1));
    let Outcome::Complete(_, tokens) = rig
        .adapter
        .transcribe(call(transcription(fields), &view, &rig.creds, &span))
        .await
        .unwrap()
    else {
        panic!("a response");
    };
    assert_eq!(
        (tokens.input_uncached, tokens.audio_in, tokens.output_text),
        (4, 26, 5)
    );
    let body = rig.server.requests()[0].text();
    assert_eq!(rig.server.requests()[0].path, "/v1/audio/transcriptions");
    for expected in [
        "name=\"model\"\r\n\r\nwhisper-1\r\n",
        "name=\"language\"\r\n\r\nen\r\n",
        "name=\"timestamp_granularities[]\"\r\n\r\nword\r\n",
        "name=\"timestamp_granularities[]\"\r\n\r\nsegment\r\n",
        "name=\"file\"; filename=\"a.wav\"",
    ] {
        assert!(body.contains(expected), "{expected}");
    }
}

#[tokio::test]
async fn audio_transcribe_stream_ends_with_the_done_events_usage() {
    let rig = Rig::new("gpt-4o-transcribe").await;
    let delta = json!({"type": "transcript.text.delta", "delta": "hel"});
    let done = json!({"type": "transcript.text.done", "text": "hello",
        "usage": {"type": "tokens", "input_tokens": 12, "output_tokens": 3, "total_tokens": 15}});
    rig.server
        .queue(Reply::sse(&[&delta.to_string(), &done.to_string()]));
    let view = rig.target.view();
    let span = tracing::Span::none();
    let outcome = rig
        .adapter
        .transcribe(call(
            transcription(json!({"model": "g", "stream": true})),
            &view,
            &rig.creds,
            &span,
        ))
        .await
        .unwrap();
    let items = drain(outcome).await;
    assert_eq!(items.len(), 3);
    let StreamItem::Usage(usage) = items[2].as_ref().unwrap() else {
        panic!("usage last");
    };
    assert_eq!((usage.audio_in, usage.output_text), (12, 3));
    assert!(
        rig.server.requests()[0]
            .text()
            .contains("name=\"stream\"\r\n\r\ntrue\r\n")
    );
}

#[tokio::test]
async fn audio_translate_posts_to_translations() {
    let rig = Rig::new("whisper-1").await;
    rig.server
        .queue(Reply::json(200, &json!({"text": "bonjour"})));
    let view = rig.target.view();
    let span = tracing::Span::none();
    let request = Upload {
        fields: serde_json::from_value::<audio::TranslationRequest>(json!({"model": "m"})).unwrap(),
        files: vec![part("file", "a.wav", b"RIFF")],
    };
    let (response, usage) = rig
        .adapter
        .translate(call(request, &view, &rig.creds, &span))
        .await
        .unwrap();
    assert_eq!(response.text, "bonjour");
    assert_eq!(usage.requests, 1);
    assert_eq!(rig.server.requests()[0].path, "/v1/audio/translations");
    assert!(
        rig.server.requests()[0]
            .text()
            .contains("name=\"model\"\r\n\r\nwhisper-1\r\n"),
        "the upstream model is the deployment's, not the client's"
    );
}

fn speech(extra: Value) -> audio::SpeechRequest {
    let mut fields = json!({"model": "the-clients-group", "input": "hello", "voice": "alloy"});
    fields
        .as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    serde_json::from_value(fields).unwrap()
}

#[tokio::test]
async fn audio_speech_answers_with_the_audio_bytes() {
    let rig = Rig::new("tts-1").await;
    rig.server.queue(Reply::bytes("audio/mpeg", b"\xff\xfbID3"));
    let view = rig.target.view();
    let span = tracing::Span::none();
    let Outcome::Complete(audio, _) = rig
        .adapter
        .speech(call(
            speech(json!({"response_format": "mp3"})),
            &view,
            &rig.creds,
            &span,
        ))
        .await
        .unwrap()
    else {
        panic!("the whole audio");
    };
    assert_eq!(audio.as_ref(), b"\xff\xfbID3");
    let sent = &rig.server.requests()[0];
    assert_eq!(sent.path, "/v1/audio/speech");
    assert_eq!(
        sent.json(),
        json!({"model": "tts-1", "input": "hello", "voice": "alloy", "response_format": "mp3"})
    );
}

#[tokio::test]
async fn audio_speech_sse_frames_events_and_ends_with_the_done_usage() {
    let rig = Rig::new("gpt-4o-mini-tts").await;
    let delta = json!({"type": "speech.audio.delta", "audio": "AAAA"});
    let done = json!({"type": "speech.audio.done",
        "usage": {"input_tokens": 9, "output_tokens": 200, "total_tokens": 209}});
    rig.server
        .queue(Reply::sse(&[&delta.to_string(), &done.to_string()]));
    let view = rig.target.view();
    let span = tracing::Span::none();
    let outcome = rig
        .adapter
        .speech(call(
            speech(json!({"stream_format": "sse"})),
            &view,
            &rig.creds,
            &span,
        ))
        .await
        .unwrap();
    let items = drain(outcome).await;
    assert_eq!(items.len(), 3);
    let StreamItem::Event(first) = items[0].as_ref().unwrap() else {
        panic!("event");
    };
    assert_eq!(serde_json::from_slice::<Value>(first).unwrap(), delta);
    let StreamItem::Usage(usage) = items[2].as_ref().unwrap() else {
        panic!("usage last");
    };
    assert_eq!((usage.input_uncached, usage.audio_out), (9, 200));
}

#[tokio::test]
async fn moderations_builds_the_input_array_on_the_deployments_model() {
    let rig = Rig::new("omni-moderation-latest").await;
    rig.server.queue(Reply::json(
        200,
        &json!({"id": "modr-1", "model": "omni-moderation-latest", "results": []}),
    ));
    let view = rig.target.view();
    let span = tracing::Span::none();
    let request: moderations::Request = serde_json::from_value(json!({
        "model": "the-clients-group",
        "input": [{"type": "text", "text": "hi"}, {"type": "image_url", "image_url": {"url": "data:image/png;base64,AA=="}}]
    }))
    .unwrap();
    let (response, usage) = rig
        .adapter
        .moderate(call(request, &view, &rig.creds, &span))
        .await
        .unwrap();
    assert_eq!(response.id, "modr-1");
    assert_eq!(usage.requests, 1);
    let sent = &rig.server.requests()[0];
    assert_eq!(sent.path, "/v1/moderations");
    assert_eq!(sent.json()["model"], json!("omni-moderation-latest"));
    assert_eq!(sent.json()["input"][1]["type"], json!("image_url"));
}

fn video_id(rig: &Rig, id: &str, status: &str) {
    rig.server.queue(Reply::json(
        200,
        &json!({"id": id, "status": status, "seconds": "8", "size": "1280x720"}),
    ));
}

#[tokio::test]
async fn video_submit_poll_and_content_build_expected_requests() {
    let rig = Rig::new("sora-2").await;
    video_id(&rig, "video_1", "queued");
    video_id(&rig, "video_2", "queued");
    video_id(&rig, "video_3", "queued");
    video_id(&rig, "video_4", "queued");
    let view = rig.target.view();
    let span = tracing::Span::none();
    let create: video::CreateRequest = serde_json::from_value(json!({
        "model": "the-clients-group", "prompt": "waves", "seconds": "8", "size": "1280x720"
    }))
    .unwrap();
    let job = rig
        .adapter
        .submit(call(VideoRequest::Create(create), &view, &rig.creds, &span))
        .await
        .unwrap();
    assert_eq!(job.expose(), "video_1");
    let source = ProviderResourceRef::new("video_src");
    let remix: video::RemixRequest =
        serde_json::from_value(json!({"prompt": "more waves"})).unwrap();
    rig.adapter
        .submit(call(
            VideoRequest::Remix {
                source: source.clone(),
                request: remix,
            },
            &view,
            &rig.creds,
            &span,
        ))
        .await
        .unwrap();
    let edit: video::EditRequest = serde_json::from_value(json!({
        "prompt": "darker", "video": {"id": "the-clients-video-id"}
    }))
    .unwrap();
    rig.adapter
        .submit(call(
            VideoRequest::Edit {
                source: source.clone(),
                request: edit,
            },
            &view,
            &rig.creds,
            &span,
        ))
        .await
        .unwrap();
    let extend: video::ExtensionRequest = serde_json::from_value(json!({
        "prompt": "continue", "video": {"id": "the-clients-video-id"}, "seconds": "4"
    }))
    .unwrap();
    rig.adapter
        .submit(call(
            VideoRequest::Extend {
                source,
                request: extend,
            },
            &view,
            &rig.creds,
            &span,
        ))
        .await
        .unwrap();
    let requests = rig.server.requests();
    assert_eq!(requests[0].path, "/v1/videos");
    assert_eq!(
        requests[0].json(),
        json!({"model": "sora-2", "prompt": "waves", "seconds": "8", "size": "1280x720"})
    );
    assert_eq!(requests[1].path, "/v1/videos/video_src/remix");
    assert_eq!(requests[2].path, "/v1/videos/edits");
    assert_eq!(requests[2].json()["video"]["id"], json!("video_src"));
    assert_eq!(requests[3].path, "/v1/videos/extensions");
    assert_eq!(requests[3].json()["video"]["id"], json!("video_src"));
    assert_eq!(requests[3].json()["seconds"], json!("4"));
}

#[tokio::test]
async fn video_poll_content_finalize_and_cancel() {
    let rig = Rig::new("sora-2").await;
    let view = rig.target.view();
    let job = ProviderJobRef::new("video_1");
    video_id(&rig, "video_1", "completed");
    let polled = VideoProvider::poll(&rig.adapter, &view, &rig.creds, &job)
        .await
        .unwrap();
    let litellm_ports::provider::JobPoll::Terminal(
        status,
        litellm_ports::provider::JobTerminal::Completed,
    ) = polled
    else {
        panic!("completed is terminal");
    };
    let usage: Usage = VideoProvider::finalize(&rig.adapter, &view, &rig.creds, &job, &status)
        .await
        .unwrap();
    let seconds: Decimal = usage
        .service
        .iter()
        .find_map(|(unit, quantity)| {
            matches!(unit, ServiceUnit::VideoOutSeconds { resolution } if resolution.as_str() == "720p")
                .then(|| quantity.value())
        })
        .unwrap();
    assert_eq!(seconds, Decimal::from(8));
    rig.server.queue(Reply::bytes("video/mp4", b"MP4DATA"));
    let mut content = VideoProvider::content_on(&rig.adapter, &view, &rig.creds, &job)
        .await
        .unwrap();
    let mut got = Vec::new();
    while let Some(chunk) = content.next().await {
        got.extend_from_slice(&chunk.unwrap());
    }
    assert_eq!(got, b"MP4DATA");
    assert_eq!(rig.server.requests()[1].path, "/v1/videos/video_1/content");
    let cancelled = VideoProvider::cancel(&rig.adapter, &view, &rig.creds, &job)
        .await
        .unwrap_err();
    assert_eq!(
        (cancelled.class, cancelled.status, cancelled.sent),
        (UpstreamErrorClass::BadRequest, Some(501), false)
    );
    assert_eq!(rig.server.requests().len(), 2);
}

fn frozen(body: MediaBody) -> FrozenRequest {
    FrozenRequest {
        priced_at: jiff::Timestamp::UNIX_EPOCH,
        body: FrozenBody::Media(body),
        raw: Bytes::new(),
        input_tokens: None,
        n: 1,
        has_images: false,
        image_count: 0,
        tool_schema_bytes: 0,
        streaming: false,
    }
}

fn audio_file(bytes: usize, seconds: Option<u32>) -> StagedFile {
    StagedFile {
        field: "file".to_owned(),
        filename: Some("a.wav".to_owned()),
        content_type: None,
        data: Bytes::from(vec![0u8; bytes]),
        duration_seconds: seconds.map(Decimal::from),
        dimensions: None,
    }
}

fn transcription_body(file: StagedFile) -> MediaBody {
    MediaBody::Transcription(Staged {
        fields: serde_json::from_value(json!({"model": "whisper-1"})).unwrap(),
        files: vec![file],
    })
}

fn bound_amount(
    rig: &Rig,
    view: &DeploymentView<'_>,
    body: MediaBody,
) -> Result<Decimal, Unboundable> {
    rig.adapter
        .bound(view, &frozen(body), &price())
        .map(|bound| bound.amount.amount())
}

#[tokio::test]
async fn the_transcription_bound_scales_with_the_header_duration_and_falls_back_to_the_bytes() {
    let rig = Rig::new("whisper-1").await;
    let view = rig.target.view();
    let short = bound_amount(
        &rig,
        &view,
        transcription_body(audio_file(1_000_000, Some(120))),
    )
    .unwrap();
    let long = bound_amount(
        &rig,
        &view,
        transcription_body(audio_file(2_000_000, Some(240))),
    )
    .unwrap();
    assert!(short > Decimal::ZERO);
    assert_eq!(long, short * Decimal::from(2));
    let by_bytes =
        bound_amount(&rig, &view, transcription_body(audio_file(120_000, None))).unwrap();
    assert_eq!(by_bytes, short);
}

#[tokio::test]
async fn the_speech_bound_scales_with_the_characters() {
    let rig = Rig::new("tts-1").await;
    let view = rig.target.view();
    let of = |text: &str| MediaBody::Speech(speech(json!({"input": text, "model": "tts-1"})));
    let small = bound_amount(&rig, &view, of(&"a".repeat(100))).unwrap();
    let large = bound_amount(&rig, &view, of(&"é".repeat(300))).unwrap();
    assert!(small > Decimal::ZERO);
    assert_eq!(large, small * Decimal::from(3));
}

#[tokio::test]
async fn a_free_moderation_has_a_zero_bound_and_other_bodies_are_not_served() {
    let rig = Rig::new("omni-moderation-latest").await;
    let view = rig.target.view();
    let moderation: moderations::Request = serde_json::from_value(json!({"input": "hi"})).unwrap();
    assert_eq!(
        bound_amount(&rig, &view, MediaBody::Moderations(moderation)).unwrap(),
        Decimal::ZERO
    );
    let chat = FrozenRequest {
        priced_at: jiff::Timestamp::UNIX_EPOCH,
        body: FrozenBody::Chat(
            serde_json::from_value(json!({"model": "m", "messages": []})).unwrap(),
        ),
        ..frozen(transcription_body(audio_file(1, None)))
    };
    let refused = rig.adapter.bound(&view, &chat, &price()).unwrap_err();
    assert_eq!(refused.reason, "protocol_not_served");
}

#[tokio::test]
async fn an_image_bound_is_never_a_silent_zero() {
    let rig = Rig::new("gpt-image-1").await;
    let view = rig.target.view();
    let request: images::GenerateRequest = serde_json::from_value(json!({
        "model": "gpt-image-1", "prompt": "p", "n": 2, "size": "1024x1024", "quality": "low"
    }))
    .unwrap();
    if let Ok(amount) = bound_amount(&rig, &view, MediaBody::ImageGeneration(request)) {
        assert!(amount > Decimal::ZERO);
    }
}

/// The output tokens OpenAI states for one image, by quality and then by [`STATED_SIZES`]
/// (https://developers.openai.com/api/docs/guides/image-generation, looked up 2027-01-02).
type Stated = (&'static str, [u64; 3]);
const STATED_SIZES: [&str; 3] = ["1024x1024", "1024x1536", "1536x1024"];
const STATED_EARLIER: [Stated; 3] = [
    ("low", [272, 408, 400]),
    ("medium", [1056, 1584, 1568]),
    ("high", [4160, 6240, 6208]),
];
const STATED_2: [Stated; 3] = [
    ("low", [196, 158, 158]),
    ("medium", [1756, 1372, 1372]),
    ("high", [7024, 5488, 5488]),
];
const STATED_2_5: [Stated; 5] = [
    ("low", [196, 158, 158]),
    ("medium", [439, 343, 343]),
    ("high", [1756, 1372, 1372]),
    ("xhigh", [3122, 2459, 2459]),
    ("max", [7024, 5488, 5488]),
];

/// The bound of an image call whose prompt counts 10 tokens: an edit of `files`, or a generation
/// when there are none. The error is the reason the bound is refused for.
fn image_bound(rig: &Rig, files: &[StagedFile], wanted: &Value) -> Result<Decimal, &'static str> {
    let mut fields = json!({"model": "client", "prompt": "a cat"});
    fields
        .as_object_mut()
        .unwrap()
        .extend(wanted.as_object().unwrap().clone());
    let body = if files.is_empty() {
        MediaBody::ImageGeneration(serde_json::from_value(fields).unwrap())
    } else {
        MediaBody::ImageEdit(Staged {
            fields: serde_json::from_value(fields).unwrap(),
            files: files.to_vec(),
        })
    };
    let request = FrozenRequest {
        input_tokens: Some(10),
        ..frozen(body)
    };
    rig.adapter
        .bound(&rig.target.view(), &request, &price())
        .map(|bound| bound.amount.amount())
        .map_err(|refused| refused.reason)
}

/// `tokens` at `rate` dollars per million.
fn per_million(tokens: u64, rate: i64) -> Decimal {
    Decimal::from(tokens) * Decimal::from(rate) / Decimal::from(1_000_000)
}

fn picture(dimensions: Option<(u32, u32)>) -> StagedFile {
    StagedFile {
        field: "image".to_owned(),
        dimensions,
        ..audio_file(1, None)
    }
}

#[tokio::test]
async fn an_image_is_bound_at_the_tokens_openai_states_for_its_size_and_quality() {
    let tables: [(&str, i64, i64, &[Stated]); 6] = [
        ("gpt-image-1", 5, 40, &STATED_EARLIER),
        ("gpt-image-1-mini", 2, 8, &STATED_EARLIER),
        ("gpt-image-2", 5, 30, &STATED_2),
        ("gpt-image-2-2026-04-21", 5, 30, &STATED_2),
        ("gpt-image-2.5-flare", 5, 30, &STATED_2_5),
        ("gpt-image-2.5-sunburst", 5, 30, &STATED_2_5),
    ];
    for (model, text, image, stated) in tables {
        for rig in [Rig::new(model).await, Rig::azure(model).await] {
            for (quality, by_size) in stated {
                for (size, tokens) in STATED_SIZES.into_iter().zip(*by_size) {
                    let wanted = json!({"size": size, "quality": quality});
                    assert_eq!(
                        image_bound(&rig, &[], &wanted),
                        Ok(per_million(10, text) + per_million(tokens, image)),
                        "{} {model} {quality} {size}",
                        rig.target.row.provider
                    );
                }
            }
        }
    }
}

#[tokio::test]
async fn what_an_image_request_leaves_open_is_bound_at_the_most_it_may_cost() {
    for (model, rate, wanted, tokens) in [
        ("gpt-image-1", 40, json!({}), 6240),
        (
            "gpt-image-1",
            40,
            json!({"size": "auto", "quality": "auto"}),
            6240,
        ),
        ("gpt-image-1", 40, json!({"size": "1024x1024"}), 4160),
        ("gpt-image-1", 40, json!({"quality": "low"}), 408),
        // 2880x2880 has the most pixels gpt-image-2 paints, and no other shape costs as much.
        ("gpt-image-2", 30, json!({}), 23_719),
        ("gpt-image-2", 30, json!({"size": "1024x1024"}), 7024),
        ("gpt-image-2", 30, json!({"quality": "low"}), 659),
        // Each image comes with its own partial images, 100 tokens apiece.
        (
            "gpt-image-2",
            30,
            json!({"size": "1024x1024", "quality": "low", "n": 2, "partial_images": 3}),
            2 * (196 + 3 * 100),
        ),
    ] {
        let rig = Rig::new(model).await;
        assert_eq!(
            image_bound(&rig, &[], &wanted),
            Ok(per_million(10, 5) + per_million(tokens, rate)),
            "{model} {wanted}"
        );
    }
}

#[tokio::test]
async fn an_image_edit_is_bound_by_the_images_it_reads_too() {
    let rig = Rig::new("gpt-image-1").await;
    let wanted = json!({"size": "1024x1024", "quality": "low"});
    let painted = per_million(10, 5) + per_million(272, 40);
    // One 512-pixel tile for the square, two for the other, both at high input fidelity.
    let (square, wide) = (65 + 129 + 6240, 65 + 2 * 129 + 6240);
    let files = [
        picture(Some((1024, 1024))),
        picture(Some((1536, 1024))),
    ];
    assert_eq!(
        image_bound(&rig, &files[..1], &wanted),
        Ok(painted + per_million(square, 10))
    );
    assert_eq!(
        image_bound(&rig, &files, &wanted),
        Ok(painted + per_million(square + wide, 10))
    );
    assert_eq!(
        image_bound(&rig, &[picture(None)], &wanted),
        Err("unreadable_image_size")
    );
}

#[tokio::test]
async fn an_image_no_document_states_the_tokens_of_is_refused() {
    for (model, wanted, reason) in [
        // It bills the text it writes as well.
        ("gpt-image-1.5", json!({}), "price_missing"),
        (
            "gpt-image-1",
            json!({"size": "512x512"}),
            "size_or_quality_not_listed",
        ),
        (
            "gpt-image-2",
            json!({"quality": "max"}),
            "size_or_quality_not_listed",
        ),
        // An edge that is no multiple of 16, one above 3840, a shape above 3:1, too few pixels.
        (
            "gpt-image-2",
            json!({"size": "1000x1000"}),
            "size_or_quality_not_listed",
        ),
        (
            "gpt-image-2",
            json!({"size": "3856x2048"}),
            "size_or_quality_not_listed",
        ),
        (
            "gpt-image-2",
            json!({"size": "3200x1024"}),
            "size_or_quality_not_listed",
        ),
        (
            "gpt-image-2",
            json!({"size": "512x512"}),
            "size_or_quality_not_listed",
        ),
        (
            "gpt-image-2.5-flare",
            json!({"output_format": "gif"}),
            "frames_not_listed",
        ),
    ] {
        let rig = Rig::new(model).await;
        assert_eq!(
            image_bound(&rig, &[], &wanted),
            Err(reason),
            "{model} {wanted}"
        );
    }
}

#[tokio::test]
async fn a_call_without_credentials_sends_nothing_and_the_secret_never_reaches_an_error() {
    let rig = Rig::new("tts-1").await;
    let view = rig.target.view();
    let span = tracing::Span::none();
    let refused = rig
        .adapter
        .speech(call(
            speech(json!({})),
            &view,
            &ResolvedCredentials::None,
            &span,
        ))
        .await
        .err()
        .unwrap();
    assert_eq!(refused.class, UpstreamErrorClass::Auth);
    assert!(!refused.sent);
    assert!(rig.server.requests().is_empty());
    assert!(!format!("{refused:?}").contains(SECRET));
}

fn staged(
    field: &str,
    name: &str,
    content_type: &str,
    data: &'static [u8],
) -> litellm_ports::media::StagedFile {
    litellm_ports::media::StagedFile {
        field: field.to_owned(),
        filename: Some(name.to_owned()),
        content_type: Some(content_type.to_owned()),
        data: Bytes::from_static(data),
        duration_seconds: None,
        dimensions: None,
    }
}

#[tokio::test]
async fn video_character_upload_sends_the_name_and_the_clip_under_the_endpoints_field_names() {
    let rig = Rig::new("sora-2").await;
    rig.server.queue(Reply::json(
        200,
        &json!({"id": "char_1", "object": "character", "created_at": 1, "name": "hero"}),
    ));
    rig.server.queue(Reply::json(
        200,
        &json!({"id": "char_1", "object": "character", "created_at": 1, "name": "hero"}),
    ));
    let view = rig.target.view();
    let span = tracing::Span::none();
    // The staged file carries the field name the client wrote; the adapter names the part.
    let clip = staged(
        "whatever-the-client-wrote",
        "hero.mp4",
        "video/mp4",
        b"CLIPBYTES\x00\x01\xff",
    );
    let job = rig
        .adapter
        .submit(call(
            VideoRequest::Character {
                name: "hero".to_owned(),
                clip,
            },
            &view,
            &rig.creds,
            &span,
        ))
        .await
        .unwrap();
    assert_eq!(job.expose(), "char_1");
    let read = VideoProvider::character_on(&rig.adapter, &view, &rig.creds, &job)
        .await
        .unwrap();
    assert_eq!(read.name, "hero");
    let requests = rig.server.requests();
    assert_eq!(requests[0].path, "/v1/videos/characters");
    let body = requests[0].text();
    assert!(body.contains("name=\"name\"\r\n\r\nhero\r\n"), "{body}");
    assert!(
        body.contains(
            "name=\"video\"; filename=\"hero.mp4\"\r\nContent-Type: video/mp4\r\n\r\nCLIPBYTES"
        ),
        "{body}"
    );
    assert!(!body.contains("whatever-the-client-wrote"));
    assert_eq!(body.matches("Content-Disposition").count(), 2, "{body}");
    assert_eq!(requests[1].path, "/v1/videos/characters/char_1");
}

#[tokio::test]
async fn video_input_reference_upload_keeps_field_content_type_and_bytes() {
    let rig = Rig::new("sora-2").await;
    video_id(&rig, "video_1", "queued");
    let view = rig.target.view();
    let span = tracing::Span::none();
    let create: video::CreateRequest = serde_json::from_value(json!({
        "model": "the-clients-group", "prompt": "waves", "seconds": "8", "size": "1280x720"
    }))
    .unwrap();
    rig.adapter
        .submit(call(
            VideoRequest::CreateFromReference {
                request: create,
                reference: staged(
                    "input_reference",
                    "ref.png",
                    "image/png",
                    b"\x89PNG\r\n\x1a\nDATA",
                ),
            },
            &view,
            &rig.creds,
            &span,
        ))
        .await
        .unwrap();
    let sent = &rig.server.requests()[0];
    assert_eq!(sent.path, "/v1/videos");
    let body = sent.text();
    for expected in [
        "name=\"model\"\r\n\r\nsora-2\r\n",
        "name=\"prompt\"\r\n\r\nwaves\r\n",
        "name=\"seconds\"\r\n\r\n8\r\n",
        "name=\"size\"\r\n\r\n1280x720\r\n",
        "name=\"input_reference\"; filename=\"ref.png\"\r\nContent-Type: image/png\r\n\r\n",
    ] {
        assert!(body.contains(expected), "{expected}");
    }
    let png: &[u8] = b"\x89PNG\r\n\x1a\nDATA";
    assert!(
        sent.body.windows(png.len()).any(|window| window == png),
        "the bytes arrive intact"
    );
    assert!(!body.contains("the-clients-group"));
    assert_eq!(body.matches("Content-Disposition").count(), 5, "{body}");
}

#[tokio::test]
async fn video_input_reference_refuses_a_field_beyond_the_allowlist_before_sending() {
    let rig = Rig::new("sora-2").await;
    let view = rig.target.view();
    let span = tracing::Span::none();
    let create: video::CreateRequest = serde_json::from_value(json!({
        "model": "m", "prompt": "waves", "x_injected": "1"
    }))
    .unwrap();
    let refused = rig
        .adapter
        .submit(call(
            VideoRequest::CreateFromReference {
                request: create,
                reference: staged("input_reference", "ref.png", "image/png", b"x"),
            },
            &view,
            &rig.creds,
            &span,
        ))
        .await
        .unwrap_err();
    assert_eq!(refused.class, UpstreamErrorClass::BadRequest);
    assert!(!refused.sent);
    assert!(rig.server.requests().is_empty(), "nothing was sent");
}
