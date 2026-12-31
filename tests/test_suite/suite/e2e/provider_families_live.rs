//! The provider endpoint families added by [协调方按推荐裁定 2026-12-07：ruling 142] against the
//! real vendors: one call per family with the wire the built-in spec sends (path, headers and
//! body as the fake-server tests pin them). Without the variables a case is skipped and recorded
//! in `skipped.tsv`; each is a debt in `docs/parity/live_debts.toml` until it runs.

use std::sync::Arc;

use bytes::Bytes;
use litellm_infra_cloud_auth::CloudIdentities;
use litellm_infra_http::{TlsProfile, TrustRoots};
use litellm_test_suite::live;
use litellm_util::secret::SecretValue;
use serde_json::{Value, json};
use url::Url;

use super::p5_token_live::{PROMPT, assert_answered, post_json, public_egress, send};

const COPILOT_BASE: &str = "https://api.githubcopilot.com";
const COPILOT_EDITOR: [(&str, &str); 4] = [
    ("copilot-integration-id", "vscode-chat"),
    ("editor-version", "vscode/1.95.0"),
    ("editor-plugin-version", "copilot-chat/0.26.7"),
    ("user-agent", "GitHubCopilotChat/0.26.7"),
];
const ANTHROPIC_VERSION: &str = "2023-06-01";
const PERPLEXITY_ROOT: &str = "https://api.perplexity.ai";
const BFL_BASE: &str = "https://api.bfl.ai";
const BYTEPLUS_BASE: &str = "https://ark.ap-southeast.bytepluses.com/api/v3";
/// The BytePlus models whose catalog output limit, which the gateway sends as the cap of a request
/// that names none, is 131072.
const BYTEPLUS_FLASH_MODELS: [&str; 5] = [
    "deepseek-v4-1-flash-261214",
    "deepseek-v4-1-flash-261017",
    "deepseek-v4-1-flash-260910",
    "deepseek-v4-1-flash-economy-261214",
    "deepseek-v4-1-flash-economy-261017",
];
const CHAT_COUNTS: [&str; 2] = ["/usage/prompt_tokens", "/usage/completion_tokens"];
const TENCENT_BASE: &str = "https://tokenhub-intl.tencentcloudmaas.com/v1";
const RECRAFT_BASE: &str = "https://external.api.recraft.ai";
const AIML_BASE: &str = "https://api.aimlapi.com/v1";
const FAL_QUEUE: &str = "https://queue.fal.run";
const STABILITY_BASE: &str = "https://api.stability.ai";
const RUNWAYML_BASE: &str = "https://api.dev.runwayml.com";
/// GigaChat's token endpoint (reference `gigachat/authenticator.py`) and the embeddings route the
/// vendor documents.
const GIGACHAT_TOKEN_URL: &str = "https://ngw.devices.sberbank.ru:9443/api/v2/oauth";
const GIGACHAT_EMBEDDINGS_URL: &str = "https://api.giga.chat/v1/embeddings";
/// A 1x1 transparent PNG, the smallest image an edit endpoint takes.
const PIXEL_PNG: &[u8] = &[
    0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F, 0x15, 0xC4,
    0x89, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0x00, 0x01, 0x00, 0x00,
    0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE,
    0x42, 0x60, 0x82,
];

/// The answer is a 200 whose `pointer` names a value that is neither null nor empty.
fn assert_present(case: &str, status: http::StatusCode, body: &Value, pointer: &str) {
    assert_eq!(status, http::StatusCode::OK, "{case}: {body}");
    let value = body.pointer(pointer);
    assert!(
        value.is_some_and(
            |value| !value.is_null() && value.as_array().is_none_or(|items| !items.is_empty())
        ),
        "{case}: nothing at {pointer}: {body}"
    );
}

fn bearer(token: &str) -> String {
    format!("Bearer {token}")
}

fn anthropic_body(model: &str) -> Value {
    json!({"model": model, "max_tokens": 16, "messages": [{"role": "user", "content": PROMPT}]})
}

#[tokio::test]
async fn github_copilot_embeddings() {
    let case = litellm_test_suite::test_id!();
    let Some(env) = live::require(&case, &["LITELLM_TEST_GITHUB_COPILOT_API_TOKEN"]).unwrap()
    else {
        return;
    };
    let auth = bearer(&env["LITELLM_TEST_GITHUB_COPILOT_API_TOKEN"]);
    let mut headers: Vec<(&str, &str)> = COPILOT_EDITOR.to_vec();
    headers.extend([
        ("authorization", auth.as_str()),
        ("openai-intent", "conversation-panel"),
        ("x-github-api-version", "2025-04-01"),
    ]);
    let body = json!({"model": "text-embedding-3-small", "input": [PROMPT]});
    let request = post_json(&format!("{COPILOT_BASE}/embeddings"), &headers, &body);
    let (status, reply) = send(&case, request, TlsProfile::Default).await;
    assert_present(&case, status, &reply, "/data/0/embedding");
}

#[tokio::test]
async fn github_copilot_messages() {
    let case = litellm_test_suite::test_id!();
    let Some(env) = live::require(
        &case,
        &[
            "LITELLM_TEST_GITHUB_COPILOT_API_TOKEN",
            "LITELLM_TEST_GITHUB_COPILOT_CLAUDE_MODEL",
        ],
    )
    .unwrap() else {
        return;
    };
    let auth = bearer(&env["LITELLM_TEST_GITHUB_COPILOT_API_TOKEN"]);
    let mut headers: Vec<(&str, &str)> = COPILOT_EDITOR.to_vec();
    headers.extend([
        ("authorization", auth.as_str()),
        ("openai-intent", "messages-proxy"),
        ("x-interaction-type", "messages-proxy"),
        ("x-github-api-version", "2026-06-01"),
        ("anthropic-version", ANTHROPIC_VERSION),
    ]);
    let body = anthropic_body(&env["LITELLM_TEST_GITHUB_COPILOT_CLAUDE_MODEL"]);
    let request = post_json(&format!("{COPILOT_BASE}/v1/messages"), &headers, &body);
    let (status, reply) = send(&case, request, TlsProfile::Default).await;
    assert_answered(&case, status, &reply, "/content/0/text");
}

/// The Databricks serving-endpoints base and bearer of a live case.
fn databricks(env: &std::collections::BTreeMap<String, String>) -> (String, String) {
    (
        format!(
            "{}/serving-endpoints",
            env["LITELLM_TEST_DATABRICKS_HOST"].trim_end_matches('/')
        ),
        bearer(&env["LITELLM_TEST_DATABRICKS_TOKEN"]),
    )
}

#[tokio::test]
async fn databricks_responses() {
    let case = litellm_test_suite::test_id!();
    let Some(env) = live::require(
        &case,
        &[
            "LITELLM_TEST_DATABRICKS_HOST",
            "LITELLM_TEST_DATABRICKS_TOKEN",
            "LITELLM_TEST_DATABRICKS_RESPONSES_ENDPOINT",
        ],
    )
    .unwrap() else {
        return;
    };
    let (base, auth) = databricks(&env);
    let body = json!({
        "model": env["LITELLM_TEST_DATABRICKS_RESPONSES_ENDPOINT"],
        "input": PROMPT, "store": false, "max_output_tokens": 16
    });
    let request = post_json(
        &format!("{base}/responses"),
        &[("authorization", auth.as_str())],
        &body,
    );
    let (status, reply) = send(&case, request, TlsProfile::Default).await;
    assert_present(&case, status, &reply, "/output");
}

#[tokio::test]
async fn databricks_messages() {
    let case = litellm_test_suite::test_id!();
    let Some(env) = live::require(
        &case,
        &[
            "LITELLM_TEST_DATABRICKS_HOST",
            "LITELLM_TEST_DATABRICKS_TOKEN",
            "LITELLM_TEST_DATABRICKS_CLAUDE_ENDPOINT",
        ],
    )
    .unwrap() else {
        return;
    };
    let (base, auth) = databricks(&env);
    let body = anthropic_body(&env["LITELLM_TEST_DATABRICKS_CLAUDE_ENDPOINT"]);
    let request = post_json(
        &format!("{base}/anthropic/v1/messages"),
        &[
            ("authorization", auth.as_str()),
            ("anthropic-version", ANTHROPIC_VERSION),
        ],
        &body,
    );
    let (status, reply) = send(&case, request, TlsProfile::Default).await;
    assert_answered(&case, status, &reply, "/content/0/text");
}

#[tokio::test]
async fn databricks_embeddings() {
    let case = litellm_test_suite::test_id!();
    let Some(env) = live::require(
        &case,
        &[
            "LITELLM_TEST_DATABRICKS_HOST",
            "LITELLM_TEST_DATABRICKS_TOKEN",
            "LITELLM_TEST_DATABRICKS_EMBEDDING_ENDPOINT",
        ],
    )
    .unwrap() else {
        return;
    };
    let (base, auth) = databricks(&env);
    let body =
        json!({"model": env["LITELLM_TEST_DATABRICKS_EMBEDDING_ENDPOINT"], "input": [PROMPT]});
    let request = post_json(
        &format!("{base}/embeddings"),
        &[("authorization", auth.as_str())],
        &body,
    );
    let (status, reply) = send(&case, request, TlsProfile::Default).await;
    assert_present(&case, status, &reply, "/data/0/embedding");
}

