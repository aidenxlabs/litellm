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
            "pages_top::who_can_have_no_mcp_servers_is_told_so_once_for_each_section",
            "pages_top::whoever_is_in_no_team_has_no_usage_of_their_own",
            "pages_top::a_member_makes_a_key_for_themselves",
            "pages_top::a_caller_without_a_team_chooses_one_on_every_inference_page",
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
            "chat::an_empty_conversation_says_how_it_starts",
            "chat::send_waits_for_a_message",
            "chat::a_team_without_a_model_is_told_so",
            "chat::a_chosen_image_shows_its_name_and_can_be_removed",
            "chat::a_tool_call_is_a_line_of_the_conversation_and_so_is_its_failure",
            "chat::an_administrator_in_no_team_chooses_one_and_becomes_a_member_of_it",
            "chat::a_refused_team_says_why_and_another_can_be_chosen",
            "chat::a_member_joins_a_team_that_is_open_to_them",
            "chat::an_organization_administrator_uses_a_team_without_joining_it",
            "chat::another_team_starts_another_conversation",
            "chat::a_caller_with_two_teams_changes_between_them",
            "chat::the_choice_stays_open_until_the_caller_is_in_the_team",
            "chat::a_key_that_was_replaced_meanwhile_is_made_anew",
            "chat::the_assistant_and_the_conversation_of_one_team_both_go_on",
            "chat::a_caller_no_team_is_open_to_is_told_whom_to_ask",
            "chat_usage::a_budget_says_whose_it_is_and_what_is_used_of_it",
        ],
    )
    .await;
}
