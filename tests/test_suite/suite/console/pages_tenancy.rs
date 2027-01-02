//! The identity and tenancy console pages against a real gateway process (plan P10 Task 38): the
//! vitest suite in `console/src/pages/tenancy.test.tsx`.

use super::pages_common::run_batch;

#[tokio::test(flavor = "multi_thread")]
async fn tenancy_pages_vitest_suite_passes_against_a_real_gateway() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    run_batch(
        &litellm_test_suite::test_id!(),
        "src/pages/tenancy.test.tsx",
        &[
            "api-keys",
            "access-groups",
            "budgets",
            "organizations",
            "projects",
            "tag-management",
            "teams",
            "users",
        ],
        &[
            "pages_tenancy::keys_page_shows_the_secret_once_and_never_after_reload",
            "pages_tenancy::rotate_shows_the_new_secret_once",
            "pages_tenancy::org_admin_does_not_see_other_orgs_in_any_selector",
            "pages_tenancy::stale_version_conflict_prompts_reload_on_every_edit_form",
            "pages_tenancy::a_team_is_chosen_by_its_name",
            "pages_tenancy::what_an_organization_administrator_adds_is_of_their_organization",
            "pages_tenancy::a_team_is_chosen_with_the_keyboard",
            "pages_tenancy::an_id_can_still_be_pasted",
            "pages_tenancy::a_team_that_is_chosen_is_read_at_once_and_another_can_be_chosen",
            "pages_tenancy::a_picker_without_the_permission_is_a_text_field",
            "pages_tenancy::a_key_is_made_on_its_own_page",
            "pages_tenancy::create_pressed_twice_makes_one_key",
            "pages_tenancy::another_team_clears_the_owner",
            "pages_tenancy::leaving_asks_while_something_is_unsaved",
            "pages_tenancy::the_page_of_a_new_key_needs_the_permission",
            "pages_tenancy::a_key_can_belong_to_a_service_account",
            "pages_tenancy::form_and_json_keep_each_other",
            "pages_tenancy::a_retry_after_a_lost_reply_says_so",
            "pages_tenancy::a_limit_wider_than_the_team_is_explained",
            "pages_tenancy::the_card_says_what_is_left_of_the_team",
            "pages_tenancy::a_picker_whose_list_cannot_be_read_is_a_text_field",
            "pages_tenancy::filters_live_in_the_address",
            "pages_tenancy::a_pasted_key_is_never_sent_whole",
            "pages_tenancy::a_filter_on_a_deleted_team_shows_its_id",
            "pages_tenancy::a_row_from_the_address_is_read_by_its_id",
            "pages_tenancy::another_section_starts_without_filters",
            "pages_tenancy::the_name_of_a_row_opens_it",
            "pages_tenancy::pages_go_forward_and_back",
            "pages_tenancy::a_list_without_a_cursor_only_counts",
            "pages_tenancy::hidden_columns_stay_hidden",
            "pages_tenancy::the_roles_are_listed_with_the_words_for_them",
            "pages_tenancy::keys_show_when_they_were_used_and_what_they_cost",
            "pages_tenancy::keys_are_listed_when_their_usage_cannot_be_read",
            "pages_tenancy::a_key_without_a_name_shows_its_start",
            "pages_tenancy::keys_are_blocked_together",
            "pages_tenancy::a_part_that_failed_stays_selected",
            "pages_tenancy::an_action_that_does_not_fit_is_off",
            "pages_tenancy::one_key_says_what_it_answered_today",
            "pages_tenancy::a_role_is_chosen_not_typed",
            "pages_tenancy::invitations_are_those_of_the_organization_that_is_chosen",
            "row_forms::a_patch_sends_only_what_was_changed",
            "row_forms::a_cleared_list_is_sent_empty_and_another_cleared_field_is_kept_with_a_note",
            "row_forms::an_entry_with_a_comma_is_left_whole",
            "row_forms::an_edit_opened_before_another_writer_conflicts_and_keeps_the_input",
            "row_forms::a_field_the_gateway_does_not_return_is_sent_only_when_replaced",
            "row_forms::no_form_of_the_row_saves_until_the_row_is_read_again",
            "row_forms::what_is_typed_while_a_save_is_under_way_is_kept",
            "row_forms::nothing_changed_sends_nothing",
            "row_forms::one_kind_of_access_group_member_changes_alone",
            "api-keys::row_actions_follow_the_state_of_the_key",
            "api-keys::the_team_column_names_the_team_or_shows_its_id",
            "api-keys::the_spend_tab_covers_this_key",
        ],
    )
    .await;
}

/// The reset-spend and member-budget forms of the keys and teams pages: the vitest suite in
/// `console/src/pages/budgetAdjustments.test.tsx`, which writes a credit, never a zeroing call.
#[tokio::test(flavor = "multi_thread")]
async fn budget_adjustment_forms_vitest_suite_passes_against_a_real_gateway() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    run_batch(
        &litellm_test_suite::test_id!(),
        "src/pages/budgetAdjustments.test.tsx",
        &[],
        &[
            "api-keys::reset_spend_sends_one_credit_with_a_reason_and_an_idempotency_key_and_no_zeroing_call",
            "api-keys::reset_spend_is_not_offered_to_a_caller_without_billing_adjust",
            "teams::member_budget_adjustment_sends_the_same_credit_route_and_nothing_else",
        ],
    )
    .await;
}
