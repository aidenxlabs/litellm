//! `/admin/v1/invitations` (plan Task 29; design §8.23.23, A.2-g25; E-T27-2, E-T27-3): the legacy
//! `/invitation/{new,info,update,delete}` capabilities through the invitation resource.

use http::{Method, StatusCode};
use jiff::{SignedDuration, Timestamp};
use litellm_api_http::admin::InvitationCreation;
use litellm_domain::authz::Role;
use litellm_domain::ids::{IdentityProviderId, OrgId};
use litellm_ports::tenancy::{NewMembership, NewOrg};
use serde_json::{Value, json};
use ulid::Ulid;

use super::admin_identity::{AdminRig, Browser, code};
use super::{PASSWORD, body_bytes, body_json, ctx};
use crate::support::bounded;

#[tokio::test]
async fn legacy_invitation_routes_parity() {
    bounded(async {
        let rig = AdminRig::new("admin_invitations").await;
        rig.bootstrap().await;
        let org = rig.base.org;
        let team = rig.base.team;

        // /invitation/new
        let created = rig
            .key(Method::POST, "/admin/v1/invitations")
            .json(&json!({
                "org_id": org.to_string(), "team_id": team.to_string(),
                "email": "New.Person@Example.test", "role": "member",
            }))
            .send(&rig.app)
            .await;
        assert_eq!(created.status(), StatusCode::CREATED);
        let created_text = String::from_utf8(body_bytes(created).await).unwrap();
        let created: Value = serde_json::from_str(&created_text).unwrap();
        assert_eq!(created["email"], json!("new.person@example.test"));
        assert_eq!(created["role"], json!("member"));
        let link = rig.delivery.link_to("new.person@example.test");
        assert!(
            !created_text.contains(link.expose()),
            "the claim link goes to the invited address only"
        );
        assert!(created.get("token").is_none() && created.get("url").is_none());
        let id = created["id"].as_str().unwrap().to_owned();

        // /invitation/info
        let listed = body_json(
            rig.key(Method::GET, &format!("/admin/v1/invitations?org_id={org}"))
                .send(&rig.app)
                .await,
        )
        .await;
        let items = listed["items"].as_array().unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0]["id"], json!(id));
        assert_eq!(items[0]["revoked_at"], Value::Null);
        assert_eq!(items[0]["accepted_at"], Value::Null);
        let without_org = rig
            .key(Method::GET, "/admin/v1/invitations")
            .send(&rig.app)
            .await;
        assert_eq!(without_org.status(), StatusCode::BAD_REQUEST);

        // /invitation/update
        let later = (Timestamp::now() + SignedDuration::from_hours(72)).to_string();
        let updated = rig
            .key(Method::PATCH, &format!("/admin/v1/invitations/{id}"))
            .json(&json!({"expires_at": later, "role": "viewer"}))
            .send(&rig.app)
            .await;
        assert_eq!(updated.status(), StatusCode::NO_CONTENT);
        let listed = body_json(
            rig.key(Method::GET, &format!("/admin/v1/invitations?org_id={org}"))
                .send(&rig.app)
                .await,
        )
        .await;
        assert_eq!(listed["items"][0]["role"], json!("viewer"));
        let past = rig
            .key(Method::PATCH, &format!("/admin/v1/invitations/{id}"))
            .json(&json!({"expires_at": "2020-01-01T00:00:00Z", "role": "viewer"}))
            .send(&rig.app)
            .await;
        assert_eq!(past.status(), StatusCode::BAD_REQUEST);
        let platform_role = rig
            .key(Method::PATCH, &format!("/admin/v1/invitations/{id}"))
            .json(&json!({"expires_at": later, "role": "platform_admin"}))
            .send(&rig.app)
            .await;
        assert_eq!(platform_role.status(), StatusCode::BAD_REQUEST);

        // a member of the organization may not invite
        rig.base
            .user_with_password("member@example.test", PASSWORD)
            .await;
        let member = rig.login("member@example.test", PASSWORD).await;
        let refused = member
            .write(Method::POST, "/admin/v1/invitations")
            .json(&json!({
                "org_id": org.to_string(), "email": "other@example.test", "role": "member",
            }))
            .send(&rig.app)
            .await;
        assert_eq!(refused.status(), StatusCode::FORBIDDEN);
        assert_eq!(code(&body_json(refused).await), "forbidden");

        // /invitation/delete
        let revoked = rig
            .key(Method::DELETE, &format!("/admin/v1/invitations/{id}"))
            .send(&rig.app)
            .await;
        assert_eq!(revoked.status(), StatusCode::NO_CONTENT);
        let listed = body_json(
            rig.key(Method::GET, &format!("/admin/v1/invitations?org_id={org}"))
                .send(&rig.app)
                .await,
        )
        .await;
        assert!(listed["items"][0]["revoked_at"].is_string());
    })
    .await;
}

