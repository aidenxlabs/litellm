//! The paths of a RAG ingest past its first refusals (design §8.23.8): a PDF stored as it came or
//! read by OCR into text, what each refusal of the PDF extractor and of the OCR answers, a
//! document fetched from its address, a document whose bytes fail while they are judged, and an
//! upload that fails underneath the ingest.

use std::collections::VecDeque;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::http::{HeaderMap, HeaderValue, header};
use bytes::Bytes;
use futures_util::future::BoxFuture;
use futures_util::stream;
use litellm_app::error::AppError;
use litellm_app::inference::rag::{
    IngestCall, IngestReply, IngestRequest, IngestSource, UploadedBytes,
};
use litellm_app::uploads::{BodyError, BodyStream};
use litellm_ports::documents::DocError;
use litellm_ports::media::{DocumentFetcher, FetchError, FetchScope, FetchedDocument};
use serde_json::{Value, json};

use super::{
    Ingesting, call, document, ingest, ingesting, ingesting_with, locked, options, pdf, text,
};
use crate::app::inference::images::{OCR_MODEL, media_group};
use crate::support::bounded;

const EICAR: &str = "X5O!P%@AP[4\\PZX54(P^)7CC)7}$EICAR-STANDARD-ANTIVIRUS-TEST-FILE!$H+H*";
const BOUNDARY: &str = "ragingestedgeboundary";
/// The `pdf_buffer_limit` of the ingesting world.
const PDF_BUFFER_LIMIT: usize = 64 * 1024 * 1024;

/// A fetcher that answers the documents the test scripts, in order.
struct ScriptedFetcher(Mutex<VecDeque<Result<FetchedDocument, FetchError>>>);

impl ScriptedFetcher {
    fn answering(answers: Vec<Result<FetchedDocument, FetchError>>) -> Arc<ScriptedFetcher> {
        Arc::new(ScriptedFetcher(Mutex::new(answers.into())))
    }
}

impl DocumentFetcher for ScriptedFetcher {
    fn fetch<'a>(
        &'a self,
        _: FetchScope,
        _: &'a url::Url,
        _: u64,
    ) -> BoxFuture<'a, Result<FetchedDocument, FetchError>> {
        let answer = locked(&self.0)
            .pop_front()
            .unwrap_or(Err(FetchError::Failed));
        Box::pin(std::future::ready(answer))
    }
}

fn reason_of(outcome: Result<IngestReply, AppError>) -> String {
    match outcome {
        Err(AppError::InvalidRequest { reason }) => reason,
        other => panic!("expected an invalid request, got {other:?}"),
    }
}

/// The filenames the provider received, in the order it received them.
fn stored_names(w: &Ingesting) -> Vec<Option<String>> {
    locked(&w.provider_files.stored)
        .iter()
        .map(|stored| stored.filename.clone())
        .collect()
}

fn ocr_options(w: &Ingesting, model: &str) -> Value {
    options(&w.store.id, json!({"ocr": {"model": model}}))
}

#[tokio::test]
async fn a_pdf_is_read_by_the_extractor_and_stored_as_it_came() {
    bounded(async {
        let w = ingesting("ingest_pdf_stored", |_| {}).await;
        let data = pdf(10);
        let reply = ingest(
            &w,
            &w.owner,
            options(&w.store.id, json!({})),
            document("report.pdf", "application/pdf", data.clone()),
        )
        .await
        .unwrap();
        assert_eq!(reply.vector_store_id, w.store.id);
        assert_eq!(w.pdf.seen.load(Ordering::SeqCst), 1, "read once");
        let received = w.provider_files.received();
        assert_eq!(received.len(), 2, "on both deployments");
        assert!(received.iter().all(|(_, bytes)| *bytes == data));
        assert_eq!(
            stored_names(&w),
            [Some("report.pdf".to_owned()), Some("report.pdf".to_owned())]
        );
        assert_eq!(locked(&w.v.stub.attached).len(), 1, "attached once");
        w.v.close().await;
    })
    .await;
}

