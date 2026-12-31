//! The xai services the shipped spec adds beyond S1 (plan P5 Task 19b, design §7.4.2): batches,
//! video, files and search. Wire facts come from the xAI API documentation (batch API, video
//! generation and managing files pages), checked 2026-11-12, doc examples, not recorded; search
//! follows the Python reference `litellm/llms/xai/search/transformation.py` and the Responses API
//! reference (`max_turns`, `usage.server_side_tool_usage_details.x_search_calls`), read 2026-12-07,
//! not recorded ([协调方按推荐裁定 2026-12-07：ruling 177]).

use bytes::Bytes;
use futures_util::StreamExt;
use litellm_domain::jobs::JobTerminal;
use litellm_domain::router::UpstreamErrorClass;
use litellm_domain::usage::{ServiceTier, ServiceUnit};
use litellm_infra_providers_compat::BUILTIN_SPECS;
use litellm_infra_providers_compat::adapter::CompatAdapter;
use litellm_ports::provider::{
    CancelAck, DeleteOutcome, JobPoll, ProviderJobRef, ProviderResourceRef, ResolvedCredentials,
    Upload, UploadPart, UpstreamError, VideoRequest,
};
use litellm_protocol::{batches, video};
use litellm_test_suite::recording_server::{RecordingServer, Reply};
use litellm_util::secret::SecretValue;
use rust_decimal::Decimal;
use serde_json::{Value, json};

use super::p5_services::adapter;
use super::wire::{SECRET, Target, call};

struct Rig {
    server: RecordingServer,
    target: Target,
    adapter: CompatAdapter,
    creds: ResolvedCredentials,
}

impl Rig {
    async fn new() -> Rig {
        let server = RecordingServer::start().await.unwrap();
        let base = format!("{}/v1", server.base_url());
        let text = BUILTIN_SPECS
            .iter()
            .find(|(spec, _)| *spec == "xai")
            .map(|(_, text)| *text)
            .unwrap();
        let adapter = adapter(text);
        let creds = adapter
            .credentials_for(None, &SecretValue::new(SECRET))
            .unwrap();
        Rig {
            target: Target::new("xai", &base, "grok-imagine-video"),
            server,
            adapter,
            creds,
        }
    }
}

fn unsent(error: &UpstreamError) -> (UpstreamErrorClass, bool) {
    (error.class, error.sent)
}

fn batch_request(extra: Value) -> batches::CreateRequest {
    let mut body = json!({
        "input_file_id": "file-in", "endpoint": "/v1/chat/completions", "completion_window": "24h"
    });
    body.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    serde_json::from_value(body).unwrap()
}

fn state(pending: u64, success: u64, error: u64, cancelled: u64) -> Value {
    json!({
        "batch_id": "b-1", "name": "n", "expires_at": "2026-12-01T00:00:00Z",
        "state": {
            "num_requests": pending + success + error + cancelled, "num_pending": pending,
            "num_success": success, "num_error": error, "num_cancelled": cancelled
        }
    })
}

fn result(id: &str, usage: Value) -> Value {
    json!({
        "batch_request_id": id,
        "batch_result": {"response": {"chat_get_completion": {"usage": usage}}}
    })
}

#[tokio::test]
async fn xai_batch_submit_sends_a_named_batch_over_the_input_file() {
    use litellm_ports::provider::BatchesProvider;
    let rig = Rig::new().await;
    rig.server.queue(Reply::json(200, &state(2, 0, 0, 0)));
    let span = tracing::Span::none();
    let view = rig.target.view();
    let started = rig
        .adapter
        .submit(call(
            batch_request(json!({"model": "client-chosen"})),
            &view,
            &rig.creds,
            &span,
        ))
        .await
        .unwrap();
    assert_eq!(started.expose(), "b-1");
    let sent = &rig.server.requests()[0];
    assert_eq!(
        (sent.method.as_str(), sent.path.as_str()),
        ("POST", "/v1/batches")
    );
    assert_eq!(
        sent.json(),
        json!({"name": "litellm-file-in", "input_file_id": "file-in"})
    );
    assert_eq!(
        sent.header("authorization"),
        Some(&*format!("Bearer {SECRET}"))
    );
}

