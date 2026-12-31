//! The model listing, Anthropic messages, Responses and files routes the built-in compat specs
//! gained by [协调方按推荐裁定 2026-12-07：ruling 189]: each follows the Python reference
//! (`git show a713ed6bab:litellm/...`, the paths each spec's header comment cites), checked here
//! against a recording server. Reference behaviour, not recorded; live debts are the
//! `e2e::compat_endpoints_live::*` cases.

use std::collections::BTreeMap;

use bytes::Bytes;
use futures_util::StreamExt;
use litellm_domain::router::UpstreamErrorClass;
use litellm_domain::router::policy::DeploymentParams;
use litellm_infra_providers_compat::BUILTIN_SPECS;
use litellm_infra_providers_compat::quirks::builtin_registry;
use litellm_infra_providers_compat::spec::{KnownIds, ProviderSpec, SpecError, SpecProtocol};
use litellm_infra_providers_compat::validate::validate;
use litellm_ports::provider::{
    CostBoundProvider, DeleteOutcome, FilesProvider, FrozenBody, MessagesProvider, ModelFlags,
    Outcome, ProviderId, ProviderResourceRef, ResponsesProvider, StreamItem, UnsupportedFlags,
    Upload, UploadPart, UpstreamError,
};
use litellm_protocol::{messages, responses};
use litellm_test_suite::recording_server::{RecordingServer, Reply};
use litellm_util::secret::SecretValue;
use serde_json::{Value, json};

use super::p5_services::{BASE, adapter, frozen};
use super::wire::{SECRET, Target, call, price};

const ANTHROPIC_VERSION: &str = "2023-06-01";

fn spec_text(id: &str) -> &'static str {
    BUILTIN_SPECS
        .iter()
        .find(|(spec, _)| *spec == id)
        .map(|(_, text)| *text)
        .unwrap()
}

fn with_extra<T: serde::de::DeserializeOwned>(mut body: Value, extra: Value) -> T {
    if let (Some(target), Value::Object(extra)) = (body.as_object_mut(), extra) {
        target.extend(extra);
    }
    serde_json::from_value(body).unwrap()
}

fn bearer() -> String {
    format!("Bearer {SECRET}")
}

/// The ids `id`'s listing returns for `answer`, and the one request it sent.
async fn listed(
    id: &str,
    base_path: &str,
    params: DeploymentParams,
    answer: Value,
) -> (Result<Vec<String>, UpstreamError>, RecordingServer) {
    let server = RecordingServer::start().await.unwrap();
    server.queue(Reply::json(200, &answer));
    let target = Target::owned(
        id,
        &format!("{}{base_path}", server.base_url()),
        "listed-model",
        None,
        params,
    );
    let view = target.view();
    let adapter = adapter(spec_text(id));
    let creds = adapter
        .credentials_for(None, &SecretValue::new(SECRET))
        .unwrap();
    let models = adapter
        .ports()
        .models
        .unwrap_or_else(|| panic!("{id} lists models"));
    let result = models
        .list_models(&view, &creds)
        .await
        .map(|list| list.into_iter().map(|model| model.id).collect());
    (result, server)
}

fn openai_list(ids: &[&str]) -> Value {
    json!({
        "object": "list",
        "data": ids.iter().map(|id| json!({"id": id, "object": "model"})).collect::<Vec<_>>()
    })
}

#[tokio::test]
async fn each_openai_shaped_listing_gets_its_path_with_the_bearer_key_and_reads_the_ids() {
    for (id, base_path, path) in [
        ("baseten", "/v1", "/v1/models"),
        ("clarifai", "/v2/ext/openai/v1", "/v2/ext/openai/v1/models"),
        ("litellm_proxy", "/v1", "/v1/models"),
    ] {
        let (result, server) = listed(
            id,
            base_path,
            DeploymentParams::default(),
            openai_list(&["m-1", "m-2"]),
        )
        .await;
        assert_eq!(result.unwrap(), ["m-1", "m-2"], "{id}");
        let sent = server.requests();
        assert_eq!(
            (sent[0].method.as_str(), sent[0].path.as_str()),
            ("GET", path),
            "{id}"
        );
        assert_eq!(
            sent[0].header("authorization"),
            Some(bearer().as_str()),
            "{id}"
        );
    }
}

