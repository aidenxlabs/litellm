//! P5 Task 34, batch E1: the prompt-only REST providers petals and replicate (design §7.3.8,
//! §7.5.1 R2). The upstream is `RecordingServer`, a local server whose replies these tests write,
//! so what is checked is what the adapter sends and how it reads and bounds an answer, not the
//! vendors' bytes. The wire facts the adapters follow come from the vendor pages read 2026-11-21,
//! doc, not recorded.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use litellm_domain::router::policy::{
    DeploymentParams, PromptTemplate, RoleAffixes, UnsupportedPolicy,
};
use litellm_domain::router::{Timeouts, UpstreamErrorClass};
use litellm_domain::usage::UsageSource;
use litellm_infra_http::{HttpClients, HttpConfig};
use litellm_infra_providers_native::rest::{PromptAdapter, RestDeps};
use litellm_infra_providers_native::{
    gigachat, nlp_cloud, oci, petals, predibase, replicate, sagemaker, sap, triton, watsonx,
};
use litellm_ports::provider::{
    AudioProvider, ChatProvider, CompletionProvider, CostBoundProvider, FrozenBody, Outcome,
    Provider, RerankProvider, ResolvedCredentials, Upload, UploadPart, UpstreamError,
};
use litellm_protocol::{audio, chat, completions, rerank};
use litellm_test_suite::dist_dir;
use litellm_test_suite::http_fixture::generate_identity;
use litellm_test_suite::recording_server::{Recorded, RecordingServer, Reply};
use litellm_util::secret::SecretValue;
use serde_json::{Value, json};
use url::form_urlencoded;

use super::azure_ai::{
    FixedClock, KEY, RealCatalog, base_of, call, deployment_row, deployment_view, loopback,
    with_provider_params,
};
use super::p5_services::frozen;
use super::wire::price;
use litellm_domain::cost::catalog::CatalogEntry;
use litellm_domain::cost::version::PriceVersion;
use litellm_ports::provider::{PriceLookup, ProviderId};

fn deps() -> RestDeps {
    RestDeps {
        http: HttpClients::new(HttpConfig::default()).unwrap(),
        global_policy: loopback(),
        prices: Arc::new(RealCatalog),
        clock: Arc::new(FixedClock),
        ids: Arc::new(litellm_app::UlidGen),
    }
}

fn template() -> PromptTemplate {
    let affixes = |pre: &str, post: &str| RoleAffixes {
        pre_message: pre.to_owned(),
        post_message: post.to_owned(),
    };
    PromptTemplate {
        roles: BTreeMap::from([
            ("system".to_owned(), affixes("[SYS]", "[/SYS]")),
            ("user".to_owned(), affixes("[U]", "[/U]")),
            ("assistant".to_owned(), affixes("[A]", "[/A]")),
        ]),
        initial_prompt_value: "I:".to_owned(),
        final_prompt_value: "F:".to_owned(),
        bos_token: "<b>".to_owned(),
        eos_token: "<e>".to_owned(),
    }
}

fn params(template: Option<PromptTemplate>, pairs: &[(&str, &str)]) -> DeploymentParams {
    DeploymentParams {
        prompt_template: template,
        ..with_provider_params(pairs)
    }
}

fn chat_request(extra: Value) -> chat::Request {
    let mut body = json!({"model": "client-name", "messages": [{"role": "user", "content": "hi"}]});
    if let (Some(target), Value::Object(extra)) = (body.as_object_mut(), extra) {
        target.extend(extra);
    }
    serde_json::from_value(body).unwrap()
}

fn credentials(adapter: &PromptAdapter) -> ResolvedCredentials {
    adapter.credentials_for(&SecretValue::new(KEY)).unwrap()
}

async fn chat_to(
    adapter: &PromptAdapter,
    server: &RecordingServer,
    base_path: &str,
    deployment: DeploymentParams,
    request: chat::Request,
    timeouts: Option<Timeouts>,
) -> Result<String, UpstreamError> {
    let (text, usage) =
        chat_with_usage(adapter, server, base_path, deployment, request, timeouts).await?;
    assert_eq!(usage.usage_source, UsageSource::Estimated);
    Ok(text)
}

async fn chat_with_usage(
    adapter: &PromptAdapter,
    server: &RecordingServer,
    base_path: &str,
    deployment: DeploymentParams,
    request: chat::Request,
    timeouts: Option<Timeouts>,
) -> Result<(String, litellm_domain::usage::Usage), UpstreamError> {
    let row = deployment_row(
        "x",
        &format!("{}{base_path}", server.base_url()),
        "upstream-model",
        deployment,
    );
    let base = base_of(&row);
    let view = deployment_view(&row, &base);
    let creds = credentials(adapter);
    let span = tracing::Span::none();
    let mut the_call = call(request, &view, &creds, &span);
    if let Some(timeouts) = timeouts {
        the_call.timeouts = timeouts;
    }
    match adapter.chat(the_call).await? {
        Outcome::Complete(response, usage) => Ok((
            response.choices[0]
                .message
                .content
                .value()
                .cloned()
                .unwrap_or_default(),
            usage,
        )),
        Outcome::Stream(_) => panic!("a complete answer was expected"),
    }
}

fn petals_reply(text: &str) -> Reply {
    Reply::json(200, &json!({"ok": true, "outputs": text}))
}

fn form_of(sent: &Recorded) -> BTreeMap<String, String> {
    form_urlencoded::parse(&sent.body)
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect()
}

fn refused(error: &UpstreamError) {
    assert_eq!(
        (error.class, error.sent),
        (UpstreamErrorClass::BadRequest, false),
        "{error:?}"
    );
}

#[tokio::test]
async fn prompt_template_renders_roles_deterministically() {
    let adapter = petals::adapter(deps());
    let server = RecordingServer::start().await.unwrap();
    server.queue(petals_reply("ok"));
    let request = chat_request(json!({
        "max_tokens": 5,
        "messages": [
            {"role": "system", "content": "s1"},
            {"role": "user", "content": [{"type": "text", "text": "u"}, {"type": "text", "text": "1"}]},
            {"role": "assistant", "content": "a1"},
            {"role": "system", "content": "s2"},
            {"role": "user", "content": "u2"}
        ]
    }));
    chat_to(
        &adapter,
        &server,
        "",
        params(Some(template()), &[]),
        request,
        None,
    )
    .await
    .unwrap();
    assert_eq!(
        form_of(&server.requests()[0])["inputs"],
        "<b>I:[SYS]s1[/SYS][U]u1[/U][A]a1[/A]<e><b>[SYS]s2[/SYS][U]u2[/U]F:"
    );
}

#[tokio::test]
async fn chat_without_a_prompt_template_is_refused_for_prompt_rendering_adapters() {
    for (adapter, base) in [
        (petals::adapter(deps()), ""),
        (replicate::adapter(deps()), "/v1"),
    ] {
        let server = RecordingServer::start().await.unwrap();
        let error = chat_to(
            &adapter,
            &server,
            base,
            params(None, &[("default_max_tokens", "5")]),
            chat_request(json!({})),
            None,
        )
        .await
        .unwrap_err();
        refused(&error);
        assert!(server.requests().is_empty());
    }
}

#[tokio::test]
async fn rendering_adapters_declare_no_tool_support_and_refuse_what_the_prompt_cannot_carry() {
    for (adapter, base) in [
        (petals::adapter(deps()), ""),
        (replicate::adapter(deps()), "/v1"),
    ] {
        for request in [
            chat_request(json!({"tools": [{"type": "function", "function": {"name": "f"}}]})),
            chat_request(json!({"messages": [
                {"role": "user", "content": "hi"},
                {"role": "assistant", "content": null, "tool_calls": [
                    {"id": "c", "type": "function", "function": {"name": "f", "arguments": "{}"}}]}
            ]})),
            chat_request(
                json!({"messages": [{"role": "tool", "tool_call_id": "c", "content": "r"}]}),
            ),
            chat_request(json!({"messages": [{"role": "user", "content": [
                {"type": "image_url", "image_url": {"url": "https://example.test/a.png"}}]}]})),
        ] {
            let server = RecordingServer::start().await.unwrap();
            let error = chat_to(
                &adapter,
                &server,
                base,
                params(Some(template()), &[("default_max_tokens", "5")]),
                request,
                None,
            )
            .await
            .unwrap_err();
            refused(&error);
            assert!(server.requests().is_empty());
        }
    }
}

#[tokio::test]
async fn a_streaming_call_is_refused_before_anything_is_sent() {
    for (adapter, base) in [
        (petals::adapter(deps()), ""),
        (replicate::adapter(deps()), "/v1"),
    ] {
        let server = RecordingServer::start().await.unwrap();
        let error = chat_to(
            &adapter,
            &server,
            base,
            params(Some(template()), &[("default_max_tokens", "5")]),
            chat_request(json!({"stream": true})),
            None,
        )
        .await
        .unwrap_err();
        refused(&error);
        assert!(server.requests().is_empty());
    }
}

#[tokio::test]
async fn petals_sends_one_form_without_credentials_and_with_the_cap_under_its_own_name() {
    let adapter = petals::adapter(deps());
    let server = RecordingServer::start().await.unwrap();
    server.queue(petals_reply("hello"));
    let text = chat_to(
        &adapter,
        &server,
        "",
        params(Some(template()), &[]),
        chat_request(json!({
            "max_completion_tokens": 7, "temperature": 0.5, "top_p": 0.9,
            "top_k": 40, "repetition_penalty": 1.1, "do_sample": 1
        })),
        None,
    )
    .await
    .unwrap();
    assert_eq!(text, "hello");
    let sent = &server.requests()[0];
    assert_eq!(
        (sent.method.as_str(), sent.path.as_str()),
        ("POST", "/api/v1/generate")
    );
    assert_eq!(
        sent.header("content-type"),
        Some("application/x-www-form-urlencoded")
    );
    assert_eq!(sent.header("authorization"), None);
    let form = form_of(sent);
    assert_eq!(form["model"], "upstream-model");
    assert_eq!(form["max_new_tokens"], "7");
    assert_eq!(
        (
            form["temperature"].as_str(),
            form["top_p"].as_str(),
            form["top_k"].as_str()
        ),
        ("0.5", "0.9", "40")
    );
    assert_eq!(
        (
            form["repetition_penalty"].as_str(),
            form["do_sample"].as_str()
        ),
        ("1.1", "1")
    );
    assert!(!form.contains_key("max_length") && !form.contains_key("max_tokens"));
}

#[tokio::test]
async fn petals_needs_an_output_cap_from_the_request_or_the_deployment() {
    let adapter = petals::adapter(deps());
    let server = RecordingServer::start().await.unwrap();
    let error = chat_to(
        &adapter,
        &server,
        "",
        params(Some(template()), &[]),
        chat_request(json!({})),
        None,
    )
    .await
    .unwrap_err();
    refused(&error);
    assert!(server.requests().is_empty());
    server.queue(petals_reply("ok"));
    chat_to(
        &adapter,
        &server,
        "",
        params(Some(template()), &[("default_max_tokens", "9")]),
        chat_request(json!({})),
        None,
    )
    .await
    .unwrap();
    assert_eq!(form_of(&server.requests()[0])["max_new_tokens"], "9");
}

#[tokio::test]
async fn petals_refuses_values_it_cannot_express_and_every_unlisted_parameter() {
    let adapter = petals::adapter(deps());
    for extra in [
        json!({"do_sample": 2}),
        json!({"do_sample": true}),
        json!({"top_k": -1}),
        json!({"repetition_penalty": "high"}),
        json!({"n": 2}),
        json!({"frequency_penalty": 0.1}),
        json!({"not_declared": 1}),
    ] {
        let server = RecordingServer::start().await.unwrap();
        let mut body = extra.clone();
        body["max_tokens"] = json!(5);
        let error = chat_to(
            &adapter,
            &server,
            "",
            params(Some(template()), &[]),
            chat_request(body),
            None,
        )
        .await
        .unwrap_err();
        refused(&error);
        assert!(server.requests().is_empty(), "{extra}");
    }
}

#[tokio::test]
async fn an_unlisted_parameter_is_dropped_not_sent_when_the_deployment_says_drop() {
    let adapter = petals::adapter(deps());
    let server = RecordingServer::start().await.unwrap();
    server.queue(petals_reply("ok"));
    let deployment = DeploymentParams {
        unsupported_params: UnsupportedPolicy::Drop,
        ..params(Some(template()), &[])
    };
    chat_to(
        &adapter,
        &server,
        "",
        deployment,
        chat_request(json!({"max_tokens": 5, "frequency_penalty": 0.3})),
        None,
    )
    .await
    .unwrap();
    assert!(!server.requests()[0].text().contains("frequency_penalty"));
}

#[tokio::test]
async fn petals_failure_is_a_server_error_that_was_sent_and_carries_no_traceback() {
    let adapter = petals::adapter(deps());
    for reply in [
        Reply::json(
            200,
            &json!({"ok": false, "traceback": "secret internal path"}),
        ),
        Reply::json(200, &json!({"ok": true})),
        Reply::json(200, &json!(["not", "an", "object"])),
    ] {
        let server = RecordingServer::start().await.unwrap();
        server.queue(reply);
        let error = chat_to(
            &adapter,
            &server,
            "",
            params(Some(template()), &[]),
            chat_request(json!({"max_tokens": 5})),
            None,
        )
        .await
        .unwrap_err();
        assert_eq!(
            (error.class, error.sent),
            (UpstreamErrorClass::Server, true)
        );
        assert!(!format!("{error:?}").contains("secret"));
    }
}

#[tokio::test]
async fn petals_classifies_an_http_error_status() {
    let adapter = petals::adapter(deps());
    let server = RecordingServer::start().await.unwrap();
    server.queue(Reply::json(429, &json!({"detail": "slow down"})));
    let error = chat_to(
        &adapter,
        &server,
        "",
        params(Some(template()), &[]),
        chat_request(json!({"max_tokens": 5})),
        None,
    )
    .await
    .unwrap_err();
    assert_eq!(
        (error.class, error.status, error.sent),
        (UpstreamErrorClass::RateLimited, Some(429), true)
    );
}

