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
            "pages_usage::sampled_rows_show_the_sampled_data_notice",
            "pages_usage::state_columns_colour_the_values_they_know",
            "pages_usage::request_logs_follow_the_cursor",
            "pages_usage::a_failed_read_is_read_again_on_request",
            "pages_usage::refresh_reads_the_list_again",
            "pages_usage::spend_export_shows_its_progress",
            "pages_usage::window_caps_of_each_list_match_its_route",
            "pages_usage::evaluation_settings_saved_by_one_user_are_not_read_by_another_user_of_the_browser",
            "lists::create_opens_in_a_panel_and_its_secret_outlives_escape_and_other_rows",
            "lists::a_row_opens_its_details_and_the_panel_follows_the_row_after_a_refresh",
            "lists::a_list_without_a_single_read_shows_the_row_and_sends_nothing",
            "lists::an_empty_list_says_whether_a_filter_or_the_absence_of_rows_is_why",
            "lists::the_footer_counts_the_loaded_rows_and_never_a_total",
        ],
    )
    .await;
}
