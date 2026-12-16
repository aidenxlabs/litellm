//! The OCR endpoint's own answer, document gate and page list (design §8.18.3 A table,
//! A.3.13.6): a `mock` control answers no pages, a document that is neither a document nor an
//! image is refused, and a page list with an item that is not a page or a range says nothing.

use litellm_app::inference::ocr::listed_pages;
use litellm_app::inference::{CallEndpoint, OcrEndpoint};
use litellm_domain::controls::MockControls;
use litellm_protocol::ocr::Request;
use serde_json::{Value, json};

use super::images::config;

fn ocr(document: Value) -> Request {
    let body = json!({ "model": "mistral-ocr-latest", "document": document });
    serde_json::from_value(body).unwrap()
}

#[test]
fn a_mocked_ocr_answers_no_pages_and_zero_processed() {
    let pdf = json!({
        "type": "document_url", "document_url": "data:application/pdf;base64,JVBERi0=",
    });
    let answered = OcrEndpoint::mock_response(
        &ocr(pdf),
        "mistral-ocr-latest",
        &MockControls::default(),
        "ocr-1",
        0,
    )
    .unwrap();
    assert!(answered.pages.is_empty());
    assert_eq!(answered.model.as_deref(), Some("mistral-ocr-latest"));
    assert_eq!(
        answered.usage_info.map(|info| info.pages_processed),
        Some(0)
    );
}

#[test]
fn an_ocr_document_of_an_unknown_type_is_refused() {
    let audio = ocr(json!({ "type": "audio_url", "audio_url": "x" }));
    assert_eq!(
        OcrEndpoint::check(&audio, &config()),
        Err("`document` is neither a document nor an image".to_owned())
    );
    assert_eq!(
        OcrEndpoint::check(&ocr(json!({ "image_url": "x" })), &config()),
        Err("`document` is neither a document nor an image".to_owned()),
        "a document without a type"
    );
}

#[test]
fn a_page_list_with_an_item_that_is_not_a_page_or_a_range_says_nothing() {
    assert_eq!(listed_pages(&json!([0, "2-4"])), Some(4));
    assert_eq!(listed_pages(&json!([0, true])), None);
    assert_eq!(listed_pages(&json!([{ "page": 1 }])), None);
    assert_eq!(listed_pages(&json!("1-3")), None, "a page list is an array");
}

#[test]
fn ocr_accessors_read_the_model_and_estimate_no_text() {
    let req = ocr(json!({
        "type": "image_url", "image_url": "data:image/png;base64,iVBORw0KGgo=",
    }));
    assert_eq!(OcrEndpoint::model(&req), "mistral-ocr-latest");
    assert_eq!(OcrEndpoint::n(&req), 1);
    assert!(OcrEndpoint::prefix_messages(&req).is_empty());
    assert!(OcrEndpoint::estimate_text(&req).is_empty());
}
