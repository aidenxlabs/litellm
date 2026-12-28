//! Key edits through `KeyViews` (design §8.11.3): the patch checks that refuse before the key
//! is read, a tag change checked against the key's team, and the owner rule for every kind of
//! caller (a session, a key, an external principal, the master key) and key owner.

use std::collections::BTreeSet;

use litellm_app::admin::key_views::KeyPatch;
use litellm_app::admin::keys::OwnerRef;
use litellm_domain::authz::{AuthMethod, Caller, KeyScope, Role, RoleScope, Subject};
use litellm_domain::ids::{AgentId, ApiKeyId};
use litellm_domain::keys::KeyNamePattern;
use litellm_domain::managed::ManagedId;
use litellm_infra_postgres::ids::to_uuid;
use litellm_ports::keys::{KeyError, KeyListFilter, KeyStateFilter};
use litellm_ports::tenancy::{Actor, NewProject, NewServiceAccount};
use ulid::Ulid;

use crate::app::identity::network::Rig;
use crate::app::keys::{
    Fx, TestKeyViews, allow_tags, body, fixture, key_views_over, project_member, register_tags,
    request,
};
use crate::app::tenancy::at;
use crate::support::bounded;

fn views(fx: &Fx) -> TestKeyViews {
    key_views_over(
        &fx.h.pools,
        &fx.clock,
        KeyNamePattern::compile("[a-z0-9-]+").unwrap(),
    )
}

fn renamed(name: &str) -> KeyPatch {
    KeyPatch {
        name: Some(name.to_owned()),
        ..KeyPatch::default()
    }
}

async fn version(fx: &Fx, views: &TestKeyViews, key: ApiKeyId) -> u64 {
    views.get(&fx.h.root, key).await.unwrap().version
}

async fn name_of(fx: &Fx, views: &TestKeyViews, key: ApiKeyId) -> Option<String> {
    views.get(&fx.h.root, key).await.unwrap().name
}

#[tokio::test]
async fn a_patch_with_an_invalid_name_or_list_is_refused_before_the_key_is_read() {
    bounded(async {
        let fx = fixture("key_views_patch_checks").await;
        let views = views(&fx);
        let missing = ApiKeyId::new(Ulid::new());
        let agents: Vec<AgentId> = (0..1_001).map(|_| AgentId::new(Ulid::new())).collect();
        let stores: Vec<ManagedId> = (0..1_001)
            .map(|_| ManagedId::generate("vs", Ulid::new()).unwrap())
            .collect();
        let cases = [
            (renamed("  "), "key name is empty"),
            (
                KeyPatch {
                    allowed_prompts: Some(vec!["bad\nname".to_owned()]),
                    ..KeyPatch::default()
                },
                "`allowed_prompts` holds too many or invalid prompt names",
            ),
            (
                KeyPatch {
                    allowed_search_tools: Some(vec!["bad name".to_owned()]),
                    ..KeyPatch::default()
                },
                "`allowed_search_tools` holds too many or invalid search tool names",
            ),
            (
                KeyPatch {
                    allowed_agents: Some(Some(agents)),
                    ..KeyPatch::default()
                },
                "`allowed_agents` holds too many agents",
            ),
            (
                KeyPatch {
                    allowed_vector_stores: Some(Some(stores)),
                    ..KeyPatch::default()
                },
                "`allowed_vector_stores` holds too many vector stores",
            ),
            (
                KeyPatch {
                    policies: Some(vec!["bad policy".to_owned()]),
                    ..KeyPatch::default()
                },
                "`policies` holds too many or invalid policy names",
            ),
        ];
        for (patch, why) in cases {
            assert_eq!(
                views.update(&fx.h.root, missing, 1, patch).await,
                Err(KeyError::Validation(why.to_owned())),
                "{why}"
            );
        }
        assert_eq!(
            views
                .update(&fx.admin, missing, 1, renamed("ci-renamed"))
                .await,
            Err(KeyError::Forbidden),
            "a key that does not exist is refused like one the caller may not edit"
        );
    })
    .await;
}

