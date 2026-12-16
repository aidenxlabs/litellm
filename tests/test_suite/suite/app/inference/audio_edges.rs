//! The audio endpoints' own answers (design §8.18.3 A table, A.3.13.6): a `mock` control
//! answers transcription, translation and speech in their shapes, a mocked speech stream is the
//! audio delta and the closing usage event, the speech audio survives its JSON form, and the
//! speech gate refuses a stream format it does not know.

use bytes::Bytes;
use litellm_app::inference::audio::container_duration;
use litellm_app::inference::{
    CallEndpoint, SpeechAudio, SpeechEndpoint, TranscriptionEndpoint, TranslationEndpoint,
};
use litellm_domain::controls::MockControls;
use litellm_domain::router::UpstreamErrorClass;
use litellm_domain::router::commit::EventKind;
use litellm_ports::media::Staged;
use litellm_protocol::audio::{SpeechRequest, TranscriptionRequest, TranslationRequest};
use rust_decimal::Decimal;
use serde_json::{Value, json};

use super::images::config;

fn canned(text: &str) -> MockControls {
    MockControls {
        response: Some(text.to_owned()),
        ..MockControls::default()
    }
}

fn transcription() -> Staged<TranscriptionRequest> {
    Staged {
        fields: serde_json::from_value(json!({ "model": "whisper-1", "prompt": "names" })).unwrap(),
        files: Vec::new(),
    }
}

fn translation() -> Staged<TranslationRequest> {
    Staged {
        fields: serde_json::from_value(json!({ "model": "whisper-1" })).unwrap(),
        files: Vec::new(),
    }
}

fn speech(extra: Value) -> SpeechRequest {
    let mut body = json!({ "model": "tts-1", "input": "hello there", "voice": "alloy" });
    body.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    serde_json::from_value(body).unwrap()
}

#[test]
fn transcription_and_translation_mocks_answer_the_canned_text_or_the_default() {
    let answered =
        TranscriptionEndpoint::mock_response(&transcription(), "whisper-1", &canned("hi"), "i", 1)
            .unwrap();
    assert_eq!(answered.text, "hi");
    let default = TranscriptionEndpoint::mock_response(
        &transcription(),
        "whisper-1",
        &MockControls::default(),
        "i",
        1,
    )
    .unwrap();
    assert_eq!(default.text, "This is a mock response");

    let translated =
        TranslationEndpoint::mock_response(&translation(), "whisper-1", &canned("bonjour"), "i", 1)
            .unwrap();
    assert_eq!(translated.text, "bonjour");
    let default = TranslationEndpoint::mock_response(
        &translation(),
        "whisper-1",
        &MockControls::default(),
        "i",
        1,
    )
    .unwrap();
    assert_eq!(default.text, "This is a mock response");
}

#[test]
fn a_mocked_transcription_stream_is_one_delta_and_the_done_event_with_zero_usage() {
    let events = TranscriptionEndpoint::mock_chunks("whisper-1", &canned("hello"), "i", 1).unwrap();
    assert_eq!(events.len(), 2);
    assert_eq!(TranscriptionEndpoint::kind(&events[0]), EventKind::Content);
    assert_eq!(TranscriptionEndpoint::kind(&events[1]), EventKind::Usage);
    assert_eq!(
        TranscriptionEndpoint::event_name(&events[0]).as_deref(),
        Some("transcript.text.delta")
    );
    assert_eq!(
        TranscriptionEndpoint::event_name(&events[1]).as_deref(),
        Some("transcript.text.done")
    );
    let mut text = String::new();
    for event in &events {
        TranscriptionEndpoint::generated_text(event, &mut text);
    }
    assert_eq!(text, "hello", "only the delta carries generated text");
    assert_eq!(events[1].text.as_deref(), Some("hello"));
    assert_eq!(TranscriptionEndpoint::observed_input(&events[1]), Some(0));
    assert_eq!(TranscriptionEndpoint::observed_input(&events[0]), None);
    assert!(TranscriptionEndpoint::requested_usage(&transcription()));
    let kept = TranscriptionEndpoint::strip_usage(events[1].clone()).unwrap();
    assert!(
        kept.usage.is_some(),
        "the usage of a transcript always goes out"
    );
    let default =
        TranscriptionEndpoint::mock_chunks("whisper-1", &MockControls::default(), "i", 1).unwrap();
    assert_eq!(default[0].delta.as_deref(), Some("This is a mock response"));
}

