//! Users, service accounts, end users, tags, limit templates, access groups and grants over HTTP
//! (plan P10 Task 12; design §8.11.2).

use http::{Method, StatusCode};
use litellm_domain::authz::Role;
use litellm_domain::ids::{ApiKeyId, LimitTemplateId, McpServerId, MembershipId, OrgId, TeamId};
use litellm_domain::limits::LimitPolicy;
use litellm_infra_postgres::auth::PgPrincipalRepo;
use litellm_infra_postgres::ids::to_uuid;
use litellm_ports::auth::{OwnerRecord, PrincipalRepo};
use litellm_ports::tenancy::{NewMembership, NewOrg, NewTeam};
use serde_json::{Value, json};
use ulid::Ulid;

use super::admin_identity::{AdminRig, Browser, code};
use super::{PASSWORD, body_json, body_json_or_null};

async fn call(
    rig: &AdminRig,
    who: &Browser,
    method: Method,
    uri: &str,
    version: Option<u64>,
    body: Value,
) -> (StatusCode, Value) {
    let mut req = who.write(method, uri);
    if let Some(version) = version {
        req = req.header("if-match", &version.to_string());
    }
    let resp = req.json(&body).send(&rig.app).await;
    (resp.status(), body_json_or_null(resp).await)
}

async fn get(rig: &AdminRig, who: &Browser, uri: &str) -> (StatusCode, Value) {
    let resp = who.get(uri).send(&rig.app).await;
    (resp.status(), body_json(resp).await)
}

async fn platform(rig: &AdminRig) -> Browser {
    rig.browser_with("pa@example.test", Some(Role::PlatformAdmin), false)
        .await
}

