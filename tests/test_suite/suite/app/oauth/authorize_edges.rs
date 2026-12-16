//! The authorization endpoint's refusals and the connection flow over every route kind (design
//! §8.10.12): a request without its client or redirect URI, a response type other than `code`, a
//! resource that contradicts the route, scopes that grant nothing, a flow past its time to live, a
//! flow with too many open upstream authorizations, and upstream authorizations that fail to start
//! or to complete.

use std::sync::Arc;
use std::time::Duration;

use litellm_app::OsSecretRng;
use litellm_app::oauth::OAuthErrorKind;
use litellm_app::oauth::authorize::{
    AuthorizeFailure, AuthorizeRequest, AuthorizeService, AuthorizeStep, ResourceAuth,
    ResourceDirectory, TeamChoice, UpstreamAuthError, UpstreamResult,
};
use litellm_domain::ids::{McpServerId, TeamId, UserId};
use litellm_domain::mcp::session::RouteScope;
use litellm_ports::sessions::FlowKind;
use litellm_util::secret::SecretValue;
use ulid::Ulid;

use super::flows::{register, request};
use super::support::{MemFlows, REDIRECT, Registration, Rig, Teams, Upstream, rig, shared_keys};

/// Serves every route to everyone, so the connection flow of a proxy or toolset route is parked.
struct EveryRoute;

impl ResourceDirectory for EveryRoute {
    fn exists(&self, _: &RouteScope, _: &[TeamId]) -> bool {
        true
    }

    fn public(&self, _: &RouteScope) -> bool {
        true
    }

    fn auth(&self, _: &RouteScope) -> ResourceAuth {
        ResourceAuth::Gateway
    }
}

type EveryRouteService = AuthorizeService<Registration, MemFlows, Teams, Upstream, EveryRoute>;

fn every_route_service(rig: &Rig) -> EveryRouteService {
    AuthorizeService::new(
        Arc::clone(&rig.registration),
        rig.flows.clone(),
        Teams(vec![TeamChoice {
            id: rig.team,
            name: "core".to_owned(),
        }]),
        rig.upstream.clone(),
        EveryRoute,
        shared_keys(),
        Arc::new(OsSecretRng),
        Arc::new(rig.clock.clone()),
        Arc::clone(&rig.cfg),
    )
}

fn handle_of(outcome: Result<AuthorizeStep, AuthorizeFailure>) -> SecretValue {
    match outcome {
        Ok(AuthorizeStep::Flow { handle }) => handle,
        Ok(AuthorizeStep::NeedsLogin) => panic!("a signed in user gets a flow, not the login"),
        Ok(AuthorizeStep::Upstream { to }) => panic!("a flow was expected, not a redirect to {to}"),
        Err(failure) => panic!("a flow was expected, got {failure:?}"),
    }
}

fn redirected(outcome: Result<AuthorizeStep, AuthorizeFailure>) -> String {
    match outcome {
        Err(AuthorizeFailure::Redirect(to)) => to,
        Err(AuthorizeFailure::Page(error)) => {
            panic!("a redirect was expected, got the page {error:?}")
        }
        Ok(_) => panic!("the request was not refused"),
    }
}

fn state_of(started: &url::Url) -> String {
    started
        .query_pairs()
        .find(|(name, _)| name == "state")
        .map(|(_, value)| value.into_owned())
        .expect("an upstream authorization url carries its state")
}

#[tokio::test]
async fn a_request_without_client_id_or_redirect_uri_is_an_error_page_never_a_redirect() {
    let rig = rig();
    let client = register(&rig).await;
    let user = Some(UserId::new(Ulid::new()));
    let no_client = AuthorizeRequest {
        client_id: None,
        ..request(&client)
    };
    let no_redirect = AuthorizeRequest {
        redirect_uri: None,
        ..request(&client)
    };
    for req in [no_client, no_redirect] {
        match rig.authorize.start(req, user).await {
            Err(AuthorizeFailure::Page(error)) => {
                assert_eq!(error.kind, OAuthErrorKind::InvalidRequest);
            }
            Err(AuthorizeFailure::Redirect(to)) => panic!("redirected to {to}"),
            Ok(_) => panic!("the request was accepted"),
        }
    }
    assert_eq!(rig.flows.holds(FlowKind::OAuthFlow), 0);
}

