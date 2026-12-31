//! The xai realtime session ([协调方按推荐裁定 2026-12-07：ruling 176]): the OpenAI realtime wire at
//! the xai base URL, joined to the compat `xai` adapter, as the Python reference
//! `litellm/llms/xai/realtime/handler.py` dials it (`{base}/realtime`, `Authorization: Bearer`,
//! no `OpenAI-Beta` header; baseline `636344b11e8~1`, read 2026-12-07, not recorded against the
//! vendor). The upstream is a scripted socket; the live case is `e2e::xai_realtime_live` in the
//! live debt register. The window billing (seconds and messages) is the session engine's, checked
//! in `app::session::realtime`.

use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use litellm_domain::router::UpstreamErrorClass;
use litellm_infra_http::ws::HttpSocketDialer;
use litellm_infra_http::{SystemResolver, UrlPolicy};
use litellm_infra_providers_openai::realtime::{WIRE_REALTIME_PROVIDERS, joined};
use litellm_ports::provider::{ProviderId, ProviderPorts, ProviderRegistry, ResolvedCredentials};
use litellm_ports::session::{
    ClientFrameBytes, RealtimeProvider, SessionOpen, SocketDialer, UpstreamEvent,
};
use litellm_test_suite::live;
use litellm_util::secret::SecretValue;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use super::p5_assembly::{builtin_specs, compat_deps};
use super::wire::{SECRET, ScriptedDialer, Target, bearer, header, socket};

const XAI: &str = "xai";
const SPEC_BASE: &str = "https://api.grok.com/v1";
const MODEL: &str = "grok-voice-3.0";

fn ports(dialer: Arc<dyn SocketDialer>) -> Vec<ProviderPorts> {
    joined(
        litellm_infra_providers_compat::all(&compat_deps(), &builtin_specs()).unwrap(),
        &dialer,
    )
}

fn realtime(dialer: Arc<dyn SocketDialer>) -> Arc<dyn RealtimeProvider> {
    ports(dialer)
        .into_iter()
        .find(|port| port.provider().id().0 == XAI)
        .and_then(|port| port.families.realtime)
        .unwrap()
}

fn open() -> SessionOpen {
    SessionOpen {
        query: vec![
            ("model".to_owned(), "the-clients-group".to_owned()),
            ("intent".to_owned(), "transcription".to_owned()),
        ],
        max_response_output_tokens: None,
        cancel: CancellationToken::new(),
    }
}

#[test]
fn xai_realtime_port_joins_the_compat_adapter_and_no_other_provider() {
    assert_eq!(WIRE_REALTIME_PROVIDERS, [XAI]);
    let registry = ProviderRegistry::new(ports(ScriptedDialer::with(Err(
        litellm_ports::passthrough::UpstreamFault {
            kind: litellm_ports::passthrough::FaultKind::Connect,
            sent: false,
        },
    ))))
    .unwrap();
    let xai = registry.get(&ProviderId(XAI.to_owned())).unwrap();
    assert!(xai.families.realtime.is_some());
    assert!(xai.chat.is_some(), "the compat adapter keeps the chat port");
    let others: Vec<_> = registry
        .ids()
        .filter(|id| id.0 != XAI)
        .filter(|id| {
            registry
                .get(id)
                .is_some_and(|port| port.families.realtime.is_some())
        })
        .collect();
    assert!(others.is_empty(), "{others:?}");
}

#[tokio::test]
async fn xai_realtime_dials_the_openai_wire_at_the_xai_base_with_the_bearer_key_only() {
    let (upstream, _) = socket(Vec::new());
    let dialer = ScriptedDialer::with(Ok(upstream));
    let target = Target::new(XAI, SPEC_BASE, MODEL);
    realtime(dialer.clone())
        .connect(&target.view(), &bearer(), open())
        .await
        .unwrap();
    let dialed = dialer.dialed();
    let request = dialed.first().unwrap();
    assert_eq!(request.url.scheme(), "wss");
    assert_eq!(request.url.host_str(), Some("api.grok.com"));
    assert_eq!(request.url.path(), "/v1/realtime");
    let query: Vec<(String, String)> = request
        .url
        .query_pairs()
        .map(|(name, value)| (name.into_owned(), value.into_owned()))
        .collect();
    assert_eq!(
        query,
        [
            ("model".to_owned(), MODEL.to_owned()),
            ("intent".to_owned(), "transcription".to_owned()),
        ],
        "the deployment's model, never the client's"
    );
    assert_eq!(request.headers.injected.len(), 1, "no OpenAI-Beta header");
    assert_eq!(request.headers.injected[0].0, "authorization");
    assert_eq!(
        request.headers.injected[0].1.expose(),
        format!("Bearer {SECRET}")
    );
    assert!(request.headers.forwarded.is_empty());
    assert!(request.credential_query.is_none());
}

