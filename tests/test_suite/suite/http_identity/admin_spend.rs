//! `GET /admin/v1/spend` and `GET /admin/v1/spend/events` (plan P10 Task 24; design §8.11) over
//! the real authentication chain and the rollup tables: who sees which scope, the window and
//! group rules, and that money leaves as decimal strings read from the rollups. At the end,
//! `GET /admin/v1/keys/usage`: what keys spent this month and when they were last used.

use std::collections::BTreeSet;

use http::StatusCode;
use litellm_app::admin::spend::{KeyUsage, KeyUsagePage};
use litellm_domain::authz::Role;
use litellm_domain::ids::{MembershipId, TeamId, UserId};
use litellm_infra_postgres::ids::to_uuid;
use litellm_infra_postgres::spend_admin::PgSpendReadRepo;
use litellm_ports::clock::Clock;
use litellm_ports::tenancy::{NewMembership, NewProject, NewTeam};
use serde_json::Value;
use sqlx::PgPool;
use sqlx::types::Uuid;
use ulid::Ulid;

use super::admin_identity::{AdminRig, Browser, code};
use super::admin_request_logs::key_row;
use super::admin_spend_legacy_routes::{agent, agent_row, days};
use super::body_json;

pub(super) const DAY: &str = "2026-03-10";

/// One rollup row; `cost` is a decimal string.
// A rollup row has these eight columns; a struct would only rename them.
#[allow(clippy::too_many_arguments)]
pub(super) async fn rollup(
    pool: &PgPool,
    scope_type: &str,
    scope_id: &str,
    period: &str,
    day: &str,
    provider: &str,
    cost: &str,
    requests: i64,
) {
    sqlx::query!(
        "INSERT INTO spend_rollups
           (scope_type, scope_id, period_type, period_start, resource_kind, resource_id, provider,
            cost, requests)
         VALUES ($1, $2, $3, $4::text::date, 'model_group', $5, $6, $7::text::numeric, $8)",
        scope_type,
        scope_id,
        period,
        day,
        Uuid::from_u128(1),
        provider,
        cost,
        requests
    )
    .execute(pool)
    .await
    .unwrap();
}

/// A signed-in user holding `role` in `team` (or in the organization when `team` is `None`).
pub(super) async fn member(
    rig: &AdminRig,
    email: &str,
    role: Role,
    team: Option<TeamId>,
) -> (Browser, UserId, MembershipId) {
    let browser = rig.browser_with(email, None, false).await;
    let user = sqlx::query_scalar!("SELECT id FROM users WHERE email = $1", email)
        .fetch_one(&rig.base.pool)
        .await
        .unwrap();
    let user = UserId::new(Ulid::from(user));
    let membership = rig
        .base
        .tenancy
        .add_membership(
            &rig.base.root,
            NewMembership {
                user,
                org: rig.base.org,
                team,
                project: None,
                role,
            },
            None,
        )
        .await
        .unwrap();
    (browser, user, membership)
}

pub(super) async fn second_team(rig: &AdminRig) -> TeamId {
    rig.base
        .tenancy
        .create_team(
            &rig.base.root,
            NewTeam {
                org: rig.base.org,
                name: "other".to_owned(),
                limit_policy: None,
                allowed_models: None,
            },
        )
        .await
        .unwrap()
}

/// A team of another organization.
pub(super) async fn foreign_team(rig: &AdminRig) -> (litellm_domain::ids::OrgId, TeamId) {
    let org = rig
        .base
        .tenancy
        .create_org(
            &rig.base.root,
            litellm_ports::tenancy::NewOrg {
                name: "elsewhere".to_owned(),
            },
        )
        .await
        .unwrap();
    let team = rig
        .base
        .tenancy
        .create_team(
            &rig.base.root,
            NewTeam {
                org,
                name: "elsewhere-team".to_owned(),
                limit_policy: None,
                allowed_models: None,
            },
        )
        .await
        .unwrap();
    (org, team)
}

pub(super) fn uri(scope_type: &str, scope_id: &str, extra: &str) -> String {
    format!(
        "/admin/v1/spend?scope_type={scope_type}&scope_id={scope_id}&from=2026-03-01&to=2026-04-01{extra}"
    )
}

pub(super) async fn read(rig: &AdminRig, who: &Browser, uri: &str) -> (StatusCode, Value) {
    let resp = who.get(uri).send(&rig.app).await;
    let status = resp.status();
    (status, body_json(resp).await)
}

