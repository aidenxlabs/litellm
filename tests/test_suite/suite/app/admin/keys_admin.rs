//! The key mint ceiling (design §8.11.3, plan P10 Task 13, Review Focus 2): a key, or an external
//! principal, never issues, rotates into or edits a key that may do more than itself. A key stays
//! in its own team, keeps its scopes, models, object permissions, limit, lifetime, rotation and
//! network controls inside its own, and an edit by a key never widens what it sets.

use std::collections::BTreeSet;
use std::time::Duration;

use jiff::SignedDuration;
use litellm_app::UlidGen;
use litellm_app::admin::key_views::{KeyPatch, KeyViews};
use litellm_app::admin::keys::{KeyRequest, OwnerRef};
use litellm_app::admin::limits::LimitTemplateAdmin;
use litellm_app::admin::tenancy::Tenancy;
use litellm_app::license::LicenseHandle;
use litellm_domain::authz::{AuthMethod, Caller, KeyScope, Role, RoleGrant, RoleScope, Subject};
use litellm_domain::ids::{ApiKeyId, LimitTemplateId, UserId};
use litellm_domain::keys::KeyNamePattern;
use litellm_domain::limits::{Budget, BudgetPeriod, LimitPolicy};
use litellm_domain::managed::{ManagedId, VECTOR_STORE_PREFIX};
use litellm_domain::money::Money;
use litellm_infra_postgres::admin_keys::PgKeyAdminRepo;
use litellm_infra_postgres::admin_limits::PgLimitTemplateRepo;
use litellm_infra_postgres::idempotency::PgIdempotencyRepo;
use litellm_infra_postgres::keys::PgKeyRepo;
use litellm_infra_postgres::tenancy::PgTenancyRepo;
use litellm_ports::clock::Clock;
use litellm_ports::keys::{Issued, KeyError};
use litellm_ports::tenancy::{Actor, LimitSource, LimitTarget, TenancyError};
use rust_decimal::Decimal;
use serde_json::json;
use ulid::Ulid;

use crate::app::identity::network::Rig;
use crate::app::keys::{Fx, TestKeyViews, body, fixture, key_views_over, request};
use crate::app::tenancy::at;
use crate::support::bounded;

fn views(fx: &Fx) -> TestKeyViews {
    key_views_over(
        &fx.h.pools,
        &fx.clock,
        KeyNamePattern::compile("[a-z0-9-]+").unwrap(),
    )
}

/// An actor authenticated by the key `key` of `owner`, holding `grants` (the owner's roles in
/// the key's organization, as authentication gives a user-owned key).
fn key_caller(key: ApiKeyId, owner: UserId, scopes: &[KeyScope], grants: Vec<RoleGrant>) -> Actor {
    Actor {
        subject: Subject {
            caller: Caller::Key {
                key,
                owner_user: Some(owner),
                scopes: scopes.iter().copied().collect(),
                jwt_subject: None,
            },
            grants,
        },
        audit_id: key.to_string(),
    }
}

fn scopes(list: &[KeyScope]) -> BTreeSet<KeyScope> {
    list.iter().copied().collect()
}

fn names(list: &[&str]) -> Vec<String> {
    list.iter().map(|n| (*n).to_owned()).collect()
}

fn monthly(hard: &str) -> LimitPolicy {
    LimitPolicy {
        budget: Some(Budget {
            hard_limit: Some(Money::new(Decimal::from_str_exact(hard).unwrap())),
            soft_limit: None,
            period: BudgetPeriod::Month,
        }),
        ..LimitPolicy::default()
    }
}

async fn version(fx: &Fx, views: &TestKeyViews, key: ApiKeyId) -> u64 {
    views.get(&fx.h.root, key).await.unwrap().version
}

/// A key of the fixture's member, issued by the team admin with `req` applied.
async fn issued(fx: &Fx, idem: &str, req: KeyRequest) -> Issued {
    fx.keys
        .create(&fx.admin, req, idem, &body(idem))
        .await
        .unwrap()
}

