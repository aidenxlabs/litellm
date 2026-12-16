//! The image endpoints' own answers (design §8.18.3 A table, A.3.13.6): a `mock` control
//! answers each endpoint in its shape, a mocked stream is one completed event named for the
//! endpoint, a cut stream settles on the partial images it delivered, and the header reader
//! tolerates JPEG fill bytes and refuses what is not a header it knows.

use litellm_app::inference::images::dimensions;
use litellm_app::inference::{
    CallEndpoint, ImageEditEndpoint, ImageGenerationEndpoint, ImageVariationEndpoint,
};
use litellm_domain::billing::{PartialEvidence, PartialReason, SafetyFactor};
use litellm_domain::controls::MockControls;
use litellm_domain::money::Quantity;
use litellm_domain::router::commit::EventKind;
use litellm_domain::usage::Usage;
use litellm_ports::media::{Staged, image_unit};
use litellm_ports::provider::ImageStreamEvent;
use litellm_protocol::images::{EditRequest, GenerateRequest, PartialImageEvent, VariationRequest};
use serde_json::{Value, json};

use super::images::config;

fn generate(extra: Value) -> GenerateRequest {
    let mut body = json!({ "model": "gpt-image-1", "prompt": "a lighthouse at dusk" });
    body.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    serde_json::from_value(body).unwrap()
}

fn edit(extra: Value) -> Staged<EditRequest> {
    let mut body = json!({ "model": "gpt-image-1", "prompt": "add a boat" });
    body.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    Staged {
        fields: serde_json::from_value(body).unwrap(),
        files: Vec::new(),
    }
}

fn variation(extra: Value) -> Staged<VariationRequest> {
    Staged {
        fields: serde_json::from_value(extra).unwrap(),
        files: Vec::new(),
    }
}

fn evidence(forwarded_output: u64) -> PartialEvidence {
    PartialEvidence {
        observed_input: None,
        forwarded_output,
        safety_factor: SafetyFactor::DEFAULT,
        reason: PartialReason::StreamInterrupted,
    }
}

fn partial_image(kind: &str) -> ImageStreamEvent {
    let event: PartialImageEvent = serde_json::from_value(json!({
        "type": kind, "b64_json": "", "partial_image_index": 0,
    }))
    .unwrap();
    ImageStreamEvent::Partial(event)
}

#[test]
fn image_mocks_answer_one_empty_image_per_requested_image() {
    let mock = MockControls::default();
    let three = ImageGenerationEndpoint::mock_response(
        &generate(json!({ "n": 3 })),
        "gpt-image-1",
        &mock,
        "img-1",
        1_700_000_000,
    )
    .unwrap();
    assert_eq!(three.created, Some(1_700_000_000));
    assert_eq!(three.data.len(), 3);
    assert!(
        three
            .data
            .iter()
            .all(|image| image.b64_json.as_deref() == Some("") && image.url.is_none())
    );
    let one =
        ImageGenerationEndpoint::mock_response(&generate(json!({})), "m", &mock, "i", 7).unwrap();
    assert_eq!(one.data.len(), 1, "no `n` asks for one image");

    let edited =
        ImageEditEndpoint::mock_response(&edit(json!({ "n": 2 })), "m", &mock, "i", 8).unwrap();
    assert_eq!((edited.created, edited.data.len()), (Some(8), 2));

    let varied =
        ImageVariationEndpoint::mock_response(&variation(json!({})), "dall-e-2", &mock, "i", 9)
            .unwrap();
    assert_eq!((varied.created, varied.data.len()), (Some(9), 1));
    let varied = ImageVariationEndpoint::mock_response(
        &variation(json!({ "n": 4 })),
        "dall-e-2",
        &mock,
        "i",
        9,
    )
    .unwrap();
    assert_eq!(varied.data.len(), 4);
}