#[tokio::test]
async fn text_completion_sends_the_prompt_as_it_is_without_a_template() {
    let adapter = petals::adapter(deps());
    let server = RecordingServer::start().await.unwrap();
    server.queue(petals_reply("done"));
    let row = deployment_row("x", &server.base_url(), "upstream-model", params(None, &[]));
    let base = base_of(&row);
    let view = deployment_view(&row, &base);
    let creds = credentials(&adapter);
    let span = tracing::Span::none();
    let request: completions::Request =
        serde_json::from_value(json!({"model": "m", "prompt": "raw prompt", "max_tokens": 3}))
            .unwrap();
    let Outcome::Complete(response, _) = adapter
        .complete(call(request, &view, &creds, &span))
        .await
        .unwrap()
    else {
        panic!("a complete answer was expected");
    };
    assert_eq!(response.choices[0].text, "done");
    assert_eq!(form_of(&server.requests()[0])["inputs"], "raw prompt");
}

fn prediction(status: &str, base: &str, output: Value) -> Reply {
    Reply::json(
        200,
        &json!({
            "id": "p1", "status": status, "output": output,
            "urls": {"get": format!("{base}/v1/predictions/p1"), "cancel": format!("{base}/v1/predictions/p1/cancel")}
        }),
    )
}

async fn replicate_chat(
    server: &RecordingServer,
    timeouts: Option<Timeouts>,
    extra: Value,
    deployment: DeploymentParams,
) -> Result<String, UpstreamError> {
    chat_to(
        &replicate::adapter(deps()),
        server,
        "/v1",
        deployment,
        chat_request(extra),
        timeouts,
    )
    .await
}

#[tokio::test]
async fn replicate_creates_a_prediction_with_the_prompt_and_reads_a_finished_answer() {
    let server = RecordingServer::start().await.unwrap();
    server.queue(prediction(
        "succeeded",
        &server.base_url(),
        json!(["hel", "lo"]),
    ));
    let text = replicate_chat(&server, None, json!({}), params(Some(template()), &[]))
        .await
        .unwrap();
    assert_eq!(text, "hello");
    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    let sent = &requests[0];
    assert_eq!(
        (sent.method.as_str(), sent.path.as_str()),
        ("POST", "/v1/predictions")
    );
    assert_eq!(
        sent.header("authorization"),
        Some(format!("Bearer {KEY}").as_str())
    );
    assert!(
        sent.header("prefer")
            .is_some_and(|wait| wait.starts_with("wait="))
    );
    assert_eq!(
        sent.json(),
        json!({"version": "upstream-model", "input": {"prompt": "<b>I:[U]hi[/U]F:"}})
    );
}

#[tokio::test]
async fn replicate_polls_an_unfinished_prediction_at_its_get_url_until_it_settles() {
    let server = RecordingServer::start().await.unwrap();
    let base = server.base_url();
    server.queue(prediction("starting", &base, Value::Null));
    server.queue(prediction("processing", &base, Value::Null));
    server.queue(prediction("succeeded", &base, json!("done")));
    let text = replicate_chat(&server, None, json!({}), params(Some(template()), &[]))
        .await
        .unwrap();
    assert_eq!(text, "done");
    let paths: Vec<(String, String)> = server
        .requests()
        .into_iter()
        .map(|r| (r.method, r.path))
        .collect();
    assert_eq!(
        paths,
        [
            ("POST".to_owned(), "/v1/predictions".to_owned()),
            ("GET".to_owned(), "/v1/predictions/p1".to_owned()),
            ("GET".to_owned(), "/v1/predictions/p1".to_owned()),
        ]
    );
}

#[tokio::test]
async fn replicate_prediction_poll_is_bounded_by_the_request_budget() {
    let server = RecordingServer::start().await.unwrap();
    server.queue(prediction("processing", &server.base_url(), Value::Null));
    let timeouts = Timeouts {
        total_non_stream: Duration::from_secs(3),
        ..Timeouts::default()
    };
    let started = Instant::now();
    let error = replicate_chat(
        &server,
        Some(timeouts),
        json!({}),
        params(Some(template()), &[]),
    )
    .await
    .unwrap_err();
    assert_eq!(
        (error.class, error.sent),
        (UpstreamErrorClass::Timeout, true)
    );
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "{:?}",
        started.elapsed()
    );
    let requests = server.requests();
    assert!(requests.len() >= 2, "it polled");
    let last = requests.last().unwrap();
    assert_eq!(
        (last.method.as_str(), last.path.as_str()),
        ("POST", "/v1/predictions/p1/cancel")
    );
}

#[tokio::test]
async fn replicate_prediction_url_from_the_response_never_leaves_the_deployments_origin() {
    let server = RecordingServer::start().await.unwrap();
    let elsewhere = RecordingServer::start().await.unwrap();
    server.queue(prediction("starting", &elsewhere.base_url(), Value::Null));
    let error = replicate_chat(&server, None, json!({}), params(Some(template()), &[]))
        .await
        .unwrap_err();
    assert!(error.sent);
    assert!(
        elsewhere.requests().is_empty(),
        "no request, and no credential, went elsewhere"
    );
    assert_eq!(server.requests().len(), 1);
}

#[tokio::test]
async fn replicate_failed_and_canceled_predictions_are_server_errors_without_their_text() {
    for status in ["failed", "canceled"] {
        let server = RecordingServer::start().await.unwrap();
        server.queue(Reply::json(
            200,
            &json!({"id": "p1", "status": status, "error": "private model detail", "output": null}),
        ));
        let error = replicate_chat(&server, None, json!({}), params(Some(template()), &[]))
            .await
            .unwrap_err();
        assert_eq!(
            (error.class, error.sent),
            (UpstreamErrorClass::Server, true),
            "{status}"
        );
        assert!(!format!("{error:?}").contains("private"));
    }
}

#[tokio::test]
async fn replicate_refuses_a_malformed_answer() {
    for body in [
        json!({"status": "succeeded", "output": 5}),
        json!({"status": "succeeded", "output": ["a", 1]}),
        json!({"status": "succeeded"}),
        json!({"output": "x"}),
    ] {
        let server = RecordingServer::start().await.unwrap();
        server.queue(Reply::json(200, &body));
        let error = replicate_chat(&server, None, json!({}), params(Some(template()), &[]))
            .await
            .unwrap_err();
        assert_eq!(
            (error.class, error.sent),
            (UpstreamErrorClass::Server, true),
            "{body}"
        );
    }
}

#[tokio::test]
async fn replicate_forwards_no_sampling_parameter_it_has_no_documented_name_for() {
    let server = RecordingServer::start().await.unwrap();
    let error = replicate_chat(
        &server,
        None,
        json!({"temperature": 0.2, "max_tokens": 5}),
        params(Some(template()), &[]),
    )
    .await
    .unwrap_err();
    refused(&error);
    assert!(server.requests().is_empty());
    server.queue(prediction("succeeded", &server.base_url(), json!("ok")));
    let dropping = DeploymentParams {
        unsupported_params: UnsupportedPolicy::Drop,
        ..params(Some(template()), &[])
    };
    replicate_chat(
        &server,
        None,
        json!({"temperature": 0.2, "max_tokens": 5}),
        dropping,
    )
    .await
    .unwrap();
    let body = server.requests()[0].json();
    assert_eq!(body["input"].as_object().unwrap().len(), 1, "{body}");
}

#[test]
fn an_upstream_whose_cap_is_not_documented_as_enforced_cannot_be_bounded() {
    let row = deployment_row(
        "replicate",
        "http://127.0.0.1:1/v1",
        "meta/llama-2-13b-chat",
        params(None, &[]),
    );
    let base = base_of(&row);
    let view = deployment_view(&row, &base);
    let request = frozen(FrozenBody::Chat(chat_request(json!({"max_tokens": 5}))));
    // The model is priced under `replicate/` in the catalog: the provider-aware lookup finds it, so
    // the price check (ruling 118) passes and the unenforced cap is the reason.
    let priced = RestDeps {
        prices: Arc::new(super::wire::RealCatalog),
        ..deps()
    };
    let error = replicate::adapter(priced)
        .bound(&view, &request, &price())
        .unwrap_err();
    assert_eq!(error.reason, "output_cap_not_enforced");
}

/// Prices every model as the catalog's `replicate` row of `meta/llama-2-13b-chat`, so a bound gets
/// past the price check (ruling 118) to the cap.
struct PricedAsReplicate;

impl PriceLookup for PricedAsReplicate {
    fn model(&self, version: &PriceVersion, _: &ProviderId, _: &str) -> Option<Arc<CatalogEntry>> {
        super::wire::RealCatalog.model(
            version,
            &ProviderId("replicate".to_owned()),
            "meta/llama-2-13b-chat",
        )
    }
}

/// The petals README and the third-party TGI schema behind predibase describe the cap parameter
/// but state no hard ceiling (read 2026-12-11, coordinator's evidence standard of that day): a
/// priced call to either is unboundable, and the cap is still required.
#[test]
fn petals_and_predibase_caps_are_not_documented_as_enforced() {
    let priced = || RestDeps {
        prices: Arc::new(PricedAsReplicate),
        ..deps()
    };
    for (id, adapter) in [
        ("petals", petals::adapter(priced())),
        ("predibase", predibase::adapter(priced())),
    ] {
        let row = deployment_row(
            id,
            "http://127.0.0.1:1",
            "some/model",
            params(None, &[("tenant_id", "t1")]),
        );
        let base = base_of(&row);
        let view = deployment_view(&row, &base);
        let request = frozen(FrozenBody::Chat(chat_request(json!({"max_tokens": 5}))));
        let error = adapter.bound(&view, &request, &price()).unwrap_err();
        assert_eq!(error.reason, "output_cap_not_enforced", "{id}");
    }
}

#[test]
fn a_documented_cap_still_needs_a_price_for_the_model() {
    let row = deployment_row(
        "petals",
        "http://127.0.0.1:1",
        "no/such-model",
        params(None, &[]),
    );
    let base = base_of(&row);
    let view = deployment_view(&row, &base);
    let request = frozen(FrozenBody::Chat(chat_request(json!({"max_tokens": 5}))));
    let error = petals::adapter(deps())
        .bound(&view, &request, &price())
        .unwrap_err();
    assert_eq!(error.reason, "price_missing");
    assert!(
        error.refused_under_every_scope(),
        "refused with or without a hard budget"
    );
}

#[test]
fn the_adapters_serve_chat_and_text_completion_only_with_an_estimated_usage_source() {
    for adapter in [petals::adapter(deps()), replicate::adapter(deps())] {
        let row = deployment_row("x", "http://127.0.0.1:1", "m", params(None, &[]));
        let base = base_of(&row);
        let view = deployment_view(&row, &base);
        let capabilities = adapter.capabilities(&view);
        let protocols: Vec<_> = capabilities.native.iter().collect();
        assert_eq!(
            protocols,
            [
                litellm_ports::provider::Protocol::Chat,
                litellm_ports::provider::Protocol::TextCompletion
            ]
        );
        assert!(
            capabilities
                .usage_source
                .values()
                .all(|source| *source == UsageSource::Estimated)
        );
    }
}

async fn complete_via(
    adapter: &PromptAdapter,
    server: &RecordingServer,
    model: &str,
    deployment: DeploymentParams,
    request: Value,
) -> Result<String, UpstreamError> {
    let row = deployment_row("triton", &server.base_url(), model, deployment);
    let base = base_of(&row);
    let view = deployment_view(&row, &base);
    let creds = credentials(adapter);
    let span = tracing::Span::none();
    let request: completions::Request = serde_json::from_value(request).unwrap();
    match adapter
        .complete(call(request, &view, &creds, &span))
        .await?
    {
        Outcome::Complete(response, usage) => {
            assert_eq!(usage.usage_source, UsageSource::Estimated);
            Ok(response.choices[0].text.clone())
        }
        Outcome::Stream(_) => panic!("a complete answer was expected"),
    }
}

fn triton_reply(text: &str) -> Reply {
    Reply::json(
        200,
        &json!({"model_name": "m", "model_version": "1", "text_output": text}),
    )
}

#[tokio::test]
async fn triton_sends_the_prompt_and_the_deployments_parameters_and_nothing_it_maps_itself() {
    let adapter = triton::adapter(deps());
    let server = RecordingServer::start().await.unwrap();
    server.queue(triton_reply("out"));
    let text = complete_via(
        &adapter,
        &server,
        "upstream-model",
        params(
            None,
            &[(
                "parameters",
                r#"{"max_tokens": 16, "temperature": 0.5, "greedy": true, "tag": "x"}"#,
            )],
        ),
        json!({"model": "m", "prompt": "hello"}),
    )
    .await
    .unwrap();
    assert_eq!(text, "out");
    let sent = &server.requests()[0];
    assert_eq!(
        (sent.method.as_str(), sent.path.as_str()),
        ("POST", "/v2/models/upstream-model/generate")
    );
    assert_eq!(
        sent.header("authorization"),
        Some(format!("Bearer {KEY}").as_str())
    );
    assert_eq!(
        sent.json(),
        json!({
            "text_input": "hello",
            "parameters": {"max_tokens": 16, "temperature": 0.5, "greedy": true, "tag": "x"}
        })
    );
}

#[tokio::test]
async fn triton_without_deployment_parameters_sends_only_the_prompt() {
    let adapter = triton::adapter(deps());
    let server = RecordingServer::start().await.unwrap();
    server.queue(triton_reply("out"));
    complete_via(
        &adapter,
        &server,
        "m",
        params(None, &[]),
        json!({"model": "m", "prompt": "p"}),
    )
    .await
    .unwrap();
    assert_eq!(server.requests()[0].json(), json!({"text_input": "p"}));
}

#[tokio::test]
async fn triton_never_maps_a_client_parameter_to_a_backend_name() {
    let adapter = triton::adapter(deps());
    for extra in [
        json!({"max_tokens": 5}),
        json!({"temperature": 0.1}),
        json!({"top_p": 0.2}),
    ] {
        let server = RecordingServer::start().await.unwrap();
        let mut body = json!({"model": "m", "prompt": "p"});
        body.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let error = complete_via(&adapter, &server, "m", params(None, &[]), body)
            .await
            .unwrap_err();
        refused(&error);
        assert!(server.requests().is_empty(), "{extra}");
    }
    let server = RecordingServer::start().await.unwrap();
    server.queue(triton_reply("out"));
    let dropping = DeploymentParams {
        unsupported_params: UnsupportedPolicy::Drop,
        ..params(None, &[])
    };
    complete_via(
        &adapter,
        &server,
        "m",
        dropping,
        json!({"model": "m", "prompt": "p", "max_tokens": 5}),
    )
    .await
    .unwrap();
    assert_eq!(server.requests()[0].json(), json!({"text_input": "p"}));
}

