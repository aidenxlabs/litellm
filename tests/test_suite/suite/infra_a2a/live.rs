//! A2A agents and the agent-platform bridges against real services (design §8.23.7, plan P9 live
//! table "A2A 真实 agent"): a real A2A agent's card and one `message/send`, and one question through
//! the LangGraph, Databricks agent and Bedrock AgentCore bridges, each over the production outbound
//! client with public addresses only. Without the variables a case is skipped and recorded in
//! `skipped.tsv`; each is a debt in `docs/parity/live_debts.toml` until it runs.

use std::sync::Arc;
use std::time::Duration;

use litellm_infra_a2a::{
    A2aLimits, AgentCoreBridge, DatabricksAgentBridge, HttpA2aClient, LanggraphBridge,
};
use litellm_infra_cloud_auth::aws::{AwsAuth, AwsAuthConfig};
use litellm_infra_http::{HttpClients, HttpConfig};
use litellm_infra_providers_aws::sigv4::SigV4Signer;
use litellm_ports::a2a::{
    A2aClient, AgentBackend, AgentBridge, BridgeBackend, BridgeCredential, BridgeRequest, RpcCall,
};
use litellm_ports::platform::NetworkScope;
use litellm_ports::provider::AwsCredentials;
use litellm_test_suite::live;
use litellm_util::secret::SecretValue;
use serde_json::{Map, Value, json};
use ulid::Ulid;
use url::Url;

const QUESTION: &str = "Reply with one short sentence: what is the capital of France?";
const TIMEOUT: Duration = Duration::from_secs(120);

/// No private range is allowed: a registered agent is reached at public addresses only.
fn client() -> Arc<HttpA2aClient> {
    let clients = HttpClients::new(HttpConfig::default()).unwrap();
    Arc::new(HttpA2aClient::new(
        Arc::new(clients),
        Vec::new(),
        A2aLimits::default(),
    ))
}

fn bridge_backend(url: Option<&str>, credential: BridgeCredential) -> BridgeBackend {
    BridgeBackend {
        url: url.map(|url| Url::parse(url).unwrap()),
        network: NetworkScope::PublicOnly,
        headers: Vec::new(),
        credential,
        timeout: TIMEOUT,
        binding: "live-agent".to_owned(),
    }
}

fn bearer(token: &str) -> BridgeCredential {
    BridgeCredential::Header {
        name: "authorization".to_owned(),
        value: SecretValue::new(format!("Bearer {token}")),
    }
}

/// Asks the bridge one question and asserts that the platform answered text.
async fn answers(
    bridge: &dyn AgentBridge,
    backend: &BridgeBackend,
    params: &Value,
    session: Option<&str>,
) {
    let params: Map<String, Value> = params.as_object().cloned().unwrap_or_default();
    let request_id = Ulid::new().to_string();
    let reply = bridge
        .call(BridgeRequest {
            backend,
            params: &params,
            text: QUESTION,
            session,
            request_id: &request_id,
        })
        .await
        .unwrap();
    assert!(
        !reply.text.trim().is_empty(),
        "the platform answered without text"
    );
}

/// A registered A2A agent: its card is fetched from the registered URL and one `message/send` is
/// sent to the endpoint the card names, which must stay inside the registered origin.
#[tokio::test]
async fn a2a_agent_card_and_message_send_answer_from_a_real_agent() {
    let case = litellm_test_suite::test_id!();
    let Some(env) = live::require(&case, &["LITELLM_TEST_A2A_AGENT_URL"]).unwrap() else {
        return;
    };
    let headers = live::optional("LITELLM_TEST_A2A_AGENT_TOKEN")
        .unwrap()
        .map(|token| {
            vec![(
                "authorization".to_owned(),
                SecretValue::new(format!("Bearer {token}")),
            )]
        })
        .unwrap_or_default();
    let agent = AgentBackend {
        url: Url::parse(&env["LITELLM_TEST_A2A_AGENT_URL"]).unwrap(),
        network: NetworkScope::PublicOnly,
        headers,
        timeout: TIMEOUT,
        binding: "live-agent".to_owned(),
    };
    let client = client();
    let card = client.fetch_card(&agent).await.unwrap();
    assert!(
        card["name"].as_str().is_some_and(|name| !name.is_empty()),
        "the card names the agent"
    );
    let endpoint = card["url"]
        .as_str()
        .map(|url| Url::parse(url).unwrap())
        .unwrap_or_else(|| agent.url.clone());
    let answer = client
        .send(
            &agent,
            &endpoint,
            &RpcCall {
                id: json!(1),
                method: "message/send".to_owned(),
                params: json!({"message": {
                    "role": "user",
                    "messageId": Ulid::new().to_string(),
                    "parts": [{"kind": "text", "text": QUESTION}],
                }}),
            },
        )
        .await
        .unwrap();
    assert_eq!(answer["jsonrpc"], "2.0");
    assert!(
        answer.get("result").is_some(),
        "the agent answered a result, not an error: {answer}"
    );
}