#[tokio::test]
async fn perplexity_search() {
    let case = litellm_test_suite::test_id!();
    let Some(env) = live::require(&case, &["LITELLM_TEST_PERPLEXITY_API_KEY"]).unwrap() else {
        return;
    };
    let auth = bearer(&env["LITELLM_TEST_PERPLEXITY_API_KEY"]);
    let body = json!({"query": "rust programming language", "max_results": 3});
    let request = post_json(
        &format!("{PERPLEXITY_ROOT}/search"),
        &[("authorization", auth.as_str())],
        &body,
    );
    let (status, reply) = send(&case, request, TlsProfile::Default).await;
    assert_present(&case, status, &reply, "/results");
}

#[tokio::test]
async fn perplexity_embeddings() {
    let case = litellm_test_suite::test_id!();
    let Some(env) = live::require(&case, &["LITELLM_TEST_PERPLEXITY_API_KEY"]).unwrap() else {
        return;
    };
    let auth = bearer(&env["LITELLM_TEST_PERPLEXITY_API_KEY"]);
    let body = json!({"model": "pplx-embed-v1-0.6b", "input": [PROMPT]});
    let request = post_json(
        &format!("{PERPLEXITY_ROOT}/v1/embeddings"),
        &[("authorization", auth.as_str())],
        &body,
    );
    let (status, reply) = send(&case, request, TlsProfile::Default).await;
    assert_present(&case, status, &reply, "/data/0/embedding");
    assert!(
        reply.pointer("/usage/prompt_tokens").is_some(),
        "{case}: the billed input is prompt_tokens: {reply}"
    );
}

#[tokio::test]
async fn black_forest_labs_image_edit() {
    use base64::Engine;
    let case = litellm_test_suite::test_id!();
    let Some(env) = live::require(&case, &["LITELLM_TEST_BFL_API_KEY"]).unwrap() else {
        return;
    };
    let body = json!({
        "prompt": "make it blue",
        "input_image": base64::engine::general_purpose::STANDARD.encode(PIXEL_PNG),
        "output_format": "png"
    });
    let request = post_json(
        &format!("{BFL_BASE}/v1/flux-kontext-pro"),
        &[("x-key", env["LITELLM_TEST_BFL_API_KEY"].as_str())],
        &body,
    );
    let (status, reply) = send(&case, request, TlsProfile::Default).await;
    assert_answered(&case, status, &reply, "/polling_url");
}

