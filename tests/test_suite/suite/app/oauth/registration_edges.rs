//! Client registration and lookup when the client store fails (design §8.10.12): a client name
//! with control characters is invalid metadata, a store that cannot answer is
//! `temporarily_unavailable`, and a failed last-used update is only logged.

use std::sync::Arc;

use jiff::Timestamp;
use litellm_app::oauth::OAuthErrorKind;
use litellm_app::oauth::registration::RegistrationService;
use litellm_domain::oauth::client::RegistrationRequest;

use super::support::{Ids, MemClients, MemFlows, NoFetch, REDIRECT, Registration, rig};

fn service(clients: &MemClients) -> Registration {
    RegistrationService::new(
        clients.clone(),
        MemFlows::default(),
        Arc::new(NoFetch),
        Arc::new(Ids),
        Arc::clone(&rig().cfg),
    )
}

fn named(name: Option<&str>) -> RegistrationRequest {
    RegistrationRequest {
        redirect_uris: vec![REDIRECT.to_owned()],
        client_name: name.map(str::to_owned),
        software_id: None,
    }
}

#[tokio::test]
async fn a_client_name_with_control_characters_is_invalid_client_metadata() {
    let clients = MemClients::default();
    let error = service(&clients)
        .register(named(Some("bell\u{7}client")))
        .await
        .unwrap_err();
    assert_eq!(error.kind, OAuthErrorKind::InvalidClientMetadata);
}

#[tokio::test]
async fn a_client_store_outage_is_temporarily_unavailable_and_a_failed_touch_is_only_logged() {
    let clients = MemClients::default();
    let service = service(&clients);
    let registered = service.register(named(Some("Edge Client"))).await.unwrap();
    let wire = registered.client_id.to_string();
    let record = service.resolve_client(&wire).await.unwrap();
    assert_eq!(record.name.as_deref(), Some("Edge Client"));
    service.touch(&record, Timestamp::now()).await;

    clients.fail("touch_used");
    service.touch(&record, Timestamp::now()).await;
    assert_eq!(service.resolve_client(&wire).await.unwrap(), record);

    clients.fail("get");
    assert_eq!(
        service.resolve_client(&wire).await.unwrap_err().kind,
        OAuthErrorKind::TemporarilyUnavailable
    );
    clients.fail("create");
    assert_eq!(
        service.register(named(None)).await.unwrap_err().kind,
        OAuthErrorKind::TemporarilyUnavailable
    );
}
