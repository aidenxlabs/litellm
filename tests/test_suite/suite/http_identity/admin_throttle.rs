//! The per-principal throttle on the management API, the lockout confirmation of the platform
//! allowlist and the route and allowlist a caller is judged on (plan P10 Task 6), over the
//! in-process router and real Redis.

use http::{Method, StatusCode};
use litellm_app::admin::throttle::AdminThrottleConfig;
use litellm_domain::authz::Role;
use serde_json::{Value, json};

use super::admin_identity::{AdminRig, Browser, code};
use super::{Req, body_json};

fn limits(read: u64, write: u64, expensive: u64) -> AdminThrottleConfig {
    AdminThrottleConfig {
        read_per_min: read,
        write_per_min: write,
        expensive_per_min: expensive,
        invitation_per_min: 100,
    }
}

async fn admin(rig: &AdminRig, email: &str) -> Browser {
    rig.browser_with(email, Some(Role::PlatformAdmin), false)
        .await
}

/// A write that is refused by the use case (the team does not exist) but counted by the throttle.
async fn counted_write(rig: &AdminRig, who: &Browser) -> StatusCode {
    who.write(
        Method::POST,
        "/admin/v1/teams/01JZZZZZZZZZZZZZZZZZZZZZZZ/join",
    )
    .json(&json!({}))
    .send(&rig.app)
    .await
    .status()
}

#[tokio::test]
async fn writes_over_the_window_are_429_with_retry_after() {
    let rig = AdminRig::with_throttle("admin_throttle_write", limits(1000, 2, 1000)).await;
    let who = admin(&rig, "a@example.test").await;
    for _ in 0..2 {
        assert_ne!(
            counted_write(&rig, &who).await,
            StatusCode::TOO_MANY_REQUESTS
        );
    }
    let resp = who
        .write(
            Method::POST,
            "/admin/v1/teams/01JZZZZZZZZZZZZZZZZZZZZZZZ/join",
        )
        .json(&json!({}))
        .send(&rig.app)
        .await;
    assert_eq!(resp.status(), StatusCode::TOO_MANY_REQUESTS);
    let retry: u64 = resp
        .headers()
        .get("retry-after")
        .expect("Retry-After")
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    // The wait is the earliest admission of the sliding window (domain `ratelimit::check`): the
    // rest of the current minute plus the time the previous minute's two hits need to weigh at most
    // one, so it depends on where in the minute the hits fall and stays under two windows.
    assert!((1..120).contains(&retry), "{retry}");
    assert_eq!(code(&body_json(resp).await), "rate_limited");
}

