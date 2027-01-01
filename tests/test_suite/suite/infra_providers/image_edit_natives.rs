//! The Black Forest Labs and Recraft image edits ([协调方按推荐裁定 2026-12-07：ruling 142]).
//! Reference behaviour, not recorded: `litellm/llms/black_forest_labs/image_edit/` and
//! `litellm/llms/recraft/image_edit/transformation.py` (git a713ed6bab).

use std::sync::Arc;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use bytes::Bytes;
use futures_util::StreamExt;
use litellm_domain::router::UpstreamErrorClass;
use litellm_domain::usage::{ServiceUnit, Usage};
use litellm_ports::media::{MediaBody, Staged, StagedFile};
use litellm_ports::provider::{
    CostBoundProvider, FrozenBody, ImagesProvider, Outcome, Upload, UploadPart, UpstreamError,
};
use litellm_protocol::images;
use litellm_test_suite::recording_server::Reply;
use rust_decimal::Decimal;
use serde_json::{Value, json};

use super::agent_platforms::prices;
use super::p5_services::{adapter, adapter_priced, frozen};
use super::wire::{SECRET, ServiceRig, Target, call, price};

const PNG_BYTES: &[u8] = b"\x89PNG\r\n\x1a\nfake-but-sniffable";

fn part(field: &str, bytes: &[u8]) -> UploadPart {
    UploadPart {
        field: field.to_owned(),
        filename: Some("a.png".to_owned()),
        content_type: Some("image/png".to_owned()),
        body: futures_util::stream::once(std::future::ready(Ok(Bytes::from(bytes.to_vec()))))
            .boxed(),
    }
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

fn counted(usage: &Usage) -> Decimal {
    usage
        .service
        .iter()
        .filter(|(unit, _)| matches!(unit, ServiceUnit::ImageCount { .. }))
        .map(|(_, quantity)| quantity.value())
        .sum()
}

fn refusal(error: &UpstreamError) -> (UpstreamErrorClass, bool) {
    (error.class, error.sent)
}

pub(super) fn staged(model_fields: Value) -> FrozenBody {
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

fn bfl_submitted(rig: &ServiceRig) {
    rig.server.queue(Reply::json(
        200,
        &json!({"id": "task-1", "polling_url": format!("{}/v1/get_result?id=task-1", rig.server.base_url())}),
    ));
}

#[tokio::test]
async fn black_forest_labs_edit_posts_the_one_image_as_base64_below_the_model_and_polls_until_ready()
 {
    let rig = ServiceRig::new("black_forest_labs", "", "flux-kontext-pro").await;
    bfl_submitted(&rig);
    rig.server
        .queue(Reply::json(200, &json!({"status": "Pending"})));
    rig.server.queue(Reply::json(
        200,
        &json!({"status": "Ready", "result": {"sample": "https://delivery.test/e.png"}}),
    ));
    let (response, usage) = edit(
        &rig,
        vec![part("image", PNG_BYTES)],
        json!({"seed": 7, "aspect_ratio": "1:1", "guidance": 2.5}),
    )
    .await
    .unwrap();
    assert_eq!(
        response.data[0].url.as_deref(),
        Some("https://delivery.test/e.png")
    );
    assert_eq!(counted(&usage), Decimal::ONE);
    assert_eq!(
        usage
            .service
            .get(&ServiceUnit::ImageInCount)
            .map(|quantity| quantity.value()),
        Some(Decimal::ONE)
    );
    let sent = rig.server.requests();
    assert_eq!(sent.len(), 3);
    assert_eq!(
        (sent[0].method.as_str(), sent[0].path.as_str()),
        ("POST", "/v1/flux-kontext-pro")
    );
    assert_eq!(
        sent[0].json(),
        json!({
            "prompt": "make it blue",
            "input_image": STANDARD.encode(PNG_BYTES),
            "output_format": "png",
            "seed": 7,
            "aspect_ratio": "1:1",
            "guidance": 2.5
        })
    );
    for request in &sent {
        assert_eq!(request.header("x-key"), Some(SECRET));
    }
    for polled in &sent[1..] {
        assert_eq!(
            (polled.method.as_str(), polled.path.as_str()),
            ("GET", "/v1/get_result")
        );
    }
}

#[tokio::test]
async fn black_forest_labs_edit_refuses_what_its_wire_cannot_carry_before_sending() {
    let rig = ServiceRig::new("black_forest_labs", "", "flux-kontext-max").await;
    let attempts: Vec<(Vec<UploadPart>, Value)> = vec![
        (
            vec![part("image", PNG_BYTES), part("image", PNG_BYTES)],
            json!({}),
        ),
        (
            vec![part("image[]", PNG_BYTES), part("image[]", PNG_BYTES)],
            json!({}),
        ),
        (
            vec![part("image", PNG_BYTES), part("mask", PNG_BYTES)],
            json!({}),
        ),
        (vec![part("image", PNG_BYTES)], json!({"n": 2})),
        (vec![part("image", PNG_BYTES)], json!({"size": "1024x1024"})),
        (
            vec![part("image", PNG_BYTES)],
            json!({"response_format": "b64_json"}),
        ),
        (vec![part("image", PNG_BYTES)], json!({"quality": "high"})),
        (vec![part("image", PNG_BYTES)], json!({"seed": "seven"})),
        (vec![part("image", PNG_BYTES)], json!({"raw": true})),
        (
            vec![part("image", PNG_BYTES)],
            json!({"image_url": "https://x.test/a.png"}),
        ),
    ];
    for (files, extra) in attempts {
        let error = edit(&rig, files, extra.clone()).await.unwrap_err();
        assert_eq!(
            refusal(&error),
            (UpstreamErrorClass::BadRequest, false),
            "{extra}"
        );
    }
    assert!(rig.server.requests().is_empty());
}

#[tokio::test]
async fn black_forest_labs_edit_refuses_a_model_that_is_not_an_edit_model_before_sending() {
    let rig = ServiceRig::new("black_forest_labs", "", "flux-pro-1.1").await;
    let error = edit(&rig, vec![part("image", PNG_BYTES)], json!({}))
        .await
        .unwrap_err();
    assert_eq!(refusal(&error), (UpstreamErrorClass::BadRequest, false));
    assert!(rig.server.requests().is_empty());
}

#[tokio::test]
async fn black_forest_labs_edit_fails_closed_on_a_moderated_or_failed_task() {
    for (status, class) in [
        ("Content Moderated", UpstreamErrorClass::ContentPolicy),
        ("Failed", UpstreamErrorClass::Server),
    ] {
        let rig = ServiceRig::new("black_forest_labs", "", "flux-pro-1.0-fill").await;
        bfl_submitted(&rig);
        rig.server
            .queue(Reply::json(200, &json!({"status": status})));
        let error = edit(&rig, vec![part("image", PNG_BYTES)], json!({}))
            .await
            .unwrap_err();
        assert_eq!(refusal(&error), (class, true), "{status}");
    }
}

#[tokio::test]
async fn recraft_edit_posts_a_form_with_the_default_strength_and_one_image_part() {
    let rig = ServiceRig::new("recraft", "", "recraftv3").await;
    rig.server.queue(Reply::json(
        200,
        &json!({"created": 1, "data": [{"url": "https://img.recraft.example/e.png"}]}),
    ));
    let (response, usage) = edit(
        &rig,
        vec![part("image", PNG_BYTES)],
        json!({"n": 1, "response_format": "url", "style": "digital_illustration"}),
    )
    .await
    .unwrap();
    assert_eq!(
        response.data[0].url.as_deref(),
        Some("https://img.recraft.example/e.png")
    );
    assert_eq!(counted(&usage), Decimal::ONE);
    let sent = rig.server.requests();
    assert_eq!(sent.len(), 1);
    assert_eq!(
        (sent[0].method.as_str(), sent[0].path.as_str()),
        ("POST", "/v1/images/imageToImage")
    );
    assert_eq!(
        sent[0].header("authorization"),
        Some(format!("Bearer {SECRET}").as_str())
    );
    assert!(
        sent[0]
            .header("content-type")
            .is_some_and(|ct| ct.starts_with("multipart/form-data; boundary="))
    );
    let body = sent[0].text();
    for expected in [
        "name=\"model\"\r\n\r\nrecraftv3\r\n",
        "name=\"prompt\"\r\n\r\nmake it blue\r\n",
        "name=\"strength\"\r\n\r\n0.2\r\n",
        "name=\"n\"\r\n\r\n1\r\n",
        "name=\"response_format\"\r\n\r\nurl\r\n",
        "name=\"style\"\r\n\r\ndigital_illustration\r\n",
        "name=\"image\"; filename=\"a.png\"",
    ] {
        assert!(body.contains(expected), "{expected}");
    }
}

#[tokio::test]
async fn recraft_edit_takes_a_strength_the_request_names() {
    let rig = ServiceRig::new("recraft", "", "recraftv3").await;
    rig.server.queue(Reply::json(
        200,
        &json!({"data": [{"url": "https://img.recraft.example/e.png"}]}),
    ));
    edit(
        &rig,
        vec![part("image", PNG_BYTES)],
        json!({"strength": 0.75}),
    )
    .await
    .unwrap();
    let body = rig.server.requests()[0].text();
    assert!(body.contains("name=\"strength\"\r\n\r\n0.75\r\n"), "{body}");
    assert!(!body.contains("\r\n\r\n0.2\r\n"), "{body}");
}

#[tokio::test]
async fn recraft_edit_refuses_what_its_wire_cannot_carry_before_sending() {
    let rig = ServiceRig::new("recraft", "", "recraftv3").await;
    let attempts: Vec<(Vec<UploadPart>, Value)> = vec![
        (
            vec![part("image", PNG_BYTES), part("image", PNG_BYTES)],
            json!({}),
        ),
        (vec![part("image[]", PNG_BYTES)], json!({})),
        (
            vec![part("image", PNG_BYTES), part("mask", PNG_BYTES)],
            json!({}),
        ),
        (vec![part("image", PNG_BYTES)], json!({"size": "1024x1024"})),
        (vec![part("image", PNG_BYTES)], json!({"strength": 1.5})),
        (vec![part("image", PNG_BYTES)], json!({"strength": "high"})),
        (vec![part("image", PNG_BYTES)], json!({"style": 3})),
        (
            vec![part("image", PNG_BYTES)],
            json!({"response_format": "png"}),
        ),
        (
            vec![part("image", PNG_BYTES)],
            json!({"negative_prompt": "dogs"}),
        ),
    ];
    for (files, extra) in attempts {
        let error = edit(&rig, files, extra.clone()).await.unwrap_err();
        assert_eq!(
            refusal(&error),
            (UpstreamErrorClass::BadRequest, false),
            "{extra}"
        );
    }
    assert!(rig.server.requests().is_empty());
}

/// The catalog's image edit entries price the output image and state no input image rate, while
/// an edit bills its input images too (`bound.rs` `media_units`), so the real catalog refuses the
/// edit at admission; a document that states the input rate, free here, bounds it.
#[test]
fn an_edit_without_an_input_image_rate_is_refused_at_admission_and_a_stated_rate_bounds_it() {
    for (provider, model, rate) in [
        ("black_forest_labs", "flux-kontext-pro", "0.04"),
        ("recraft", "recraftv3", "0.04"),
    ] {
        let target = Target::new(provider, "https://edit.example", model);
        let view = target.view();
        let text = litellm_infra_providers_compat::BUILTIN_SPECS
            .iter()
            .find(|(id, _)| *id == provider)
            .map(|(_, text)| *text)
            .unwrap();
        let refused = adapter(text)
            .bound(&view, &frozen(staged(json!({}))), &price())
            .unwrap_err();
        assert_eq!(refused.reason, "price_missing", "{provider}");
        let mut document = serde_json::Map::new();
        document.insert(
            format!("{provider}/{model}"),
            json!({
                "litellm_provider": provider, "mode": "image_edit",
                "output_cost_per_image": 0.04, "input_cost_per_image": 0.0
            }),
        );
        let priced = adapter_priced(text, Arc::new(prices(Value::Object(document))));
        let bound = priced
            .bound(&view, &frozen(staged(json!({}))), &price())
            .unwrap();
        assert_eq!(
            bound.amount.amount(),
            rate.parse::<Decimal>().unwrap(),
            "{provider}"
        );
    }
}
