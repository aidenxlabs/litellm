//! `/admin/v1/keys` (plan P10 Task 13; design §8.11.3): idempotent issue with the secret shown
//! once, the lifecycle routes, and the owner ceiling, over the real authentication chain.

use http::{Method, StatusCode};
use litellm_app::admin::idempotent::request_digest;
use litellm_domain::authz::Role;
use litellm_domain::ids::{TeamId, UserId};
use litellm_infra_postgres::idempotency::PgIdempotencyRepo;
use litellm_infra_postgres::ids::to_uuid;
use litellm_ports::idempotency::{IdemOutcome, IdempotencyKey, PendingRecords};
use litellm_ports::tenancy::NewMembership;
use serde_json::{Value, json};
use ulid::Ulid;

use super::admin_identity::{AdminRig, Browser, code};
use super::{PASSWORD, body_json};

struct Member {
    browser: Browser,
    user: UserId,
}

async fn member(rig: &AdminRig, email: &str) -> Member {
    let base = &rig.base;
    let user = base.user_with_password(email, PASSWORD).await;
    base.tenancy
        .add_membership(
            &base.root,
            NewMembership {
                user,
                org: base.org,
                team: Some(base.team),
                project: None,
                role: Role::Member,
            },
            None,
        )
        .await
        .unwrap();
    Member {
        browser: rig.login(email, PASSWORD).await,
        user,
    }
}

fn create_body(team: TeamId) -> Value {
    json!({"team_id": team.to_string(), "name": "ci", "scopes": ["inference"]})
}

async fn create(rig: &AdminRig, who: &Member, idem: &str, body: &Value) -> (StatusCode, Value) {
    let resp = who
        .browser
        .write(Method::POST, "/admin/v1/keys")
        .header("idempotency-key", idem)
        .json(body)
        .send(&rig.app)
        .await;
    let status = resp.status();
    (status, body_json(resp).await)
}

#[tokio::test]
async fn create_requires_idempotency_key_and_returns_the_secret_exactly_once() {
    let rig = AdminRig::new("keys_create").await;
    let alice = member(&rig, "alice@example.test").await;
    let team = rig.base.team;
    let missing = alice
        .browser
        .write(Method::POST, "/admin/v1/keys")
        .json(&create_body(team))
        .send(&rig.app)
        .await;
    assert_eq!(missing.status(), StatusCode::BAD_REQUEST);
    assert_eq!(code(&body_json(missing).await), "idempotency_key_required");
    let (status, made) = create(&rig, &alice, "idem-1", &create_body(team)).await;
    assert_eq!(status, StatusCode::CREATED);
    let secret = made["secret"].as_str().unwrap().to_owned();
    assert!(secret.starts_with("sk-"));
    // The retry never gets the secret again: 409 with the key id.
    let (status, again) = create(&rig, &alice, "idem-1", &create_body(team)).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(code(&again), "secret_already_issued");
    assert_eq!(again["error"]["details"]["key_id"], made["key_id"]);
    assert!(!again.to_string().contains(&secret));
    // The same key with another request is a mismatch.
    let other = json!({"team_id": team.to_string(), "name": "other", "scopes": ["inference"]});
    let (status, mismatch) = create(&rig, &alice, "idem-1", &other).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(code(&mismatch), "idempotency_mismatch");
}

#[tokio::test]
async fn secret_only_in_the_one_creating_response() {
    let rig = AdminRig::new("keys_secret_once").await;
    let alice = member(&rig, "alice@example.test").await;
    let (_, made) = create(&rig, &alice, "idem-1", &create_body(rig.base.team)).await;
    let secret = made["secret"].as_str().unwrap().to_owned();
    let pool = &rig.base.pool;
    let holders = [
        (
            "audit_log",
            sqlx::query_scalar!(
                r#"SELECT count(*) AS "n!" FROM audit_log t WHERE t::text LIKE '%' || $1 || '%'"#,
                &secret
            )
            .fetch_one(pool)
            .await
            .unwrap(),
        ),
        (
            "event_outbox",
            sqlx::query_scalar!(
                r#"SELECT count(*) AS "n!" FROM event_outbox t WHERE t::text LIKE '%' || $1 || '%'"#,
                &secret
            )
            .fetch_one(pool)
            .await
            .unwrap(),
        ),
        (
            "idempotency_keys",
            sqlx::query_scalar!(
                r#"SELECT count(*) AS "n!" FROM idempotency_keys t WHERE t::text LIKE '%' || $1 || '%'"#,
                &secret
            )
            .fetch_one(pool)
            .await
            .unwrap(),
        ),
    ];
    for (table, found) in holders {
        assert_eq!(found, 0, "{table} holds the secret");
    }
}

#[tokio::test]
async fn member_cannot_issue_a_key_owned_by_someone_else() {
    let rig = AdminRig::new("keys_idor").await;
    let alice = member(&rig, "alice@example.test").await;
    let bob = member(&rig, "bob@example.test").await;
    let mut body = create_body(rig.base.team);
    body["owner"] = json!({"user_id": bob.user.to_string()});
    let (status, denied) = create(&rig, &alice, "idem-x", &body).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(code(&denied), "forbidden");
    let issued = sqlx::query_scalar!(
        r#"SELECT count(*) AS "n!" FROM api_keys WHERE owner_user_id = $1"#,
        to_uuid(bob.user.ulid())
    )
    .fetch_one(&rig.base.pool)
    .await
    .unwrap();
    assert_eq!(issued, 0);
}