#[tokio::test]
async fn key_cannot_mint_key_with_scopes_it_lacks() {
    bounded(async {
        let fx = fixture("keys_admin_scopes").await;
        let writer = issued(
            &fx,
            "sc-writer",
            KeyRequest {
                scopes: scopes(&[KeyScope::AdminWrite]),
                ..request(fx.team, OwnerRef::User(fx.owner))
            },
        )
        .await;
        let caller = key_caller(
            writer.key,
            fx.owner,
            &[KeyScope::AdminWrite],
            at(Role::Member, RoleScope::Team(fx.team)),
        );
        let inference = request(fx.team, OwnerRef::User(fx.owner));
        assert_eq!(
            fx.keys
                .create(&caller, inference.clone(), "sc-1", &body("sc-1"))
                .await
                .map(|i| i.key),
            Err(KeyError::Forbidden),
            "a key with admin:write alone mints no inference key"
        );
        fx.keys
            .create(
                &caller,
                KeyRequest {
                    scopes: scopes(&[KeyScope::AdminWrite]),
                    ..inference.clone()
                },
                "sc-2",
                &body("sc-2"),
            )
            .await
            .expect("a key mints a key with scopes it holds");

        let wider = fx.issue("sc-wider").await;
        assert_eq!(
            fx.keys
                .rotate(&caller, wider.key, "sc-3", &json!({}))
                .await
                .map(|i| i.key),
            Err(KeyError::Forbidden),
            "a rotation hands the caller a secret: the successor is within its scopes too"
        );

        let external = Actor {
            subject: Subject {
                caller: Caller::External {
                    user: Some(fx.owner),
                    method: AuthMethod::VirtualKey,
                    scopes: scopes(&[KeyScope::AdminWrite]),
                },
                grants: at(Role::Member, RoleScope::Team(fx.team)),
            },
            audit_id: "external".to_owned(),
        };
        assert_eq!(
            fx.keys
                .create(&external, inference, "sc-4", &body("sc-4"))
                .await
                .map(|i| i.key),
            Err(KeyError::Forbidden),
            "an external principal's scopes bound the scopes of the key it mints"
        );
    })
    .await;
}

#[tokio::test]
async fn key_cannot_mint_outside_its_team() {
    bounded(async {
        let fx = fixture("keys_admin_team").await;
        let other = fx.h.team(fx.org, "other").await;
        let member_there =
            fx.h.member(fx.owner, fx.org, Some(other), Role::Member)
                .await;
        let own = fx.issue("tm-own").await;
        let both = [KeyScope::Inference, KeyScope::AdminWrite];
        let mut grants = at(Role::Member, RoleScope::Team(fx.team));
        grants.extend(at(Role::Member, RoleScope::Team(other)));
        let writer = issued(
            &fx,
            "tm-writer",
            KeyRequest {
                scopes: scopes(&both),
                ..request(fx.team, OwnerRef::User(fx.owner))
            },
        )
        .await;
        let caller = key_caller(writer.key, fx.owner, &both, grants);

        assert_eq!(
            fx.keys
                .create(
                    &caller,
                    request(other, OwnerRef::User(fx.owner)),
                    "tm-1",
                    &body("tm-1")
                )
                .await
                .map(|i| i.key),
            Err(KeyError::Forbidden),
            "a key's owner holds roles in another team, the key does not act there"
        );
        fx.keys
            .create(
                &caller,
                request(fx.team, OwnerRef::User(fx.owner)),
                "tm-2",
                &body("tm-2"),
            )
            .await
            .expect("a key mints in its own team");

        let there = fx
            .keys
            .create(
                &member_there,
                request(other, OwnerRef::User(fx.owner)),
                "tm-3",
                &body("tm-3"),
            )
            .await
            .unwrap();
        let views = views(&fx);
        let renamed = KeyPatch {
            name: Some("renamed".to_owned()),
            ..KeyPatch::default()
        };
        let current = version(&fx, &views, there.key).await;
        assert_eq!(
            views
                .update(&caller, there.key, current, renamed.clone())
                .await,
            Err(KeyError::Forbidden),
            "a key edits no key of another team"
        );
        let current = version(&fx, &views, own.key).await;
        assert!(
            views
                .update(&caller, own.key, current, renamed)
                .await
                .is_ok()
        );
    })
    .await;
}

