//! The usage, log and analytics console pages against a real gateway process (plan P10 Task 41):
//! the vitest suite in `console/src/pages/usage.test.tsx`.

use super::pages_common::run_batch;

#[tokio::test(flavor = "multi_thread")]
async fn usage_pages_vitest_suite_passes_against_a_real_gateway() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    run_batch(
        &litellm_test_suite::test_id!(),
        "src/pages/usage.test.tsx",
        &[
            "home",
            "usage",
            "model-insights",
            "logs",
            "cost-optimization",
            "guardrails-monitor",
            "tool-policies",
            "lens",
        ],
        &[
            "pages_usage::request_body_viewer_requires_the_read_body_permission_and_renders_as_text",
            "pages_usage::money_comes_only_from_spend_endpoints",
            "pages_usage::windows_longer_than_the_api_cap_are_blocked_in_the_form",
            "pages_usage::window_rules_match_the_gateway_caps",
            "pages_usage::a_time_range_is_chosen_from_a_list",
            "pages_usage::the_audit_log_names_who_did_what_to_which_object",
            "pages_usage::a_report_starts_with_what_its_numbers_are_of",
            "pages_usage::sampled_rows_show_the_sampled_data_notice",
            "pages_usage::state_columns_colour_the_values_they_know",
            "pages_usage::request_logs_follow_the_cursor",
            "pages_usage::a_refused_request_says_why",
            "pages_usage::a_deleted_key_has_no_link",
            "pages_usage::shortcuts_and_the_result_filter_are_one",
            "pages_usage::a_long_range_needs_a_filter",
            "pages_usage::a_failed_read_is_read_again_on_request",
            "pages_usage::refresh_reads_the_list_again",
            "pages_usage::spend_export_shows_its_progress",
            "pages_usage::window_caps_of_each_list_match_its_route",
            "pages_usage::subscription_accounts_open_on_the_last_thirty_days",
            "pages_usage::a_trace_link_that_is_not_set_can_be_set_beside_it",
            "pages_usage::evaluation_settings_saved_by_one_user_are_not_read_by_another_user_of_the_browser",
            "pages_usage::the_spend_of_teams_adds_up_to_the_total",
            "pages_usage::other_resources_are_not_called_models",
            "pages_usage::more_than_twenty_teams_are_not_read_one_by_one",
            "pages_usage::a_page_that_fails_shows_no_total",
            "pages_usage::a_month_shows_its_own_budget_only",
            "pages_usage::several_organizations_are_told_apart",
            "pages_usage::the_chart_can_be_read_as_a_table",
            "pages_usage::a_billing_admin_names_the_scope",
            "pages_usage::a_team_administrator_sees_the_teams_of_its_roles",
            "pages_usage::a_member_sees_their_own_use",
            "pages_usage::the_members_of_a_team_add_up_to_its_total",
            "pages_usage::chosen_dates_are_read_when_they_can_be",
            "pages_usage::the_reports_below_keep_their_own_dates",
            "lists::create_opens_in_a_panel_and_its_secret_outlives_escape_and_other_rows",
            "lists::a_row_opens_its_details_and_the_panel_follows_the_row_after_a_refresh",
            "lists::a_list_without_a_single_read_shows_the_row_and_sends_nothing",
            "lists::the_details_of_a_row_are_written_in_words",
            "lists::each_of_several_blocks_has_its_title_and_beside_it_what_it_offers",
            "lists::a_section_of_one_block_is_named_by_its_tab_alone",
            "lists::a_block_the_caller_is_not_offered_leaves_no_title",
            "lists::a_list_with_nothing_to_narrow_it_by_has_its_columns_beside_its_actions",
            "lists::a_page_of_one_section_shows_one_title",
            "lists::an_empty_list_says_whether_a_filter_or_the_absence_of_rows_is_why",
            "lists::the_footer_counts_the_loaded_rows_and_never_a_total",
        ],
    )
    .await;
}
