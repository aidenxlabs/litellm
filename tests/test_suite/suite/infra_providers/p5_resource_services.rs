//! The generic files and video services of a compat spec (plan P5 Task 10, design §7.4.2,
//! §8.18.3 C and D tables): the requests each port builds from the declared paths, auth,
//! `status_map` and `content_path`, the multipart streaming of an upload, and the refusal of ids
//! that could change a path. The upstream is a recording server whose answers the tests write;
//! shapes follow the OpenAI files and videos references
//! (https://platform.openai.com/docs/api-reference/files and /videos, checked 2026-11-10, doc
//! example, not recorded).

use std::convert::Infallible;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::State;
use bytes::Bytes;
use futures_util::StreamExt;
use litellm_domain::jobs::JobTerminal;
use litellm_domain::router::UpstreamErrorClass;
use litellm_domain::usage::{ServiceUnit, VideoResolution};
use litellm_infra_providers_compat::adapter::CompatAdapter;
use litellm_ports::provider::{
    DeleteOutcome, FilesProvider, JobPoll, ProviderJobRef, ProviderResourceRef,
    ResolvedCredentials, Upload, UploadPart, VideoProvider, VideoRequest,
};
use litellm_protocol::{files, video};
use litellm_test_suite::recording_server::{RecordingServer, Reply};
use litellm_util::secret::SecretValue;
use rust_decimal::Decimal;
use serde_json::{Value, json};
use tokio::sync::Notify;

use super::p5_services::{BASE, adapter};
use super::wire::{SECRET, ServiceRig, Target, call};

const FILES: &str = "\n[services.files]\nunits = \"count\"\n";
const VIDEO: &str = "\n[services.video_create]\nunits = \"seconds\"\nstatus_map = { succeeded = \"completed\", error = \"failed\", timed_out = \"expired\" }\ncontent_path = \"/videos/{id}/download\"\n";

fn text(id: &str, services: &str) -> String {
    BASE.replace("id = \"mistral\"", &format!("id = \"{id}\""))
        .replace(
            "[endpoint.paths]",
            "[endpoint.paths]\nfiles = \"/files\"\nvideos = \"/videos\"",
        )
        .replace(
            "format = \"Bearer {key}\"",
            "format = \"Bearer {key}\"\nstatic_headers = { \"X-Source\" = \"litellm\" }",
        )
        + services
}

struct Rig {
    server: RecordingServer,
    target: Target,
    adapter: CompatAdapter,
    creds: ResolvedCredentials,
}

impl Rig {
    async fn new(services: &str) -> Rig {
        let server = RecordingServer::start().await.unwrap();
        let base = format!("{}/v1", server.base_url());
        let adapter = adapter(&text("acme", services));
        let creds = adapter
            .credentials_for(None, &SecretValue::new(SECRET))
            .unwrap();
        Rig {
            target: Target::new("acme", &base, "sora-upstream"),
            server,
            adapter,
            creds,
        }
    }
}

fn part(field: &str, data: &'static [u8]) -> UploadPart {
    UploadPart {
        field: field.to_owned(),
        filename: Some("train.jsonl".to_owned()),
        content_type: Some("application/jsonl".to_owned()),
        body: futures_util::stream::once(std::future::ready(Ok(Bytes::from_static(data)))).boxed(),
    }
}

fn file_request(purpose: &str) -> files::CreateRequest {
    serde_json::from_value(json!({"purpose": purpose})).unwrap()
}

fn file_reply(id: &str) -> Reply {
    Reply::json(
        200,
        &json!({"id": id, "object": "file", "bytes": 5, "filename": "train.jsonl", "purpose": "batch"}),
    )
}

fn video_reply(id: &str, status: &str, extra: Value) -> Reply {
    let mut body = json!({"id": id, "object": "video", "status": status});
    body.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    Reply::json(200, &body)
}

fn create_video() -> VideoRequest {
    VideoRequest::Create(
        serde_json::from_value(json!({"prompt": "a fox", "model": "group", "seconds": "8"}))
            .unwrap(),
    )
}