#[tokio::test]
async fn eden_ai_lists_a_catalog_without_object_fields_at_the_v3_models_path() {
    let (result, server) = listed(
        "edenai",
        "/v3",
        DeploymentParams::default(),
        json!({"data": [{"id": "openai/gpt-4o"}, {"id": "mistral/mistral-large"}]}),
    )
    .await;
    assert_eq!(result.unwrap(), ["openai/gpt-4o", "mistral/mistral-large"]);
    assert_eq!(server.requests()[0].path, "/v3/models");
}

#[tokio::test]
async fn openrouter_lists_the_user_catalog_and_leaves_out_batch_only_models() {
    let (result, server) = listed(
        "openrouter",
        "/api/v1",
        DeploymentParams::default(),
        json!({"data": [
            {"id": "openai/gpt-4o", "name": "GPT-4o", "created": 1_715_367_049},
            {"id": "openai/gpt-4o:batch", "name": "GPT-4o batch"},
        ]}),
    )
    .await;
    assert_eq!(result.unwrap(), ["openai/gpt-4o"]);
    let sent = server.requests();
    assert_eq!(sent[0].path, "/api/v1/models/user");
    assert_eq!(sent[0].header("authorization"), Some(bearer().as_str()));
}

fn fireworks_account(account: &str) -> DeploymentParams {
    DeploymentParams {
        provider: BTreeMap::from([("account_id".to_owned(), account.to_owned())]),
        ..DeploymentParams::default()
    }
}

#[tokio::test]
async fn fireworks_lists_the_models_of_the_account_the_deployment_names() {
    let (result, server) = listed(
        "fireworks_ai",
        "/inference/v1",
        fireworks_account("acme"),
        json!({"models": [
            {"name": "accounts/acme/models/tuned-a", "state": "READY"},
            {"name": "accounts/acme/models/tuned-b"},
        ]}),
    )
    .await;
    assert_eq!(
        result.unwrap(),
        [
            "accounts/acme/models/tuned-a",
            "accounts/acme/models/tuned-b"
        ]
    );
    let sent = server.requests();
    assert_eq!(
        (sent[0].method.as_str(), sent[0].path.as_str()),
        ("GET", "/inference/v1/accounts/acme/models")
    );
    assert_eq!(sent[0].header("authorization"), Some(bearer().as_str()));
}

#[tokio::test]
async fn a_fireworks_account_is_one_path_segment_and_a_missing_one_sends_nothing() {
    let (result, server) = listed(
        "fireworks_ai",
        "/inference/v1",
        fireworks_account("a/../b"),
        json!({"models": []}),
    )
    .await;
    assert_eq!(result.unwrap(), Vec::<String>::new());
    assert_eq!(
        server.requests()[0].path,
        "/inference/v1/accounts/a%2F..%2Fb/models"
    );
    for params in [DeploymentParams::default(), fireworks_account("")] {
        let (result, server) = listed(
            "fireworks_ai",
            "/inference/v1",
            params,
            json!({"models": []}),
        )
        .await;
        let error = result.unwrap_err();
        assert_eq!(
            (error.class, error.sent),
            (UpstreamErrorClass::Server, false)
        );
        assert!(server.requests().is_empty());
    }
}

type MessagesResult = Result<Outcome<messages::Response, messages::StreamEvent>, UpstreamError>;

/// One Anthropic messages call of `id` on a deployment whose base path is `base_path`.
async fn send_messages(
    id: &str,
    base_path: &str,
    extra: Value,
) -> (MessagesResult, RecordingServer) {
    let server = RecordingServer::start().await.unwrap();
    server.queue(Reply::json(
        200,
        &json!({
            "id": "msg_1", "type": "message", "role": "assistant", "model": "upstream-model",
            "content": [{"type": "text", "text": "ok"}],
            "stop_reason": "end_turn", "stop_sequence": null,
            "usage": {"input_tokens": 4, "output_tokens": 2}
        }),
    ));
    let target = Target::new(
        id,
        &format!("{}{base_path}", server.base_url()),
        "upstream-model",
    );
    let view = target.view();
    let adapter = adapter(spec_text(id));
    let creds = adapter
        .credentials_for(Some(SpecProtocol::Messages), &SecretValue::new(SECRET))
        .unwrap();
    let span = tracing::Span::none();
    let request: messages::Request = with_extra(
        json!({"model": "client-name", "max_tokens": 8,
            "messages": [{"role": "user", "content": "hi"}]}),
        extra,
    );
    let result = adapter.messages(call(request, &view, &creds, &span)).await;
    (result, server)
}