#[test]
fn a_mocked_image_stream_is_one_completed_event_named_for_the_endpoint() {
    let mock = MockControls::default();
    let generated = ImageGenerationEndpoint::mock_chunks("gpt-image-1", &mock, "i", 1).unwrap();
    assert_eq!(generated.len(), 1);
    let completed = &generated[0];
    assert!(matches!(completed, ImageStreamEvent::Completed(_)));
    assert_eq!(
        ImageGenerationEndpoint::event_name(completed).as_deref(),
        Some("image_generation.completed")
    );
    assert_eq!(ImageGenerationEndpoint::kind(completed), EventKind::Content);
    assert_eq!(
        ImageGenerationEndpoint::forwarded_units(completed),
        0,
        "the completed event is not a partial image"
    );
    assert_eq!(
        serde_json::to_value(completed).unwrap(),
        json!({ "type": "image_generation.completed", "b64_json": "" })
    );

    let edited = ImageEditEndpoint::mock_chunks("gpt-image-1", &mock, "i", 1).unwrap();
    assert_eq!(edited.len(), 1);
    assert_eq!(
        ImageEditEndpoint::event_name(&edited[0]).as_deref(),
        Some("image_edit.completed")
    );
}

#[test]
fn image_stream_chunks_carry_no_text_and_count_partial_images_as_units() {
    let partial = partial_image("image_generation.partial_image");
    assert_eq!(ImageGenerationEndpoint::forwarded_units(&partial), 1);
    assert_eq!(ImageEditEndpoint::forwarded_units(&partial), 1);
    assert_eq!(ImageGenerationEndpoint::kind(&partial), EventKind::Content);
    assert_eq!(
        ImageGenerationEndpoint::event_name(&partial).as_deref(),
        Some("image_generation.partial_image")
    );
    let mut text = String::new();
    ImageGenerationEndpoint::generated_text(&partial, &mut text);
    ImageEditEndpoint::generated_text(&partial, &mut text);
    assert!(text.is_empty(), "an image chunk carries no generated text");
    assert_eq!(ImageGenerationEndpoint::observed_input(&partial), None);
    assert_eq!(ImageEditEndpoint::observed_input(&partial), None);
    assert!(ImageGenerationEndpoint::requested_usage(&generate(json!(
        {}
    ))));
    assert!(ImageEditEndpoint::requested_usage(&edit(json!({}))));
    assert!(ImageGenerationEndpoint::strip_usage(partial.clone()).is_some());
    assert!(ImageEditEndpoint::strip_usage(partial).is_some());
}

#[test]
fn a_cut_image_stream_settles_on_the_partial_images_it_delivered_at_the_requested_tier() {
    let request = generate(json!({ "size": "1024x1024", "quality": "high" }));
    let none = ImageGenerationEndpoint::partial_usage(&request, &evidence(0), 50).unwrap();
    assert_eq!(
        none,
        Usage::estimated(),
        "nothing delivered settles on the estimate"
    );
    let two = ImageGenerationEndpoint::partial_usage(&request, &evidence(2), 50).unwrap();
    assert_eq!(
        two.service
            .get(&image_unit(Some("1024x1024"), Some("high"))),
        Some(&Quantity::from_u64(2))
    );

    let edited = edit(json!({ "size": "1536x1024", "quality": "low" }));
    let one = ImageEditEndpoint::partial_usage(&edited, &evidence(1), 0).unwrap();
    assert_eq!(
        one.service.get(&image_unit(Some("1536x1024"), Some("low"))),
        Some(&Quantity::from_u64(1))
    );
    let open = ImageEditEndpoint::partial_usage(&edit(json!({})), &evidence(3), 0).unwrap();
    assert_eq!(
        open.service.get(&image_unit(None, None)),
        Some(&Quantity::from_u64(3)),
        "a tier left open is billed under `auto`"
    );
}