#[tokio::test]
async fn a_response_type_other_than_code_goes_back_to_the_client_as_unauthorized_client() {
    let rig = rig();
    let client = register(&rig).await;
    let req = AuthorizeRequest {
        response_type: Some("token".to_owned()),
        ..request(&client)
    };
    let to = redirected(
        rig.authorize
            .start(req, Some(UserId::new(Ulid::new())))
            .await,
    );
    assert!(to.starts_with(REDIRECT), "{to}");
    assert!(to.contains("error=unauthorized_client"), "{to}");
    assert!(to.contains("state=client-state"), "{to}");
    assert_eq!(rig.flows.holds(FlowKind::OAuthFlow), 0);
}

#[tokio::test]
async fn a_resource_naming_another_server_than_the_route_is_invalid_target() {
    let rig = rig();
    let client = register(&rig).await;
    let req = AuthorizeRequest {
        route: RouteScope::Server("files".to_owned()),
        resource: Some("https://gw.example.test/ops/mcp".to_owned()),
        ..request(&client)
    };
    let to = redirected(
        rig.authorize
            .start(req, Some(UserId::new(Ulid::new())))
            .await,
    );
    assert!(to.contains("error=invalid_target"), "{to}");
    assert_eq!(rig.flows.holds(FlowKind::OAuthFlow), 0);
}

#[tokio::test]
async fn requested_scopes_of_which_none_may_be_granted_are_invalid_scope() {
    let rig = rig();
    let client = register(&rig).await;
    let req = AuthorizeRequest {
        scope: Some("litellm:llm".to_owned()),
        ..request(&client)
    };
    let to = redirected(
        rig.authorize
            .start(req, Some(UserId::new(Ulid::new())))
            .await,
    );
    assert!(to.contains("error=invalid_scope"), "{to}");
    assert_eq!(rig.flows.holds(FlowKind::OAuthFlow), 0);
}

#[tokio::test]
async fn a_proxy_toolset_or_server_flow_shows_its_page_and_connects_its_servers() {
    let rig = rig();
    let client = register(&rig).await;
    let user = UserId::new(Ulid::new());
    let server = McpServerId::new(Ulid::new());
    rig.upstream.needs.lock().unwrap().push(server);
    let service = every_route_service(&rig);
    let proxy = AuthorizeRequest {
        route: RouteScope::Proxy,
        ..request(&client)
    };
    let toolset = AuthorizeRequest {
        resource: Some("https://gw.example.test/toolset/kit/mcp".to_owned()),
        ..request(&client)
    };
    let files = AuthorizeRequest {
        route: RouteScope::Server("files".to_owned()),
        ..request(&client)
    };
    for req in [proxy, toolset, files] {
        let route = req.route.clone();
        let handle = handle_of(service.start(req, Some(user)).await);
        let page = service.flow_page(&handle, user).await.unwrap();
        assert_eq!(page.client_name, "Test Client", "{route:?}");
        assert_eq!(page.redirect_uri, REDIRECT, "{route:?}");
        assert_eq!(page.scopes, vec!["mcp".to_owned()], "{route:?}");
        assert_eq!(
            page.servers.iter().map(|s| s.id).collect::<Vec<_>>(),
            vec![server],
            "{route:?}"
        );
        assert_eq!(page.teams.len(), 1, "{route:?}");
        let started = service.connect(&handle, user, server).await.unwrap();
        assert_eq!(started.host_str(), Some("idp.example.test"), "{route:?}");
    }
    assert_eq!(rig.upstream.started.lock().unwrap().len(), 3);
}

#[tokio::test]
async fn a_flow_past_its_time_to_live_has_ended_while_the_store_still_holds_it() {
    let rig = rig();
    let client = register(&rig).await;
    let user = UserId::new(Ulid::new());
    let handle = handle_of(rig.authorize.start(request(&client), Some(user)).await);
    rig.clock.advance(rig.cfg.flow_ttl + Duration::from_secs(1));
    assert_eq!(rig.flows.holds(FlowKind::OAuthFlow), 1);
    let error = rig.authorize.flow_page(&handle, user).await.unwrap_err();
    assert_eq!(error.kind, OAuthErrorKind::AccessDenied);
    assert_eq!(error.description, "the authorization flow has ended");
}

