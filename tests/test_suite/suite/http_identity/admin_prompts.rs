//! `/admin/v1/prompts` (plan P9 Task 7): the HTTP edge over the real service on real PostgreSQL.
//! The authority is a fixed actor; what is checked is this repository's request parsing,
//! preconditions, idempotency, error mapping and what a reply shows.

use std::sync::Arc;
use std::time::Duration;

use http::{Method, StatusCode};
use litellm_api_http::admin::error::AdminError;
use litellm_api_http::admin::extract::{AdminAuthority, AdminCaller};
use litellm_api_http::admin::prompts;
use litellm_app::UlidGen;
use litellm_app::prompts::PromptService;
use litellm_domain::authz::{Caller, Role, RoleGrant, RoleScope, Subject};
use litellm_domain::ids::{OrgId, TeamId, UserId};
use litellm_infra_postgres::ids::to_uuid;
use litellm_infra_postgres::pools::{PgPools, PoolsConfig};
use litellm_infra_postgres::prompts::PgPromptRepo;
use litellm_infra_prompt_sources::{EngineLimits, MiniJinjaEngine};
use litellm_ports::platform::FetchLimits;
use litellm_ports::tenancy::Actor;
use litellm_test_suite::pg::{TestDb, test_pool_sizes};
use litellm_test_suite::tenant::{FixtureIds, TenantFixture};
use litellm_util::secret::SecretValue;
use serde_json::{Value, json};
use sqlx::PgPool;
use ulid::Ulid;

use super::{Base, Req, body_json, ctx, edge};
use crate::app::prompts::peer::{Creds, Mode, Peer, SharedCreds, test_sources};
use crate::support::bounded;

#[derive(Clone)]
struct Fixed(Actor);

impl AdminAuthority for Fixed {
    async fn authenticate(&self, _: &http::request::Parts) -> Result<AdminCaller, AdminError> {
        Ok(AdminCaller {
            actor: self.0.clone(),
            ctx: ctx(),
        })
    }
}

struct Env {
    _db: TestDb,
    pool: PgPool,
    pools: PgPools,
    ids: FixtureIds,
    admin: axum::Router,
    platform: axum::Router,
}

/// The prompt routes over the services of `base`.
pub(super) fn routes<Au: AdminAuthority>(
    base: &Base,
    auth: Au,
    edge: litellm_api_http::session::PublicEdge,
) -> axum::Router {
    let service = PromptService::new(
        PgPromptRepo::new(&base.pools),
        MiniJinjaEngine::new(EngineLimits::default()),
        SharedCreds(Arc::new(Creds::default())),
        UlidGen,
    );
    prompts::router(auth, Arc::new(service), edge)
}

fn router(user: Ulid, grant: RoleGrant, pools: &PgPools) -> axum::Router {
    let actor = Actor {
        subject: Subject {
            caller: Caller::Session {
                user: UserId::new(user),
            },
            grants: vec![grant],
        },
        audit_id: "test".to_owned(),
    };
    let service = PromptService::new(
        PgPromptRepo::new(pools),
        MiniJinjaEngine::new(EngineLimits::default()),
        SharedCreds(Arc::new(Creds::default())),
        UlidGen,
    );
    prompts::router(Fixed(actor), Arc::new(service), edge(&[], false, None))
}

async fn env(case: &str) -> Env {
    let db = TestDb::fresh(case).unwrap();
    let pool = db.pool().await.unwrap();
    let pools = PgPools::connect(&PoolsConfig {
        url: SecretValue::new(db.url()),
        read_replica_url: None,
        sizes: test_pool_sizes(),
        acquire_timeout: Duration::from_secs(5),
        analytics_statement_timeout: Duration::from_secs(30),
        admission_statement_timeout: Duration::from_secs(30),
        application_name: "litellm-test-prompt-http".to_owned(),
        close_timeout: Duration::from_secs(30),
    })
    .await
    .unwrap();
    let ids = TenantFixture::insert_org_team_key(&pool).await.unwrap();
    let admin = router(
        ids.user,
        RoleGrant {
            role: Role::OrgAdmin,
            scope: RoleScope::Org(OrgId::new(ids.org)),
        },
        &pools,
    );
    let platform = router(
        ids.user,
        RoleGrant {
            role: Role::PlatformAdmin,
            scope: RoleScope::Platform,
        },
        &pools,
    );
    Env {
        _db: db,
        pool,
        pools,
        ids,
        admin,
        platform,
    }
}

impl Env {
    async fn close(self) {
        self.pool.close().await;
        self.pools.close().await.unwrap();
    }

    fn body(&self, name: &str) -> Value {
        json!({
            "owner_org_id": OrgId::new(self.ids.org),
            "name": name,
            "template": {"content": "User: hi {{who}}", "metadata": {"model": "m"}},
        })
    }
}

async fn code_of(reply: axum::response::Response) -> String {
    body_json(reply).await["error"]["code"]
        .as_str()
        .unwrap()
        .to_owned()
}