#[tokio::test]
async fn messages_post_to_each_specs_anthropic_route_with_its_key_header_and_version() {
    for (id, base_path, path, header, value) in [
        (
            "dashscope",
            "/compatible-mode/v1",
            "/apps/anthropic/v1/messages",
            "x-api-key",
            SECRET.to_owned(),
        ),
        (
            "minimax",
            "/v1",
            "/anthropic/v1/messages",
            "x-api-key",
            SECRET.to_owned(),
        ),
        (
            "tencent",
            "/v1",
            "/v1/messages",
            "x-api-key",
            SECRET.to_owned(),
        ),
        (
            "edenai",
            "/v3",
            "/v3/v1/messages",
            "authorization",
            bearer(),
        ),
        ("sail", "/v1", "/v1/messages", "authorization", bearer()),
        (
            "byteplus",
            "/api/v3",
            "/api/compatible/v1/messages",
            "x-api-key",
            SECRET.to_owned(),
        ),
    ] {
        let (result, server) = send_messages(id, base_path, json!({})).await;
        let Outcome::Complete(_, usage) = result.unwrap() else {
            panic!("{id}: expected a complete outcome");
        };
        assert_eq!((usage.input_uncached, usage.output_text), (4, 2), "{id}");
        let sent = server.requests();
        assert_eq!(
            (sent[0].method.as_str(), sent[0].path.as_str()),
            ("POST", path),
            "{id}"
        );
        assert_eq!(sent[0].header(header), Some(value.as_str()), "{id}");
        assert_eq!(
            sent[0].header("anthropic-version"),
            Some(ANTHROPIC_VERSION),
            "{id}"
        );
        if header == "x-api-key" {
            assert_eq!(sent[0].header("authorization"), None, "{id}");
        }
        let body = sent[0].json();
        assert_eq!(body["model"], "upstream-model", "{id}");
        assert_eq!(body["max_tokens"], 8, "{id}");
    }
}

#[tokio::test]
async fn a_host_root_messages_route_ignores_the_base_path_but_never_the_host() {
    let (result, server) = send_messages("minimax", "/mainland/v1", json!({})).await;
    result.unwrap();
    assert_eq!(server.requests()[0].path, "/anthropic/v1/messages");
}

#[tokio::test]
async fn sail_messages_refuse_metadata_before_sending() {
    let (result, server) = send_messages(
        "sail",
        "/v1",
        json!({"metadata": {"completion_window": "flex"}}),
    )
    .await;
    let error = result.unwrap_err();
    assert_eq!(
        (error.class, error.sent),
        (UpstreamErrorClass::BadRequest, false)
    );
    assert!(server.requests().is_empty());
}

/// One Responses call of `model` on a deployment of `id` whose base path is `base_path`.
async fn send_responses(
    id: &str,
    model: &str,
    base_path: &str,
    extra: Value,
) -> (bool, RecordingServer) {
    let server = RecordingServer::start().await.unwrap();
    server.queue(Reply::json(
        200,
        &json!({
            "id": "resp_1", "object": "response", "model": "upstream-model", "status": "completed",
            "output": [], "usage": {"input_tokens": 3, "output_tokens": 4, "total_tokens": 7}
        }),
    ));
    let target = Target::new(id, &format!("{}{base_path}", server.base_url()), model);
    let view = target.view();
    let adapter = adapter(spec_text(id));
    let creds = adapter
        .credentials_for(Some(SpecProtocol::Responses), &SecretValue::new(SECRET))
        .unwrap();
    let span = tracing::Span::none();
    let request: responses::Request =
        with_extra(json!({"model": "client-name", "input": "hi"}), extra);
    let ok = adapter
        .responses(call(request, &view, &creds, &span))
        .await
        .is_ok();
    (ok, server)
}