#[tokio::test]
async fn files_create_streams_multipart_with_boundary_and_purpose() {
    let rig = Rig::new(FILES).await;
    rig.server.queue(file_reply("file_1"));
    let span = tracing::Span::none();
    let view = rig.target.view();
    let upload = Upload {
        fields: file_request("batch"),
        files: vec![part("file", b"hello rows")],
    };
    let created = rig
        .adapter
        .create_on(call(upload, &view, &rig.creds, &span))
        .await
        .unwrap();
    assert_eq!(created.reference.expose(), "file_1");
    assert_eq!(created.view.purpose.as_deref(), Some("batch"));

    let sent = &rig.server.requests()[0];
    assert_eq!(sent.method, "POST");
    assert_eq!(sent.path, "/v1/files");
    assert_eq!(
        sent.header("authorization"),
        Some(&*format!("Bearer {SECRET}"))
    );
    assert_eq!(sent.header("x-source"), Some("litellm"));
    let content_type = sent.header("content-type").unwrap();
    let boundary = content_type
        .strip_prefix("multipart/form-data; boundary=")
        .unwrap();
    let body = sent.text();
    assert!(body.starts_with(&format!("--{boundary}")));
    assert!(body.contains("name=\"purpose\"\r\n\r\nbatch"));
    assert!(body.contains("name=\"file\"; filename=\"train.jsonl\""));
    assert!(body.contains("hello rows"));
    assert!(body.trim_end().ends_with(&format!("--{boundary}--")));
}

#[tokio::test]
async fn files_create_needs_exactly_one_file_and_sends_nothing_otherwise() {
    let rig = Rig::new(FILES).await;
    let span = tracing::Span::none();
    let view = rig.target.view();
    for files in [
        vec![],
        vec![part("file", b"a"), part("file", b"b")],
        vec![part("attachment", b"a")],
    ] {
        let upload = Upload {
            fields: file_request("batch"),
            files,
        };
        let refused = rig
            .adapter
            .create_on(call(upload, &view, &rig.creds, &span))
            .await
            .unwrap_err();
        assert_eq!(refused.class, UpstreamErrorClass::BadRequest);
        assert!(!refused.sent);
    }
    assert!(rig.server.requests().is_empty());
}

#[tokio::test]
async fn files_get_delete_and_content_use_the_declared_path() {
    let rig = Rig::new(FILES).await;
    let view = rig.target.view();
    let file = ProviderResourceRef::new("file_1");

    rig.server.queue(file_reply("file_1"));
    let got = rig.adapter.get_on(&view, &rig.creds, &file).await.unwrap();
    assert_eq!(got.id, "file_1");

    rig.server
        .queue(Reply::json(200, &json!({"deleted": true})));
    assert_eq!(
        rig.adapter
            .delete_on(&view, &rig.creds, &file)
            .await
            .unwrap(),
        DeleteOutcome::Deleted
    );

    rig.server
        .queue(Reply::bytes("application/jsonl", b"row1\nrow2\n"));
    let mut content = FilesProvider::content_on(&rig.adapter, &view, &rig.creds, &file)
        .await
        .unwrap();
    let mut downloaded = Vec::new();
    while let Some(chunk) = content.next().await {
        downloaded.extend_from_slice(&chunk.unwrap());
    }
    assert_eq!(downloaded, b"row1\nrow2\n");

    let seen: Vec<(String, String)> = rig
        .server
        .requests()
        .into_iter()
        .map(|sent| (sent.method, sent.path))
        .collect();
    assert_eq!(
        seen,
        [
            ("GET".to_owned(), "/v1/files/file_1".to_owned()),
            ("DELETE".to_owned(), "/v1/files/file_1".to_owned()),
            ("GET".to_owned(), "/v1/files/file_1/content".to_owned()),
        ]
    );
}