#[tokio::test]
async fn triton_refuses_a_model_name_that_could_change_the_path_and_encodes_the_rest() {
    let adapter = triton::adapter(deps());
    for model in ["..", ".", ""] {
        let server = RecordingServer::start().await.unwrap();
        let error = complete_via(
            &adapter,
            &server,
            model,
            params(None, &[]),
            json!({"model": "m", "prompt": "p"}),
        )
        .await
        .unwrap_err();
        refused(&error);
        assert!(server.requests().is_empty(), "{model:?}");
    }
    let server = RecordingServer::start().await.unwrap();
    server.queue(triton_reply("out"));
    complete_via(
        &adapter,
        &server,
        "a/b?c",
        params(None, &[]),
        json!({"model": "m", "prompt": "p"}),
    )
    .await
    .unwrap();
    assert_eq!(server.requests()[0].path, "/v2/models/a%2Fb%3Fc/generate");
}

#[tokio::test]
async fn triton_misconfigured_parameters_fail_as_a_server_error_before_anything_is_sent() {
    let adapter = triton::adapter(deps());
    for raw in [
        "not json",
        "[1]",
        r#"{"nested": {"a": 1}}"#,
        r#"{"stream": true}"#,
        r#"{"list": [1]}"#,
    ] {
        let server = RecordingServer::start().await.unwrap();
        let error = complete_via(
            &adapter,
            &server,
            "m",
            params(None, &[("parameters", raw)]),
            json!({"model": "m", "prompt": "p"}),
        )
        .await
        .unwrap_err();
        assert_eq!(
            (error.class, error.sent),
            (UpstreamErrorClass::Server, false),
            "{raw}"
        );
        assert!(server.requests().is_empty(), "{raw}");
    }
}

#[tokio::test]
async fn triton_reads_an_error_in_a_200_body_and_an_http_error_as_failures() {
    let adapter = triton::adapter(deps());
    let server = RecordingServer::start().await.unwrap();
    server.queue(Reply::json(200, &json!({"error": "model exploded"})));
    let error = complete_via(
        &adapter,
        &server,
        "m",
        params(None, &[]),
        json!({"model": "m", "prompt": "p"}),
    )
    .await
    .unwrap_err();
    assert_eq!(
        (error.class, error.sent),
        (UpstreamErrorClass::Server, true)
    );
    assert!(!format!("{error:?}").contains("exploded"));
    server.queue(Reply::json(400, &json!({"error": "bad"})));
    let error = complete_via(
        &adapter,
        &server,
        "m",
        params(None, &[]),
        json!({"model": "m", "prompt": "p"}),
    )
    .await
    .unwrap_err();
    assert_eq!(
        (error.class, error.status),
        (UpstreamErrorClass::BadRequest, Some(400))
    );
    server.queue(Reply::json(200, &json!({"model_name": "m"})));
    let error = complete_via(
        &adapter,
        &server,
        "m",
        params(None, &[]),
        json!({"model": "m", "prompt": "p"}),
    )
    .await
    .unwrap_err();
    assert_eq!(
        (error.class, error.sent),
        (UpstreamErrorClass::Server, true)
    );
}

#[test]
fn triton_serves_text_completion_and_embeddings_and_an_unpriced_model_is_refused_for_its_price() {
    let adapter = triton::adapter(deps());
    let row = deployment_row("triton", "http://127.0.0.1:1", "m", params(None, &[]));
    let base = base_of(&row);
    let view = deployment_view(&row, &base);
    let protocols: Vec<_> = adapter.capabilities(&view).native.iter().collect();
    // [协调方按推荐裁定 2026-12-07：ruling 189] embeddings joined text completion.
    assert_eq!(
        protocols,
        [
            litellm_ports::provider::Protocol::TextCompletion,
            litellm_ports::provider::Protocol::Embeddings
        ]
    );
    assert!(triton::adapter(deps()).ports().chat.is_none());
    // Ruling 118: the catalog has no triton row, so the price is refused before the cap triton
    // does not enforce (a priced model with an unenforced cap is the replicate case above).
    let request = frozen(FrozenBody::Chat(chat_request(json!({"max_tokens": 5}))));
    let error = adapter.bound(&view, &request, &price()).unwrap_err();
    assert_eq!(error.reason, "price_missing");
    assert!(
        error.refused_under_every_scope(),
        "refused with or without a hard budget"
    );
}

fn nlp_reply(text: &str, input: u64, output: u64) -> Reply {
    Reply::json(
        200,
        &json!({"generated_text": text, "nb_input_tokens": input, "nb_generated_tokens": output}),
    )
}

#[tokio::test]
async fn nlp_cloud_posts_the_rendered_prompt_under_the_model_with_a_token_credential() {
    let adapter = nlp_cloud::adapter(deps());
    let server = RecordingServer::start().await.unwrap();
    server.queue(nlp_reply("hi there", 4, 2));
    let (text, usage) = chat_with_usage(
        &adapter,
        &server,
        "/v1",
        params(Some(template()), &[]),
        chat_request(json!({
            "max_tokens": 12, "temperature": 0.3, "top_p": 0.8, "top_k": 30, "repetition_penalty": 1.2
        })),
        None,
    )
    .await
    .unwrap();
    assert_eq!(text, "hi there");
    assert_eq!(
        (usage.input_uncached, usage.output_text, usage.usage_source),
        (4, 2, UsageSource::Upstream)
    );
    let sent = &server.requests()[0];
    assert_eq!(
        (sent.method.as_str(), sent.path.as_str()),
        ("POST", "/v1/upstream-model/generation")
    );
    assert_eq!(
        sent.header("authorization"),
        Some(format!("Token {KEY}").as_str())
    );
    let body = sent.json();
    assert_eq!(body["text"], "<b>I:[U]hi[/U]F:");
    assert_eq!(
        (
            &body["max_length"],
            &body["length_no_input"],
            &body["remove_input"]
        ),
        (&json!(12), &json!(true), &json!(true))
    );
    assert_eq!(
        (
            &body["temperature"],
            &body["top_p"],
            &body["top_k"],
            &body["repetition_penalty"]
        ),
        (&json!(0.3), &json!(0.8), &json!(30), &json!(1.2))
    );
}

#[tokio::test]
async fn nlp_cloud_settles_on_an_estimate_when_the_answer_carries_no_counts() {
    let adapter = nlp_cloud::adapter(deps());
    let server = RecordingServer::start().await.unwrap();
    server.queue(Reply::json(
        200,
        &json!({"generated_text": "x", "nb_input_tokens": 3}),
    ));
    let (_, usage) = chat_with_usage(
        &adapter,
        &server,
        "/v1",
        params(Some(template()), &[]),
        chat_request(json!({})),
        None,
    )
    .await
    .unwrap();
    assert_eq!(usage.usage_source, UsageSource::Estimated);
}

#[tokio::test]
async fn nlp_cloud_refuses_what_it_cannot_express_and_reads_failures() {
    let adapter = nlp_cloud::adapter(deps());
    for extra in [
        json!({"stop": ["x"]}),
        json!({"n": 2}),
        json!({"top_k": -1}),
        json!({"repetition_penalty": "x"}),
        json!({"seed": 1}),
    ] {
        let server = RecordingServer::start().await.unwrap();
        let error = chat_to(
            &adapter,
            &server,
            "/v1",
            params(Some(template()), &[]),
            chat_request(extra.clone()),
            None,
        )
        .await
        .unwrap_err();
        refused(&error);
        assert!(server.requests().is_empty(), "{extra}");
    }
    for (reply, class) in [
        (
            Reply::json(200, &json!({"error": "quota"})),
            UpstreamErrorClass::Server,
        ),
        (
            Reply::json(200, &json!({"nb_input_tokens": 1})),
            UpstreamErrorClass::Server,
        ),
        (
            Reply::json(401, &json!({"detail": "bad key"})),
            UpstreamErrorClass::Auth,
        ),
    ] {
        let server = RecordingServer::start().await.unwrap();
        server.queue(reply);
        let error = chat_to(
            &adapter,
            &server,
            "/v1",
            params(Some(template()), &[]),
            chat_request(json!({})),
            None,
        )
        .await
        .unwrap_err();
        assert_eq!((error.class, error.sent), (class, true));
        assert!(!format!("{error:?}").contains("quota"));
    }
}

#[tokio::test]
async fn predibase_posts_inputs_and_bounded_parameters_under_the_tenants_deployment() {
    let adapter = predibase::adapter(deps());
    let server = RecordingServer::start().await.unwrap();
    server.queue(Reply::json(200, &json!({"generated_text": "answer"})));
    let text = chat_to(
        &adapter,
        &server,
        "",
        params(Some(template()), &[("tenant_id", "t1")]),
        chat_request(json!({
            "max_completion_tokens": 20, "temperature": 0.4, "top_p": 0.9, "seed": 7,
            "stop": ["a", "b"], "top_k": 10, "repetition_penalty": 1.1
        })),
        None,
    )
    .await
    .unwrap();
    assert_eq!(text, "answer");
    let sent = &server.requests()[0];
    assert_eq!(sent.path, "/t1/deployments/v2/llms/upstream-model/generate");
    assert_eq!(
        sent.header("authorization"),
        Some(format!("Bearer {KEY}").as_str())
    );
    let body = sent.json();
    assert_eq!(body["inputs"], "<b>I:[U]hi[/U]F:");
    let parameters = &body["parameters"];
    assert_eq!(parameters["max_new_tokens"], 20);
    assert_eq!(parameters["return_full_text"], false);
    assert_eq!(parameters["details"], false);
    assert_eq!(
        (
            &parameters["temperature"],
            &parameters["top_p"],
            &parameters["seed"],
            &parameters["stop"]
        ),
        (&json!(0.4), &json!(0.9), &json!(7), &json!(["a", "b"]))
    );
    assert_eq!(
        (&parameters["top_k"], &parameters["repetition_penalty"]),
        (&json!(10), &json!(1.1))
    );
}

#[tokio::test]
async fn predibase_needs_a_tenant_and_an_output_cap_and_refuses_values_its_schema_forbids() {
    let adapter = predibase::adapter(deps());
    let server = RecordingServer::start().await.unwrap();
    let error = chat_to(
        &adapter,
        &server,
        "",
        params(Some(template()), &[]),
        chat_request(json!({"max_tokens": 5})),
        None,
    )
    .await
    .unwrap_err();
    assert_eq!(
        (error.class, error.sent),
        (UpstreamErrorClass::Server, false)
    );
    let tenant = params(Some(template()), &[("tenant_id", "t1")]);
    let error = chat_to(&adapter, &server, "", tenant, chat_request(json!({})), None)
        .await
        .unwrap_err();
    refused(&error);
    for extra in [
        json!({"temperature": 0.0}),
        json!({"top_p": 0.0}),
        json!({"top_p": 1.5}),
        json!({"stop": ["1", "2", "3", "4", "5"]}),
        json!({"top_k": 0}),
        json!({"repetition_penalty": 0}),
        json!({"n": 2}),
        json!({"response_format": {"type": "json_object"}}),
    ] {
        let mut body = extra.clone();
        body["max_tokens"] = json!(5);
        let error = chat_to(
            &adapter,
            &server,
            "",
            params(Some(template()), &[("tenant_id", "t1")]),
            chat_request(body),
            None,
        )
        .await
        .unwrap_err();
        refused(&error);
    }
    assert!(server.requests().is_empty());
}

#[tokio::test]
async fn predibase_encodes_the_tenant_and_model_as_single_path_segments_and_reads_failures() {
    let adapter = predibase::adapter(deps());
    let server = RecordingServer::start().await.unwrap();
    server.queue(Reply::json(200, &json!({"generated_text": "x"})));
    let row = deployment_row(
        "predibase",
        &server.base_url(),
        "a/b",
        params(
            Some(template()),
            &[("tenant_id", "t/1"), ("default_max_tokens", "4")],
        ),
    );
    let base = base_of(&row);
    let view = deployment_view(&row, &base);
    let creds = credentials(&adapter);
    let span = tracing::Span::none();
    adapter
        .chat(call(chat_request(json!({})), &view, &creds, &span))
        .await
        .unwrap();
    assert_eq!(
        server.requests()[0].path,
        "/t%2F1/deployments/v2/llms/a%2Fb/generate"
    );
    for reply in [
        Reply::json(200, &json!({"error": "overloaded", "error_type": "x"})),
        Reply::json(200, &json!({"details": {}})),
    ] {
        server.queue(reply);
        let error = adapter
            .chat(call(chat_request(json!({})), &view, &creds, &span))
            .await
            .err()
            .unwrap();
        assert_eq!(
            (error.class, error.sent),
            (UpstreamErrorClass::Server, true)
        );
        assert!(!format!("{error:?}").contains("overloaded"));
    }
    server.queue(Reply::json(
        422,
        &json!({"error": "bad", "error_type": "validation"}),
    ));
    let error = adapter
        .chat(call(chat_request(json!({})), &view, &creds, &span))
        .await
        .err()
        .unwrap();
    assert_eq!(
        (error.class, error.status),
        (UpstreamErrorClass::BadRequest, Some(422))
    );
}

#[tokio::test]
async fn the_estimated_usage_adapters_never_read_counts_the_answer_happens_to_carry() {
    let server = RecordingServer::start().await.unwrap();
    server.queue(Reply::json(
        200,
        &json!({"ok": true, "outputs": "x", "nb_input_tokens": 9, "nb_generated_tokens": 9}),
    ));
    let (_, usage) = chat_with_usage(
        &petals::adapter(deps()),
        &server,
        "",
        params(Some(template()), &[]),
        chat_request(json!({"max_tokens": 3})),
        None,
    )
    .await
    .unwrap();
    assert_eq!(usage.usage_source, UsageSource::Estimated);
    assert_eq!(usage.input_uncached, 0);
}

fn sap_reply(content: Value, finish: Value, usage: Value) -> Reply {
    Reply::json(
        200,
        &json!({"request_id": "r1", "final_result": {
            "id": "x", "object": "chat.completion", "model": "m",
            "choices": [{"index": 0, "message": {"role": "assistant", "content": content}, "finish_reason": finish}],
            "usage": usage
        }}),
    )
}

async fn sap_chat(
    server: &RecordingServer,
    pairs: &[(&str, &str)],
    request: chat::Request,
) -> Result<(chat::Response, litellm_domain::usage::Usage), UpstreamError> {
    let adapter = sap::adapter(deps());
    let row = deployment_row(
        "sap",
        &format!("{}/v2/inference/deployments/d1", server.base_url()),
        "upstream-model",
        with_provider_params(pairs),
    );
    let base = base_of(&row);
    let view = deployment_view(&row, &base);
    let creds = credentials(&adapter);
    let span = tracing::Span::none();
    match adapter.chat(call(request, &view, &creds, &span)).await? {
        Outcome::Complete(response, usage) => Ok((response, usage)),
        Outcome::Stream(_) => panic!("a complete answer was expected"),
    }
}

