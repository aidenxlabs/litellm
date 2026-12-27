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
            "pages_admin_panel::a_section_without_its_license_is_marked_in_the_directory",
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
        &["settings::the_declared_fields_match_every_document_of_the_gateway"],
    )
    .await;
}
