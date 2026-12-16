//! An `ocr` or `vector_store` section of `ingest_options` that is not an object, and a source
//! that fails while it is inspected (design §8.23.8).

use bytes::Bytes;
use futures_util::{StreamExt, stream};
use litellm_app::error::AppError;
use litellm_app::inference::rag::{inspected, options_of};
use litellm_app::uploads::{BodyError, BodyStream};
use serde_json::json;

#[test]
fn an_ocr_section_that_is_not_an_object_is_refused() {
    for ocr in [json!("ocr-model"), json!(["ocr-model"]), json!(true)] {
        let options = json!({"vector_store": {"vector_store_id": "vs_1"}, "ocr": ocr});
        let Err(AppError::InvalidRequest { reason }) = options_of(&options) else {
            panic!("an ocr section of {ocr} is refused as an invalid request");
        };
        assert!(reason.contains("`ocr` must be an object"), "{reason}");
    }
}

#[test]
fn a_null_vector_store_section_is_refused_as_not_an_object() {
    let options = json!({"vector_store": null});
    let Err(AppError::InvalidRequest { reason }) = options_of(&options) else {
        panic!("a null vector_store section is refused as an invalid request");
    };
    assert_eq!(reason, "`vector_store` must be an object");
}

#[tokio::test]
async fn a_read_error_of_the_source_ends_the_inspected_stream_without_a_refusal() {
    let source: BodyStream = Box::pin(stream::iter([
        Ok(Bytes::from_static(b"first")),
        Err(BodyError::Read),
        Ok(Bytes::from_static(b"never passed on")),
    ]));
    let (body, verdict) = inspected(source, 1 << 20);
    let items: Vec<_> = body.collect().await;
    assert_eq!(items.len(), 2, "the stream ends at the read error");
    assert!(matches!(&items[0], Ok(chunk) if chunk[..] == b"first"[..]));
    assert!(matches!(items[1], Err(BodyError::Read)));
    assert_eq!(
        *verdict.lock().unwrap(),
        None,
        "a read error is not a refusal"
    );
}
