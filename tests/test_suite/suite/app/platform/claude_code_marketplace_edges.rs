//! The public skill hub over the real plugin catalog and settings: off until the hub settings
//! publish it, empty while the marketplace requires a key, and unavailable when that setting does
//! not read.

use litellm_app::platform::claude_code_marketplace::{
    HubSettingsSwitch, PublicSkillHubFlows, SkillHub, SkillHubError, SkillHubSwitch,
};
use litellm_infra_postgres::claude_code_plugins::PgClaudeCodePluginRepo;
use litellm_infra_postgres::settings::PgSettingsRepo;
use serde_json::json;

use super::marketplace::{Env, env, names};
use crate::support::bounded;

fn hub(env: &Env) -> SkillHub<PgClaudeCodePluginRepo, HubSettingsSwitch<PgSettingsRepo>> {
    SkillHub::new(
        PgClaudeCodePluginRepo::new(&env.pools),
        HubSettingsSwitch::new(PgSettingsRepo::new(&env.pools)),
    )
}

async fn publish_hub(env: &Env) {
    env.setting(
        "hub",
        None,
        json!({"public_catalog": true, "introduction": null, "useful_links": []}),
    )
    .await;
}

#[tokio::test]
async fn the_skill_hub_lists_enabled_global_plugins_once_published_and_nothing_behind_a_key() {
    bounded(async {
        let env = env("skill_hub_listing").await;
        env.plugin(None, "global-on", true).await;
        env.plugin(None, "global-off", false).await;
        let hub = hub(&env);
        assert_eq!(hub.plugins().await.map(names), Err(SkillHubError::Disabled));
        publish_hub(&env).await;
        let switch = HubSettingsSwitch::new(PgSettingsRepo::new(&env.pools));
        assert_eq!(switch.marketplace_requires_auth().await, Ok(false));
        assert_eq!(
            hub.plugins().await.map(names),
            Ok(vec!["global-on".to_owned()])
        );
        env.setting(
            "claude-code-marketplace",
            None,
            json!({"auth_required": true}),
        )
        .await;
        assert_eq!(switch.marketplace_requires_auth().await, Ok(true));
        assert_eq!(
            hub.plugins().await.map(names),
            Ok(Vec::new()),
            "a marketplace that needs a key lists nothing publicly"
        );
        env.close().await;
    })
    .await;
}

#[tokio::test]
async fn an_unreadable_marketplace_setting_makes_the_skill_hub_unavailable() {
    bounded(async {
        let env = env("skill_hub_bad_marketplace").await;
        env.plugin(None, "global-on", true).await;
        publish_hub(&env).await;
        env.setting(
            "claude-code-marketplace",
            None,
            json!({"auth_required": "yes"}),
        )
        .await;
        assert_eq!(
            hub(&env).plugins().await.map(names),
            Err(SkillHubError::Unavailable)
        );
        env.close().await;
    })
    .await;
}