#[tokio::test]
async fn recraft_image_edit() {
    let case = litellm_test_suite::test_id!();
    let Some(env) = live::require(&case, &["LITELLM_TEST_RECRAFT_API_KEY"]).unwrap() else {
        return;
    };
    const BOUNDARY: &str = "litellm-live-recraft";
    let mut body = Vec::new();
    for (name, value) in [
        ("model", "recraftv3"),
        ("prompt", "make it blue"),
        ("strength", "0.2"),
    ] {
        body.extend_from_slice(
            format!(
                "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n"
            )
            .as_bytes(),
        );
    }
    body.extend_from_slice(
        format!(
            "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"image\"; filename=\"a.png\"\r\nContent-Type: image/png\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(PIXEL_PNG);
    body.extend_from_slice(format!("\r\n--{BOUNDARY}--\r\n").as_bytes());
    let request = http::Request::post(format!("{RECRAFT_BASE}/v1/images/imageToImage"))
        .header(
            "content-type",
            format!("multipart/form-data; boundary={BOUNDARY}"),
        )
        .header(
            "authorization",
            bearer(&env["LITELLM_TEST_RECRAFT_API_KEY"]),
        )
        .body(Bytes::from(body))
        .unwrap();
    let (status, reply) = send(&case, request, TlsProfile::Default).await;
    assert_answered(&case, status, &reply, "/data/0/url");
}

/// The Mantle region host and Bedrock API key of a live case.
fn mantle(env: &std::collections::BTreeMap<String, String>) -> (String, String) {
    (
        format!(
            "https://bedrock-mantle.{}.api.aws",
            env["LITELLM_TEST_BEDROCK_MANTLE_REGION"]
        ),
        bearer(&env["LITELLM_TEST_BEDROCK_MANTLE_API_KEY"]),
    )
}

#[tokio::test]
async fn bedrock_mantle_responses() {
    let case = litellm_test_suite::test_id!();
    let Some(env) = live::require(
        &case,
        &[
            "LITELLM_TEST_BEDROCK_MANTLE_REGION",
            "LITELLM_TEST_BEDROCK_MANTLE_API_KEY",
            "LITELLM_TEST_BEDROCK_MANTLE_RESPONSES_MODEL",
        ],
    )
    .unwrap() else {
        return;
    };
    let (host, auth) = mantle(&env);
    let body = json!({
        "model": env["LITELLM_TEST_BEDROCK_MANTLE_RESPONSES_MODEL"],
        "input": PROMPT, "store": false, "max_output_tokens": 16
    });
    let request = post_json(
        &format!("{host}/v1/responses"),
        &[("authorization", auth.as_str())],
        &body,
    );
    let (status, reply) = send(&case, request, TlsProfile::Default).await;
    assert_present(&case, status, &reply, "/output");
}

#[tokio::test]
async fn bedrock_mantle_messages() {
    let case = litellm_test_suite::test_id!();
    let Some(env) = live::require(
        &case,
        &[
            "LITELLM_TEST_BEDROCK_MANTLE_REGION",
            "LITELLM_TEST_BEDROCK_MANTLE_API_KEY",
            "LITELLM_TEST_BEDROCK_MANTLE_CLAUDE_MODEL",
        ],
    )
    .unwrap() else {
        return;
    };
    let (host, auth) = mantle(&env);
    let body = anthropic_body(&env["LITELLM_TEST_BEDROCK_MANTLE_CLAUDE_MODEL"]);
    let request = post_json(
        &format!("{host}/anthropic/v1/messages"),
        &[
            ("authorization", auth.as_str()),
            ("anthropic-version", ANTHROPIC_VERSION),
        ],
        &body,
    );
    let (status, reply) = send(&case, request, TlsProfile::Default).await;
    assert_answered(&case, status, &reply, "/content/0/text");
}

/// [协调方按推荐裁定 2026-12-07：ruling 153] The flux body of `aiml_images`.
#[tokio::test]
async fn aiml_image_generation() {
    let case = litellm_test_suite::test_id!();
    let Some(env) = live::require(&case, &["LITELLM_TEST_AIML_API_KEY"]).unwrap() else {
        return;
    };
    let auth = bearer(&env["LITELLM_TEST_AIML_API_KEY"]);
    let body = json!({"model": "flux/schnell", "prompt": "a red square", "image_size": {"width": 512, "height": 512}});
    let request = post_json(
        &format!("{AIML_BASE}/images/generations"),
        &[("authorization", auth.as_str())],
        &body,
    );
    let (status, reply) = send(&case, request, TlsProfile::Default).await;
    // The reference reads the images from `data`, `output.choices` or `images`.
    let pointer = ["/data/0", "/output/choices/0", "/images/0"]
        .into_iter()
        .find(|pointer| reply.pointer(pointer).is_some())
        .unwrap_or("/images/0");
    assert_present(&case, status, &reply, pointer);
}

/// [协调方按推荐裁定 2026-12-07：ruling 153] The queued GPT Image edit of `fal_ai_image_edit`.
#[tokio::test]
async fn fal_ai_image_edit() {
    use base64::Engine;
    let case = litellm_test_suite::test_id!();
    let Some(env) = live::require(&case, &["LITELLM_TEST_FAL_AI_API_KEY"]).unwrap() else {
        return;
    };
    let auth = format!("Key {}", env["LITELLM_TEST_FAL_AI_API_KEY"]);
    let image = format!(
        "data:image/png;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(PIXEL_PNG)
    );
    let body = json!({"prompt": "make it blue", "image_urls": [image], "quality": "low"});
    let request = post_json(
        &format!("{FAL_QUEUE}/openai/gpt-image-2/edit"),
        &[("authorization", auth.as_str())],
        &body,
    );
    let (status, reply) = send(&case, request, TlsProfile::Default).await;
    assert_answered(&case, status, &reply, "/status_url");
}

/// [协调方按推荐裁定 2026-12-07：ruling 153] The multipart edit form of `stability_image_edit`.
#[tokio::test]
async fn stability_image_edit() {
    let case = litellm_test_suite::test_id!();
    let Some(env) = live::require(&case, &["LITELLM_TEST_STABILITY_API_KEY"]).unwrap() else {
        return;
    };
    const BOUNDARY: &str = "litellm-live-stability";
    let mut body = Vec::new();
    for (name, value) in [("output_format", "png"), ("prompt", "make it blue")] {
        body.extend_from_slice(
            format!(
                "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n"
            )
            .as_bytes(),
        );
    }
    body.extend_from_slice(
        format!(
            "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"image\"; filename=\"a.png\"\r\nContent-Type: image/png\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(PIXEL_PNG);
    body.extend_from_slice(format!("\r\n--{BOUNDARY}--\r\n").as_bytes());
    let request = http::Request::post(format!("{STABILITY_BASE}/v2beta/stable-image/edit/inpaint"))
        .header(
            "content-type",
            format!("multipart/form-data; boundary={BOUNDARY}"),
        )
        .header("accept", "application/json")
        .header(
            "authorization",
            bearer(&env["LITELLM_TEST_STABILITY_API_KEY"]),
        )
        .body(Bytes::from(body))
        .unwrap();
    let (status, reply) = send(&case, request, TlsProfile::Default).await;
    assert_answered(&case, status, &reply, "/image");
}

/// [协调方按推荐裁定 2026-12-07：ruling 153] The submit of `runwayml_tts`: the task id the
/// native polls. The delivery host of the audio is checked by hand when this runs (the native
/// fetches only from cloudfront.net and storage.googleapis.com).
#[tokio::test]
async fn runwayml_text_to_speech() {
    let case = litellm_test_suite::test_id!();
    let Some(env) = live::require(&case, &["LITELLM_TEST_RUNWAYML_API_KEY"]).unwrap() else {
        return;
    };
    let auth = bearer(&env["LITELLM_TEST_RUNWAYML_API_KEY"]);
    let body = json!({
        "model": "eleven_multilingual_v2",
        "promptText": PROMPT,
        "voice": {"type": "runway-preset", "presetId": "Maya"}
    });
    let request = post_json(
        &format!("{RUNWAYML_BASE}/v1/text_to_speech"),
        &[
            ("authorization", auth.as_str()),
            ("x-runway-version", "2024-11-06"),
        ],
        &body,
    );
    let (status, reply) = send(&case, request, TlsProfile::Default).await;
    assert_answered(&case, status, &reply, "/id");
}

/// [协调方按推荐裁定 2026-12-07：ruling 153] The `{model, input}` embeddings of the gigachat
/// backend, with the token the gateway's GigaChat source obtains and the deployment's `ca_pem`.
#[tokio::test]
async fn gigachat_embeddings() {
    let case = litellm_test_suite::test_id!();
    let Some(env) = live::require(
        &case,
        &[
            "LITELLM_TEST_GIGACHAT_CLIENT_ID",
            "LITELLM_TEST_GIGACHAT_CLIENT_SECRET",
            "LITELLM_TEST_GIGACHAT_CA_PEM_FILE",
        ],
    )
    .unwrap() else {
        return;
    };
    let ca_pem = std::fs::read_to_string(&env["LITELLM_TEST_GIGACHAT_CA_PEM_FILE"]).unwrap();
    let roots = Arc::new(TrustRoots::from_pem(ca_pem.as_bytes()).unwrap());
    let egress = public_egress().with_trust_roots(Arc::clone(&roots));
    let token = CloudIdentities::new()
        .gigachat(
            &egress,
            &Url::parse(GIGACHAT_TOKEN_URL).unwrap(),
            &env["LITELLM_TEST_GIGACHAT_CLIENT_ID"],
            &SecretValue::new(env["LITELLM_TEST_GIGACHAT_CLIENT_SECRET"].clone()),
            None,
            Some(ca_pem.as_str()),
        )
        .unwrap()
        .token()
        .await
        .unwrap();
    let auth = format!("Bearer {}", token.expose());
    let request = post_json(
        GIGACHAT_EMBEDDINGS_URL,
        &[("authorization", auth.as_str())],
        &json!({"model": "Embeddings", "input": [PROMPT]}),
    );
    let (status, reply) = send(&case, request, TlsProfile::ExtraRoots(roots)).await;
    assert_present(&case, status, &reply, "/data/0/embedding");
}

/// [协调方按推荐裁定 2026-12-07：ruling 153] The signed `embedText` of the oci backend, signed by
/// the identity the gateway's OCI token source builds.
#[tokio::test]
async fn oci_embeddings() {
    use litellm_ports::provider::OciSigner;
    let case = litellm_test_suite::test_id!();
    let Some(env) = live::require(
        &case,
        &[
            "LITELLM_TEST_OCI_TENANCY_OCID",
            "LITELLM_TEST_OCI_USER_OCID",
            "LITELLM_TEST_OCI_FINGERPRINT",
            "LITELLM_TEST_OCI_PRIVATE_KEY_PEM",
            "LITELLM_TEST_OCI_COMPARTMENT_ID",
            "LITELLM_TEST_OCI_REGION",
        ],
    )
    .unwrap() else {
        return;
    };
    let signer = CloudIdentities::new()
        .oci(
            &env["LITELLM_TEST_OCI_TENANCY_OCID"],
            &env["LITELLM_TEST_OCI_USER_OCID"],
            &env["LITELLM_TEST_OCI_FINGERPRINT"],
            &SecretValue::new(env["LITELLM_TEST_OCI_PRIVATE_KEY_PEM"].clone()),
        )
        .unwrap();
    let url = format!(
        "https://inference.generativeai.{}.oci.oraclecloud.com/20231130/actions/embedText",
        env["LITELLM_TEST_OCI_REGION"]
    );
    let body = json!({
        "compartmentId": env["LITELLM_TEST_OCI_COMPARTMENT_ID"],
        "servingMode": {"servingType": "ON_DEMAND", "modelId": "cohere.embed-english-v3.0"},
        "inputs": [PROMPT],
        "truncate": "END"
    });
    let mut request = post_json(&url, &[], &body);
    signer.sign(&mut request).unwrap();
    let (status, reply) = send(&case, request, TlsProfile::Default).await;
    assert_present(&case, status, &reply, "/embeddings/0");
}

/// [协调方按推荐裁定 2026-12-07：ruling 153] The orchestration embeddings of the sap backend, with
/// the token the gateway's client credentials source obtains.
#[tokio::test]
async fn sap_embeddings() {
    let case = litellm_test_suite::test_id!();
    let Some(env) = live::require(
        &case,
        &[
            "LITELLM_TEST_SAP_TOKEN_URL",
            "LITELLM_TEST_SAP_CLIENT_ID",
            "LITELLM_TEST_SAP_CLIENT_SECRET",
            "LITELLM_TEST_SAP_DEPLOYMENT_URL",
            "LITELLM_TEST_SAP_RESOURCE_GROUP",
            "LITELLM_TEST_SAP_EMBEDDING_MODEL",
        ],
    )
    .unwrap() else {
        return;
    };
    let token = CloudIdentities::new()
        .client_credentials(
            &public_egress(),
            &Url::parse(&env["LITELLM_TEST_SAP_TOKEN_URL"]).unwrap(),
            &env["LITELLM_TEST_SAP_CLIENT_ID"],
            &SecretValue::new(env["LITELLM_TEST_SAP_CLIENT_SECRET"].clone()),
            None,
        )
        .unwrap()
        .token()
        .await
        .unwrap();
    let auth = format!("Bearer {}", token.expose());
    let url = format!(
        "{}/v2/embeddings",
        env["LITELLM_TEST_SAP_DEPLOYMENT_URL"].trim_end_matches('/')
    );
    let body = json!({
        "config": {"modules": {"embeddings": {"model": {
            "name": env["LITELLM_TEST_SAP_EMBEDDING_MODEL"], "version": "latest", "params": {}
        }}}},
        "input": {"text": [PROMPT]}
    });
    let request = post_json(
        &url,
        &[
            ("authorization", auth.as_str()),
            (
                "ai-resource-group",
                env["LITELLM_TEST_SAP_RESOURCE_GROUP"].as_str(),
            ),
            ("ai-client-type", "LiteLLM"),
        ],
        &body,
    );
    let (status, reply) = send(&case, request, TlsProfile::Default).await;
    assert_present(&case, status, &reply, "/final_result/data/0/embedding");
}

/// [协调方按推荐裁定 2026-12-07：ruling 153] The TGI embeddings payload of the sagemaker backend,
/// SigV4-signed by the gateway's AWS identity with static keys.
#[tokio::test]
async fn sagemaker_embeddings() {
    use litellm_infra_cloud_auth::aws::AwsAuthConfig;
    let case = litellm_test_suite::test_id!();
    let Some(env) = live::require(
        &case,
        &[
            "LITELLM_TEST_SAGEMAKER_ACCESS_KEY_ID",
            "LITELLM_TEST_SAGEMAKER_SECRET_ACCESS_KEY",
            "LITELLM_TEST_SAGEMAKER_REGION",
            "LITELLM_TEST_SAGEMAKER_EMBEDDING_ENDPOINT",
        ],
    )
    .unwrap() else {
        return;
    };
    let region = env["LITELLM_TEST_SAGEMAKER_REGION"].clone();
    let aws = CloudIdentities::new()
        .aws(
            true,
            AwsAuthConfig {
                region: region.clone(),
                static_keys: Some((
                    env["LITELLM_TEST_SAGEMAKER_ACCESS_KEY_ID"].clone(),
                    SecretValue::new(env["LITELLM_TEST_SAGEMAKER_SECRET_ACCESS_KEY"].clone()),
                    None,
                )),
                role_arn: None,
                external_id: None,
            },
        )
        .unwrap();
    let url = format!(
        "https://runtime.sagemaker.{region}.amazonaws.com/endpoints/{}/invocations",
        env["LITELLM_TEST_SAGEMAKER_EMBEDDING_ENDPOINT"]
    );
    let mut request = post_json(&url, &[], &json!({"inputs": [PROMPT]}));
    aws.sign(
        &mut request,
        "sagemaker",
        &region,
        std::time::SystemTime::now(),
    )
    .await
    .unwrap();
    let (status, reply) = send(&case, request, TlsProfile::Default).await;
    assert_eq!(status, http::StatusCode::OK, "{case}: {reply}");
    let vectors = match &reply {
        Value::Array(_) => &reply,
        other => &other["embedding"],
    };
    assert!(
        vectors.pointer("/0/0").is_some_and(Value::is_number),
        "{case}: no vector: {reply}"
    );
}

/// xai search ([协调方按推荐裁定 2026-12-07：ruling 177]): the Responses body the `xai_search`
/// translator sends, and the usage it bills from (tokens and `x_search_calls`, never the vendor's
/// cost).
#[tokio::test]
async fn xai_search() {
    let case = litellm_test_suite::test_id!();
    let Some(env) = live::require(&case, &["LITELLM_TEST_XAI_API_KEY"]).unwrap() else {
        return;
    };
    let auth = bearer(&env["LITELLM_TEST_XAI_API_KEY"]);
    let body = json!({
        "model": "grok-4.7",
        "input": "rust programming language",
        "tools": [{"type": "x_search"}],
        "tool_choice": "required",
        "parallel_tool_calls": false,
        "max_turns": 1,
        "max_output_tokens": 4096,
        "store": false,
    });
    let request = post_json(
        "https://api.grok.com/v1/responses",
        &[("authorization", auth.as_str())],
        &body,
    );
    let (status, reply) = send(&case, request, TlsProfile::Default).await;
    assert_present(&case, status, &reply, "/output");
    assert!(
        reply
            .pointer("/usage/server_side_tool_usage_details/x_search_calls")
            .and_then(Value::as_u64)
            .is_some_and(|calls| calls <= 1),
        "{case}: one turn without parallel calls makes at most one x_search call: {reply}"
    );
    assert!(
        reply.pointer("/usage/input_tokens").is_some()
            && reply.pointer("/usage/output_tokens").is_some(),
        "{case}: {reply}"
    );
}

/// [协调方按推荐裁定 2026-12-07：ruling 189] The KServe `infer` embeddings of the triton backend,
/// on a server the tester runs (no credential: the protocol defines none).
#[tokio::test]
async fn triton_embeddings() {
    let case = litellm_test_suite::test_id!();
    let Some(env) = live::require(
        &case,
        &[
            "LITELLM_TEST_TRITON_BASE_URL",
            "LITELLM_TEST_TRITON_EMBEDDING_MODEL",
        ],
    )
    .unwrap() else {
        return;
    };
    let url = format!(
        "{}/v2/models/{}/infer",
        env["LITELLM_TEST_TRITON_BASE_URL"].trim_end_matches('/'),
        env["LITELLM_TEST_TRITON_EMBEDDING_MODEL"]
    );
    let body = json!({"inputs": [{
        "name": "input_text", "shape": [1], "datatype": "BYTES", "data": [PROMPT]
    }]});
    let request = post_json(&url, &[], &body);
    let (status, reply) = send(&case, request, TlsProfile::Default).await;
    assert_present(&case, status, &reply, "/outputs/0/data");
}

/// The IAM token and `{url}/ml/v1` route of a watsonx live case, with its `version` query.
async fn watsonx_route(
    env: &std::collections::BTreeMap<String, String>,
    path: &str,
) -> (String, String) {
    let token = CloudIdentities::new()
        .ibm_iam(
            &public_egress(),
            &SecretValue::new(env["LITELLM_TEST_IBM_IAM_API_KEY"].clone()),
        )
        .token()
        .await
        .unwrap();
    let url = format!(
        "{}/ml/v1/{path}?version=2024-03-13",
        env["LITELLM_TEST_WATSONX_URL"].trim_end_matches('/')
    );
    (url, bearer(token.expose()))
}

const WATSONX_ENV: [&str; 3] = [
    "LITELLM_TEST_IBM_IAM_API_KEY",
    "LITELLM_TEST_WATSONX_URL",
    "LITELLM_TEST_WATSONX_PROJECT_ID",
];

/// [协调方按推荐裁定 2026-12-07：ruling 189] watsonx.ai embeddings with an exchanged IAM token.
#[tokio::test]
async fn watsonx_embeddings() {
    let case = litellm_test_suite::test_id!();
    let mut names = WATSONX_ENV.to_vec();
    names.push("LITELLM_TEST_WATSONX_EMBEDDING_MODEL");
    let Some(env) = live::require(&case, &names).unwrap() else {
        return;
    };
    let (url, auth) = watsonx_route(&env, "text/embeddings").await;
    let body = json!({
        "model_id": env["LITELLM_TEST_WATSONX_EMBEDDING_MODEL"],
        "project_id": env["LITELLM_TEST_WATSONX_PROJECT_ID"],
        "inputs": [PROMPT], "parameters": {}
    });
    let request = post_json(&url, &[("authorization", auth.as_str())], &body);
    let (status, reply) = send(&case, request, TlsProfile::Default).await;
    assert_present(&case, status, &reply, "/results/0/embedding");
    assert_present(&case, status, &reply, "/input_token_count");
}

/// [协调方按推荐裁定 2026-12-07：ruling 189] watsonx.ai rerank: the answer names the input tokens
/// the gateway bills.
#[tokio::test]
async fn watsonx_rerank() {
    let case = litellm_test_suite::test_id!();
    let mut names = WATSONX_ENV.to_vec();
    names.push("LITELLM_TEST_WATSONX_RERANK_MODEL");
    let Some(env) = live::require(&case, &names).unwrap() else {
        return;
    };
    let (url, auth) = watsonx_route(&env, "text/rerank").await;
    let body = json!({
        "model_id": env["LITELLM_TEST_WATSONX_RERANK_MODEL"],
        "project_id": env["LITELLM_TEST_WATSONX_PROJECT_ID"],
        "query": PROMPT, "inputs": [{"text": "ok"}, {"text": "no"}],
        "parameters": {"return_options": {"top_n": 1}}
    });
    let request = post_json(&url, &[("authorization", auth.as_str())], &body);
    let (status, reply) = send(&case, request, TlsProfile::Default).await;
    assert_present(&case, status, &reply, "/results/0/score");
    assert_present(&case, status, &reply, "/input_token_count");
}

/// A WAV file of `samples` silent 16-bit mono samples at 8 kHz.
fn silent_wav(samples: u32) -> Vec<u8> {
    let data = samples * 2;
    let mut wav = Vec::new();
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + data).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&8000u32.to_le_bytes());
    wav.extend_from_slice(&16000u32.to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data.to_le_bytes());
    wav.resize(wav.len() + usize::try_from(data).unwrap(), 0);
    wav
}

/// [协调方按推荐裁定 2026-12-07：ruling 189] watsonx.ai transcription: the OpenAI form with
/// `model` and `project_id` as fields; the answer is checked for the seconds the gateway bills by
/// hand (a missing `duration` settles on the audio header's seconds).
#[tokio::test]
async fn watsonx_transcription() {
    let case = litellm_test_suite::test_id!();
    let mut names = WATSONX_ENV.to_vec();
    names.push("LITELLM_TEST_WATSONX_TRANSCRIPTION_MODEL");
    let Some(env) = live::require(&case, &names).unwrap() else {
        return;
    };
    let (url, auth) = watsonx_route(&env, "audio/transcriptions").await;
    let boundary = "litellm-live-boundary";
    let mut body = Vec::new();
    for (name, value) in [
        (
            "model",
            env["LITELLM_TEST_WATSONX_TRANSCRIPTION_MODEL"].as_str(),
        ),
        (
            "project_id",
            env["LITELLM_TEST_WATSONX_PROJECT_ID"].as_str(),
        ),
        ("response_format", "verbose_json"),
    ] {
        body.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n"
            )
            .as_bytes(),
        );
    }
    body.extend_from_slice(
        format!("--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"a.wav\"\r\nContent-Type: audio/wav\r\n\r\n")
            .as_bytes(),
    );
    body.extend_from_slice(&silent_wav(8000));
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    let request = http::Request::post(&url)
        .header(
            "content-type",
            format!("multipart/form-data; boundary={boundary}"),
        )
        .header("authorization", auth.as_str())
        .body(Bytes::from(body))
        .unwrap();
    let (status, reply) = send(&case, request, TlsProfile::Default).await;
    assert_eq!(status, http::StatusCode::OK, "{case}: {reply}");
    assert!(reply.get("text").is_some(), "{case}: {reply}");
}