#[tokio::test]
async fn a_flow_holds_at_most_32_open_upstream_authorizations() {
    let rig = rig();
    let client = register(&rig).await;
    let user = UserId::new(Ulid::new());
    let server = McpServerId::new(Ulid::new());
    rig.upstream.needs.lock().unwrap().push(server);
    let handle = handle_of(rig.authorize.start(request(&client), Some(user)).await);
    for _ in 0..32 {
        rig.authorize.connect(&handle, user, server).await.unwrap();
    }
    let error = rig
        .authorize
        .connect(&handle, user, server)
        .await
        .unwrap_err();
    assert_eq!(error.kind, OAuthErrorKind::InvalidRequest);
    assert_eq!(
        error.description,
        "too many upstream authorizations are open"
    );
    assert_eq!(rig.upstream.started.lock().unwrap().len(), 32);
}

#[tokio::test]
async fn an_upstream_authorization_that_cannot_start_is_refused_by_its_cause() {
    let rig = rig();
    let client = register(&rig).await;
    let user = UserId::new(Ulid::new());
    let server = McpServerId::new(Ulid::new());
    rig.upstream.needs.lock().unwrap().push(server);
    let handle = handle_of(rig.authorize.start(request(&client), Some(user)).await);
    for (refusal, kind) in [
        (UpstreamAuthError::Unknown, OAuthErrorKind::AccessDenied),
        (UpstreamAuthError::Failed, OAuthErrorKind::AccessDenied),
        (UpstreamAuthError::Revoked, OAuthErrorKind::AccessDenied),
        (
            UpstreamAuthError::Unavailable,
            OAuthErrorKind::TemporarilyUnavailable,
        ),
    ] {
        *rig.upstream.refuse_flow.lock().unwrap() = Some(refusal);
        let error = rig
            .authorize
            .connect(&handle, user, server)
            .await
            .unwrap_err();
        assert_eq!(error.kind, kind, "{refusal:?}");
    }
    assert!(rig.upstream.started.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_failed_or_denied_upstream_callback_leaves_the_server_unconnected() {
    let rig = rig();
    let client = register(&rig).await;
    let user = UserId::new(Ulid::new());
    let server = McpServerId::new(Ulid::new());
    rig.upstream.needs.lock().unwrap().push(server);
    let handle = handle_of(rig.authorize.start(request(&client), Some(user)).await);
    let state = state_of(&rig.authorize.connect(&handle, user, server).await.unwrap());
    for (refusal, kind) in [
        (
            UpstreamAuthError::Unavailable,
            OAuthErrorKind::TemporarilyUnavailable,
        ),
        (UpstreamAuthError::Failed, OAuthErrorKind::AccessDenied),
    ] {
        *rig.upstream.refuse_flow.lock().unwrap() = Some(refusal);
        let error = rig
            .authorize
            .upstream_callback(
                &handle,
                Some(user),
                UpstreamResult::Code {
                    code: "c",
                    state: &state,
                    issuer: None,
                },
            )
            .await
            .unwrap_err();
        assert_eq!(error.kind, kind, "{refusal:?}");
    }
    *rig.upstream.refuse_flow.lock().unwrap() = None;
    rig.authorize
        .upstream_callback(
            &handle,
            Some(user),
            UpstreamResult::Denied { state: &state },
        )
        .await
        .unwrap();
    assert!(rig.upstream.completed.lock().unwrap().is_empty());
    let page = rig.authorize.flow_page(&handle, user).await.unwrap();
    assert_eq!(page.servers.len(), 1);
    assert!(!page.servers[0].connected);
    let replay = rig
        .authorize
        .upstream_callback(
            &handle,
            Some(user),
            UpstreamResult::Denied { state: &state },
        )
        .await
        .unwrap_err();
    assert_eq!(replay.kind, OAuthErrorKind::InvalidRequest);
}
