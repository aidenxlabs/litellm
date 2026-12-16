//! The refusals of a routing test (`POST /admin/v1/router-profiles/test-routing`, design §8.24.5)
//! around the router: a caller whose team view mixes an organization and a team, a seat that is
//! refused, a team that cannot be loaded, and each way the router itself refuses to route. The
//! team rows are real PostgreSQL rows; the seat and the router are the test's own.

use std::sync::Arc;
use std::time::Duration;

use futures_util::future::BoxFuture;
use litellm_app::UlidGen;
use litellm_app::admin::failure::AdminFailure;
use litellm_app::auth::{AuthError, DryRunSeat, DryRunSeats, Principal};
use litellm_app::config::Snapshot;
use litellm_app::router::smart::admin::{RouterRoutingTest, RoutingTestQuery};
use litellm_app::router::smart::hook::{SmartFailure, SmartOutcome, SmartRequest, SmartRouting};
use litellm_domain::authz::{Role, RoleGrant, RoleScope};
use litellm_domain::ids::{ModelGroupId, OrgId, TeamId};
use litellm_domain::smart_routing::adaptive::bandit::InvalidFloor;
use litellm_infra_postgres::pools::{PgPools, PoolsConfig};
use litellm_infra_postgres::tenancy::PgTenancyRepo;
use litellm_ports::config::ModelGroupRow;
use litellm_ports::tenancy::Actor;
use litellm_test_suite::pg::{TestDb, test_pool_sizes};
use litellm_test_suite::tenant::TenantFixture;
use litellm_util::secret::SecretValue;
use serde_json::json;
use ulid::Ulid;

use super::support::{actor, platform_admin};
use crate::app::router::fixture::World;
use crate::support::bounded;

const TEST_TIMEOUT: Duration = Duration::from_secs(10);

/// Refuses every seat.
struct RefusedSeat;

impl DryRunSeats for RefusedSeat {
    fn seat<'a>(&'a self, _: &'a Actor, _: TeamId) -> BoxFuture<'a, Result<DryRunSeat, AuthError>> {
        Box::pin(std::future::ready(Err(AuthError::Forbidden)))
    }
}

/// Seats every test as the fixture world's caller over the world's snapshot.
struct WorldSeat(DryRunSeat);

impl DryRunSeats for WorldSeat {
    fn seat<'a>(&'a self, _: &'a Actor, _: TeamId) -> BoxFuture<'a, Result<DryRunSeat, AuthError>> {
        Box::pin(std::future::ready(Ok(DryRunSeat {
            snapshot: Arc::clone(&self.0.snapshot),
            principal: Arc::clone(&self.0.principal),
        })))
    }
}

/// A router that refuses with one failure.
struct Refusing(SmartFailure);

impl SmartRouting for Refusing {
    fn candidates(
        &self,
        _: &Snapshot,
        _: &Principal,
        _: &ModelGroupRow,
    ) -> Result<Vec<ModelGroupId>, SmartFailure> {
        Err(self.0)
    }

    fn route<'a>(
        &'a self,
        _: SmartRequest<'a>,
    ) -> BoxFuture<'a, Result<SmartOutcome, SmartFailure>> {
        Box::pin(std::future::ready(Err(self.0)))
    }
}

async fn pools_of(db: &TestDb) -> PgPools {
    PgPools::connect(&PoolsConfig {
        url: SecretValue::new(db.url()),
        read_replica_url: None,
        sizes: test_pool_sizes(),
        acquire_timeout: Duration::from_secs(5),
        analytics_statement_timeout: Duration::from_secs(30),
        admission_statement_timeout: Duration::from_secs(30),
        application_name: "litellm-test-routing-test".to_owned(),
        close_timeout: Duration::from_secs(30),
    })
    .await
    .unwrap()
}

fn query(team: TeamId) -> RoutingTestQuery {
    RoutingTestQuery {
        router: "auto".to_owned(),
        team,
        body: json!({"model": "auto", "messages": [{"role": "user", "content": "hello"}]}),
    }
}

#[tokio::test]
async fn a_refused_seat_or_an_unloadable_team_refuses_the_test_before_the_router_runs() {
    bounded(async {
        let db = TestDb::fresh("routing_test_refusals").unwrap();
        let pool = db.pool().await.unwrap();
        let fixture = TenantFixture::insert_org_team_key(&pool).await.unwrap();
        let (org, team) = (OrgId::new(fixture.org), TeamId::new(fixture.team));
        let pools = pools_of(&db).await;
        let closed = pools_of(&db).await;
        closed.close().await.unwrap();
        let test = |pools: &PgPools| {
            RouterRoutingTest::new(
                RefusedSeat,
                PgTenancyRepo::new(pools),
                Arc::new(Refusing(SmartFailure::Unavailable)) as Arc<dyn SmartRouting>,
                UlidGen,
                TEST_TIMEOUT,
            )
        };
        // An organization admin who also administers a team elsewhere sees teams through both.
        let mixed = actor(vec![
            RoleGrant {
                role: Role::OrgAdmin,
                scope: RoleScope::Org(org),
            },
            RoleGrant {
                role: Role::TeamAdmin,
                scope: RoleScope::Team(TeamId::new(Ulid::new())),
            },
        ]);

        assert_eq!(
            test(&pools)
                .test_routing(&platform_admin(), query(team))
                .await,
            Err(AdminFailure::Forbidden)
        );
        assert_eq!(
            test(&pools).test_routing(&mixed, query(team)).await,
            Err(AdminFailure::Forbidden),
            "the mixed caller may test here; the seat refuses"
        );
        assert_eq!(
            test(&closed)
                .test_routing(&platform_admin(), query(team))
                .await,
            Err(AdminFailure::Persistence)
        );
        pools.close().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn each_refusal_of_the_router_is_answered_as_the_admin_failure_it_means() {
    bounded(async {
        let db = TestDb::fresh("routing_test_router_refusals").unwrap();
        let pool = db.pool().await.unwrap();
        let fixture = TenantFixture::insert_org_team_key(&pool).await.unwrap();
        let team = TeamId::new(fixture.team);
        let pools = pools_of(&db).await;
        let mut world = World::new();
        world.smart_router_group("auto", &[]);
        let seat = DryRunSeat {
            snapshot: world.publish().await.load(),
            principal: Arc::new(world.principal()),
        };
        let cases = [
            (SmartFailure::TargetForbidden, AdminFailure::Forbidden),
            (SmartFailure::BelowFloor, AdminFailure::Forbidden),
            (
                SmartFailure::InvalidFloor(InvalidFloor::Header),
                AdminFailure::InvalidRequest {
                    reason: InvalidFloor::Header.to_string(),
                },
            ),
            (
                SmartFailure::Unavailable,
                AdminFailure::StateConflict {
                    reason: "the router cannot route now",
                },
            ),
        ];

        for (failure, expected) in cases {
            let test = RouterRoutingTest::new(
                WorldSeat(DryRunSeat {
                    snapshot: Arc::clone(&seat.snapshot),
                    principal: Arc::clone(&seat.principal),
                }),
                PgTenancyRepo::new(&pools),
                Arc::new(Refusing(failure)) as Arc<dyn SmartRouting>,
                UlidGen,
                TEST_TIMEOUT,
            );
            assert_eq!(
                test.test_routing(&platform_admin(), query(team)).await,
                Err(expected),
                "{failure:?}"
            );
        }
        pools.close().await.unwrap();
    })
    .await;
}