#[tokio::test]
async fn each_refusal_of_the_pdf_extractor_keeps_its_own_status_and_stores_nothing() {
    bounded(async {
        let w = ingesting("ingest_pdf_extractor_refusals", |_| {}).await;
        let attempt = |name: &'static str| {
            ingest(
                &w,
                &w.owner,
                options(&w.store.id, json!({})),
                document(name, "application/pdf", pdf(10)),
            )
        };
        *locked(&w.pdf.answer) = Err(DocError::TooLargeForInline);
        let inline = attempt("inline.pdf").await;
        assert!(
            matches!(
                inline,
                Err(AppError::PdfTooLargeForInlineExtraction { limit_bytes })
                    if limit_bytes == PDF_BUFFER_LIMIT
            ),
            "{inline:?}"
        );
        *locked(&w.pdf.answer) = Err(DocError::TooManyPages);
        assert!(reason_of(attempt("pages.pdf").await).contains("more pages"));
        *locked(&w.pdf.answer) = Err(DocError::TextTooLong);
        assert!(reason_of(attempt("long.pdf").await).contains("more text"));
        *locked(&w.pdf.answer) = Err(DocError::Busy);
        let busy = attempt("busy.pdf").await;
        assert!(
            matches!(
                busy,
                Err(AppError::EdgeRateLimited { retry_after: Some(after) })
                    if after == Duration::from_secs(1)
            ),
            "{busy:?}"
        );
        for failure in [DocError::Timeout, DocError::Failed, DocError::Source] {
            *locked(&w.pdf.answer) = Err(failure);
            let failed = attempt("failed.pdf").await;
            assert!(
                matches!(failed, Err(AppError::Internal(message)) if message == "the PDF could not be read"),
                "{failed:?}"
            );
        }
        assert_eq!(w.pdf.seen.load(Ordering::SeqCst), 7, "every PDF was read");
        assert!(w.provider_files.received().is_empty(), "nothing was stored");
        assert!(locked(&w.v.stub.attached).is_empty());
        w.v.close().await;
    })
    .await;
}

#[tokio::test]
async fn a_pdf_holding_the_eicar_string_is_refused_before_the_extractor_reads_it() {
    bounded(async {
        let w = ingesting("ingest_pdf_eicar", |_| {}).await;
        let mut data = pdf(10);
        data.extend_from_slice(EICAR.as_bytes());
        let refused = ingest(
            &w,
            &w.owner,
            options(&w.store.id, json!({})),
            document("infected.pdf", "application/pdf", data),
        )
        .await;
        assert!(reason_of(refused).contains("EICAR"));
        assert_eq!(w.pdf.seen.load(Ordering::SeqCst), 0);
        assert!(w.provider_files.received().is_empty());
        w.v.close().await;
    })
    .await;
}

#[tokio::test]
async fn a_document_that_is_neither_pdf_nor_text_is_415_and_a_failing_read_is_400() {
    bounded(async {
        let w = ingesting("ingest_unreadable_documents", |_| {}).await;
        let binary = ingest(
            &w,
            &w.owner,
            options(&w.store.id, json!({})),
            document(
                "blob.bin",
                "application/octet-stream",
                vec![0x7f, 0x00, 0x01, 0x02],
            ),
        )
        .await;
        assert!(
            matches!(binary, Err(AppError::UnsupportedMediaType)),
            "{binary:?}"
        );
        let failing: BodyStream = Box::pin(stream::iter([
            Ok(Bytes::from_static(b"the start of a doc")),
            Err(BodyError::Read),
        ]));
        let broken = ingest(
            &w,
            &w.owner,
            options(&w.store.id, json!({})),
            IngestSource::Bytes(UploadedBytes {
                filename: "broken.txt".to_owned(),
                content_type: Some("text/plain".to_owned()),
                body: failing,
                declared_length: None,
            }),
        )
        .await;
        assert_eq!(reason_of(broken), "the document could not be read");
        assert!(w.provider_files.received().is_empty(), "nothing was stored");
        w.v.close().await;
    })
    .await;
}

#[tokio::test]
async fn ocr_is_refused_for_a_text_document_and_for_a_stored_file() {
    bounded(async {
        let w = ingesting("ingest_ocr_misplaced", |_| {}).await;
        let on_text = ingest(
            &w,
            &w.owner,
            ocr_options(&w, "ocr"),
            text("notes.txt", "plain words"),
        )
        .await;
        assert_eq!(reason_of(on_text), "`ocr` applies to PDF documents only");
        let on_file = ingest(
            &w,
            &w.owner,
            ocr_options(&w, "ocr"),
            IngestSource::FileId("file-stored-earlier".to_owned()),
        )
        .await;
        assert_eq!(
            reason_of(on_file),
            "`ocr` reads an uploaded document, not a stored file"
        );
        assert!(w.provider_files.received().is_empty());
        assert!(locked(&w.v.stub.attached).is_empty());
        w.v.close().await;
    })
    .await;
}