#[tokio::test]
async fn sap_posts_the_messages_to_the_orchestration_deployment_and_settles_on_its_counts() {
    let server = RecordingServer::start().await.unwrap();
    server.queue(sap_reply(
        json!("fine"),
        json!("length"),
        json!({"prompt_tokens": 7, "completion_tokens": 3, "total_tokens": 10}),
    ));
    let (response, usage) = sap_chat(
        &server,
        &[("resource_group", "team-a")],
        chat_request(json!({
            "max_tokens": 20, "temperature": 0.5, "top_p": 0.9, "stop": ["x"],
            "messages": [
                {"role": "system", "content": "be brief"},
                {"role": "user", "content": [{"type": "text", "text": "h"}, {"type": "text", "text": "i"}]},
                {"role": "assistant", "content": "ok"},
                {"role": "user", "content": "again"}
            ]
        })),
    )
    .await
    .unwrap();
    let message = &response.choices[0];
    assert_eq!(
        message.message.content.value().map(String::as_str),
        Some("fine")
    );
    assert_eq!(
        message.finish_reason.value().map(String::as_str),
        Some("length")
    );
    assert_eq!(
        (usage.input_uncached, usage.output_text, usage.usage_source),
        (7, 3, UsageSource::Upstream)
    );
    let sent = &server.requests()[0];
    assert_eq!(
        (sent.method.as_str(), sent.path.as_str()),
        ("POST", "/v2/inference/deployments/d1/v2/completion")
    );
    assert_eq!(
        sent.header("authorization"),
        Some(format!("Bearer {KEY}").as_str())
    );
    assert_eq!(sent.header("ai-resource-group"), Some("team-a"));
    assert_eq!(sent.header("ai-client-type"), Some("LiteLLM"));
    assert_eq!(
        sent.json(),
        json!({"config": {"modules": {"prompt_templating": {
            "prompt": {"template": [
                {"role": "system", "content": "be brief"},
                {"role": "user", "content": "hi"},
                {"role": "assistant", "content": "ok"},
                {"role": "user", "content": "again"}
            ]},
            "model": {
                "name": "upstream-model",
                "params": {"max_tokens": 20, "temperature": 0.5, "top_p": 0.9, "stop": ["x"]},
                "version": "latest"
            }
        }}}})
    );
}

#[tokio::test]
async fn sap_uses_the_default_resource_group_and_settles_on_an_estimate_without_counts() {
    let server = RecordingServer::start().await.unwrap();
    server.queue(sap_reply(
        json!("x"),
        Value::Null,
        json!({"prompt_tokens": 7}),
    ));
    let (response, usage) = sap_chat(&server, &[], chat_request(json!({})))
        .await
        .unwrap();
    assert_eq!(
        response.choices[0]
            .finish_reason
            .value()
            .map(String::as_str),
        Some("stop")
    );
    assert_eq!(usage.usage_source, UsageSource::Estimated);
    assert_eq!(
        server.requests()[0].header("ai-resource-group"),
        Some("default")
    );
    assert_eq!(
        server.requests()[0].json()["config"]["modules"]["prompt_templating"]["model"]["params"],
        json!({})
    );
}

#[tokio::test]
async fn sap_refuses_before_sending_what_the_orchestration_template_here_cannot_carry() {
    for (case, request) in [
        chat_request(json!({"tools": [{"type": "function", "function": {"name": "f"}}]})),
        chat_request(json!({"response_format": {"type": "json_object"}})),
        chat_request(json!({"n": 2})),
        chat_request(json!({"seed": 1})),
        chat_request(json!({"stream": true})),
        chat_request(json!({"messages": [{"role": "developer", "content": "d"}]})),
        chat_request(json!({"messages": [{"role": "tool", "tool_call_id": "c", "content": "t"}]})),
        chat_request(json!({"messages": [{"role": "user", "content": [
            {"type": "image_url", "image_url": {"url": "https://example.test/a.png"}}
        ]}]})),
    ]
    .into_iter()
    .enumerate()
    {
        let server = RecordingServer::start().await.unwrap();
        refused(&sap_chat(&server, &[], request).await.unwrap_err());
        assert!(server.requests().is_empty(), "case {case}");
    }
    let server = RecordingServer::start().await.unwrap();
    let error = sap_chat(&server, &[("resource_group", "")], chat_request(json!({})))
        .await
        .unwrap_err();
    assert_eq!(
        (error.class, error.sent),
        (UpstreamErrorClass::Server, false)
    );
    assert!(server.requests().is_empty());
    assert!(sap::adapter(deps()).ports().completions.is_none());
}

#[tokio::test]
async fn sap_reads_an_answer_it_cannot_express_as_a_failure() {
    let call_one =
        json!([{"id": "c", "type": "function", "function": {"name": "f", "arguments": "{}"}}]);
    let two_choices = json!({"final_result": {"choices": [
        {"message": {"content": "a"}}, {"message": {"content": "b"}}
    ]}});
    for (reply, class, sent) in [
        (
            Reply::json(
                200,
                &json!({"final_result": {"choices": [
                    {"message": {"content": "text", "tool_calls": call_one}, "finish_reason": "stop"}
                ]}}),
            ),
            UpstreamErrorClass::Server,
            true,
        ),
        (
            Reply::json(200, &two_choices),
            UpstreamErrorClass::Server,
            true,
        ),
        (
            sap_reply(Value::Null, json!("stop"), Value::Null),
            UpstreamErrorClass::Server,
            true,
        ),
        (
            sap_reply(json!("x"), json!("something_new"), Value::Null),
            UpstreamErrorClass::Server,
            true,
        ),
        (
            Reply::json(200, &json!({"request_id": "r"})),
            UpstreamErrorClass::Server,
            true,
        ),
        (
            Reply::json(401, &json!({"code": 401, "message": "bad token"})),
            UpstreamErrorClass::Auth,
            true,
        ),
    ] {
        let server = RecordingServer::start().await.unwrap();
        server.queue(reply);
        let error = sap_chat(&server, &[], chat_request(json!({})))
            .await
            .unwrap_err();
        assert_eq!((error.class, error.sent), (class, sent));
        assert!(!format!("{error:?}").contains("bad token"));
    }
}

struct RecordingSigner(std::sync::Mutex<Vec<(String, String, String, String)>>);

impl litellm_ports::provider::AwsCredentials for RecordingSigner {
    fn sign<'a>(
        &'a self,
        req: &'a mut http::Request<bytes::Bytes>,
        service: &'a str,
        region: &'a str,
        _: std::time::SystemTime,
    ) -> futures_util::future::BoxFuture<'a, Result<(), litellm_ports::provider::SigningError>>
    {
        Box::pin(async move {
            self.0.lock().unwrap().push((
                service.to_owned(),
                region.to_owned(),
                req.uri().path().to_owned(),
                req.headers()
                    .get("content-type")
                    .map(|value| value.to_str().unwrap().to_owned())
                    .unwrap_or_default(),
            ));
            req.headers_mut()
                .insert("authorization", "AWS4-TEST".parse().unwrap());
            Ok(())
        })
    }

    fn session_keys(
        &self,
    ) -> futures_util::future::BoxFuture<
        '_,
        Result<litellm_ports::provider::AwsSessionKeys, litellm_ports::provider::SigningError>,
    > {
        Box::pin(std::future::ready(Err(
            litellm_ports::provider::SigningError("test signer has no session keys".to_owned()),
        )))
    }
}

async fn sagemaker_chat(
    base: &str,
    org_owned: bool,
    pairs: &[(&str, &str)],
    credentials: ResolvedCredentials,
    request: chat::Request,
) -> Result<String, UpstreamError> {
    let adapter = sagemaker::adapter(deps());
    let mut row = deployment_row(
        "sagemaker",
        base,
        "my-endpoint",
        params(
            Some(PromptTemplate {
                bos_token: "<s>".to_owned(),
                ..template()
            }),
            pairs,
        ),
    );
    if org_owned {
        row.owner_org = Some(litellm_domain::ids::OrgId::new(ulid::Ulid::new()));
    }
    let base = base_of(&row);
    let view = deployment_view(&row, &base);
    let span = tracing::Span::none();
    match adapter
        .chat(call(request, &view, &credentials, &span))
        .await?
    {
        Outcome::Complete(response, _) => Ok(response.choices[0]
            .message
            .content
            .value()
            .cloned()
            .unwrap_or_default()),
        Outcome::Stream(_) => panic!("a complete answer was expected"),
    }
}

fn signer() -> (Arc<RecordingSigner>, ResolvedCredentials) {
    let signer = Arc::new(RecordingSigner(Default::default()));
    let credentials = ResolvedCredentials::AwsSigV4(signer.clone());
    (signer, credentials)
}

#[tokio::test]
async fn sagemaker_signs_and_posts_the_rendered_prompt_to_the_endpoints_invocations() {
    let server = RecordingServer::start().await.unwrap();
    server.queue(Reply::json(
        200,
        &json!([{"generated_text": "<s>I:[U]hi[/U]F:answer"}]),
    ));
    let (signer, credentials) = signer();
    let text = sagemaker_chat(
        &server.base_url(),
        false,
        &[("region", "eu-west-1")],
        credentials,
        chat_request(json!({"max_tokens": 9, "temperature": 0.4, "top_p": 0.8, "stop": ["x"]})),
    )
    .await
    .unwrap();
    assert_eq!(text, "answer");
    let sent = &server.requests()[0];
    assert_eq!(
        (sent.method.as_str(), sent.path.as_str()),
        ("POST", "/endpoints/my-endpoint/invocations")
    );
    assert_eq!(sent.header("authorization"), Some("AWS4-TEST"));
    assert_eq!(
        sent.json(),
        json!({"inputs": "<s>I:[U]hi[/U]F:", "parameters": {
            "max_new_tokens": 9, "temperature": 0.4, "top_p": 0.8, "stop": ["x"]
        }})
    );
    assert_eq!(
        *signer.0.lock().unwrap(),
        vec![(
            "sagemaker".to_owned(),
            "eu-west-1".to_owned(),
            "/endpoints/my-endpoint/invocations".to_owned(),
            "application/json".to_owned()
        )]
    );
}

#[tokio::test]
async fn sagemaker_reads_generation_and_keeps_an_echo_that_is_not_a_template_prefix() {
    for (reply, expected) in [
        (json!({"generation": "plain"}), "plain"),
        (json!({"generated_text": "<s>I:[U]hi[/U]F:tail"}), "tail"),
        (
            json!({"generated_text": "I:[U]hi[/U]F:kept"}),
            "I:[U]hi[/U]F:kept",
        ),
    ] {
        let server = RecordingServer::start().await.unwrap();
        server.queue(Reply::json(200, &reply));
        let (_, credentials) = signer();
        let text = sagemaker_chat(
            &server.base_url(),
            false,
            &[("region", "us-east-1")],
            credentials,
            chat_request(json!({})),
        )
        .await
        .unwrap();
        assert_eq!(text, expected);
    }
}

#[tokio::test]
async fn sagemaker_fails_closed_on_answers_it_cannot_read_and_on_what_it_cannot_express() {
    for reply in [
        json!({"other": 1}),
        json!([]),
        json!({"generation": 5}),
        json!("x"),
    ] {
        let server = RecordingServer::start().await.unwrap();
        server.queue(Reply::json(200, &reply));
        let (_, credentials) = signer();
        let error = sagemaker_chat(
            &server.base_url(),
            false,
            &[("region", "us-east-1")],
            credentials,
            chat_request(json!({})),
        )
        .await
        .unwrap_err();
        assert_eq!(
            (error.class, error.sent),
            (UpstreamErrorClass::Server, true)
        );
    }
    for extra in [
        json!({"temperature": 0}),
        json!({"max_tokens": 0}),
        json!({"n": 2}),
        json!({"stream": true}),
        json!({"tools": [{"type": "function", "function": {"name": "f"}}]}),
    ] {
        let server = RecordingServer::start().await.unwrap();
        let (_, credentials) = signer();
        let error = sagemaker_chat(
            &server.base_url(),
            false,
            &[("region", "us-east-1")],
            credentials,
            chat_request(extra.clone()),
        )
        .await
        .unwrap_err();
        refused(&error);
        assert!(server.requests().is_empty(), "{extra}");
    }
}

#[tokio::test]
async fn sagemaker_only_sends_under_an_aws_identity_and_a_resolvable_region() {
    let server = RecordingServer::start().await.unwrap();
    for credentials in [
        ResolvedCredentials::None,
        ResolvedCredentials::Header {
            name: http::HeaderName::from_static("authorization"),
            value: SecretValue::new("Bearer x"),
        },
    ] {
        let error = sagemaker_chat(
            &server.base_url(),
            false,
            &[("region", "us-east-1")],
            credentials,
            chat_request(json!({})),
        )
        .await
        .unwrap_err();
        assert_eq!((error.class, error.sent), (UpstreamErrorClass::Auth, false));
    }
    for region in ["", "US-EAST-1", "us east", "../x"] {
        let (signer, credentials) = signer();
        let error = sagemaker_chat(
            &server.base_url(),
            false,
            &[("region", region)],
            credentials,
            chat_request(json!({})),
        )
        .await
        .unwrap_err();
        assert_eq!(
            (error.class, error.sent),
            (UpstreamErrorClass::Server, false)
        );
        assert!(signer.0.lock().unwrap().is_empty());
    }
    let (_, credentials) = signer();
    let error = sagemaker_chat(
        &server.base_url(),
        false,
        &[],
        credentials,
        chat_request(json!({})),
    )
    .await
    .unwrap_err();
    assert_eq!(
        (error.class, error.sent),
        (UpstreamErrorClass::Server, false)
    );
    assert!(server.requests().is_empty());
    assert!(
        sagemaker::adapter(deps())
            .credentials_for(&SecretValue::new(KEY))
            .is_none()
    );
}