#[tokio::test]
async fn member_sees_only_own_scopes() {
    let rig = AdminRig::new("spend_member").await;
    rig.bootstrap().await;
    let team = rig.base.team;
    let (alice, _, mine) = member(&rig, "alice@example.test", Role::Member, Some(team)).await;
    let (_, _, theirs) = member(&rig, "bob@example.test", Role::Member, Some(team)).await;
    for (scope, id) in [
        ("membership", mine.to_string()),
        ("membership", theirs.to_string()),
        ("team", team.to_string()),
    ] {
        rollup(&rig.base.pool, scope, &id, "day", DAY, "openai", "1.50", 3).await;
    }
    let (status, own) = read(&rig, &alice, &uri("membership", &mine.to_string(), "")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(own["items"].as_array().unwrap().len(), 1);
    assert_eq!(
        read(&rig, &alice, &uri("membership", &theirs.to_string(), ""))
            .await
            .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        read(&rig, &alice, &uri("team", &team.to_string(), ""))
            .await
            .0,
        StatusCode::NOT_FOUND
    );
    // `user` + `me` is the user's own memberships.
    let (status, me) = read(&rig, &alice, &uri("user", "me", "")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(me["items"][0]["scope_id"], mine.to_string());
}

#[tokio::test]
async fn caller_without_a_spend_role_is_forbidden() {
    let rig = AdminRig::new("spend_roleless").await;
    rig.bootstrap().await;
    let nobody = rig.browser_with("nobody@example.test", None, false).await;
    let (status, body) = read(&rig, &nobody, &uri("team", &rig.base.team.to_string(), "")).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(code(&body), "forbidden");
}

#[tokio::test]
async fn org_admin_cross_org_scope_is_hidden() {
    let rig = AdminRig::new("spend_cross_org").await;
    rig.bootstrap().await;
    let org_admin = rig.browser_with("oa@example.test", None, true).await;
    let (other_org, other_team) = foreign_team(&rig).await;
    rollup(
        &rig.base.pool,
        "team",
        &other_team.to_string(),
        "day",
        DAY,
        "openai",
        "9.00",
        1,
    )
    .await;
    assert_eq!(
        read(&rig, &org_admin, &uri("team", &other_team.to_string(), ""))
            .await
            .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        read(&rig, &org_admin, &uri("org", &other_org.to_string(), ""))
            .await
            .0,
        StatusCode::NOT_FOUND
    );
    rollup(
        &rig.base.pool,
        "org",
        &rig.base.org.to_string(),
        "day",
        DAY,
        "openai",
        "2.00",
        1,
    )
    .await;
    assert_eq!(
        read(&rig, &org_admin, &uri("org", &rig.base.org.to_string(), ""))
            .await
            .0,
        StatusCode::OK
    );
}

#[tokio::test]
async fn team_admin_sees_team_and_members_not_other_teams() {
    let rig = AdminRig::new("spend_team_admin").await;
    rig.bootstrap().await;
    let team = rig.base.team;
    let other = second_team(&rig).await;
    let (admin, _, _) = member(&rig, "ta@example.test", Role::TeamAdmin, Some(team)).await;
    let (_, bob, bob_membership) = member(&rig, "bob@example.test", Role::Member, Some(team)).await;
    rollup(
        &rig.base.pool,
        "team",
        &team.to_string(),
        "day",
        DAY,
        "openai",
        "5.00",
        1,
    )
    .await;
    rollup(
        &rig.base.pool,
        "team",
        &other.to_string(),
        "day",
        DAY,
        "openai",
        "7.00",
        1,
    )
    .await;
    rollup(
        &rig.base.pool,
        "membership",
        &bob_membership.to_string(),
        "day",
        DAY,
        "openai",
        "3.00",
        1,
    )
    .await;
    assert_eq!(
        read(&rig, &admin, &uri("team", &team.to_string(), ""))
            .await
            .0,
        StatusCode::OK
    );
    assert_eq!(
        read(&rig, &admin, &uri("team", &other.to_string(), ""))
            .await
            .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        read(
            &rig,
            &admin,
            &uri("membership", &bob_membership.to_string(), "")
        )
        .await
        .0,
        StatusCode::OK
    );
    let (status, by_user) = read(
        &rig,
        &admin,
        &uri("team", &team.to_string(), "&group_by=user"),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(by_user["items"][0]["user_id"], bob.to_string());
    assert_eq!(by_user["items"][0]["cost"], "3.00");
}

#[tokio::test]
async fn team_group_by_user_lists_members_from_membership_scope() {
    let rig = AdminRig::new("spend_group_user").await;
    rig.bootstrap().await;
    let team = rig.base.team;
    let admin = rig.admin_browser().await;
    let (_, alice, alice_membership) =
        member(&rig, "alice@example.test", Role::Member, Some(team)).await;
    let (_, bob, bob_membership) = member(&rig, "bob@example.test", Role::Member, Some(team)).await;
    rollup(
        &rig.base.pool,
        "membership",
        &alice_membership.to_string(),
        "day",
        DAY,
        "openai",
        "1.25",
        1,
    )
    .await;
    rollup(
        &rig.base.pool,
        "membership",
        &bob_membership.to_string(),
        "day",
        DAY,
        "openai",
        "2.50",
        1,
    )
    .await;
    let (status, body) = read(
        &rig,
        &admin,
        &uri("team", &team.to_string(), "&group_by=user"),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let users: Vec<(String, String)> = body["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| {
            (
                i["user_id"].as_str().unwrap().to_owned(),
                i["cost"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    assert!(users.contains(&(alice.to_string(), "1.25".to_owned())));
    assert!(users.contains(&(bob.to_string(), "2.50".to_owned())));
}

#[tokio::test]
async fn billing_admin_sees_everything_read_only() {
    let rig = AdminRig::new("spend_billing_admin").await;
    rig.bootstrap().await;
    let billing = rig
        .browser_with("b@example.test", Some(Role::BillingAdmin), false)
        .await;
    rollup(
        &rig.base.pool,
        "team",
        &rig.base.team.to_string(),
        "day",
        DAY,
        "openai",
        "4.00",
        1,
    )
    .await;
    rollup(
        &rig.base.pool,
        "org",
        &rig.base.org.to_string(),
        "day",
        DAY,
        "openai",
        "4.00",
        1,
    )
    .await;
    assert_eq!(
        read(&rig, &billing, &uri("team", &rig.base.team.to_string(), ""))
            .await
            .0,
        StatusCode::OK
    );
    assert_eq!(
        read(&rig, &billing, &uri("org", &rig.base.org.to_string(), ""))
            .await
            .0,
        StatusCode::OK
    );
    // Read-only: the spend routes take no writes at all.
    let post = billing
        .write(http::Method::POST, "/admin/v1/spend")
        .json(&serde_json::json!({}))
        .send(&rig.app)
        .await;
    assert_eq!(post.status(), StatusCode::METHOD_NOT_ALLOWED);
}

#[tokio::test]
async fn range_over_366_days_is_422() {
    let rig = AdminRig::new("spend_range").await;
    rig.bootstrap().await;
    let admin = rig.admin_browser().await;
    let team = rig.base.team.to_string();
    let long =
        format!("/admin/v1/spend?scope_type=team&scope_id={team}&from=2025-01-01&to=2026-03-01");
    let (status, body) = read(&rig, &admin, &long).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(code(&body), "validation_failed");
    let exactly =
        format!("/admin/v1/spend?scope_type=team&scope_id={team}&from=2025-03-01&to=2026-03-02");
    assert_eq!(read(&rig, &admin, &exactly).await.0, StatusCode::OK);
    let inverted =
        format!("/admin/v1/spend?scope_type=team&scope_id={team}&from=2026-03-02&to=2026-03-01");
    assert_eq!(
        read(&rig, &admin, &inverted).await.0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
}

#[tokio::test]
async fn missing_range_is_422() {
    let rig = AdminRig::new("spend_no_range").await;
    rig.bootstrap().await;
    let admin = rig.admin_browser().await;
    let team = rig.base.team.to_string();
    for query in [
        format!("scope_type=team&scope_id={team}"),
        format!("scope_type=team&scope_id={team}&from=2026-03-01"),
        format!("scope_type=team&scope_id={team}&to=2026-03-01"),
    ] {
        let (status, _) = read(&rig, &admin, &format!("/admin/v1/spend?{query}")).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{query}");
    }
}

#[tokio::test]
async fn reads_rollups_not_events() {
    let rig = AdminRig::new("spend_rollups_only").await;
    rig.bootstrap().await;
    let admin = rig.admin_browser().await;
    let team = rig.base.team.to_string();
    // No spend event is seeded at all: the answer can only come from the rollup.
    rollup(
        &rig.base.pool,
        "team",
        &team,
        "day",
        DAY,
        "openai",
        "12.34",
        7,
    )
    .await;
    let (status, body) = read(&rig, &admin, &uri("team", &team, "")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["items"][0]["cost"], "12.34");
    assert_eq!(body["items"][0]["requests"], 7);
    let events = sqlx::query_scalar!(r#"SELECT count(*) AS "n!" FROM spend_events"#)
        .fetch_one(&rig.base.pool)
        .await
        .unwrap();
    assert_eq!(events, 0);
}

#[tokio::test]
async fn group_by_tag_outside_tag_scope_is_422() {
    let rig = AdminRig::new("spend_group_tag").await;
    rig.bootstrap().await;
    let admin = rig.admin_browser().await;
    let team = rig.base.team.to_string();
    let (status, _) = read(&rig, &admin, &uri("team", &team, "&group_by=tag")).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let (status, _) = read(
        &rig,
        &admin,
        &uri("org", &rig.base.org.to_string(), "&group_by=user"),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn money_is_serialized_as_decimal_strings() {
    let rig = AdminRig::new("spend_money").await;
    rig.bootstrap().await;
    let admin = rig.admin_browser().await;
    let team = rig.base.team.to_string();
    rollup(
        &rig.base.pool,
        "team",
        &team,
        "day",
        DAY,
        "openai",
        "0.1",
        1,
    )
    .await;
    rollup(
        &rig.base.pool,
        "team",
        &team,
        "day",
        DAY,
        "anthropic",
        "0.2",
        1,
    )
    .await;
    let (_, body) = read(&rig, &admin, &uri("team", &team, "&group_by=provider")).await;
    let costs: Vec<&str> = body["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["cost"].as_str().expect("a string, not a number"))
        .collect();
    assert_eq!(costs, vec!["0.2", "0.1"]);
    let (_, summed) = read(&rig, &admin, &uri("team", &team, "")).await;
    assert_eq!(
        summed["items"][0]["cost"], "0.3",
        "0.1 + 0.2 never goes through a float"
    );
}

#[tokio::test]
async fn pagination_is_stable_while_new_rollups_arrive() {
    let rig = AdminRig::new("spend_paging").await;
    rig.bootstrap().await;
    let admin = rig.admin_browser().await;
    let team = rig.base.team.to_string();
    for day in ["2026-03-01", "2026-03-02", "2026-03-04", "2026-03-05"] {
        rollup(
            &rig.base.pool,
            "team",
            &team,
            "day",
            day,
            "openai",
            "1.00",
            1,
        )
        .await;
    }
    let (_, first) = read(&rig, &admin, &uri("team", &team, "&limit=2")).await;
    let seen: Vec<String> = first["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["period_start"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(seen, vec!["2026-03-01", "2026-03-02"]);
    let cursor = first["next_cursor"].as_str().unwrap().to_owned();
    // A rollup that sorts before the cursor arrives between the pages.
    rollup(
        &rig.base.pool,
        "team",
        &team,
        "day",
        "2026-03-03",
        "openai",
        "1.00",
        1,
    )
    .await;
    rollup(
        &rig.base.pool,
        "team",
        &team,
        "day",
        "2026-02-28",
        "openai",
        "1.00",
        1,
    )
    .await;
    let (_, second) = read(
        &rig,
        &admin,
        &uri("team", &team, &format!("&limit=2&cursor={cursor}")),
    )
    .await;
    let rest: Vec<&str> = second["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["period_start"].as_str().unwrap())
        .collect();
    assert_eq!(
        rest,
        vec!["2026-03-03", "2026-03-04"],
        "nothing repeated, nothing before the cursor"
    );
    let (status, _) = read(&rig, &admin, &uri("team", &team, "&cursor=not-a-cursor")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn a_month_that_began_before_the_range_is_still_shown() {
    let rig = AdminRig::new("spend_part_of_a_month").await;
    rig.bootstrap().await;
    let admin = rig.admin_browser().await;
    let team = rig.base.team.to_string();
    let org_team = format!("{}:{team}", rig.base.org);
    let reporting = agent(&rig, Some(rig.base.org), "reporting-agent").await;
    for (period, day, cost, requests) in [
        ("day", "2026-12-01", "1.00", 1),
        ("day", "2026-12-10", "2.00", 2),
        ("month", "2026-12-01", "3.00", 3),
    ] {
        let pool = &rig.base.pool;
        rollup(pool, "team", &team, period, day, "openai", cost, requests).await;
        agent_row(&rig, &org_team, period, day, reporting, cost, requests).await;
    }
    for (scope, id, extra) in [
        ("team", &team, ""),
        ("team", &team, "&group_by=provider"),
        ("agent", &reporting.to_string(), ""),
    ] {
        // Only the days of the range count, under the month they are in.
        for (from, cost, requests) in [("2026-12-02", "2.00", 2), ("2026-12-01", "3.00", 3)] {
            let uri = format!(
                "/admin/v1/spend?scope_type={scope}&scope_id={id}&from={from}&to=2027-01-01&granularity=month{extra}"
            );
            let (status, page) = read(&rig, &admin, &uri).await;
            assert_eq!(status, StatusCode::OK, "{uri}: {page}");
            assert_eq!(
                days(page["items"].as_array().unwrap()),
                vec![("2026-12-01", cost, requests)],
                "{uri}"
            );
        }
    }
}

#[tokio::test]
async fn months_are_paged_one_by_one_without_a_loss_or_a_repeat() {
    let rig = AdminRig::new("spend_month_paging").await;
    rig.bootstrap().await;
    let admin = rig.admin_browser().await;
    let team = rig.base.team.to_string();
    let org_team = format!("{}:{team}", rig.base.org);
    let reporting = agent(&rig, Some(rig.base.org), "reporting-agent").await;
    for (day, openai, anthropic) in [
        ("2026-12-10", "1.00", "0.10"),
        ("2026-12-20", "2.00", "0.20"),
        ("2027-01-05", "4.00", "0.40"),
        ("2027-01-06", "8.00", "0.80"),
    ] {
        let pool = &rig.base.pool;
        rollup(pool, "team", &team, "day", day, "openai", openai, 1).await;
        rollup(pool, "team", &team, "day", day, "anthropic", anthropic, 1).await;
        agent_row(&rig, &org_team, "day", day, reporting, openai, 1).await;
    }
    for (scope, id, extra, expected) in [
        (
            "team",
            &team,
            "",
            vec![("2026-12-01", "3.30", 4), ("2027-01-01", "13.20", 4)],
        ),
        (
            "team",
            &team,
            "&group_by=provider",
            vec![
                ("2026-12-01", "0.30", 2),
                ("2026-12-01", "3.00", 2),
                ("2027-01-01", "1.20", 2),
                ("2027-01-01", "12.00", 2),
            ],
        ),
        (
            "agent",
            &reporting.to_string(),
            "",
            vec![("2026-12-01", "3.00", 2), ("2027-01-01", "12.00", 2)],
        ),
    ] {
        let uri = format!(
            "/admin/v1/spend?scope_type={scope}&scope_id={id}&from=2026-12-02&to=2027-02-01&granularity=month&limit=1{extra}"
        );
        let mut rows = Vec::new();
        let mut next = Some(String::new());
        for _ in &expected {
            let cursor = next.take().expect("another page");
            let (status, page) = read(&rig, &admin, &format!("{uri}{cursor}")).await;
            assert_eq!(status, StatusCode::OK, "{uri}{cursor}: {page}");
            rows.extend(page["items"].as_array().unwrap().iter().cloned());
            next = page["next_cursor"].as_str().map(|c| format!("&cursor={c}"));
        }
        assert_eq!(days(&rows), expected, "{uri}");
        assert_eq!(next, None, "{uri}: nothing is left");
    }
}

/// A settled event of `org`/`team` with the given request id.
async fn event(pool: &PgPool, request: Ulid, org: Uuid, team: Uuid) {
    sqlx::query!(
        "INSERT INTO spend_events
           (event_at, event_id, operation_id, request_id, attempt_index, part_index, slot, role,
            origin, org_id, team_id, resource_kind, resource_id, charge_policy, status,
            catalog_version_id, overrides_revision, cost, price_missing, detail, cost_breakdown)
         VALUES (now(), $1, $2, $3, 0, 0, 0, 'primary', 'user', $4, $5, 'model_group', $6,
                 'billable', 'settled', $7, $8, 1.5, false, '{}', '{}')",
        Uuid::from(Ulid::new()),
        Uuid::from(Ulid::new()),
        Uuid::from(request),
        org,
        team,
        Uuid::from_u128(1),
        Uuid::from(Ulid::new()),
        0_i64
    )
    .execute(pool)
    .await
    .unwrap();
}

#[tokio::test]
async fn events_by_request_id_follow_rbac() {
    let rig = AdminRig::new("spend_events").await;
    rig.bootstrap().await;
    let org_admin = rig.browser_with("oa@example.test", None, true).await;
    let (other_org, other_team) = foreign_team(&rig).await;
    let mine = Ulid::new();
    let theirs = Ulid::new();
    event(
        &rig.base.pool,
        mine,
        Uuid::from(rig.base.org.ulid()),
        Uuid::from(rig.base.team.ulid()),
    )
    .await;
    event(
        &rig.base.pool,
        theirs,
        Uuid::from(other_org.ulid()),
        Uuid::from(other_team.ulid()),
    )
    .await;
    let (status, own) = read(
        &rig,
        &org_admin,
        &format!("/admin/v1/spend/events?request_id=req_{mine}"),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(own["items"][0]["cost"], "1.5");
    assert_eq!(
        read(
            &rig,
            &org_admin,
            &format!("/admin/v1/spend/events?request_id=req_{theirs}")
        )
        .await
        .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        read(&rig, &org_admin, "/admin/v1/spend/events").await.0,
        StatusCode::BAD_REQUEST
    );
}

#[tokio::test]
async fn a_spend_limit_of_zero_or_above_the_cap_is_a_bad_request_not_clamped() {
    let rig = AdminRig::new("spend_limit_cap").await;
    rig.bootstrap().await;
    let admin = rig.admin_browser().await;
    let team = rig.base.team.to_string();
    for limit in ["0", "201", "100000"] {
        let (status, body) = read(
            &rig,
            &admin,
            &uri("team", &team, &format!("&limit={limit}")),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "limit={limit}: {body}");
        assert_eq!(code(&body), "invalid_request", "limit={limit}");
    }
    let (status, _) = read(&rig, &admin, &uri("team", &team, "&limit=200")).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "the cap itself is a valid page size"
    );
}

/// The clock of a key usage read, stopped at one instant.
struct At(jiff::Timestamp);

impl Clock for At {
    fn now(&self) -> jiff::Timestamp {
        self.0
    }
}

/// What the platform reads of `keys` when it is `now`.
async fn usage_at(rig: &AdminRig, now: &str, keys: &[&str]) -> KeyUsagePage {
    KeyUsage::new(
        PgSpendReadRepo::new(&rig.base.pools),
        At(now.parse().unwrap()),
    )
    .key_usage(&rig.base.root, Some(&keys.join(",")))
    .await
    .unwrap()
}

/// A log row of `key` at `at`.
async fn log_row(rig: &AdminRig, key: &str, at: &str) {
    sqlx::query!(
        "INSERT INTO request_logs (request_id, started_at, surface, route_family, outcome,
                                   http_status, org_id, team_id, key_id)
         VALUES ($1, $2::text::timestamptz, 'inference', 'chat', 'success', 200, $3, $4, $5)",
        format!("req_{}", Ulid::new()),
        at,
        to_uuid(rig.base.org.ulid()),
        to_uuid(rig.base.team.ulid()),
        to_uuid(key.parse::<Ulid>().unwrap())
    )
    .execute(&rig.base.pool)
    .await
    .unwrap();
}

fn usage_uri(keys: &[&str]) -> String {
    format!("/admin/v1/keys/usage?ids={}", keys.join(","))
}

fn keys_of(page: &Value) -> BTreeSet<String> {
    page["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["key_id"].as_str().unwrap().to_owned())
        .collect()
}

/// Every settled call is written once in its day and once in its month: only the month counts.
#[tokio::test]
async fn key_usage_reads_the_month_once() {
    let rig = AdminRig::new("key_usage_month").await;
    let base = &rig.base;
    let (_, user, _) = member(&rig, "alice@example.test", Role::Member, Some(base.team)).await;
    let key = key_row(&rig, base.org, base.team, user, "ci")
        .await
        .to_string();
    let idle = key_row(&rig, base.org, base.team, user, "idle")
        .await
        .to_string();
    let pool = &base.pool;
    rollup(pool, "key", &key, "day", "2026-12-27", "openai", "1.50", 3).await;
    rollup(
        pool,
        "key",
        &key,
        "month",
        "2026-12-01",
        "openai",
        "1.50",
        3,
    )
    .await;
    rollup(
        pool,
        "key",
        &key,
        "month",
        "2026-12-01",
        "anthropic",
        "0.25",
        1,
    )
    .await;
    // What is only metered is not money spent.
    sqlx::query!(
        "UPDATE spend_rollups SET metered_only_cost = 9 WHERE scope_id = $1",
        key
    )
    .execute(pool)
    .await
    .unwrap();
    let page = usage_at(&rig, "2026-12-27T15:00:00Z", &[&key, &idle]).await;
    assert_eq!(page.month.to_string(), "2026-12-01");
    let spent: Vec<(String, String)> = page
        .rows
        .iter()
        .map(|row| {
            (
                row.key.to_string(),
                row.spend_month.amount().normalize().to_string(),
            )
        })
        .collect();
    let mut expected = vec![(key, "1.75".to_owned()), (idle.clone(), "0".to_owned())];
    expected.sort();
    assert_eq!(spent, expected);
    let unused = page
        .rows
        .iter()
        .find(|row| row.key.to_string() == idle)
        .unwrap();
    assert_eq!((unused.last_used_on, unused.last_used_at), (None, None));
}

/// Months begin at midnight UTC, and a day without a settled request is not a day of use.
#[tokio::test]
async fn key_usage_counts_utc_days_and_months() {
    let rig = AdminRig::new("key_usage_utc").await;
    let base = &rig.base;
    let (_, user, _) = member(&rig, "alice@example.test", Role::Member, Some(base.team)).await;
    let key = key_row(&rig, base.org, base.team, user, "ci")
        .await
        .to_string();
    let pool = &base.pool;
    rollup(pool, "key", &key, "month", "2026-12-01", "openai", "2", 4).await;
    rollup(pool, "key", &key, "month", "2027-01-01", "openai", "0.5", 1).await;
    rollup(pool, "key", &key, "day", "2026-12-30", "openai", "2", 4).await;
    rollup(pool, "key", &key, "day", "2026-12-31", "openai", "0", 0).await;
    for (now, month, spend) in [
        ("2026-12-31T23:59:59Z", "2026-12-01", "2"),
        ("2027-01-01T00:00:00Z", "2027-01-01", "0.5"),
    ] {
        let page = usage_at(&rig, now, &[&key]).await;
        assert_eq!(page.month.to_string(), month);
        assert_eq!(
            page.rows[0].spend_month.amount().normalize().to_string(),
            spend
        );
        assert_eq!(
            page.rows[0]
                .last_used_on
                .map(|day| day.to_string())
                .as_deref(),
            Some("2026-12-30")
        );
    }
}

/// The instant is the newest log row of the last day of use; without one only the day is known.
#[tokio::test]
async fn key_usage_names_the_time_of_the_last_day_only() {
    let rig = AdminRig::new("key_usage_instant").await;
    let base = &rig.base;
    let (_, user, _) = member(&rig, "alice@example.test", Role::Member, Some(base.team)).await;
    let used = key_row(&rig, base.org, base.team, user, "used")
        .await
        .to_string();
    let unlogged = key_row(&rig, base.org, base.team, user, "unlogged")
        .await
        .to_string();
    let refused = key_row(&rig, base.org, base.team, user, "refused")
        .await
        .to_string();
    for key in [&used, &unlogged] {
        rollup(
            &base.pool,
            "key",
            key,
            "day",
            "2026-12-30",
            "openai",
            "1",
            2,
        )
        .await;
    }
    for (key, at) in [
        (&used, "2026-12-30T08:00:00Z"),
        (&used, "2026-12-30T14:58:07Z"),
        (&used, "2026-12-31T00:00:00Z"),
        (&unlogged, "2026-12-29T23:59:59Z"),
        (&refused, "2026-12-30T20:00:00Z"),
    ] {
        log_row(&rig, key, at).await;
    }
    let page = usage_at(&rig, "2026-12-31T12:00:00Z", &[&used, &unlogged, &refused]).await;
    let of = |key: &str| {
        let row = page
            .rows
            .iter()
            .find(|row| row.key.to_string() == key)
            .unwrap();
        (
            row.last_used_on.map(|day| day.to_string()),
            row.last_used_at.map(|at| at.to_string()),
        )
    };
    let day = Some("2026-12-30".to_owned());
    assert_eq!(
        of(&used),
        (day.clone(), Some("2026-12-30T14:58:07Z".to_owned()))
    );
    assert_eq!(of(&unlogged), (day, None));
    assert_eq!(of(&refused), (None, None));
}

#[tokio::test]
async fn key_usage_leaves_out_keys_the_caller_cannot_see() {
    let rig = AdminRig::new("key_usage_scopes").await;
    rig.bootstrap().await;
    let base = &rig.base;
    let (alice, me, _) = member(&rig, "alice@example.test", Role::Member, Some(base.team)).await;
    let (_, bob, _) = member(&rig, "bob@example.test", Role::Member, Some(base.team)).await;
    let (lead, _, _) = member(&rig, "lead@example.test", Role::TeamAdmin, Some(base.team)).await;
    let (viewer, _, _) = member(&rig, "view@example.test", Role::Viewer, Some(base.team)).await;
    let owner = rig.browser_with("owner@example.test", None, true).await;
    let (elsewhere, foreign) = foreign_team(&rig).await;
    let mine = key_row(&rig, base.org, base.team, me, "mine")
        .await
        .to_string();
    let theirs = key_row(&rig, base.org, base.team, bob, "theirs")
        .await
        .to_string();
    let second = second_team(&rig).await;
    let other = key_row(&rig, base.org, second, bob, "other")
        .await
        .to_string();
    let outside = key_row(&rig, elsewhere, foreign, bob, "outside")
        .await
        .to_string();
    let missing = Ulid::new().to_string();
    let uri = usage_uri(&[&mine, &theirs, &other, &outside, &missing]);
    let admin = rig.admin_browser().await;
    for (who, seen) in [
        (&alice, vec![&mine]),
        (&lead, vec![&mine, &theirs]),
        (&viewer, vec![&mine, &theirs]),
        (&owner, vec![&mine, &theirs, &other]),
        (&admin, vec![&mine, &theirs, &other, &outside]),
    ] {
        let (status, page) = read(&rig, who, &uri).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(keys_of(&page), seen.into_iter().cloned().collect());
    }
    let (_, page) = read(&rig, &alice, &usage_uri(&[&mine])).await;
    let month = jiff::Timestamp::now()
        .to_zoned(jiff::tz::TimeZone::UTC)
        .date()
        .first_of_month();
    assert_eq!(
        page["items"][0],
        serde_json::json!({
            "key_id": mine, "month": month.to_string(), "spend_month": "0",
            "last_used_on": null, "last_used_at": null,
        })
    );
}

#[tokio::test]
async fn key_usage_refuses_bad_ids_and_callers_without_spend() {
    let rig = AdminRig::new("key_usage_refusals").await;
    rig.bootstrap().await;
    let base = &rig.base;
    let (alice, me, _) = member(&rig, "alice@example.test", Role::Member, Some(base.team)).await;
    let mine = key_row(&rig, base.org, base.team, me, "mine")
        .await
        .to_string();
    let many = vec![mine.as_str(); 201];
    for uri in [
        "/admin/v1/keys/usage".to_owned(),
        usage_uri(&[]),
        usage_uri(&["not-a-ulid"]),
        usage_uri(&[&mine, ""]),
        usage_uri(&many),
    ] {
        let (status, refused) = read(&rig, &alice, &uri).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{uri}");
        assert_eq!(refused["error"]["details"]["fields"][0]["path"], "ids");
    }
    let (status, page) = read(&rig, &alice, &usage_uri(&many[..200])).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(page["items"].as_array().unwrap().len(), 1);

    let project = base
        .tenancy
        .create_project(
            &base.root,
            NewProject {
                team: base.team,
                name: "p".to_owned(),
            },
        )
        .await
        .unwrap();
    let lead = rig.browser_with("project@example.test", None, false).await;
    let user = sqlx::query_scalar!(
        "SELECT id FROM users WHERE email = $1",
        "project@example.test"
    )
    .fetch_one(&base.pool)
    .await
    .unwrap();
    base.tenancy
        .add_membership(
            &base.root,
            NewMembership {
                user: UserId::new(Ulid::from(user)),
                org: base.org,
                team: Some(base.team),
                project: Some(project),
                role: Role::ProjectAdmin,
            },
            None,
        )
        .await
        .unwrap();
    let (status, refused) = read(&rig, &lead, &usage_uri(&[&mine])).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(code(&refused), "forbidden");
}
