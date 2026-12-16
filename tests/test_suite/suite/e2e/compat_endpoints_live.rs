//! The compat endpoints [协调方按推荐裁定 2026-12-07：ruling 189] added (model listing, Anthropic
//! messages, Responses and hosted vLLM files) against the real vendors: one call per endpoint with
//! the wire `infra_providers::compat_endpoint_routes` pins on a recording server. Without the
//! variables a case is skipped and recorded in `skipped.tsv`; each is a debt in
//! `docs/parity/live_debts.toml` until it runs.

use std::collections::BTreeMap;

use bytes::Bytes;
use litellm_infra_http::TlsProfile;
use litellm_test_suite::live;
use serde_json::{Value, json};

use super::p5_token_live::{PROMPT, assert_answered, post_json, send};

const ANTHROPIC_VERSION: &str = "2023-06-01";
const BASETEN_BASE: &str = "https://inference.baseten.co/v1";
const CLARIFAI_BASE: &str = "https://api.clarifai.com/v2/ext/openai/v1";
const EDENAI_BASE: &str = "https://api.edenai.run/v3";
const FIREWORKS_BASE: &str = "https://api.fireworks.ai/inference/v1";
const OPENROUTER_BASE: &str = "https://openrouter.ai/api/v1";
const DASHSCOPE_ORIGIN: &str = "https://dashscope.aliyuncs.com";
const MINIMAX_ORIGIN: &str = "https://api.minimax.io";
const SAIL_BASE: &str = "https://api.sailresearch.com/v1";
const TENCENT_BASE: &str = "https://tokenhub-intl.tencentmaas.com/v1";
const VOLCENGINE_BASE: &str = "https://ark.cn-beijing.volces.com/api/v3";

type Env = BTreeMap<String, String>;

fn bearer(token: &str) -> String {
    format!("Bearer {token}")
}

fn get(url: &str, headers: &[(&str, &str)]) -> http::Request<Bytes> {
    let mut builder = http::Request::get(url);
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    builder.body(Bytes::new()).unwrap()
}

/// The answer is a 200 whose `pointer` names a non-empty list.
fn assert_listed(case: &str, status: http::StatusCode, body: &Value, pointer: &str) {
    assert_eq!(status, http::StatusCode::OK, "{case}: {body}");
    assert!(
        body.pointer(pointer)
            .and_then(Value::as_array)
            .is_some_and(|items| !items.is_empty()),
        "{case}: nothing listed at {pointer}: {body}"
    );
}

fn anthropic_body(model: &str) -> Value {
    json!({"model": model, "max_tokens": 16, "messages": [{"role": "user", "content": PROMPT}]})
}

fn responses_body(model: &str) -> Value {
    json!({"model": model, "input": PROMPT, "store": false, "max_output_tokens": 16})
}

/// A listing case: GET the URL `url` builds with the Bearer key in `key`.
async fn listing(
    case: &str,
    key: &str,
    more: &[&str],
    url: impl FnOnce(&Env) -> String,
    pointer: &str,
) {
    let vars: Vec<&str> = std::iter::once(key).chain(more.iter().copied()).collect();
    let Some(env) = live::require(case, &vars).unwrap() else {
        return;
    };
    let auth = bearer(&env[key]);
    let request = get(&url(&env), &[("authorization", auth.as_str())]);
    let (status, reply) = send(case, request, TlsProfile::Default).await;
    assert_listed(case, status, &reply, pointer);
}

/// A messages case: POST `url` with the key in `key` under `header` (`x-api-key` as is,
/// `authorization` as a Bearer token) and the model in `model`.
async fn messages(case: &str, key: &str, model: &str, header: &str, url: &str) {
    let Some(env) = live::require(case, &[key, model]).unwrap() else {
        return;
    };
    let credential = if header == "authorization" {
        bearer(&env[key])
    } else {
        env[key].clone()
    };
    let request = post_json(
        url,
        &[
            (header, credential.as_str()),
            ("anthropic-version", ANTHROPIC_VERSION),
        ],
        &anthropic_body(&env[model]),
    );
    let (status, reply) = send(case, request, TlsProfile::Default).await;
    assert_answered(case, status, &reply, "/content/0/text");
}