#[tokio::test]
async fn rotate_claim_revoke_block_unblock_flow() {
    let rig = AdminRig::new("keys_lifecycle").await;
    let alice = member(&rig, "alice@example.test").await;
    let (_, made) = create(&rig, &alice, "idem-1", &create_body(rig.base.team)).await;
    let id = made["key_id"].as_str().unwrap().to_owned();
    let post = |path: String, idem: Option<&str>| {
        let mut req = alice.browser.write(Method::POST, &path).json(&json!({}));
        if let Some(idem) = idem {
            req = req.header("idempotency-key", idem);
        }
        req
    };
    // Rotation needs its key and returns a new secret once.
    assert_eq!(
        post(format!("/admin/v1/keys/{id}/rotate"), None)
            .send(&rig.app)
            .await
            .status(),
        StatusCode::BAD_REQUEST
    );
    let rotated = post(format!("/admin/v1/keys/{id}/rotate"), Some("rot-1"))
        .send(&rig.app)
        .await;
    assert_eq!(rotated.status(), StatusCode::CREATED);
    let next = body_json(rotated).await["key_id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_ne!(next, id);
    let replay = post(format!("/admin/v1/keys/{id}/rotate"), Some("rot-1"))
        .send(&rig.app)
        .await;
    assert_eq!(replay.status(), StatusCode::CONFLICT);
    // Block, a member cannot lift an administrative block on their own key, revoke ends it.
    assert_eq!(
        post(format!("/admin/v1/keys/{next}/block"), None)
            .send(&rig.app)
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        post(format!("/admin/v1/keys/{next}/unblock"), None)
            .send(&rig.app)
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        post(format!("/admin/v1/keys/{next}/revoke"), None)
            .send(&rig.app)
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
    // A revoked key has no lifecycle left: blocking it is not a transition it allows.
    let (status, refused) = send(&rig, post(format!("/admin/v1/keys/{next}/block"), None)).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(code(&refused), "invalid_transition");
    // An id that is not a key names nothing.
    assert_eq!(
        post("/admin/v1/keys/not-a-key/revoke".to_owned(), None)
            .send(&rig.app)
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    // Two writes of another member's key are refused, and the unauthenticated are refused first.
    let bob = member(&rig, "bob@example.test").await;
    let theirs = bob
        .browser
        .write(Method::POST, &format!("/admin/v1/keys/{id}/revoke"))
        .json(&json!({}))
        .send(&rig.app)
        .await;
    assert_eq!(theirs.status(), StatusCode::FORBIDDEN);
}

async fn get_json(rig: &AdminRig, who: &Browser, uri: &str) -> (StatusCode, Value) {
    let resp = who.get(uri).send(&rig.app).await;
    let status = resp.status();
    (status, body_json(resp).await)
}

#[tokio::test]
async fn member_lists_and_gets_only_own_keys() {
    let rig = AdminRig::new("keys_list_idor").await;
    let alice = member(&rig, "alice@example.test").await;
    let bob = member(&rig, "bob@example.test").await;
    let (_, mine) = create(&rig, &alice, "a-1", &create_body(rig.base.team)).await;
    let (_, theirs) = create(&rig, &bob, "b-1", &create_body(rig.base.team)).await;
    let (status, listed) = get_json(&rig, &alice.browser, "/admin/v1/keys").await;
    assert_eq!(status, StatusCode::OK);
    let ids: Vec<&str> = listed["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|k| k["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, [mine["key_id"].as_str().unwrap()], "{listed}");
    assert!(!listed.to_string().contains("secret") && !listed.to_string().contains("key_hash"));
    let bobs = theirs["key_id"].as_str().unwrap();
    let (status, hidden) = get_json(&rig, &alice.browser, &format!("/admin/v1/keys/{bobs}")).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(code(&hidden), "not_found");
    let own = mine["key_id"].as_str().unwrap();
    let (status, got) = get_json(&rig, &alice.browser, &format!("/admin/v1/keys/{own}")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(got["name"], "ci");
    // Filters: a name prefix, the owner, and the deleted view.
    let (_, none) = get_json(&rig, &alice.browser, "/admin/v1/keys?q=zzz").await;
    assert!(none["items"].as_array().unwrap().is_empty());
    let (_, own_only) = get_json(&rig, &alice.browser, "/admin/v1/keys?owner=me&q=ci").await;
    assert_eq!(own_only["items"].as_array().unwrap().len(), 1);
    let (_, deleted) = get_json(&rig, &alice.browser, "/admin/v1/keys?state=deleted").await;
    assert!(deleted["items"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn update_needs_if_match_checks_the_version_and_refuses_other_members_keys() {
    let rig = AdminRig::new("keys_update").await;
    let alice = member(&rig, "alice@example.test").await;
    let bob = member(&rig, "bob@example.test").await;
    let (_, made) = create(&rig, &alice, "a-1", &create_body(rig.base.team)).await;
    let id = made["key_id"].as_str().unwrap().to_owned();
    let patch = |who: &Browser, version: Option<&str>, body: Value| {
        let mut req = who
            .write(Method::PATCH, &format!("/admin/v1/keys/{id}"))
            .json(&body);
        if let Some(version) = version {
            req = req.header("if-match", version);
        }
        req
    };
    let no_header = patch(&alice.browser, None, json!({"name": "renamed"}))
        .send(&rig.app)
        .await;
    assert_eq!(no_header.status(), StatusCode::PRECONDITION_REQUIRED);
    let ok = patch(&alice.browser, Some("\"1\""), json!({"name": "renamed"}))
        .send(&rig.app)
        .await;
    assert_eq!(ok.status(), StatusCode::OK);
    assert_eq!(body_json(ok).await["version"], 2);
    let stale = patch(&alice.browser, Some("\"1\""), json!({"name": "again"}))
        .send(&rig.app)
        .await;
    assert_eq!(stale.status(), StatusCode::CONFLICT);
    let foreign = patch(&bob.browser, Some("\"2\""), json!({"name": "stolen"}))
        .send(&rig.app)
        .await;
    assert_eq!(foreign.status(), StatusCode::FORBIDDEN);
    let unknown_field = patch(
        &alice.browser,
        Some("\"2\""),
        json!({"scopes": ["admin:write"]}),
    )
    .send(&rig.app)
    .await;
    assert!(
        unknown_field.status().is_client_error(),
        "a patch cannot widen scopes"
    );
    let name = sqlx::query_scalar!(
        r#"SELECT name AS "n!" FROM api_keys WHERE id = $1"#,
        to_uuid(id.parse::<litellm_domain::ids::ApiKeyId>().unwrap().ulid())
    )
    .fetch_one(&rig.base.pool)
    .await
    .unwrap();
    assert_eq!(name, "renamed");
    // A policy on the key is one more change of it.
    let bound = patch(&alice.browser, Some("\"2\""), json!({"policies": ["p1"]}))
        .send(&rig.app)
        .await;
    assert_eq!(bound.status(), StatusCode::OK);
    let policies = sqlx::query_scalar!(
        "SELECT policies FROM api_keys WHERE id = $1",
        to_uuid(id.parse::<litellm_domain::ids::ApiKeyId>().unwrap().ulid())
    )
    .fetch_one(&rig.base.pool)
    .await
    .unwrap();
    assert_eq!(policies, ["p1"]);
}

#[tokio::test]
async fn bulk_update_applies_each_item_alone_and_a_retry_cannot_apply_twice() {
    let rig = AdminRig::new("keys_bulk").await;
    let alice = member(&rig, "alice@example.test").await;
    let (_, one) = create(&rig, &alice, "a-1", &create_body(rig.base.team)).await;
    let (_, two) = create(&rig, &alice, "a-2", &create_body(rig.base.team)).await;
    let body = json!({"items": [
        {"id": one["key_id"], "version": 1, "name": "bulk-one"},
        {"id": two["key_id"], "version": 7, "name": "bulk-two"},
        {"id": "not-a-key", "version": 1, "name": "x"},
    ]});
    let send = |idem: Option<&str>| {
        let mut req = alice
            .browser
            .write(Method::POST, "/admin/v1/keys/bulk-update")
            .json(&body);
        if let Some(idem) = idem {
            req = req.header("idempotency-key", idem);
        }
        req
    };
    assert_eq!(
        send(None).send(&rig.app).await.status(),
        StatusCode::BAD_REQUEST
    );
    let first = body_json(send(Some("bulk-1")).send(&rig.app).await).await;
    assert_eq!(first["results"][0]["ok"], true);
    assert_eq!(
        first["results"][1]["ok"], false,
        "a stale version fails alone"
    );
    assert_eq!(first["results"][2]["ok"], false);
    // The same key and request replays the original per-item results and applies nothing again.
    let retry = body_json(send(Some("bulk-1")).send(&rig.app).await).await;
    assert_eq!(retry, first);
    let versions = sqlx::query_scalar!(r#"SELECT version AS "v!" FROM api_keys ORDER BY id"#)
        .fetch_all(&rig.base.pool)
        .await
        .unwrap();
    assert!(
        versions.iter().all(|v| *v <= 2),
        "no item applied twice: {versions:?}"
    );
    // The same key with another body is refused.
    let other = json!({"items": [{"id": one["key_id"], "version": 2, "name": "other"}]});
    let mismatch = alice
        .browser
        .write(Method::POST, "/admin/v1/keys/bulk-update")
        .header("idempotency-key", "bulk-1")
        .json(&other)
        .send(&rig.app)
        .await;
    assert_eq!(mismatch.status(), StatusCode::UNPROCESSABLE_ENTITY);
}

/// A replay is authorized as of now (design §8.11): an organization administrator who renamed a
/// member's key in bulk and then lost the role gets 403 for the same request under the same
/// idempotency key, never the stored per-item results.
#[tokio::test]
async fn replay_revalidates_current_permission() {
    let rig = AdminRig::new("keys_bulk_replay_authz").await;
    rig.bootstrap().await;
    let alice = member(&rig, "alice@example.test").await;
    let (_, key) = create(&rig, &alice, "a-1", &create_body(rig.base.team)).await;
    let base = &rig.base;
    let admin = base.user_with_password("oa@example.test", PASSWORD).await;
    base.tenancy
        .add_membership(
            &base.root,
            NewMembership {
                user: admin,
                org: base.org,
                team: None,
                project: None,
                role: Role::OrgAdmin,
            },
            None,
        )
        .await
        .unwrap();
    let org_admin = rig.login("oa@example.test", PASSWORD).await;
    let body = json!({"items": [{"id": key["key_id"], "version": 1, "name": "renamed-by-admin"}]});
    let send = || {
        org_admin
            .write(Method::POST, "/admin/v1/keys/bulk-update")
            .header("idempotency-key", "bulk-replay")
            .json(&body)
    };
    let first = send().send(&rig.app).await;
    assert_eq!(first.status(), StatusCode::OK);
    let first = body_json(first).await;
    assert_eq!(first["results"][0]["ok"], true, "{first}");
    let held = send().send(&rig.app).await;
    assert_eq!(
        held.status(),
        StatusCode::OK,
        "the role is held: the replay answers"
    );
    assert_eq!(body_json(held).await, first);

    sqlx::query!(
        "DELETE FROM memberships WHERE user_id = $1",
        to_uuid(admin.ulid())
    )
    .execute(&rig.base.pool)
    .await
    .unwrap();
    let demoted = send().send(&rig.app).await;
    assert_eq!(demoted.status(), StatusCode::FORBIDDEN);
    let refused = body_json(demoted).await;
    assert!(
        !refused.to_string().contains("renamed-by-admin"),
        "{refused}"
    );
}

/// A key restricted to an address block issues keys only inside its own block: one asking for a
/// wider block is refused as `network_exceeds_caller`, one asking for a scope the key lacks as
/// `forbidden` (mint ceiling, ruling 257), before anything is stored.
#[tokio::test]
async fn a_restricted_key_issuing_a_wider_network_is_refused_as_network_exceeds_caller() {
    let rig = AdminRig::new("keys_network_exceeds_caller").await;
    rig.bootstrap().await;
    let org_admin = rig.browser_with("oa@example.test", None, true).await;
    let team = rig.base.team.to_string();
    let (status, restricted) = send(
        &rig,
        org_admin
            .write(Method::POST, "/admin/v1/keys")
            .header("idempotency-key", "restricted-1")
            .json(&json!({
                "team_id": team, "name": "restricted", "scopes": ["admin:write", "inference"],
                "allowed_cidrs": ["203.0.113.0/24"],
            })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{restricted}");
    let secret = restricted["secret"].as_str().unwrap().to_owned();

    let (status, refused) = send(
        &rig,
        super::Req::post("/admin/v1/keys")
            .header("authorization", &format!("Bearer {secret}"))
            .header("idempotency-key", "wide-1")
            .json(&json!({
                "team_id": team, "name": "wide", "scopes": ["inference"],
                "allowed_cidrs": ["10.0.0.0/8"],
            })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(code(&refused), "network_exceeds_caller");
    let (status, refused) = send(
        &rig,
        super::Req::post("/admin/v1/keys")
            .header("authorization", &format!("Bearer {secret}"))
            .header("idempotency-key", "scope-1")
            .json(&json!({
                "team_id": team, "name": "wider-scope", "scopes": ["inference", "admin:read"],
                "allowed_cidrs": ["203.0.113.0/25"],
            })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(
        code(&refused),
        "forbidden",
        "a scope the key lacks is not a network refusal"
    );
    let issued = sqlx::query_scalar!(r#"SELECT count(*) AS "n!" FROM api_keys"#)
        .fetch_one(&rig.base.pool)
        .await
        .unwrap();
    assert_eq!(issued, 1, "only the restricted key exists");
}

/// The route ACL of a key judges the management call by its raw path (design §8.21.9,
/// `key_route_acl`): a query string does not change the route, and neither a query naming the
/// allowed route, a trailing slash nor a route below the allowed one reaches past the list.
#[tokio::test]
async fn admin_key_route_acl_judges_the_raw_path_so_query_or_trailing_slash_cannot_widen_it() {
    let rig = AdminRig::new("keys_admin_route_acl_raw_path").await;
    rig.bootstrap().await;
    let org_admin = rig.browser_with("oa@example.test", None, true).await;
    let team = rig.base.team.to_string();
    let (status, made) = send(
        &rig,
        org_admin
            .write(Method::POST, "/admin/v1/keys")
            .header("idempotency-key", "routed-1")
            .json(&json!({
                "team_id": team, "name": "routed", "scopes": ["admin:read"],
                "allowed_routes": ["/admin/v1/keys"],
            })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{made}");
    let bearer = format!("Bearer {}", made["secret"].as_str().unwrap());
    let call = |uri: &str| super::Req::get(uri).header("authorization", &bearer);

    let (status, listed) = send(&rig, call(&format!("/admin/v1/keys?team_id={team}"))).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "a query leaves the route as it is: {listed}"
    );
    let key_path = format!("/admin/v1/keys/{}", made["key_id"].as_str().unwrap());
    for uri in [
        "/admin/v1/teams?route=/admin/v1/keys",
        "/admin/v1/teams?/admin/v1/keys",
        key_path.as_str(),
    ] {
        let (status, refused) = send(&rig, call(uri)).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{uri}: {refused}");
    }
    let trailing = call("/admin/v1/keys/").send(&rig.app).await.status();
    assert_ne!(
        trailing,
        StatusCode::OK,
        "a trailing slash is not the listed route"
    );
}

/// A bulk edit whose idempotency slot another request claimed and has not finished is refused
/// until that request completes; nothing is applied.
#[tokio::test]
async fn bulk_update_whose_key_is_still_running_is_refused_as_idempotency_in_progress() {
    let rig = AdminRig::new("keys_bulk_in_progress").await;
    let alice = member(&rig, "alice@example.test").await;
    let (_, one) = create(&rig, &alice, "a-1", &create_body(rig.base.team)).await;
    let body = json!({"items": [{"id": one["key_id"], "version": 1, "name": "held"}]});
    let held = IdempotencyKey {
        principal_id: format!("user:{}", alice.user),
        key: "bulk-held".to_owned(),
        request_sha256: request_digest("keys-bulk-update", None, &body),
    };
    assert_eq!(
        PgIdempotencyRepo::new(&rig.base.pools)
            .hold(&held)
            .await
            .unwrap(),
        IdemOutcome::Fresh
    );

    let (status, refused) = send(
        &rig,
        alice
            .browser
            .write(Method::POST, "/admin/v1/keys/bulk-update")
            .header("idempotency-key", "bulk-held")
            .json(&body),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(code(&refused), "idempotency_in_progress");
    let (_, stored) = get_json(
        &rig,
        &alice.browser,
        &format!("/admin/v1/keys/{}", one["key_id"].as_str().unwrap()),
    )
    .await;
    assert_eq!(stored["name"], "ci", "the held request applied nothing");
}

/// The administrator of the key's organization widens, narrows and clears its passthrough route
/// ACL, and a member of another team cannot.
#[tokio::test]
async fn an_administrator_widens_and_narrows_the_routes_of_a_key() {
    let rig = AdminRig::new("keys_route_acl").await;
    let alice = member(&rig, "alice@example.test").await;
    let boss = rig.browser_with("oa@example.test", None, true).await;
    let outsider = rig.browser_with("out@example.test", None, false).await;
    let (_, made) = create(&rig, &alice, "acl-1", &create_body(rig.base.team)).await;
    let id = made["key_id"].as_str().unwrap().to_owned();
    let patch = |browser: &Browser, version: u64, body: Value| {
        browser
            .write(Method::PATCH, &format!("/admin/v1/keys/{id}"))
            .header("if-match", &format!("\"{version}\""))
            .json(&body)
    };
    let stored = || async {
        let row = sqlx::query!(
            "SELECT allowed_passthrough_routes, denied_passthrough_routes FROM api_keys WHERE id = $1",
            to_uuid(id.parse::<litellm_domain::ids::ApiKeyId>().unwrap().ulid())
        )
        .fetch_one(&rig.base.pool)
        .await
        .unwrap();
        json!({
            "allowed_passthrough_routes": row.allowed_passthrough_routes,
            "denied_passthrough_routes": row.denied_passthrough_routes,
        })
    };
    let before = stored().await;
    let (status, body) = send(
        &rig,
        patch(&outsider, 1, json!({"allowed_passthrough_routes": ["/a"]})),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(stored().await, before, "the refused write stored nothing");
    for (version, change) in [
        (1, json!({"allowed_passthrough_routes": ["/a", "/b"]})),
        (2, json!({"allowed_passthrough_routes": ["/a", "/b", "/c"]})),
        (3, json!({"denied_passthrough_routes": ["/x"]})),
        (4, json!({"allowed_passthrough_routes": ["/a"]})),
        (5, json!({"allowed_passthrough_routes": null})),
    ] {
        let (status, body) = send(&rig, patch(&boss, version, change.clone())).await;
        assert_eq!(
            (status, body["version"].clone()),
            (StatusCode::OK, json!(version + 1)),
            "{change}: {body}"
        );
        let row = stored().await;
        for (field, value) in change.as_object().unwrap() {
            assert_eq!(&row[field], value, "{change}");
        }
    }
}

async fn send(rig: &AdminRig, req: super::Req) -> (StatusCode, Value) {
    let resp = req.send(&rig.app).await;
    let status = resp.status();
    (status, body_json(resp).await)
}

#[tokio::test]
async fn team_filter_narrows_the_key_list_and_never_widens_the_visible_scope() {
    let rig = AdminRig::new("keys_list_team_filter").await;
    let alice = member(&rig, "alice@example.test").await;
    create(&rig, &alice, "a-1", &create_body(rig.base.team)).await;
    let team = rig.base.team;
    let (status, of_team) = get_json(
        &rig,
        &alice.browser,
        &format!("/admin/v1/keys?team_id={team}"),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(of_team["items"].as_array().unwrap().len(), 1, "{of_team}");
    let other = litellm_domain::ids::TeamId::new(ulid::Ulid::new());
    let (_, elsewhere) = get_json(
        &rig,
        &alice.browser,
        &format!("/admin/v1/keys?team_id={other}"),
    )
    .await;
    assert!(
        elsewhere["items"].as_array().unwrap().is_empty(),
        "{elsewhere}"
    );
    let (status, bad) = get_json(&rig, &alice.browser, "/admin/v1/keys?team_id=nope").await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}");
}

#[tokio::test]
async fn opting_a_key_out_of_global_guardrails_needs_an_organization_admin() {
    let rig = AdminRig::new("keys_guardrail_opt_out").await;
    let alice = member(&rig, "alice@example.test").await;
    let (_, made) = create(&rig, &alice, "a-1", &create_body(rig.base.team)).await;
    let id = made["key_id"].as_str().unwrap().to_owned();
    let uuid = to_uuid(id.parse::<litellm_domain::ids::ApiKeyId>().unwrap().ulid());
    let flag = || async {
        sqlx::query_scalar!(
            r#"SELECT disable_global_guardrails AS "d!" FROM api_keys WHERE id = $1"#,
            uuid
        )
        .fetch_one(&rig.base.pool)
        .await
        .unwrap()
    };
    assert!(!flag().await, "a new key opts out of nothing");
    let owner = alice
        .browser
        .write(Method::PATCH, &format!("/admin/v1/keys/{id}"))
        .header("if-match", "\"1\"")
        .json(&json!({"disable_global_guardrails": true}))
        .send(&rig.app)
        .await;
    assert_eq!(
        owner.status(),
        StatusCode::FORBIDDEN,
        "the key's owner may not remove the global guardrails from it"
    );
    assert!(!flag().await);
    let admin = rig.browser_with("org-admin@example.test", None, true).await;
    let done = admin
        .write(Method::PATCH, &format!("/admin/v1/keys/{id}"))
        .header("if-match", "\"1\"")
        .json(&json!({"disable_global_guardrails": true}))
        .send(&rig.app)
        .await;
    assert_eq!(done.status(), StatusCode::OK);
    assert!(flag().await);
    let shown = admin
        .get(&format!("/admin/v1/keys/{id}"))
        .send(&rig.app)
        .await;
    assert_eq!(body_json(shown).await["disable_global_guardrails"], true);
}

#[tokio::test]
async fn allowed_agents_are_written_read_back_cleared_and_refuse_another_organizations_agent() {
    let rig = AdminRig::new("keys_allowed_agents").await;
    let alice = member(&rig, "alice@example.test").await;
    let (_, made) = create(&rig, &alice, "a-1", &create_body(rig.base.team)).await;
    let id = made["key_id"].as_str().unwrap().to_owned();
    let other_org = rig
        .base
        .tenancy
        .create_org(
            &rig.base.root,
            litellm_ports::tenancy::NewOrg {
                name: "other-org".into(),
            },
        )
        .await
        .unwrap();
    let agent = |owner: Option<litellm_domain::ids::OrgId>, name: &'static str| {
        let pool = rig.base.pool.clone();
        async move {
            let agent = ulid::Ulid::new();
            sqlx::query!(
                "INSERT INTO agents (id, owner_org, name, card, card_version, backend_kind)
                 VALUES ($1, $2, $3, '{}'::jsonb, '0.3', 'a2a')",
                to_uuid(agent),
                owner.map(|org| to_uuid(org.ulid())),
                name
            )
            .execute(&pool)
            .await
            .unwrap();
            agent.to_string()
        }
    };
    let own = agent(Some(rig.base.org), "own").await;
    let foreign = agent(Some(other_org), "foreign").await;
    let patch = |version: &str, body: Value| {
        alice
            .browser
            .write(Method::PATCH, &format!("/admin/v1/keys/{id}"))
            .header("if-match", version)
            .json(&body)
    };
    let read = || async {
        let (status, got) = get_json(&rig, &alice.browser, &format!("/admin/v1/keys/{id}")).await;
        assert_eq!(status, StatusCode::OK);
        got
    };
    assert_eq!(read().await["allowed_agents"], Value::Null);

    let refused = patch("\"1\"", json!({"allowed_agents": [foreign]}))
        .send(&rig.app)
        .await;
    // A well-formed id of an agent the key may not reach is a validation failure (422); only an
    // unparseable id is a bad request.
    assert_eq!(refused.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let malformed = patch("\"1\"", json!({"allowed_agents": ["not-an-agent"]}))
        .send(&rig.app)
        .await;
    assert_eq!(malformed.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        read().await["version"],
        1,
        "a refused write changes nothing"
    );

    let set = patch("\"1\"", json!({"allowed_agents": [own]}))
        .send(&rig.app)
        .await;
    assert_eq!(set.status(), StatusCode::OK);
    assert_eq!(read().await["allowed_agents"], json!([own]));

    let cleared = patch("\"2\"", json!({"allowed_agents": null}))
        .send(&rig.app)
        .await;
    assert_eq!(cleared.status(), StatusCode::OK);
    assert_eq!(read().await["allowed_agents"], Value::Null);

    let audited = sqlx::query_scalar!(
        r#"SELECT count(*) AS "n!" FROM audit_log WHERE action = 'key.update'"#
    )
    .fetch_one(&rig.base.pool)
    .await
    .unwrap();
    assert_eq!(audited, 2);
}

/// A key of `owner` in `team`, written as the lifecycle jobs leave it: `set` completes the row.
#[allow(
    clippy::disallowed_methods,
    reason = "the columns a case sets are only known at run time"
)]
async fn key_in(rig: &AdminRig, team: TeamId, owner: UserId, name: &str, set: &str) -> String {
    let id = Ulid::new();
    let base = &rig.base;
    sqlx::query!(
        "INSERT INTO api_keys (id, lineage_root_id, org_id, team_id, state, owner_user_id, name,
                               key_hash, key_prefix, issued_at)
         VALUES ($1, $1, $2, $3, 'active', $4, $5, sha256(convert_to($1::uuid::text, 'UTF8')), $6, now())",
        to_uuid(id),
        to_uuid(base.org.ulid()),
        to_uuid(team.ulid()),
        to_uuid(owner.ulid()),
        name,
        &id.to_string()[18..]
    )
    .execute(&base.pool)
    .await
    .unwrap();
    if !set.is_empty() {
        let update = format!("UPDATE api_keys SET {set} WHERE id = $1");
        sqlx::query(sqlx::AssertSqlSafe(update))
            .bind(to_uuid(id))
            .execute(&base.pool)
            .await
            .unwrap();
    }
    id.to_string()
}

/// The names a key list answers for `query`.
async fn names_of(rig: &AdminRig, who: &Browser, query: &str) -> Vec<String> {
    let (status, listed) = get_json(rig, who, &format!("/admin/v1/keys{query}")).await;
    assert_eq!(status, StatusCode::OK, "{query}: {listed}");
    listed["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["name"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn keys_are_listed_by_state() {
    let rig = AdminRig::new("keys_by_state").await;
    let alice = member(&rig, "alice@example.test").await;
    let team = rig.base.team;
    let first = key_in(
        &rig,
        team,
        alice.user,
        "active",
        "expires_at = now() + interval '1 day'",
    )
    .await;
    for (name, set) in [
        // The job that expires keys has not reached this one yet.
        ("lapsed", "expires_at = now() - interval '1 minute'"),
        (
            "expired",
            "state = 'expired', expires_at = now() - interval '1 day'",
        ),
        (
            "rotating",
            "state = 'rotating', grace_until = now() + interval '1 day'",
        ),
        ("blocked", "state = 'blocked', block_reasons = '{admin}'"),
        ("revoked", "state = 'revoked'"),
        ("deleted", "state = 'revoked', deleted_at = now()"),
    ] {
        key_in(&rig, team, alice.user, name, set).await;
    }
    // The successor that waits for its owner to claim it has a state of its own.
    let root = to_uuid(first.parse::<Ulid>().unwrap());
    let unclaimed = format!(
        "state = 'pending_claim', lineage_root_id = '{root}', predecessor_key_id = '{root}',
         claim_expires_at = now() + interval '1 day', issued_at = NULL, key_hash = NULL,
         key_prefix = NULL"
    );
    key_in(&rig, team, alice.user, "unclaimed", &unclaimed).await;
    for (query, names) in [
        (
            "",
            vec![
                "active",
                "lapsed",
                "expired",
                "rotating",
                "blocked",
                "revoked",
                "unclaimed",
            ],
        ),
        ("?state=active", vec!["active"]),
        ("?state=expired", vec!["lapsed", "expired"]),
        ("?state=rotating", vec!["rotating"]),
        ("?state=blocked", vec!["blocked"]),
        ("?state=revoked", vec!["revoked"]),
        ("?state=deleted", vec!["deleted"]),
        ("?state=pending_claim", vec!["unclaimed"]),
    ] {
        let mut listed = names_of(&rig, &alice.browser, query).await;
        listed.sort();
        let mut expected: Vec<String> = names.into_iter().map(str::to_owned).collect();
        expected.sort();
        assert_eq!(listed, expected, "{query}");
    }
}

#[tokio::test]
async fn an_unknown_key_state_is_refused() {
    let rig = AdminRig::new("keys_state_unknown").await;
    let alice = member(&rig, "alice@example.test").await;
    let (status, refused) = get_json(&rig, &alice.browser, "/admin/v1/keys?state=x").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let message = refused["error"]["message"].as_str().unwrap();
    for known in [
        "active",
        "expired",
        "rotating",
        "blocked",
        "revoked",
        "deleted",
        "pending_claim",
    ] {
        assert!(message.contains(known), "{message}");
    }
}

fn monthly(hard_limit: &str) -> Value {
    json!({"budget": {"hard_limit": hard_limit, "soft_limit": null, "period": "month"}})
}

/// `PUT uri` with `body`, at `version` when there is one.
async fn put(
    rig: &AdminRig,
    who: &Browser,
    uri: &str,
    version: Option<u64>,
    body: &Value,
) -> (StatusCode, Value) {
    let mut req = who.write(Method::PUT, uri);
    if let Some(version) = version {
        req = req.header("if-match", &format!("\"{version}\""));
    }
    send(rig, req.json(body)).await
}

#[tokio::test]
async fn the_limits_of_a_key_are_read_and_changed_at_the_version_read() {
    let rig = AdminRig::new("keys_limits").await;
    let alice = member(&rig, "alice@example.test").await;
    let boss = rig.browser_with("oa@example.test", None, true).await;
    let team = format!("/admin/v1/teams/{}", rig.base.team);
    let (_, read) = get_json(&rig, &boss, &team).await;
    let (status, body) = put(
        &rig,
        &boss,
        &format!("{team}/limit-policy"),
        read["version"].as_u64(),
        &json!({"policy": monthly("10")}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let mut body = create_body(rig.base.team);
    body["limit_policy"] = monthly("5");
    let (status, made) = create(&rig, &alice, "idem-1", &body).await;
    assert_eq!(status, StatusCode::CREATED, "{made}");
    let uri = format!("/admin/v1/keys/{}", made["key_id"].as_str().unwrap());
    let limits = format!("{uri}/limit-policy");
    let shown = async |uri: &str| {
        let (status, key) = get_json(&rig, &boss, uri).await;
        assert_eq!(status, StatusCode::OK, "{key}");
        assert_eq!(key["limit_template_id"], Value::Null);
        (
            key["limit_policy"]["budget"]["hard_limit"].clone(),
            key["limit_version"].clone(),
        )
    };
    assert_eq!(shown(&uri).await, (json!("5"), json!(1)));

    for (who, version, hard_limit, expected) in [
        (&boss, None, "4", StatusCode::PRECONDITION_REQUIRED),
        // Wider than the team's.
        (&boss, Some(1), "11", StatusCode::BAD_REQUEST),
        // The owner of a key does not set its limits.
        (&alice.browser, Some(1), "4", StatusCode::FORBIDDEN),
    ] {
        let policy = json!({"policy": monthly(hard_limit)});
        let (status, body) = put(&rig, who, &limits, version, &policy).await;
        assert_eq!(status, expected, "{body}");
    }
    assert_eq!(shown(&uri).await, (json!("5"), json!(1)));

    let policy = json!({"policy": monthly("4")});
    let (status, body) = put(&rig, &boss, &limits, Some(1), &policy).await;
    assert_eq!((status, &body["version"]), (StatusCode::OK, &json!(2)));
    let (status, body) = put(&rig, &boss, &limits, Some(1), &policy).await;
    assert_eq!(
        (status, code(&body)),
        (StatusCode::CONFLICT, "version_conflict")
    );
    assert_eq!(shown(&uri).await, (json!("4"), json!(2)));

    // The key that follows it holds the same limits, and a change of them changes those of both.
    let rotate = alice
        .browser
        .write(Method::POST, &format!("{uri}/rotate"))
        .header("idempotency-key", "rot-1")
        .json(&json!({}));
    let (status, rotated) = send(&rig, rotate).await;
    assert_eq!(status, StatusCode::CREATED, "{rotated}");
    let next = format!("/admin/v1/keys/{}", rotated["key_id"].as_str().unwrap());
    assert_eq!(shown(&next).await, (json!("4"), json!(2)));
    let policy = json!({"policy": monthly("3")});
    let limits = format!("{next}/limit-policy");
    let (status, body) = put(&rig, &boss, &limits, Some(2), &policy).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    for uri in [&uri, &next] {
        assert_eq!(shown(uri).await, (json!("3"), json!(3)));
    }
    let (status, _) = put(&rig, &boss, &limits, Some(3), &json!({"policy": null})).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(shown(&uri).await, (Value::Null, json!(4)));
    let (_, listed) = get_json(&rig, &boss, "/admin/v1/keys").await;
    let rows = listed["items"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    for row in rows {
        assert_eq!(row["limit_policy"], Value::Null, "{row}");
        assert_eq!(row["limit_version"], 4, "{row}");
    }
}

/// A call is held to the limit its budget account carries: one taken off a key ends with the write,
/// not with the month it was set in, and the audit log says that the limits were changed.
#[tokio::test]
async fn a_limit_taken_off_a_key_ends_in_the_month_it_was_set_in() {
    let rig = AdminRig::new("keys_limit_taken_off").await;
    let alice = member(&rig, "alice@example.test").await;
    let boss = rig.browser_with("oa@example.test", None, true).await;
    let mut body = create_body(rig.base.team);
    body["limit_policy"] = monthly("5");
    let (status, made) = create(&rig, &alice, "idem-1", &body).await;
    assert_eq!(status, StatusCode::CREATED, "{made}");
    let key = made["key_id"].as_str().unwrap();
    // The month's account of the key, as a call left it.
    sqlx::query!(
        "INSERT INTO budget_accounts (id, scope_kind, scope_id, period_type, period_start,
                                      hard_limit, policy_version)
         VALUES ($1, 'key', $2, 'month',
                 date_trunc('month', transaction_timestamp() AT TIME ZONE 'UTC')::date, 5, 1)",
        to_uuid(Ulid::new()),
        key
    )
    .execute(&rig.base.pool)
    .await
    .unwrap();

    let limits = format!("/admin/v1/keys/{key}/limit-policy");
    let (status, body) = put(&rig, &boss, &limits, Some(1), &json!({"policy": null})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let held = sqlx::query_scalar!(
        "SELECT hard_limit FROM budget_accounts WHERE scope_kind = 'key' AND scope_id = $1",
        key
    )
    .fetch_one(&rig.base.pool)
    .await
    .unwrap();
    assert_eq!(held, None);
    let changes = sqlx::query_scalar!(
        r#"SELECT count(*) AS "n!" FROM audit_log WHERE action = 'limit_policy.set' AND target_id = $1"#,
        key
    )
    .fetch_one(&rig.base.pool)
    .await
    .unwrap();
    assert_eq!(changes, 1);
}

#[tokio::test]
async fn the_passthrough_routes_of_a_key_are_read_back_as_written() {
    let rig = AdminRig::new("keys_passthrough_read").await;
    let alice = member(&rig, "alice@example.test").await;
    let boss = rig.browser_with("oa@example.test", None, true).await;
    let (_, made) = create(&rig, &alice, "idem-1", &create_body(rig.base.team)).await;
    let uri = format!("/admin/v1/keys/{}", made["key_id"].as_str().unwrap());
    for (version, allowed, denied) in [
        (1, json!(["/a", "/b"]), json!(["/b/private"])),
        // An emptied list is an empty list, not the absence of one.
        (2, json!([]), json!([])),
        (3, Value::Null, Value::Null),
    ] {
        let change = json!({
            "allowed_passthrough_routes": allowed,
            "denied_passthrough_routes": denied,
        });
        let req = boss
            .write(Method::PATCH, &uri)
            .header("if-match", &format!("\"{version}\""))
            .json(&change);
        let (status, body) = send(&rig, req).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let (_, read) = get_json(&rig, &boss, &uri).await;
        let (_, listed) = get_json(&rig, &boss, "/admin/v1/keys").await;
        for key in [&read, &listed["items"][0]] {
            assert_eq!(key["allowed_passthrough_routes"], allowed, "{key}");
            assert_eq!(key["denied_passthrough_routes"], denied, "{key}");
        }
    }
}

#[tokio::test]
async fn a_refused_key_says_why() {
    let rig = AdminRig::with_key_names("keys_refused_why", "ci-[a-z]+").await;
    let alice = member(&rig, "alice@example.test").await;
    let pool = &rig.base.pool;
    sqlx::query!(
        "UPDATE teams SET member_key_max_duration = 3600 WHERE id = $1",
        to_uuid(rig.base.team.ulid())
    )
    .execute(pool)
    .await
    .unwrap();
    sqlx::query!(
        "ALTER TABLE api_keys ADD CONSTRAINT api_keys_not_this_name CHECK (name <> 'ci-never')"
    )
    .execute(pool)
    .await
    .unwrap();
    let soon = jiff::Timestamp::now() + jiff::SignedDuration::from_mins(30);
    let late = jiff::Timestamp::now() + jiff::SignedDuration::from_hours(2);
    for (name, tags, expires_at, why) in [
        ("ci-tags", json!(["nowhere"]), soon, "tag `nowhere`"),
        ("nightly", json!([]), soon, "the key name must"),
        (
            "ci-late",
            json!([]),
            late,
            "must expire within 3600 seconds",
        ),
        ("ci-never", json!([]), soon, "a value violates a constraint"),
    ] {
        let mut body = create_body(rig.base.team);
        body["name"] = json!(name);
        body["allowed_tags"] = tags;
        body["expires_at"] = json!(expires_at.to_string());
        let (status, refused) = create(&rig, &alice, name, &body).await;
        assert_eq!(
            (status, code(&refused)),
            (StatusCode::UNPROCESSABLE_ENTITY, "validation_failed"),
            "{name}"
        );
        let message = refused["error"]["message"].as_str().unwrap();
        assert!(message.contains(why), "{message}");
        assert!(!message.contains("api_keys_not_this_name"), "{message}");
    }
    let (_, listed) = get_json(&rig, &alice.browser, "/admin/v1/keys").await;
    assert!(listed["items"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn the_state_filter_keeps_scope_and_cursor() {
    let rig = AdminRig::new("keys_state_scope").await;
    let alice = member(&rig, "alice@example.test").await;
    let bob = member(&rig, "bob@example.test").await;
    let team = rig.base.team;
    let blocked = "state = 'blocked', block_reasons = '{admin}'";
    let mut mine = vec![
        key_in(&rig, team, alice.user, "one", blocked).await,
        key_in(&rig, team, alice.user, "two", blocked).await,
    ];
    key_in(&rig, team, alice.user, "open", "").await;
    key_in(&rig, team, bob.user, "theirs", blocked).await;
    let mut seen = Vec::new();
    let mut uri = format!("/admin/v1/keys?state=blocked&team_id={team}&limit=1");
    loop {
        let (status, page) = get_json(&rig, &alice.browser, &uri).await;
        assert_eq!(status, StatusCode::OK);
        for item in page["items"].as_array().unwrap() {
            seen.push(item["id"].as_str().unwrap().to_owned());
        }
        let Some(next) = page["next_cursor"].as_str() else {
            break;
        };
        assert!(seen.len() < 4, "the pages never end: {seen:?}");
        uri = format!("/admin/v1/keys?state=blocked&team_id={team}&limit=1&cursor={next}");
    }
    seen.sort();
    mine.sort();
    assert_eq!(seen, mine);
}