#[tokio::test]
async fn xai_batch_refuses_what_its_wire_cannot_carry_before_sending() {
    use litellm_ports::provider::BatchesProvider;
    let rig = Rig::new().await;
    let span = tracing::Span::none();
    let view = rig.target.view();
    for extra in [
        json!({"metadata": {"team": "a"}}),
        json!({"output_expires_after": {"anchor": "created_at", "seconds": 3600}}),
        json!({"agent_id": "a"}),
    ] {
        let error = rig
            .adapter
            .submit(call(batch_request(extra), &view, &rig.creds, &span))
            .await
            .unwrap_err();
        assert_eq!(unsent(&error), (UpstreamErrorClass::BadRequest, false));
    }
    assert!(rig.server.requests().is_empty());
}

#[tokio::test]
async fn xai_batch_poll_synthesizes_the_status_from_the_counters() {
    use litellm_ports::provider::BatchesProvider;
    let rig = Rig::new().await;
    let view = rig.target.view();
    let job_ref = ProviderJobRef::new("b-1".to_owned());
    let mut unsettled = state(0, 3, 1, 0);
    unsettled["state"]["num_requests"] = json!(5);
    let mut empty = state(0, 0, 0, 0);
    empty["state"]["num_requests"] = json!(0);
    let mut no_counters = state(0, 1, 0, 0);
    no_counters.as_object_mut().unwrap().remove("state");
    let cases = [
        (state(2, 1, 0, 0), "in_progress", None),
        (unsettled, "in_progress", None),
        (empty, "in_progress", None),
        (no_counters, "in_progress", None),
        (state(0, 3, 1, 0), "completed", Some(JobTerminal::Completed)),
        (state(0, 2, 0, 2), "cancelled", Some(JobTerminal::Cancelled)),
    ];
    for (body, literal, terminal) in cases {
        rig.server.queue(Reply::json(200, &body));
        let polled = rig.adapter.poll(&view, &rig.creds, &job_ref).await.unwrap();
        let status = match (polled, terminal) {
            (JobPoll::Running(status), None) => status,
            (JobPoll::Terminal(status, ended), Some(expected)) => {
                assert_eq!(ended, expected, "{literal}");
                status
            }
            _ => panic!("wrong phase for {body}"),
        };
        assert_eq!(status.status, literal);
    }
    rig.server.queue(Reply::json(200, &state(0, 3, 1, 0)));
    let JobPoll::Terminal(status, _) = rig.adapter.poll(&view, &rig.creds, &job_ref).await.unwrap()
    else {
        panic!("terminal");
    };
    let counts = status.request_counts.unwrap();
    assert_eq!((counts.total, counts.completed, counts.failed), (4, 3, 1));
    assert!(
        rig.server
            .requests()
            .iter()
            .all(|sent| sent.method == "GET" && sent.path == "/v1/batches/b-1")
    );
}

#[tokio::test]
async fn xai_batch_cancel_posts_to_the_colon_cancel_path() {
    use litellm_ports::provider::BatchesProvider;
    let rig = Rig::new().await;
    let view = rig.target.view();
    let job_ref = ProviderJobRef::new("b-1".to_owned());
    rig.server.queue(Reply::json(200, &state(0, 1, 0, 1)));
    assert_eq!(
        rig.adapter
            .cancel(&view, &rig.creds, &job_ref)
            .await
            .unwrap(),
        CancelAck::Accepted
    );
    let sent = &rig.server.requests()[0];
    assert_eq!(
        (sent.method.as_str(), sent.path.as_str()),
        ("POST", "/v1/batches/b-1:cancel")
    );
}

#[tokio::test]
async fn xai_batch_finalize_reads_every_result_page_and_bills_only_tokens() {
    use litellm_ports::provider::BatchesProvider;
    let rig = Rig::new().await;
    let view = rig.target.view();
    rig.server.queue(Reply::json(
        200,
        &json!({
            "results": [
                result("1", json!({"prompt_tokens": 10, "completion_tokens": 4, "cost_in_usd_ticks": 999_999})),
                result("2", json!({"prompt_tokens": 7, "completion_tokens": 3})),
            ],
            "pagination_token": "next-1"
        }),
    ));
    rig.server.queue(Reply::json(
        200,
        &json!({
            "results": [
                {"batch_request_id": "4", "error_message": "bad", "batch_result": null},
                {"batch_request_id": "5", "error_message": "worse",
                 "batch_result": {"response": {"chat_get_completion": {"usage": {"prompt_tokens": 900, "completion_tokens": 900}}}}},
            ]
        }),
    ));
    let status: batches::Batch =
        serde_json::from_value(json!({"id": "b-1", "status": "completed"})).unwrap();
    let usage = rig
        .adapter
        .finalize(
            &view,
            &rig.creds,
            &ProviderJobRef::new("b-1".to_owned()),
            &status,
        )
        .await
        .unwrap();
    assert_eq!(usage.service_tier, ServiceTier::Batch);
    assert_eq!((usage.input_uncached, usage.output_text), (17, 7));
    assert_eq!(usage.requests, 2);
    let queries: Vec<Option<String>> = rig
        .server
        .requests()
        .iter()
        .map(|sent| {
            assert_eq!(sent.path, "/v1/batches/b-1/results");
            sent.query.clone()
        })
        .collect();
    assert_eq!(
        queries,
        [
            Some("limit=100".to_owned()),
            Some("limit=100&pagination_token=next-1".to_owned())
        ]
    );
}