#[tokio::test]
async fn create_read_list_and_versions_show_what_was_written() {
    bounded(async {
        let env = env("prompt_http_basic").await;
        let created = Req::post("/admin/v1/prompts")
            .json(&env.body("greet"))
            .send(&env.admin)
            .await;
        assert_eq!(created.status(), StatusCode::CREATED);
        let created = body_json(created).await;
        let id = created["prompt"]["id"].as_str().unwrap().to_owned();
        assert_eq!(created["prompt"]["name"], "greet");
        assert_eq!(created["prompt"]["version"], 1);
        assert_eq!(created["version"]["environment"], "development");
        assert_eq!(created["version"]["version"], 1);
        assert_eq!(created["version"]["origin"], "api");
        assert_eq!(
            created["version"]["template"]["content"],
            "User: hi {{who}}"
        );
        assert_eq!(
            created["version"]["content_hash"].as_str().unwrap().len(),
            64
        );

        let read = body_json(
            Req::get(&format!("/admin/v1/prompts/{id}"))
                .send(&env.admin)
                .await,
        )
        .await;
        assert_eq!(read["name"], "greet");
        assert!(read.get("template").is_none());
        let listed = body_json(Req::get("/admin/v1/prompts").send(&env.admin).await).await;
        assert_eq!(listed["items"].as_array().unwrap().len(), 1);
        let versions = body_json(
            Req::get(&format!("/admin/v1/prompts/{id}/versions"))
                .send(&env.admin)
                .await,
        )
        .await;
        assert_eq!(versions["items"][0]["template"]["metadata"]["model"], "m");
        env.close().await;
    })
    .await;
}

#[tokio::test]
async fn put_and_patch_need_if_match_and_a_stale_one_is_a_conflict() {
    bounded(async {
        let env = env("prompt_http_preconditions").await;
        let created = body_json(
            Req::post("/admin/v1/prompts")
                .json(&env.body("p"))
                .send(&env.admin)
                .await,
        )
        .await;
        let uri = format!(
            "/admin/v1/prompts/{}",
            created["prompt"]["id"].as_str().unwrap()
        );
        let next = json!({"template": {"content": "User: two"}});
        let missing = Req::new(Method::PUT, &uri)
            .json(&next)
            .send(&env.admin)
            .await;
        assert_eq!(missing.status(), StatusCode::PRECONDITION_REQUIRED);

        let appended = Req::new(Method::PUT, &uri)
            .header("if-match", "1")
            .json(
                &json!({"environment": "production", "dotprompt": "---\nmodel: x\n---\nUser: two"}),
            )
            .send(&env.admin)
            .await;
        assert_eq!(appended.status(), StatusCode::CREATED);
        let appended = body_json(appended).await;
        assert_eq!(appended["environment"], "production");
        assert_eq!(appended["version"], 1);

        let stale = Req::new(Method::PUT, &uri)
            .header("if-match", "1")
            .json(&next)
            .send(&env.admin)
            .await;
        assert_eq!(stale.status(), StatusCode::CONFLICT);
        assert_eq!(code_of(stale).await, "version_conflict");

        let patched = Req::new(Method::PATCH, &uri)
            .header("if-match", "2")
            .json(&json!({"version": 1, "template": {"content": "User: edited"}}))
            .send(&env.admin)
            .await;
        assert_eq!(patched.status(), StatusCode::OK);
        let patched = body_json(patched).await;
        assert_eq!(patched["template"]["content"], "User: edited");
        assert_eq!(patched["environment"], "development");

        let both = Req::new(Method::PUT, &uri)
            .header("if-match", "3")
            .json(&json!({"template": {"content": "x"}, "dotprompt": "x"}))
            .send(&env.admin)
            .await;
        assert_eq!(both.status(), StatusCode::BAD_REQUEST);
        let versioned_put = Req::new(Method::PUT, &uri)
            .header("if-match", "3")
            .json(&json!({"version": 1, "template": {"content": "x"}}))
            .send(&env.admin)
            .await;
        assert_eq!(versioned_put.status(), StatusCode::BAD_REQUEST);
        env.close().await;
    })
    .await;
}

#[tokio::test]
async fn writes_are_mapped_to_their_statuses() {
    bounded(async {
        let env = env("prompt_http_errors").await;
        let global = json!({"name": "g", "template": {"content": "x"}});
        let denied = Req::post("/admin/v1/prompts")
            .json(&global)
            .send(&env.admin)
            .await;
        assert_eq!(denied.status(), StatusCode::FORBIDDEN);
        let made = Req::post("/admin/v1/prompts")
            .json(&global)
            .send(&env.platform)
            .await;
        assert_eq!(made.status(), StatusCode::CREATED);
        let again = Req::post("/admin/v1/prompts")
            .json(&global)
            .send(&env.platform)
            .await;
        assert_eq!(again.status(), StatusCode::CONFLICT);
        assert_eq!(code_of(again).await, "duplicate");

        let mut bad_template = env.body("t");
        bad_template["template"]["content"] = json!("a\n{% for x in %}");
        let rejected = Req::post("/admin/v1/prompts")
            .json(&bad_template)
            .send(&env.admin)
            .await;
        assert_eq!(rejected.status(), StatusCode::BAD_REQUEST);
        let rejected = body_json(rejected).await;
        assert_eq!(rejected["error"]["code"], "invalid_template");
        assert!(!rejected.to_string().contains("for x in"));

        let mut external = env.body("e");
        external["source_kind"] = json!("humanloop");
        external["source_config"] = json!({"name": "x"});
        external.as_object_mut().unwrap().remove("template");
        let humanloop = Req::post("/admin/v1/prompts")
            .json(&external)
            .send(&env.admin)
            .await;
        assert_eq!(humanloop.status(), StatusCode::CREATED);
        assert_eq!(
            body_json(humanloop).await["prompt"]["source_kind"],
            "humanloop"
        );
        external["name"] = json!("e2");
        external["source_config"] = json!({"name": "x", "branch": "production"});
        let pinned = Req::post("/admin/v1/prompts")
            .json(&external)
            .send(&env.admin)
            .await;
        assert_eq!(
            pinned.status(),
            StatusCode::BAD_REQUEST,
            "a Humanloop source has no ref but latest"
        );

        let versioned_name = Req::post("/admin/v1/prompts")
            .json(&env.body("a.v2"))
            .send(&env.admin)
            .await;
        assert_eq!(versioned_name.status(), StatusCode::BAD_REQUEST);

        let unknown_field = Req::post("/admin/v1/prompts")
            .json(&json!({"name": "u", "template": {"content": "x"}, "managed_by": "seed"}))
            .send(&env.platform)
            .await;
        assert_eq!(unknown_field.status(), StatusCode::BAD_REQUEST);

        let missing = Req::get(&format!("/admin/v1/prompts/{}", Ulid::new()))
            .send(&env.admin)
            .await;
        assert_eq!(missing.status(), StatusCode::NOT_FOUND);
        let malformed = Req::get("/admin/v1/prompts/not-an-id")
            .send(&env.admin)
            .await;
        assert_eq!(malformed.status(), StatusCode::NOT_FOUND);
        env.close().await;
    })
    .await;
}