#[tokio::test]
async fn a_pdf_read_by_ocr_is_stored_as_its_text_under_the_pdfs_stem() {
    bounded(async {
        let mut w = ingesting("ingest_ocr_text", |_| {}).await;
        media_group(&mut w.v.w.rig, "ocr", OCR_MODEL, 1).await;
        let owner = w.v.w.owner().await;
        *locked(&w.v.w.rig.stub_media.ocr_response) = Some(json!({"pages": [
            {"index": 1, "markdown": "second page"},
            {"index": 0, "markdown": "first page"}
        ]}));
        let scanned = ingest(
            &w,
            &owner,
            ocr_options(&w, "ocr"),
            document("scan.v2.pdf", "application/pdf", pdf(10)),
        )
        .await
        .unwrap();
        assert_eq!(scanned.vector_store_id, w.store.id);
        let unnamed = ingest(
            &w,
            &owner,
            ocr_options(&w, "ocr"),
            document(".pdf", "application/pdf", pdf(10)),
        )
        .await
        .unwrap();
        assert_ne!(unnamed.file_id, scanned.file_id);
        let received = w.provider_files.received();
        assert_eq!(received.len(), 4, "two documents on both deployments");
        assert!(
            received
                .iter()
                .all(|(_, bytes)| bytes.as_slice() == b"first page\n\nsecond page"),
            "the pages are stored in order as text"
        );
        assert_eq!(
            stored_names(&w),
            [
                Some("scan.v2.txt".to_owned()),
                Some("scan.v2.txt".to_owned()),
                Some("document.txt".to_owned()),
                Some("document.txt".to_owned()),
            ]
        );
        assert!(
            locked(&w.provider_files.stored)
                .iter()
                .all(|stored| stored.content_type.as_deref() == Some("text/plain"))
        );
        assert_eq!(locked(&w.v.w.rig.stub_media.seen).ocrs.len(), 2);
        assert_eq!(locked(&w.v.stub.attached).len(), 2);
        w.v.close().await;
    })
    .await;
}

#[tokio::test]
async fn an_ocr_that_reads_no_text_or_names_no_model_stores_nothing() {
    bounded(async {
        let mut w = ingesting("ingest_ocr_failures", |_| {}).await;
        media_group(&mut w.v.w.rig, "ocr", OCR_MODEL, 1).await;
        let owner = w.v.w.owner().await;
        *locked(&w.v.w.rig.stub_media.ocr_response) =
            Some(json!({"pages": [{"index": 0, "markdown": "  \n "}]}));
        let blank = ingest(
            &w,
            &owner,
            ocr_options(&w, "ocr"),
            document("blank.pdf", "application/pdf", pdf(10)),
        )
        .await;
        assert_eq!(reason_of(blank), "the OCR read no text from the document");
        let unknown = ingest(
            &w,
            &owner,
            ocr_options(&w, "no-such-ocr-group"),
            document("scan.pdf", "application/pdf", pdf(10)),
        )
        .await;
        assert!(
            matches!(unknown, Err(AppError::Internal(message)) if message == "the OCR failed"),
            "{unknown:?}"
        );
        assert!(w.provider_files.received().is_empty(), "nothing was stored");
        assert!(locked(&w.v.stub.attached).is_empty());
        w.v.close().await;
    })
    .await;
}

#[tokio::test]
async fn an_ocr_of_a_cancelled_request_is_cancelled_and_stores_nothing() {
    bounded(async {
        let w = ingesting("ingest_ocr_cancelled", |_| {}).await;
        let cancelled = IngestCall {
            request_id: litellm_domain::ids::RequestId::from_ulid(ulid::Ulid::new()),
            cancel: tokio_util::sync::CancellationToken::new(),
        };
        cancelled.cancel.cancel();
        let outcome = w
            .ingest
            .ingest(
                &w.owner,
                cancelled,
                IngestRequest {
                    options: ocr_options(&w, "ocr"),
                    source: document("scan.pdf", "application/pdf", pdf(10)),
                },
            )
            .await;
        assert!(matches!(outcome, Err(AppError::Cancelled)), "{outcome:?}");
        assert!(w.provider_files.received().is_empty());
        w.v.close().await;
    })
    .await;
}

#[tokio::test]
async fn an_ocr_without_time_left_times_out_and_a_document_over_the_ocr_limit_is_413() {
    bounded(async {
        let w = ingesting("ingest_ocr_bounds", |limits| {
            limits.ocr_timeout = Duration::ZERO
        })
        .await;
        let late = ingest(
            &w,
            &w.owner,
            ocr_options(&w, "ocr"),
            document("scan.pdf", "application/pdf", pdf(10)),
        )
        .await;
        assert!(
            matches!(late, Err(AppError::Internal(message)) if message == "the OCR timed out"),
            "{late:?}"
        );
        let ocr_limit: usize = 50 * 1024 * 1024;
        let big = ingest(
            &w,
            &w.owner,
            ocr_options(&w, "ocr"),
            document("big.pdf", "application/pdf", pdf(ocr_limit)),
        )
        .await;
        assert!(
            matches!(big, Err(AppError::PayloadTooLarge { limit_bytes }) if limit_bytes == ocr_limit),
            "{big:?}"
        );
        assert_eq!(w.pdf.seen.load(Ordering::SeqCst), 2, "both were read first");
        assert!(w.provider_files.received().is_empty());
        w.v.close().await;
    })
    .await;
}