#[tokio::test]
async fn xai_batch_finalize_fails_closed_on_an_unknown_result_shape() {
    use litellm_ports::provider::BatchesProvider;
    let rig = Rig::new().await;
    rig.server
        .queue(Reply::json(200, &json!({"data": [{"id": "x"}]})));
    let status: batches::Batch =
        serde_json::from_value(json!({"id": "b-1", "status": "completed"})).unwrap();
    let view = rig.target.view();
    let error = rig
        .adapter
        .finalize(
            &view,
            &rig.creds,
            &ProviderJobRef::new("b-1".to_owned()),
            &status,
        )
        .await
        .unwrap_err();
    assert_eq!(error.class, UpstreamErrorClass::Server);
}

/// Ruling 207 (audit p5p6 G1): a successful result whose usage is null is not billed as zero
/// tokens; finalize fails like an unknown result shape, so the job stays unsettled.
#[tokio::test]
async fn xai_batch_finalize_fails_closed_on_a_successful_result_without_usage() {
    use litellm_ports::provider::BatchesProvider;
    let rig = Rig::new().await;
    rig.server.queue(Reply::json(
        200,
        &json!({
            "results": [
                result("1", json!({"prompt_tokens": 10, "completion_tokens": 4})),
                result("2", json!(null)),
            ]
        }),
    ));
    let status: batches::Batch =
        serde_json::from_value(json!({"id": "b-1", "status": "completed"})).unwrap();
    let view = rig.target.view();
    let error = rig
        .adapter
        .finalize(
            &view,
            &rig.creds,
            &ProviderJobRef::new("b-1".to_owned()),
            &status,
        )
        .await
        .unwrap_err();
    assert_eq!(error.class, UpstreamErrorClass::Server);
    assert!(
        error.is_batch_usage_unreadable(),
        "the poller alerts on it (ruling 207a)"
    );
}

fn video_request(extra: Value) -> video::CreateRequest {
    let mut body = json!({"prompt": "a fox", "model": "client-chosen"});
    body.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    serde_json::from_value(body).unwrap()
}

#[tokio::test]
async fn xai_video_submit_posts_to_generations_with_the_declared_fields() {
    use litellm_ports::provider::VideoProvider;
    let rig = Rig::new().await;
    rig.server
        .queue(Reply::json(200, &json!({"request_id": "v-1"})));
    let span = tracing::Span::none();
    let view = rig.target.view();
    let request = video_request(json!({"seconds": "8", "size": "1280x720"}));
    let started = rig
        .adapter
        .submit(call(
            VideoRequest::Create(request),
            &view,
            &rig.creds,
            &span,
        ))
        .await
        .unwrap();
    assert_eq!(started.expose(), "v-1");
    let sent = &rig.server.requests()[0];
    assert_eq!(
        (sent.method.as_str(), sent.path.as_str()),
        ("POST", "/v1/videos/generations")
    );
    assert_eq!(
        sent.json(),
        json!({
            "prompt": "a fox", "model": "grok-imagine-video", "duration": 8, "resolution": "720p"
        })
    );
}