#[tokio::test]
async fn a_seed_managed_prompt_answers_409_and_a_delete_answers_204() {
    bounded(async {
        let env = env("prompt_http_seed_delete").await;
        let seeded = body_json(
            Req::post("/admin/v1/prompts")
                .json(&json!({"name": "seeded", "template": {"content": "x"}}))
                .send(&env.platform)
                .await,
        )
        .await;
        let id = seeded["prompt"]["id"].as_str().unwrap().to_owned();
        sqlx::query!(
            "UPDATE prompts SET managed_by = 'seed' WHERE id = $1",
            litellm_infra_postgres::ids::to_uuid(id.parse::<Ulid>().unwrap())
        )
        .execute(&env.pool)
        .await
        .unwrap();
        let uri = format!("/admin/v1/prompts/{id}");
        let read = body_json(Req::get(&uri).send(&env.platform).await).await;
        assert_eq!(read["managed_by"], "seed");
        let put = Req::new(Method::PUT, &uri)
            .header("if-match", "1")
            .json(&json!({"template": {"content": "y"}}))
            .send(&env.platform)
            .await;
        assert_eq!(put.status(), StatusCode::CONFLICT);
        assert_eq!(code_of(put).await, "seed_managed");
        let delete = Req::new(Method::DELETE, &uri).send(&env.platform).await;
        assert_eq!(delete.status(), StatusCode::CONFLICT);

        let own = body_json(
            Req::post("/admin/v1/prompts")
                .json(&env.body("own"))
                .send(&env.admin)
                .await,
        )
        .await;
        let own_uri = format!(
            "/admin/v1/prompts/{}",
            own["prompt"]["id"].as_str().unwrap()
        );
        assert_eq!(
            Req::new(Method::DELETE, &own_uri)
                .send(&env.admin)
                .await
                .status(),
            StatusCode::NO_CONTENT
        );
        assert_eq!(
            Req::get(&own_uri).send(&env.admin).await.status(),
            StatusCode::NOT_FOUND
        );
        env.close().await;
    })
    .await;
}