#[tokio::test]
async fn xai_realtime_refuses_a_credential_that_is_not_the_provider_key_before_dialing() {
    for credentials in [
        ResolvedCredentials::AzureAd(SecretValue::new("ad-token")),
        ResolvedCredentials::GcpToken(SecretValue::new("gcp-token")),
        ResolvedCredentials::None,
    ] {
        let (upstream, _) = socket(Vec::new());
        let dialer = ScriptedDialer::with(Ok(upstream));
        let target = Target::new(XAI, SPEC_BASE, MODEL);
        let Err(error) = realtime(dialer.clone())
            .connect(&target.view(), &credentials, open())
            .await
        else {
            panic!("a foreign credential was dialed");
        };
        assert_eq!(error.class, UpstreamErrorClass::Auth);
        assert!(!error.sent);
        assert!(dialer.dialed().is_empty(), "nothing was dialed");
    }
}

#[tokio::test]
async fn xai_realtime_on_a_plain_http_base_dials_ws_and_on_another_scheme_is_refused() {
    let (upstream, _) = socket(Vec::new());
    let dialer = ScriptedDialer::with(Ok(upstream));
    let target = Target::new(XAI, "http://127.0.0.1:9/v1/", MODEL);
    realtime(dialer.clone())
        .connect(&target.view(), &bearer(), open())
        .await
        .unwrap();
    let dialed = dialer.dialed();
    assert_eq!(dialed[0].url.scheme(), "ws");
    assert_eq!(dialed[0].url.path(), "/v1/realtime");
    let target = Target::new(XAI, "ftp://api.grok.com/v1", MODEL);
    let dialer = ScriptedDialer::with(Ok(socket(Vec::new()).0));
    let Err(error) = realtime(dialer.clone())
        .connect(&target.view(), &bearer(), open())
        .await
    else {
        panic!("an ftp base was dialed");
    };
    assert_eq!(error.class, UpstreamErrorClass::Server);
    assert!(dialer.dialed().is_empty());
}

/// Live: one push-to-talk text turn on a real xai voice session through the real dialer, ended by
/// the vendor's `response.done`. Skipped without the key and model (live debt register).
#[tokio::test]
async fn xai_realtime_live_text_turn_ends_with_response_done() {
    let case = litellm_test_suite::test_id!();
    let Some(env) = live::require(
        &case,
        &[
            "LITELLM_TEST_XAI_API_KEY",
            "LITELLM_TEST_XAI_REALTIME_MODEL",
        ],
    )
    .unwrap() else {
        return;
    };
    let dialer: Arc<dyn SocketDialer> = Arc::new(
        HttpSocketDialer::new(
            Arc::new(SystemResolver),
            UrlPolicy::public_only(),
            Duration::from_secs(10),
            litellm_infra_http::EgressRules::default(),
        )
        .unwrap(),
    );
    let target = Target::new(XAI, SPEC_BASE, &env["LITELLM_TEST_XAI_REALTIME_MODEL"]);
    let creds = header(
        "authorization",
        &format!("Bearer {}", env["LITELLM_TEST_XAI_API_KEY"]),
    );
    let mut session = realtime(dialer)
        .connect(&target.view(), &creds, open())
        .await
        .unwrap();
    for frame in [
        json!({"type": "session.update", "session": {"turn_detection": null, "modalities": ["text"]}}),
        json!({"type": "conversation.item.create", "item": {"type": "message", "role": "user", "content": [{"type": "input_text", "text": "Reply with the single word: ok"}]}}),
        json!({"type": "response.create"}),
    ] {
        session
            .sink
            .send(ClientFrameBytes(Bytes::from(frame.to_string())))
            .await
            .unwrap();
    }
    let done = tokio::time::timeout(Duration::from_secs(60), async {
        while let Some(event) = session.events.next().await {
            let UpstreamEvent::Event(event) = event.unwrap() else {
                continue;
            };
            let value: Value = serde_json::to_value(&*event).unwrap();
            if value["type"] == "response.done" {
                return Some(value);
            }
        }
        None
    })
    .await
    .unwrap();
    assert!(
        done.is_some(),
        "{case}: the session ended before response.done"
    );
    session.close().await;
}