#[tokio::test]
async fn xai_video_refuses_what_its_wire_cannot_carry_before_sending() {
    use litellm_ports::provider::VideoProvider;
    let rig = Rig::new().await;
    let span = tracing::Span::none();
    let view = rig.target.view();
    let remix: video::RemixRequest = serde_json::from_value(json!({"prompt": "p"})).unwrap();
    let mut refused = vec![VideoRequest::Remix {
        source: ProviderResourceRef::new("v-0".to_owned()),
        request: remix,
    }];
    refused.extend(
        [
            json!({"seconds": "16"}),
            json!({"seconds": "0"}),
            json!({"seconds": "eight"}),
            json!({"size": "1024x1024"}),
            json!({"size": "big"}),
            json!({"input_reference": "x"}),
        ]
        .map(|extra| VideoRequest::Create(video_request(extra))),
    );
    for request in refused {
        let error = rig
            .adapter
            .submit(call(request, &view, &rig.creds, &span))
            .await
            .unwrap_err();
        assert_eq!(unsent(&error), (UpstreamErrorClass::BadRequest, false));
    }
    assert!(rig.server.requests().is_empty());
}

#[tokio::test]
async fn xai_video_poll_maps_each_status_and_surfaces_the_clip_url_without_fetching_it() {
    use litellm_ports::provider::VideoProvider;
    let rig = Rig::new().await;
    let view = rig.target.view();
    let job_ref = ProviderJobRef::new("v-1".to_owned());
    let done = json!({
        "status": "done", "model": "grok-imagine-video",
        "video": {"url": "https://vidgen.x.ai/a.mp4", "duration": 8, "respect_moderation": true}
    });
    let failed = json!({"status": "failed", "error": {"code": "internal_error", "message": "secret detail"}});
    let cases = [
        (json!({"status": "pending"}), None),
        (done, Some(JobTerminal::Completed)),
        (failed, Some(JobTerminal::Failed)),
        (json!({"status": "expired"}), Some(JobTerminal::Expired)),
    ];
    for (body, terminal) in cases {
        rig.server.queue(Reply::json(200, &body));
        let polled = rig.adapter.poll(&view, &rig.creds, &job_ref).await.unwrap();
        let (status, ended) = match polled {
            JobPoll::Running(status) => (status, None),
            JobPoll::Terminal(status, ended) => (status, Some(ended)),
            JobPoll::NotFound => panic!("found"),
        };
        assert_eq!(ended, terminal, "{body}");
        assert_eq!(status.id, "v-1");
        assert_eq!(status.status, body["status"]);
        match terminal {
            Some(JobTerminal::Completed) => {
                assert_eq!(status.seconds.as_deref(), Some("8"));
                assert_eq!(status.extra["video_url"], "https://vidgen.x.ai/a.mp4");
            }
            Some(JobTerminal::Failed) => {
                assert_eq!(status.extra["error"], json!({"code": "internal_error"}));
                assert_eq!(status.seconds, None);
            }
            _ => assert_eq!(status.seconds, None),
        }
    }
    assert!(
        rig.server
            .requests()
            .iter()
            .all(|sent| sent.method == "GET" && sent.path == "/v1/videos/v-1")
    );
}

#[tokio::test]
async fn xai_video_bills_only_a_finished_clip_and_never_fetches_content() {
    use litellm_ports::provider::VideoProvider;
    let rig = Rig::new().await;
    let view = rig.target.view();
    let job_ref = ProviderJobRef::new("v-1".to_owned());
    let finished: video::Video =
        serde_json::from_value(json!({"id": "v-1", "status": "done", "seconds": "8"})).unwrap();
    let usage = rig
        .adapter
        .finalize(&view, &rig.creds, &job_ref, &finished)
        .await
        .unwrap();
    let billed: Decimal = usage
        .service
        .iter()
        .filter(|(unit, _)| matches!(unit, ServiceUnit::VideoOutSeconds { .. }))
        .map(|(_, quantity)| quantity.value())
        .sum();
    assert_eq!(billed, Decimal::from(8));
    for status in ["failed", "expired"] {
        let ended: video::Video =
            serde_json::from_value(json!({"id": "v-1", "status": status})).unwrap();
        let usage = rig
            .adapter
            .finalize(&view, &rig.creds, &job_ref, &ended)
            .await
            .unwrap();
        assert!(usage.service.is_empty(), "{status}");
    }
    let Err(error) = rig.adapter.content_on(&view, &rig.creds, &job_ref).await else {
        panic!("content refused");
    };
    assert_eq!(unsent(&error), (UpstreamErrorClass::BadRequest, false));
    assert!(rig.server.requests().is_empty());
}

