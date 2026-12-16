//! The organization override of `claude-code-marketplace` and the refusals of the override routes,
//! over real PostgreSQL: the override is organization-level only, may switch the requirement on and
//! never off while the platform has it on, and a namespace without overrides has none.

use litellm_app::admin::failure::{AdminFailure, FieldError};
use litellm_app::admin::settings::Namespace;
use litellm_domain::authz::{Role, RoleScope};
use litellm_domain::ids::UserId;
use serde_json::json;
use ulid::Ulid;

use super::rig::{actor, rig};

const MARKETPLACE: Namespace = Namespace::ClaudeCodeMarketplace;

#[tokio::test]
async fn marketplace_override_is_org_level_and_may_only_tighten_the_platform_value() {
    let rig = rig("settings_marketplace_override").await;
    let off = json!({"auth_required": false});
    let on = json!({"auth_required": true});

    let team_level = rig
        .settings
        .put_override(
            &rig.root,
            MARKETPLACE,
            rig.org_a,
            Some(rig.team_a),
            &on,
            None,
        )
        .await
        .unwrap_err();
    assert!(
        matches!(team_level, AdminFailure::InvalidRequest { ref reason } if reason.contains("no team override")),
        "{team_level:?}"
    );

    // With no platform row the platform value is the default (off), so an off override stands.
    let first = rig
        .settings
        .put_override(&rig.root, MARKETPLACE, rig.org_a, None, &off, None)
        .await
        .unwrap();
    assert_eq!(first.value, off);

    rig.settings
        .put(&rig.root, MARKETPLACE, &on, None)
        .await
        .unwrap();
    let loosening = rig
        .settings
        .put_override(
            &rig.root,
            MARKETPLACE,
            rig.org_a,
            None,
            &off,
            Some(first.version),
        )
        .await
        .unwrap_err();
    assert_eq!(
        loosening,
        AdminFailure::Validation {
            fields: vec![FieldError {
                path: "auth_required".to_owned(),
                reason: "an override may only tighten the platform setting".to_owned(),
            }],
        }
    );

    let tightened = rig
        .settings
        .put_override(
            &rig.root,
            MARKETPLACE,
            rig.org_a,
            None,
            &on,
            Some(first.version),
        )
        .await
        .unwrap();
    assert!(tightened.version > first.version);
    let read = rig
        .settings
        .get_override(&rig.root, MARKETPLACE, rig.org_a, None)
        .await
        .unwrap();
    assert_eq!(read, tightened);
}

#[tokio::test]
async fn override_routes_refuse_a_namespace_without_overrides_and_another_orgs_admin() {
    let rig = rig("settings_override_refusals").await;
    assert_eq!(
        rig.settings
            .get_override(&rig.root, Namespace::Hub, rig.org_a, None)
            .await,
        Err(AdminFailure::NotFound)
    );
    assert_eq!(
        rig.settings
            .put_override(
                &rig.root,
                Namespace::UiSettings,
                rig.org_a,
                None,
                &json!({}),
                None
            )
            .await,
        Err(AdminFailure::NotFound)
    );

    let other_admin = actor(
        UserId::new(Ulid::new()),
        Role::OrgAdmin,
        RoleScope::Org(rig.org_b),
    );
    assert_eq!(
        rig.settings
            .get_override(&other_admin, MARKETPLACE, rig.org_a, None)
            .await,
        Err(AdminFailure::Forbidden)
    );
    assert_eq!(
        rig.settings
            .get_override(&rig.root, MARKETPLACE, rig.org_a, Some(rig.team_b))
            .await,
        Err(AdminFailure::NotFound),
        "a team of another organization is not inside this one"
    );
}
