//! The admin panel against a real gateway process (plan P10 Task 39): the vitest suite in
//! `console/src/pages/adminPanel.test.tsx`, and the settings editor of every page in
//! `console/src/pages/settings.test.tsx`.

use super::pages_common::run_batch;

#[tokio::test(flavor = "multi_thread")]
async fn admin_panel_vitest_suite_passes_against_a_real_gateway() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    run_batch(
        &litellm_test_suite::test_id!(),
        "src/pages/adminPanel.test.tsx",
        &["admin-panel"],
        &[
            "pages_admin_panel::secret_values_never_render_in_any_tab",
            "pages_admin_panel::scim_token_plaintext_is_shown_once_and_not_after_reload",
            "pages_admin_panel::sections_open_by_address_keep_drafts_and_read_once",
            "pages_admin_panel::every_section_says_what_it_is_for",
            "pages_admin_panel::an_organization_administrator_has_the_sections_of_its_organization_alone",
            "pages_admin_panel::whoever_may_write_identity_providers_is_offered_to_create_one",
        ],
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn settings_vitest_suite_passes_against_a_real_gateway() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    run_batch(
        &litellm_test_suite::test_id!(),
        "src/pages/settings.test.tsx",
        &[],
        &[
            "settings::the_declared_fields_match_every_document_of_the_gateway",
            "settings::every_panel_switches_between_form_and_json_and_back",
            "settings::a_change_in_one_view_shows_in_the_other",
            "settings::keys_the_form_does_not_know_survive_a_save",
            "settings::invalid_json_and_a_wrong_type_stay_in_json_with_the_text_kept",
            "settings::an_invalid_field_keeps_the_form_open",
            "settings::deleting_a_key_of_the_auth_document_takes_effect",
            "settings::a_first_save_sends_the_whole_document",
            "settings::a_refusal_names_the_field_beside_it",
            "settings::a_refusal_in_one_sentence_shows_once_below",
            "settings::a_logging_policy_switched_off_is_stored_as_null",
            "settings::all_three_sign_in_sections_ask_before_locking_out",
            "settings::a_reader_without_the_permission_sees_both_views_read_only",
            "settings::saving_twice_in_a_row_sends_one_request",
            "settings::two_sections_of_one_document_save_one_after_the_other",
            "settings::an_unsaved_change_is_replayed_after_a_neighbour_saves",
            "settings::routing_policy_and_fallbacks_save_one_after_the_other",
            "settings::a_conflict_keeps_the_draft_until_the_latest_version_is_asked_for",
            "settings::a_lockout_warning_is_not_shown_as_a_conflict",
            "settings::the_sections_of_the_admin_panel_are_listed_once",
            "settings::a_section_with_unsaved_changes_is_marked_in_the_directory",
            "settings::what_a_document_is_of_stays_while_it_has_changes",
            "settings::the_save_bar_counts_what_changed",
            "settings::a_changed_setting_says_what_it_was",
            "settings::two_policies_have_a_save_bar_each",
            "settings::a_number_says_its_unit_and_range",
        ],
    )
    .await;
}
