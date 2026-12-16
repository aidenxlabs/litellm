//! The `mcp_agent_search` virtual tool over the real agent registry (design §8.10.11): a hit is the
//! listing's entry reduced to its id, name, description and score, and a listing that cannot rank
//! answers the tool's own error.

use std::collections::HashSet;
use std::sync::Arc;

use http::HeaderMap;
use litellm_app::agents::search_tool::AgentSearchTool;
use litellm_app::agents::{ListQuery, SearchQuery};
use litellm_app::mcp::McpPrincipal;
use litellm_app::mcp::features::{RegistrySearch, RegistrySearchError};
use litellm_domain::mcp::permission::Effective;
use litellm_infra_postgres::ids::to_uuid;

use super::service::{env_with, named_agent, principal};
use crate::app::admission::e2e::Setup;
use crate::support::bounded;

#[tokio::test]
async fn agent_search_tool_returns_metadata_hits_and_maps_listing_failures() {
    bounded(async {
        let env = env_with("agent_search_tool", Setup::default()).await;
        let translator = named_agent(&env, Some(env.org), "translator", "translate text").await;
        let caller = McpPrincipal {
            principal: principal(&env).await,
            access: Effective::default(),
            upstream_credential: None,
            consumed: HashSet::new(),
            headers: HeaderMap::new(),
            client_ip: None,
            agent: None,
        };
        let pool = env.rig.pg().clone();
        let tool = AgentSearchTool::new(Arc::new(env.svc));

        assert_eq!(
            tool.search(&caller, "translate", 5).await,
            Err(RegistrySearchError::NotConfigured),
            "an organization without an embedding model cannot rank"
        );
        assert_eq!(
            tool.search(&caller, "translate", 0).await,
            Err(RegistrySearchError::Unavailable),
            "any other listing failure is reported as unavailable"
        );

        sqlx::query!(
            "UPDATE organizations SET skill_search_embedding_model = 'embed' WHERE id = $1",
            to_uuid(env.org.ulid())
        )
        .execute(&pool)
        .await
        .unwrap();
        let hits = tool.search(&caller, "translate", 5).await.unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, translator.to_string());
        assert_eq!(hits[0].name, "translator");
        assert_eq!(hits[0].description.as_deref(), Some("translate text"));
        assert!(hits[0].score.is_some_and(|score| score > 0.0));
        env.rig.close().await;
    })
    .await;
}

/// The tool is the data plane listing (`GET /v1/agents?query=` runs `AgentService::listing`) run
/// for the MCP principal: for the same caller, query and `top_k` it names the same agents in the
/// same order with the same scores.
#[tokio::test]
async fn results_match_the_data_plane_search_for_equal_inputs() {
    bounded(async {
        let env = env_with("agent_search_tool_matches", Setup::default()).await;
        let translator = named_agent(&env, Some(env.org), "translator", "translate text").await;
        named_agent(&env, Some(env.org), "reader", "extract pdf text").await;
        let caller = McpPrincipal {
            principal: principal(&env).await,
            access: Effective::default(),
            upstream_credential: None,
            consumed: HashSet::new(),
            headers: HeaderMap::new(),
            client_ip: None,
            agent: None,
        };
        sqlx::query!(
            "UPDATE organizations SET skill_search_embedding_model = 'embed' WHERE id = $1",
            to_uuid(env.org.ulid())
        )
        .execute(env.rig.pg())
        .await
        .unwrap();
        let svc = Arc::new(env.svc);
        let tool = AgentSearchTool::new(Arc::clone(&svc));
        for (query, top_k) in [("translate", 5), ("pdf", 1), ("translate pdf", 2)] {
            let listed = svc
                .listing(
                    &caller.principal,
                    ListQuery {
                        health_check: false,
                        search: Some(SearchQuery {
                            text: query.to_owned(),
                            top_k,
                        }),
                    },
                )
                .await
                .unwrap();
            let expected: Vec<(String, String, Option<f32>)> = listed
                .iter()
                .map(|entry| {
                    (
                        entry.agent.id.to_string(),
                        entry.agent.spec.name.clone(),
                        entry.score,
                    )
                })
                .collect();
            let hits = tool.search(&caller, query, top_k).await.unwrap();
            let got: Vec<(String, String, Option<f32>)> = hits
                .iter()
                .map(|hit| (hit.id.clone(), hit.name.clone(), hit.score))
                .collect();
            assert!(!got.is_empty(), "{query}");
            assert_eq!(got, expected, "{query}");
        }
        let best = tool.search(&caller, "translate", 5).await.unwrap();
        assert_eq!(best[0].id, translator.to_string());
        env.rig.close().await;
    })
    .await;
}