#[tokio::test]
async fn minted_limits_and_models_are_within_the_callers() {
    bounded(async {
        let fx = fixture("keys_admin_limits").await;
        let both = [KeyScope::Inference, KeyScope::AdminWrite];
        let base = KeyRequest {
            scopes: scopes(&both),
            ..request(fx.team, OwnerRef::User(fx.owner))
        };
        let writer = issued(
            &fx,
            "lm-writer",
            KeyRequest {
                allowed_models: names(&["model-a", "model-b"]),
                limit_policy: Some(monthly("10")),
                ..base.clone()
            },
        )
        .await;
        let caller = key_caller(
            writer.key,
            fx.owner,
            &both,
            at(Role::Member, RoleScope::Team(fx.team)),
        );
        let within = KeyRequest {
            allowed_models: names(&["model-a"]),
            limit_policy: Some(monthly("5")),
            ..base.clone()
        };
        for (name, req) in [
            (
                "every-model",
                KeyRequest {
                    allowed_models: Vec::new(),
                    ..within.clone()
                },
            ),
            (
                "other-model",
                KeyRequest {
                    allowed_models: names(&["model-a", "model-c"]),
                    ..within.clone()
                },
            ),
            (
                "no-limit",
                KeyRequest {
                    limit_policy: None,
                    ..within.clone()
                },
            ),
            (
                "larger-limit",
                KeyRequest {
                    limit_policy: Some(monthly("20")),
                    ..within.clone()
                },
            ),
        ] {
            assert_eq!(
                fx.keys
                    .create(&caller, req, name, &body(name))
                    .await
                    .map(|i| i.key),
                Err(KeyError::Forbidden),
                "{name}"
            );
        }
        let minted = fx
            .keys
            .create(&caller, within, "lm-ok", &body("lm-ok"))
            .await
            .expect("models and limit inside the caller's");

        let views = views(&fx);
        let models = |list: &[&str]| KeyPatch {
            allowed_models: Some(names(list)),
            ..KeyPatch::default()
        };
        for key in [minted.key, writer.key] {
            let current = version(&fx, &views, key).await;
            assert_eq!(
                views.update(&caller, key, current, models(&[])).await,
                Err(KeyError::Forbidden),
                "an empty model list is every model: a restricted key never sets it"
            );
            assert_eq!(
                views
                    .update(&caller, key, current, models(&["model-c"]))
                    .await,
                Err(KeyError::Forbidden)
            );
            assert!(
                views
                    .update(&caller, key, current, models(&["model-b"]))
                    .await
                    .is_ok()
            );
        }
    })
    .await;
}

