//! What `GET /admin/v1/me` reports (design §8.25.1) for every kind of caller and grant: the
//! targets a key's or an external principal's owner reaches, a project grant, a grant whose target
//! is gone, entitlements the caller may not read and stored page lists that cannot be read.

use std::collections::BTreeSet;
use std::sync::Arc;

use litellm_app::UlidGen;
use litellm_app::admin::me::{ConsoleNavigation, MeFlows, MeService};
use litellm_app::admin::tenancy::audit_entry;
use litellm_app::license::{GateCounters, LicenseApi, LicenseHandle, LicenseService};
use litellm_domain::authz::{AuthMethod, Caller, KeyScope, Role, RoleGrant, RoleScope, Subject};
use litellm_domain::ids::{ApiKeyId, EventId, TeamId};
use litellm_domain::license::feature::FeatureId;
use litellm_infra_license::{Ed25519Verifier, TrustedKeys};
use litellm_infra_postgres::license::PgLicenseRepo;
use litellm_infra_postgres::settings::PgSettingsRepo;
use litellm_infra_postgres::tenancy::PgTenancyRepo;
use litellm_ports::settings::SettingsRepo;
use litellm_ports::tenancy::{Actor, NewProject};
use serde_json::json;
use ulid::Ulid;

use crate::app::keys::{Fx, fixture};
use crate::app::license::FixedSource;
use crate::app::tenancy::{at, session};
use crate::support::bounded;

type Me = MeService<
    PgTenancyRepo,
    LicenseApi<PgLicenseRepo, Ed25519Verifier, UlidGen, FixedSource>,
    PgSettingsRepo,
>;

/// The profile service over the fixture's tables, with no license imported.
fn me_service(fx: &Fx) -> Me {
    let licenses = LicenseService::new(
        PgLicenseRepo::new(&fx.h.pools, Arc::new(UlidGen)),
        Ed25519Verifier::new(TrustedKeys::new(Vec::new(), Vec::new()).unwrap()),
        LicenseHandle::new().0,
        Arc::new(GateCounters::default()),
        UlidGen,
    );
    MeService::new(
        PgTenancyRepo::new(&fx.h.pools),
        Arc::new(LicenseApi::new(Arc::new(licenses), FixedSource(Vec::new()))),
        PgSettingsRepo::new(&fx.h.pools),
    )
}

fn actor(caller: Caller, grants: Vec<RoleGrant>) -> Actor {
    Actor {
        subject: Subject { caller, grants },
        audit_id: "test".to_owned(),
    }
}

/// A key and an external principal act for their owner: the owner's team and organization are
/// reported. The master key has no user and no targets beyond the platform's.
#[tokio::test]
async fn a_key_and_an_external_principal_report_their_owners_targets_and_the_master_key_none() {
    bounded(async {
        let fx = fixture("me_callers").await;
        let me = me_service(&fx);
        let grants = at(Role::Member, RoleScope::Team(fx.team));
        let reads = BTreeSet::from([KeyScope::AdminRead]);
        let callers = [
            (
                "key",
                actor(
                    Caller::Key {
                        key: ApiKeyId::new(Ulid::new()),
                        owner_user: Some(fx.owner),
                        scopes: reads.clone(),
                        jwt_subject: None,
                    },
                    grants.clone(),
                ),
            ),
            (
                "external",
                actor(
                    Caller::External {
                        user: Some(fx.owner),
                        method: AuthMethod::VirtualKey,
                        scopes: reads,
                    },
                    grants.clone(),
                ),
            ),
        ];
        for (who, caller) in callers {
            let profile = me.profile(&caller).await;
            assert_eq!(profile.orgs, [fx.org], "{who}");
            assert_eq!(profile.teams, [fx.team], "{who}");
            assert_eq!(profile.roles, grants, "{who}");
            assert_eq!(profile.features.len(), FeatureId::COUNT, "{who}");
        }
        let master = me
            .profile(&actor(
                Caller::MasterKey,
                at(Role::PlatformAdmin, RoleScope::Platform),
            ))
            .await;
        assert!(master.orgs.is_empty() && master.teams.is_empty());
        assert_eq!(master.features.len(), FeatureId::COUNT);
        assert_eq!(master.navigation, Some(ConsoleNavigation::default()));
    })
    .await;
}

#[tokio::test]
async fn a_project_grant_reports_its_team_and_a_grant_whose_team_is_gone_adds_no_target() {
    bounded(async {
        let fx = fixture("me_grant_targets").await;
        let me = me_service(&fx);
        let project =
            fx.h.tenancy
                .create_project(
                    &fx.h.root,
                    NewProject {
                        team: fx.team,
                        name: "p".to_owned(),
                    },
                )
                .await
                .unwrap();
        let project_admin = session(
            fx.owner,
            at(Role::ProjectAdmin, RoleScope::Project(project)),
        );
        let profile = me.profile(&project_admin).await;
        assert_eq!(profile.orgs, [fx.org]);
        assert_eq!(profile.teams, [fx.team]);

        let gone = TeamId::new(Ulid::new());
        let stale = session(fx.owner, at(Role::Member, RoleScope::Team(gone)));
        let profile = me.profile(&stale).await;
        assert!(
            profile.orgs.is_empty(),
            "the missing team names no organization"
        );
        assert_eq!(profile.teams, [gone], "the grant itself is still reported");
    })
    .await;
}

/// A key without an admin scope may not read the entitlements: no feature is reported.
#[tokio::test]
async fn a_caller_that_may_not_read_entitlements_is_reported_no_feature() {
    bounded(async {
        let fx = fixture("me_no_entitlements").await;
        let me = me_service(&fx);
        let inference_only = actor(
            Caller::Key {
                key: ApiKeyId::new(Ulid::new()),
                owner_user: Some(fx.owner),
                scopes: BTreeSet::from([KeyScope::Inference]),
                jwt_subject: None,
            },
            at(Role::Member, RoleScope::Team(fx.team)),
        );
        let profile = me.profile(&inference_only).await;
        assert!(profile.features.is_empty());
        assert_eq!(profile.teams, [fx.team]);
    })
    .await;
}

/// Stored page lists that do not read as UI settings bind the caller to no page (fail closed).
#[tokio::test]
async fn unreadable_stored_ui_settings_open_no_console_page() {
    bounded(async {
        let fx = fixture("me_ui_settings_unreadable").await;
        let me = me_service(&fx);
        assert_eq!(
            me.profile(&fx.member).await.navigation,
            Some(ConsoleNavigation::default()),
            "nothing stored sets no limit"
        );
        PgSettingsRepo::new(&fx.h.pools)
            .put(
                &audit_entry(&fx.h.root, EventId::new(Ulid::new())),
                "ui-settings",
                None,
                None,
                &json!({"nav_visibility": "not a list"}),
                None,
                false,
            )
            .await
            .unwrap();
        assert_eq!(me.profile(&fx.member).await.navigation, None);
    })
    .await;
}