#[tokio::test]
async fn a_tag_change_must_name_tags_the_keys_team_allows() {
    bounded(async {
        let fx = fixture("key_views_tags").await;
        register_tags(&fx.h.pool, fx.org, &["core-tag"]).await;
        allow_tags(&fx.h.pool, fx.team, &["core-tag"]).await;
        let views = views(&fx);
        let k = fx.issue("tags-1").await;
        let before = version(&fx, &views, k.key).await;
        let tagged = |tag: &str| KeyPatch {
            allowed_tags: Some(vec![tag.to_owned()]),
            ..KeyPatch::default()
        };
        assert_eq!(
            views
                .update(&fx.member, k.key, before, tagged("stray-tag"))
                .await,
            Err(KeyError::Validation(
                "tag `stray-tag` is not an allowed tag of the key's team".to_owned()
            ))
        );
        let tagged_version = views
            .update(&fx.member, k.key, before, tagged("core-tag"))
            .await
            .unwrap();
        let row = views.get(&fx.h.root, k.key).await.unwrap();
        assert_eq!(row.allowed_tags, ["core-tag"]);
        assert_eq!(row.version, tagged_version);
        let cleared = KeyPatch {
            allowed_tags: Some(Vec::new()),
            default_tags: Some(Vec::new()),
            ..KeyPatch::default()
        };
        views
            .update(&fx.member, k.key, tagged_version, cleared)
            .await
            .unwrap();
        let row = views.get(&fx.h.root, k.key).await.unwrap();
        assert!(row.allowed_tags.is_empty() && row.default_tags.is_empty());
    })
    .await;
}

/// A key, an external principal and the master key act with no user of their own here, so the
/// owner rule reads the owner's roles and lets each through only above them.
#[tokio::test]
async fn a_key_an_external_principal_and_the_master_key_edit_a_key_over_its_owners_roles() {
    bounded(async {
        let fx = fixture("key_views_callers").await;
        let views = views(&fx);
        let k = fx.issue("callers-1").await;
        let writes = BTreeSet::from([KeyScope::AdminWrite]);
        let as_team_admin = |caller: Caller, audit_id: String| Actor {
            subject: Subject {
                caller,
                grants: at(Role::TeamAdmin, RoleScope::Team(fx.team)),
            },
            audit_id,
        };
        // A real key of the team with the scopes it acts with: an edit by a key reads the calling
        // key's mint ceiling, whose scopes are the stored key's (authentication gives the same).
        let mut caller_request = request(fx.team, OwnerRef::User(fx.owner));
        caller_request.scopes = writes.clone();
        let caller_key = fx
            .keys
            .create(
                &fx.member,
                caller_request,
                "callers-key",
                &body("callers-key"),
            )
            .await
            .unwrap()
            .key;
        let callers = [
            (
                "by-key",
                as_team_admin(
                    Caller::Key {
                        key: caller_key,
                        owner_user: None,
                        scopes: writes.clone(),
                        jwt_subject: None,
                    },
                    caller_key.to_string(),
                ),
            ),
            (
                "by-external",
                as_team_admin(
                    Caller::External {
                        user: None,
                        method: AuthMethod::VirtualKey,
                        scopes: writes.clone(),
                    },
                    "external".to_owned(),
                ),
            ),
            (
                "by-master",
                Actor {
                    subject: Subject {
                        caller: Caller::MasterKey,
                        grants: at(Role::PlatformAdmin, RoleScope::Platform),
                    },
                    audit_id: "master".to_owned(),
                },
            ),
        ];
        for (name, actor) in callers {
            let current = version(&fx, &views, k.key).await;
            let written = views.update(&actor, k.key, current, renamed(name)).await;
            assert!(
                matches!(written, Ok(next) if next > current),
                "{name}: {written:?}"
            );
            assert_eq!(name_of(&fx, &views, k.key).await.as_deref(), Some(name));
        }
    })
    .await;
}

#[tokio::test]
async fn a_team_admin_edits_a_service_account_key_but_not_a_key_of_the_organizations_admin() {
    bounded(async {
        let fx = fixture("key_views_owner_kinds").await;
        let views = views(&fx);
        let bot =
            fx.h.tenancy
                .create_service_account(
                    &fx.admin,
                    NewServiceAccount {
                        team: fx.team,
                        name: "bot".to_owned(),
                        role: Role::Member,
                    },
                    None,
                )
                .await
                .unwrap();
        let bot_key = fx
            .keys
            .create(
                &fx.admin,
                request(fx.team, OwnerRef::ServiceAccount(bot)),
                "sa-1",
                &body("sa-1"),
            )
            .await
            .unwrap();
        let current = version(&fx, &views, bot_key.key).await;
        views
            .update(&fx.admin, bot_key.key, current, renamed("bot-renamed"))
            .await
            .unwrap();
        assert_eq!(
            name_of(&fx, &views, bot_key.key).await.as_deref(),
            Some("bot-renamed")
        );

        let boss = fx.h.user("boss@example.test", None).await;
        fx.h.member(boss, fx.org, None, Role::OrgAdmin).await;
        let boss_key = fx
            .keys
            .create(
                &fx.h.root,
                request(fx.team, OwnerRef::User(boss)),
                "boss-1",
                &body("boss-1"),
            )
            .await
            .unwrap();
        let current = version(&fx, &views, boss_key.key).await;
        assert_eq!(
            views
                .update(&fx.admin, boss_key.key, current, renamed("boss-renamed"))
                .await,
            Err(KeyError::Forbidden),
            "a team admin does not outrank the organization's admin"
        );
        assert_eq!(
            name_of(&fx, &views, boss_key.key).await.as_deref(),
            Some("ci"),
            "the refused edit changed nothing"
        );
    })
    .await;
}