/// [协调方按推荐裁定 2026-12-07：ruling 189] Cohere Parse with an inlined image, the document the
/// gateway sends.
#[tokio::test]
async fn cohere_parse_ocr() {
    let case = litellm_test_suite::test_id!();
    let Some(env) = live::require(&case, &["LITELLM_TEST_COHERE_API_KEY"]).unwrap() else {
        return;
    };
    let image = format!(
        "data:image/png;base64,{}",
        base64::Engine::encode(&base64::engine::general_purpose::STANDARD, PIXEL_PNG)
    );
    let body = json!({
        "model": "parse-v5.0",
        "document": {"type": "image_url", "image_url": image},
        "output_format": "markdown"
    });
    let auth = bearer(&env["LITELLM_TEST_COHERE_API_KEY"]);
    let request = post_json(
        "https://api.cohere.com/v2/parse",
        &[("authorization", auth.as_str())],
        &body,
    );
    let (status, reply) = send(&case, request, TlsProfile::Default).await;
    assert_present(&case, status, &reply, "/meta/billed_units/pages");
}

/// [协调方按推荐裁定 2026-12-07：ruling 202] Bedrock embeddings: the Titan text V2 `InvokeModel`
/// body of the bedrock adapter, SigV4-signed (service `bedrock`) by an AWS identity with static
/// keys; the answer carries the vector and the token count the call is billed by.
#[tokio::test]
async fn bedrock_embeddings() {
    use litellm_infra_cloud_auth::aws::AwsAuthConfig;
    let case = litellm_test_suite::test_id!();
    let Some(env) = live::require(
        &case,
        &[
            "LITELLM_TEST_AWS_ACCESS_KEY_ID",
            "LITELLM_TEST_AWS_SECRET_ACCESS_KEY",
            "LITELLM_TEST_AWS_REGION",
        ],
    )
    .unwrap() else {
        return;
    };
    let region = env["LITELLM_TEST_AWS_REGION"].clone();
    let aws = CloudIdentities::new()
        .aws(
            true,
            AwsAuthConfig {
                region: region.clone(),
                static_keys: Some((
                    env["LITELLM_TEST_AWS_ACCESS_KEY_ID"].clone(),
                    SecretValue::new(env["LITELLM_TEST_AWS_SECRET_ACCESS_KEY"].clone()),
                    None,
                )),
                role_arn: None,
                external_id: None,
            },
        )
        .unwrap();
    let url = format!(
        "https://bedrock-runtime.{region}.amazonaws.com/model/amazon.titan-embed-text-v2%3A0/invoke"
    );
    let mut request = post_json(&url, &[], &json!({"inputText": PROMPT, "dimensions": 256}));
    aws.sign(
        &mut request,
        "bedrock",
        &region,
        std::time::SystemTime::now(),
    )
    .await
    .unwrap();
    let (status, reply) = send(&case, request, TlsProfile::Default).await;
    assert_present(&case, status, &reply, "/embedding");
    assert!(
        reply["inputTextTokenCount"].is_u64(),
        "{case}: no token count: {reply}"
    );
}