#[tokio::test]
async fn minted_cidrs_routes_passthrough_routes_expiry_and_rotation_never_exceed_the_callers() {
    bounded(async {
        let rig = Rig::new("keys_admin_network").await;
        rig.grant(&[
            "scoped_ip_allowlist",
            "key_route_acl",
            "passthrough_route_acl",
        ])
        .await;
        let fx = &rig.fx;
        let now = fx.clock.now();
        let month = now
            .checked_add(SignedDuration::from_hours(24 * 30))
            .unwrap();
        let week = Duration::from_secs(7 * 86_400);
        let both = [KeyScope::Inference, KeyScope::AdminWrite];
        let base = KeyRequest {
            scopes: scopes(&both),
            ..request(fx.team, OwnerRef::User(fx.owner))
        };
        let writer = rig
            .keys()
            .create(
                &fx.admin,
                KeyRequest {
                    allowed_cidrs: Some(vec!["10.1.0.0/16".parse().unwrap()]),
                    allowed_routes: Some(names(&["/v1/chat/*"])),
                    expires_at: Some(month),
                    rotation_interval: Some(week),
                    ..base.clone()
                },
                "nw-writer",
                &body("nw-writer"),
            )
            .await
            .unwrap();
        let caller = key_caller(
            writer.key,
            fx.owner,
            &both,
            at(Role::Member, RoleScope::Team(fx.team)),
        );
        let within = KeyRequest {
            expires_at: Some(now.checked_add(SignedDuration::from_hours(24)).unwrap()),
            rotation_interval: Some(Duration::from_secs(86_400)),
            ..base
        };
        for (name, req, refused) in [
            (
                "never-expires",
                KeyRequest {
                    expires_at: None,
                    ..within.clone()
                },
                KeyError::Forbidden,
            ),
            (
                "expires-later",
                KeyRequest {
                    expires_at: Some(month.checked_add(SignedDuration::from_hours(1)).unwrap()),
                    ..within.clone()
                },
                KeyError::Forbidden,
            ),
            (
                "never-rotates",
                KeyRequest {
                    rotation_interval: None,
                    ..within.clone()
                },
                KeyError::Forbidden,
            ),
            (
                "rotates-later",
                KeyRequest {
                    rotation_interval: Some(Duration::from_secs(30 * 86_400)),
                    ..within.clone()
                },
                KeyError::Forbidden,
            ),
            (
                "wider-cidr",
                KeyRequest {
                    allowed_cidrs: Some(vec!["10.0.0.0/8".parse().unwrap()]),
                    ..within.clone()
                },
                KeyError::NetworkExceedsCaller,
            ),
        ] {
            assert_eq!(
                rig.keys()
                    .create(&caller, req, name, &body(name))
                    .await
                    .map(|i| i.key),
                Err(refused),
                "{name}"
            );
        }
        let minted = rig
            .keys()
            .create(&caller, within.clone(), "nw-ok", &body("nw-ok"))
            .await
            .expect("expiry, rotation and network controls inside the caller's");

        // A licensed session gives the calling key a passthrough route ACL.
        let views: TestKeyViews = KeyViews::new(
            PgKeyAdminRepo::new(&fx.h.pools),
            PgIdempotencyRepo::new(&fx.h.pools),
            PgKeyRepo::new(&fx.h.pools),
            PgTenancyRepo::new(&fx.h.pools),
            fx.clock.clone(),
            UlidGen,
            rig.gate().clone(),
        );
        let passthrough = |list: Option<&[&str]>| KeyPatch {
            allowed_passthrough_routes: Some(list.map(names)),
            ..KeyPatch::default()
        };
        let current = version(fx, &views, writer.key).await;
        views
            .update(
                &fx.admin,
                writer.key,
                current,
                passthrough(Some(&["/openai/v1/models", "/openai/v1/files"])),
            )
            .await
            .unwrap();
        assert_eq!(
            rig.keys()
                .create(&caller, within, "nw-acl", &body("nw-acl"))
                .await
                .map(|i| i.key),
            Err(KeyError::Forbidden),
            "a new key carries no passthrough ACL, so a key restricted by one mints none"
        );
        let current = version(fx, &views, minted.key).await;
        for refused in [None, Some(&["/openai/v1/batches"][..])] {
            assert_eq!(
                views
                    .update(&caller, minted.key, current, passthrough(refused))
                    .await,
                Err(KeyError::Forbidden),
                "{refused:?}"
            );
        }
        assert!(
            views
                .update(
                    &caller,
                    minted.key,
                    current,
                    passthrough(Some(&["/openai/v1/models"]))
                )
                .await
                .is_ok()
        );
        rig.stop().await;
    })
    .await;
}

#[tokio::test]
async fn object_permission_fields_are_intersected_and_bump_revision() {
    bounded(async {
        let fx = fixture("keys_admin_objects").await;
        let both = [KeyScope::Inference, KeyScope::AdminWrite];
        let base = KeyRequest {
            scopes: scopes(&both),
            ..request(fx.team, OwnerRef::User(fx.owner))
        };
        let writer = issued(
            &fx,
            "ob-writer",
            KeyRequest {
                allowed_search_tools: names(&["web-a", "web-b"]),
                ..base.clone()
            },
        )
        .await;
        let caller = key_caller(
            writer.key,
            fx.owner,
            &both,
            at(Role::Member, RoleScope::Team(fx.team)),
        );
        let tools = |list: &[&str]| KeyRequest {
            allowed_search_tools: names(list),
            ..base.clone()
        };
        for (name, list) in [("ob-all", &[][..]), ("ob-other", &["web-a", "web-c"][..])] {
            assert_eq!(
                fx.keys
                    .create(&caller, tools(list), name, &body(name))
                    .await
                    .map(|i| i.key),
                Err(KeyError::Forbidden),
                "{name}"
            );
        }
        let minted = fx
            .keys
            .create(&caller, tools(&["web-a"]), "ob-ok", &body("ob-ok"))
            .await
            .unwrap();

        let views = views(&fx);
        let store = || ManagedId::generate(VECTOR_STORE_PREFIX, Ulid::new()).unwrap();
        let (kept, foreign) = (store(), store());
        let current = version(&fx, &views, writer.key).await;
        views
            .update(
                &fx.admin,
                writer.key,
                current,
                KeyPatch {
                    allowed_vector_stores: Some(Some(vec![kept.clone()])),
                    ..KeyPatch::default()
                },
            )
            .await
            .unwrap();
        let stores = |list: Option<Vec<ManagedId>>| KeyPatch {
            allowed_vector_stores: Some(list),
            ..KeyPatch::default()
        };
        let current = version(&fx, &views, minted.key).await;
        for refused in [None, Some(vec![kept.clone(), foreign])] {
            assert_eq!(
                views
                    .update(&caller, minted.key, current, stores(refused.clone()))
                    .await,
                Err(KeyError::Forbidden),
                "{refused:?}"
            );
        }
        let before = fx.h.revision(fx.org).await;
        views
            .update(&caller, minted.key, current, stores(Some(vec![kept])))
            .await
            .expect("a vector store list inside the caller's");
        assert!(
            fx.h.revision(fx.org).await > before,
            "an accepted edit bumps the organization revision"
        );
    })
    .await;
}

