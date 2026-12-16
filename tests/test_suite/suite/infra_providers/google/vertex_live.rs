//! Gemini Live on Vertex AI ([协调方按推荐裁定 2026-12-07：ruling 178]): the one Live session of the
//! Google adapters dialed at the Vertex AI Live path with the deployment's access token, as the
//! Python reference `litellm/llms/vertex_ai/realtime/transformation.py` dials it (the
//! `LlmBidiService/BidiGenerateContent` path below the location's `aiplatform` host, `Bearer` token,
//! `x-goog-user-project`, the model's full resource name in `setup`; baseline `636344b11e8~1`, read
//! 2026-12-07, not recorded against the vendor). The upstream is a scripted socket; the live case
//! is in the live debt register.

use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use litellm_infra_http::ws::HttpSocketDialer;
use litellm_infra_http::{SystemResolver, UrlPolicy};
use litellm_infra_providers_google::vertex::VertexAdapter;
use litellm_ports::passthrough::SocketMessage;
use litellm_ports::session::{
    ClientFrameBytes, RealtimeProvider, SessionOpen, SocketDialer, UpstreamEvent,
};
use litellm_test_suite::live;

use super::{CLAUDE_MODEL, GEMINI_MODEL, TOKEN, Target, api_key, bearer, deps};
use crate::infra_providers::wire::{ScriptedDialer, socket};

const VERTEX_BASE: &str = "https://us-central1-aiplatform.googleapis.com";
const LIVE_PATH: &str = "/ws/google.cloud.aiplatform.v1.LlmBidiService/BidiGenerateContent";

fn open() -> SessionOpen {
    SessionOpen {
        query: vec![("model".to_owned(), "the-clients-group".to_owned())],
        max_response_output_tokens: None,
        cancel: tokio_util::sync::CancellationToken::new(),
    }
}

fn live_adapter(dialer: Arc<dyn SocketDialer>) -> VertexAdapter {
    VertexAdapter::new(deps()).with_live(dialer)
}

fn texts(sent: &[SocketMessage]) -> Vec<serde_json::Value> {
    sent.iter()
        .filter_map(|message| match message {
            SocketMessage::Text(text) => serde_json::from_str(text).ok(),
            SocketMessage::Binary(bytes) => serde_json::from_slice(bytes).ok(),
        })
        .collect()
}

#[test]
fn vertex_ports_serve_live_sessions_only_with_a_dialer() {
    assert!(
        VertexAdapter::new(deps())
            .ports()
            .families
            .realtime
            .is_none()
    );
    let dialer = ScriptedDialer::with(Ok(socket(Vec::new()).0));
    assert!(live_adapter(dialer).ports().families.realtime.is_some());
}

#[tokio::test]
async fn vertex_live_dials_the_aiplatform_live_path_with_the_access_token_and_project() {
    let dialer = ScriptedDialer::with(Ok(socket(Vec::new()).0));
    let target = Target::vertex(VERTEX_BASE, GEMINI_MODEL, &[]);
    live_adapter(dialer.clone())
        .connect(&target.view(), &bearer(), open())
        .await
        .unwrap();
    let dialed = dialer.dialed();
    let request = dialed.first().unwrap();
    assert_eq!(request.url.scheme(), "wss");
    assert_eq!(
        request.url.host_str(),
        Some("us-central1-aiplatform.googleapis.com")
    );
    assert_eq!(request.url.path(), LIVE_PATH);
    assert_eq!(
        request.url.query(),
        None,
        "the client's query never goes upstream"
    );
    let injected: Vec<(String, String)> = request
        .headers
        .injected
        .iter()
        .map(|(name, value)| (name.clone(), value.expose().to_owned()))
        .collect();
    assert_eq!(
        injected,
        [
            ("authorization".to_owned(), format!("Bearer {TOKEN}")),
            ("x-goog-user-project".to_owned(), "proj-1".to_owned()),
        ]
    );
    assert!(request.headers.forwarded.is_empty());
    assert!(request.credential_query.is_none());
}