#[tokio::test]
async fn a_fetched_document_is_stored_under_the_last_segment_of_its_address() {
    bounded(async {
        let fetched = |body: &'static str| -> Result<FetchedDocument, FetchError> {
            Ok(FetchedDocument {
                content_type: Some("text/plain".to_owned()),
                data: Bytes::from_static(body.as_bytes()),
            })
        };
        let fetcher = ScriptedFetcher::answering(vec![
            fetched("guide text"),
            fetched("root text"),
            Err(FetchError::TooLarge),
            Err(FetchError::Failed),
        ]);
        let w = ingesting_with("ingest_fetched", |_| {}, fetcher).await;
        let from = |url: &str| IngestSource::Url(url.to_owned());
        let guide = ingest(
            &w,
            &w.owner,
            options(&w.store.id, json!({})),
            from("https://docs.example.test/guides/setup.txt"),
        )
        .await
        .unwrap();
        let root = ingest(
            &w,
            &w.owner,
            options(&w.store.id, json!({})),
            from("https://docs.example.test/"),
        )
        .await
        .unwrap();
        assert_ne!(guide.file_id, root.file_id);
        assert_eq!(
            stored_names(&w),
            [
                Some("setup.txt".to_owned()),
                Some("setup.txt".to_owned()),
                Some("document.txt".to_owned()),
                Some("document.txt".to_owned()),
            ]
        );
        let received: Vec<Vec<u8>> = w
            .provider_files
            .received()
            .into_iter()
            .map(|(_, bytes)| bytes)
            .collect();
        assert_eq!(
            received,
            [
                b"guide text".to_vec(),
                b"guide text".to_vec(),
                b"root text".to_vec(),
                b"root text".to_vec(),
            ]
        );
        let too_large = ingest(
            &w,
            &w.owner,
            options(&w.store.id, json!({})),
            from("https://docs.example.test/huge.txt"),
        )
        .await;
        assert!(
            matches!(too_large, Err(AppError::PayloadTooLarge { limit_bytes }) if limit_bytes == PDF_BUFFER_LIMIT),
            "{too_large:?}"
        );
        let failed = ingest(
            &w,
            &w.owner,
            options(&w.store.id, json!({})),
            from("https://docs.example.test/gone.txt"),
        )
        .await;
        assert_eq!(reason_of(failed), "`file_url` could not be fetched");
        assert_eq!(
            locked(&w.v.stub.attached).len(),
            2,
            "the two fetched documents are attached"
        );
        w.v.close().await;
    })
    .await;
}

#[tokio::test]
async fn a_provider_that_refuses_the_upload_fails_the_ingest_and_attaches_nothing() {
    bounded(async {
        let w = ingesting("ingest_upload_refused", |_| {}).await;
        locked(&w.provider_files.refuse_create).insert(w.v.w.deployments[1]);
        let failed = ingest(
            &w,
            &w.owner,
            options(&w.store.id, json!({})),
            text("notes.txt", "hello store"),
        )
        .await;
        assert!(matches!(failed, Err(AppError::Upstream(_))), "{failed:?}");
        assert!(
            locked(&w.v.stub.attached).is_empty(),
            "nothing was attached"
        );
        let files =
            w.v.vs
                .list_files(&w.owner, &w.store.id, None, 100)
                .await
                .unwrap();
        assert!(files.data.is_empty());
        w.v.close().await;
    })
    .await;
}

#[tokio::test]
async fn a_multipart_file_part_cut_short_is_refused_as_a_malformed_upload() {
    bounded(async {
        let w = ingesting("ingest_multipart_cut", |_| {}).await;
        let request = json!({"ingest_options": {"vector_store": {"vector_store_id": w.store.id}}});
        let body = format!(
            "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"request\"\r\n\
             Content-Type: application/json\r\n\r\n{request}\r\n\
             --{BOUNDARY}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"cut.txt\"\r\n\
             Content-Type: text/plain\r\n\r\nhalf of a docu"
        )
        .into_bytes();
        let mut headers = HeaderMap::new();
        headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_str(&format!("multipart/form-data; boundary={BOUNDARY}")).unwrap(),
        );
        headers.insert(header::CONTENT_LENGTH, HeaderValue::from(body.len()));
        let stream: BodyStream = Box::pin(stream::iter([Ok::<Bytes, BodyError>(Bytes::from(
            body,
        ))]));
        let refused = w
            .ingest
            .ingest_multipart(&w.owner, call(), &headers, stream)
            .await;
        assert_eq!(
            reason_of(refused),
            "the body is not a well-formed multipart/form-data upload"
        );
        assert!(w.provider_files.received().is_empty(), "nothing was stored");
        assert!(locked(&w.v.stub.attached).is_empty());
        w.v.close().await;
    })
    .await;
}