#[tokio::test]
async fn xai_files_upload_and_delete_use_the_files_paths() {
    use litellm_ports::provider::FilesProvider;
    let rig = Rig::new().await;
    rig.server.queue(Reply::json(
        200,
        &json!({
            "id": "file_1", "object": "file", "bytes": 3, "created_at": 1_700_000_000,
            "expires_at": null, "filename": "rows.jsonl", "purpose": "batch"
        }),
    ));
    let span = tracing::Span::none();
    let view = rig.target.view();
    let upload = Upload {
        fields: serde_json::from_value(json!({"purpose": "batch"})).unwrap(),
        files: vec![UploadPart {
            field: "file".to_owned(),
            filename: Some("rows.jsonl".to_owned()),
            content_type: Some("application/jsonl".to_owned()),
            body: futures_util::stream::iter([Ok(Bytes::from_static(b"{}\n"))]).boxed(),
        }],
    };
    let created = rig
        .adapter
        .create_on(call(upload, &view, &rig.creds, &span))
        .await
        .unwrap();
    assert_eq!(created.reference.expose(), "file_1");
    rig.server
        .queue(Reply::json(200, &json!({"id": "file_1", "deleted": true})));
    let file = ProviderResourceRef::new("file_1".to_owned());
    assert_eq!(
        rig.adapter
            .delete_on(&view, &rig.creds, &file)
            .await
            .unwrap(),
        DeleteOutcome::Deleted
    );
    let seen: Vec<(String, String)> = rig
        .server
        .requests()
        .into_iter()
        .map(|sent| (sent.method.clone(), sent.path.clone()))
        .collect();
    assert_eq!(
        seen,
        [
            ("POST".to_owned(), "/v1/files".to_owned()),
            ("DELETE".to_owned(), "/v1/files/file_1".to_owned()),
        ]
    );
}

#[test]
fn the_xai_spec_exposes_the_files_video_batches_and_search_ports() {
    let ports = adapter(
        BUILTIN_SPECS
            .iter()
            .find(|(spec, _)| *spec == "xai")
            .map(|(_, text)| *text)
            .unwrap(),
    )
    .ports();
    assert!(ports.families.files.is_some());
    assert!(ports.families.video.is_some());
    assert!(ports.families.batches.is_some());
    assert!(ports.families.search.is_some());
}

/// [X3]: xAI's server-side tools (web search, X search, code execution, remote MCP) are called as
/// often as the model decides, so the shipped spec declares `server_tools = "unbounded"` and a call
/// that enables one has no upper bound: under a hard budget admission refuses it before it is sent.
/// The same priced call with only a function tool, or none, is bounded, so the refusal is the
/// tool's and not the price's. The catalog entry is inline.
#[test]
fn xai_server_side_tools_are_unboundable_under_hard_budget() {
    use litellm_domain::cost::bound::Unboundable;
    use litellm_ports::provider::{CostBoundProvider, FrozenBody};
    use litellm_protocol::{chat, responses};

    let text = BUILTIN_SPECS
        .iter()
        .find(|(spec, _)| *spec == "xai")
        .map(|(_, text)| *text)
        .unwrap();
    let adapter = super::p5_services::adapter_priced(
        text,
        std::sync::Arc::new(super::agent_platforms::prices(json!({
            "xai/grok-4": {
                "litellm_provider": "xai", "mode": "chat",
                "max_input_tokens": 256_000, "max_output_tokens": 256_000,
                "input_cost_per_token": 0.000_003, "output_cost_per_token": 0.000_015
            }
        }))),
    );
    let target = Target::new("xai", "https://api.grok.com/v1", "grok-4");
    let view = target.view();
    let bound = |body: FrozenBody| {
        adapter.bound(
            &view,
            &super::p5_services::frozen(body),
            &super::wire::price(),
        )
    };
    // Ruling 252 recheck (2026-12-12, design §7.3.8): neither xai cap has stop text, so the output
    // is refused before the server tools are read, and a function-only request is refused too. The
    // spec still declares its server tools unbounded for the day the cap is proven.
    let refused = || Unboundable {
        unit: "output_text",
        reason: "output_cap_not_enforced",
    };
    assert_eq!(
        litellm_infra_providers_compat::spec::ProviderSpec::from_toml(text)
            .unwrap()
            .cost_bound
            .server_tools,
        litellm_infra_providers_compat::spec::ServerTools::Unbounded
    );
    let with_tools = |tools: Value| {
        FrozenBody::Responses(
            serde_json::from_value::<responses::Request>(json!({
                "model": "grok-4", "input": "hi", "max_output_tokens": 100, "tools": tools
            }))
            .unwrap(),
        )
    };
    let chat_with = |extra: Value| {
        let mut body = json!({
            "model": "grok-4", "messages": [{"role": "user", "content": "hi"}],
            "max_completion_tokens": 100
        });
        if let (Some(target), Value::Object(extra)) = (body.as_object_mut(), extra) {
            target.extend(extra);
        }
        FrozenBody::Chat(serde_json::from_value::<chat::Request>(body).unwrap())
    };

    for tool in [
        json!({"type": "web_search"}),
        json!({"type": "x_search"}),
        json!({"type": "code_interpreter"}),
        json!({"type": "mcp", "server_label": "docs", "server_url": "https://mcp.example.com/sse"}),
    ] {
        assert_eq!(
            bound(with_tools(json!([tool.clone()]))).err(),
            Some(refused()),
            "{tool}"
        );
    }
    let function = json!([{"type": "function", "name": "f", "parameters": {"type": "object"}}]);
    assert_eq!(bound(with_tools(function)).err(), Some(refused()));

    assert_eq!(
        bound(chat_with(json!({"tools": [{"type": "web_search"}]}))).err(),
        Some(refused())
    );
    assert_eq!(
        bound(chat_with(json!({"web_search_options": {}}))).err(),
        Some(refused())
    );
    let function = json!({"tools": [{"type": "function", "function": {"name": "f"}}]});
    assert_eq!(bound(chat_with(function)).err(), Some(refused()));
}

