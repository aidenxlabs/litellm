//! The top-level console pages (the MCP OAuth callback included) and change-password against a real gateway process (plan P10
//! Task 37): the vitest suite in `console/src/pages/top.test.tsx`.

use super::pages_common::run_batch;

#[tokio::test(flavor = "multi_thread")]
async fn top_level_pages_vitest_suite_passes_against_a_real_gateway() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    run_batch(
        &litellm_test_suite::test_id!(),
        "src/pages/top.test.tsx",
        &[
            "login",
            "onboarding",
            "chat",
            "chat-api-keys",
            "chat-usage",
            "chat-models",
            "chat-integrations",
            "chat-logs",
            "chat-credentials",
            "connect",
            "mcp",
            "model_hub",
            "model_hub_table",
            "moyai",
            "change-password",
        ],
        &[
            "pages_top::my_keys_show_no_owner",
            "pages_top::a_member_makes_a_key_for_themselves",
            "pages_top::a_caller_without_a_team_is_told_so_and_not_that_the_gateway_is_unreachable",
            "pages_top::onboarding_uses_the_p6_routes_not_a_second_set",
            "pages_top::chat_never_uses_the_session_cookie_for_inference",
            "pages_top::playground_key_is_never_written_to_browser_storage",
            "pages_top::mcp_callback_without_a_state_forwards_no_code",
            "pages_top::mcp_callback_with_another_state_forwards_no_code",
            "pages_top::draft_authorization_keeps_the_gateway_state_that_the_callback_then_checks",
            "pages_top::catalog_cards_read_the_model_agent_mcp_and_skill_hubs_and_no_management_route",
            "pages_top::dashboard_root_sends_an_anonymous_caller_to_sign_in_and_a_signed_in_caller_to_its_landing_page",
            "chat::the_composer_holds_the_model_servers_attachment_and_send",
            "chat::the_server_button_counts_what_is_attached",
            "chat::a_chosen_image_shows_its_name_and_can_be_removed",
            "chat::a_tool_call_is_a_line_of_the_conversation_and_so_is_its_failure",
            "chat::a_caller_in_no_team_is_told_the_way_in_it_can_take",
            "chat::check_again_reads_the_caller_without_a_reload",
            "chat_usage::a_budget_says_whose_it_is_and_what_is_used_of_it",
        ],
    )
    .await;
}
