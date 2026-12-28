//! The sign-in and account rows of appendix A.2 at the routes that serve them: `/login`,
//! `/v2/login`, `/v3/login`, `/scim/v2/placeholders` and `/scim/v2/placeholders/{user_id}/merge`,
//! `/sso/debug/login`, `/onboarding/get_token`. The legacy SSO CLI rows (g24) are checked by their
//! parity fixture.

use http::{Method, StatusCode};
use litellm_app::identity::onboarding::InviteRequest;
use litellm_domain::authz::Role;
use serde_json::{Value, json};

use super::admin_diagnostics::{add_oidc, debug_idp};
use super::admin_identity::{ADMIN_EMAIL, ADMIN_PASSWORD, AdminRig, code};
use super::onboarding::build_onboarding;
use super::{Base, Req, body_json, cookie_named, edge, header, set_cookies};
use crate::support::bounded;
use litellm_api_http::onboarding::{OnboardingState, router};

const SESSION_COOKIE: &str = "__Host-litellm_session";

fn login_body(password: &str) -> Value {
    json!({"email": ADMIN_EMAIL, "password": password})
}

#[tokio::test]
async fn local_login_signs_in_and_refuses_a_wrong_password() {
    bounded(async {
        let rig = AdminRig::new("legacy_login").await;
        rig.bootstrap().await;

        let ok = Req::post("/auth/v1/local/login")
            .json(&login_body(ADMIN_PASSWORD))
            .send(&rig.app)
            .await;
        assert_eq!(ok.status(), StatusCode::OK);
        let session = cookie_named(&ok, SESSION_COOKIE);
        assert!(session.has("HttpOnly") && session.has("Secure"));
        assert!(!cookie_named(&ok, "litellm_csrf").value.is_empty());

        let wrong = Req::post("/auth/v1/local/login")
            .json(&login_body("wrong-password-0123"))
            .send(&rig.app)
            .await;
        assert_eq!(wrong.status(), StatusCode::UNAUTHORIZED);
        assert!(set_cookies(&wrong).is_empty());
    })
    .await;
}

#[tokio::test]
async fn identity_links_are_listed_and_accounts_merge_once() {
    bounded(async {
        let rig = AdminRig::new("legacy_placeholders").await;
        rig.bootstrap().await;
        let from = rig
            .base
            .user_with_password("placeholder@example.test", super::PASSWORD)
            .await;
        let into = rig
            .base
            .user_with_password("real@example.test", super::PASSWORD)
            .await;

        let listed = rig
            .key(Method::GET, "/admin/v1/user-identities")
            .send(&rig.app)
            .await;
        assert_eq!(listed.status(), StatusCode::OK);
        assert_eq!(body_json(listed).await["items"], json!([]));

        let same = rig
            .key(Method::POST, "/admin/v1/user-identities/merge")
            .json(&json!({"from_user": from.to_string(), "into_user": from.to_string()}))
            .send(&rig.app)
            .await;
        assert!(same.status().is_client_error());

        let merged = rig
            .key(Method::POST, "/admin/v1/user-identities/merge")
            .json(&json!({"from_user": from.to_string(), "into_user": into.to_string()}))
            .send(&rig.app)
            .await;
        assert_eq!(merged.status(), StatusCode::OK);
        let report = body_json(merged).await;
        assert_eq!(report["identities"], json!(0));
        assert_eq!(report["keys"], json!(0));

        let again = rig
            .key(Method::POST, "/admin/v1/user-identities/merge")
            .json(&json!({"from_user": from.to_string(), "into_user": into.to_string()}))
            .send(&rig.app)
            .await;
        assert!(
            again.status().is_client_error(),
            "an absorbed (disabled) account cannot merge again"
        );
    })
    .await;
}

#[tokio::test]
async fn debug_login_starts_for_platform_admins_only() {
    bounded(async {
        let rig = AdminRig::new("legacy_debug_login").await;
        rig.bootstrap().await;
        let idp = debug_idp().await;
        let provider = add_oidc(&rig, &idp).await;
        let uri = format!("/admin/v1/identity-providers/{provider}/debug-login");

        let started = rig.key(Method::GET, &uri).send(&rig.app).await;
        assert_eq!(started.status(), StatusCode::OK);
        assert!(body_json(started).await["authorize_url"].as_str().is_some());

        let org_admin = rig.browser_with("org-admin@example.test", None, true).await;
        let refused = org_admin.get(&uri).send(&rig.app).await;
        assert_eq!(refused.status(), StatusCode::FORBIDDEN);
        assert_eq!(code(&body_json(refused).await), "forbidden");
    })
    .await;
}

#[tokio::test]
async fn onboarding_token_is_issued_for_a_known_link_only() {
    bounded(async {
        let base = Base::new("legacy_onboarding").await;
        let (onboarding, delivery) = build_onboarding(&base);
        let app = router(OnboardingState {
            onboarding: std::sync::Arc::clone(&onboarding),
            throttle: std::sync::Arc::new(base.gate()),
            edge: edge(&[], true, None),
        });
        onboarding
            .invite(
                &base.root,
                InviteRequest {
                    org: base.org,
                    team: Some(base.team),
                    email: "invited@example.test".to_owned(),
                    role: Role::Member,
                },
            )
            .await
            .unwrap();
        let link = delivery.link_to("invited@example.test");
        let invite = url::Url::parse(link.expose())
            .unwrap()
            .query_pairs()
            .find(|(key, _)| key == "invite")
            .unwrap()
            .1
            .into_owned();
        let uri = format!(
            "/onboarding/get_token?{}",
            url::form_urlencoded::Serializer::new(String::new())
                .append_pair("invite_link", &invite)
                .finish()
        );

        let got = Req::get(&uri).send(&app).await;
        assert_eq!(got.status(), StatusCode::OK);
        assert_eq!(header(&got, "cache-control").as_deref(), Some("no-store"));
        let body = body_json(got).await;
        assert!(body["token"].is_string() && body["login_url"].is_string());

        let missing = Req::get("/onboarding/get_token").send(&app).await;
        assert!(missing.status().is_client_error());
        let bogus = Req::get("/onboarding/get_token?invite_link=not-a-link")
            .send(&app)
            .await;
        assert!(bogus.status().is_client_error());
    })
    .await;
}

#[test]
fn legacy_sso_cli_route_parity() {
    super::admin_parity::check(&["g24-sso-cli"]);
}