#[tokio::test]
async fn an_organizations_sagemaker_endpoint_must_be_an_official_runtime_host_in_its_region() {
    for (base, region) in [
        ("http://runtime.sagemaker.us-east-1.amazonaws.com", None),
        (
            "https://runtime.sagemaker.us-east-1.amazonaws.com:8443",
            None,
        ),
        (
            "https://user@runtime.sagemaker.us-east-1.amazonaws.com",
            None,
        ),
        (
            "https://runtime.sagemaker.us-east-1.amazonaws.com",
            Some("us-west-2"),
        ),
        (
            "https://runtime.sagemaker.us-east-1.amazonaws.com.evil.test",
            None,
        ),
        (
            "https://evil.test/runtime.sagemaker.us-east-1.amazonaws.com",
            None,
        ),
        ("https://sagemaker.us-east-1.amazonaws.com", None),
        ("https://other.sagemaker.us-east-1.amazonaws.com", None),
        ("https://bedrock-runtime.us-east-1.amazonaws.com", None),
        ("https://runtime.sagemaker.us-east-1.amazonaws.org", None),
        ("https://127.0.0.1", Some("us-east-1")),
    ] {
        let (signer, credentials) = signer();
        let pairs: Vec<(&str, &str)> = region.map(|r| ("region", r)).into_iter().collect();
        let error = sagemaker_chat(base, true, &pairs, credentials, chat_request(json!({})))
            .await
            .unwrap_err();
        assert_eq!(
            (error.class, error.sent),
            (UpstreamErrorClass::Server, false),
            "{base}"
        );
        assert!(signer.0.lock().unwrap().is_empty(), "{base}");
    }
}

type SignedRequest = (String, String, String, Vec<u8>);

#[derive(Default)]
struct RecordingOciSigner(std::sync::Mutex<Vec<SignedRequest>>);

impl litellm_ports::provider::OciSigner for RecordingOciSigner {
    fn sign(
        &self,
        request: &mut http::Request<bytes::Bytes>,
    ) -> Result<(), litellm_ports::provider::SigningError> {
        self.0.lock().unwrap().push((
            request.method().to_string(),
            request.uri().path().to_owned(),
            request
                .headers()
                .get("content-type")
                .map(|value| value.to_str().unwrap().to_owned())
                .unwrap_or_default(),
            request.body().to_vec(),
        ));
        request
            .headers_mut()
            .insert("authorization", "OCI-TEST".parse().unwrap());
        Ok(())
    }
}

fn oci_signer() -> (Arc<RecordingOciSigner>, ResolvedCredentials) {
    let signer = Arc::new(RecordingOciSigner::default());
    let credentials = ResolvedCredentials::OciSignature(signer.clone());
    (signer, credentials)
}

const OCI_COMPARTMENT: &str = "ocid1.compartment.oc1..aaaa";

async fn oci_chat(
    base: &str,
    org_owned: bool,
    model: &str,
    pairs: &[(&str, &str)],
    credentials: ResolvedCredentials,
    request: chat::Request,
) -> Result<(chat::Response, litellm_domain::usage::Usage), UpstreamError> {
    let adapter = oci::adapter(deps());
    let mut row = deployment_row("oci", base, model, with_provider_params(pairs));
    if org_owned {
        row.owner_org = Some(litellm_domain::ids::OrgId::new(ulid::Ulid::new()));
    }
    let base = base_of(&row);
    let view = deployment_view(&row, &base);
    let span = tracing::Span::none();
    match adapter
        .chat(call(request, &view, &credentials, &span))
        .await?
    {
        Outcome::Complete(response, usage) => Ok((response, usage)),
        Outcome::Stream(_) => panic!("a complete answer was expected"),
    }
}

async fn oci_chat_to(
    server: &RecordingServer,
    model: &str,
    extra_pairs: &[(&str, &str)],
    request: chat::Request,
) -> Result<(chat::Response, litellm_domain::usage::Usage), UpstreamError> {
    let (_, credentials) = oci_signer();
    let mut pairs = vec![("compartment_id", OCI_COMPARTMENT)];
    pairs.extend_from_slice(extra_pairs);
    oci_chat(
        &server.base_url(),
        false,
        model,
        &pairs,
        credentials,
        request,
    )
    .await
}

fn generic_answer(parts: Value, finish: Value, usage: Value) -> Reply {
    Reply::json(
        200,
        &json!({"modelId": "m", "modelVersion": "1", "chatResponse": {
            "apiFormat": "GENERIC", "timeCreated": "2026-01-01T00:00:00Z",
            "choices": [{"index": 0, "message": {"role": "ASSISTANT", "content": parts}, "finishReason": finish}],
            "usage": usage
        }}),
    )
}

fn oci_text(response: &chat::Response) -> Option<&str> {
    response.choices[0]
        .message
        .content
        .value()
        .map(String::as_str)
}

#[tokio::test]
async fn oci_signs_and_posts_a_generic_chat_and_settles_on_its_counts() {
    let server = RecordingServer::start().await.unwrap();
    server.queue(generic_answer(
        json!([{"type": "TEXT", "text": "fi"}, {"type": "TEXT", "text": "ne"}]),
        json!("MAX_TOKENS"),
        json!({"promptTokens": 7, "completionTokens": 3, "totalTokens": 10}),
    ));
    let (signer, credentials) = oci_signer();
    let (response, usage) = oci_chat(
        &server.base_url(),
        false,
        "meta.llama-3",
        &[("compartment_id", OCI_COMPARTMENT)],
        credentials,
        chat_request(json!({
            "max_tokens": 20, "temperature": 0.5, "top_p": 0.9, "stop": ["x"],
            "messages": [
                {"role": "system", "content": "be brief"},
                {"role": "user", "content": [{"type": "text", "text": "h"}, {"type": "text", "text": "i"}]},
                {"role": "assistant", "content": "ok"}
            ]
        })),
    )
    .await
    .unwrap();
    assert_eq!(oci_text(&response), Some("fine"));
    assert_eq!(
        response.choices[0]
            .finish_reason
            .value()
            .map(String::as_str),
        Some("length")
    );
    assert_eq!(
        (usage.input_uncached, usage.output_text, usage.usage_source),
        (7, 3, UsageSource::Upstream)
    );
    let sent = &server.requests()[0];
    assert_eq!(
        (sent.method.as_str(), sent.path.as_str()),
        ("POST", "/20231130/actions/chat")
    );
    assert_eq!(sent.header("authorization"), Some("OCI-TEST"));
    let expected = json!({
        "compartmentId": OCI_COMPARTMENT,
        "servingMode": {"servingType": "ON_DEMAND", "modelId": "meta.llama-3"},
        "chatRequest": {
            "apiFormat": "GENERIC", "maxTokens": 20, "temperature": 0.5, "topP": 0.9, "stop": ["x"],
            "messages": [
                {"role": "SYSTEM", "content": [{"type": "TEXT", "text": "be brief"}]},
                {"role": "USER", "content": [{"type": "TEXT", "text": "hi"}]},
                {"role": "ASSISTANT", "content": [{"type": "TEXT", "text": "ok"}]}
            ]
        }
    });
    assert_eq!(sent.json(), expected);
    let signed = signer.0.lock().unwrap();
    assert_eq!(signed.len(), 1);
    assert_eq!(
        (
            signed[0].0.as_str(),
            signed[0].1.as_str(),
            signed[0].2.as_str()
        ),
        ("POST", "/20231130/actions/chat", "application/json")
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&signed[0].3).unwrap(),
        expected
    );
}

#[tokio::test]
async fn oci_sends_a_cohere_model_in_the_cohere_shape() {
    let server = RecordingServer::start().await.unwrap();
    server.queue(Reply::json(
        200,
        &json!({"modelId": "m", "modelVersion": "1", "chatResponse": {
            "apiFormat": "COHERE", "text": "answer", "finishReason": "COMPLETE",
            "usage": {"promptTokens": 4, "completionTokens": 2, "totalTokens": 6}
        }}),
    ));
    let (response, usage) = oci_chat_to(
        &server,
        "cohere.command-r",
        &[],
        chat_request(json!({
            "stop": ["s"],
            "messages": [
                {"role": "system", "content": "a"},
                {"role": "user", "content": "first"},
                {"role": "assistant", "content": "mid"},
                {"role": "system", "content": "b"},
                {"role": "user", "content": "last"}
            ]
        })),
    )
    .await
    .unwrap();
    assert_eq!(oci_text(&response), Some("answer"));
    assert_eq!(
        response.choices[0]
            .finish_reason
            .value()
            .map(String::as_str),
        Some("stop")
    );
    assert_eq!(
        (usage.input_uncached, usage.output_text, usage.usage_source),
        (4, 2, UsageSource::Upstream)
    );
    assert_eq!(
        server.requests()[0].json()["chatRequest"],
        json!({
            "apiFormat": "COHERE", "maxTokens": 4096, "stopSequences": ["s"],
            "message": "last", "preambleOverride": "a\nb",
            "chatHistory": [
                {"role": "USER", "message": "first"},
                {"role": "CHATBOT", "message": "mid"}
            ]
        })
    );
}

#[tokio::test]
async fn oci_names_the_cap_by_model_and_honours_a_dedicated_endpoint() {
    for (model, key) in [
        ("openai.gpt-5", "maxCompletionTokens"),
        ("openai.gpt-oss-120b", "maxTokens"),
        ("xai.grok-4", "maxTokens"),
    ] {
        let server = RecordingServer::start().await.unwrap();
        server.queue(generic_answer(
            json!([{"type": "TEXT", "text": "x"}]),
            json!("COMPLETE"),
            json!({"promptTokens": 1, "completionTokens": 1, "totalTokens": 2}),
        ));
        oci_chat_to(&server, model, &[], chat_request(json!({"max_tokens": 5})))
            .await
            .unwrap();
        let chat_request = &server.requests()[0].json()["chatRequest"];
        assert_eq!(chat_request[key], 5, "{model}");
        let other = if key == "maxTokens" {
            "maxCompletionTokens"
        } else {
            "maxTokens"
        };
        assert!(chat_request.get(other).is_none(), "{model}");
    }
    for (pairs, expected) in [
        (
            vec![("serving_mode", "DEDICATED")],
            json!({"servingType": "DEDICATED", "endpointId": "m1"}),
        ),
        (
            vec![("serving_mode", "DEDICATED"), ("endpoint_id", "ocid1.ep")],
            json!({"servingType": "DEDICATED", "endpointId": "ocid1.ep"}),
        ),
    ] {
        let server = RecordingServer::start().await.unwrap();
        server.queue(generic_answer(
            json!([{"type": "TEXT", "text": "x"}]),
            json!(null),
            json!({"promptTokens": 1, "completionTokens": 1, "totalTokens": 2}),
        ));
        oci_chat_to(&server, "m1", &pairs, chat_request(json!({})))
            .await
            .unwrap();
        let sent = server.requests()[0].json();
        assert_eq!(sent["servingMode"], expected);
        assert_eq!(sent["chatRequest"]["maxTokens"], 4096);
    }
}

#[tokio::test]
async fn oci_fails_closed_on_answers_it_cannot_read() {
    let usage = json!({"promptTokens": 1, "completionTokens": 1, "totalTokens": 2});
    let text = json!([{"type": "TEXT", "text": "x"}]);
    let two_choices = json!({"modelId": "m", "chatResponse": {"choices": [
        {"index": 0, "message": {"content": [{"type": "TEXT", "text": "a"}]}},
        {"index": 1, "message": {"content": [{"type": "TEXT", "text": "b"}]}}
    ], "usage": usage}});
    let with_tool_calls = json!({"modelId": "m", "chatResponse": {"choices": [
        {"index": 0, "message": {"content": [{"type": "TEXT", "text": "a"}],
            "toolCalls": [{"id": "1", "type": "FUNCTION", "name": "f", "arguments": "{}"}]},
         "finishReason": "COMPLETE"}
    ], "usage": usage}});
    let no_message =
        json!({"modelId": "m", "chatResponse": {"choices": [{"index": 0}], "usage": usage}});
    let cohere_tools = json!({"modelId": "m", "chatResponse": {"text": "t", "toolCalls": [{"name": "f", "parameters": {}}]}});
    let cohere_without_text = json!({"modelId": "m", "chatResponse": {"finishReason": "COMPLETE"}});
    let errored = json!({"error": "boom", "chatResponse": {"text": "t"}});
    for (model, reply) in [
        (
            "m",
            generic_answer(
                json!([{"type": "IMAGE", "imageUrl": {"url": "u"}}]),
                json!("COMPLETE"),
                usage.clone(),
            ),
        ),
        (
            "m",
            generic_answer(json!([{"type": "TEXT"}]), json!("COMPLETE"), usage.clone()),
        ),
        (
            "m",
            generic_answer(json!(null), json!("COMPLETE"), usage.clone()),
        ),
        (
            "m",
            generic_answer(text.clone(), json!("TOOL_CALLS"), usage.clone()),
        ),
        (
            "m",
            generic_answer(text.clone(), json!("ERROR"), usage.clone()),
        ),
        ("m", Reply::json(200, &two_choices)),
        ("m", Reply::json(200, &with_tool_calls)),
        ("m", Reply::json(200, &no_message)),
        ("m", Reply::json(200, &json!({"modelId": "m"}))),
        ("m", Reply::json(200, &json!([]))),
        ("cohere.x", Reply::json(200, &cohere_tools)),
        ("cohere.x", Reply::json(200, &cohere_without_text)),
        ("cohere.x", Reply::json(200, &errored)),
    ] {
        let server = RecordingServer::start().await.unwrap();
        server.queue(reply);
        let error = oci_chat_to(&server, model, &[], chat_request(json!({})))
            .await
            .unwrap_err();
        assert_eq!(
            (error.class, error.sent),
            (UpstreamErrorClass::Server, true),
            "{model}"
        );
    }
    let server = RecordingServer::start().await.unwrap();
    server.queue(Reply::json(429, &json!({"code": "TooManyRequests"})));
    let error = oci_chat_to(&server, "m", &[], chat_request(json!({})))
        .await
        .unwrap_err();
    assert_eq!(
        (error.class, error.sent),
        (UpstreamErrorClass::RateLimited, true)
    );
}