/// An edit commits with a bump of the key's organization revision, so the principal cache drops
/// the key's cached principal and the next request through it sees the edit (design §8.11.3).
#[tokio::test]
async fn update_bumps_org_revision_and_principal_cache_refreshes() {
    bounded(async {
        let mut rig = Rig::new("key_views_revision").await;
        register_tags(&rig.fx.h.pool, rig.fx.org, &["core-tag"]).await;
        allow_tags(&rig.fx.h.pool, rig.fx.team, &["core-tag"]).await;
        let views = views(&rig.fx);
        let k = rig
            .keys()
            .create(
                &rig.fx.member,
                request(rig.fx.team, OwnerRef::User(rig.fx.owner)),
                "revision-1",
                &body("revision-1"),
            )
            .await
            .unwrap();
        rig.caught_up().await;
        assert!(
            rig.principal(&k)
                .await
                .key_admission
                .allowed_tags
                .is_empty()
        );
        let before = rig.fx.h.revision(rig.fx.org).await;
        let current = version(&rig.fx, &views, k.key).await;
        let tagged = KeyPatch {
            allowed_tags: Some(vec!["core-tag".to_owned()]),
            ..KeyPatch::default()
        };
        views
            .update(&rig.fx.member, k.key, current, tagged)
            .await
            .unwrap();
        assert_eq!(
            rig.fx.h.revision(rig.fx.org).await,
            before + 1,
            "the edit bumps its organization's revision once"
        );
        rig.caught_up().await;
        assert_eq!(
            rig.principal(&k).await.key_admission.allowed_tags,
            ["core-tag"],
            "the cached principal was refreshed by the revision"
        );
        rig.stop().await;
    })
    .await;
}

/// A project admin edits the keys of its own project (its own and another project admin's: a
/// project-level membership is always `project_admin`) and nothing above or beside it: a
/// team-level key and a key of another project are refused.
#[tokio::test]
async fn project_admin_edits_only_project_keys() {
    bounded(async {
        let fx = fixture("key_views_project_admin").await;
        let views = views(&fx);
        let project = |name: &str| NewProject {
            team: fx.team,
            name: name.to_owned(),
        };
        let p =
            fx.h.tenancy
                .create_project(&fx.h.root, project("p"))
                .await
                .unwrap();
        let p2 =
            fx.h.tenancy
                .create_project(&fx.h.root, project("p2"))
                .await
                .unwrap();
        let pa_user = fx.h.user("pa@example.test", None).await;
        let pa = project_member(&fx, pa_user, p, Role::ProjectAdmin).await;
        let pm_user = fx.h.user("pm@example.test", None).await;
        project_member(&fx, pm_user, p, Role::ProjectAdmin).await;
        let other_user = fx.h.user("other@example.test", None).await;
        project_member(&fx, other_user, p2, Role::ProjectAdmin).await;
        let in_project = |owner, project| {
            let mut req = request(fx.team, OwnerRef::User(owner));
            req.project = Some(project);
            req
        };
        let own = fx
            .keys
            .create(&pa, in_project(pa_user, p), "pa-1", &body("pa-1"))
            .await
            .unwrap();
        let member_key = fx
            .keys
            .create(&fx.h.root, in_project(pm_user, p), "pm-1", &body("pm-1"))
            .await
            .unwrap();
        let elsewhere = fx
            .keys
            .create(
                &fx.h.root,
                in_project(other_user, p2),
                "other-1",
                &body("other-1"),
            )
            .await
            .unwrap();
        let team_key = fx.issue("team-1").await;
        for (key, name) in [(own.key, "pa-renamed"), (member_key.key, "pm-renamed")] {
            let current = version(&fx, &views, key).await;
            views
                .update(&pa, key, current, renamed(name))
                .await
                .unwrap();
            assert_eq!(name_of(&fx, &views, key).await.as_deref(), Some(name));
        }
        for (key, why) in [
            (team_key.key, "a team-level key is above the project"),
            (elsewhere.key, "a key of another project"),
        ] {
            let current = version(&fx, &views, key).await;
            assert_eq!(
                views.update(&pa, key, current, renamed("taken")).await,
                Err(KeyError::Forbidden),
                "{why}"
            );
            assert_eq!(
                name_of(&fx, &views, key).await.as_deref(),
                Some("ci"),
                "{why}: the refused edit changed nothing"
            );
        }
    })
    .await;
}