#[tokio::test]
async fn delete_404_is_reported_as_already_deleted_and_other_failures_are_not() {
    let rig = Rig::new(FILES).await;
    let view = rig.target.view();
    let file = ProviderResourceRef::new("file_gone");
    rig.server.queue(Reply::json(
        404,
        &json!({"error": {"message": "no such file"}}),
    ));
    assert_eq!(
        rig.adapter
            .delete_on(&view, &rig.creds, &file)
            .await
            .unwrap(),
        DeleteOutcome::AlreadyGone
    );
    rig.server
        .queue(Reply::json(500, &json!({"error": {"message": "boom"}})));
    let failed = rig
        .adapter
        .delete_on(&view, &rig.creds, &file)
        .await
        .unwrap_err();
    assert_eq!(failed.status, Some(500));
}

#[tokio::test]
async fn an_id_that_could_change_the_path_is_refused_or_escaped() {
    let rig = Rig::new(FILES).await;
    let view = rig.target.view();
    for id in ["..", ".", ""] {
        let refused = rig
            .adapter
            .get_on(&view, &rig.creds, &ProviderResourceRef::new(id))
            .await
            .unwrap_err();
        assert_eq!(refused.class, UpstreamErrorClass::BadRequest, "{id:?}");
        assert!(!refused.sent);
    }
    assert!(rig.server.requests().is_empty());

    rig.server.queue(file_reply("a/b"));
    rig.adapter
        .get_on(&view, &rig.creds, &ProviderResourceRef::new("a/b?x=1#f"))
        .await
        .unwrap();
    let sent = &rig.server.requests()[0];
    assert_eq!(sent.path, "/v1/files/a%2Fb%3Fx=1%23f");
    assert_eq!(sent.query, None);
}

#[tokio::test]
async fn video_submit_poll_and_content_build_the_declared_requests() {
    let rig = Rig::new(VIDEO).await;
    let span = tracing::Span::none();
    let view = rig.target.view();

    rig.server.queue(video_reply("vid_1", "queued", json!({})));
    let job = rig
        .adapter
        .submit(call(create_video(), &view, &rig.creds, &span))
        .await
        .unwrap();
    assert_eq!(job.expose(), "vid_1");

    rig.server
        .queue(video_reply("vid_1", "running", json!({"progress": 40})));
    let polled = rig.adapter.poll(&view, &rig.creds, &job).await.unwrap();
    assert!(matches!(polled, JobPoll::Running(status) if status.progress == Some(40)));

    rig.server
        .queue(video_reply("vid_1", "succeeded", json!({})));
    let polled = rig.adapter.poll(&view, &rig.creds, &job).await.unwrap();
    assert!(matches!(
        polled,
        JobPoll::Terminal(_, JobTerminal::Completed)
    ));

    rig.server.queue(Reply::bytes("video/mp4", b"mp4-bytes"));
    let mut content = VideoProvider::content_on(&rig.adapter, &view, &rig.creds, &job)
        .await
        .unwrap();
    let mut downloaded = Vec::new();
    while let Some(chunk) = content.next().await {
        downloaded.extend_from_slice(&chunk.unwrap());
    }
    assert_eq!(downloaded, b"mp4-bytes");

    let sent = rig.server.requests();
    assert_eq!(
        sent.iter()
            .map(|r| (r.method.as_str(), r.path.as_str()))
            .collect::<Vec<_>>(),
        [
            ("POST", "/v1/videos"),
            ("GET", "/v1/videos/vid_1"),
            ("GET", "/v1/videos/vid_1"),
            ("GET", "/v1/videos/vid_1/download"),
        ]
    );
    assert_eq!(
        sent[0].json(),
        json!({"prompt": "a fox", "model": "sora-upstream", "seconds": "8"})
    );
    assert_eq!(
        sent[0].header("authorization"),
        Some(&*format!("Bearer {SECRET}"))
    );
    assert_eq!(sent[3].header("accept"), Some("*/*"));
}