#[tokio::test]
async fn responses_post_below_each_specs_base_with_the_bearer_key_and_never_store() {
    for (id, model, base_path, path) in [
        ("edenai", "upstream-model", "/v3", "/v3/responses"),
        ("hosted_vllm", "upstream-model", "", "/v1/responses"),
        ("litellm_proxy", "upstream-model", "/v1", "/v1/responses"),
        (
            "openrouter",
            "upstream-model",
            "/api/v1",
            "/api/v1/responses",
        ),
        ("sail", "upstream-model", "/v1", "/v1/responses"),
        (
            "volcengine",
            "upstream-model",
            "/api/v3",
            "/api/v3/responses",
        ),
        ("byteplus", "upstream-model", "/api/v3", "/api/v3/responses"),
        (
            "dashscope",
            "qwen3.8-max",
            "/compatible-mode/v1",
            "/compatible-mode/v1/responses",
        ),
        ("tencent", "glm-5.4", "/v1", "/v1/responses"),
    ] {
        let (ok, server) = send_responses(
            id,
            model,
            base_path,
            json!({"max_output_tokens": 16, "store": true}),
        )
        .await;
        assert!(ok, "{id}");
        let sent = server.requests();
        assert_eq!(
            (sent[0].method.as_str(), sent[0].path.as_str()),
            ("POST", path),
            "{id}"
        );
        assert_eq!(
            sent[0].header("authorization"),
            Some(bearer().as_str()),
            "{id}"
        );
        let body = sent[0].json();
        assert_eq!(body["model"], model, "{id}");
        assert_eq!(body["store"], false, "{id}");
        assert_eq!(body["max_output_tokens"], 16, "{id}");
    }
}

#[tokio::test]
async fn responses_fields_a_spec_does_not_declare_are_refused_before_sending() {
    for (id, base_path, extra) in [
        ("sail", "/v1", json!({"service_tier": "flex"})),
        (
            "sail",
            "/v1",
            json!({"metadata": {"completion_window": "flex"}}),
        ),
        (
            "volcengine",
            "/api/v3",
            json!({"parallel_tool_calls": false}),
        ),
        (
            "volcengine",
            "/api/v3",
            json!({"caching": {"type": "enabled"}}),
        ),
    ] {
        let (ok, server) = send_responses(id, "upstream-model", base_path, extra.clone()).await;
        assert!(!ok, "{id} {extra}");
        assert!(server.requests().is_empty(), "{id} {extra}");
    }
}

#[test]
fn responses_and_messages_on_an_unpriced_model_are_refused_at_admission() {
    let responses_body = || -> responses::Request {
        with_extra(json!({"model": "client-name", "input": "hi"}), json!({}))
    };
    let messages_body = || -> messages::Request {
        with_extra(
            json!({"model": "client-name", "max_tokens": 8,
                "messages": [{"role": "user", "content": "hi"}]}),
            json!({}),
        )
    };
    let cases = [
        ("edenai", FrozenBody::Responses(responses_body())),
        ("hosted_vllm", FrozenBody::Responses(responses_body())),
        ("litellm_proxy", FrozenBody::Responses(responses_body())),
        ("openrouter", FrozenBody::Responses(responses_body())),
        ("sail", FrozenBody::Responses(responses_body())),
        ("volcengine", FrozenBody::Responses(responses_body())),
        ("dashscope", FrozenBody::Messages(messages_body())),
        ("edenai", FrozenBody::Messages(messages_body())),
        ("minimax", FrozenBody::Messages(messages_body())),
        ("sail", FrozenBody::Messages(messages_body())),
        ("tencent", FrozenBody::Messages(messages_body())),
    ];
    for (id, body) in cases {
        let target = Target::new(
            id,
            "https://upstream.example.test/v1",
            "endpoint-unlisted-model",
        );
        let refused = adapter(spec_text(id))
            .bound(&target.view(), &frozen(body), &price())
            .unwrap_err();
        assert_eq!(refused.reason, "price_missing", "{id}");
    }
}