#[tokio::test]
async fn xai_files_retrieve_and_content_read_the_file_by_its_upstream_id() {
    use litellm_ports::provider::FilesProvider;
    let rig = Rig::new().await;
    rig.server.queue(Reply::json(
        200,
        &json!({
            "id": "file_1", "object": "file", "bytes": 3, "created_at": 1_700_000_000,
            "filename": "rows.jsonl", "purpose": "batch"
        }),
    ));
    let view = rig.target.view();
    let file = ProviderResourceRef::new("file_1".to_owned());
    let read = rig.adapter.get_on(&view, &rig.creds, &file).await.unwrap();
    assert_eq!(read.id, "file_1");
    rig.server
        .queue(Reply::bytes("application/octet-stream", b"{}\n"));
    let mut chunks = rig
        .adapter
        .content_on(&view, &rig.creds, &file)
        .await
        .unwrap();
    let mut bytes = Vec::new();
    while let Some(chunk) = chunks.next().await {
        bytes.extend_from_slice(&chunk.unwrap());
    }
    assert_eq!(bytes, b"{}\n");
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
            ("GET".to_owned(), "/v1/files/file_1/content".to_owned()),
        ]
    );
}

mod search {
    use litellm_domain::cost::apply::PricingContext;
    use litellm_domain::cost::bound::{BOUND_REQUIRED, PRICE_MISSING};
    use litellm_domain::cost::catalog::{CatalogEntry, parse_document};
    use litellm_domain::cost::version::{OverridesRevision, PriceVersion};
    use litellm_domain::ids::CatalogVersionId;
    use litellm_domain::router::UpstreamErrorClass;
    use litellm_domain::usage::{ServiceUnit, Usage};
    use litellm_ports::search::SearchProvider;
    use litellm_protocol::search;
    use litellm_test_suite::recording_server::Reply;
    use rust_decimal::Decimal;
    use serde_json::{Value, json};
    use ulid::Ulid;

    use super::super::wire::call;
    use super::Rig;

    async fn search(
        rig: &Rig,
        request: Value,
    ) -> Result<(search::Response, Usage), litellm_ports::provider::UpstreamError> {
        let span = tracing::Span::none();
        let view = rig.target.view();
        let request: search::Request = serde_json::from_value(request).unwrap();
        rig.adapter
            .search(call(request, &view, &rig.creds, &span))
            .await
    }

    fn calls(usage: &Usage) -> Option<Decimal> {
        usage
            .service
            .get(&ServiceUnit::SearchQueries { tier: None })
            .map(|quantity| quantity.value())
    }

    /// A Responses answer with two citations, `usage` as given.
    fn answer(usage: Value) -> Value {
        json!({
            "id": "resp_1", "status": "completed",
            "output": [
                {"type": "custom_tool_call", "name": "x_search"},
                {"type": "message", "role": "assistant", "content": [{
                    "type": "output_text", "text": "Rust 2.0 was discussed.",
                    "annotations": [
                        {"type": "url_citation", "url": "https://x.com/a/status/1", "title": "a"},
                        {"type": "url_citation", "url": "https://x.com/b/status/2"},
                        {"type": "file_citation", "file_id": "f"}
                    ]
                }]}
            ],
            "usage": usage,
        })
    }