/// [协调方按推荐裁定 2026-12-07：ruling 202] The Responses call of a Foundry project agent: the
/// body without `model` and with `agent_reference`, posted to the project's
/// `/openai/v1/responses` with an Entra token of scope `https://ai.azure.com/.default`; the answer
/// carries the output and the token usage the call is billed by.
#[tokio::test]
async fn azure_ai_agents_responses() {
    let case = litellm_test_suite::test_id!();
    let Some(env) = live::require(
        &case,
        &[
            "LITELLM_TEST_AZURE_AI_AGENTS_PROJECT_ENDPOINT",
            "LITELLM_TEST_AZURE_AI_AGENTS_TOKEN",
            "LITELLM_TEST_AZURE_AI_AGENTS_AGENT_NAME",
        ],
    )
    .unwrap() else {
        return;
    };
    let url = format!(
        "{}/openai/v1/responses",
        env["LITELLM_TEST_AZURE_AI_AGENTS_PROJECT_ENDPOINT"].trim_end_matches('/')
    );
    let auth = bearer(&env["LITELLM_TEST_AZURE_AI_AGENTS_TOKEN"]);
    let agent = &env["LITELLM_TEST_AZURE_AI_AGENTS_AGENT_NAME"];
    let body = json!({
        "input": [{"type": "message", "role": "user", "content": PROMPT}],
        "agent_reference": {"type": "agent_reference", "name": agent}
    });
    let request = post_json(&url, &[("authorization", auth.as_str())], &body);
    let (status, reply) = send(&case, request, TlsProfile::Default).await;
    assert_present(&case, status, &reply, "/output");
    assert!(
        reply
            .pointer("/usage/input_tokens")
            .is_some_and(Value::is_u64),
        "{case}: no usage: {reply}"
    );
}

/// The variables `LITELLM_TEST_{prefix}_API_KEY` and `LITELLM_TEST_{prefix}_{model}` and one
/// Bearer-keyed JSON POST of `body` (built from the model) to `url`; `None` when the case is
/// skipped. The endpoints of [协调方按推荐裁定 2026-12-07：ruling 189] below use it.
async fn keyed_post(
    case: &str,
    prefix: &str,
    model: &str,
    url: &str,
    body: impl FnOnce(&str) -> Value,
) -> Option<(http::StatusCode, Value)> {
    let key_var = format!("LITELLM_TEST_{prefix}_API_KEY");
    let model_var = format!("LITELLM_TEST_{prefix}_{model}");
    let env = live::require(case, &[key_var.as_str(), model_var.as_str()]).unwrap()?;
    let auth = bearer(&env[&key_var]);
    let request = post_json(
        url,
        &[("authorization", auth.as_str())],
        &body(&env[&model_var]),
    );
    Some(send(case, request, TlsProfile::Default).await)
}

/// An OpenAI-shaped embeddings answer with a vector and the input count the gateway bills.
fn assert_embedded(case: &str, status: http::StatusCode, reply: &Value) {
    assert_present(case, status, reply, "/data/0/embedding");
    assert!(
        reply
            .pointer("/usage/prompt_tokens")
            .and_then(Value::as_u64)
            .is_some(),
        "{case}: no input count: {reply}"
    );
}

/// The OpenAI embeddings body the compat specs send.
fn embeddings_body(model: &str) -> Value {
    json!({"model": model, "input": [PROMPT]})
}

/// An OpenAI text completion answer with text and the token counts the gateway bills.
fn assert_completed(case: &str, status: http::StatusCode, reply: &Value) {
    assert_answered(case, status, reply, "/choices/0/text");
    assert!(
        reply.pointer("/usage/prompt_tokens").is_some()
            && reply.pointer("/usage/completion_tokens").is_some(),
        "{case}: no token counts: {reply}"
    );
}

fn completion_body(model: &str) -> Value {
    json!({"model": model, "prompt": PROMPT, "max_tokens": 16})
}

#[tokio::test]
async fn cometapi_embeddings() {
    let case = litellm_test_suite::test_id!();
    let url = "https://api.cometapi.com/v1/embeddings";
    let Some((status, reply)) =
        keyed_post(&case, "COMETAPI", "EMBEDDING_MODEL", url, embeddings_body).await
    else {
        return;
    };
    assert_embedded(&case, status, &reply);
}

#[tokio::test]
async fn dashscope_embeddings() {
    let case = litellm_test_suite::test_id!();
    let url = "https://dashscope-intl.aliyuncs.com/compatible-mode/v1/embeddings";
    let Some((status, reply)) =
        keyed_post(&case, "DASHSCOPE", "EMBEDDING_MODEL", url, embeddings_body).await
    else {
        return;
    };
    assert_embedded(&case, status, &reply);
}

#[tokio::test]
async fn qwen_ai_platform_embeddings() {
    let case = litellm_test_suite::test_id!();
    let url = "https://cn-beijing.maas.qianwenaiapi.com/compatible-mode/v1/embeddings";
    let Some((status, reply)) = keyed_post(
        &case,
        "QWEN_AI_PLATFORM",
        "EMBEDDING_MODEL",
        url,
        embeddings_body,
    )
    .await
    else {
        return;
    };
    assert_embedded(&case, status, &reply);
}

#[tokio::test]
async fn qwencloud_embeddings() {
    let case = litellm_test_suite::test_id!();
    let url = "https://ap-southeast-1.maas.qwencloudapi.com/compatible-mode/v1/embeddings";
    let Some((status, reply)) =
        keyed_post(&case, "QWENCLOUD", "EMBEDDING_MODEL", url, embeddings_body).await
    else {
        return;
    };
    assert_embedded(&case, status, &reply);
}

#[tokio::test]
async fn edenai_embeddings() {
    let case = litellm_test_suite::test_id!();
    let url = "https://api.edenai.run/v3/embeddings";
    let Some((status, reply)) =
        keyed_post(&case, "EDENAI", "EMBEDDING_MODEL", url, embeddings_body).await
    else {
        return;
    };
    assert_embedded(&case, status, &reply);
}

#[tokio::test]
async fn nvidia_nim_embeddings() {
    let case = litellm_test_suite::test_id!();
    let url = "https://integrate.api.nvidia.com/v1/embeddings";
    let Some((status, reply)) = keyed_post(
        &case,
        "NVIDIA_NIM",
        "EMBEDDING_MODEL",
        url,
        |model| json!({"model": model, "input": [PROMPT], "input_type": "query"}),
    )
    .await
    else {
        return;
    };
    assert_embedded(&case, status, &reply);
}