#[tokio::test]
async fn oci_refuses_before_sending_what_it_cannot_express_or_is_not_configured_for() {
    for (case, model, request) in [
        (
            "tools",
            "m",
            chat_request(json!({"tools": [{"type": "function", "function": {"name": "f"}}]})),
        ),
        ("n", "m", chat_request(json!({"n": 2}))),
        ("seed", "m", chat_request(json!({"seed": 1}))),
        ("stream", "m", chat_request(json!({"stream": true}))),
        ("zero cap", "m", chat_request(json!({"max_tokens": 0}))),
        (
            "tool role",
            "m",
            chat_request(
                json!({"messages": [{"role": "tool", "tool_call_id": "c", "content": "t"}]}),
            ),
        ),
        (
            "image",
            "m",
            chat_request(json!({"messages": [{"role": "user", "content": [
                {"type": "image_url", "image_url": {"url": "https://example.test/a.png"}}
            ]}]})),
        ),
        (
            "cohere without a user message",
            "cohere.x",
            chat_request(json!({"messages": [{"role": "system", "content": "s"}]})),
        ),
    ] {
        let server = RecordingServer::start().await.unwrap();
        refused(&oci_chat_to(&server, model, &[], request).await.unwrap_err());
        assert!(server.requests().is_empty(), "{case}");
    }
    for pairs in [
        vec![],
        vec![("compartment_id", "")],
        vec![
            ("compartment_id", OCI_COMPARTMENT),
            ("serving_mode", "OTHER"),
        ],
        vec![
            ("compartment_id", OCI_COMPARTMENT),
            ("serving_mode", "DEDICATED"),
            ("endpoint_id", ""),
        ],
    ] {
        let server = RecordingServer::start().await.unwrap();
        let (_, credentials) = oci_signer();
        let error = oci_chat(
            &server.base_url(),
            false,
            "m",
            &pairs,
            credentials,
            chat_request(json!({})),
        )
        .await
        .unwrap_err();
        assert_eq!(
            (error.class, error.sent),
            (UpstreamErrorClass::Server, false),
            "{pairs:?}"
        );
        assert!(server.requests().is_empty());
    }
    assert!(oci::adapter(deps()).ports().completions.is_none());
}

#[tokio::test]
async fn oci_only_sends_under_an_oci_identity() {
    let server = RecordingServer::start().await.unwrap();
    let (_, aws) = signer();
    for credentials in [
        ResolvedCredentials::None,
        ResolvedCredentials::Header {
            name: http::HeaderName::from_static("authorization"),
            value: SecretValue::new("Bearer x"),
        },
        aws,
    ] {
        let error = oci_chat(
            &server.base_url(),
            false,
            "m",
            &[("compartment_id", OCI_COMPARTMENT)],
            credentials,
            chat_request(json!({})),
        )
        .await
        .unwrap_err();
        assert_eq!((error.class, error.sent), (UpstreamErrorClass::Auth, false));
    }
    assert!(server.requests().is_empty());
    assert!(
        oci::adapter(deps())
            .credentials_for(&SecretValue::new(KEY))
            .is_none()
    );
}

#[tokio::test]
async fn an_organizations_oci_endpoint_must_be_an_official_inference_host_in_its_region() {
    let official = "inference.generativeai.us-ashburn-1.oci.oraclecloud.com";
    for (base, region) in [
        (format!("http://{official}"), None),
        (format!("https://{official}:8443"), None),
        (format!("https://user@{official}"), None),
        (format!("https://{official}"), Some("us-phoenix-1")),
        (format!("https://{official}.evil.test"), None),
        (format!("https://evil.test/{official}"), None),
        (
            "https://inference.generativeai.oci.oraclecloud.com".to_owned(),
            None,
        ),
        (
            "https://inference.generativeai.a.b.oci.oraclecloud.com".to_owned(),
            None,
        ),
        (
            "https://inference.generativeai.9-bad.oci.oraclecloud.com".to_owned(),
            None,
        ),
        (
            "https://generativeai.us-ashburn-1.oci.oraclecloud.com".to_owned(),
            None,
        ),
        (
            "https://inference.generativeai.us-ashburn-1.oci.oraclecloud.org".to_owned(),
            None,
        ),
        (
            "https://inference.generativeai.us-ashburn-1.oraclecloud.com".to_owned(),
            None,
        ),
        ("https://127.0.0.1".to_owned(), Some("us-ashburn-1")),
    ] {
        let (signer, credentials) = oci_signer();
        let mut pairs = vec![("compartment_id", OCI_COMPARTMENT)];
        pairs.extend(region.map(|r| ("region", r)));
        let error = oci_chat(
            &base,
            true,
            "m",
            &pairs,
            credentials,
            chat_request(json!({})),
        )
        .await
        .unwrap_err();
        assert_eq!(
            (error.class, error.sent),
            (UpstreamErrorClass::Server, false),
            "{base}"
        );
        assert!(signer.0.lock().unwrap().is_empty(), "{base}");
    }
}

async fn watsonx_chat(
    adapter: &PromptAdapter,
    server: &RecordingServer,
    model: &str,
    deployment: DeploymentParams,
    request: chat::Request,
) -> Result<(chat::Response, litellm_domain::usage::Usage), UpstreamError> {
    let row = deployment_row("watsonx", &server.base_url(), model, deployment);
    let base = base_of(&row);
    let view = deployment_view(&row, &base);
    let creds = credentials(adapter);
    let span = tracing::Span::none();
    match adapter.chat(call(request, &view, &creds, &span)).await? {
        Outcome::Complete(response, usage) => Ok((response, usage)),
        Outcome::Stream(_) => panic!("a complete answer was expected"),
    }
}

fn watsonx_reply(content: Value, finish: Value, usage: Value) -> Reply {
    Reply::json(
        200,
        &json!({"id": "x", "model_id": "m", "choices": [
            {"index": 0, "message": {"role": "assistant", "content": content}, "finish_reason": finish}
        ], "usage": usage}),
    )
}

fn generation_reply(text: &str, reason: &str) -> Reply {
    Reply::json(
        200,
        &json!({"model_id": "m", "results": [{
            "generated_text": text, "generated_token_count": 3, "input_token_count": 6,
            "stop_reason": reason
        }]}),
    )
}

#[tokio::test]
async fn watsonx_posts_the_messages_under_the_project_and_settles_on_its_counts() {
    let adapter = watsonx::adapter(deps());
    let server = RecordingServer::start().await.unwrap();
    server.queue(watsonx_reply(
        json!("fine"),
        json!("length"),
        json!({"prompt_tokens": 7, "completion_tokens": 3, "total_tokens": 10}),
    ));
    let (response, usage) = watsonx_chat(
        &adapter,
        &server,
        "ibm/granite",
        params(None, &[("project_id", "p1"), ("space_id", "s1")]),
        chat_request(json!({
            "max_tokens": 20, "temperature": 0.5, "top_p": 0.9, "stop": ["x"], "seed": 7,
            "messages": [
                {"role": "system", "content": "be brief"},
                {"role": "user", "content": [{"type": "text", "text": "h"}, {"type": "text", "text": "i"}]},
                {"role": "assistant", "content": "ok"}
            ]
        })),
    )
    .await
    .unwrap();
    let choice = &response.choices[0];
    assert_eq!(
        choice.message.content.value().map(String::as_str),
        Some("fine")
    );
    assert_eq!(
        choice.finish_reason.value().map(String::as_str),
        Some("length")
    );
    assert_eq!(
        (usage.input_uncached, usage.output_text, usage.usage_source),
        (7, 3, UsageSource::Upstream)
    );
    let sent = &server.requests()[0];
    assert_eq!(
        (
            sent.method.as_str(),
            sent.path.as_str(),
            sent.query.as_deref()
        ),
        ("POST", "/ml/v1/text/chat", Some("version=2024-03-13"))
    );
    assert_eq!(
        sent.header("authorization"),
        Some(format!("Bearer {KEY}").as_str())
    );
    assert_eq!(
        sent.json(),
        json!({
            "model_id": "ibm/granite", "project_id": "p1",
            "messages": [
                {"role": "system", "content": "be brief"},
                {"role": "user", "content": "hi"},
                {"role": "assistant", "content": "ok"}
            ],
            "max_tokens": 20, "temperature": 0.5, "top_p": 0.9, "stop": ["x"], "seed": 7
        })
    );
}

#[tokio::test]
async fn watsonx_falls_back_to_the_space_and_honours_the_api_version() {
    let adapter = watsonx::adapter(deps());
    let server = RecordingServer::start().await.unwrap();
    server.queue(watsonx_reply(
        json!("x"),
        Value::Null,
        json!({"prompt_tokens": 7}),
    ));
    let (response, usage) = watsonx_chat(
        &adapter,
        &server,
        "m",
        params(None, &[("space_id", "s1"), ("api_version", "2025-01-01")]),
        chat_request(json!({})),
    )
    .await
    .unwrap();
    assert_eq!(
        response.choices[0]
            .finish_reason
            .value()
            .map(String::as_str),
        Some("stop")
    );
    assert_eq!(usage.usage_source, UsageSource::Estimated);
    let sent = &server.requests()[0];
    assert_eq!(sent.query.as_deref(), Some("version=2025-01-01"));
    let body = sent.json();
    assert_eq!(
        (&body["space_id"], body.get("project_id"), &body["model_id"]),
        (&json!("s1"), None, &json!("m"))
    );
}

#[tokio::test]
async fn watsonx_sends_a_deployment_model_to_its_own_endpoint_without_scope_fields() {
    let adapter = watsonx::adapter(deps());
    let server = RecordingServer::start().await.unwrap();
    server.queue(watsonx_reply(json!("x"), json!("stop"), Value::Null));
    watsonx_chat(
        &adapter,
        &server,
        "deployment/dep-1",
        params(None, &[]),
        chat_request(json!({})),
    )
    .await
    .unwrap();
    let sent = &server.requests()[0];
    assert_eq!(sent.path, "/ml/v1/deployments/dep-1/text/chat");
    let body = sent.json();
    assert_eq!(
        (
            body.get("model_id"),
            body.get("project_id"),
            body.get("space_id")
        ),
        (None, None, None)
    );

    let server = RecordingServer::start().await.unwrap();
    server.queue(watsonx_reply(json!("x"), json!("stop"), Value::Null));
    watsonx_chat(
        &adapter,
        &server,
        "deployment/a/b",
        params(None, &[]),
        chat_request(json!({})),
    )
    .await
    .unwrap();
    assert_eq!(
        server.requests()[0].path,
        "/ml/v1/deployments/a%2Fb/text/chat"
    );

    let server = RecordingServer::start().await.unwrap();
    for model in ["deployment/", "deployment/.."] {
        refused(
            &watsonx_chat(
                &adapter,
                &server,
                model,
                params(None, &[]),
                chat_request(json!({})),
            )
            .await
            .unwrap_err(),
        );
    }
    assert!(server.requests().is_empty());
}

#[tokio::test]
async fn watsonx_refuses_before_sending_what_it_cannot_express_or_is_not_configured_for() {
    let adapter = watsonx::adapter(deps());
    for (case, request) in [
        chat_request(json!({"tools": [{"type": "function", "function": {"name": "f"}}]})),
        chat_request(json!({"response_format": {"type": "json_object"}})),
        chat_request(json!({"n": 2})),
        chat_request(json!({"frequency_penalty": 0.5})),
        chat_request(json!({"stream": true})),
        chat_request(json!({"messages": [{"role": "developer", "content": "d"}]})),
        chat_request(json!({"messages": [{"role": "tool", "tool_call_id": "c", "content": "t"}]})),
        chat_request(json!({"messages": [{"role": "user", "content": [
            {"type": "image_url", "image_url": {"url": "https://example.test/a.png"}}
        ]}]})),
    ]
    .into_iter()
    .enumerate()
    {
        let server = RecordingServer::start().await.unwrap();
        refused(
            &watsonx_chat(
                &adapter,
                &server,
                "m",
                params(None, &[("project_id", "p")]),
                request,
            )
            .await
            .unwrap_err(),
        );
        assert!(server.requests().is_empty(), "case {case}");
    }
    for pairs in [
        vec![],
        vec![("project_id", "")],
        vec![("space_id", "")],
        vec![("project_id", "p"), ("api_version", "")],
    ] {
        let server = RecordingServer::start().await.unwrap();
        let error = watsonx_chat(
            &adapter,
            &server,
            "m",
            params(None, &pairs),
            chat_request(json!({})),
        )
        .await
        .unwrap_err();
        assert_eq!(
            (error.class, error.sent),
            (UpstreamErrorClass::Server, false),
            "{pairs:?}"
        );
        assert!(server.requests().is_empty());
    }
    assert!(adapter.ports().completions.is_none());
}

#[tokio::test]
async fn watsonx_reads_an_answer_it_cannot_express_as_a_failure() {
    let adapter = watsonx::adapter(deps());
    let call_one =
        json!([{"id": "c", "type": "function", "function": {"name": "f", "arguments": "{}"}}]);
    for (reply, class) in [
        (
            Reply::json(
                200,
                &json!({"choices": [
                    {"message": {"content": "text", "tool_calls": call_one}, "finish_reason": "stop"}
                ]}),
            ),
            UpstreamErrorClass::Server,
        ),
        (
            Reply::json(
                200,
                &json!({"choices": [{"message": {"content": "a"}}, {"message": {"content": "b"}}]}),
            ),
            UpstreamErrorClass::Server,
        ),
        (
            watsonx_reply(Value::Null, json!("stop"), Value::Null),
            UpstreamErrorClass::Server,
        ),
        (
            watsonx_reply(json!("x"), json!("tool_calls"), Value::Null),
            UpstreamErrorClass::Server,
        ),
        (
            Reply::json(200, &json!({"model_id": "m"})),
            UpstreamErrorClass::Server,
        ),
        (
            Reply::json(401, &json!({"errors": [{"message": "bad token"}]})),
            UpstreamErrorClass::Auth,
        ),
    ] {
        let server = RecordingServer::start().await.unwrap();
        server.queue(reply);
        let error = watsonx_chat(
            &adapter,
            &server,
            "m",
            params(None, &[("project_id", "p")]),
            chat_request(json!({})),
        )
        .await
        .unwrap_err();
        assert_eq!((error.class, error.sent), (class, true));
        assert!(!format!("{error:?}").contains("bad token"));
    }
}