/// A Responses case: POST the URL `url` builds with the Bearer key in `key` (none when `None`)
/// and the model in `model`.
async fn responses(
    case: &str,
    key: Option<&str>,
    model: &str,
    more: &[&str],
    url: impl FnOnce(&Env) -> String,
) {
    let vars: Vec<&str> = key
        .into_iter()
        .chain([model])
        .chain(more.iter().copied())
        .collect();
    let Some(env) = live::require(case, &vars).unwrap() else {
        return;
    };
    let auth = key.map(|key| bearer(&env[key]));
    let headers: Vec<(&str, &str)> = auth
        .as_deref()
        .map(|auth| ("authorization", auth))
        .into_iter()
        .collect();
    let request = post_json(&url(&env), &headers, &responses_body(&env[model]));
    let (status, reply) = send(case, request, TlsProfile::Default).await;
    assert_listed(case, status, &reply, "/output");
}

/// The base a self-hosted case names in `var`, without a trailing slash.
fn base_of(env: &Env, var: &str) -> String {
    env[var].trim_end_matches('/').to_owned()
}

#[tokio::test]
async fn baseten_model_list() {
    let case = litellm_test_suite::test_id!();
    let url = |_: &Env| format!("{BASETEN_BASE}/models");
    listing(&case, "LITELLM_TEST_BASETEN_API_KEY", &[], url, "/data").await;
}

#[tokio::test]
async fn clarifai_model_list() {
    let case = litellm_test_suite::test_id!();
    let url = |_: &Env| format!("{CLARIFAI_BASE}/models");
    listing(&case, "LITELLM_TEST_CLARIFAI_PAT", &[], url, "/data").await;
}

#[tokio::test]
async fn edenai_model_list() {
    let case = litellm_test_suite::test_id!();
    let url = |_: &Env| format!("{EDENAI_BASE}/models");
    listing(&case, "LITELLM_TEST_EDENAI_API_KEY", &[], url, "/data").await;
}

#[tokio::test]
async fn fireworks_ai_model_list() {
    let case = litellm_test_suite::test_id!();
    let account = "LITELLM_TEST_FIREWORKS_ACCOUNT_ID";
    let url = |env: &Env| format!("{FIREWORKS_BASE}/accounts/{}/models", env[account]);
    listing(
        &case,
        "LITELLM_TEST_FIREWORKS_API_KEY",
        &[account],
        url,
        "/models",
    )
    .await;
}

#[tokio::test]
async fn litellm_proxy_model_list() {
    let case = litellm_test_suite::test_id!();
    let base = "LITELLM_TEST_LITELLM_PROXY_BASE";
    let url = |env: &Env| format!("{}/models", base_of(env, base));
    listing(
        &case,
        "LITELLM_TEST_LITELLM_PROXY_API_KEY",
        &[base],
        url,
        "/data",
    )
    .await;
}

#[tokio::test]
async fn openrouter_model_list() {
    let case = litellm_test_suite::test_id!();
    let url = |_: &Env| format!("{OPENROUTER_BASE}/models/user");
    listing(&case, "LITELLM_TEST_OPENROUTER_API_KEY", &[], url, "/data").await;
}

#[tokio::test]
async fn dashscope_messages() {
    let case = litellm_test_suite::test_id!();
    messages(
        &case,
        "LITELLM_TEST_DASHSCOPE_API_KEY",
        "LITELLM_TEST_DASHSCOPE_MESSAGES_MODEL",
        "x-api-key",
        &format!("{DASHSCOPE_ORIGIN}/apps/anthropic/v1/messages"),
    )
    .await;
}

#[tokio::test]
async fn edenai_messages() {
    let case = litellm_test_suite::test_id!();
    messages(
        &case,
        "LITELLM_TEST_EDENAI_API_KEY",
        "LITELLM_TEST_EDENAI_MESSAGES_MODEL",
        "authorization",
        &format!("{EDENAI_BASE}/v1/messages"),
    )
    .await;
}

#[tokio::test]
async fn minimax_messages() {
    let case = litellm_test_suite::test_id!();
    messages(
        &case,
        "LITELLM_TEST_MINIMAX_API_KEY",
        "LITELLM_TEST_MINIMAX_MESSAGES_MODEL",
        "x-api-key",
        &format!("{MINIMAX_ORIGIN}/anthropic/v1/messages"),
    )
    .await;
}