#[test]
fn image_requests_refuse_zero_images_and_too_many_partial_images() {
    let cfg = config();
    assert_eq!(
        ImageGenerationEndpoint::check(&generate(json!({ "n": 0 })), &cfg),
        Err("`n` must be at least 1".to_owned())
    );
    assert_eq!(
        ImageEditEndpoint::check(&edit(json!({ "n": 0 })), &cfg),
        Err("`n` must be at least 1".to_owned())
    );
    assert_eq!(
        ImageVariationEndpoint::check(&variation(json!({ "n": 0 })), &cfg),
        Err("`n` must be at least 1".to_owned())
    );
    assert_eq!(
        ImageEditEndpoint::check(&edit(json!({ "partial_images": 4 })), &cfg),
        Err("`partial_images` is at most 3".to_owned())
    );
    assert_eq!(
        ImageEditEndpoint::check(&edit(json!({ "n": 2, "partial_images": 3 })), &cfg),
        Ok(())
    );
}

#[test]
fn image_request_accessors_read_the_fields_the_client_sent() {
    let generated = generate(json!({ "n": 2, "stream": true, "user": "u-1" }));
    assert_eq!(ImageGenerationEndpoint::model(&generated), "gpt-image-1");
    assert_eq!(ImageGenerationEndpoint::n(&generated), 2);
    assert!(ImageGenerationEndpoint::stream(&generated));
    assert!(ImageGenerationEndpoint::prefix_messages(&generated).is_empty());
    assert_eq!(
        ImageGenerationEndpoint::estimate_text(&generated),
        "a lighthouse at dusk"
    );

    let edited = edit(json!({ "stream": false }));
    assert_eq!(ImageEditEndpoint::model(&edited), "gpt-image-1");
    assert_eq!(ImageEditEndpoint::n(&edited), 1);
    assert!(!ImageEditEndpoint::stream(&edited));
    assert!(ImageEditEndpoint::prefix_messages(&edited).is_empty());
    assert_eq!(ImageEditEndpoint::estimate_text(&edited), "add a boat");

    let varied = variation(json!({ "n": 3 }));
    assert_eq!(
        ImageVariationEndpoint::model(&varied),
        "dall-e-2",
        "no model is the default"
    );
    assert_eq!(ImageVariationEndpoint::n(&varied), 3);
    assert!(ImageVariationEndpoint::prefix_messages(&varied).is_empty());
    assert!(ImageVariationEndpoint::estimate_text(&varied).is_empty());
    let named = variation(json!({ "model": "dall-e-3" }));
    assert_eq!(ImageVariationEndpoint::model(&named), "dall-e-3");
}

#[test]
fn image_headers_skip_jpeg_fill_bytes_and_refuse_what_they_cannot_read() {
    // SOI, one fill byte, then a baseline SOF0 of 64x32.
    let filled = [
        0xFF, 0xD8, 0xFF, 0xFF, 0xC0, 0x00, 0x11, 0x08, 0x00, 0x20, 0x00, 0x40, 0x03,
    ];
    assert_eq!(dimensions("jpg", &filled), Some((64, 32)));
    // A byte that is not a marker where one must start.
    assert_eq!(dimensions("jpeg", &[0xFF, 0xD8, 0x00, 0xC0]), None);
    // Markers without a frame header up to the end of the data.
    assert_eq!(dimensions("jpg", &[0xFF, 0xD8, 0xFF, 0xD9]), None);

    let mut unknown_webp = b"RIFF".to_vec();
    unknown_webp.extend_from_slice(&[0, 0, 0, 0]);
    unknown_webp.extend_from_slice(b"WEBPXXXX");
    unknown_webp.resize(40, 0);
    assert_eq!(
        dimensions("webp", &unknown_webp),
        None,
        "a webp chunk that is neither VP8, VP8L nor VP8X"
    );
    let mut short_extended = b"RIFF".to_vec();
    short_extended.extend_from_slice(&[0, 0, 0, 0]);
    short_extended.extend_from_slice(b"WEBPVP8X");
    short_extended.resize(26, 0);
    assert_eq!(
        dimensions("webp", &short_extended),
        None,
        "a VP8X header cut before its canvas size"
    );
}