#[tokio::test]
async fn openrouter_embeddings() {
    let case = litellm_test_suite::test_id!();
    let url = "https://openrouter.ai/api/v1/embeddings";
    let Some((status, reply)) =
        keyed_post(&case, "OPENROUTER", "EMBEDDING_MODEL", url, embeddings_body).await
    else {
        return;
    };
    assert_embedded(&case, status, &reply);
}

#[tokio::test]
async fn ovhcloud_embeddings() {
    let case = litellm_test_suite::test_id!();
    let url = "https://oai.endpoints.kepler.ai.cloud.ovh.net/v1/embeddings";
    let Some((status, reply)) =
        keyed_post(&case, "OVHCLOUD", "EMBEDDING_MODEL", url, embeddings_body).await
    else {
        return;
    };
    assert_embedded(&case, status, &reply);
}

#[tokio::test]
async fn sambanova_embeddings() {
    let case = litellm_test_suite::test_id!();
    let url = "https://api.sambanova.ai/v1/embeddings";
    let Some((status, reply)) =
        keyed_post(&case, "SAMBANOVA", "EMBEDDING_MODEL", url, embeddings_body).await
    else {
        return;
    };
    assert_embedded(&case, status, &reply);
}

#[tokio::test]
async fn volcengine_embeddings() {
    let case = litellm_test_suite::test_id!();
    let url = "https://ark.cn-beijing.volces.com/api/v3/embeddings";
    let Some((status, reply)) =
        keyed_post(&case, "VOLCENGINE", "EMBEDDING_MODEL", url, embeddings_body).await
    else {
        return;
    };
    assert_embedded(&case, status, &reply);
}

#[tokio::test]
async fn lambda_ai_text_completion() {
    let case = litellm_test_suite::test_id!();
    let url = "https://api.lambda.ai/v1/completions";
    let Some((status, reply)) =
        keyed_post(&case, "LAMBDA_AI", "COMPLETION_MODEL", url, completion_body).await
    else {
        return;
    };
    assert_completed(&case, status, &reply);
}

#[tokio::test]
async fn meta_llama_text_completion() {
    let case = litellm_test_suite::test_id!();
    let url = "https://api.meta.ai/v1/completions";
    let Some((status, reply)) = keyed_post(
        &case,
        "META_LLAMA",
        "COMPLETION_MODEL",
        url,
        completion_body,
    )
    .await
    else {
        return;
    };
    assert_completed(&case, status, &reply);
}

#[tokio::test]
async fn nano_gpt_text_completion() {
    let case = litellm_test_suite::test_id!();
    let url = "https://api.nano-gpt.com/api/v1/completions";
    let Some((status, reply)) =
        keyed_post(&case, "NANO_GPT", "COMPLETION_MODEL", url, completion_body).await
    else {
        return;
    };
    assert_completed(&case, status, &reply);
}

#[tokio::test]
async fn v0_text_completion() {
    let case = litellm_test_suite::test_id!();
    let url = "https://api.v0.dev/v1/completions";
    let Some((status, reply)) = keyed_post(
        &case,
        "V0",
        "COMPLETION_MODEL",
        url,
        |model| json!({"model": model, "prompt": PROMPT}),
    )
    .await
    else {
        return;
    };
    assert_completed(&case, status, &reply);
}

#[tokio::test]
async fn wandb_text_completion() {
    let case = litellm_test_suite::test_id!();
    let url = "https://api.inference.wandb.ai/v1/completions";
    let Some((status, reply)) =
        keyed_post(&case, "WANDB", "COMPLETION_MODEL", url, completion_body).await
    else {
        return;
    };
    assert_completed(&case, status, &reply);
}

/// llamafile runs on the user's own machine: the case takes its base, which must be reachable on
/// the public internet (the live client is public-only), and sends no key, as the spec allows.
#[tokio::test]
async fn llamafile_text_completion() {
    let case = litellm_test_suite::test_id!();
    let Some(env) = live::require(
        &case,
        &[
            "LITELLM_TEST_LLAMAFILE_BASE",
            "LITELLM_TEST_LLAMAFILE_MODEL",
        ],
    )
    .unwrap() else {
        return;
    };
    let url = format!(
        "{}/completions",
        env["LITELLM_TEST_LLAMAFILE_BASE"].trim_end_matches('/')
    );
    let request = post_json(
        &url,
        &[],
        &completion_body(&env["LITELLM_TEST_LLAMAFILE_MODEL"]),
    );
    let (status, reply) = send(&case, request, TlsProfile::Default).await;
    assert_completed(&case, status, &reply);
}

/// Xinference runs on the user's own server: the case takes its base, which must be reachable on
/// the public internet (the live client is public-only), and the key only when the server's auth
/// system is on.
#[tokio::test]
async fn xinference_image_generation() {
    let case = litellm_test_suite::test_id!();
    let Some(env) = live::require(
        &case,
        &[
            "LITELLM_TEST_XINFERENCE_BASE",
            "LITELLM_TEST_XINFERENCE_IMAGE_MODEL",
        ],
    )
    .unwrap() else {
        return;
    };
    let url = format!(
        "{}/images/generations",
        env["LITELLM_TEST_XINFERENCE_BASE"].trim_end_matches('/')
    );
    let auth = live::optional("LITELLM_TEST_XINFERENCE_API_KEY")
        .unwrap()
        .map(|key| bearer(&key));
    let headers: Vec<(&str, &str)> = auth
        .iter()
        .map(|auth| ("authorization", auth.as_str()))
        .collect();
    let body = json!({
        "model": env["LITELLM_TEST_XINFERENCE_IMAGE_MODEL"],
        "prompt": "a red circle",
        "n": 1,
        "response_format": "url",
    });
    let request = post_json(&url, &headers, &body);
    let (status, reply) = send(&case, request, TlsProfile::Default).await;
    assert_present(&case, status, &reply, "/data/0");
}

#[tokio::test]
async fn qwen_ai_platform_rerank() {
    let case = litellm_test_suite::test_id!();
    let url = "https://cn-beijing.maas.qianwenaiapi.com/compatible-api/v1/reranks";
    let body = |model: &str| json!({"model": model, "query": PROMPT, "documents": ["ok", "no"]});
    let Some((status, reply)) =
        keyed_post(&case, "QWEN_AI_PLATFORM", "RERANK_MODEL", url, body).await
    else {
        return;
    };
    assert_present(&case, status, &reply, "/results");
    assert!(
        reply
            .pointer("/usage/total_tokens")
            .and_then(Value::as_u64)
            .is_some(),
        "{case}: no billed tokens: {reply}"
    );
}

#[tokio::test]
async fn qwen_ai_platform_image_generation() {
    let case = litellm_test_suite::test_id!();
    let url = "https://cn-beijing.maas.qianwenaiapi.com/api/v1/services/aigc/multimodal-generation/generation";
    let body = |model: &str| {
        json!({
            "model": model,
            "input": {"messages": [{"role": "user", "content": [{"text": "a red circle"}]}]},
            "parameters": {"n": 1},
        })
    };
    let Some((status, reply)) =
        keyed_post(&case, "QWEN_AI_PLATFORM", "IMAGE_MODEL", url, body).await
    else {
        return;
    };
    assert_present(
        &case,
        status,
        &reply,
        "/output/choices/0/message/content/0/image",
    );
}

/// The task is created with the async header and read once at the task path; the case does not
/// wait for the clip.
#[tokio::test]
async fn qwen_ai_platform_video() {
    let case = litellm_test_suite::test_id!();
    let Some(env) = live::require(
        &case,
        &[
            "LITELLM_TEST_QWEN_AI_PLATFORM_API_KEY",
            "LITELLM_TEST_QWEN_AI_PLATFORM_VIDEO_MODEL",
        ],
    )
    .unwrap() else {
        return;
    };
    let auth = bearer(&env["LITELLM_TEST_QWEN_AI_PLATFORM_API_KEY"]);
    let body = json!({
        "model": env["LITELLM_TEST_QWEN_AI_PLATFORM_VIDEO_MODEL"],
        "input": {"prompt": "a red circle rolling"},
        "parameters": {"duration": 5},
    });
    let request = post_json(
        "https://cn-beijing.maas.qianwenaiapi.com/api/v1/services/aigc/video-generation/video-synthesis",
        &[
            ("authorization", auth.as_str()),
            ("x-dashscope-async", "enable"),
        ],
        &body,
    );
    let (status, reply) = send(&case, request, TlsProfile::Default).await;
    assert_present(&case, status, &reply, "/output/task_id");
    let task = reply["output"]["task_id"].as_str().unwrap();
    let poll = http::Request::get(format!(
        "https://cn-beijing.maas.qianwenaiapi.com/api/v1/tasks/{task}"
    ))
    .header("authorization", auth.as_str())
    .body(Bytes::new())
    .unwrap();
    let (status, reply) = send(&case, poll, TlsProfile::Default).await;
    assert_present(&case, status, &reply, "/output/task_status");
}