#[tokio::test]
async fn hosted_vllm_files_upload_read_and_delete_at_the_v1_files_routes() {
    let server = RecordingServer::start().await.unwrap();
    let file_json = json!({
        "id": "file-1", "object": "file", "bytes": 3, "created_at": 1_700_000_000,
        "filename": "rows.jsonl", "purpose": "batch"
    });
    server.queue(Reply::json(200, &file_json));
    server.queue(Reply::json(200, &file_json));
    server.queue(Reply::bytes("application/octet-stream", b"{}\n"));
    server.queue(Reply::json(200, &json!({"id": "file-1", "deleted": true})));
    let target = Target::new("hosted_vllm", &server.base_url(), "served-model");
    let view = target.view();
    let adapter = adapter(spec_text("hosted_vllm"));
    let creds = adapter
        .credentials_for(None, &SecretValue::new(SECRET))
        .unwrap();
    let span = tracing::Span::none();
    let upload = Upload {
        fields: serde_json::from_value(json!({"purpose": "batch"})).unwrap(),
        files: vec![UploadPart {
            field: "file".to_owned(),
            filename: Some("rows.jsonl".to_owned()),
            content_type: Some("application/jsonl".to_owned()),
            body: futures_util::stream::iter([Ok(Bytes::from_static(b"{}\n"))]).boxed(),
        }],
    };
    let created = adapter
        .create_on(call(upload, &view, &creds, &span))
        .await
        .unwrap();
    assert_eq!(created.reference.expose(), "file-1");
    let file = ProviderResourceRef::new("file-1".to_owned());
    assert_eq!(
        adapter.get_on(&view, &creds, &file).await.unwrap().id,
        "file-1"
    );
    let mut chunks = adapter.content_on(&view, &creds, &file).await.unwrap();
    let mut bytes = Vec::new();
    while let Some(chunk) = chunks.next().await {
        bytes.extend_from_slice(&chunk.unwrap());
    }
    assert_eq!(bytes, b"{}\n");
    assert_eq!(
        adapter.delete_on(&view, &creds, &file).await.unwrap(),
        DeleteOutcome::Deleted
    );
    let seen: Vec<(String, String)> = server
        .requests()
        .into_iter()
        .map(|sent| (sent.method, sent.path))
        .collect();
    assert_eq!(
        seen,
        [
            ("POST".to_owned(), "/v1/files".to_owned()),
            ("GET".to_owned(), "/v1/files/file-1".to_owned()),
            ("GET".to_owned(), "/v1/files/file-1/content".to_owned()),
            ("DELETE".to_owned(), "/v1/files/file-1".to_owned()),
        ]
    );
}

#[test]
fn a_host_root_protocol_the_spec_does_not_declare_is_refused() {
    let text = BASE.replace(
        "base_url_override = \"deployment\"\n",
        "base_url_override = \"deployment\"\nhost_root_protocols = [\"messages\"]\n",
    );
    assert_ne!(text, BASE);
    let errors = validate(
        ProviderSpec::from_toml(&text).unwrap(),
        &KnownIds::default(),
        &[],
        builtin_registry(),
    )
    .err()
    .unwrap();
    assert_eq!(
        errors,
        [SpecError::HostRootWithoutProtocol(SpecProtocol::Messages)]
    );
}

#[test]
fn the_server_registry_serves_every_endpoint_ruling_189_resolved_and_not_the_corrected_ones() {
    let registry = super::p5_assembly::server_registry();
    let ports = |id: &str| {
        registry
            .get(&ProviderId(id.to_owned()))
            .unwrap_or_else(|| panic!("{id} is registered"))
            .clone()
    };
    for id in [
        "baseten",
        "clarifai",
        "edenai",
        "fireworks_ai",
        "litellm_proxy",
        "openrouter",
    ] {
        assert!(ports(id).models.is_some(), "{id} model_info");
    }
    for id in ["dashscope", "edenai", "minimax", "sail", "tencent"] {
        assert!(ports(id).messages.is_some(), "{id} msg");
    }
    for id in [
        "edenai",
        "hosted_vllm",
        "litellm_proxy",
        "openrouter",
        "sail",
        "volcengine",
    ] {
        assert!(ports(id).responses.is_some(), "{id} resp");
    }
    assert!(ports("hosted_vllm").families.files.is_some());
    assert!(ports("nvidia_nim").models.is_none());
    assert!(ports("openrouter").messages.is_none());
    assert!(ports("litellm_proxy").families.skills.is_none());
}