/// A LangGraph Platform deployment: the registered assistant runs and its last AI message is read.
#[tokio::test]
async fn langgraph_bridge_answers_from_a_real_deployment() {
    let case = litellm_test_suite::test_id!();
    let vars = [
        "LITELLM_TEST_A2A_LANGGRAPH_URL",
        "LITELLM_TEST_A2A_LANGGRAPH_API_KEY",
        "LITELLM_TEST_A2A_LANGGRAPH_ASSISTANT_ID",
    ];
    let Some(env) = live::require(&case, &vars).unwrap() else {
        return;
    };
    let credential = BridgeCredential::Header {
        name: "x-api-key".to_owned(),
        value: SecretValue::new(env[vars[1]].clone()),
    };
    answers(
        &LanggraphBridge::new(client()),
        &bridge_backend(Some(&env[vars[0]]), credential),
        &json!({"assistant_id": env[vars[2]]}),
        None,
    )
    .await;
}

/// A Databricks agent serving endpoint: the workspace URL, a token (a personal access token or the
/// OAuth M2M token of a service principal) and the endpoint name.
#[tokio::test]
async fn databricks_agent_bridge_answers_from_a_real_serving_endpoint() {
    let case = litellm_test_suite::test_id!();
    let vars = [
        "LITELLM_TEST_A2A_DATABRICKS_WORKSPACE_URL",
        "LITELLM_TEST_A2A_DATABRICKS_TOKEN",
        "LITELLM_TEST_A2A_DATABRICKS_ENDPOINT",
    ];
    let Some(env) = live::require(&case, &vars).unwrap() else {
        return;
    };
    let workspace = format!("{}/", env[vars[0]].trim_end_matches('/'));
    answers(
        &DatabricksAgentBridge::new(client()),
        &bridge_backend(Some(&workspace), bearer(&env[vars[1]])),
        &json!({"endpoint": env[vars[2]]}),
        None,
    )
    .await;
}

/// A Bedrock AgentCore runtime: the request is signed with static keys for the runtime's region,
/// the address is composed from the runtime ARN and the session is the length AWS asks for.
#[tokio::test]
async fn agentcore_bridge_answers_from_a_real_runtime() {
    let case = litellm_test_suite::test_id!();
    let vars = [
        "LITELLM_TEST_A2A_AGENTCORE_RUNTIME_ARN",
        "LITELLM_TEST_AWS_REGION",
        "LITELLM_TEST_AWS_ACCESS_KEY_ID",
        "LITELLM_TEST_AWS_SECRET_ACCESS_KEY",
    ];
    let Some(env) = live::require(&case, &vars).unwrap() else {
        return;
    };
    let auth = AwsAuth::new(AwsAuthConfig {
        region: env[vars[1]].clone(),
        static_keys: Some((
            env[vars[2]].clone(),
            SecretValue::new(env[vars[3]].clone()),
            None,
        )),
        role_arn: None,
        external_id: None,
    })
    .unwrap();
    let signer: Arc<dyn AwsCredentials> = Arc::new(SigV4Signer::new(Arc::new(auth)));
    let session = format!("litellm-live-session-{}", Ulid::new());
    answers(
        &AgentCoreBridge::new(client()),
        &bridge_backend(None, BridgeCredential::AwsSigV4(signer)),
        &json!({"runtime_arn": env[vars[0]]}),
        Some(&session),
    )
    .await;
}
