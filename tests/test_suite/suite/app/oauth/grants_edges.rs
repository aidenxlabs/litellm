//! Grant families when the grant store fails, and introspection of live tokens (design §8.10.12
//! "令牌与撤销"): every store failure is answered `temporarily_unavailable` (an outage never reads
//! as a missing or revoked grant), a live access token and the current refresh token introspect as
//! active for their own user, and a credential other than a bearer token is no gateway token.

use std::collections::BTreeSet;
use std::sync::Arc;

use litellm_app::auth::{AuthError, Credentials};
use litellm_app::identity::api_auth::AdminTokens;
use litellm_app::identity::sessions::LogoutHook;
use litellm_app::mcp::session::McpAdmission;
use litellm_app::oauth::OAuthErrorKind;
use litellm_app::oauth::grants::{NewGrant, RevokeGrantsOnLogout};
use litellm_app::oauth::registration::ClientRecord;
use litellm_domain::ids::{OAuthClientId, UserId};
use litellm_domain::mcp::session::RouteScope;
use litellm_domain::oauth::grant::GrantKind;
use litellm_domain::oauth::scope::{OAuthScope, audience_for};
use litellm_util::secret::SecretValue;
use ulid::Ulid;
use url::Url;

use super::admission::{admission, gateway, issue, mcp};
use super::support::{BASE, Rig, rig};

const CLIENT_WIRE_ID: &str = "client-edges";

fn client_record() -> ClientRecord {
    ClientRecord {
        wire_id: CLIENT_WIRE_ID.to_owned(),
        id: OAuthClientId::new(Ulid::new()),
        redirect_uris: Vec::new(),
        name: None,
    }
}

fn new_grant<'a>(rig: &Rig, user: UserId, client: &'a ClientRecord) -> NewGrant<'a> {
    NewGrant {
        user,
        client,
        team: rig.team,
        key: None,
        kind: GrantKind::Mcp,
        scopes: BTreeSet::from([OAuthScope::Mcp]),
        audience: audience_for(&RouteScope::Aggregate, &Url::parse(BASE).unwrap()).unwrap(),
    }
}

#[tokio::test]
async fn every_grant_store_failure_is_temporarily_unavailable_and_revokes_nothing() {
    let rig = rig();
    let user = UserId::new(Ulid::new());
    let client = client_record();
    let issued = rig
        .grants
        .issue(new_grant(&rig, user, &client))
        .await
        .unwrap();
    let unavailable = OAuthErrorKind::TemporarilyUnavailable;

    rig.grants_repo.fail("rotate");
    let rotate = rig
        .grants
        .refresh(&issued.refresh_token, &client)
        .await
        .unwrap_err();
    assert_eq!(rotate.kind, unavailable);

    rig.grants_repo.fail("revoke_for_user");
    assert_eq!(
        rig.grants.revoke_for_user(user).await.unwrap_err().kind,
        unavailable
    );
    // A logout whose revocation fails is logged; the grant stands.
    RevokeGrantsOnLogout(Arc::clone(&rig.grants))
        .logged_out(user)
        .await;
    assert!(rig.grants.is_active(issued.grant).await.unwrap());

    rig.grants_repo.fail("revoke_family");
    assert_eq!(
        rig.grants
            .revoke_family(issued.grant)
            .await
            .unwrap_err()
            .kind,
        unavailable
    );

    rig.grants_repo.fail("get_by_hash");
    assert_eq!(
        rig.grants
            .refresh(&issued.refresh_token, &client)
            .await
            .unwrap_err()
            .kind,
        unavailable
    );
    assert_eq!(
        rig.grants
            .revoke_token(&issued.refresh_token)
            .await
            .unwrap_err()
            .kind,
        unavailable
    );
    assert_eq!(
        rig.grants
            .introspect(&SecretValue::new("not-a-gateway-token"), Some(user), false)
            .await
            .unwrap_err()
            .kind,
        unavailable
    );

    rig.grants_repo.fail("get");
    assert_eq!(
        rig.grants.is_active(issued.grant).await.unwrap_err().kind,
        unavailable
    );
    assert_eq!(
        rig.grants.load(issued.grant).await.unwrap_err().kind,
        unavailable
    );
    assert_eq!(
        rig.grants
            .introspect(&issued.access_token, Some(user), false)
            .await
            .unwrap_err()
            .kind,
        unavailable
    );
    assert_eq!(
        admission(&rig)
            .admit(&gateway(&issued.access_token), &RouteScope::Aggregate)
            .await
            .err(),
        Some(AuthError::Unavailable),
        "an unreadable grant is an outage at the MCP routes, never an unknown token"
    );

    rig.grants_repo.fail("create");
    assert_eq!(
        rig.grants
            .issue(new_grant(&rig, user, &client))
            .await
            .unwrap_err()
            .kind,
        unavailable
    );
}

#[tokio::test]
async fn a_live_access_token_and_the_current_refresh_token_introspect_as_active_for_their_user() {
    let rig = rig();
    let user = UserId::new(Ulid::new());
    let client = client_record();
    let issued = rig
        .grants
        .issue(new_grant(&rig, user, &client))
        .await
        .unwrap();

    let access = rig
        .grants
        .introspect(&issued.access_token, Some(user), false)
        .await
        .unwrap();
    assert!(access.active);
    assert_eq!(access.sub, Some(user));
    assert_eq!(access.client_id.as_deref(), Some(CLIENT_WIRE_ID));
    assert_eq!(access.scope.as_deref(), Some("mcp"));
    assert!(access.exp.is_some());

    let refresh = rig
        .grants
        .introspect(&issued.refresh_token, Some(user), false)
        .await
        .unwrap();
    assert!(refresh.active);
    assert_eq!(refresh.sub, Some(user));
    assert_eq!(refresh.client_id, Some(client.id.to_string()));
    assert_eq!(refresh.scope.as_deref(), Some("mcp"));
    assert!(refresh.exp.is_some());

    // Once rotated, the presented refresh token is retired and only its successor is active.
    let rotated = rig
        .grants
        .refresh(&issued.refresh_token, &client)
        .await
        .unwrap();
    let retired = rig
        .grants
        .introspect(&issued.refresh_token, Some(user), false)
        .await
        .unwrap();
    assert!(!retired.active);
    assert_eq!(retired.sub, None);
    let current = rig
        .grants
        .introspect(&rotated.refresh_token, Some(user), false)
        .await
        .unwrap();
    assert!(current.active);
    assert_eq!(current.sub, Some(user));
}

#[tokio::test]
async fn a_credential_other_than_a_bearer_token_is_no_gateway_admin_token() {
    let rig = rig();
    let admission = admission(&rig);
    let key = Credentials::XApiKey(SecretValue::new("sk-not-a-gateway-token"));
    assert!(!admission.recognizes(&key));
    assert_eq!(
        admission.select(&key).await.err(),
        Some(AuthError::Unauthenticated)
    );
    let issued = issue(&rig, None, mcp(), &RouteScope::Aggregate).await;
    assert!(admission.recognizes(&Credentials::Bearer(issued.tokens.access_token)));
}
