//! `GET /admin/v1/teams?joinable=true` and `POST /admin/v1/teams/{id}/join` (plan P10 Task 8;
//! design §8.11.2): joinable teams are listed and joined only inside organizations the caller
//! already belongs to.

use http::{Method, StatusCode};
use litellm_domain::authz::Role;
use litellm_domain::ids::{OrgId, TeamId};
use litellm_infra_postgres::ids::to_uuid;
use litellm_ports::tenancy::{NewMembership, NewOrg, NewTeam};
use serde_json::{Value, json};
use ulid::Ulid;

use super::admin_identity::{AdminRig, Browser, code};
use super::{PASSWORD, body_json};

async fn set_joinable(rig: &AdminRig, team: TeamId, joinable: bool) {
    sqlx::query!(
        "UPDATE teams SET joinable = $2 WHERE id = $1",
        to_uuid(team.ulid()),
        joinable
    )
    .execute(&rig.base.pool)
    .await
    .unwrap();
}

async fn joinable_names(rig: &AdminRig, who: &Browser) -> Vec<String> {
    let resp = who
        .get("/admin/v1/teams?joinable=true")
        .send(&rig.app)
        .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body: Value = body_json(resp).await;
    body["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_owned())
        .collect()
}

/// A second organization with a joinable team; returns the team.
async fn foreign_joinable_team(rig: &AdminRig) -> (OrgId, TeamId) {
    let base = &rig.base;
    let org = base
        .tenancy
        .create_org(
            &base.root,
            NewOrg {
                name: "other-org".into(),
            },
        )
        .await
        .unwrap();
    let team = base
        .tenancy
        .create_team(
            &base.root,
            NewTeam {
                org,
                name: "foreign-open".into(),
                limit_policy: None,
                allowed_models: None,
            },
        )
        .await
        .unwrap();
    set_joinable(rig, team, true).await;
    (org, team)
}

#[tokio::test]
async fn joinable_lists_and_joins_only_teams_of_organizations_the_caller_belongs_to() {
    let rig = AdminRig::new("teams_joinable").await;
    let base = &rig.base;
    let open = base
        .tenancy
        .create_team(
            &base.root,
            NewTeam {
                org: base.org,
                name: "open-team".into(),
                limit_policy: None,
                allowed_models: None,
            },
        )
        .await
        .unwrap();
    let closed = base
        .tenancy
        .create_team(
            &base.root,
            NewTeam {
                org: base.org,
                name: "closed-team".into(),
                limit_policy: None,
                allowed_models: None,
            },
        )
        .await
        .unwrap();
    set_joinable(&rig, open, true).await;
    let (_, foreign) = foreign_joinable_team(&rig).await;
    // The caller is a plain member of the first organization's fixture team.
    let user = base
        .user_with_password("joiner@example.test", PASSWORD)
        .await;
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
    let joiner = rig.login("joiner@example.test", PASSWORD).await;
    // Only the open team of the caller's own organization is listed: not the closed one, not
    // the other organization's open one.
    assert_eq!(joinable_names(&rig, &joiner).await, ["open-team"]);
    // Joining the foreign organization's team is refused like a missing team, and writes nothing.
    let denied = joiner
        .write(Method::POST, &format!("/admin/v1/teams/{foreign}/join"))
        .json(&serde_json::json!({}))
        .send(&rig.app)
        .await;
    assert_eq!(denied.status(), StatusCode::FORBIDDEN);
    assert_eq!(code(&body_json(denied).await), "forbidden");
    let closed_try = joiner
        .write(Method::POST, &format!("/admin/v1/teams/{closed}/join"))
        .json(&serde_json::json!({}))
        .send(&rig.app)
        .await;
    assert_eq!(closed_try.status(), StatusCode::FORBIDDEN);
    let memberships = sqlx::query_scalar!(
        r#"SELECT count(*) AS "n!" FROM memberships WHERE user_id = $1"#,
        to_uuid(user.ulid())
    )
    .fetch_one(&base.pool)
    .await
    .unwrap();
    assert_eq!(memberships, 1, "nothing was written");
    // Joining the open team makes the caller a member, once; it then leaves the list.
    let joined = joiner
        .write(Method::POST, &format!("/admin/v1/teams/{open}/join"))
        .json(&serde_json::json!({}))
        .send(&rig.app)
        .await;
    assert_eq!(joined.status(), StatusCode::CREATED);
    let again = joiner
        .write(Method::POST, &format!("/admin/v1/teams/{open}/join"))
        .json(&serde_json::json!({}))
        .send(&rig.app)
        .await;
    assert_eq!(again.status(), StatusCode::CREATED);
    let role = sqlx::query_scalar!(
        "SELECT role FROM memberships WHERE user_id = $1 AND team_id = $2",
        to_uuid(user.ulid()),
        to_uuid(open.ulid())
    )
    .fetch_all(&base.pool)
    .await
    .unwrap();
    assert_eq!(role, ["member"]);
    assert!(joinable_names(&rig, &joiner).await.is_empty());
    // A user with no membership anywhere sees and joins nothing, and a deleted or blocked
    // team is never offered.
    let stranger = base
        .user_with_password("stranger@example.test", PASSWORD)
        .await;
    let _ = stranger;
    let outsider = rig.login("stranger@example.test", PASSWORD).await;
    assert!(joinable_names(&rig, &outsider).await.is_empty());
    let try_open = outsider
        .write(Method::POST, &format!("/admin/v1/teams/{open}/join"))
        .json(&serde_json::json!({}))
        .send(&rig.app)
        .await;
    assert_eq!(try_open.status(), StatusCode::FORBIDDEN);
}

/// Two joins of one user racing: the membership the other join committed after this join read
/// none answers 409 (`conflict`), never 500, and leaves exactly one membership and no audit row of
/// the losing join.
#[tokio::test]
async fn a_join_that_loses_the_race_to_a_concurrent_join_answers_conflict() {
    let rig = AdminRig::new("teams_join_race").await;
    let base = &rig.base;
    let open = base
        .tenancy
        .create_team(
            &base.root,
            NewTeam {
                org: base.org,
                name: "race-team".into(),
                limit_policy: None,
                allowed_models: None,
            },
        )
        .await
        .unwrap();
    set_joinable(&rig, open, true).await;
    let user = base
        .user_with_password("racer@example.test", PASSWORD)
        .await;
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
    let racer = rig.login("racer@example.test", PASSWORD).await;
    let audits_before = sqlx::query_scalar!(
        r#"SELECT count(*) AS "n!" FROM audit_log WHERE action = 'membership.add' AND target_kind = 'membership'"#
    )
    .fetch_one(&base.pool)
    .await
    .unwrap();

    // The concurrent join holds its membership row uncommitted, so the request reads no
    // membership and its insert waits on the unique key until the other join commits.
    let mut other = base.pool.begin().await.unwrap();
    sqlx::query!(
        "INSERT INTO memberships (id, user_id, org_id, team_id, role) VALUES ($1, $2, $3, $4, 'member')",
        to_uuid(ulid::Ulid::new()),
        to_uuid(user.ulid()),
        to_uuid(base.org.ulid()),
        to_uuid(open.ulid())
    )
    .execute(&mut *other)
    .await
    .unwrap();
    let join = racer
        .write(Method::POST, &format!("/admin/v1/teams/{open}/join"))
        .json(&serde_json::json!({}))
        .send(&rig.app);
    let commit_once_blocked = async {
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            loop {
                let waiting = sqlx::query_scalar!(
                    r#"SELECT count(*) AS "n!" FROM pg_stat_activity
                        WHERE datname = current_database() AND wait_event_type = 'Lock'"#
                )
                .fetch_one(&base.pool)
                .await
                .unwrap();
                if waiting > 0 {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the join waits on the concurrent membership");
        other.commit().await.unwrap();
    };
    let (lost, ()) = tokio::join!(join, commit_once_blocked);
    assert_eq!(lost.status(), StatusCode::CONFLICT);
    assert_eq!(code(&body_json(lost).await), "conflict");
    let memberships = sqlx::query_scalar!(
        r#"SELECT count(*) AS "n!" FROM memberships WHERE user_id = $1 AND team_id = $2"#,
        to_uuid(user.ulid()),
        to_uuid(open.ulid())
    )
    .fetch_one(&base.pool)
    .await
    .unwrap();
    assert_eq!(memberships, 1, "the concurrent join's membership only");
    let audits_after = sqlx::query_scalar!(
        r#"SELECT count(*) AS "n!" FROM audit_log WHERE action = 'membership.add' AND target_kind = 'membership'"#
    )
    .fetch_one(&base.pool)
    .await
    .unwrap();
    assert_eq!(
        audits_after, audits_before,
        "the losing join rolled back its audit row"
    );

    let again = racer
        .write(Method::POST, &format!("/admin/v1/teams/{open}/join"))
        .json(&serde_json::json!({}))
        .send(&rig.app)
        .await;
    assert_eq!(
        again.status(),
        StatusCode::CREATED,
        "a retry finds the committed membership"
    );
}

#[tokio::test]
async fn a_member_is_added_only_by_who_may_and_a_refusal_tells_nothing_of_the_team() {
    let rig = AdminRig::new("teams_add_member_refused").await;
    let base = &rig.base;
    let sibling = NewTeam {
        org: base.org,
        name: "sibling".into(),
        limit_policy: None,
        allowed_models: None,
    };
    let sibling = base.tenancy.create_team(&base.root, sibling).await.unwrap();
    let mut refused = vec![
        rig.browser_with("billing@example.test", Some(Role::BillingAdmin), false)
            .await,
    ];
    for (email, team, role) in [
        ("member@example.test", base.team, Role::Member),
        ("lead@example.test", sibling, Role::TeamAdmin),
    ] {
        let membership = NewMembership {
            user: base.user_with_password(email, PASSWORD).await,
            org: base.org,
            team: Some(team),
            project: None,
            role,
        };
        base.tenancy
            .add_membership(&base.root, membership, None)
            .await
            .unwrap();
        refused.push(rig.login(email, PASSWORD).await);
    }
    let user = base.user_with_password("new@example.test", PASSWORD).await;
    let add = async |who: &Browser, team: TeamId| {
        let resp = who
            .write(Method::POST, &format!("/admin/v1/teams/{team}/members"))
            .json(&json!({"user_id": user.to_string(), "role": "member"}))
            .send(&rig.app)
            .await;
        (resp.status(), body_json(resp).await)
    };
    let missing = TeamId::new(Ulid::new());
    for who in &refused {
        let (status, body) = add(who, base.team).await;
        assert_eq!((status, code(&body)), (StatusCode::FORBIDDEN, "forbidden"));
        assert_eq!(add(who, missing).await, (status, body));
    }
    let root = rig
        .browser_with("pa@example.test", Some(Role::PlatformAdmin), false)
        .await;
    assert_eq!(add(&root, missing).await.0, StatusCode::NOT_FOUND);
    let boss = rig.browser_with("oa@example.test", None, true).await;
    // The first who is not refused adds the membership: none was written before.
    assert_eq!(add(&boss, base.team).await.0, StatusCode::CREATED);
}

#[tokio::test]
async fn blocked_and_system_teams_are_not_joinable_and_the_list_rejects_odd_queries() {
    let rig = AdminRig::new("teams_joinable_blocked").await;
    let base = &rig.base;
    let blocked = base
        .tenancy
        .create_team(
            &base.root,
            NewTeam {
                org: base.org,
                name: "blocked-open".into(),
                limit_policy: None,
                allowed_models: None,
            },
        )
        .await
        .unwrap();
    set_joinable(&rig, blocked, true).await;
    sqlx::query!(
        "UPDATE teams SET blocked = true WHERE id = $1",
        to_uuid(blocked.ulid())
    )
    .execute(&base.pool)
    .await
    .unwrap();
    sqlx::query!("UPDATE teams SET joinable = true WHERE is_system")
        .execute(&base.pool)
        .await
        .unwrap();
    let user = base.user_with_password("j@example.test", PASSWORD).await;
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
    let who = rig.login("j@example.test", PASSWORD).await;
    assert!(joinable_names(&rig, &who).await.is_empty());
    let join = who
        .write(Method::POST, &format!("/admin/v1/teams/{blocked}/join"))
        .json(&serde_json::json!({}))
        .send(&rig.app)
        .await;
    assert_eq!(join.status(), StatusCode::FORBIDDEN);
    let odd = who
        .get("/admin/v1/teams?joinable=maybe")
        .send(&rig.app)
        .await;
    assert_eq!(odd.status(), StatusCode::BAD_REQUEST);
}