#[tokio::test]
async fn bulk_create_is_atomic_with_the_failing_item_named_and_a_cap_of_three() {
    let rig = AdminRig::new("tenancy_http_bulk").await;
    let root = platform(&rig).await;
    let (status, ok) = call(
        &rig,
        &root,
        Method::POST,
        "/admin/v1/users/bulk-create",
        None,
        json!({"items": [{"email": "a@example.test"}, {"email": "b@example.test"}]}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{ok}");
    assert_eq!(ok["results"].as_array().unwrap().len(), 2);
    let (status, body) = call(
        &rig,
        &root,
        Method::POST,
        "/admin/v1/users/bulk-create",
        None,
        json!({"items": [{"email": "c@example.test"}, {"email": "a@example.test"}]}),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["error"]["details"]["index"], 1);
    let (_, listed) = get(&rig, &root, "/admin/v1/users?q=c@example").await;
    assert!(
        listed["items"].as_array().unwrap().is_empty(),
        "nothing was written"
    );
    let (status, _) = call(
        &rig,
        &root,
        Method::POST,
        "/admin/v1/users/bulk-create",
        None,
        json!({"items": [
            {"email": "d1@example.test"}, {"email": "d2@example.test"},
            {"email": "d3@example.test"}, {"email": "d4@example.test"}
        ]}),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "four items are above the cap of three"
    );
}

#[tokio::test]
async fn org_admin_cannot_write_platform_users_and_the_last_platform_admin_stays() {
    let rig = AdminRig::new("tenancy_http_users").await;
    let root = platform(&rig).await;
    // The rig's own root user is a platform administrator too: take it out, so that the user of
    // the browser is the only one.
    sqlx::query!("UPDATE users SET status = 'disabled' WHERE email = 'root@example.test'")
        .execute(&rig.base.pool)
        .await
        .unwrap();
    let (_, me) = get(&rig, &root, "/admin/v1/me").await;
    let own = me["user_id"].as_str().unwrap().to_owned();
    // The only platform administrator cannot be blocked or deleted.
    for (method, uri) in [
        (Method::POST, format!("/admin/v1/users/{own}/block")),
        (Method::DELETE, format!("/admin/v1/users/{own}")),
    ] {
        let (status, body) = call(&rig, &root, method, &uri, None, json!({})).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(code(&body), "cascade_conflict");
    }
    let boss = rig.browser_with("oa@example.test", None, true).await;
    let (_, read) = get(&rig, &root, &format!("/admin/v1/users/{own}")).await;
    let (status, _) = call(
        &rig,
        &boss,
        Method::PATCH,
        &format!("/admin/v1/users/{own}"),
        Some(read["version"].as_u64().unwrap()),
        json!({"display_name": "hijacked"}),
    )
    .await;
    assert!(status == StatusCode::FORBIDDEN || status == StatusCode::NOT_FOUND);
    let (status, _) = get(&rig, &boss, &format!("/admin/v1/users/{own}")).await;
    assert_eq!(
        status,
        StatusCode::NOT_FOUND,
        "a platform user is outside the organization"
    );
}

#[tokio::test]
async fn tags_end_users_and_templates_round_trip_with_hidden_foreign_rows() {
    let rig = AdminRig::new("tenancy_http_objects").await;
    let boss = rig.browser_with("oa@example.test", None, true).await;
    let org = rig.base.org.to_string();
    // Tags: create, rename with If-Match, delete.
    let (status, tag) = call(
        &rig,
        &boss,
        Method::POST,
        "/admin/v1/tags",
        None,
        json!({"org_id": org, "name": "prod"}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{tag}");
    let tag = tag["id"].as_str().unwrap().to_owned();
    let (_, read) = get(&rig, &boss, &format!("/admin/v1/tags/{tag}")).await;
    let (status, _) = call(
        &rig,
        &boss,
        Method::PATCH,
        &format!("/admin/v1/tags/{tag}"),
        Some(read["version"].as_u64().unwrap()),
        json!({"name": "live"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, cleaned) = call(
        &rig,
        &boss,
        Method::DELETE,
        &format!("/admin/v1/tags/{tag}"),
        None,
        json!({}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(cleaned["cleaned_keys"], 0);
    // End users: create, block twice, delete.
    let (status, eu) = call(
        &rig,
        &boss,
        Method::POST,
        "/admin/v1/end-users",
        None,
        json!({"org_id": org, "external_id": "cust-1"}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{eu}");
    let eu = eu["id"].as_str().unwrap().to_owned();
    for _ in 0..2 {
        let (status, _) = call(
            &rig,
            &boss,
            Method::POST,
            &format!("/admin/v1/end-users/{eu}/block"),
            None,
            json!({}),
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT);
    }
    let (status, _) = call(
        &rig,
        &boss,
        Method::DELETE,
        &format!("/admin/v1/end-users/{eu}"),
        None,
        json!({}),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    // Templates: an organization administrator makes its own, not a global one; a referenced one
    // cannot be deleted.
    let (status, _) = call(
        &rig,
        &boss,
        Method::POST,
        "/admin/v1/limit-policy-templates",
        None,
        json!({"name": "g", "policy": {}}),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, tpl) = call(
        &rig,
        &boss,
        Method::POST,
        "/admin/v1/limit-policy-templates",
        None,
        json!({"owner_org_id": org, "name": "silver", "policy": {}}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{tpl}");
    let tpl = tpl["id"].as_str().unwrap().to_owned();
    let (status, _) = call(
        &rig,
        &boss,
        Method::DELETE,
        &format!("/admin/v1/limit-policy-templates/{tpl}"),
        None,
        json!({}),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn grants_access_groups_and_meta_roles() {
    let rig = AdminRig::new("tenancy_http_grants").await;
    let root = platform(&rig).await;
    let (status, group) = call(
        &rig,
        &root,
        Method::POST,
        "/admin/v1/access-groups",
        None,
        json!({"name": "everyone"}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{group}");
    let group = group["id"].as_str().unwrap().to_owned();
    let (_, read) = get(&rig, &root, &format!("/admin/v1/access-groups/{group}")).await;
    assert_eq!(read["model_group_ids"], json!([]));
    let (status, _) = call(
        &rig,
        &root,
        Method::PUT,
        &format!("/admin/v1/access-groups/{group}/members"),
        None,
        json!({"model_group_ids": []}),
    )
    .await;
    assert_eq!(status, StatusCode::PRECONDITION_REQUIRED);
    let (status, _) = call(
        &rig,
        &root,
        Method::PUT,
        &format!("/admin/v1/access-groups/{group}/members"),
        Some(read["version"].as_u64().unwrap()),
        json!({"model_group_ids": []}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = call(
        &rig,
        &root,
        Method::PUT,
        &format!("/admin/v1/access-groups/{group}/members"),
        Some(2),
        json!({}),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "a write names at least one kind of member"
    );
    let (status, _) = call(
        &rig,
        &root,
        Method::PUT,
        &format!("/admin/v1/access-groups/{group}/members"),
        Some(2),
        json!({"mcp_server_ids": ["not-an-id"]}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = call(
        &rig,
        &root,
        Method::PUT,
        &format!("/admin/v1/access-groups/{group}/members"),
        Some(2),
        json!({"mcp_server_ids": []}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = call(
        &rig,
        &root,
        Method::POST,
        "/admin/v1/grants",
        None,
        json!({"model_group_id": "x", "grantee_kind": "team", "grantee_id": "y"}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, roles) = get(&rig, &root, "/admin/v1/meta/roles").await;
    assert_eq!(status, StatusCode::OK);
    let names: Vec<&str> = roles["roles"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["name"].as_str().unwrap())
        .collect();
    for role in [
        "platform_admin",
        "org_admin",
        "team_admin",
        "project_admin",
        "member",
        "viewer",
        "billing_admin",
        "platform_viewer",
    ] {
        assert!(names.contains(&role), "{role}");
    }
    let viewer = roles["roles"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["name"] == "viewer")
        .unwrap();
    assert!(
        !viewer["permissions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p.as_str().unwrap().ends_with(":write")),
        "a viewer holds no write permission"
    );
}

/// An MCP server row of the rig's database (the same statement as `app::admin::grants_admin`).
async fn mcp_server(rig: &AdminRig, owner: Option<OrgId>, name: &str, status: &str) -> McpServerId {
    let id = McpServerId::new(Ulid::new());
    sqlx::query!(
        "INSERT INTO mcp_servers (id, owner_org, name, transport, url, auth, approval_status)
         VALUES ($1, $2, $3, 'http', 'https://mcp.example.test', '{}', $4)",
        to_uuid(id.ulid()),
        owner.map(|o| to_uuid(o.ulid())),
        name,
        status
    )
    .execute(&rig.base.pool)
    .await
    .unwrap();
    id
}

fn sorted_ids(value: &Value) -> Vec<String> {
    let mut ids: Vec<String> = value
        .as_array()
        .unwrap()
        .iter()
        .map(|id| id.as_str().unwrap().to_owned())
        .collect();
    ids.sort();
    ids
}

/// The served form of the legacy `GET /v1/mcp/access_groups` (appendix A.2 g14, design 8.11.2,
/// P7 Task 31 D5): the access-groups resource lists the groups, and each group reads back its MCP
/// server members (`mcp_server_ids`). An organization's admin reads its own organization's group
/// with the global and own servers it holds.
#[tokio::test]
async fn access_groups_are_listed_and_each_reads_back_its_mcp_server_members() {
    let rig = AdminRig::new("tenancy_http_access_group_mcp").await;
    let root = platform(&rig).await;
    let org = rig.base.org;
    let global = mcp_server(&rig, None, "global_tools", "active").await;
    let own = mcp_server(&rig, Some(org), "own_tools", "active").await;
    // The platform gives the global server to the organization, so its group may hold it.
    sqlx::query!(
        "INSERT INTO grants (id, mcp_server_id, org_id, created_by_user_id)
         SELECT $1, $2, $3, id FROM users WHERE email = 'root@example.test'",
        to_uuid(Ulid::new()),
        to_uuid(global.ulid()),
        to_uuid(org.ulid())
    )
    .execute(&rig.base.pool)
    .await
    .unwrap();
    let create = |body: Value| {
        call(
            &rig,
            &root,
            Method::POST,
            "/admin/v1/access-groups",
            None,
            body,
        )
    };
    let (status, platform_group) = create(json!({"name": "mcp-everyone"})).await;
    assert_eq!(status, StatusCode::CREATED, "{platform_group}");
    let platform_group = platform_group["id"].as_str().unwrap().to_owned();
    let (status, org_group) =
        create(json!({"name": "mcp-org", "owner_org_id": org.to_string()})).await;
    assert_eq!(status, StatusCode::CREATED, "{org_group}");
    let org_group = org_group["id"].as_str().unwrap().to_owned();

    for (group, members) in [
        (&platform_group, vec![global.to_string()]),
        (&org_group, vec![global.to_string(), own.to_string()]),
    ] {
        let (_, read) = get(&rig, &root, &format!("/admin/v1/access-groups/{group}")).await;
        let (status, body) = call(
            &rig,
            &root,
            Method::PUT,
            &format!("/admin/v1/access-groups/{group}/members"),
            Some(read["version"].as_u64().unwrap()),
            json!({"mcp_server_ids": members}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }

    let (status, listed) = get(&rig, &root, "/admin/v1/access-groups").await;
    assert_eq!(status, StatusCode::OK, "{listed}");
    let listed_ids: Vec<&str> = listed["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|group| group["id"].as_str().unwrap())
        .collect();
    assert!(listed_ids.contains(&platform_group.as_str()), "{listed}");
    assert!(listed_ids.contains(&org_group.as_str()), "{listed}");

    let (_, read) = get(
        &rig,
        &root,
        &format!("/admin/v1/access-groups/{platform_group}"),
    )
    .await;
    assert_eq!(sorted_ids(&read["mcp_server_ids"]), [global.to_string()]);
    assert_eq!(read["model_group_ids"], json!([]));
    let mut both = vec![global.to_string(), own.to_string()];
    both.sort();
    let (_, read) = get(&rig, &root, &format!("/admin/v1/access-groups/{org_group}")).await;
    assert_eq!(sorted_ids(&read["mcp_server_ids"]), both);
    assert_eq!(read["owner_org_id"], json!(org.to_string()));

    let admin = rig.browser_with("org-admin@example.test", None, true).await;
    let (status, listed) = get(&rig, &admin, "/admin/v1/access-groups").await;
    assert_eq!(status, StatusCode::OK, "{listed}");
    assert!(
        listed["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|group| group["id"] == json!(org_group)),
        "the organization's admin lists its organization's group: {listed}"
    );
    let (status, read) = get(
        &rig,
        &admin,
        &format!("/admin/v1/access-groups/{org_group}"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{read}");
    assert_eq!(sorted_ids(&read["mcp_server_ids"]), both);

    // Dropping a server from the members drops it from what the group reads back.
    let (status, _) = call(
        &rig,
        &root,
        Method::PUT,
        &format!("/admin/v1/access-groups/{org_group}/members"),
        Some(read["version"].as_u64().unwrap()),
        json!({"mcp_server_ids": [own.to_string()]}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (_, read) = get(&rig, &root, &format!("/admin/v1/access-groups/{org_group}")).await;
    assert_eq!(sorted_ids(&read["mcp_server_ids"]), [own.to_string()]);
}

fn referrer_ids(listed: &Value, kind: &str) -> Vec<String> {
    listed[kind]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["id"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn template_referrers_list_only_the_entities_of_the_callers_visible_scope() {
    let rig = AdminRig::new("tenancy_http_template_referrers").await;
    let base = &rig.base;
    let root = platform(&rig).await;
    let boss = rig.browser_with("oa@example.test", None, true).await;
    // A global template referred to by a team of each of two organizations.
    let (status, global) = call(
        &rig,
        &root,
        Method::POST,
        "/admin/v1/limit-policy-templates",
        None,
        json!({"name": "shared", "policy": {}}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{global}");
    let global = global["id"].as_str().unwrap().to_owned();
    let other = base
        .tenancy
        .create_org(
            &base.root,
            litellm_ports::tenancy::NewOrg {
                name: "other-org".into(),
            },
        )
        .await
        .unwrap();
    let foreign = base
        .tenancy
        .create_team(
            &base.root,
            litellm_ports::tenancy::NewTeam {
                org: other,
                name: "foreign-team".into(),
                limit_policy: None,
                allowed_models: None,
            },
        )
        .await
        .unwrap();
    let template = global.parse::<ulid::Ulid>().unwrap();
    for team in [base.team, foreign] {
        sqlx::query!(
            "UPDATE teams SET limit_template_id = $1 WHERE id = $2",
            litellm_infra_postgres::ids::to_uuid(template),
            litellm_infra_postgres::ids::to_uuid(team.ulid())
        )
        .execute(&base.pool)
        .await
        .unwrap();
    }
    // No management route assigns a template to an end user, so those rows are set through the
    // table: an end user of each organization (made over HTTP) refers to the template too.
    let mut end_users = Vec::new();
    for (org, external) in [(base.org, "cust-own"), (other, "cust-foreign")] {
        let (status, made) = call(
            &rig,
            &root,
            Method::POST,
            "/admin/v1/end-users",
            None,
            json!({"org_id": org.to_string(), "external_id": external}),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        let id = made["id"].as_str().unwrap().to_owned();
        sqlx::query!(
            "UPDATE end_users SET limit_template_id = $1 WHERE id = $2",
            litellm_infra_postgres::ids::to_uuid(template),
            litellm_infra_postgres::ids::to_uuid(id.parse::<ulid::Ulid>().unwrap())
        )
        .execute(&base.pool)
        .await
        .unwrap();
        end_users.push(id);
    }
    let uri = format!("/admin/v1/limit-policy-templates/{global}/referrers");
    // The platform administrator sees both teams and nothing else.
    let (status, all) = get(&rig, &root, &uri).await;
    assert_eq!(status, StatusCode::OK, "{all}");
    let mut seen = referrer_ids(&all, "teams");
    seen.sort();
    let mut want = vec![base.team.to_string(), foreign.to_string()];
    want.sort();
    assert_eq!(seen, want);
    assert!(referrer_ids(&all, "keys").is_empty());
    let mut eu = referrer_ids(&all, "end_users");
    eu.sort();
    let mut want_eu = end_users.clone();
    want_eu.sort();
    assert_eq!(eu, want_eu);
    assert_eq!(all["truncated"], false);
    // The organization administrator reads the same global template and sees only its own team:
    // the other organization's referrer is not listed.
    let (status, own) = get(&rig, &boss, &uri).await;
    assert_eq!(status, StatusCode::OK, "{own}");
    assert_eq!(referrer_ids(&own, "teams"), [base.team.to_string()]);
    assert_eq!(referrer_ids(&own, "end_users"), [end_users[0].clone()]);
    assert!(!own.to_string().contains(&foreign.to_string()));
    assert!(!own.to_string().contains(&end_users[1]));
    // A template that does not exist, and another organization's own template, look missing.
    let missing = ulid::Ulid::new();
    let (status, _) = get(
        &rig,
        &boss,
        &format!("/admin/v1/limit-policy-templates/{missing}/referrers"),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, private) = call(
        &rig,
        &root,
        Method::POST,
        "/admin/v1/limit-policy-templates",
        None,
        json!({"owner_org_id": other.to_string(), "name": "theirs", "policy": {}}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{private}");
    let private = private["id"].as_str().unwrap().to_owned();
    let (status, _) = get(
        &rig,
        &boss,
        &format!("/admin/v1/limit-policy-templates/{private}/referrers"),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    // A template nothing refers to lists nothing.
    let (status, lonely) = get(
        &rig,
        &root,
        &format!("/admin/v1/limit-policy-templates/{private}/referrers"),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(referrer_ids(&lonely, "teams").is_empty());
}

fn monthly(hard_limit: &str) -> Value {
    json!({"budget": {"hard_limit": hard_limit, "soft_limit": null, "period": "month"}})
}

/// A template with a monthly budget of `hard_limit`; without an `owner` it is global.
async fn template(
    rig: &AdminRig,
    who: &Browser,
    owner: Option<OrgId>,
    name: &str,
    hard_limit: &str,
) -> String {
    let body = json!({
        "owner_org_id": owner.map(|org| org.to_string()),
        "name": name,
        "policy": monthly(hard_limit),
    });
    let uri = "/admin/v1/limit-policy-templates";
    let (status, made) = call(rig, who, Method::POST, uri, None, body).await;
    assert_eq!(status, StatusCode::CREATED, "{made}");
    made["id"].as_str().unwrap().to_owned()
}

/// An organization of its own with a team in it.
async fn other_org(rig: &AdminRig) -> (OrgId, TeamId) {
    let base = &rig.base;
    let name = "other-org".to_owned();
    let org = base
        .tenancy
        .create_org(&base.root, NewOrg { name })
        .await
        .unwrap();
    let team = NewTeam {
        org,
        name: "foreign-team".into(),
        limit_policy: None,
        allowed_models: None,
    };
    let team = base.tenancy.create_team(&base.root, team).await.unwrap();
    (org, team)
}

#[tokio::test]
async fn tags_are_listed_for_the_organization_that_is_asked_for() {
    let rig = AdminRig::new("tenancy_http_tags_org").await;
    let root = platform(&rig).await;
    let (other, _) = other_org(&rig).await;
    for (org, name) in [(rig.base.org, "ours"), (other, "theirs")] {
        let body = json!({"org_id": org.to_string(), "name": name});
        let (status, made) = call(&rig, &root, Method::POST, "/admin/v1/tags", None, body).await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
    }
    let (_, listed) = get(&rig, &root, &format!("/admin/v1/tags?org_id={other}")).await;
    let names: Vec<&Value> = listed["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tag| &tag["name"])
        .collect();
    assert_eq!(names, ["theirs"]);
    let (status, _) = get(&rig, &root, "/admin/v1/tags?org_id=none").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

/// What `PUT uri` at `version` with `body` answers: its status and the code of a refusal.
async fn put(
    rig: &AdminRig,
    who: &Browser,
    uri: &str,
    version: Option<u64>,
    body: Value,
) -> (StatusCode, String) {
    let (status, reply) = call(rig, who, Method::PUT, uri, version, body).await;
    let code = reply["error"]["code"].as_str().unwrap_or_default();
    (status, code.to_owned())
}

#[tokio::test]
async fn a_template_replaces_the_limits_of_a_team_until_it_is_given_its_own_again() {
    let rig = AdminRig::new("tenancy_http_team_template").await;
    let root = platform(&rig).await;
    let boss = rig.browser_with("oa@example.test", None, true).await;
    let plain = rig.browser_with("plain@example.test", None, false).await;
    let team = format!("/admin/v1/teams/{}", rig.base.team);
    let (policy, attach) = (
        format!("{team}/limit-policy"),
        format!("{team}/limit-template"),
    );
    // The limits of the team's own, which no route reads back, and the template it names.
    let shown = async || {
        let own = sqlx::query_scalar!(
            "SELECT limit_policy->'budget'->>'hard_limit' FROM teams WHERE id = $1",
            to_uuid(rig.base.team.ulid())
        )
        .fetch_one(&rig.base.pool)
        .await
        .unwrap();
        let (_, read) = get(&rig, &boss, &team).await;
        (own, read["limit_template_id"].clone())
    };
    let its_own = (Some("10".to_owned()), Value::Null);
    let (_, read) = get(&rig, &boss, &team).await;
    let first = read["version"].as_u64().unwrap();
    let own = json!({"policy": monthly("10")});
    let (status, _) = put(&rig, &boss, &policy, Some(first), own.clone()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(shown().await, its_own);

    let silver = template(&rig, &boss, Some(rig.base.org), "silver", "20").await;
    let (other, _) = other_org(&rig).await;
    let theirs = template(&rig, &root, Some(other), "theirs", "1").await;
    let missing = LimitTemplateId::new(Ulid::new()).to_string();
    let body = |id: &str| json!({"limit_template_id": id});
    let forbidden = (StatusCode::FORBIDDEN, "forbidden".to_owned());
    for (who, version, body, expected) in [
        (
            &boss,
            None,
            body(&silver),
            StatusCode::PRECONDITION_REQUIRED,
        ),
        (&boss, Some(first), body(&silver), StatusCode::CONFLICT),
        // No template is no way to clear the limits.
        (
            &boss,
            Some(first + 1),
            json!({"limit_template_id": null}),
            StatusCode::BAD_REQUEST,
        ),
        (&boss, Some(first + 1), json!({}), StatusCode::BAD_REQUEST),
        (
            &root,
            Some(first + 1),
            body(&missing),
            StatusCode::NOT_FOUND,
        ),
    ] {
        let (status, code) = put(&rig, who, &attach, version, body).await;
        assert_eq!(status, expected, "{code}");
    }
    // Whether another organization has the template is not told.
    for id in [&theirs, &missing] {
        let answer = put(&rig, &boss, &attach, Some(first + 1), body(id)).await;
        assert_eq!(answer, forbidden);
    }
    let answer = put(&rig, &plain, &attach, Some(first + 1), body(&silver)).await;
    assert_eq!(answer, forbidden);
    assert_eq!(shown().await, its_own);

    let (status, _) = put(&rig, &boss, &attach, Some(first + 1), body(&silver)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(shown().await, (None, json!(silver)));
    let template = format!("/admin/v1/limit-policy-templates/{silver}");
    let (_, users) = get(&rig, &boss, &format!("{template}/referrers")).await;
    assert_eq!(
        referrer_ids(&users, "teams"),
        [rig.base.team.to_string()],
        "{users}"
    );
    let (status, _) = call(&rig, &boss, Method::DELETE, &template, None, json!({})).await;
    assert_eq!(status, StatusCode::CONFLICT, "a template in use stays");

    let (status, _) = put(&rig, &boss, &policy, Some(first + 2), own).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(shown().await, its_own);
    let (status, _) = call(&rig, &boss, Method::DELETE, &template, None, json!({})).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn a_key_takes_a_template_that_is_no_wider_than_its_team() {
    let rig = AdminRig::new("tenancy_http_key_template").await;
    let boss = rig.browser_with("oa@example.test", None, true).await;
    let key = rig.issue_key().await;
    let uri = format!("/admin/v1/keys/{key}");
    let attach = format!("{uri}/limit-template");
    let team = format!("/admin/v1/teams/{}", rig.base.team);
    let (_, read) = get(&rig, &boss, &team).await;
    let (status, _) = put(
        &rig,
        &boss,
        &format!("{team}/limit-policy"),
        read["version"].as_u64(),
        json!({"policy": monthly("10")}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let wide = template(&rig, &boss, Some(rig.base.org), "wide", "20").await;
    let narrow = template(&rig, &boss, Some(rig.base.org), "narrow", "5").await;
    let missing = LimitTemplateId::new(Ulid::new()).to_string();
    for (version, id, expected) in [
        (1, &wide, StatusCode::BAD_REQUEST),
        (1, &missing, StatusCode::FORBIDDEN),
        (1, &narrow, StatusCode::OK),
        (1, &narrow, StatusCode::CONFLICT),
    ] {
        let body = json!({"limit_template_id": id});
        let (status, code) = put(&rig, &boss, &attach, Some(version), body).await;
        assert_eq!(status, expected, "{code}");
    }
    let (_, read) = get(&rig, &boss, &uri).await;
    assert_eq!(read["limit_policy"], Value::Null);
    assert_eq!(read["limit_template_id"], json!(narrow));
    assert_eq!(read["limit_version"], 2);
    let referrers = format!("/admin/v1/limit-policy-templates/{narrow}/referrers");
    let (_, users) = get(&rig, &boss, &referrers).await;
    assert_eq!(referrer_ids(&users, "keys"), [key.to_string()], "{users}");
}

/// The limits authentication finds for the owner of `key` as a member: what admission holds its
/// calls to.
async fn member_limits(rig: &AdminRig, key: ApiKeyId) -> Option<LimitPolicy> {
    let found = PgPrincipalRepo::new(&rig.base.pools)
        .by_key_id(key)
        .await
        .unwrap()
        .unwrap();
    let OwnerRecord::User { memberships, .. } = found.owner else {
        panic!("the key belongs to a user");
    };
    assert_eq!(memberships.len(), 1);
    memberships[0].limit_policy.clone()
}

#[tokio::test]
async fn a_member_is_held_to_limits_of_its_own() {
    let rig = AdminRig::new("tenancy_http_member_limits").await;
    let base = &rig.base;
    let root = platform(&rig).await;
    let boss = rig.browser_with("oa@example.test", None, true).await;
    let key = rig.issue_key().await;
    let (_, read) = get(&rig, &boss, &format!("/admin/v1/keys/{key}")).await;
    let owner = read["owner_user_id"].clone();
    let team = format!("/admin/v1/teams/{}", base.team);
    let members = format!("{team}/members");
    let row = async || {
        let (_, listed) = get(&rig, &boss, &members).await;
        let rows = listed["items"].as_array().unwrap();
        let mut own = rows.iter().filter(|row| row["user_id"] == owner);
        own.next().unwrap().clone()
    };
    let before = row().await;
    assert_eq!(before["limit_policy"], Value::Null);
    assert_eq!(before["version"], 1);
    assert_eq!(member_limits(&rig, key).await, None);
    let limits = format!("{members}/{}/limit-policy", before["id"].as_str().unwrap());
    let policy = monthly("3");
    let body = json!({"policy": policy});
    let (status, _) = put(&rig, &boss, &limits, None, body.clone()).await;
    assert_eq!(status, StatusCode::PRECONDITION_REQUIRED);
    let (status, _) = put(&rig, &boss, &limits, Some(1), body.clone()).await;
    assert_eq!(status, StatusCode::OK);
    let (status, code) = put(&rig, &boss, &limits, Some(1), body.clone()).await;
    assert_eq!(
        (status, code.as_str()),
        (StatusCode::CONFLICT, "version_conflict")
    );
    let after = row().await;
    assert_eq!(after["limit_policy"]["budget"], policy["budget"]);
    assert_eq!(after["version"], 2);
    let stored: LimitPolicy = serde_json::from_value(policy).unwrap();
    assert_eq!(member_limits(&rig, key).await, Some(stored));

    // A member of another organization and one that does not exist are the same refusal.
    let (other, foreign_team) = other_org(&rig).await;
    let user = base.user_with_password("far@example.test", PASSWORD).await;
    let membership = NewMembership {
        user,
        org: other,
        team: Some(foreign_team),
        project: None,
        role: Role::Member,
    };
    let foreign = base
        .tenancy
        .add_membership(&base.root, membership, None)
        .await
        .unwrap();
    for member in [foreign, MembershipId::new(Ulid::new())] {
        let uri = format!("/admin/v1/teams/{foreign_team}/members/{member}/limit-policy");
        let (status, code) = put(&rig, &boss, &uri, Some(1), body.clone()).await;
        assert_eq!(
            (status, code.as_str()),
            (StatusCode::FORBIDDEN, "forbidden")
        );
    }

    // A policy is judged as the team's own is: what the level above allows does not bound what is
    // stored (admission applies every level), and one that contradicts itself is refused.
    let org = format!("/admin/v1/organizations/{}", base.org);
    let (_, read) = get(&rig, &root, &org).await;
    let (status, _) = put(
        &rig,
        &root,
        &format!("{org}/limit-policy"),
        read["version"].as_u64(),
        json!({"policy": monthly("30")}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (_, read) = get(&rig, &boss, &team).await;
    let of_team = format!("{team}/limit-policy");
    let crossed = json!({"budget": {"hard_limit": "1", "soft_limit": "2", "period": "month"}});
    for (uri, version, hard_limit) in [
        (&of_team, read["version"].as_u64(), "40"),
        (&limits, Some(2), "50"),
    ] {
        let (status, code) = put(&rig, &boss, uri, version, json!({"policy": crossed})).await;
        assert_eq!(
            (status, code.as_str()),
            (StatusCode::BAD_REQUEST, "invalid_request"),
            "{uri}"
        );
        let wider = json!({"policy": monthly(hard_limit)});
        let (status, _) = put(&rig, &boss, uri, version, wider).await;
        assert_eq!(status, StatusCode::OK, "{uri}");
    }
}