#[tokio::test]
async fn watsonx_text_posts_the_rendered_prompt_with_its_parameter_names() {
    let adapter = watsonx::text_adapter(deps());
    let server = RecordingServer::start().await.unwrap();
    server.queue(generation_reply("hello", "max_tokens"));
    let (response, usage) = watsonx_chat(
        &adapter,
        &server,
        "ibm/granite",
        params(Some(template()), &[("project_id", "p1")]),
        chat_request(
            json!({"max_tokens": 12, "temperature": 0.3, "top_p": 0.8, "stop": ["x"], "seed": 5}),
        ),
    )
    .await
    .unwrap();
    let choice = &response.choices[0];
    assert_eq!(
        choice.message.content.value().map(String::as_str),
        Some("hello")
    );
    assert_eq!(
        choice.finish_reason.value().map(String::as_str),
        Some("length")
    );
    assert_eq!(
        (usage.input_uncached, usage.output_text, usage.usage_source),
        (6, 3, UsageSource::Upstream)
    );
    let sent = &server.requests()[0];
    assert_eq!(
        (
            sent.method.as_str(),
            sent.path.as_str(),
            sent.query.as_deref()
        ),
        ("POST", "/ml/v1/text/generation", Some("version=2024-03-13"))
    );
    assert_eq!(
        sent.header("authorization"),
        Some(format!("Bearer {KEY}").as_str())
    );
    assert_eq!(
        sent.json(),
        json!({
            "model_id": "ibm/granite", "project_id": "p1", "input": "<b>I:[U]hi[/U]F:",
            "parameters": {
                "max_new_tokens": 12, "temperature": 0.3, "top_p": 0.8,
                "stop_sequences": ["x"], "random_seed": 5
            }
        })
    );
}

#[tokio::test]
async fn watsonx_text_serves_text_completion_and_a_deployment_model() {
    let adapter = watsonx::text_adapter(deps());
    let server = RecordingServer::start().await.unwrap();
    server.queue(generation_reply("done", "eos_token"));
    let row = deployment_row(
        "watsonx_text",
        &server.base_url(),
        "deployment/dep-2",
        params(None, &[]),
    );
    let base = base_of(&row);
    let view = deployment_view(&row, &base);
    let creds = credentials(&adapter);
    let span = tracing::Span::none();
    let request: completions::Request =
        serde_json::from_value(json!({"model": "client", "prompt": "raw prompt"})).unwrap();
    let Outcome::Complete(response, usage) = adapter
        .complete(call(request, &view, &creds, &span))
        .await
        .unwrap()
    else {
        panic!("a complete answer was expected");
    };
    assert_eq!(response.choices[0].text, "done");
    assert_eq!(usage.usage_source, UsageSource::Upstream);
    let sent = &server.requests()[0];
    assert_eq!(sent.path, "/ml/v1/deployments/dep-2/text/generation");
    assert_eq!(
        sent.json(),
        json!({"input": "raw prompt", "parameters": {}})
    );
}

#[tokio::test]
async fn watsonx_text_maps_stop_reasons_and_fails_closed_on_the_rest() {
    let adapter = watsonx::text_adapter(deps());
    for (reason, expected) in [
        ("eos_token", "stop"),
        ("stop_sequence", "stop"),
        ("max_tokens", "length"),
        ("token_limit", "length"),
    ] {
        let server = RecordingServer::start().await.unwrap();
        server.queue(generation_reply("t", reason));
        let (response, _) = watsonx_chat(
            &adapter,
            &server,
            "m",
            params(Some(template()), &[("project_id", "p")]),
            chat_request(json!({})),
        )
        .await
        .unwrap();
        assert_eq!(
            response.choices[0]
                .finish_reason
                .value()
                .map(String::as_str),
            Some(expected),
            "{reason}"
        );
    }
    for reply in [
        generation_reply("t", "not_finished"),
        generation_reply("t", "error"),
        Reply::json(200, &json!({"results": []})),
        Reply::json(
            200,
            &json!({"results": [
                {"generated_text": "a", "stop_reason": "eos_token"},
                {"generated_text": "b", "stop_reason": "eos_token"}
            ]}),
        ),
        Reply::json(200, &json!({"model_id": "m"})),
    ] {
        let server = RecordingServer::start().await.unwrap();
        server.queue(reply);
        let error = watsonx_chat(
            &adapter,
            &server,
            "m",
            params(Some(template()), &[("project_id", "p")]),
            chat_request(json!({})),
        )
        .await
        .unwrap_err();
        assert_eq!(
            (error.class, error.sent),
            (UpstreamErrorClass::Server, true)
        );
    }
    let server = RecordingServer::start().await.unwrap();
    server.queue(Reply::json(
        200,
        &json!({"results": [{"generated_text": "a", "stop_reason": "eos_token"}]}),
    ));
    let (_, usage) = watsonx_chat(
        &adapter,
        &server,
        "m",
        params(Some(template()), &[("project_id", "p")]),
        chat_request(json!({})),
    )
    .await
    .unwrap();
    assert_eq!(usage.usage_source, UsageSource::Estimated);
    let server = RecordingServer::start().await.unwrap();
    refused(
        &watsonx_chat(
            &adapter,
            &server,
            "m",
            params(Some(template()), &[("project_id", "p")]),
            chat_request(json!({"n": 2})),
        )
        .await
        .unwrap_err(),
    );
    assert!(server.requests().is_empty());
}

async fn gigachat_chat(
    server: &RecordingServer,
    org_owned: bool,
    pairs: &[(&str, &str)],
    request: chat::Request,
) -> Result<(chat::Response, litellm_domain::usage::Usage), UpstreamError> {
    let adapter = gigachat::adapter(deps());
    let mut row = deployment_row(
        "gigachat",
        &format!("{}/api/v1", server.base_url()),
        "GigaChat-2",
        with_provider_params(pairs),
    );
    if org_owned {
        row.owner_org = Some(litellm_domain::ids::OrgId::new(ulid::Ulid::new()));
    }
    let base = base_of(&row);
    let view = deployment_view(&row, &base);
    let creds = credentials(&adapter);
    let span = tracing::Span::none();
    match adapter.chat(call(request, &view, &creds, &span)).await? {
        Outcome::Complete(response, usage) => Ok((response, usage)),
        Outcome::Stream(_) => panic!("a complete answer was expected"),
    }
}

fn gigachat_reply(content: Value, finish: Value, usage: Value) -> Reply {
    Reply::json(
        200,
        &json!({"id": "x", "choices": [
            {"index": 0, "message": {"role": "assistant", "content": content}, "finish_reason": finish}
        ], "usage": usage}),
    )
}

#[tokio::test]
async fn gigachat_posts_the_messages_with_the_services_roles_and_counts_cached_prompt_tokens() {
    let server = RecordingServer::start().await.unwrap();
    server.queue(gigachat_reply(
        json!("fine"),
        json!("length"),
        json!({"prompt_tokens": 7, "completion_tokens": 3, "total_tokens": 12, "precached_prompt_tokens": 2}),
    ));
    let (response, usage) = gigachat_chat(
        &server,
        false,
        &[],
        chat_request(json!({
            "max_tokens": 20, "temperature": 0.5, "top_p": 0.9,
            "messages": [
                {"role": "developer", "content": "be brief"},
                {"role": "system", "content": "second system"},
                {"role": "user", "content": [{"type": "text", "text": "h"}, {"type": "text", "text": "i"}]},
                {"role": "assistant", "content": "ok"}
            ]
        })),
    )
    .await
    .unwrap();
    let choice = &response.choices[0];
    assert_eq!(
        choice.message.content.value().map(String::as_str),
        Some("fine")
    );
    assert_eq!(
        choice.finish_reason.value().map(String::as_str),
        Some("length")
    );
    assert_eq!(
        (usage.input_uncached, usage.output_text, usage.usage_source),
        (9, 3, UsageSource::Upstream)
    );
    let sent = &server.requests()[0];
    assert_eq!(
        (sent.method.as_str(), sent.path.as_str()),
        ("POST", "/api/v1/chat/completions")
    );
    assert_eq!(
        sent.header("authorization"),
        Some(format!("Bearer {KEY}").as_str())
    );
    assert_eq!(
        sent.json(),
        json!({
            "model": "GigaChat-2",
            "messages": [
                {"role": "system", "content": "be brief"},
                {"role": "user", "content": "second system"},
                {"role": "user", "content": "hi"},
                {"role": "assistant", "content": "ok"}
            ],
            "max_tokens": 20, "temperature": 0.5, "top_p": 0.9
        })
    );

    let server = RecordingServer::start().await.unwrap();
    server.queue(gigachat_reply(json!("x"), Value::Null, Value::Null));
    let (response, usage) = gigachat_chat(
        &server,
        false,
        &[],
        chat_request(json!({"messages": [
            {"role": "system", "content": "first"}, {"role": "user", "content": "u"}
        ]})),
    )
    .await
    .unwrap();
    assert_eq!(
        response.choices[0]
            .finish_reason
            .value()
            .map(String::as_str),
        Some("stop")
    );
    assert_eq!(usage.usage_source, UsageSource::Estimated);
    assert_eq!(server.requests()[0].json()["messages"][0]["role"], "system");
}

#[tokio::test]
async fn gigachat_sends_a_zero_temperature_as_a_zero_top_p() {
    let server = RecordingServer::start().await.unwrap();
    server.queue(gigachat_reply(json!("x"), json!("stop"), Value::Null));
    gigachat_chat(&server, false, &[], chat_request(json!({"temperature": 0})))
        .await
        .unwrap();
    let body = server.requests()[0].json();
    assert_eq!((&body["top_p"], body.get("temperature")), (&json!(0), None));

    let server = RecordingServer::start().await.unwrap();
    server.queue(gigachat_reply(json!("x"), json!("stop"), Value::Null));
    gigachat_chat(
        &server,
        false,
        &[],
        chat_request(json!({"temperature": 0, "top_p": 0})),
    )
    .await
    .unwrap();
    assert_eq!(server.requests()[0].json()["top_p"], json!(0));

    let server = RecordingServer::start().await.unwrap();
    refused(
        &gigachat_chat(
            &server,
            false,
            &[],
            chat_request(json!({"temperature": 0, "top_p": 0.5})),
        )
        .await
        .unwrap_err(),
    );
    assert!(server.requests().is_empty());
}

#[tokio::test]
async fn gigachat_refuses_before_sending_what_it_cannot_express() {
    for (case, request) in [
        chat_request(json!({"tools": [{"type": "function", "function": {"name": "f"}}]})),
        chat_request(json!({"stop": ["x"]})),
        chat_request(json!({"response_format": {"type": "json_object"}})),
        chat_request(json!({"n": 2})),
        chat_request(json!({"stream": true})),
        chat_request(json!({"messages": [{"role": "tool", "tool_call_id": "c", "content": "t"}]})),
        chat_request(json!({"messages": [{"role": "user", "content": [
            {"type": "image_url", "image_url": {"url": "https://example.test/a.png"}}
        ]}]})),
    ]
    .into_iter()
    .enumerate()
    {
        let server = RecordingServer::start().await.unwrap();
        refused(
            &gigachat_chat(&server, false, &[], request)
                .await
                .unwrap_err(),
        );
        assert!(server.requests().is_empty(), "case {case}");
    }
    assert!(gigachat::adapter(deps()).ports().completions.is_none());
}

#[tokio::test]
async fn gigachat_reads_an_answer_it_cannot_express_as_a_failure() {
    for (reply, class) in [
        (
            Reply::json(
                200,
                &json!({"choices": [{"message": {"content": "t", "function_call": {"name": "f"}}, "finish_reason": "function_call"}]}),
            ),
            UpstreamErrorClass::Server,
        ),
        (
            Reply::json(
                200,
                &json!({"choices": [{"message": {"content": "a"}}, {"message": {"content": "b"}}]}),
            ),
            UpstreamErrorClass::Server,
        ),
        (
            gigachat_reply(Value::Null, json!("stop"), Value::Null),
            UpstreamErrorClass::Server,
        ),
        (
            gigachat_reply(json!("x"), json!("blacklist"), Value::Null),
            UpstreamErrorClass::Server,
        ),
        (
            Reply::json(200, &json!({"id": "x"})),
            UpstreamErrorClass::Server,
        ),
        (
            Reply::json(401, &json!({"message": "bad token"})),
            UpstreamErrorClass::Auth,
        ),
    ] {
        let server = RecordingServer::start().await.unwrap();
        server.queue(reply);
        let error = gigachat_chat(&server, false, &[], chat_request(json!({})))
            .await
            .unwrap_err();
        assert_eq!((error.class, error.sent), (class, true));
        assert!(!format!("{error:?}").contains("bad token"));
    }
}

#[tokio::test]
async fn gigachat_trust_roots_are_a_global_deployments_valid_pem_and_never_an_organizations() {
    let dir = dist_dir("gigachat_trust_roots").unwrap();
    let (cert, _) = generate_identity(&dir, "gigachat-root").unwrap();
    let pem = String::from_utf8(cert).unwrap();

    let server = RecordingServer::start().await.unwrap();
    server.queue(gigachat_reply(json!("x"), json!("stop"), Value::Null));
    gigachat_chat(
        &server,
        false,
        &[("ca_pem", pem.as_str())],
        chat_request(json!({})),
    )
    .await
    .unwrap();
    assert_eq!(server.requests().len(), 1);

    for (case, org_owned, ca_pem) in [
        ("organization with a valid root", true, pem.as_str()),
        ("organization with garbage", true, "not a pem"),
        ("global with garbage", false, "not a pem"),
        ("global with an empty value", false, ""),
    ] {
        let server = RecordingServer::start().await.unwrap();
        let error = gigachat_chat(
            &server,
            org_owned,
            &[("ca_pem", ca_pem)],
            chat_request(json!({})),
        )
        .await
        .unwrap_err();
        assert_eq!(
            (error.class, error.sent),
            (UpstreamErrorClass::Server, false),
            "{case}"
        );
        assert!(server.requests().is_empty(), "{case}");
    }
}

fn watsonx_rerank_request(body: Value) -> rerank::Request {
    let mut full = json!({"model": "client", "query": "q", "documents": ["a", {"text": "b"}]});
    if let (Some(target), Value::Object(body)) = (full.as_object_mut(), body) {
        target.extend(body);
    }
    serde_json::from_value(full).unwrap()
}

async fn watsonx_rerank(
    server: &RecordingServer,
    model: &str,
    pairs: &[(&str, &str)],
    request: rerank::Request,
) -> Result<(rerank::Response, litellm_domain::usage::Usage), UpstreamError> {
    let services = watsonx::services(deps());
    let row = deployment_row("watsonx", &server.base_url(), model, params(None, pairs));
    let base = base_of(&row);
    let view = deployment_view(&row, &base);
    let creds = services.credentials_for(&SecretValue::new(KEY)).unwrap();
    let span = tracing::Span::none();
    services.rerank(call(request, &view, &creds, &span)).await
}