#[tokio::test]
async fn key_cannot_raise_its_own_scopes_by_update() {
    bounded(async {
        let fx = fixture("keys_admin_self").await;
        let both = [KeyScope::Inference, KeyScope::AdminWrite];
        let writer = issued(
            &fx,
            "self-writer",
            KeyRequest {
                scopes: scopes(&both),
                allowed_models: names(&["model-a"]),
                allowed_search_tools: names(&["web-a"]),
                ..request(fx.team, OwnerRef::User(fx.owner))
            },
        )
        .await;
        let caller = key_caller(
            writer.key,
            fx.owner,
            &both,
            at(Role::Member, RoleScope::Team(fx.team)),
        );
        let views = views(&fx);
        let current = version(&fx, &views, writer.key).await;
        for patch in [
            KeyPatch {
                allowed_models: Some(Vec::new()),
                ..KeyPatch::default()
            },
            KeyPatch {
                allowed_models: Some(names(&["model-a", "model-b"])),
                ..KeyPatch::default()
            },
            KeyPatch {
                allowed_search_tools: Some(Vec::new()),
                ..KeyPatch::default()
            },
        ] {
            assert_eq!(
                views
                    .update(&caller, writer.key, current, patch.clone())
                    .await,
                Err(KeyError::Forbidden),
                "{patch:?}"
            );
        }
        let row = views.get(&fx.h.root, writer.key).await.unwrap();
        assert_eq!(row.version, current, "nothing was written");
        assert_eq!(row.allowed_models, ["model-a"]);
        assert_eq!(
            row.scopes.into_iter().collect::<BTreeSet<_>>(),
            BTreeSet::from(["admin:write".to_owned(), "inference".to_owned()]),
            "an edit has no scopes to raise; the key keeps the ones it was issued with"
        );
        // The rotation of itself is a copy of itself and stays within its own ceiling.
        fx.keys
            .rotate(&caller, writer.key, "self-rotate", &json!({}))
            .await
            .expect("a key rotates itself");
    })
    .await;
}

/// The limit writes of a key caller (ruling 257): an organization administrator's session (a role
/// with `limits:write` at a key; a team admin has none), that administrator's key with
/// `admin:write` and a monthly limit of 10, and a key that key minted with a limit of 5.
struct LimitWriters {
    session: Actor,
    caller: Actor,
    writer: ApiKeyId,
    minted: ApiKeyId,
}

async fn limit_writers(fx: &Fx, case: &str) -> LimitWriters {
    let lead = fx.h.user(&format!("{case}@example.test"), None).await;
    let session = fx.h.member(lead, fx.org, None, Role::OrgAdmin).await;
    let both = [KeyScope::Inference, KeyScope::AdminWrite];
    let base = KeyRequest {
        scopes: scopes(&both),
        ..request(fx.team, OwnerRef::User(lead))
    };
    let writer = fx
        .keys
        .create(
            &session,
            KeyRequest {
                limit_policy: Some(monthly("10")),
                ..base.clone()
            },
            &format!("{case}-writer"),
            &body(case),
        )
        .await
        .unwrap();
    let caller = key_caller(
        writer.key,
        lead,
        &both,
        at(Role::OrgAdmin, RoleScope::Org(fx.org)),
    );
    let minted = fx
        .keys
        .create(
            &caller,
            KeyRequest {
                limit_policy: Some(monthly("5")),
                ..base
            },
            &format!("{case}-minted"),
            &body(case),
        )
        .await
        .expect("a key mints a key within its limit");
    LimitWriters {
        session,
        caller,
        writer: writer.key,
        minted: minted.key,
    }
}

