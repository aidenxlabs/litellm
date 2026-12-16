//! The unknown-key gate over the content kinds the other gate tests leave out (user ruling 122,
//! design §7.2): chat video, audio, file and document parts, Messages document, search result,
//! thinking and server tool blocks, and content that cannot be read as parts at all.

use std::collections::BTreeSet;

use litellm_app::error::AppError;
use litellm_app::inference::extra_gate::screen;
use litellm_app::inference::{CallEndpoint, ChatEndpoint, MessagesEndpoint};
use litellm_domain::router::policy::UnsupportedPolicy;
use litellm_protocol::{chat, messages};
use serde_json::json;

fn sorted(mut keys: Vec<String>) -> Vec<String> {
    keys.sort();
    keys
}

#[test]
fn chat_media_file_and_document_parts_name_their_own_unknown_keys() {
    let req: chat::Request = serde_json::from_value(json!({
        "model": "m",
        "messages": [{"role": "user", "content": [
            {"type": "video_url", "video_url": {"url": "https://example.com/v.mp4", "v_extra": 1},
             "part_extra": 1},
            {"type": "input_audio", "input_audio": {"data": "AAAA", "format": "wav", "a_extra": 1}},
            {"type": "file", "file": {"file_id": "file_1", "f_extra": 1}},
            {"type": "document",
             "source": {"type": "base64", "media_type": "text/plain", "data": "eA=="},
             "d_extra": 1}
        ]}]
    }))
    .unwrap();
    assert_eq!(
        sorted(ChatEndpoint::unknown_keys(&req)),
        [
            "messages.content.d_extra",
            "messages.content.file.f_extra",
            "messages.content.input_audio.a_extra",
            "messages.content.part_extra",
            "messages.content.video_url.v_extra",
        ]
    );
}

#[test]
fn chat_content_that_is_neither_text_nor_parts_is_named_by_its_path() {
    let req: chat::Request = serde_json::from_value(json!({
        "model": "m",
        "messages": [{"role": "user", "content": 5}]
    }))
    .unwrap();
    let keys = ChatEndpoint::unknown_keys(&req);
    assert_eq!(keys, ["messages.content"]);
    let refused = screen(&keys, &BTreeSet::new(), UnsupportedPolicy::Drop).unwrap_err();
    let AppError::InvalidRequest { reason } = refused else {
        panic!("a nested key is refused as an invalid request");
    };
    assert!(
        reason.contains("`messages.content`"),
        "a nested key is refused even under drop: {reason}"
    );
}

#[test]
fn messages_blocks_of_every_typed_kind_name_their_unknown_keys() {
    let req: messages::Request = serde_json::from_value(json!({
        "model": "m",
        "max_tokens": 16,
        "messages": [
            {"role": "user", "content": [
                {"type": "document",
                 "source": {"type": "base64", "media_type": "application/pdf", "data": "eA=="},
                 "doc_extra": 1},
                {"type": "search_result", "source": "https://example.com", "title": "t",
                 "content": [{"type": "text", "text": "x"}], "sr_extra": 1}
            ]},
            {"role": "assistant", "content": [
                {"type": "thinking", "thinking": "hm", "signature": "sig", "th_extra": 1},
                {"type": "redacted_thinking", "data": "zz", "rt_extra": 1},
                {"type": "server_tool_use", "id": "srv_1", "name": "web_search", "input": {},
                 "st_extra": 1},
                {"type": "container_upload", "file_id": "f", "ignored_extra": 1}
            ]}
        ]
    }))
    .unwrap();
    assert_eq!(
        sorted(MessagesEndpoint::unknown_keys(&req)),
        [
            "messages.content.doc_extra",
            "messages.content.rt_extra",
            "messages.content.sr_extra",
            "messages.content.st_extra",
            "messages.content.th_extra",
        ]
    );
}

#[test]
fn messages_content_that_is_not_text_or_blocks_is_named_by_its_path() {
    let req: messages::Request = serde_json::from_value(json!({
        "model": "m",
        "max_tokens": 16,
        "messages": [{"role": "user", "content": 7}]
    }))
    .unwrap();
    assert_eq!(MessagesEndpoint::unknown_keys(&req), ["messages.content"]);
}