#[tokio::test]
async fn video_remix_posts_below_the_source_video() {
    let rig = Rig::new(VIDEO).await;
    let span = tracing::Span::none();
    let view = rig.target.view();
    rig.server.queue(video_reply("vid_2", "queued", json!({})));
    let remix = VideoRequest::Remix {
        source: ProviderResourceRef::new("vid_1"),
        request: serde_json::from_value(json!({"prompt": "make it blue"})).unwrap(),
    };
    let job = rig
        .adapter
        .submit(call(remix, &view, &rig.creds, &span))
        .await
        .unwrap();
    assert_eq!(job.expose(), "vid_2");
    assert_eq!(rig.server.requests()[0].path, "/v1/videos/vid_1/remix");
}

#[tokio::test]
async fn unknown_status_literal_is_kept_and_not_terminal() {
    let rig = Rig::new(VIDEO).await;
    let view = rig.target.view();
    let job = ProviderJobRef::new("vid_1");
    for literal in ["queued", "frobnicating", "completed", "failed"] {
        rig.server.queue(video_reply("vid_1", literal, json!({})));
        let polled = rig.adapter.poll(&view, &rig.creds, &job).await.unwrap();
        let JobPoll::Running(status) = polled else {
            panic!("{literal} is not in the status map and must keep the job running");
        };
        assert_eq!(status.status, literal);
    }
    for (literal, ended) in [
        ("succeeded", JobTerminal::Completed),
        ("error", JobTerminal::Failed),
        ("timed_out", JobTerminal::Expired),
    ] {
        rig.server.queue(video_reply("vid_1", literal, json!({})));
        let polled = rig.adapter.poll(&view, &rig.creds, &job).await.unwrap();
        assert!(
            matches!(polled, JobPoll::Terminal(_, end) if end == ended),
            "{literal}"
        );
    }
}

#[tokio::test]
async fn polling_a_job_the_upstream_no_longer_has_reports_not_found() {
    let rig = Rig::new(VIDEO).await;
    let view = rig.target.view();
    rig.server
        .queue(Reply::json(404, &json!({"error": {"message": "gone"}})));
    let polled = rig
        .adapter
        .poll(&view, &rig.creds, &ProviderJobRef::new("vid_9"))
        .await
        .unwrap();
    assert!(matches!(polled, JobPoll::NotFound));
}

#[tokio::test]
async fn finished_video_is_billed_in_seconds_at_the_tier_of_its_size() {
    let rig = Rig::new(VIDEO).await;
    let view = rig.target.view();
    let job = ProviderJobRef::new("vid_1");
    let status: video::Video = serde_json::from_value(json!({
        "id": "vid_1", "status": "succeeded", "seconds": "8", "size": "1280x720"
    }))
    .unwrap();
    let usage = rig
        .adapter
        .finalize(&view, &rig.creds, &job, &status)
        .await
        .unwrap();
    assert_eq!(usage.requests, 1);
    let unit = ServiceUnit::VideoOutSeconds {
        resolution: VideoResolution::new("720p"),
    };
    assert_eq!(
        usage.service.get(&unit).map(|quantity| quantity.value()),
        Some(Decimal::from(8))
    );
}

#[tokio::test]
async fn cancel_is_refused_without_a_request() {
    let rig = Rig::new(VIDEO).await;
    let view = rig.target.view();
    let refused = rig
        .adapter
        .cancel(&view, &rig.creds, &ProviderJobRef::new("vid_1"))
        .await
        .unwrap_err();
    assert_eq!(refused.status, Some(501));
    assert!(rig.server.requests().is_empty());
}

#[tokio::test]
async fn files_and_video_ports_absent_unless_declared() {
    let ports = |services: &str| adapter(&text("acme", services)).ports();
    let files = ports(FILES);
    assert!(files.families.files.is_some() && files.families.video.is_none());
    let video = ports(VIDEO);
    assert!(video.families.files.is_none() && video.families.video.is_some());
    let neither = ports("");
    assert!(neither.families.files.is_none() && neither.families.video.is_none());
}