/// The body `hosted_vllm` sends for `request` on a deployment with the provider parameters
/// `provider` and the catalog flags `flags` ([协调方按推荐裁定 2026-12-07：ruling 200]).
async fn vllm_responses_body(
    provider: &[(&str, &str)],
    flags: Option<ModelFlags>,
    request: Value,
) -> Value {
    let server = RecordingServer::start().await.unwrap();
    server.queue(Reply::json(
        200,
        &json!({
            "id": "resp_1", "object": "response", "model": "served-model", "status": "completed",
            "output": [], "usage": {"input_tokens": 3, "output_tokens": 4, "total_tokens": 7}
        }),
    ));
    let params = DeploymentParams {
        provider: provider
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect(),
        ..DeploymentParams::default()
    };
    let mut target = Target::owned(
        "hosted_vllm",
        &server.base_url(),
        "served-model",
        None,
        params,
    );
    target.flags = flags;
    let view = target.view();
    let adapter = adapter(spec_text("hosted_vllm"));
    let creds = adapter
        .credentials_for(Some(SpecProtocol::Responses), &SecretValue::new(SECRET))
        .unwrap();
    let span = tracing::Span::none();
    let request: responses::Request = serde_json::from_value(request).unwrap();
    adapter
        .responses(call(request, &view, &creds, &span))
        .await
        .unwrap();
    server.requests()[0].json()
}

const NO_MID_CONVERSATION_SYSTEM: [(&str, &str); 1] =
    [("supports_mid_conversation_system", "false")];

fn lacks_mid_conversation_system() -> ModelFlags {
    ModelFlags {
        unsupported: UnsupportedFlags {
            mid_conversation_system: true,
            ..UnsupportedFlags::default()
        },
        ..ModelFlags::default()
    }
}

fn instruction_request() -> Value {
    json!({
        "model": "client-name",
        "instructions": "Top.",
        "input": [
            {"role": "system", "content": "Be brief."},
            {"role": "developer", "content": [{"type": "input_text", "text": "Use JSON."}]},
            {"role": "user", "content": "hi"},
            {"role": "assistant", "content": "ok"},
            {"role": "developer", "content": "Mid rule."},
            {"role": "user", "content": "again"},
            {"role": "developer", "content": "Last rule."}
        ]
    })
}

#[tokio::test]
async fn a_deployment_without_mid_conversation_system_gets_its_instruction_items_folded() {
    let body = vllm_responses_body(&NO_MID_CONVERSATION_SYSTEM, None, instruction_request()).await;
    assert_eq!(
        body["instructions"],
        "Top.\n\nBe brief.\n\nUse JSON.\n\nMid rule.\n\nLast rule."
    );
    assert_eq!(
        body["input"],
        json!([
            {"role": "user", "content": "hi"},
            {"role": "assistant", "content": "ok"},
            {"role": "user", "content": "again"}
        ])
    );
}

#[tokio::test]
async fn a_developer_block_closing_after_an_assistant_turn_stays_as_user_messages() {
    let request = json!({
        "model": "client-name",
        "input": [
            {"role": "developer", "content": "A"},
            {"role": "user", "content": "q"},
            {"role": "assistant", "content": "a"},
            {"role": "developer", "content": "B", "id": "item_9"}
        ]
    });
    let body = vllm_responses_body(&NO_MID_CONVERSATION_SYSTEM, None, request).await;
    assert_eq!(body["instructions"], "A");
    assert_eq!(
        body["input"],
        json!([
            {"role": "user", "content": "q"},
            {"role": "assistant", "content": "a"},
            {"type": "message", "role": "user", "content": "B"}
        ])
    );
}

#[tokio::test]
async fn hosted_vllm_folds_by_the_catalog_unless_the_deployment_says_otherwise() {
    let sent_as_is = |body: &Value| {
        assert_eq!(body["instructions"], "Top.");
        assert_eq!(body["input"], instruction_request()["input"]);
    };
    sent_as_is(&vllm_responses_body(&[], None, instruction_request()).await);
    let declared_true = [("supports_mid_conversation_system", "true")];
    sent_as_is(
        &vllm_responses_body(
            &declared_true,
            Some(lacks_mid_conversation_system()),
            instruction_request(),
        )
        .await,
    );
    let by_catalog = vllm_responses_body(
        &[],
        Some(lacks_mid_conversation_system()),
        instruction_request(),
    )
    .await;
    assert_eq!(
        by_catalog["input"].as_array().map(Vec::len),
        Some(3),
        "{by_catalog}"
    );
}

/// One volcengine Responses call answered with `reply`.
async fn volcengine_responses(
    reply: Reply,
    stream: bool,
) -> Outcome<responses::Response, responses::StreamEvent> {
    let server = RecordingServer::start().await.unwrap();
    server.queue(reply);
    let target = Target::new(
        "volcengine",
        &format!("{}/api/v3", server.base_url()),
        "doubao-seed",
    );
    let view = target.view();
    let adapter = adapter(spec_text("volcengine"));
    let creds = adapter
        .credentials_for(Some(SpecProtocol::Responses), &SecretValue::new(SECRET))
        .unwrap();
    let span = tracing::Span::none();
    let request: responses::Request =
        serde_json::from_value(json!({"model": "client-name", "input": "hi", "stream": stream}))
            .unwrap();
    adapter
        .responses(call(request, &view, &creds, &span))
        .await
        .unwrap()
}