#[tokio::test]
async fn withheld_creation_mounts_no_invite_route_and_sends_nothing() {
    bounded(async {
        let rig =
            AdminRig::with_invitations("admin_invitations_withheld", InvitationCreation::Withheld)
                .await;
        rig.bootstrap().await;
        let org = rig.base.org;

        let attempted = rig
            .key(Method::POST, "/admin/v1/invitations")
            .json(&json!({
                "org_id": org.to_string(), "email": "nobody@example.test", "role": "member",
            }))
            .send(&rig.app)
            .await;
        assert_eq!(
            attempted.status(),
            StatusCode::METHOD_NOT_ALLOWED,
            "no handler answers a create while no mail channel can deliver the link"
        );
        assert!(rig.delivery.is_empty(), "nothing reached the delivery port");

        let listed = body_json(
            rig.key(Method::GET, &format!("/admin/v1/invitations?org_id={org}"))
                .send(&rig.app)
                .await,
        )
        .await;
        assert!(
            listed["items"].as_array().unwrap().is_empty(),
            "the refused create left no invitation row"
        );
    })
    .await;
}

#[tokio::test]
async fn resend_answers_id_and_expiry_only_and_replaces_the_link() {
    bounded(async {
        let rig = AdminRig::new("admin_invitations_resend").await;
        rig.bootstrap().await;
        let created = body_json(
            rig.key(Method::POST, "/admin/v1/invitations")
                .json(&json!({
                    "org_id": rig.base.org.to_string(), "team_id": rig.base.team.to_string(),
                    "email": "again@example.test", "role": "member",
                }))
                .send(&rig.app)
                .await,
        )
        .await;
        let id = created["id"].as_str().unwrap().to_owned();
        let first = rig.delivery.link_to("again@example.test");
        let resent = rig
            .key(Method::POST, &format!("/admin/v1/invitations/{id}/resend"))
            .send(&rig.app)
            .await;
        assert_eq!(resent.status(), StatusCode::OK);
        let text = String::from_utf8(body_bytes(resent).await).unwrap();
        let body: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(body["id"], json!(id));
        assert!(body["expires_at"].is_string());
        assert_eq!(body.as_object().unwrap().len(), 2, "no link, no address");
        let second = rig.delivery.link_to("again@example.test");
        assert_ne!(first.expose(), second.expose());
        assert!(!text.contains(second.expose()));
        let unknown = rig
            .key(
                Method::POST,
                "/admin/v1/invitations/01J00000000000000000000000/resend",
            )
            .send(&rig.app)
            .await;
        assert_eq!(unknown.status(), StatusCode::NOT_FOUND);
    })
    .await;
}