#[test]
fn transcription_events_outside_the_text_ones_are_errors_or_meta() {
    let event = |kind: &str| -> litellm_protocol::audio::TranscriptEvent {
        serde_json::from_value(json!({ "type": kind })).unwrap()
    };
    assert_eq!(
        TranscriptionEndpoint::kind(&event("transcript.text.segment")),
        EventKind::Content
    );
    assert_eq!(
        TranscriptionEndpoint::kind(&event("error")),
        EventKind::Error
    );
    assert_eq!(
        TranscriptionEndpoint::kind(&event("transcript.something_new")),
        EventKind::Meta
    );
}

#[test]
fn transcription_and_translation_accessors_read_the_fields_the_client_sent() {
    let transcribed = transcription();
    assert_eq!(TranscriptionEndpoint::model(&transcribed), "whisper-1");
    assert_eq!(TranscriptionEndpoint::n(&transcribed), 1);
    assert!(!TranscriptionEndpoint::stream(&transcribed));
    assert!(TranscriptionEndpoint::prefix_messages(&transcribed).is_empty());
    assert_eq!(TranscriptionEndpoint::estimate_text(&transcribed), "names");

    let translated = translation();
    assert_eq!(TranslationEndpoint::model(&translated), "whisper-1");
    assert_eq!(TranslationEndpoint::n(&translated), 1);
    assert!(TranslationEndpoint::prefix_messages(&translated).is_empty());
    assert!(TranslationEndpoint::estimate_text(&translated).is_empty());
}

#[test]
fn a_mocked_speech_answers_empty_mpeg_audio_and_a_two_event_stream() {
    let audio =
        SpeechEndpoint::mock_response(&speech(json!({})), "tts-1", &canned("x"), "i", 1).unwrap();
    assert_eq!(audio.content_type, "audio/mpeg");
    assert!(audio.data.is_empty());
    assert_eq!(
        SpeechEndpoint::raw_body(&audio),
        Some(("audio/mpeg".to_owned(), Bytes::new()))
    );

    let events = SpeechEndpoint::mock_chunks("tts-1", &MockControls::default(), "i", 1).unwrap();
    assert_eq!(events.len(), 2);
    assert_eq!(SpeechEndpoint::kind(&events[0]), EventKind::Content);
    assert_eq!(SpeechEndpoint::kind(&events[1]), EventKind::Usage);
    assert_eq!(
        SpeechEndpoint::event_name(&events[0]).as_deref(),
        Some("speech.audio.delta")
    );
    assert_eq!(
        SpeechEndpoint::event_name(&events[1]).as_deref(),
        Some("speech.audio.done")
    );
    assert_eq!(
        serde_json::to_value(&events[1]).unwrap()["usage"]["total_tokens"],
        0
    );
    assert_eq!(
        SpeechEndpoint::in_band_error_class(&events[0]),
        UpstreamErrorClass::Server
    );
    let mut text = String::new();
    SpeechEndpoint::generated_text(&events[0], &mut text);
    assert!(text.is_empty(), "speech audio is not generated text");
    assert_eq!(SpeechEndpoint::observed_input(&events[1]), None);
    assert!(SpeechEndpoint::requested_usage(&speech(json!({}))));
    let done = events.into_iter().nth(1).unwrap();
    assert!(SpeechEndpoint::strip_usage(done).is_some());
}

#[test]
fn speech_accessors_and_the_gate_read_the_fields_the_client_sent() {
    let streamed = speech(json!({ "stream_format": "sse" }));
    assert!(SpeechEndpoint::stream(&streamed));
    assert!(!SpeechEndpoint::stream(&speech(
        json!({ "stream_format": "audio" })
    )));
    assert_eq!(SpeechEndpoint::model(&streamed), "tts-1");
    assert_eq!(SpeechEndpoint::n(&streamed), 1);
    assert!(SpeechEndpoint::prefix_messages(&streamed).is_empty());
    assert_eq!(SpeechEndpoint::estimate_text(&streamed), "hello there");

    let cfg = config();
    assert_eq!(
        SpeechEndpoint::check(&speech(json!({ "stream_format": "chunks" })), &cfg),
        Err("`stream_format` must be `audio` or `sse`".to_owned())
    );
    assert_eq!(SpeechEndpoint::check(&streamed, &cfg), Ok(()));
}