/// The ids of the keys `actor` lists in the view of `state`.
async fn listed(views: &TestKeyViews, actor: &Actor, state: KeyStateFilter) -> BTreeSet<String> {
    let filter = KeyListFilter {
        state,
        ..KeyListFilter::default()
    };
    views
        .list(actor, &filter, None, 100)
        .await
        .unwrap()
        .into_iter()
        .map(|row| row.id.to_string())
        .collect()
}

async fn mark_deleted(fx: &Fx, key: ApiKeyId) {
    sqlx::query!(
        "UPDATE api_keys SET deleted_at = now() WHERE id = $1",
        to_uuid(key.ulid())
    )
    .execute(&fx.h.pool)
    .await
    .unwrap();
}

/// The `state=deleted` view lists deleted keys through the same visible scope as the live view:
/// a member sees its own, a team admin its team's, an organization admin its organization's, the
/// platform every one, and no deleted key shows in the live view.
#[tokio::test]
async fn state_deleted_view_is_scope_filtered() {
    bounded(async {
        let fx = fixture("key_views_deleted_scope").await;
        let views = views(&fx);
        let mine = fx.issue("mine-1").await.key;
        let peer = fx.h.user("peer@example.test", None).await;
        fx.h.member(peer, fx.org, Some(fx.team), Role::Member).await;
        let theirs = fx
            .keys
            .create(
                &fx.h.root,
                request(fx.team, OwnerRef::User(peer)),
                "peer-1",
                &body("peer-1"),
            )
            .await
            .unwrap()
            .key;
        let side_team = fx.h.team(fx.org, "side").await;
        let side_user = fx.h.user("side@example.test", None).await;
        fx.h.member(side_user, fx.org, Some(side_team), Role::Member)
            .await;
        let side = fx
            .keys
            .create(
                &fx.h.root,
                request(side_team, OwnerRef::User(side_user)),
                "side-1",
                &body("side-1"),
            )
            .await
            .unwrap()
            .key;
        let other_org = fx.h.org("globex").await;
        let other_team = fx.h.team(other_org, "far").await;
        let far_user = fx.h.user("far@example.test", None).await;
        fx.h.member(far_user, other_org, Some(other_team), Role::Member)
            .await;
        let far = fx
            .keys
            .create(
                &fx.h.root,
                request(other_team, OwnerRef::User(far_user)),
                "far-1",
                &body("far-1"),
            )
            .await
            .unwrap()
            .key;
        let live = fx.issue("live-1").await.key;
        for key in [mine, theirs, side, far] {
            mark_deleted(&fx, key).await;
        }
        let boss = fx.h.user("boss@example.test", None).await;
        let org_admin = fx.h.member(boss, fx.org, None, Role::OrgAdmin).await;
        let set = |keys: &[ApiKeyId]| -> BTreeSet<String> {
            keys.iter().map(ToString::to_string).collect()
        };
        assert_eq!(
            listed(&views, &fx.member, KeyStateFilter::Deleted).await,
            set(&[mine]),
            "member"
        );
        assert_eq!(
            listed(&views, &fx.admin, KeyStateFilter::Deleted).await,
            set(&[mine, theirs]),
            "team admin"
        );
        assert_eq!(
            listed(&views, &org_admin, KeyStateFilter::Deleted).await,
            set(&[mine, theirs, side]),
            "organization admin"
        );
        assert_eq!(
            listed(&views, &fx.h.root, KeyStateFilter::Deleted).await,
            set(&[mine, theirs, side, far]),
            "platform"
        );
        assert_eq!(
            listed(&views, &fx.h.root, KeyStateFilter::Live).await,
            set(&[live]),
            "the live view shows no deleted key"
        );
    })
    .await;
}