/// [协调方按推荐裁定 2026-12-07：ruling 189] The reference's `/ml/v1/text/rerank` body: `{text}`
/// inputs, `top_n` and `return_documents` under `return_options`, `max_tokens_per_doc` as
/// `truncate_input_tokens`; billed by `input_token_count`.
#[tokio::test]
async fn watsonx_rerank_posts_text_inputs_under_the_scope_and_bills_the_input_token_count() {
    let server = RecordingServer::start().await.unwrap();
    server.queue(Reply::json(
        200,
        &json!({"id": "r1", "model_id": "m", "results": [
            {"index": 1, "score": 0.9, "input": "b"}
        ], "input_token_count": 12}),
    ));
    let (response, usage) = watsonx_rerank(
        &server,
        "cross-encoder/ms-marco-minilm-l-12-v2",
        &[("project_id", "p1")],
        watsonx_rerank_request(
            json!({"top_n": 1, "return_documents": true, "max_tokens_per_doc": 64}),
        ),
    )
    .await
    .unwrap();
    let sent = &server.requests()[0];
    assert_eq!(
        (
            sent.method.as_str(),
            sent.path.as_str(),
            sent.query.as_deref()
        ),
        ("POST", "/ml/v1/text/rerank", Some("version=2024-03-13"))
    );
    assert_eq!(
        sent.header("authorization"),
        Some(format!("Bearer {KEY}").as_str())
    );
    assert_eq!(
        sent.json(),
        json!({
            "model_id": "cross-encoder/ms-marco-minilm-l-12-v2", "project_id": "p1",
            "query": "q", "inputs": [{"text": "a"}, {"text": "b"}],
            "parameters": {"return_options": {"top_n": 1, "inputs": true}, "truncate_input_tokens": 64}
        })
    );
    assert_eq!(response.id.as_deref(), Some("r1"));
    assert_eq!(
        (
            response.results[0].index,
            response.results[0].relevance_score
        ),
        (1, 0.9)
    );
    assert_eq!(response.results[0].document, Some(json!({"text": "b"})));
    assert_eq!(
        response
            .meta
            .and_then(|meta| meta.billed_units)
            .and_then(|units| units.input_tokens),
        Some(12)
    );
    assert_eq!(
        (usage.input_uncached, usage.requests, usage.usage_source),
        (12, 1, UsageSource::Upstream)
    );
    let ports = watsonx::ports(deps());
    assert!(ports.families.rerank.is_some() && ports.families.audio.is_some());
    assert!(ports.chat.is_some() && ports.embeddings.is_some());
}

#[tokio::test]
async fn watsonx_rerank_refuses_what_the_reference_cannot_send_before_sending() {
    for (model, body) in [
        ("m", json!({"rank_fields": ["title"]})),
        ("m", json!({"max_chunks_per_doc": 2})),
        ("m", json!({"truncate": "END"})),
        ("m", json!({"documents": [{"text": "a", "title": "t"}]})),
        ("m", json!({"documents": [5]})),
        ("m", json!({"documents": []})),
        ("deployment/d1", json!({})),
    ] {
        let server = RecordingServer::start().await.unwrap();
        let error = watsonx_rerank(
            &server,
            model,
            &[("project_id", "p1")],
            watsonx_rerank_request(body.clone()),
        )
        .await
        .unwrap_err();
        assert_eq!(
            (error.class, error.sent),
            (UpstreamErrorClass::BadRequest, false),
            "{model} {body}"
        );
        assert!(server.requests().is_empty(), "{model} {body}");
    }
}

#[tokio::test]
async fn watsonx_rerank_fails_closed_on_an_answer_it_cannot_map() {
    for answer in [
        json!({"results": [{"index": 2, "score": 0.5}], "input_token_count": 3}),
        json!({"results": [{"index": 0, "score": 0.5, "input": 7}]}),
        json!({"input_token_count": 3}),
    ] {
        let server = RecordingServer::start().await.unwrap();
        server.queue(Reply::json(200, &answer));
        let error = watsonx_rerank(
            &server,
            "m",
            &[("space_id", "s1")],
            watsonx_rerank_request(json!({})),
        )
        .await
        .unwrap_err();
        assert_eq!(
            (error.class, error.sent),
            (UpstreamErrorClass::Server, true),
            "{answer}"
        );
    }
}

/// [协调方按推荐裁定 2026-12-07：ruling 189] The reference's transcription: the OpenAI multipart
/// form at `/ml/v1/audio/transcriptions` with `model` and the scope as fields; the answer loses
/// its `model` and is billed in the seconds it reports.
#[tokio::test]
async fn watsonx_transcription_posts_the_openai_form_with_model_and_scope_and_bills_the_seconds() {
    let services = watsonx::services(deps());
    let server = RecordingServer::start().await.unwrap();
    server.queue(Reply::json(
        200,
        &json!({"text": "hello", "duration": 3.5, "model": "whisper-large-v3-turbo"}),
    ));
    let row = deployment_row(
        "watsonx",
        &server.base_url(),
        "whisper-large-v3-turbo",
        params(None, &[("space_id", "s1")]),
    );
    let base = base_of(&row);
    let view = deployment_view(&row, &base);
    let creds = services.credentials_for(&SecretValue::new(KEY)).unwrap();
    let span = tracing::Span::none();
    let upload = Upload {
        fields: serde_json::from_value::<audio::TranscriptionRequest>(json!({
            "model": "client", "language": "en", "response_format": "verbose_json",
            "temperature": 0.2, "timestamp_granularities": ["word"]
        }))
        .unwrap(),
        files: vec![UploadPart {
            field: "file".to_owned(),
            filename: Some("a.wav".to_owned()),
            content_type: Some("audio/wav".to_owned()),
            body: futures_util::StreamExt::boxed(futures_util::stream::once(std::future::ready(
                Ok(bytes::Bytes::from_static(b"RIFF")),
            ))),
        }],
    };
    let Outcome::Complete(response, usage) = services
        .transcribe(call(upload, &view, &creds, &span))
        .await
        .unwrap()
    else {
        panic!("a transcription, not a stream");
    };
    let sent = &server.requests()[0];
    assert_eq!(
        (
            sent.method.as_str(),
            sent.path.as_str(),
            sent.query.as_deref()
        ),
        (
            "POST",
            "/ml/v1/audio/transcriptions",
            Some("version=2024-03-13")
        )
    );
    assert!(
        sent.header("content-type")
            .is_some_and(|value| value.starts_with("multipart/form-data; boundary=")),
        "{:?}",
        sent.header("content-type")
    );
    let form = sent.text();
    for field in [
        "name=\"model\"\r\n\r\nwhisper-large-v3-turbo\r\n",
        "name=\"space_id\"\r\n\r\ns1\r\n",
        "name=\"language\"\r\n\r\nen\r\n",
        "name=\"response_format\"\r\n\r\nverbose_json\r\n",
        "name=\"temperature\"\r\n\r\n0.2\r\n",
        "name=\"timestamp_granularities\"\r\n\r\nword\r\n",
        "name=\"file\"; filename=\"a.wav\"\r\nContent-Type: audio/wav\r\n\r\nRIFF\r\n",
    ] {
        assert!(form.contains(field), "{field:?} not in {form:?}");
    }
    assert!(!form.contains("project_id") && !form.contains("model_id"));
    assert_eq!(response.text, "hello");
    assert!(!response.extra.contains_key("model"));
    assert_eq!(
        usage
            .service
            .get(&litellm_domain::usage::ServiceUnit::AudioInSeconds),
        Some(&litellm_domain::money::Quantity::new(rust_decimal::Decimal::new(35, 1)).unwrap())
    );
}

#[tokio::test]
async fn watsonx_transcription_refuses_streaming_foreign_fields_and_text_formats_before_sending() {
    for (model, extra) in [
        ("whisper-large-v3-turbo", json!({"stream": true})),
        ("whisper-large-v3-turbo", json!({"response_format": "srt"})),
        ("whisper-large-v3-turbo", json!({"include": ["logprobs"]})),
        (
            "whisper-large-v3-turbo",
            json!({"chunking_strategy": "auto"}),
        ),
        ("whisper-large-v3-turbo", json!({"diarize": true})),
        ("deployment/d1", json!({})),
    ] {
        let services = watsonx::services(deps());
        let server = RecordingServer::start().await.unwrap();
        let row = deployment_row(
            "watsonx",
            &server.base_url(),
            model,
            params(None, &[("project_id", "p1")]),
        );
        let base = base_of(&row);
        let view = deployment_view(&row, &base);
        let creds = services.credentials_for(&SecretValue::new(KEY)).unwrap();
        let span = tracing::Span::none();
        let mut fields = json!({"model": "client"});
        fields
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let upload = Upload {
            fields: serde_json::from_value::<audio::TranscriptionRequest>(fields).unwrap(),
            files: vec![UploadPart {
                field: "file".to_owned(),
                filename: Some("a.wav".to_owned()),
                content_type: None,
                body: futures_util::StreamExt::boxed(futures_util::stream::once(
                    std::future::ready(Ok(bytes::Bytes::from_static(b"RIFF"))),
                )),
            }],
        };
        let Err(error) = services
            .transcribe(call(upload, &view, &creds, &span))
            .await
        else {
            panic!("{model} {extra} was sent");
        };
        assert_eq!(
            (error.class, error.sent),
            (UpstreamErrorClass::BadRequest, false),
            "{model} {extra}"
        );
        assert!(server.requests().is_empty(), "{model} {extra}");
    }
}

/// Rerank is priced per input token, which the catalog does not state for any watsonx model:
/// refused at admission (ruling 118). The whisper model is priced per second and bounded by the
/// audio the pipeline measured.
#[test]
fn watsonx_services_refuse_an_unpriced_rerank_and_bound_a_transcription_by_its_seconds() {
    use litellm_ports::media::{MediaBody, Staged, StagedFile};
    // The catalog row is `watsonx/whisper-large-v3-turbo`: priced through the provider-qualified
    // lookup the gateway uses (`litellm_app::catalog::lookup`), not a bare model name.
    let services = watsonx::services(RestDeps {
        prices: Arc::new(super::wire::RealCatalog),
        ..deps()
    });
    let bound = |model: &str, body: MediaBody| {
        let row = deployment_row("watsonx", "http://127.0.0.1:1", model, params(None, &[]));
        let base = base_of(&row);
        let view = deployment_view(&row, &base);
        services
            .bound(&view, &frozen(FrozenBody::Media(body)), &price())
            .map(|bound| bound.amount.amount())
    };
    assert_eq!(
        bound(
            "cross-encoder/ms-marco-minilm-l-12-v2",
            MediaBody::Rerank(watsonx_rerank_request(json!({})))
        )
        .unwrap_err()
        .reason,
        "price_missing"
    );
    let transcription = MediaBody::Transcription(Staged {
        fields: serde_json::from_value(json!({"model": "whisper-large-v3-turbo"})).unwrap(),
        files: vec![StagedFile {
            field: "file".to_owned(),
            filename: Some("a.wav".to_owned()),
            content_type: Some("audio/wav".to_owned()),
            data: bytes::Bytes::from_static(b"x"),
            duration_seconds: Some(rust_decimal::Decimal::from(10)),
            dimensions: None,
        }],
    });
    assert_eq!(
        bound("whisper-large-v3-turbo", transcription),
        Ok(rust_decimal::Decimal::new(1, 3))
    );
}

/// Plan P5 Task 35: the SAP AI Core service key's client secret is exchanged for a token at the
/// key's own token endpoint and the token is the call's Bearer; neither the secret nor the token
/// appears in any log line, span field, error or debug output, whether the exchange and the call
/// succeed or are refused.
#[tokio::test]
async fn sap_service_key_never_reaches_logs() {
    const CLIENT_SECRET: &str = "sap-service-key-secret-7d1e9a";
    const ACCESS_TOKEN: &str = "sap-access-token-4b2c8f";
    use litellm_infra_cloud_auth::client_credentials::ClientCredentialsAuth;
    use litellm_infra_cloud_auth::token_http::TokenEgress;
    use litellm_infra_http::TargetScope;

    let (logs, _guard) = crate::support::capture_traces();
    let egress = || TokenEgress::new(super::wire::http(), TargetScope::Platform(loopback()));
    let auth_against = |server: &RecordingServer| {
        ClientCredentialsAuth::new(
            egress(),
            url::Url::parse(&format!("{}/oauth/token", server.base_url())).unwrap(),
            "sb-client-1".to_owned(),
            SecretValue::new(CLIENT_SECRET),
            None,
        )
        .unwrap()
    };
    let token_server = RecordingServer::start().await.unwrap();
    token_server.queue(Reply::json(
        200,
        &json!({"access_token": ACCESS_TOKEN, "expires_in": 3600}),
    ));
    let auth = auth_against(&token_server);
    let token = auth.token().await.unwrap();
    assert_eq!(token.expose(), ACCESS_TOKEN);
    assert!(token_server.requests()[0].text().contains(CLIENT_SECRET));

    let refusing = RecordingServer::start().await.unwrap();
    refusing.queue(Reply::json(
        401,
        &json!({"error": "invalid_client", "error_description": format!("bad secret {CLIENT_SECRET}")}),
    ));
    let refused_auth = auth_against(&refusing);
    let refused = refused_auth.token().await.unwrap_err();

    let server = RecordingServer::start().await.unwrap();
    server.queue(sap_reply(
        json!("fine"),
        json!("stop"),
        json!({"prompt_tokens": 7, "completion_tokens": 3, "total_tokens": 10}),
    ));
    server.queue(Reply::json(
        401,
        &json!({"error": {"message": format!("token {ACCESS_TOKEN} expired")}}),
    ));
    let adapter = sap::adapter(deps());
    let row = deployment_row(
        "sap",
        &format!("{}/v2/inference/deployments/d1", server.base_url()),
        "upstream-model",
        with_provider_params(&[]),
    );
    let base = base_of(&row);
    let view = deployment_view(&row, &base);
    let creds = ResolvedCredentials::Header {
        name: http::header::AUTHORIZATION,
        value: SecretValue::new(format!("Bearer {}", token.expose())),
    };
    let span = tracing::Span::none();
    adapter
        .chat(call(chat_request(json!({})), &view, &creds, &span))
        .await
        .unwrap();
    let failed = adapter
        .chat(call(chat_request(json!({})), &view, &creds, &span))
        .await
        .expect_err("the upstream refused the token");
    let sent = server.requests();
    assert_eq!(
        sent[0].header("authorization"),
        Some(format!("Bearer {ACCESS_TOKEN}").as_str())
    );

    let text = format!(
        "{} {refused} {refused:?} {failed} {failed:?} {auth:?} {refused_auth:?} {creds:?} {token:?}",
        logs.text()
    );
    for secret in [CLIENT_SECRET, ACCESS_TOKEN] {
        assert!(!text.contains(secret), "{secret} leaked: {text}");
    }
}