#[tokio::test]
async fn qwencloud_rerank() {
    let case = litellm_test_suite::test_id!();
    let url = "https://ap-southeast-1.maas.qwencloudapi.com/compatible-api/v1/reranks";
    let body = |model: &str| json!({"model": model, "query": PROMPT, "documents": ["ok", "no"]});
    let Some((status, reply)) = keyed_post(&case, "QWENCLOUD", "RERANK_MODEL", url, body).await
    else {
        return;
    };
    assert_present(&case, status, &reply, "/results");
    assert!(
        reply
            .pointer("/usage/total_tokens")
            .and_then(Value::as_u64)
            .is_some(),
        "{case}: no billed tokens: {reply}"
    );
}

#[tokio::test]
async fn qwencloud_image_generation() {
    let case = litellm_test_suite::test_id!();
    let url = "https://ap-southeast-1.maas.qwencloudapi.com/api/v1/services/aigc/multimodal-generation/generation";
    let body = |model: &str| {
        json!({
            "model": model,
            "input": {"messages": [{"role": "user", "content": [{"text": "a red circle"}]}]},
            "parameters": {"n": 1},
        })
    };
    let Some((status, reply)) = keyed_post(&case, "QWENCLOUD", "IMAGE_MODEL", url, body).await
    else {
        return;
    };
    assert_present(
        &case,
        status,
        &reply,
        "/output/choices/0/message/content/0/image",
    );
}

/// The task is created with the async header and read once at the task path; the case does not
/// wait for the clip.
#[tokio::test]
async fn qwencloud_video() {
    let case = litellm_test_suite::test_id!();
    let Some(env) = live::require(
        &case,
        &[
            "LITELLM_TEST_QWENCLOUD_API_KEY",
            "LITELLM_TEST_QWENCLOUD_VIDEO_MODEL",
        ],
    )
    .unwrap() else {
        return;
    };
    let auth = bearer(&env["LITELLM_TEST_QWENCLOUD_API_KEY"]);
    let body = json!({
        "model": env["LITELLM_TEST_QWENCLOUD_VIDEO_MODEL"],
        "input": {"prompt": "a red circle rolling"},
        "parameters": {"duration": 5},
    });
    let request = post_json(
        "https://ap-southeast-1.maas.qwencloudapi.com/api/v1/services/aigc/video-generation/video-synthesis",
        &[
            ("authorization", auth.as_str()),
            ("x-dashscope-async", "enable"),
        ],
        &body,
    );
    let (status, reply) = send(&case, request, TlsProfile::Default).await;
    assert_present(&case, status, &reply, "/output/task_id");
    let task = reply["output"]["task_id"].as_str().unwrap();
    let poll = http::Request::get(format!(
        "https://ap-southeast-1.maas.qwencloudapi.com/api/v1/tasks/{task}"
    ))
    .header("authorization", auth.as_str())
    .body(Bytes::new())
    .unwrap();
    let (status, reply) = send(&case, poll, TlsProfile::Default).await;
    assert_present(&case, status, &reply, "/output/task_status");
}

/// Hugging Face feature extraction ([协调方按推荐裁定 2026-12-07：ruling 195]): the body the
/// huggingface hook sends at the router's pipeline URL answers one float vector per input.
#[tokio::test]
async fn huggingface_embeddings() {
    let case = litellm_test_suite::test_id!();
    let Some(env) = live::require(
        &case,
        &[
            "LITELLM_TEST_HUGGINGFACE_API_KEY",
            "LITELLM_TEST_HUGGINGFACE_EMBEDDING_MODEL",
        ],
    )
    .unwrap() else {
        return;
    };
    let model = &env["LITELLM_TEST_HUGGINGFACE_EMBEDDING_MODEL"];
    let auth = bearer(&env["LITELLM_TEST_HUGGINGFACE_API_KEY"]);
    let url =
        format!("https://router.huggingface.co/hf-inference/pipeline/feature-extraction/{model}");
    let body = json!({"model": model, "inputs": [PROMPT, "no"]});
    let request = post_json(&url, &[("authorization", auth.as_str())], &body);
    let (status, reply) = send(&case, request, TlsProfile::Default).await;
    assert_present(&case, status, &reply, "/1/0");
    assert!(
        reply
            .as_array()
            .is_some_and(|vectors| vectors.len() == 2 && vectors.iter().all(|v| v[0].is_number())),
        "{case}: one float vector per input: {reply}"
    );
}

/// anthropic_text ([用户裁定 2026-12-08：ruling 223]): the legacy `POST /v1/complete` body the
/// adapter sends (the `anthropic_pt` prompt, `max_tokens_to_sample`) answers a `completion` and a
/// `stop_reason` and no token counts, which the gateway counts itself.
#[tokio::test]
async fn anthropic_text_complete() {
    let case = litellm_test_suite::test_id!();
    let Some(env) = live::require(
        &case,
        &[
            "LITELLM_TEST_ANTHROPIC_API_KEY",
            "LITELLM_TEST_ANTHROPIC_TEXT_MODEL",
        ],
    )
    .unwrap() else {
        return;
    };
    let body = json!({
        "model": env["LITELLM_TEST_ANTHROPIC_TEXT_MODEL"],
        "prompt": format!("\n\nHuman: {PROMPT}\n\nAssistant: "),
        "max_tokens_to_sample": 16,
    });
    let request = post_json(
        "https://api.anthropic.com/v1/complete",
        &[
            ("x-api-key", env["LITELLM_TEST_ANTHROPIC_API_KEY"].as_str()),
            ("anthropic-version", ANTHROPIC_VERSION),
        ],
        &body,
    );
    let (status, reply) = send(&case, request, TlsProfile::Default).await;
    assert_present(&case, status, &reply, "/completion");
    assert!(
        reply["stop_reason"].is_string(),
        "{case}: the answer names its stop: {reply}"
    );
}

/// bing_grounding ([协调方按推荐裁定 2026-12-08：ruling 220]): the Foundry Responses call the adapter
/// sends, the `bing_grounding` tool of the project's connection on the project's model deployment,
/// answers a completed response whose text cites the pages it grounds on and reports its tokens.
#[tokio::test]
async fn bing_grounding_search() {
    let case = litellm_test_suite::test_id!();
    let Some(env) = live::require(
        &case,
        &[
            "LITELLM_TEST_BING_GROUNDING_PROJECT_ENDPOINT",
            "LITELLM_TEST_BING_GROUNDING_API_KEY",
            "LITELLM_TEST_BING_GROUNDING_MODEL",
            "LITELLM_TEST_BING_GROUNDING_CONNECTION_ID",
        ],
    )
    .unwrap() else {
        return;
    };
    let body = json!({
        "model": env["LITELLM_TEST_BING_GROUNDING_MODEL"],
        "input": PROMPT,
        "tools": [{"type": "bing_grounding", "bing_grounding": {"search_configurations": [
            {"project_connection_id": env["LITELLM_TEST_BING_GROUNDING_CONNECTION_ID"], "count": 3}
        ]}}],
        "max_output_tokens": 4096,
        "max_tool_calls": 1,
        "parallel_tool_calls": false,
    });
    let url = format!(
        "{}/openai/v1/responses",
        env["LITELLM_TEST_BING_GROUNDING_PROJECT_ENDPOINT"].trim_end_matches('/')
    );
    let request = post_json(
        &url,
        &[(
            "api-key",
            env["LITELLM_TEST_BING_GROUNDING_API_KEY"].as_str(),
        )],
        &body,
    );
    let (status, reply) = send(&case, request, TlsProfile::Default).await;
    assert_present(&case, status, &reply, "/output");
    assert_eq!(reply["status"], "completed", "{case}: {reply}");
    assert!(
        reply["usage"]["input_tokens"].is_u64() && reply["usage"]["output_tokens"].is_u64(),
        "{case}: the answer reports its tokens: {reply}"
    );
}

/// One BytePlus call with `key`: a 200 that reports both token counts named by `counts`.
async fn byteplus_post(
    case: &str,
    key: &str,
    path: &str,
    body: &Value,
    counts: [&str; 2],
) -> Value {
    let auth = bearer(key);
    let url = format!("{BYTEPLUS_BASE}{path}");
    let request = post_json(&url, &[("authorization", auth.as_str())], body);
    let (status, reply) = send(case, request, TlsProfile::Default).await;
    assert_eq!(status, http::StatusCode::OK, "{case}: {reply}");
    for count in counts {
        token_count(case, &reply, count);
    }
    reply
}

/// The token count the answer holds at `pointer`.
fn token_count(case: &str, reply: &Value, pointer: &str) -> u64 {
    reply
        .pointer(pointer)
        .and_then(Value::as_u64)
        .unwrap_or_else(|| panic!("{case}: no token count at {pointer}: {reply}"))
}