    fn priced(entry: Value) -> CatalogEntry {
        let doc = parse_document(json!({ "xai/search": entry }).to_string().as_bytes()).unwrap();
        doc.entry("xai/search").unwrap().clone()
    }

    fn ctx() -> PricingContext {
        PricingContext {
            at: jiff::Timestamp::now(),
            explicit_cache: false,
            price_version: PriceVersion {
                catalog: CatalogVersionId::new(Ulid::new()),
                overrides: OverridesRevision(0),
            },
        }
    }

    #[tokio::test]
    async fn xai_search_sends_one_responses_call_with_the_required_x_search_tool() {
        let rig = Rig::new().await;
        rig.server.queue(Reply::json(
            200,
            &answer(json!({"input_tokens": 10, "output_tokens": 5})),
        ));
        search(
            &rig,
            json!({"query": ["rust", "tokio"], "allowed_x_handles": ["rustlang"], "from_date": "2026-01-01"}),
        )
        .await
        .unwrap();
        let sent = &rig.server.requests()[0];
        assert_eq!(
            (sent.method.as_str(), sent.path.as_str()),
            ("POST", "/v1/responses")
        );
        assert_eq!(
            sent.header("authorization"),
            Some(&*format!("Bearer {}", super::super::wire::SECRET))
        );
        assert_eq!(
            sent.json(),
            json!({
                "model": "grok-4.7",
                "input": "rust\ntokio",
                "tools": [{"type": "x_search", "allowed_x_handles": ["rustlang"], "from_date": "2026-01-01"}],
                "tool_choice": "required",
                "parallel_tool_calls": false,
                "max_turns": 1,
                "max_output_tokens": 4096,
                "store": false,
            })
        );
    }

    #[tokio::test]
    async fn xai_search_bills_its_tokens_and_x_search_calls_never_the_vendor_cost() {
        let rig = Rig::new().await;
        rig.server.queue(Reply::json(
            200,
            &answer(json!({
                "input_tokens": 100, "output_tokens": 20, "total_tokens": 130,
                "input_tokens_details": {"cached_tokens": 10},
                "server_side_tool_usage_details": {"x_search_calls": 2},
                "cost_in_usd_ticks": 999_999_999_999_u64,
            })),
        ));
        let (response, usage) = search(&rig, json!({"query": "rust", "max_results": 1}))
            .await
            .unwrap();
        assert_eq!(
            (
                usage.input_uncached,
                usage.cache_read,
                usage.output_text,
                usage.output_reasoning
            ),
            (90, 10, 20, 10)
        );
        assert_eq!(calls(&usage), Some(Decimal::from(2)));
        assert_eq!(usage.requests, 1);
        let results: Vec<Value> = serde_json::from_str(response.results.get()).unwrap();
        assert_eq!(
            results,
            [
                json!({"title": "a", "url": "https://x.com/a/status/1", "snippet": "Rust 2.0 was discussed."})
            ],
            "max_results caps the citations"
        );
        rig.server.queue(Reply::json(
            200,
            &answer(json!({"input_tokens": 1, "output_tokens": 1})),
        ));
        let (response, usage) = search(&rig, json!({"query": "rust"})).await.unwrap();
        let results: Vec<Value> = serde_json::from_str(response.results.get()).unwrap();
        assert_eq!(results.len(), 2, "a citation without a url is not a result");
        assert_eq!(results[1]["title"], "https://x.com/b/status/2");
        assert_eq!(
            calls(&usage),
            Some(Decimal::ONE),
            "an answer that does not count its calls bills the bound's one call"
        );
    }

    #[tokio::test]
    async fn xai_search_refuses_what_its_wire_cannot_carry_before_sending() {
        let rig = Rig::new().await;
        let handles: Vec<String> = (0..11).map(|n| format!("h{n}")).collect();
        for extra in [
            json!({"max_tokens": 100}),
            json!({"max_tokens_per_page": 100}),
            json!({"country": "US"}),
            json!({"search_domain_filter": ["x.com"]}),
            json!({"search_recency_filter": "week"}),
            json!({"search_model": "grok-4-heavy"}),
            json!({"enable_image_understanding": true}),
            json!({"from_date": "yesterday"}),
            json!({"allowed_x_handles": handles}),
            json!({"excluded_x_handles": "not-a-list"}),
        ] {
            let mut body = json!({"query": "rust"});
            body.as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            let error = search(&rig, body).await.unwrap_err();
            assert_eq!(
                (error.class, error.sent),
                (UpstreamErrorClass::BadRequest, false),
                "{extra}"
            );
        }
        assert!(rig.server.requests().is_empty());
    }

