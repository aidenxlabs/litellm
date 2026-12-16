//! R10: a caller authenticated without a virtual key of its own (an external identity) resolves
//! an uncertain operation as the user behind it, under its platform grant.

use std::collections::BTreeSet;

use litellm_domain::authz::{AuthMethod, Caller, KeyScope, Role, RoleGrant, RoleScope, Subject};
use litellm_domain::billing::{BillingOpState, CallEnd};
use litellm_domain::ids::{IdentityProviderId, UserId};
use litellm_domain::usage::Usage;
use litellm_infra_postgres::ids::to_uuid;
use ulid::Ulid;

use super::{applied, dispatched, pricing, resolution, settle_end};
use crate::infra_postgres::billing::{Ledger, gpt4o, llm_detail, money};
use crate::support::bounded;

#[tokio::test]
async fn an_external_caller_with_a_user_resolves_as_that_user() {
    bounded(async {
        let l = Ledger::open("app_billing_resolve_external", 2).await;
        let b = resolution(&l);
        let entry = gpt4o();
        let deployment = l.deployment().await;
        let user = UserId::new(l.tenant.user);
        let actor = Subject {
            caller: Caller::External {
                user: Some(user),
                method: AuthMethod::Jwt {
                    provider: IdentityProviderId::new(Ulid::new()),
                },
                scopes: BTreeSet::from([KeyScope::AdminWrite]),
            },
            grants: vec![RoleGrant {
                role: Role::BillingAdmin,
                scope: RoleScope::Platform,
            }],
        };
        let (op, at, lease) = dispatched(&l, "0.50", deployment).await;
        settle_end(
            &l,
            Some(lease),
            op,
            CallEnd::NoEvidence,
            llm_detail(&l, deployment, Usage::default()),
            &pricing(&l, &entry, at),
        )
        .await
        .unwrap();
        assert_eq!(l.state(op).await, "uncertain");
        let result = b
            .resolve_as(
                &actor,
                op,
                &l.worker_facts(op).await,
                money("0.20"),
                serde_json::json!({"ticket": "BILL-3"}),
            )
            .await;
        assert_eq!(
            result.unwrap(),
            applied(BillingOpState::Settled, money("0.20"))
        );
        let resolvers = sqlx::query_scalar!(
            "SELECT actor_user_id FROM billing_resolutions WHERE operation_id = $1",
            to_uuid(op.ulid())
        )
        .fetch_all(&l.pool)
        .await
        .unwrap();
        assert_eq!(resolvers, vec![to_uuid(user.ulid())]);
        l.close().await;
    })
    .await;
}