#[tokio::test]
async fn reads_and_writes_have_separate_counters() {
    let rig = AdminRig::with_throttle("admin_throttle_classes", limits(3, 1, 1000)).await;
    let who = admin(&rig, "a@example.test").await;
    assert_ne!(
        counted_write(&rig, &who).await,
        StatusCode::TOO_MANY_REQUESTS
    );
    assert_eq!(
        counted_write(&rig, &who).await,
        StatusCode::TOO_MANY_REQUESTS
    );
    // The exhausted write counter does not touch reads.
    for _ in 0..3 {
        let resp = who.get("/admin/v1/me").send(&rig.app).await;
        assert_eq!(resp.status(), StatusCode::OK);
    }
    let resp = who.get("/admin/v1/me").send(&rig.app).await;
    assert_eq!(resp.status(), StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn expensive_routes_use_the_stricter_counter() {
    let rig = AdminRig::with_throttle("admin_throttle_expensive", limits(1000, 1000, 1)).await;
    let who = admin(&rig, "a@example.test").await;
    let bulk = |who: &Browser| {
        who.write(Method::POST, "/admin/v1/keys/bulk-update")
            .json(&json!({"items": []}))
            .send(&rig.app)
    };
    assert_ne!(bulk(&who).await.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(
        bulk(&who).await.status(),
        StatusCode::TOO_MANY_REQUESTS,
        "the second bulk call in the minute"
    );
    // An ordinary write is counted in its own class and still passes.
    assert_ne!(
        counted_write(&rig, &who).await,
        StatusCode::TOO_MANY_REQUESTS
    );
}

#[tokio::test]
async fn invitation_resend_uses_the_stricter_counter() {
    let rig = AdminRig::with_throttle("admin_throttle_resend", limits(1000, 1000, 1)).await;
    let who = admin(&rig, "a@example.test").await;
    let resend = |who: &Browser| {
        who.write(
            Method::POST,
            "/admin/v1/invitations/01JZZZZZZZZZZZZZZZZZZZZZZZ/resend",
        )
        .json(&json!({}))
        .send(&rig.app)
    };
    assert_ne!(resend(&who).await.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(
        resend(&who).await.status(),
        StatusCode::TOO_MANY_REQUESTS,
        "the second resend in the minute"
    );
    // An ordinary write is counted in its own class and still passes.
    assert_ne!(
        counted_write(&rig, &who).await,
        StatusCode::TOO_MANY_REQUESTS
    );
}

#[tokio::test]
async fn counters_are_per_principal() {
    let rig = AdminRig::with_throttle("admin_throttle_principal", limits(1000, 1, 1000)).await;
    let first = admin(&rig, "a@example.test").await;
    let second = admin(&rig, "b@example.test").await;
    assert_ne!(
        counted_write(&rig, &first).await,
        StatusCode::TOO_MANY_REQUESTS
    );
    assert_eq!(
        counted_write(&rig, &first).await,
        StatusCode::TOO_MANY_REQUESTS
    );
    assert_ne!(
        counted_write(&rig, &second).await,
        StatusCode::TOO_MANY_REQUESTS,
        "another principal has its own budget"
    );
}

async fn settings_version(rig: &AdminRig, who: &Browser) -> u64 {
    let body: Value = body_json(
        who.get("/admin/v1/platform-settings/auth")
            .send(&rig.app)
            .await,
    )
    .await;
    body["version"].as_u64().unwrap()
}

#[tokio::test]
async fn allowlist_write_excluding_the_caller_needs_confirmation() {
    let rig = AdminRig::new("admin_lockout_confirm").await;
    let who = admin(&rig, "a@example.test").await;
    let version = settings_version(&rig, &who).await;
    let excluding = json!({"ip_allowlist": ["198.51.100.0/24"]});
    // The test client connects from 203.0.113.9: the new list excludes it.
    let warned = who
        .write(Method::PATCH, "/admin/v1/platform-settings/auth")
        .header("if-match", &version.to_string())
        .json(&excluding)
        .send(&rig.app)
        .await;
    assert_eq!(warned.status(), StatusCode::CONFLICT);
    let body = body_json(warned).await;
    assert_eq!(code(&body), "lockout_warning");
    assert_eq!(body["error"]["details"]["client_ip"], "203.0.113.9");
    assert_eq!(
        body["error"]["details"]["allowlist"],
        json!(["198.51.100.0/24"])
    );
    assert_eq!(
        settings_version(&rig, &who).await,
        version,
        "the refused write changed nothing"
    );
    // Any value other than `true` is no confirmation.
    let unconfirmed = who
        .write(Method::PATCH, "/admin/v1/platform-settings/auth")
        .header("if-match", &version.to_string())
        .header("x-confirm-lockout", "yes")
        .json(&excluding)
        .send(&rig.app)
        .await;
    assert_eq!(unconfirmed.status(), StatusCode::CONFLICT);
    let confirmed = who
        .write(Method::PATCH, "/admin/v1/platform-settings/auth")
        .header("if-match", &version.to_string())
        .header("x-confirm-lockout", "true")
        .json(&excluding)
        .send(&rig.app)
        .await;
    assert_eq!(confirmed.status(), StatusCode::OK);
    // Only the write that went through on the confirmation is audited as a confirmed lockout.
    assert_eq!(
        auth_update_details(&rig).await,
        [json!({"confirmed_lockout": true})]
    );
}

#[tokio::test]
async fn allowlist_write_that_still_contains_the_caller_needs_no_confirmation() {
    let rig = AdminRig::new("admin_lockout_contains").await;
    let who = admin(&rig, "a@example.test").await;
    let version = settings_version(&rig, &who).await;
    let still_in = who
        .write(Method::PATCH, "/admin/v1/platform-settings/auth")
        .header("if-match", &version.to_string())
        .json(&json!({"ip_allowlist": ["203.0.113.0/24"]}))
        .send(&rig.app)
        .await;
    assert_eq!(still_in.status(), StatusCode::OK);
}

#[tokio::test]
async fn a_confirmation_the_write_did_not_need_is_not_recorded_as_a_lockout() {
    let rig = AdminRig::new("admin_lockout_unneeded_confirm").await;
    let who = admin(&rig, "a@example.test").await;
    let version = settings_version(&rig, &who).await;
    let still_in = who
        .write(Method::PATCH, "/admin/v1/platform-settings/auth")
        .header("if-match", &version.to_string())
        .header("x-confirm-lockout", "true")
        .json(&json!({"ip_allowlist": ["203.0.113.0/24"]}))
        .send(&rig.app)
        .await;
    assert_eq!(still_in.status(), StatusCode::OK);
    assert_eq!(auth_update_details(&rig).await, [json!({})]);
}

/// A management call made with a console session is held to the platform allowlist like one made
/// with a key (design §8.21.9): outside the list the session's calls are 403, from an address
/// inside it the same session works.
#[tokio::test]
async fn session_admin_calls_are_held_to_the_platform_allowlist() {
    let rig = AdminRig::new("admin_session_platform_allowlist").await;
    let who = admin(&rig, "a@example.test").await;
    let read = || who.get("/admin/v1/platform-settings/auth");
    assert_eq!(read().send(&rig.app).await.status(), StatusCode::OK);
    rig.base
        .change_auth_settings(|settings| {
            settings.ip_allowlist = Some(vec!["198.51.100.0/24".parse().unwrap()]);
        })
        .await;
    // The test client connects from 203.0.113.9, outside the list.
    let outside = read().send(&rig.app).await;
    assert_eq!(outside.status(), StatusCode::FORBIDDEN);
    let write = who
        .write(
            Method::POST,
            "/admin/v1/teams/01JZZZZZZZZZZZZZZZZZZZZZZZ/join",
        )
        .json(&json!({}))
        .send(&rig.app)
        .await;
    assert_eq!(write.status(), StatusCode::FORBIDDEN);
    let inside = read().from([198, 51, 100, 7]).send(&rig.app).await;
    assert_eq!(inside.status(), StatusCode::OK);
}

/// The audit details of every update of the platform authentication settings, oldest first.
async fn auth_update_details(rig: &AdminRig) -> Vec<Value> {
    sqlx::query_scalar!(
        "SELECT details FROM audit_log WHERE action = 'platform_settings.auth_update' ORDER BY at, id"
    )
    .fetch_all(&rig.base.pool)
    .await
    .unwrap()
}

/// The secret of a new `admin:read` key of the fixture organization's administrator whose route
/// ACL is `routes`.
async fn key_with_routes(rig: &AdminRig, owner: &Browser, name: &str, routes: &[String]) -> String {
    let resp = owner
        .write(Method::POST, "/admin/v1/keys")
        .header("idempotency-key", name)
        .json(&json!({
            "team_id": rig.base.team.to_string(), "name": name, "scopes": ["admin:read"],
            "allowed_routes": routes,
        }))
        .send(&rig.app)
        .await;
    assert_eq!(resp.status(), StatusCode::CREATED, "{name}");
    body_json(resp).await["secret"].as_str().unwrap().to_owned()
}

async fn key_get(rig: &AdminRig, secret: &str, uri: &str) -> StatusCode {
    Req::get(uri)
        .header("authorization", &format!("Bearer {secret}"))
        .send(&rig.app)
        .await
        .status()
}

#[tokio::test]
async fn route_is_the_raw_path_without_query() {
    // P6 E-T25-1: the route a key's ACL is judged on is the request path as sent, without its
    // query, never the matched route template.
    let rig = AdminRig::new("admin_edge_raw_route").await;
    rig.bootstrap().await;
    rig.base.grant(&["key_route_acl"]).await;
    let boss = rig.browser_with("oa@example.test", None, true).await;
    let org = format!("/admin/v1/organizations/{}", rig.base.org);
    let me_only = key_with_routes(&rig, &boss, "me-only", &["/admin/v1/me".to_owned()]).await;
    let exact = key_with_routes(&rig, &boss, "org-exact", std::slice::from_ref(&org)).await;
    let template = key_with_routes(
        &rig,
        &boss,
        "org-template",
        &["/admin/v1/organizations/{id}".to_owned()],
    )
    .await;
    // A query string does not change the path the ACL sees.
    assert_eq!(
        key_get(&rig, &me_only, "/admin/v1/me").await,
        StatusCode::OK
    );
    assert_eq!(
        key_get(&rig, &me_only, "/admin/v1/me?probe=1").await,
        StatusCode::OK
    );
    assert_eq!(key_get(&rig, &me_only, &org).await, StatusCode::FORBIDDEN);
    assert_eq!(key_get(&rig, &exact, &org).await, StatusCode::OK);
    assert_eq!(
        key_get(&rig, &exact, &format!("{org}?probe=1")).await,
        StatusCode::OK
    );
    // The ACL entry that spells the route template matches no real path: the template is never
    // what is judged.
    assert_eq!(key_get(&rig, &template, &org).await, StatusCode::FORBIDDEN);
    assert_eq!(
        key_get(&rig, &template, &format!("{org}?probe=1")).await,
        StatusCode::FORBIDDEN
    );
}

#[tokio::test]
async fn session_authenticated_calls_pass_through_the_ip_allowlist_layers() {
    // P6 E-T25-1: a console session is held to the platform allowlist as a key is.
    let rig = AdminRig::new("admin_edge_session_allowlist").await;
    let who = admin(&rig, "a@example.test").await;
    assert_eq!(
        who.get("/admin/v1/me").send(&rig.app).await.status(),
        StatusCode::OK
    );
    rig.base
        .change_auth_settings(|settings| {
            settings.ip_allowlist = Some(vec!["198.51.100.0/24".parse().unwrap()]);
        })
        .await;
    // The test client connects from 203.0.113.9, outside the list: reads and writes are refused.
    let refused = who.get("/admin/v1/me").send(&rig.app).await;
    assert_eq!(refused.status(), StatusCode::FORBIDDEN);
    assert_eq!(code(&body_json(refused).await), "forbidden");
    let refused = who
        .write(Method::POST, "/admin/v1/organizations")
        .json(&json!({"name": "from-outside"}))
        .send(&rig.app)
        .await;
    assert_eq!(refused.status(), StatusCode::FORBIDDEN);
    assert_eq!(code(&body_json(refused).await), "forbidden");
    // The same session from inside the list passes, and the refused write made nothing.
    assert_eq!(
        who.get("/admin/v1/me")
            .from([198, 51, 100, 7])
            .send(&rig.app)
            .await
            .status(),
        StatusCode::OK
    );
    let listed = who
        .get("/admin/v1/organizations")
        .from([198, 51, 100, 7])
        .send(&rig.app)
        .await;
    assert_eq!(listed.status(), StatusCode::OK);
    let listed = body_json(listed).await;
    assert!(
        listed["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|org| org["name"] != "from-outside"),
        "{listed}"
    );
}