    #[tokio::test]
    async fn xai_search_failed_incomplete_or_usage_less_answers_are_sent_failures() {
        let rig = Rig::new().await;
        for body in [
            json!({"status": "failed", "output": [], "usage": {"input_tokens": 1, "output_tokens": 0}}),
            json!({"status": "incomplete", "output": [], "usage": {"input_tokens": 1, "output_tokens": 0}}),
            json!({"output": [], "error": {"message": "boom"}, "usage": {"input_tokens": 1, "output_tokens": 0}}),
            json!({"status": "completed", "output": []}),
            json!({"results": []}),
        ] {
            rig.server.queue(Reply::json(200, &body));
            let error = search(&rig, json!({"query": "rust"})).await.unwrap_err();
            assert!(error.sent, "{body}: the call was made and may be billed");
        }
    }

    #[test]
    fn xai_search_bound_is_two_passes_of_the_context_the_capped_answer_and_one_call() {
        let adapter = super::super::p5_services::adapter(
            litellm_infra_providers_compat::BUILTIN_SPECS
                .iter()
                .find(|(spec, _)| *spec == "xai")
                .map(|(_, text)| *text)
                .unwrap(),
        );
        let entry = priced(json!({
            "litellm_provider": "xai", "mode": "search", "max_input_tokens": 1000,
            "input_cost_per_token": 0.000002, "output_cost_per_token": 0.000006,
            "input_cost_per_query": 0.005,
        }));
        let usage = adapter.bound_units(3, &entry, &ctx()).unwrap().unwrap();
        assert_eq!((usage.input_uncached, usage.output_text), (2000, 8192));
        assert_eq!(calls(&usage), Some(Decimal::ONE));
    }

    #[test]
    fn xai_search_without_a_price_for_each_unit_or_a_context_window_is_refused_at_admission() {
        let adapter = super::super::p5_services::adapter(
            litellm_infra_providers_compat::BUILTIN_SPECS
                .iter()
                .find(|(spec, _)| *spec == "xai")
                .map(|(_, text)| *text)
                .unwrap(),
        );
        let without_call_price = priced(json!({
            "litellm_provider": "xai", "mode": "search", "max_input_tokens": 1000,
            "input_cost_per_token": 0.000002, "output_cost_per_token": 0.000006,
        }));
        let refusal = adapter
            .bound_units(1, &without_call_price, &ctx())
            .unwrap()
            .unwrap_err();
        assert_eq!(refusal.reason, PRICE_MISSING);
        assert!(refusal.refused_under_every_scope());
        let without_token_price = priced(json!({
            "litellm_provider": "xai", "mode": "search", "max_input_tokens": 1000,
            "input_cost_per_query": 0.005,
        }));
        let refusal = adapter
            .bound_units(1, &without_token_price, &ctx())
            .unwrap()
            .unwrap_err();
        assert_eq!(refusal.reason, PRICE_MISSING);
        let without_context = priced(json!({
            "litellm_provider": "xai", "mode": "search",
            "input_cost_per_token": 0.000002, "output_cost_per_token": 0.000006,
            "input_cost_per_query": 0.005,
        }));
        let refusal = adapter
            .bound_units(1, &without_context, &ctx())
            .unwrap()
            .unwrap_err();
        assert_eq!(refusal.reason, BOUND_REQUIRED);
        assert!(refusal.refused_under_every_scope());
    }

    #[test]
    fn a_search_api_keeps_the_per_query_bound() {
        let adapter = super::super::p5_services::adapter(
            litellm_infra_providers_compat::BUILTIN_SPECS
                .iter()
                .find(|(spec, _)| *spec == "deepseek")
                .map(|(_, text)| *text)
                .unwrap(),
        );
        let entry = priced(
            json!({"litellm_provider": "deepseek", "mode": "search", "input_cost_per_query": 0.001}),
        );
        assert!(adapter.bound_units(2, &entry, &ctx()).is_none());
    }
}