#[tokio::test]
async fn accept_without_a_verified_single_sign_on_session_is_404_invalid_token() {
    bounded(async {
        let rig = AdminRig::new("admin_invitations_accept").await;
        rig.bootstrap().await;
        rig.key(Method::POST, "/admin/v1/invitations")
            .json(&json!({
                "org_id": rig.base.org.to_string(), "team_id": rig.base.team.to_string(),
                "email": "member@example.test", "role": "member",
            }))
            .send(&rig.app)
            .await;
        let link = rig.delivery.link_to("member@example.test");
        let token = url::Url::parse(link.expose())
            .unwrap()
            .query_pairs()
            .find(|(k, _)| k == "invite")
            .unwrap()
            .1
            .into_owned();
        rig.base
            .user_with_password("member@example.test", PASSWORD)
            .await;
        let browser = rig.login("member@example.test", PASSWORD).await;
        let refused = browser
            .write(Method::POST, "/admin/v1/me/invitations/accept")
            .json(&json!({"invitation_link": token}))
            .send(&rig.app)
            .await;
        assert_eq!(refused.status(), StatusCode::NOT_FOUND);
        assert_eq!(code(&body_json(refused).await), "invalid_token");
        let by_key = rig
            .key(Method::POST, "/admin/v1/me/invitations/accept")
            .json(&json!({"invitation_link": token}))
            .send(&rig.app)
            .await;
        assert_eq!(by_key.status(), StatusCode::FORBIDDEN);
    })
    .await;
}

/// The link token of the latest invitation delivered to `email`.
fn delivered_token(rig: &AdminRig, email: &str) -> String {
    let link = rig.delivery.link_to(email);
    url::Url::parse(link.expose())
        .unwrap()
        .query_pairs()
        .find(|(k, _)| k == "invite")
        .unwrap()
        .1
        .into_owned()
}

#[tokio::test]
async fn an_account_already_in_the_team_is_refused_as_already_member() {
    bounded(async {
        let rig = AdminRig::new("admin_invitations_already_member").await;
        rig.bootstrap().await;
        let base = &rig.base;
        let admin = rig.admin_browser().await;
        let created = admin
            .write(Method::POST, "/admin/v1/invitations")
            .json(&json!({
                "org_id": base.org.to_string(), "team_id": base.team.to_string(),
                "email": "member@example.test", "role": "member",
            }))
            .send(&rig.app)
            .await;
        assert_eq!(created.status(), StatusCode::CREATED);
        let token = delivered_token(&rig, "member@example.test");
        let user = base
            .user_with_password("member@example.test", PASSWORD)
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
        let issued = base
            .sessions
            .issue_asserting(
                user,
                Some(IdentityProviderId::new(Ulid::new())),
                Some("member@example.test".to_owned()),
                &ctx(),
            )
            .await
            .unwrap();

        let refused = Browser::of_session(&issued)
            .write(Method::POST, "/admin/v1/me/invitations/accept")
            .json(&json!({"invitation_link": token}))
            .send(&rig.app)
            .await;
        assert_eq!(refused.status(), StatusCode::CONFLICT);
        assert_eq!(code(&body_json(refused).await), "already_member");
    })
    .await;
}