#[tokio::test]
async fn resource_ids_never_appear_in_debug_output() {
    let reference = ProviderResourceRef::new("file_secret_id_1");
    let job = ProviderJobRef::new("vid_secret_id_1");
    let rig = Rig::new(FILES).await;
    let view = rig.target.view();
    rig.server.queue(file_reply("file_secret_id_1"));
    let created = rig
        .adapter
        .get_on(&view, &rig.creds, &reference)
        .await
        .unwrap();
    for debug in [
        format!("{reference:?}"),
        format!("{job:?}"),
        format!("{:?}", rig.creds),
    ] {
        assert!(!debug.contains("secret_id_1"), "{debug}");
        assert!(!debug.contains(SECRET), "{debug}");
    }
    assert_eq!(created.id, "file_secret_id_1");
}

/// What the gated files peer sees and the two gates it holds an exchange on.
#[derive(Default)]
struct Gates {
    first_part_arrived: Notify,
    first_part_read: Notify,
    received: Mutex<Vec<u8>>,
}

const FIRST_UPLOAD_PART: &[u8] = b"{\"custom_id\":\"first-row\"}\n";
const LAST_UPLOAD_PART: &[u8] = b"{\"custom_id\":\"last-row\"}\n";
const FIRST_DOWNLOAD_PART: &[u8] = b"downloaded-head;";
const LAST_DOWNLOAD_PART: &[u8] = b"downloaded-tail";
/// How long a gate may stay closed before the test concludes the body was held back whole.
const GATE_WAIT: Duration = Duration::from_secs(10);

/// A local files server for the streaming cases: an upload (`POST`) is read as it arrives and the
/// peer opens `first_part_arrived` as soon as the first part is in, before the rest exists; a
/// download (any other method) writes its first part and the rest only once the test opened
/// `first_part_read`. A side that buffers a whole body waits on a gate that never opens.
struct GatedFilesPeer {
    base: String,
    gates: Arc<Gates>,
    task: tokio::task::JoinHandle<()>,
}

impl GatedFilesPeer {
    async fn start() -> GatedFilesPeer {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let gates = Arc::new(Gates::default());
        let app = axum::Router::new()
            .fallback(gated_files)
            .with_state(Arc::clone(&gates));
        let task = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        GatedFilesPeer {
            base: format!("http://{addr}"),
            gates,
            task,
        }
    }
}

impl Drop for GatedFilesPeer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn gated_files(
    State(gates): State<Arc<Gates>>,
    request: axum::extract::Request,
) -> axum::response::Response {
    if request.method() == http::Method::POST {
        let mut body = request.into_body().into_data_stream();
        let mut seen = Vec::new();
        let mut announced = false;
        while let Some(Ok(chunk)) = body.next().await {
            seen.extend_from_slice(&chunk);
            if !announced
                && seen
                    .windows(FIRST_UPLOAD_PART.len())
                    .any(|window| window == FIRST_UPLOAD_PART)
            {
                gates.first_part_arrived.notify_one();
                announced = true;
            }
        }
        *gates.received.lock().unwrap() = seen;
        let file = json!({"id": "file-streamed", "object": "file", "bytes": null,
            "filename": "rows.jsonl", "purpose": "batch"});
        let mut response = axum::response::Response::new(axum::body::Body::from(file.to_string()));
        response.headers_mut().insert(
            http::header::CONTENT_TYPE,
            http::HeaderValue::from_static("application/json"),
        );
        return response;
    }
    let read = Arc::clone(&gates);
    let head = futures_util::stream::once(std::future::ready(Ok::<Bytes, Infallible>(
        Bytes::from_static(FIRST_DOWNLOAD_PART),
    )));
    let tail = futures_util::stream::once(async move {
        read.first_part_read.notified().await;
        Ok::<Bytes, Infallible>(Bytes::from_static(LAST_DOWNLOAD_PART))
    });
    let mut response =
        axum::response::Response::new(axum::body::Body::from_stream(head.chain(tail)));
    response.headers_mut().insert(
        http::header::CONTENT_TYPE,
        http::HeaderValue::from_static("application/octet-stream"),
    );
    response
}