async fn template_version(fx: &Fx, id: LimitTemplateId) -> u64 {
    templates(fx)
        .get_template(&fx.h.root, id)
        .await
        .unwrap()
        .version
}

fn templates(fx: &Fx) -> LimitTemplateAdmin<PgTenancyRepo, UlidGen, PgLimitTemplateRepo> {
    LimitTemplateAdmin::new(
        Tenancy::new(
            PgTenancyRepo::new(&fx.h.pools),
            UlidGen,
            LicenseHandle::new().0,
        ),
        PgLimitTemplateRepo::new(&fx.h.pools),
    )
}

#[tokio::test]
async fn key_cannot_raise_or_clear_its_own_or_a_minted_keys_limit_by_set_limit_policy() {
    bounded(async {
        let fx = fixture("keys_admin_limit_policy").await;
        let w = limit_writers(&fx, "lp").await;
        for (key, whose) in [(w.minted, "minted"), (w.writer, "own")] {
            for (policy, what) in [(Some(monthly("20")), "raised"), (None, "cleared")] {
                assert_eq!(
                    fx.h.tenancy
                        .set_limit_policy(&w.caller, LimitTarget::Key(key), policy, 1)
                        .await,
                    Err(TenancyError::Forbidden),
                    "{whose} limit {what} past the calling key's"
                );
            }
        }
        let minted_v =
            fx.h.tenancy
                .set_limit_policy(&w.caller, LimitTarget::Key(w.minted), Some(monthly("4")), 1)
                .await
                .expect("a key tightens a key's limit");
        fx.h.tenancy
            .set_limit_policy(&w.caller, LimitTarget::Key(w.writer), Some(monthly("8")), 1)
            .await
            .expect("a key tightens its own limit");
        assert_eq!(
            fx.h.tenancy
                .set_limit_policy(
                    &w.caller,
                    LimitTarget::Key(w.minted),
                    Some(monthly("9")),
                    minted_v
                )
                .await,
            Err(TenancyError::Forbidden),
            "the ceiling is the calling key's limit as it stands now"
        );
    })
    .await;
}

#[tokio::test]
async fn key_cannot_widen_a_key_limit_by_template_inline_policy_or_clearing_the_source() {
    bounded(async {
        let fx = fixture("keys_admin_limit_source").await;
        let w = limit_writers(&fx, "ls").await;
        let templates = templates(&fx);
        let wide = templates
            .create_template(&fx.h.root, None, "wide".into(), monthly("50"), None)
            .await
            .unwrap();
        let narrow = templates
            .create_template(&fx.h.root, None, "narrow".into(), monthly("3"), None)
            .await
            .unwrap();
        for (key, whose) in [(w.minted, "minted"), (w.writer, "own")] {
            for (source, what) in [
                (Some(LimitSource::Template(wide)), "a wider template"),
                (
                    Some(LimitSource::Inline(monthly("20"))),
                    "a wider inline policy",
                ),
                (None, "no limit"),
            ] {
                assert_eq!(
                    templates
                        .assign_limit_source(&w.caller, LimitTarget::Key(key), source, 1)
                        .await,
                    Err(TenancyError::Forbidden),
                    "{whose} key given {what}"
                );
            }
        }
        let minted_v = templates
            .assign_limit_source(
                &w.caller,
                LimitTarget::Key(w.minted),
                Some(LimitSource::Template(narrow)),
                1,
            )
            .await
            .expect("a key points a key at a template inside its limit");
        assert_eq!(
            templates
                .assign_limit_source(&w.caller, LimitTarget::Key(w.minted), None, minted_v)
                .await,
            Err(TenancyError::Forbidden),
            "taking the template away leaves the key unlimited"
        );
        templates
            .assign_limit_source(
                &w.caller,
                LimitTarget::Key(w.writer),
                Some(LimitSource::Inline(monthly("6"))),
                1,
            )
            .await
            .expect("a key tightens its own limit inline");
    })
    .await;
}