#[test]
fn speech_audio_round_trips_through_its_base64_form_and_refuses_bad_base64() {
    let audio = SpeechAudio {
        content_type: "audio/wav".to_owned(),
        data: Bytes::from_static(b"RIFF\x00\x01"),
    };
    let form = serde_json::to_value(&audio).unwrap();
    assert_eq!(
        form,
        json!({ "content_type": "audio/wav", "data": "UklGRgAB" })
    );
    let back: SpeechAudio = serde_json::from_value(form).unwrap();
    assert_eq!(back.content_type, "audio/wav");
    assert_eq!(back.data, audio.data);

    let refused =
        serde_json::from_value::<SpeechAudio>(json!({ "content_type": "audio/wav", "data": "!!" }))
            .unwrap_err();
    assert!(
        refused.to_string().contains("Invalid"),
        "a body that is not base64 is refused: {refused}"
    );
}

fn mp3_frame(header: [u8; 4], len: usize) -> Vec<u8> {
    let mut out = vec![0u8; len];
    out[..4].copy_from_slice(&header);
    out
}

#[test]
fn mp3_durations_read_mpeg2_and_mpeg25_frames_behind_an_id3_tag() {
    // ID3v2 with a footer flag and an empty body, then an MPEG-2 Layer III mono frame at
    // 80 kbit/s and 22.05 kHz, 8000 bytes of audio and an ID3v1 `TAG` trailer.
    let mut tagged = b"ID3\x04\x00\x10\x00\x00\x00\x00".to_vec();
    tagged.extend_from_slice(&[0u8; 10]);
    tagged.extend_from_slice(&mp3_frame([0xFF, 0xF3, 0x90, 0xC0], 8000));
    let mut trailer = b"TAG".to_vec();
    trailer.resize(128, 0);
    tagged.extend_from_slice(&trailer);
    assert_eq!(
        container_duration("mp3", &tagged),
        Some(Decimal::new(8, 1)),
        "8000 bytes at 80 kbit/s, the tag and the trailer left out"
    );

    // MPEG-2.5 Layer III stereo at 64 kbit/s: 8000 bytes are one second.
    assert_eq!(
        container_duration("mpga", &mp3_frame([0xFF, 0xE3, 0x80, 0x00], 8000)),
        Some(Decimal::ONE)
    );
}

#[test]
fn mp3_durations_count_xing_frames_only_when_the_frame_count_is_flagged() {
    // MPEG-1 Layer III mono at 128 kbit/s and 44.1 kHz: the side info is 17 bytes, so the
    // Xing tag sits at offset 21.
    let mut counted = mp3_frame([0xFF, 0xFB, 0x90, 0xC0], 16_000);
    counted[21..25].copy_from_slice(b"Xing");
    counted[25..29].copy_from_slice(&1u32.to_be_bytes());
    counted[29..33].copy_from_slice(&441u32.to_be_bytes());
    assert_eq!(
        container_duration("mp3", &counted),
        Some(Decimal::new(1152, 2)),
        "441 frames of 1152 samples at 44.1 kHz"
    );

    let mut unflagged = mp3_frame([0xFF, 0xFB, 0x90, 0xC0], 16_000);
    unflagged[21..25].copy_from_slice(b"Info");
    assert_eq!(
        container_duration("mp3", &unflagged),
        Some(Decimal::ONE),
        "without a frame count the bitrate decides: 16000 bytes at 128 kbit/s"
    );
}

#[test]
fn container_durations_refuse_headers_that_say_nothing() {
    // A WAVE file whose data chunk comes before any fmt chunk has no byte rate.
    let mut no_format = b"RIFF".to_vec();
    no_format.extend_from_slice(&12u32.to_le_bytes());
    no_format.extend_from_slice(b"WAVEdata");
    no_format.extend_from_slice(&4u32.to_le_bytes());
    no_format.extend_from_slice(&[0, 0, 0, 0]);
    assert_eq!(container_duration("wav", &no_format), None);
    assert_eq!(
        container_duration("wav", b"RIFF\x00\x00\x00\x00WAVE"),
        None,
        "a WAVE header with no chunk at all"
    );

    // An Ogg page whose first packet is neither an Opus nor a Vorbis header.
    let mut foreign_ogg = b"OggS".to_vec();
    foreign_ogg.resize(26, 0);
    foreign_ogg.push(0);
    foreign_ogg.extend_from_slice(b"Speex   header");
    assert_eq!(container_duration("ogg", &foreign_ogg), None);

    assert_eq!(container_duration("mp3", &[0u8; 64]), None);
    assert_eq!(container_duration("aiff", &[0u8; 64]), None);
}