#[tokio::test]
async fn sail_messages() {
    let case = litellm_test_suite::test_id!();
    messages(
        &case,
        "LITELLM_TEST_SAIL_API_KEY",
        "LITELLM_TEST_SAIL_MODEL",
        "authorization",
        &format!("{SAIL_BASE}/messages"),
    )
    .await;
}

#[tokio::test]
async fn tencent_messages() {
    let case = litellm_test_suite::test_id!();
    messages(
        &case,
        "LITELLM_TEST_TENCENT_API_KEY",
        "LITELLM_TEST_TENCENT_MESSAGES_MODEL",
        "x-api-key",
        &format!("{TENCENT_BASE}/messages"),
    )
    .await;
}

#[tokio::test]
async fn edenai_responses() {
    let case = litellm_test_suite::test_id!();
    let key = Some("LITELLM_TEST_EDENAI_API_KEY");
    let url = |_: &Env| format!("{EDENAI_BASE}/responses");
    responses(&case, key, "LITELLM_TEST_EDENAI_RESPONSES_MODEL", &[], url).await;
}

#[tokio::test]
async fn hosted_vllm_responses() {
    let case = litellm_test_suite::test_id!();
    let base = "LITELLM_TEST_HOSTED_VLLM_BASE";
    let url = |env: &Env| format!("{}/v1/responses", base_of(env, base));
    responses(&case, None, "LITELLM_TEST_HOSTED_VLLM_MODEL", &[base], url).await;
}

#[tokio::test]
async fn litellm_proxy_responses() {
    let case = litellm_test_suite::test_id!();
    let key = Some("LITELLM_TEST_LITELLM_PROXY_API_KEY");
    let base = "LITELLM_TEST_LITELLM_PROXY_BASE";
    let url = |env: &Env| format!("{}/responses", base_of(env, base));
    responses(&case, key, "LITELLM_TEST_LITELLM_PROXY_MODEL", &[base], url).await;
}

#[tokio::test]
async fn openrouter_responses() {
    let case = litellm_test_suite::test_id!();
    let key = Some("LITELLM_TEST_OPENROUTER_API_KEY");
    let url = |_: &Env| format!("{OPENROUTER_BASE}/responses");
    responses(
        &case,
        key,
        "LITELLM_TEST_OPENROUTER_RESPONSES_MODEL",
        &[],
        url,
    )
    .await;
}

#[tokio::test]
async fn sail_responses() {
    let case = litellm_test_suite::test_id!();
    let key = Some("LITELLM_TEST_SAIL_API_KEY");
    let url = |_: &Env| format!("{SAIL_BASE}/responses");
    responses(&case, key, "LITELLM_TEST_SAIL_MODEL", &[], url).await;
}

#[tokio::test]
async fn volcengine_responses() {
    let case = litellm_test_suite::test_id!();
    let key = Some("LITELLM_TEST_VOLCENGINE_API_KEY");
    let url = |_: &Env| format!("{VOLCENGINE_BASE}/responses");
    responses(
        &case,
        key,
        "LITELLM_TEST_VOLCENGINE_RESPONSES_MODEL",
        &[],
        url,
    )
    .await;
}

/// The OpenAI-shaped upload `hosted_vllm` files are sent as: a tiny JSONL under purpose `batch`.
#[tokio::test]
async fn hosted_vllm_files() {
    let case = litellm_test_suite::test_id!();
    let Some(env) = live::require(&case, &["LITELLM_TEST_HOSTED_VLLM_BASE"]).unwrap() else {
        return;
    };
    const BOUNDARY: &str = "litellm-live-vllm-files";
    let body = format!(
        "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"purpose\"\r\n\r\nbatch\r\n\
         --{BOUNDARY}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"rows.jsonl\"\r\n\
         Content-Type: application/jsonl\r\n\r\n{{}}\n\r\n--{BOUNDARY}--\r\n"
    );
    let url = format!(
        "{}/v1/files",
        base_of(&env, "LITELLM_TEST_HOSTED_VLLM_BASE")
    );
    let request = http::Request::post(url)
        .header(
            "content-type",
            format!("multipart/form-data; boundary={BOUNDARY}"),
        )
        .body(Bytes::from(body))
        .unwrap();
    let (status, reply) = send(&case, request, TlsProfile::Default).await;
    assert_answered(&case, status, &reply, "/id");
}