#[tokio::test]
async fn vertex_live_pins_the_full_model_resource_on_the_client_setup() {
    let (upstream, sent) = socket(Vec::new());
    let dialer = ScriptedDialer::with(Ok(upstream));
    let target = Target::vertex(VERTEX_BASE, GEMINI_MODEL, &[]);
    let mut session = live_adapter(dialer)
        .connect(&target.view(), &bearer(), open())
        .await
        .unwrap();
    let setup = serde_json::json!({"setup": {"model": "models/a-model-the-client-chose"}});
    session
        .sink
        .send(ClientFrameBytes(Bytes::from(setup.to_string())))
        .await
        .unwrap();
    let frames = texts(&sent.lock().unwrap());
    assert_eq!(
        frames[0]["setup"]["model"],
        format!("projects/proj-1/locations/us-central1/publishers/google/models/{GEMINI_MODEL}")
    );
}

#[tokio::test]
async fn vertex_live_refuses_an_api_key_a_foreign_host_and_a_claude_model_before_dialing() {
    let cases = [
        (
            "an api key",
            Target::vertex(VERTEX_BASE, GEMINI_MODEL, &[]),
            api_key(),
        ),
        (
            "a host that is not Google's",
            Target::vertex("https://aiplatform.example.com", GEMINI_MODEL, &[]),
            bearer(),
        ),
        (
            "a Claude model",
            Target::vertex(VERTEX_BASE, CLAUDE_MODEL, &[]),
            bearer(),
        ),
        (
            "a location that is not a token",
            Target::vertex(VERTEX_BASE, GEMINI_MODEL, &[("location", "us central1")]),
            bearer(),
        ),
    ];
    for (name, target, credentials) in cases {
        let dialer = ScriptedDialer::with(Ok(socket(Vec::new()).0));
        let outcome = live_adapter(dialer.clone())
            .connect(&target.view(), &credentials, open())
            .await;
        let Err(error) = outcome else {
            panic!("{name}: the session was dialed");
        };
        assert!(!error.sent, "{name}");
        assert!(dialer.dialed().is_empty(), "{name}: nothing was dialed");
    }
}

/// Live: the Vertex AI Live endpoint answers a pinned `setup` with `setupComplete` under the
/// service account's token. Skipped without the service account, project, location and Live model.
#[tokio::test]
async fn vertex_live_live_setup_is_completed_by_the_vendor() {
    let case = litellm_test_suite::test_id!();
    let Some(vars) = live::require(
        &case,
        &[
            "LITELLM_TEST_GCP_SA_JSON_PATH",
            "LITELLM_TEST_VERTEX_PROJECT",
            "LITELLM_TEST_VERTEX_LOCATION",
            "LITELLM_TEST_VERTEX_LIVE_MODEL",
        ],
    )
    .unwrap() else {
        return;
    };
    let json = std::fs::read_to_string(&vars["LITELLM_TEST_GCP_SA_JSON_PATH"]).unwrap();
    let dialer: Arc<dyn SocketDialer> = Arc::new(
        HttpSocketDialer::new(
            Arc::new(SystemResolver),
            UrlPolicy::public_only(),
            Duration::from_secs(10),
            litellm_infra_http::EgressRules::default(),
        )
        .unwrap(),
    );
    let adapter = VertexAdapter::new(deps()).with_live(dialer);
    let creds = adapter
        .service_account_credentials(&litellm_util::secret::SecretValue::new(json))
        .await
        .unwrap();
    let location = vars["LITELLM_TEST_VERTEX_LOCATION"].clone();
    let base = if location == "global" {
        "https://aiplatform.googleapis.com".to_owned()
    } else {
        format!("https://{location}-aiplatform.googleapis.com")
    };
    let target = Target::vertex(
        &base,
        &vars["LITELLM_TEST_VERTEX_LIVE_MODEL"],
        &[
            ("project", vars["LITELLM_TEST_VERTEX_PROJECT"].as_str()),
            ("location", location.as_str()),
        ],
    );
    let mut session = adapter
        .connect(&target.view(), &creds, open())
        .await
        .unwrap();
    let setup = serde_json::json!({"setup": {"model": "pinned", "generationConfig": {"responseModalities": ["TEXT"]}}});
    session
        .sink
        .send(ClientFrameBytes(Bytes::from(setup.to_string())))
        .await
        .unwrap();
    let completed = tokio::time::timeout(Duration::from_secs(30), async {
        while let Some(event) = session.events.next().await {
            let UpstreamEvent::Event(event) = event.unwrap() else {
                continue;
            };
            let value = serde_json::to_value(&*event).unwrap();
            if value.get("setupComplete").is_some() {
                return true;
            }
        }
        false
    })
    .await
    .unwrap();
    assert!(completed, "{case}: no setupComplete");
    session.close().await;
}