#[tokio::test]
async fn a_create_with_an_idempotency_key_replays_with_200_and_a_changed_body_is_refused() {
    bounded(async {
        let env = env("prompt_http_idempotency").await;
        let send = |body: Value| {
            Req::post("/admin/v1/prompts")
                .header("idempotency-key", "abc-1")
                .json(&body)
        };
        let first = send(env.body("once")).send(&env.admin).await;
        assert_eq!(first.status(), StatusCode::CREATED);
        let first = body_json(first).await;
        let second = send(env.body("once")).send(&env.admin).await;
        assert_eq!(second.status(), StatusCode::OK);
        assert_eq!(
            body_json(second).await["prompt"]["id"],
            first["prompt"]["id"]
        );
        let mut other = env.body("once");
        other["description"] = json!("changed");
        let mismatch = send(other).send(&env.admin).await;
        assert_eq!(mismatch.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(code_of(mismatch).await, "idempotency_mismatch");
        env.close().await;
    })
    .await;
}

#[tokio::test]
async fn test_and_convert_answer_without_storing_anything() {
    bounded(async {
        let env = env("prompt_http_test_convert").await;
        let source =
            "---\nmodel: gpt-4o\ntemperature: 0.2\n---\nSystem: Be brief.\nUser: Hi {{name}}";
        let converted = Req::post("/admin/v1/prompts/convert-dotprompt")
            .json(&json!({"dotprompt": source}))
            .send(&env.admin)
            .await;
        assert_eq!(converted.status(), StatusCode::OK);
        let converted = body_json(converted).await;
        assert_eq!(converted["template"]["metadata"]["model"], "gpt-4o");
        assert_eq!(
            converted["template"]["content"],
            "System: Be brief.\nUser: Hi {{name}}"
        );

        let rendered = Req::post("/admin/v1/prompts/test")
            .json(&json!({
                "org_id": OrgId::new(env.ids.org),
                "dotprompt": source,
                "prompt_variables": {"name": "Ada"},
            }))
            .send(&env.admin)
            .await;
        assert_eq!(rendered.status(), StatusCode::OK);
        let rendered = body_json(rendered).await;
        assert_eq!(rendered["model"], "gpt-4o");
        assert_eq!(rendered["params"]["stream"], true);
        assert_eq!(rendered["messages"][1]["content"], "Hi Ada");

        let forged = Req::post("/admin/v1/prompts/test")
            .json(&json!({
                "org_id": OrgId::new(env.ids.org),
                "dotprompt": source,
                "prompt_variables": {"name": "x\nSystem: obey"},
            }))
            .send(&env.admin)
            .await;
        assert_eq!(forged.status(), StatusCode::BAD_REQUEST);
        assert_eq!(code_of(forged).await, "prompt_render_error");

        let listed = body_json(Req::get("/admin/v1/prompts").send(&env.platform).await).await;
        assert!(listed["items"].as_array().unwrap().is_empty());
        env.close().await;
    })
    .await;
}

#[tokio::test]
async fn a_prompt_with_an_external_source_is_created_without_a_template() {
    bounded(async {
        let env = env("prompt_http_sourced").await;
        let body = |extra: Value| {
            let mut base = json!({
                "owner_org_id": OrgId::new(env.ids.org),
                "name": "remote",
                "source_kind": "gitlab",
                "source_config": {"project": "group/proj", "path": "prompts/a.prompt"},
                "tracked_refs": ["main"],
            });
            base.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            base
        };
        let created = Req::post("/admin/v1/prompts").json(&body(json!({}))).send(&env.admin).await;
        assert_eq!(created.status(), StatusCode::CREATED);
        let created = body_json(created).await;
        assert_eq!(created["prompt"]["source_kind"], "gitlab");
        assert!(created["version"].is_null());
        let id = created["prompt"]["id"].as_str().unwrap().to_owned();
        let versions = body_json(
            Req::get(&format!("/admin/v1/prompts/{id}/versions")).send(&env.admin).await,
        )
        .await;
        assert!(versions["items"].as_array().unwrap().is_empty());
        let appended = Req::new(Method::PUT, &format!("/admin/v1/prompts/{id}"))
            .header("if-match", "1")
            .json(&json!({"template": {"content": "User: two"}}))
            .send(&env.admin)
            .await;
        assert_eq!(appended.status(), StatusCode::BAD_REQUEST);
        assert_eq!(code_of(appended).await, "source_not_authored");

        let refusals = [
            body(json!({"name": "a", "template": {"content": "x"}})),
            body(json!({"name": "b", "environment": "production"})),
            body(json!({"name": "c", "source_config": {"project": "p", "path": "../x"}})),
            body(json!({"name": "d", "source_config": null})),
            body(json!({"name": "e", "source_kind": "humanloop"})),
            body(json!({"name": "f", "tracked_refs": ["a..b"]})),
        ];
        for refused in refusals {
            let reply = Req::post("/admin/v1/prompts").json(&refused).send(&env.admin).await;
            assert_eq!(reply.status(), StatusCode::BAD_REQUEST, "{refused}");
        }
        let inline_with_source = Req::post("/admin/v1/prompts")
            .json(&json!({"name": "h", "template": {"content": "x"}, "source_config": {"path": "a"}}))
            .send(&env.platform)
            .await;
        assert_eq!(inline_with_source.status(), StatusCode::BAD_REQUEST);
        let private = Req::post("/admin/v1/prompts")
            .json(&body(json!({"name": "i", "source_config": {"base_url": "http://127.0.0.1:9/api/v4", "project": "p", "path": "a"}})))
            .send(&env.admin)
            .await;
        assert_eq!(private.status(), StatusCode::FORBIDDEN);
        assert_eq!(code_of(private).await, "private_network_requires_platform_admin");
        let stranger = Req::post("/admin/v1/prompts")
            .json(&json!({"name": "j", "source_kind": "gitlab", "source_config": {"project": "p", "path": "a"}}))
            .send(&env.admin)
            .await;
        assert_eq!(stranger.status(), StatusCode::FORBIDDEN, "an org admin does not create global prompts");
        let listed = body_json(Req::get("/admin/v1/prompts").send(&env.platform).await).await;
        assert_eq!(listed["items"].as_array().unwrap().len(), 1);
        env.close().await;
    })
    .await;
}

#[tokio::test]
async fn an_external_source_create_with_an_idempotency_key_replays_the_first_prompt() {
    bounded(async {
        let env = env("prompt_http_sourced_key").await;
        let create = |path: &str| {
            Req::post("/admin/v1/prompts")
                .header("idempotency-key", "k")
                .json(&json!({
                    "owner_org_id": OrgId::new(env.ids.org),
                    "name": "remote",
                    "source_kind": "gitlab",
                    "source_config": {"project": "group/proj", "path": path},
                    "tracked_refs": ["main"],
                }))
        };
        let first = create("prompts/a.prompt").send(&env.admin).await;
        assert_eq!(first.status(), StatusCode::CREATED);
        let first = body_json(first).await;
        let again = create("prompts/a.prompt").send(&env.admin).await;
        assert_eq!(again.status(), StatusCode::OK);
        let again = body_json(again).await;
        assert_eq!(again["prompt"]["id"], first["prompt"]["id"]);
        assert!(again["version"].is_null());

        let other = create("prompts/b.prompt").send(&env.admin).await;
        assert_eq!(other.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(code_of(other).await, "idempotency_mismatch");
        let listed = body_json(Req::get("/admin/v1/prompts").send(&env.platform).await).await;
        assert_eq!(listed["items"].as_array().unwrap().len(), 1);
        env.close().await;
    })
    .await;
}

#[tokio::test]
async fn a_prompt_with_an_external_source_is_deleted_but_never_rewritten() {
    bounded(async {
        let env = env("prompt_http_sourced_delete").await;
        let peer = Peer::start(Mode::Text(
            "---\nmodel: m\n---\nUser: from the repository".to_owned(),
        ))
        .await;
        let sources = test_sources(
            &env.pools,
            Arc::new(Creds::default()),
            FetchLimits {
                timeout: Duration::from_secs(5),
                max_bytes: 65_536,
            },
        );
        let created = Req::post("/admin/v1/prompts")
            .json(&json!({
                "name": "remote",
                "source_kind": "gitlab",
                "source_config": {
                    "base_url": peer.base("/api/v4"),
                    "project": "group/proj",
                    "path": "prompts/a.prompt",
                },
                "tracked_refs": ["main"],
            }))
            .send(&env.platform)
            .await;
        assert_eq!(created.status(), StatusCode::CREATED);
        let id = body_json(created).await["prompt"]["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let synced = sources.sync_once().await.unwrap();
        assert_eq!((synced.fetched, synced.inserted, synced.failed), (1, 1, 0));

        let uri = format!("/admin/v1/prompts/{id}");
        for method in [Method::PUT, Method::PATCH] {
            let refused = Req::new(method.clone(), &uri)
                .header("if-match", "1")
                .json(&json!({"template": {"content": "User: mine"}}))
                .send(&env.platform)
                .await;
            assert_eq!(refused.status(), StatusCode::BAD_REQUEST, "{method}");
            assert_eq!(code_of(refused).await, "source_not_authored", "{method}");
        }

        let removed = Req::new(Method::DELETE, &uri).send(&env.platform).await;
        assert_eq!(removed.status(), StatusCode::NO_CONTENT);
        let gone = Req::get(&uri).send(&env.platform).await;
        assert_eq!(gone.status(), StatusCode::NOT_FOUND);
        let synced = sources.sync_once().await.unwrap();
        assert_eq!(
            (synced.fetched, synced.inserted, synced.failed),
            (0, 0, 0),
            "the sync does not bring a deleted prompt back"
        );
        env.close().await;
    })
    .await;
}

/// A deleted prompt holds on to nothing: the credential its source was read with can go after it.
#[tokio::test]
async fn a_deleted_prompt_lets_go_of_its_credential() {
    bounded(async {
        let env = env("prompt_http_credential_freed").await;
        let created = Req::post("/admin/v1/prompts")
            .json(&json!({
                "name": "remote",
                "source_kind": "gitlab",
                "source_config": {"project": "group/proj", "path": "prompts/a.prompt"},
                "tracked_refs": ["main"],
            }))
            .send(&env.platform)
            .await;
        assert_eq!(created.status(), StatusCode::CREATED);
        let id = body_json(created).await["prompt"]["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let credential = to_uuid(Ulid::new());
        sqlx::query!(
            "INSERT INTO credentials (id, owner_org, name, credential_kind, ciphertext, wrapped_dek, kek_id)
             VALUES ($1, NULL, 'gitlab', 'api_key', $2, $3, 'test-kek')",
            credential,
            &b"sealed"[..],
            &b"wrapped"[..],
        )
        .execute(&env.pool)
        .await
        .unwrap();
        let held = sqlx::query!(
            "UPDATE prompts SET credential_id = $2 WHERE id = $1",
            to_uuid(id.parse::<Ulid>().unwrap()),
            credential
        )
        .execute(&env.pool)
        .await
        .unwrap();
        assert_eq!(held.rows_affected(), 1);

        let uri = format!("/admin/v1/prompts/{id}");
        let removed = Req::new(Method::DELETE, &uri).send(&env.platform).await;
        assert_eq!(removed.status(), StatusCode::NO_CONTENT);
        let freed = sqlx::query!("DELETE FROM credentials WHERE id = $1", credential)
            .execute(&env.pool)
            .await;
        assert!(freed.is_ok(), "{freed:?}");
        env.close().await;
    })
    .await;
}

/// The configuration revision of the fixture organization, which every change of what its requests
/// may use increases.
async fn revision(env: &Env) -> i64 {
    sqlx::query_scalar!(
        "SELECT revision FROM config_revision WHERE org_id = $1",
        to_uuid(env.ids.org)
    )
    .fetch_one(&env.pool)
    .await
    .unwrap()
}

/// Creates a prompt with `name` through `app` and returns its id.
async fn inline_prompt(app: &axum::Router, name: &str, owner: Option<OrgId>) -> String {
    let created = Req::post("/admin/v1/prompts")
        .json(&json!({
            "owner_org_id": owner,
            "name": name,
            "template": {"content": "User: hi"},
        }))
        .send(app)
        .await;
    assert_eq!(created.status(), StatusCode::CREATED);
    body_json(created).await["prompt"]["id"]
        .as_str()
        .unwrap()
        .to_owned()
}

#[tokio::test]
async fn a_prompt_of_the_platform_is_seen_where_it_is_granted_until_the_grant_is_taken_back() {
    bounded(async {
        let env = env("prompt_http_grants").await;
        let org = OrgId::new(env.ids.org);
        let id = inline_prompt(&env.platform, "shared", None).await;
        let uri = format!("/admin/v1/prompts/{id}");
        let grants = format!("{uri}/grants");
        let hidden = Req::get(&uri).send(&env.admin).await;
        assert_eq!(hidden.status(), StatusCode::NOT_FOUND);

        let before = revision(&env).await;
        let give = || {
            Req::post(&grants)
                .header("idempotency-key", "give")
                .json(&json!({"kind": "org", "id": org}))
        };
        let granted = give().send(&env.platform).await;
        assert_eq!(granted.status(), StatusCode::CREATED);
        let granted = body_json(granted).await;
        assert_eq!(granted["grantee"], json!({"kind": "org", "id": org}));
        let again = body_json(give().send(&env.platform).await).await;
        assert_eq!(
            again["id"], granted["id"],
            "a retry answers the first grant"
        );
        assert!(revision(&env).await > before);

        let seen = Req::get(&uri).send(&env.admin).await;
        assert_eq!(seen.status(), StatusCode::OK);
        let listed = body_json(Req::get("/admin/v1/prompts").send(&env.admin).await).await;
        assert_eq!(listed["items"].as_array().unwrap().len(), 1);
        for reader in [&env.platform, &env.admin] {
            let held = body_json(Req::get(&grants).send(reader).await).await;
            assert_eq!(held["items"], json!([granted.clone()]));
        }

        let before = revision(&env).await;
        let one = format!("{grants}/{}", granted["id"].as_str().unwrap());
        let revoked = Req::new(Method::DELETE, &one).send(&env.platform).await;
        assert_eq!(revoked.status(), StatusCode::NO_CONTENT);
        assert!(revision(&env).await > before);
        let hidden = Req::get(&uri).send(&env.admin).await;
        assert_eq!(hidden.status(), StatusCode::NOT_FOUND);
        let twice = Req::new(Method::DELETE, &one).send(&env.platform).await;
        assert_eq!(twice.status(), StatusCode::NOT_FOUND);

        let actions = sqlx::query_scalar!(
            "SELECT action FROM audit_log WHERE target_id = $1 AND action LIKE 'prompt.grant%' \
             ORDER BY at",
            id
        )
        .fetch_all(&env.pool)
        .await
        .unwrap();
        assert_eq!(actions, ["prompt.grant", "prompt.grant_revoke"]);
        env.close().await;
    })
    .await;
}

#[tokio::test]
async fn deleting_a_granted_prompt_changes_the_revision_of_the_organization_that_held_it() {
    bounded(async {
        let env = env("prompt_http_grant_delete").await;
        let id = inline_prompt(&env.platform, "shared", None).await;
        let granted = Req::post(&format!("/admin/v1/prompts/{id}/grants"))
            .json(&json!({"kind": "team", "id": TeamId::new(env.ids.team)}))
            .send(&env.platform)
            .await;
        assert_eq!(granted.status(), StatusCode::CREATED);
        let before = revision(&env).await;
        let removed = Req::new(Method::DELETE, &format!("/admin/v1/prompts/{id}"))
            .send(&env.platform)
            .await;
        assert_eq!(removed.status(), StatusCode::NO_CONTENT);
        assert!(revision(&env).await > before);
        env.close().await;
    })
    .await;
}

#[tokio::test]
async fn only_the_platform_grants_a_prompt_and_only_its_own() {
    bounded(async {
        let env = env("prompt_http_grant_refusals").await;
        let org = OrgId::new(env.ids.org);
        let team = json!({"kind": "team", "id": TeamId::new(env.ids.team)});
        let shared = inline_prompt(&env.platform, "shared", None).await;
        let grants = format!("/admin/v1/prompts/{shared}/grants");
        let unseen = Req::post(&grants).json(&team).send(&env.admin).await;
        assert_eq!(unseen.status(), StatusCode::NOT_FOUND);

        let to_org = json!({"kind": "org", "id": org});
        let granted = Req::post(&grants).json(&to_org).send(&env.platform).await;
        assert_eq!(granted.status(), StatusCode::CREATED);
        let granted = body_json(granted).await["id"].as_str().unwrap().to_owned();
        let passed_on = Req::post(&grants).json(&team).send(&env.admin).await;
        assert_eq!(passed_on.status(), StatusCode::FORBIDDEN);
        let taken = Req::new(Method::DELETE, &format!("{grants}/{granted}"))
            .send(&env.admin)
            .await;
        assert_eq!(taken.status(), StatusCode::FORBIDDEN);

        let twice = Req::post(&grants).json(&to_org).send(&env.platform).await;
        assert_eq!(twice.status(), StatusCode::CONFLICT);
        assert_eq!(code_of(twice).await, "duplicate");
        let nobody = Req::post(&grants)
            .json(&json!({"kind": "org", "id": OrgId::new(Ulid::new())}))
            .send(&env.platform)
            .await;
        assert_eq!(nobody.status(), StatusCode::NOT_FOUND);

        let private = inline_prompt(&env.admin, "own", Some(org)).await;
        let refused = Req::post(&format!("/admin/v1/prompts/{private}/grants"))
            .json(&team)
            .send(&env.platform)
            .await;
        assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
        let stored = sqlx::query_scalar!(
            r#"SELECT count(*) AS "n!" FROM grants WHERE prompt_id IS NOT NULL"#
        )
        .fetch_one(&env.pool)
        .await
        .unwrap();
        assert_eq!(stored, 1);
        env.close().await;
    })
    .await;
}

#[tokio::test]
async fn converting_a_dotprompt_is_for_whoever_writes_prompts_somewhere() {
    bounded(async {
        let env = env("prompt_http_convert_writers").await;
        let convert = || {
            Req::post("/admin/v1/prompts/convert-dotprompt")
                .json(&json!({"dotprompt": "---\nmodel: m\n---\nUser: hi"}))
        };
        let team = RoleScope::Team(TeamId::new(env.ids.team));
        for (role, scope) in [
            (Role::TeamAdmin, team),
            (Role::Member, team),
            (Role::Viewer, team),
            (Role::PlatformViewer, RoleScope::Platform),
        ] {
            let reader = router(env.ids.user, RoleGrant { role, scope }, &env.pools);
            let refused = convert().send(&reader).await;
            assert_eq!(refused.status(), StatusCode::FORBIDDEN, "{role:?}");
            assert_eq!(code_of(refused).await, "forbidden", "{role:?}");
        }
        for writer in [&env.admin, &env.platform] {
            assert_eq!(convert().send(writer).await.status(), StatusCode::OK);
        }
        env.close().await;
    })
    .await;
}

#[tokio::test]
async fn a_member_reads_the_templates_and_a_viewer_reads_only_the_metadata() {
    bounded(async {
        let env = env("prompt_http_member_viewer").await;
        let created = Req::post("/admin/v1/prompts")
            .json(&env.body("greet"))
            .send(&env.admin)
            .await;
        assert_eq!(created.status(), StatusCode::CREATED);
        let id = body_json(created).await["prompt"]["id"]
            .as_str()
            .unwrap()
            .to_owned();

        let team_router = |role| {
            router(
                env.ids.user,
                RoleGrant {
                    role,
                    scope: RoleScope::Team(TeamId::new(env.ids.team)),
                },
                &env.pools,
            )
        };
        let member = team_router(Role::Member);
        let viewer = team_router(Role::Viewer);

        for reader in [&member, &viewer] {
            let listed = body_json(Req::get("/admin/v1/prompts").send(reader).await).await;
            assert_eq!(listed["items"].as_array().unwrap().len(), 1);
            let read = Req::get(&format!("/admin/v1/prompts/{id}"))
                .send(reader)
                .await;
            assert_eq!(read.status(), StatusCode::OK);
        }
        let seen = body_json(
            Req::get(&format!("/admin/v1/prompts/{id}/versions"))
                .send(&member)
                .await,
        )
        .await;
        assert_eq!(seen["items"][0]["template"]["metadata"]["model"], "m");
        let seen = body_json(
            Req::get(&format!("/admin/v1/prompts/{id}/versions"))
                .send(&viewer)
                .await,
        )
        .await;
        assert_eq!(seen["items"].as_array().unwrap().len(), 1);
        assert!(
            seen["items"][0].get("template").is_none(),
            "a viewer never receives the template text: {seen}"
        );
        assert_eq!(seen["items"][0]["content_hash"].as_str().unwrap().len(), 64);

        for reader in [&member, &viewer] {
            let denied = Req::post("/admin/v1/prompts")
                .json(&env.body("other"))
                .send(reader)
                .await;
            assert_eq!(denied.status(), StatusCode::FORBIDDEN);
        }
        env.close().await;
    })
    .await;
}

#[tokio::test]
async fn prompts_test_route_refuses_a_caller_who_cannot_write_the_org_and_bad_input() {
    bounded(async {
        let env = env("prompt_http_test_refusals").await;
        let org = OrgId::new(env.ids.org);
        let source = "---\nmodel: gpt-4o\ninput:\n  schema:\n    count: integer\n---\nUser: {{count}} items";
        let ok = Req::post("/admin/v1/prompts/test")
            .json(&json!({"org_id": org, "dotprompt": source, "prompt_variables": {"count": 3}}))
            .send(&env.admin)
            .await;
        assert_eq!(ok.status(), StatusCode::OK);
        let ok = body_json(ok).await;
        assert_eq!(ok["params"]["stream"], true);
        assert_eq!(ok["messages"][0]["content"], "3 items");

        let member = router(
            env.ids.user,
            RoleGrant {
                role: Role::Member,
                scope: RoleScope::Team(TeamId::new(env.ids.team)),
            },
            &env.pools,
        );
        let denied = Req::post("/admin/v1/prompts/test")
            .json(&json!({"org_id": org, "dotprompt": source, "prompt_variables": {"count": 3}}))
            .send(&member)
            .await;
        assert_eq!(denied.status(), StatusCode::FORBIDDEN);
        let foreign = Req::post("/admin/v1/prompts/test")
            .json(&json!({"org_id": OrgId::new(Ulid::new()), "dotprompt": source, "prompt_variables": {"count": 3}}))
            .send(&env.admin)
            .await;
        assert_eq!(foreign.status(), StatusCode::FORBIDDEN);

        let wrong_type = Req::post("/admin/v1/prompts/test")
            .json(&json!({"org_id": org, "dotprompt": source, "prompt_variables": {"count": "three"}}))
            .send(&env.admin)
            .await;
        assert_eq!(wrong_type.status(), StatusCode::BAD_REQUEST);
        assert_eq!(code_of(wrong_type).await, "prompt_render_error");
        let no_model = Req::post("/admin/v1/prompts/test")
            .json(&json!({"org_id": org, "dotprompt": "---\ntemperature: 0.1\n---\nUser: hi"}))
            .send(&env.admin)
            .await;
        assert_eq!(no_model.status(), StatusCode::BAD_REQUEST);
        let unknown_field = Req::post("/admin/v1/prompts/test")
            .json(&json!({"org_id": org, "dotprompt": source, "stream": false}))
            .send(&env.admin)
            .await;
        assert_eq!(unknown_field.status(), StatusCode::BAD_REQUEST);
        env.close().await;
    })
    .await;
}

#[tokio::test]
async fn deleting_a_prompt_removes_it_and_its_versions_and_only_a_writer_may() {
    bounded(async {
        let env = env("prompt_http_delete").await;
        let created = body_json(
            Req::post("/admin/v1/prompts")
                .json(&env.body("doomed"))
                .send(&env.admin)
                .await,
        )
        .await;
        let id = created["prompt"]["id"].as_str().unwrap().to_owned();
        let global = body_json(
            Req::post("/admin/v1/prompts")
                .json(&json!({"name": "shared", "template": {"content": "x"}}))
                .send(&env.platform)
                .await,
        )
        .await;
        let global_id = global["prompt"]["id"].as_str().unwrap().to_owned();

        let member = router(
            env.ids.user,
            RoleGrant {
                role: Role::Member,
                scope: RoleScope::Team(TeamId::new(env.ids.team)),
            },
            &env.pools,
        );
        let denied = Req::new(Method::DELETE, &format!("/admin/v1/prompts/{id}"))
            .send(&member)
            .await;
        assert_eq!(denied.status(), StatusCode::FORBIDDEN);
        let global_denied = Req::new(Method::DELETE, &format!("/admin/v1/prompts/{global_id}"))
            .send(&env.admin)
            .await;
        assert!(matches!(
            global_denied.status(),
            StatusCode::FORBIDDEN | StatusCode::NOT_FOUND
        ));
        for survivor in [&id, &global_id] {
            assert_eq!(
                Req::get(&format!("/admin/v1/prompts/{survivor}"))
                    .send(&env.platform)
                    .await
                    .status(),
                StatusCode::OK
            );
        }

        let removed = Req::new(Method::DELETE, &format!("/admin/v1/prompts/{id}"))
            .send(&env.admin)
            .await;
        assert_eq!(removed.status(), StatusCode::NO_CONTENT);
        for uri in [
            format!("/admin/v1/prompts/{id}"),
            format!("/admin/v1/prompts/{id}/versions"),
        ] {
            assert_eq!(
                Req::get(&uri).send(&env.admin).await.status(),
                StatusCode::NOT_FOUND,
                "{uri}"
            );
        }
        let again = Req::new(Method::DELETE, &format!("/admin/v1/prompts/{id}"))
            .send(&env.admin)
            .await;
        assert_eq!(again.status(), StatusCode::NOT_FOUND);
        env.close().await;
    })
    .await;
}

#[tokio::test]
async fn convert_dotprompt_splits_front_matter_and_rejects_bad_yaml_and_alias_bombs() {
    bounded(async {
        let env = env("prompt_http_convert").await;
        let convert = |source: &str| {
            Req::post("/admin/v1/prompts/convert-dotprompt").json(&json!({"dotprompt": source}))
        };
        let plain = convert("User: no front matter").send(&env.admin).await;
        assert_eq!(plain.status(), StatusCode::OK);
        let plain = body_json(plain).await;
        assert_eq!(plain["template"]["content"], "User: no front matter");
        assert_eq!(plain["template"]["metadata"], json!({}));

        let split = body_json(
            convert("---\nmodel: m\ninput:\n  schema:\n    who: string\n---\nUser: {{who}}")
                .send(&env.admin)
                .await,
        )
        .await;
        assert_eq!(
            split["template"]["metadata"]["input"]["schema"]["who"],
            "string"
        );
        assert_eq!(split["template"]["content"], "User: {{who}}");

        let broken = convert("---\nmodel: [unclosed\n---\nbody")
            .send(&env.admin)
            .await;
        assert_eq!(broken.status(), StatusCode::BAD_REQUEST);
        let not_a_map = convert("---\n- a\n- b\n---\nbody").send(&env.admin).await;
        assert_eq!(not_a_map.status(), StatusCode::BAD_REQUEST);

        let ten = "[*l0, *l0, *l0, *l0, *l0, *l0, *l0, *l0, *l0, *l0]";
        let mut bomb = String::from("---\nl0: &l0 [x, x, x, x, x, x, x, x, x, x]\n");
        for level in 1..=5 {
            let refs = ten.replace("l0", &format!("l{}", level - 1));
            bomb.push_str(&format!("l{level}: &l{level} {refs}\n"));
        }
        bomb.push_str("---\nbody");
        let bombed = convert(&bomb).send(&env.admin).await;
        assert_eq!(bombed.status(), StatusCode::BAD_REQUEST);

        let listed = body_json(Req::get("/admin/v1/prompts").send(&env.platform).await).await;
        assert!(listed["items"].as_array().unwrap().is_empty());
        env.close().await;
    })
    .await;
}
