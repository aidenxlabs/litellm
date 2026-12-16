//! The authorization server facade (design §8.10.12): what `OAuthServer` hands to the device,
//! BYOK and grant services, a token exchange on a gateway without an identity exchange, and the
//! upstream callbacks of server drafts.

use std::sync::Arc;

use futures_util::future::BoxFuture;
use litellm_app::OsSecretRng;
use litellm_app::mcp::draft_oauth::DraftCallbacks;
use litellm_app::oauth::authorize::UpstreamResult;
use litellm_app::oauth::byok::{ByokRequest, ByokServers, ByokTarget};
use litellm_app::oauth::exchange::ClientAuth;
use litellm_app::oauth::{OAuthError, OAuthErrorKind, OAuthFlows, OAuthServer};
use litellm_domain::ids::{McpServerId, UserId};
use litellm_domain::oauth::pkce::challenge_s256;
use litellm_util::secret::SecretValue;
use ulid::Ulid;

use super::flows::register;
use super::support::{
    MemClients, MemFlows, MemGrants, NoFetch, REDIRECT, Resources, Rig, Teams, Upstream, rig,
    shared_keys,
};

/// No server takes a user key: the BYOK requests here are refused before a server is asked.
struct NoByokServers;

impl ByokServers for NoByokServers {
    async fn target(&self, _: UserId, _: McpServerId) -> Result<Option<ByokTarget>, OAuthError> {
        Ok(None)
    }

    async fn store_key(&self, _: UserId, _: McpServerId, _: SecretValue) -> Result<(), OAuthError> {
        Err(OAuthError::server_error())
    }
}

/// The relay of server drafts: a state that starts with `draft-` is one of its flows, and the
/// browser is sent back to the draft page with it.
struct Drafts;

impl DraftCallbacks for Drafts {
    fn callback<'a>(
        &'a self,
        _: UserId,
        result: UpstreamResult<'a>,
    ) -> BoxFuture<'a, Result<Option<String>, OAuthError>> {
        let state = match result {
            UpstreamResult::Code { state, .. } | UpstreamResult::Denied { state } => state,
        };
        Box::pin(async move {
            Ok(state
                .starts_with("draft-")
                .then(|| format!("https://gw.example.test/ui/drafts?state={state}")))
        })
    }
}

type Server =
    OAuthServer<MemClients, MemFlows, MemGrants, Teams, Upstream, Resources, NoByokServers>;

fn server(rig: &Rig) -> Server {
    OAuthServer::new(
        Arc::clone(&rig.cfg),
        Arc::clone(&rig.registration),
        Arc::clone(&rig.grants),
        rig.flows.clone(),
        Teams(Vec::new()),
        rig.upstream.clone(),
        Resources,
        NoByokServers,
        None,
        Arc::clone(&rig.keys) as Arc<dyn litellm_ports::oauth::EnvelopeJws>,
        shared_keys(),
        Arc::new(OsSecretRng),
        Arc::new(rig.clock.clone()),
        Arc::new(NoFetch),
        rig.keys.jwks().clone(),
    )
}

#[tokio::test]
async fn the_server_hands_device_byok_and_revocation_calls_to_its_services() {
    let rig = rig();
    let client = register(&rig).await;
    let server = server(&rig);
    let user = UserId::new(Ulid::new());

    assert_eq!(
        server
            .device_prompt(user, "nope")
            .await
            .err()
            .map(|e| e.kind),
        Some(OAuthErrorKind::InvalidGrant)
    );

    let unregistered = ByokRequest {
        server: McpServerId::new(Ulid::new()),
        client_id: client.clone(),
        redirect_uri: "http://127.0.0.1:7777/elsewhere".to_owned(),
        code_challenge: challenge_s256("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
        code_challenge_method: "S256".to_owned(),
        state: None,
    };
    assert_eq!(
        server
            .byok_check(user, &unregistered)
            .await
            .err()
            .map(|e| e.kind),
        Some(OAuthErrorKind::InvalidRedirectUri)
    );
    assert_eq!(
        server
            .byok_submit(user, &unregistered, SecretValue::new("user-key"))
            .await
            .err()
            .map(|e| e.kind),
        Some(OAuthErrorKind::InvalidRedirectUri)
    );
    assert_eq!(
        server
            .byok_token(
                &client,
                &SecretValue::new("never-issued-code"),
                Some(REDIRECT),
                None
            )
            .await
            .err()
            .map(|e| e.kind),
        Some(OAuthErrorKind::InvalidGrant)
    );

    assert_eq!(server.revoke_user_grants(user).await, Ok(0));
}

#[tokio::test]
async fn a_token_exchange_without_an_identity_exchange_is_an_unsupported_grant_type() {
    let rig = rig();
    let client = register(&rig).await;
    let refused = server(&rig)
        .token_exchange(
            ClientAuth {
                client_id: &client,
                secret: None,
            },
            &SecretValue::new("subject-token"),
            None,
            None,
        )
        .await
        .err();
    assert_eq!(
        refused.map(|e| e.kind),
        Some(OAuthErrorKind::UnsupportedGrantType)
    );
}

#[tokio::test]
async fn draft_callbacks_answer_the_upstream_callbacks_of_their_own_states_only() {
    let rig = rig();
    let user = UserId::new(Ulid::new());
    let without = server(&rig);
    assert_eq!(
        without
            .draft_callback(user, UpstreamResult::Denied { state: "draft-1" })
            .await,
        Ok(None)
    );
    let with = server(&rig).with_draft_callbacks(Arc::new(Drafts));
    assert_eq!(
        with.draft_callback(
            user,
            UpstreamResult::Code {
                code: "c",
                state: "draft-1",
                issuer: None
            }
        )
        .await,
        Ok(Some(
            "https://gw.example.test/ui/drafts?state=draft-1".to_owned()
        ))
    );
    assert_eq!(
        with.draft_callback(user, UpstreamResult::Denied { state: "flow-1" })
            .await,
        Ok(None)
    );
}