/// Audio sent twice, so that the second call reads it from the cache: the gateway takes
/// `audio_tokens` to hold the cached audio as well, which the vendor pages do not say.
#[tokio::test]
async fn byteplus_chat() {
    let case = litellm_test_suite::test_id!();
    let key = "LITELLM_TEST_BYTEPLUS_API_KEY";
    // A model the catalog prices audio input for (seed-2-0-lite or seed-2-0-mini).
    let model = "LITELLM_TEST_BYTEPLUS_AUDIO_MODEL";
    let Some(env) = live::require(&case, &[key, model]).unwrap() else {
        return;
    };
    // A minute of silence, long enough to be cached. The leading text differs on every run, so
    // that the first call cannot hit what an earlier run left in the cache.
    let audio = base64::Engine::encode(
        &base64::engine::general_purpose::STANDARD,
        silent_wav(480_000),
    );
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let body = json!({
        "model": env[model],
        "max_completion_tokens": 64,
        "thinking": {"type": "disabled"},
        "messages": [{"role": "user", "content": [
            {"type": "text", "text": format!("Recording {nonce}.")},
            {"type": "input_audio", "input_audio": {"data": audio, "format": "wav"}},
            {"type": "text", "text": PROMPT}
        ]}]
    });
    let path = "/chat/completions";
    let first = byteplus_post(&case, &env[key], path, &body, CHAT_COUNTS).await;
    let second = byteplus_post(&case, &env[key], path, &body, CHAT_COUNTS).await;
    assert_answered(
        &case,
        http::StatusCode::OK,
        &second,
        "/choices/0/message/content",
    );
    let audio_pointer = "/usage/prompt_tokens_details/audio_tokens";
    let heard = token_count(&case, &first, audio_pointer);
    assert!(heard > 0, "{case}: no audio tokens: {first}");
    let audio_tokens = token_count(&case, &second, audio_pointer);
    let cached = token_count(&case, &second, "/usage/prompt_tokens_details/cached_tokens");
    let audio_cached = token_count(
        &case,
        &second,
        "/usage/prompt_tokens_details/audio_cached_tokens",
    );
    let prompt = token_count(&case, &second, "/usage/prompt_tokens");
    assert!(audio_cached > 0, "{case}: no cached audio: {second}");
    assert_eq!(
        audio_tokens, heard,
        "{case}: audio_tokens leaves out the cached audio: {second}"
    );
    // The split the gateway bills by: no part may be negative.
    assert!(
        audio_cached <= audio_tokens
            && audio_cached <= cached
            && cached + (audio_tokens - audio_cached) <= prompt,
        "{case}: the input counts contradict each other: {second}"
    );
}

/// A video with a sound track on a model the catalog has no audio price for: audio tokens in the
/// answer would make the gateway charge the whole reservation and hold the deployment.
#[tokio::test]
async fn byteplus_chat_video_sound() {
    let case = litellm_test_suite::test_id!();
    let key = "LITELLM_TEST_BYTEPLUS_API_KEY";
    // An https address of a short video with clearly audible speech: a silent one passes without
    // testing anything.
    let video = "LITELLM_TEST_BYTEPLUS_VIDEO_URL";
    let Some(env) = live::require(&case, &[key, video]).unwrap() else {
        return;
    };
    let body = json!({
        "model": "seed-2-0-pro-260328",
        "max_completion_tokens": 64,
        "messages": [{"role": "user", "content": [
            {"type": "video_url", "video_url": {"url": env[video]}},
            {"type": "text", "text": PROMPT}
        ]}]
    });
    let reply = byteplus_post(&case, &env[key], "/chat/completions", &body, CHAT_COUNTS).await;
    let audio = reply
        .pointer("/usage/prompt_tokens_details/audio_tokens")
        .and_then(Value::as_u64);
    assert!(
        audio.is_none_or(|tokens| tokens == 0),
        "{case}: audio tokens without an audio price: {reply}"
    );
}

/// The vendor's field table gives the output cap the range [1, 65536] and a default of 131072 for
/// DeepSeek V4.1 Flash: the gateway sends 131072 when a request names no cap.
#[tokio::test]
async fn byteplus_chat_output_cap() {
    let case = litellm_test_suite::test_id!();
    let key = "LITELLM_TEST_BYTEPLUS_API_KEY";
    let Some(env) = live::require(&case, &[key]).unwrap() else {
        return;
    };
    for model in BYTEPLUS_FLASH_MODELS {
        let chat = json!({
            "model": model,
            "max_completion_tokens": 131_072,
            "messages": [{"role": "user", "content": PROMPT}]
        });
        let reply = byteplus_post(&case, &env[key], "/chat/completions", &chat, CHAT_COUNTS).await;
        assert_answered(
            &case,
            http::StatusCode::OK,
            &reply,
            "/choices/0/message/content",
        );
        let responses = json!({
            "model": model, "input": PROMPT, "store": false, "max_output_tokens": 131_072
        });
        let counts = ["/usage/input_tokens", "/usage/output_tokens"];
        let reply = byteplus_post(&case, &env[key], "/responses", &responses, counts).await;
        assert_present(&case, http::StatusCode::OK, &reply, "/output");
    }
}

/// A generation, an edit of its picture by the model only the price page names, and a refused
/// request, whose top-level error code the gateway drops. An answer with status 200 and no image
/// at all cannot be provoked and stays unchecked.
#[tokio::test]
async fn byteplus_images() {
    let case = litellm_test_suite::test_id!();
    let key = "LITELLM_TEST_BYTEPLUS_API_KEY";
    // A model that renders 1K and takes `output_format`: Seedream 5.5, 5.0 Pro or 5.0 Flash (5.0
    // Lite and 4.5 have no 1K tier).
    let model = "LITELLM_TEST_BYTEPLUS_IMAGE_MODEL";
    let Some(env) = live::require(&case, &[key, model]).unwrap() else {
        return;
    };
    let auth = bearer(&env[key]);
    let headers = [("authorization", auth.as_str())];
    let url = format!("{BYTEPLUS_BASE}/images/generations");
    let generation = json!({
        "model": env[model],
        "prompt": "A red circle on a white background",
        // A 1K JPEG keeps the inlined answer below the 1 MiB `send` reads.
        "size": "1K",
        "output_format": "jpeg",
        "response_format": "b64_json",
        "watermark": false
    });
    let request = post_json(&url, &headers, &generation);
    let (status, made) = send(&case, request, TlsProfile::Default).await;
    assert_present(&case, status, &made, "/data/0/b64_json");
    assert_eq!(
        token_count(&case, &made, "/usage/generated_images"),
        1,
        "{case}: {made}"
    );

    let picture = made["data"][0]["b64_json"].as_str().unwrap();
    // The gateway sends the images as an array, a single one too.
    let edit = json!({
        "model": "seededit-3-0-i2i-250628",
        "prompt": "Make the circle blue",
        "image": [format!("data:image/jpeg;base64,{picture}")]
    });
    let request = post_json(&url, &headers, &edit);
    let (status, edited) = send(&case, request, TlsProfile::Default).await;
    assert_present(&case, status, &edited, "/data/0/url");
    assert_eq!(
        token_count(&case, &edited, "/usage/generated_images"),
        1,
        "{case}: {edited}"
    );

    let refused = json!({"model": env[model], "prompt": PROMPT, "size": "1x1"});
    let request = post_json(&url, &headers, &refused);
    let (status, reply) = send(&case, request, TlsProfile::Default).await;
    assert!(status.is_client_error(), "{case}: {status}: {reply}");
    assert!(
        reply.pointer("/error/code").is_some_and(Value::is_string),
        "{case}: no error code: {reply}"
    );
}

#[tokio::test]
async fn tencent_embeddings() {
    let case = litellm_test_suite::test_id!();
    let url = format!("{TENCENT_BASE}/embeddings");
    let body = |model: &str| json!({"model": model, "input": [PROMPT], "encoding_format": "float"});
    let Some((status, reply)) = keyed_post(&case, "TENCENT", "EMBEDDING_MODEL", &url, body).await
    else {
        return;
    };
    assert_embedded(&case, status, &reply);
    assert!(
        reply
            .pointer("/data/0/embedding/0")
            .is_some_and(Value::is_f64),
        "{case}: the vector is not floats: {reply}"
    );
}

/// Rerank on a workspace host, where the gateway posts to the root of the deployment's host.
#[tokio::test]
async fn dashscope_workspace_rerank() {
    let case = litellm_test_suite::test_id!();
    let key = "LITELLM_TEST_DASHSCOPE_API_KEY";
    // The base a workspace deployment writes:
    // https://{WorkspaceId}.{region}.maas.aliyuncs.com/compatible-mode/v1
    let base = "LITELLM_TEST_DASHSCOPE_WORKSPACE_BASE";
    let model = "LITELLM_TEST_DASHSCOPE_RERANK_MODEL";
    let Some(env) = live::require(&case, &[key, base, model]).unwrap() else {
        return;
    };
    let url = Url::parse(&env[base])
        .unwrap()
        .join("/compatible-api/v1/reranks")
        .unwrap();
    let auth = bearer(&env[key]);
    let body = json!({"model": env[model], "query": PROMPT, "documents": ["ok", "no"]});
    let request = post_json(url.as_str(), &[("authorization", auth.as_str())], &body);
    let (status, reply) = send(&case, request, TlsProfile::Default).await;
    assert_present(&case, status, &reply, "/results");
    token_count(&case, &reply, "/usage/total_tokens");
}
