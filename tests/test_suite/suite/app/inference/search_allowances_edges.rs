//! The search allowance flows as the HTTP edge calls them (design §8.23.9): through the
//! `SearchAllowanceFlows` trait on real PostgreSQL, and the reading of every store failure.

use std::time::Duration;

use litellm_app::UlidGen;
use litellm_app::inference::search::{
    AllowanceError, PolicyHolder, SearchAllowanceFlows, SearchAllowances,
};
use litellm_domain::authz::{Caller, Role, RoleGrant, RoleScope, Subject};
use litellm_domain::ids::{OrgId, TeamId, UserId};
use litellm_domain::platform::search::FallbacksInvalid;
use litellm_infra_postgres::pools::{PgPools, PoolsConfig};
use litellm_infra_postgres::search_tools::PgSearchToolRepo;
use litellm_ports::platform::SearchRepoError;
use litellm_ports::tenancy::Actor;
use litellm_test_suite::pg::{TestDb, test_pool_sizes};
use litellm_test_suite::tenant::TenantFixture;
use litellm_util::secret::SecretValue;

use crate::support::bounded;

#[test]
fn store_failures_read_as_not_found_conflict_or_unavailable() {
    assert_eq!(
        AllowanceError::from(SearchRepoError::NotFound),
        AllowanceError::NotFound
    );
    assert_eq!(
        AllowanceError::from(SearchRepoError::VersionConflict),
        AllowanceError::Conflict
    );
    for other in [
        SearchRepoError::Db("connection reset".to_owned()),
        SearchRepoError::DanglingReference,
        SearchRepoError::DuplicateName,
        SearchRepoError::CredentialNotUsable,
        SearchRepoError::Fallbacks(FallbacksInvalid::Cycle),
    ] {
        assert_eq!(
            AllowanceError::from(other.clone()),
            AllowanceError::Unavailable,
            "{other:?}"
        );
    }
}

#[tokio::test]
async fn the_flows_trait_reads_the_list_and_the_organization_switch() {
    bounded(async {
        let db = TestDb::fresh("search_allow_flows_trait").unwrap();
        let pool = db.pool().await.unwrap();
        let pools = PgPools::connect(&PoolsConfig {
            url: SecretValue::new(db.url()),
            read_replica_url: None,
            sizes: test_pool_sizes(),
            acquire_timeout: Duration::from_secs(5),
            analytics_statement_timeout: Duration::from_secs(30),
            admission_statement_timeout: Duration::from_secs(30),
            application_name: "litellm-test-search-allowance-flows".to_owned(),
            close_timeout: Duration::from_secs(30),
        })
        .await
        .unwrap();
        let fx = TenantFixture::insert_org_team_key(&pool).await.unwrap();
        let svc = SearchAllowances::new(PgSearchToolRepo::new(&pools), UlidGen);
        let admin = Actor {
            subject: Subject {
                caller: Caller::Session {
                    user: UserId::new(fx.user),
                },
                grants: vec![RoleGrant {
                    role: Role::OrgAdmin,
                    scope: RoleScope::Org(OrgId::new(fx.org)),
                }],
            },
            audit_id: "test".to_owned(),
        };
        let team = PolicyHolder::Team(TeamId::new(fx.team));
        assert!(
            SearchAllowanceFlows::get(&svc, &admin, team)
                .await
                .unwrap()
                .is_empty()
        );
        SearchAllowanceFlows::set(&svc, &admin, team, vec!["web".to_owned()])
            .await
            .unwrap();
        assert_eq!(
            SearchAllowanceFlows::get(&svc, &admin, team).await.unwrap(),
            ["web"]
        );
        assert!(
            !SearchAllowanceFlows::deny_by_default(&svc, &admin, OrgId::new(fx.org))
                .await
                .unwrap()
        );
        assert_eq!(
            SearchAllowanceFlows::set_deny_by_default(&svc, &admin, OrgId::new(fx.org), true).await,
            Err(AllowanceError::Forbidden),
            "an organization admin cannot change the switch"
        );
        pool.close().await;
        pools.close().await.unwrap();
    })
    .await;
}
