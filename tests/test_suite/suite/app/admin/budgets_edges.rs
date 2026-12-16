//! Budget balances and adjustments by scope (design §8.11.3, §8.11.8) over real PostgreSQL: each
//! owner kind a scope names, the reach of a session's own balances by the grant that reads spend,
//! and who an adjustment is recorded under.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use litellm_app::admin::budgets::{AdjustRequest, BudgetAdmin};
use litellm_app::admin::failure::AdminFailure;
use litellm_app::{SystemClock, UlidGen};
use litellm_domain::authz::{AuthMethod, Caller, KeyScope, Role, RoleGrant, RoleScope, Subject};
use litellm_domain::ids::{ApiKeyId, EndUserId, ProjectId};
use litellm_domain::limits::BudgetPeriod;
use litellm_domain::money::Money;
use litellm_infra_postgres::billing::{BillingConfig, PgBillingRepo};
use litellm_infra_postgres::budgets::PgBudgetReadRepo;
use litellm_infra_postgres::tenancy::PgTenancyRepo;
use litellm_ports::tenancy::Actor;
use rust_decimal::Decimal;
use serde_json::json;
use ulid::Ulid;

use super::budget_scope::account;
use crate::app::keys::{Fx, fixture};
use crate::app::tenancy::{at, session};
use crate::support::bounded;

type Admin = BudgetAdmin<PgBillingRepo, PgBudgetReadRepo, PgTenancyRepo, SystemClock>;

fn admin(fx: &Fx) -> Admin {
    BudgetAdmin::new(
        PgBillingRepo::new(
            &fx.h.pools,
            BillingConfig {
                lease_ttl: Duration::from_secs(600),
                accrual_lookback_days: 7,
            },
            Arc::new(UlidGen),
        ),
        PgBudgetReadRepo::new(&fx.h.pools),
        PgTenancyRepo::new(&fx.h.pools),
        SystemClock,
    )
}

fn actor(caller: Caller, grants: Vec<RoleGrant>) -> Actor {
    Actor {
        subject: Subject { caller, grants },
        audit_id: "test".to_owned(),
    }
}

fn credit(scope_type: &str, scope_id: &str) -> AdjustRequest {
    AdjustRequest {
        scope_type: scope_type.to_owned(),
        scope_id: scope_id.to_owned(),
        period: BudgetPeriod::Month,
        amount: Money::new(Decimal::ONE),
        reason: "goodwill credit".to_owned(),
    }
}

#[tokio::test]
async fn a_sessions_own_balances_follow_each_kind_of_grant_that_reads_spend() {
    bounded(async {
        let fx = fixture("budgets_self_reach").await;
        let budgets = admin(&fx);
        let k = fx.issue("reach-1").await;
        account(&fx.h.pool, "key", &k.key.to_string()).await;
        let elsewhere = fx.h.org("elsewhere").await;
        let reaches = [
            ("platform", at(Role::PlatformAdmin, RoleScope::Platform)),
            ("organization", at(Role::OrgAdmin, RoleScope::Org(fx.org))),
            ("team", at(Role::TeamAdmin, RoleScope::Team(fx.team))),
            (
                "an organization elsewhere and the own objects of a team",
                vec![
                    RoleGrant {
                        role: Role::OrgAdmin,
                        scope: RoleScope::Org(elsewhere),
                    },
                    RoleGrant {
                        role: Role::Member,
                        scope: RoleScope::Team(fx.team),
                    },
                ],
            ),
        ];
        for (reach, grants) in reaches {
            let rows = budgets
                .my_balances(&session(fx.owner, grants), None)
                .await
                .unwrap();
            assert_eq!(
                rows.iter()
                    .map(|r| (r.scope_kind.as_str(), r.scope_id.clone()))
                    .collect::<Vec<_>>(),
                [("key", k.key.to_string())],
                "{reach}"
            );
        }
    })
    .await;
}

#[tokio::test]
async fn balances_by_scope_resolve_each_owner_kind_and_hide_missing_owners_from_tenants() {
    bounded(async {
        let fx = fixture("budgets_scopes").await;
        let budgets = admin(&fx);
        let root = &fx.h.root;
        let org = fx.org.to_string();
        account(&fx.h.pool, "org", &org).await;
        let org_admin = session(fx.owner, at(Role::OrgAdmin, RoleScope::Org(fx.org)));
        let rows = budgets
            .balances(&org_admin, "org", &org, None)
            .await
            .unwrap();
        assert_eq!(
            rows.iter()
                .map(|r| (r.scope_kind.as_str(), r.scope_id.as_str()))
                .collect::<Vec<_>>(),
            [("org", org.as_str())]
        );
        let project = ProjectId::new(Ulid::new()).to_string();
        assert_eq!(
            budgets.balances(root, "project", &project, None).await,
            Err(AdminFailure::NotFound),
            "a platform-wide caller learns the owner is missing"
        );
        let end_user = EndUserId::new(Ulid::new()).to_string();
        assert_eq!(
            budgets
                .balances(&org_admin, "end_user", &end_user, None)
                .await,
            Err(AdminFailure::Forbidden),
            "anyone else is refused as if it existed"
        );
        assert_eq!(
            budgets.balances(root, "team", "not-an-id", None).await,
            Err(AdminFailure::NotFound)
        );
        assert_eq!(
            budgets.balances(root, "tag", "prod", None).await,
            Ok(Vec::new()),
            "a scope without an owning row is read at platform level"
        );
        assert_eq!(
            budgets.balances(&org_admin, "tag", "prod", None).await,
            Err(AdminFailure::Forbidden)
        );
    })
    .await;
}

/// The credit is recorded under the acting user: a session's, a key's owner's or an external
/// principal's. The master key has none and is refused; an account that does not exist yet is
/// not found and nothing is credited.
#[tokio::test]
async fn an_adjustment_is_recorded_under_the_acting_user_and_needs_an_existing_account() {
    bounded(async {
        let fx = fixture("budgets_adjust_callers").await;
        let budgets = admin(&fx);
        let org = fx.org.to_string();
        let platform = at(Role::PlatformAdmin, RoleScope::Platform);
        let writes = BTreeSet::from([KeyScope::AdminWrite]);
        let callers = [
            (
                "session",
                actor(Caller::Session { user: fx.owner }, platform.clone()),
            ),
            (
                "key",
                actor(
                    Caller::Key {
                        key: ApiKeyId::new(Ulid::new()),
                        owner_user: Some(fx.owner),
                        scopes: writes.clone(),
                        jwt_subject: None,
                    },
                    platform.clone(),
                ),
            ),
            (
                "external",
                actor(
                    Caller::External {
                        user: Some(fx.owner),
                        method: AuthMethod::VirtualKey,
                        scopes: writes,
                    },
                    platform.clone(),
                ),
            ),
        ];
        for (who, caller) in callers {
            assert_eq!(
                budgets
                    .adjust(&caller, credit("org", &org), who, &json!({"caller": who}))
                    .await,
                Err(AdminFailure::NotFound),
                "{who}: the organization has no account this month"
            );
        }
        let master = actor(Caller::MasterKey, platform);
        assert_eq!(
            budgets
                .adjust(&master, credit("tag", "prod"), "master", &json!({}))
                .await,
            Err(AdminFailure::Forbidden),
            "the master key is no user a credit can be recorded under"
        );
    })
    .await;
}
