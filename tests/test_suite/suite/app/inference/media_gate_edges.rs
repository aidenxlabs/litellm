//! The reference gate and the repeated-key gate of the media bodies (design §8.18.2): an inline
//! `data:` URL beside an OCR document names nothing outside the request, and a strict body is read
//! whole, negative and fractional numbers included, before a repeated key refuses it.

use std::num::NonZeroUsize;
use std::time::Duration;

use bytes::Bytes;
use litellm_app::error::AppError;
use litellm_app::inference::{CallEndpoint, InferenceConfig, ModerationsEndpoint, OcrEndpoint};
use litellm_protocol::ocr;
use serde_json::{Value, json};

use super::rerank_ocr::inline_png;
use super::rig::Rig;
use crate::app::admission::e2e::Setup;
use crate::support::bounded;

fn config() -> InferenceConfig {
    InferenceConfig {
        allow_fault_injection: false,
        estimate_tokenizer: "o200k_base",
        plugin_policy_version: 1,
        stream_write_timeout: Duration::from_secs(5),
        embeddings_max_inputs: 2048,
        part_concurrency: NonZeroUsize::MIN,
        part_buffer: NonZeroUsize::MIN,
        settle_retries: 3,
    }
}

fn ocr_request(extra: Value) -> ocr::Request {
    let mut body = json!({"model": "ocr", "document": inline_png()});
    if let (Some(body), Some(extra)) = (body.as_object_mut(), extra.as_object()) {
        body.extend(extra.clone());
    }
    serde_json::from_value(body).unwrap()
}

#[test]
fn an_inline_data_url_beside_an_ocr_document_is_accepted() {
    let inline = ocr_request(json!({"annotation": {"url": "data:image/png;base64,AAAA"}}));
    assert_eq!(OcrEndpoint::check(&inline, &config()), Ok(()));
}

#[test]
fn an_address_beside_an_ocr_document_is_refused() {
    let remote = ocr_request(json!({"annotation": {"url": "https://example.com/a.png"}}));
    let refused = OcrEndpoint::check(&remote, &config()).unwrap_err();
    assert!(refused.contains("`url` is not accepted"), "{refused}");
}

#[tokio::test]
async fn a_strict_body_with_signed_and_fractional_numbers_is_refused_for_a_repeated_key() {
    bounded(async {
        let rig = Rig::open("media_gate_repeated_key", Setup::default()).await;
        let mut inbound = rig.inbound(json!({}), &[]);
        inbound.body = Bytes::from_static(
            br#"{"model": "omni", "input": "x", "offset": -3, "ratio": 0.5,
                 "nested": {"a": 1, "a": 2}}"#,
        );
        let refused = rig.pipeline::<ModerationsEndpoint>().run(inbound).await;
        let Err(AppError::InvalidRequest { reason }) = refused else {
            panic!("a repeated key is refused as an invalid request");
        };
        assert_eq!(reason, "the request body repeats a key");
        rig.close().await;
    })
    .await;
}