#[tokio::test]
async fn a_resend_the_transport_refuses_is_503_delivery_failed() {
    bounded(async {
        let rig = AdminRig::new("admin_invitations_delivery_failed").await;
        rig.bootstrap().await;
        let created = body_json(
            rig.key(Method::POST, "/admin/v1/invitations")
                .json(&json!({
                    "org_id": rig.base.org.to_string(), "team_id": rig.base.team.to_string(),
                    "email": "unlucky@example.test", "role": "member",
                }))
                .send(&rig.app)
                .await,
        )
        .await;
        let id = created["id"].as_str().unwrap().to_owned();
        rig.delivery.failing(true);

        let refused = rig
            .key(Method::POST, &format!("/admin/v1/invitations/{id}/resend"))
            .send(&rig.app)
            .await;
        assert_eq!(refused.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(code(&body_json(refused).await), "delivery_failed");
    })
    .await;
}

#[tokio::test]
async fn an_invitation_into_an_sso_enforced_organization_without_a_provider_is_sso_unavailable() {
    bounded(async {
        let rig = AdminRig::new("admin_invitations_sso_unavailable").await;
        rig.bootstrap().await;
        rig.base.set_sso_enforced(true).await;

        let refused = rig
            .key(Method::POST, "/admin/v1/invitations")
            .json(&json!({
                "org_id": rig.base.org.to_string(), "team_id": rig.base.team.to_string(),
                "email": "nobody@example.test", "role": "member",
            }))
            .send(&rig.app)
            .await;
        assert_eq!(refused.status(), StatusCode::CONFLICT);
        assert_eq!(code(&body_json(refused).await), "sso_unavailable");
        assert!(rig.delivery.is_empty(), "nothing reached the delivery port");
    })
    .await;
}

/// The ids of every page of `path`, following `next_cursor` with `limit` per page.
async fn every_page(rig: &AdminRig, path: &str, limit: usize) -> Vec<Vec<String>> {
    let mut pages = Vec::new();
    let mut cursor: Option<String> = None;
    loop {
        let uri = match &cursor {
            Some(cursor) => format!("{path}&limit={limit}&cursor={cursor}"),
            None => format!("{path}&limit={limit}"),
        };
        let page = rig.key(Method::GET, &uri).send(&rig.app).await;
        assert_eq!(page.status(), StatusCode::OK);
        let page = body_json(page).await;
        let ids: Vec<String> = page["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["id"].as_str().unwrap().to_owned())
            .collect();
        assert!(ids.len() <= limit, "a page holds at most `limit` items");
        pages.push(ids);
        match page["next_cursor"].as_str() {
            Some(next) => cursor = Some(next.to_owned()),
            None => return pages,
        }
    }
}

#[tokio::test]
async fn keyset_pages_return_every_invitation_of_the_org_once_and_none_of_another_org() {
    bounded(async {
        let rig = AdminRig::new("admin_invitations_keyset").await;
        rig.bootstrap().await;
        let org = rig.base.org;
        let other = rig
            .base
            .tenancy
            .create_org(
                &rig.base.root,
                NewOrg {
                    name: "invitations-other-org".into(),
                },
            )
            .await
            .unwrap();
        // An invitation reads the organization's sign-in policy from the directory, which fails
        // closed for an organization it has not loaded yet.
        rig.base.directory.reload().await.unwrap();
        let invite = |org: OrgId, n: usize| {
            rig.key(Method::POST, "/admin/v1/invitations").json(&json!({
                "org_id": org.to_string(), "email": format!("keyset{n}@example.test"),
                "role": "org_admin",
            }))
        };
        let mut own = Vec::new();
        for n in 0..5 {
            let created = invite(org, n).send(&rig.app).await;
            assert_eq!(created.status(), StatusCode::CREATED);
            own.push(body_json(created).await["id"].as_str().unwrap().to_owned());
        }
        let mut foreign = Vec::new();
        for n in 5..7 {
            let created = invite(other, n).send(&rig.app).await;
            assert_eq!(created.status(), StatusCode::CREATED);
            foreign.push(body_json(created).await["id"].as_str().unwrap().to_owned());
        }

        let pages = every_page(&rig, &format!("/admin/v1/invitations?org_id={org}"), 2).await;
        assert_eq!(pages.len(), 3, "5 rows at 2 per page: {pages:?}");
        let seen: Vec<String> = pages.into_iter().flatten().collect();
        let mut sorted = own.clone();
        sorted.sort();
        assert_eq!(seen, sorted, "every row once, in id order");
        assert!(seen.iter().all(|id| !foreign.contains(id)));
        let theirs: Vec<String> =
            every_page(&rig, &format!("/admin/v1/invitations?org_id={other}"), 200)
                .await
                .into_iter()
                .flatten()
                .collect();
        assert_eq!(theirs.len(), 2);
        assert!(theirs.iter().all(|id| !own.contains(id)));

        for (query, why) in [
            (
                "limit=201",
                "a limit above the maximum is refused, not clamped",
            ),
            ("limit=0", "a zero limit is refused"),
            (
                "cursor=not-an-id",
                "a cursor that is no invitation id is refused",
            ),
        ] {
            let refused = rig
                .key(
                    Method::GET,
                    &format!("/admin/v1/invitations?org_id={org}&{query}"),
                )
                .send(&rig.app)
                .await;
            assert_eq!(refused.status(), StatusCode::BAD_REQUEST, "{why}");
            assert_eq!(code(&body_json(refused).await), "invalid_request", "{why}");
        }
    })
    .await;
}