/// The shipped hosted vLLM spec's files service on `peer` (design §7.4.2, the shared OpenAI-shaped
/// files service at `/v1/files`).
async fn hosted_vllm_files_on(peer: &GatedFilesPeer) -> ServiceRig {
    let mut rig = ServiceRig::new("hosted_vllm", "", "served-model").await;
    rig.target = Target::new("hosted_vllm", &peer.base, "served-model");
    rig
}

/// P5 Task 33c files_upload_and_download_stream_without_buffering, upload side: the last part of
/// the file is produced only after the upstream received the first one, so an upload that read the
/// whole file before sending would never finish.
#[tokio::test]
async fn hosted_vllm_file_upload_reaches_the_upstream_before_the_file_has_ended() {
    let peer = GatedFilesPeer::start().await;
    let rig = hosted_vllm_files_on(&peer).await;
    let arrived = Arc::clone(&peer.gates);
    let first = futures_util::stream::once(std::future::ready(Ok(Bytes::from_static(
        FIRST_UPLOAD_PART,
    ))));
    let last = futures_util::stream::once(async move {
        arrived.first_part_arrived.notified().await;
        Ok(Bytes::from_static(LAST_UPLOAD_PART))
    });
    let upload = Upload {
        fields: file_request("batch"),
        files: vec![UploadPart {
            field: "file".to_owned(),
            filename: Some("rows.jsonl".to_owned()),
            content_type: Some("application/jsonl".to_owned()),
            body: first.chain(last).boxed(),
        }],
    };
    let span = tracing::Span::none();
    let view = rig.target.view();
    let created = tokio::time::timeout(
        GATE_WAIT,
        rig.adapter
            .create_on(call(upload, &view, &rig.creds, &span)),
    )
    .await
    .expect("the upload streamed: the first part reached the upstream before the last existed")
    .unwrap();
    assert_eq!(created.reference.expose(), "file-streamed");
    let received = peer.gates.received.lock().unwrap().clone();
    let text = String::from_utf8(received).unwrap();
    let first_at = text.find("first-row").expect("the first part was sent");
    let last_at = text.find("last-row").expect("the last part was sent");
    assert!(first_at < last_at, "{text}");
}

/// P5 Task 33c files_upload_and_download_stream_without_buffering, download side: the upstream
/// writes the rest of the content only after the client read its first part, so a download that
/// read the whole body before handing it on would never return.
#[tokio::test]
async fn hosted_vllm_file_content_reaches_the_client_before_the_upstream_has_sent_it_all() {
    let peer = GatedFilesPeer::start().await;
    let rig = hosted_vllm_files_on(&peer).await;
    let view = rig.target.view();
    let file = ProviderResourceRef::new("file-streamed");
    let mut content = tokio::time::timeout(
        GATE_WAIT,
        FilesProvider::content_on(&rig.adapter, &view, &rig.creds, &file),
    )
    .await
    .expect("the content opened before the upstream sent the whole body")
    .unwrap();
    let mut downloaded = Vec::new();
    while downloaded.len() < FIRST_DOWNLOAD_PART.len() {
        let chunk = tokio::time::timeout(GATE_WAIT, content.next())
            .await
            .expect("the first part reached the client while the upstream held the rest")
            .expect("the content did not end before its first part")
            .unwrap();
        downloaded.extend_from_slice(&chunk);
    }
    assert_eq!(downloaded, FIRST_DOWNLOAD_PART);
    peer.gates.first_part_read.notify_one();
    while let Some(chunk) = tokio::time::timeout(GATE_WAIT, content.next())
        .await
        .expect("the rest arrived after the first part was read")
    {
        downloaded.extend_from_slice(&chunk.unwrap());
    }
    assert_eq!(
        downloaded,
        [FIRST_DOWNLOAD_PART, LAST_DOWNLOAD_PART].concat()
    );
}