/// Ruling 257, the template path: a key with `limits:write` at its organization edits the
/// organization's templates, but a new policy of a template a live key lineage refers to (its own
/// lineage or a key it pointed there) lies within its own limit. A template no key refers to, a
/// rename and an organization administrator's session are not held to it.
#[tokio::test]
async fn key_cannot_widen_a_template_a_key_refers_to_past_its_own_limit() {
    bounded(async {
        let fx = fixture("keys_admin_template_widen").await;
        let w = limit_writers(&fx, "tw").await;
        let templates = templates(&fx);
        let own = templates
            .create_template(&fx.h.root, Some(fx.org), "own".into(), monthly("8"), None)
            .await
            .unwrap();
        let minted = templates
            .create_template(&fx.h.root, Some(fx.org), "minted".into(), monthly("3"), None)
            .await
            .unwrap();
        let spare = templates
            .create_template(&fx.h.root, Some(fx.org), "spare".into(), monthly("3"), None)
            .await
            .unwrap();
        templates
            .assign_limit_source(
                &w.session,
                LimitTarget::Key(w.writer),
                Some(LimitSource::Template(own)),
                1,
            )
            .await
            .expect("a session points the writing key at the organization's template");
        templates
            .assign_limit_source(
                &w.caller,
                LimitTarget::Key(w.minted),
                Some(LimitSource::Template(minted)),
                1,
            )
            .await
            .expect("a key points a key at a template inside its limit");
        let renames = [
            (own, "own-renamed", "its own lineage's"),
            (minted, "minted-renamed", "a minted key's"),
        ];
        for (template, rename, whose) in renames {
            let v = template_version(&fx, template).await;
            assert_eq!(
                templates
                    .update_template(&w.caller, template, v, None, Some(monthly("9")))
                    .await,
                Err(TenancyError::Forbidden),
                "{whose} template widened past the calling key's limit"
            );
            let v = templates
                .update_template(&w.caller, template, v, Some(rename.to_owned()), None)
                .await
                .expect("a rename leaves every limit as it is");
            templates
                .update_template(&w.caller, template, v, None, Some(monthly("2")))
                .await
                .expect("a key tightens a template a key refers to");
        }
        assert_eq!(
            templates
                .update_template(&w.caller, minted, template_version(&fx, minted).await, None, Some(monthly("3")))
                .await,
            Err(TenancyError::Forbidden),
            "the ceiling is the calling key's limit as it stands now, 2 after its own template tightened"
        );
        templates
            .update_template(&w.caller, spare, template_version(&fx, spare).await, None, Some(monthly("50")))
            .await
            .expect("a template no key refers to is not held to the calling key's limit");
        templates
            .update_template(&w.session, own, template_version(&fx, own).await, None, Some(monthly("50")))
            .await
            .expect("an organization administrator's session widens any template of its organization");
    })
    .await;
}

#[tokio::test]
async fn an_org_admin_session_still_raises_and_clears_key_limits() {
    bounded(async {
        let fx = fixture("keys_admin_limit_session").await;
        let w = limit_writers(&fx, "ss").await;
        let templates = templates(&fx);
        let wide = templates
            .create_template(&fx.h.root, None, "wide".into(), monthly("50"), None)
            .await
            .unwrap();
        let v =
            fx.h.tenancy
                .set_limit_policy(
                    &w.session,
                    LimitTarget::Key(w.minted),
                    Some(monthly("20")),
                    1,
                )
                .await
                .expect("a session raises a key's limit past the minting key's");
        let v =
            fx.h.tenancy
                .set_limit_policy(&w.session, LimitTarget::Key(w.minted), None, v)
                .await
                .expect("a session clears a key's limit");
        let v = templates
            .assign_limit_source(
                &w.session,
                LimitTarget::Key(w.minted),
                Some(LimitSource::Template(wide)),
                v,
            )
            .await
            .expect("a session points a key at any template it may use");
        templates
            .assign_limit_source(&w.session, LimitTarget::Key(w.minted), None, v)
            .await
            .expect("a session takes the template away");
        templates
            .assign_limit_source(&w.session, LimitTarget::Key(w.writer), None, 1)
            .await
            .expect("a session clears the writing key's own limit");
    })
    .await;
}
