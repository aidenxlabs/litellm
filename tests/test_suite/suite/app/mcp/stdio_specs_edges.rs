//! Stdio spec management beyond the HTTP suite (design §8.10.15), over real PostgreSQL: a
//! deprecation of a spec that does not exist is `NotFound`, and a store that cannot be reached is
//! `Unavailable` rather than an empty list.

use std::time::Duration;

use litellm_app::UlidGen;
use litellm_app::mcp::stdio_specs::{
    StdioSpecError, StdioSpecFlows, StdioSpecLimits, StdioSpecService,
};
use litellm_domain::authz::{Caller, Role, RoleGrant, RoleScope, Subject};
use litellm_domain::ids::{McpStdioSpecId, UserId};
use litellm_domain::mcp::stdio::Resources;
use litellm_infra_postgres::mcp_stdio_specs::PgStdioSpecRepo;
use litellm_infra_postgres::pools::{PgPools, PoolsConfig};
use litellm_ports::tenancy::Actor;
use litellm_test_suite::pg::{TestDb, test_pool_sizes};
use litellm_util::secret::SecretValue;
use ulid::Ulid;

use crate::support::bounded;

fn platform_admin() -> Actor {
    Actor {
        subject: Subject {
            caller: Caller::Session {
                user: UserId::new(Ulid::new()),
            },
            grants: vec![RoleGrant {
                role: Role::PlatformAdmin,
                scope: RoleScope::Platform,
            }],
        },
        audit_id: "test".to_owned(),
    }
}

fn limits() -> StdioSpecLimits {
    StdioSpecLimits {
        allowed_commands: vec!["npx".to_owned()],
        max_resources: Resources {
            cpu_millis: 2_000,
            memory_mib: 1_024,
            pids: 256,
            tmp_disk_mib: 1_024,
            max_lifetime: Duration::from_secs(86_400),
            idle_ttl: Duration::from_secs(3_600),
        },
    }
}

#[tokio::test]
async fn deprecating_an_unknown_spec_is_not_found_and_an_unreachable_store_is_unavailable() {
    bounded(async {
        let db = TestDb::fresh("stdio_specs_edges").unwrap();
        let pools = PgPools::connect(&PoolsConfig {
            url: SecretValue::new(db.url()),
            read_replica_url: None,
            sizes: test_pool_sizes(),
            acquire_timeout: Duration::from_secs(5),
            analytics_statement_timeout: Duration::from_secs(30),
            admission_statement_timeout: Duration::from_secs(30),
            application_name: "litellm-test-stdio-specs-edges".to_owned(),
            close_timeout: Duration::from_secs(30),
        })
        .await
        .unwrap();
        let specs = StdioSpecService::new(PgStdioSpecRepo::new(&pools), UlidGen, limits());
        let admin = platform_admin();

        assert_eq!(
            specs
                .deprecate(&admin, McpStdioSpecId::new(Ulid::new()))
                .await,
            Err(StdioSpecError::NotFound),
            "no version carries the id"
        );
        assert_eq!(specs.list(&admin).await, Ok(Vec::new()));

        pools.close().await.unwrap();
        assert_eq!(
            specs.list(&admin).await,
            Err(StdioSpecError::Unavailable),
            "a store that cannot be reached is not an empty list"
        );
    })
    .await;
}