#[tokio::test]
async fn volcengine_fills_the_output_and_whole_created_at_of_an_answer() {
    let reply = Reply::json(
        200,
        &json!({
            "id": "resp_1", "object": "response", "model": "doubao-seed", "status": "completed",
            "created_at": "1700000000.5",
            "usage": {"input_tokens": 3, "output_tokens": 1, "total_tokens": 4}
        }),
    );
    let Outcome::Complete(response, _) = volcengine_responses(reply, false).await else {
        panic!("a response, not a stream");
    };
    let body = serde_json::to_value(&response).unwrap();
    assert_eq!(body["output"], json!([]));
    assert_eq!(body["created_at"], 1_700_000_000);
}

#[tokio::test]
async fn volcengine_fills_the_fields_ark_leaves_out_of_stream_events() {
    let created = json!({"type": "response.created",
        "response": {"id": "resp_1", "model": "doubao-seed", "status": "in_progress"}})
    .to_string();
    let delta = json!({"type": "response.output_text.delta", "item_id": "msg_1", "delta": "ok"})
        .to_string();
    let item_done = json!({"type": "response.output_item.done",
        "item": {"type": "message", "role": "assistant", "content": []}})
    .to_string();
    let completed = json!({"type": "response.completed",
        "response": {"id": "resp_1", "model": "doubao-seed", "status": "completed",
            "usage": {"input_tokens": 3, "output_tokens": 1, "total_tokens": 4}}})
    .to_string();
    let reply = Reply::sse(&[&created, &delta, &item_done, &completed]);
    let Outcome::Stream(mut stream) = volcengine_responses(reply, true).await else {
        panic!("a stream");
    };
    let mut events = Vec::new();
    while let Some(item) = stream.next().await {
        if let StreamItem::Event(event) = item.unwrap() {
            events.push(serde_json::to_value(&event).unwrap());
        }
    }
    assert_eq!(events.len(), 4);
    assert_eq!(events[0]["response"]["output"], json!([]));
    assert_eq!(events[0]["response"]["created_at"], 0);
    assert_eq!(
        (&events[1]["output_index"], &events[1]["content_index"]),
        (&json!(0), &json!(0))
    );
    assert_eq!(
        (&events[2]["output_index"], &events[2]["sequence_number"]),
        (&json!(0), &json!(1))
    );
    assert_eq!(events[3]["response"]["output"], json!([]));
}

/// Plan P5 Task 31, reference `lemonade/chat/transformation.py` (`get_models`, `get_model_info`):
/// the model listing is the spec's `GET /v1/models` below the deployment's base with the optional
/// Bearer key, read for the ids. The reference's context window probe (`recipe_options.ctx_size`,
/// `max_context_window` from the server's own metadata) is not done (design E-P5T31-3): the listing
/// takes no window from the answer and sends no second request for one, so the cost bound keeps
/// the catalog's window.
#[tokio::test]
async fn lemonade_quirk_model_listing_and_context_window_probe() {
    let (result, server) = listed(
        "lemonade",
        "",
        DeploymentParams::default(),
        json!({"object": "list", "data": [
            {"id": "Qwen3-4B-Instruct-2507-GGUF", "object": "model", "owned_by": "lemonade",
             "recipe": "llamacpp", "recipe_options": {"ctx_size": 999_999_999},
             "max_context_window": 999_999_999},
            {"id": "Gemma-3-4b-it-GGUF", "object": "model", "owned_by": "lemonade"}
        ]}),
    )
    .await;
    assert_eq!(
        result.unwrap(),
        ["Qwen3-4B-Instruct-2507-GGUF", "Gemma-3-4b-it-GGUF"]
    );
    let sent = server.requests();
    assert_eq!(sent.len(), 1, "no probe follows the listing");
    assert_eq!(
        (sent[0].method.as_str(), sent[0].path.as_str()),
        ("GET", "/v1/models")
    );
    assert_eq!(sent[0].header("authorization"), Some(bearer().as_str()));
}
