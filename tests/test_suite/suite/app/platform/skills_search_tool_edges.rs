//! The `mcp_skill_search` virtual tool over the real skill service: what a hit carries and how the
//! service's refusals reach the MCP caller.
//!
//! D2 exception: the embedder is the typed stand-in of `app::platform::skills`.

use std::collections::HashSet;
use std::sync::Arc;

use http::HeaderMap;
use litellm_app::auth::Principal;
use litellm_app::mcp::McpPrincipal;
use litellm_app::mcp::features::{RegistrySearch, RegistrySearchError};
use litellm_app::platform::skills::{SKILL_ID_PREFIX, SkillSearchTool, SkillUpload};
use litellm_domain::mcp::permission::Effective;

use super::skills::{Env, archive_with_skill_md, env, peer, set_model, upload};
use crate::support::bounded;

fn mcp(principal: &Arc<Principal>) -> McpPrincipal {
    McpPrincipal {
        principal: Arc::clone(principal),
        access: Effective::default(),
        upstream_credential: None,
        consumed: HashSet::new(),
        headers: HeaderMap::new(),
        client_ip: None,
        agent: None,
    }
}

fn described(name: &str, title: Option<&str>, description: &str) -> SkillUpload<'static> {
    SkillUpload {
        display_title: title.map(str::to_owned),
        description: Some(description.to_owned()),
        ..upload(name, archive_with_skill_md())
    }
}

#[tokio::test]
async fn skill_search_hits_carry_the_prefixed_id_the_title_or_name_and_the_score() {
    bounded(async {
        let env = env("skill_search_tool_hits").await;
        set_model(&env).await;
        let titled = env
            .svc
            .create(
                &env.owner,
                described("translator", Some("Translator"), "translate text"),
            )
            .await
            .unwrap();
        let untitled = env
            .svc
            .create(&env.owner, described("reader", None, "extract pdf"))
            .await
            .unwrap();
        let Env {
            rig, svc, owner, ..
        } = env;
        let tool = SkillSearchTool::new(Arc::new(svc));
        let hits = tool.search(&mcp(&owner), "translate", 5).await.unwrap();
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].id, format!("{SKILL_ID_PREFIX}{}", titled.id));
        assert_eq!(hits[0].name, "Translator");
        assert_eq!(hits[0].description.as_deref(), Some("translate text"));
        assert!((hits[0].score.unwrap() - 1.0).abs() < 1e-4);
        assert_eq!(hits[1].id, format!("{SKILL_ID_PREFIX}{}", untitled.id));
        assert_eq!(hits[1].name, "reader", "no title: the skill name");
        rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn skill_search_without_an_embedding_model_is_not_configured() {
    bounded(async {
        let Env {
            rig, svc, owner, ..
        } = env("skill_search_tool_unconfigured").await;
        let tool = SkillSearchTool::new(Arc::new(svc));
        assert_eq!(
            tool.search(&mcp(&owner), "translate", 5).await,
            Err(RegistrySearchError::NotConfigured)
        );
        rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn a_refused_skill_search_reaches_the_mcp_caller_as_unavailable() {
    bounded(async {
        let env = env("skill_search_tool_refused").await;
        set_model(&env).await;
        let Env {
            rig, svc, owner, ..
        } = env;
        let tool = SkillSearchTool::new(Arc::new(svc));
        assert_eq!(
            tool.search(&mcp(&owner), "translate", 0).await,
            Err(RegistrySearchError::Unavailable),
            "an out of range top_k is no configuration or budget problem"
        );
        rig.close().await;
    })
    .await;
}

/// The tool is the data plane search (`GET /v1/skills?query=` runs `SkillService::search`) run
/// for the MCP principal: for the same caller, query and `top_k` it names the same skills in the
/// same order with the same scores, and a skill of another owner in neither.
#[tokio::test]
async fn results_match_the_data_plane_search_for_equal_inputs() {
    bounded(async {
        let env = env("skill_search_tool_matches").await;
        set_model(&env).await;
        let translator = env
            .svc
            .create(
                &env.owner,
                described("translator", Some("Translator"), "translate text"),
            )
            .await
            .unwrap();
        env.svc
            .create(&env.owner, described("reader", None, "extract pdf pdf"))
            .await
            .unwrap();
        let hidden = env
            .svc
            .create(
                &peer(&env),
                described("hidden", None, "translate translate text"),
            )
            .await
            .unwrap();
        let Env {
            rig, svc, owner, ..
        } = env;
        let svc = Arc::new(svc);
        let tool = SkillSearchTool::new(Arc::clone(&svc));
        let hidden = format!("{SKILL_ID_PREFIX}{}", hidden.id);
        for (query, top_k) in [("translate", 5), ("pdf", 1), ("translate pdf", 3)] {
            let listed = svc.search(&owner, query, top_k).await.unwrap();
            let expected: Vec<(String, Option<f32>)> = listed
                .iter()
                .map(|entry| (format!("{SKILL_ID_PREFIX}{}", entry.skill.id), entry.score))
                .collect();
            let hits = tool.search(&mcp(&owner), query, top_k).await.unwrap();
            let got: Vec<(String, Option<f32>)> =
                hits.iter().map(|hit| (hit.id.clone(), hit.score)).collect();
            assert!(!got.is_empty(), "{query}");
            assert_eq!(got, expected, "{query}");
            assert!(!got.iter().any(|(id, _)| *id == hidden), "{query}");
        }
        let best = tool.search(&mcp(&owner), "translate", 5).await.unwrap();
        assert_eq!(best[0].id, format!("{SKILL_ID_PREFIX}{}", translator.id));
        rig.close().await;
    })
    .await;
}
