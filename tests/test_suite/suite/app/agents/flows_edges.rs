//! The agent registry seen through [`AgentFlows`], the one trait the HTTP edge holds: every use
//! case it forwards reaches the service over the rig's real PostgreSQL.

use litellm_app::agents::{AgentFlows, Grantee, IdempotencyRequest};
use ulid::Ulid;

use super::service::{env_with, spec};
use crate::app::admission::e2e::Setup;
use crate::support::bounded;

#[tokio::test]
async fn agent_flows_create_list_and_grant_through_the_trait() {
    bounded(async {
        let env = env_with("agent_flows_trait", Setup::default()).await;
        let global = AgentFlows::create(&env.svc, &env.platform, spec(None, "flows-global"))
            .await
            .unwrap();
        let request = IdempotencyRequest {
            key: format!("flows-{}", Ulid::new()),
            request_sha256: [3; 32],
        };
        let first = AgentFlows::create_idempotent(
            &env.svc,
            &env.platform,
            spec(None, "flows-once"),
            Some(request.clone()),
        )
        .await
        .unwrap();
        let again = AgentFlows::create_idempotent(
            &env.svc,
            &env.platform,
            spec(None, "flows-once"),
            Some(request),
        )
        .await
        .unwrap();
        assert!(!first.replayed && again.replayed);
        assert_eq!(again.agent.id, first.agent.id);

        let mut listed: Vec<String> = AgentFlows::list(&env.svc, &env.platform)
            .await
            .unwrap()
            .into_iter()
            .map(|agent| agent.spec.name)
            .collect();
        listed.sort();
        assert_eq!(listed, ["flows-global", "flows-once"]);

        let grant = AgentFlows::grant(
            &env.svc,
            &env.platform,
            global.id,
            Grantee::Org(env.org),
            None,
        )
        .await
        .unwrap();
        let grants = AgentFlows::grants(&env.svc, &env.platform, global.id)
            .await
            .unwrap();
        assert_eq!(grants.len(), 1);
        assert_eq!(grants[0].id, grant);
        assert_eq!(grants[0].grantee, Grantee::Org(env.org));
        AgentFlows::revoke_grant(&env.svc, &env.platform, global.id, grant)
            .await
            .unwrap();
        assert!(
            AgentFlows::grants(&env.svc, &env.platform, global.id)
                .await
                .unwrap()
                .is_empty()
        );
        env.rig.close().await;
    })
    .await;
}
