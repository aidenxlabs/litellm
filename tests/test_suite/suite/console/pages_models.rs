//! The model, routing and pricing console pages against a real gateway process (plan P10 Task 40):
//! the vitest suite in `console/src/pages/models.test.tsx`.

use super::pages_common::run_batch;

#[tokio::test(flavor = "multi_thread")]
async fn model_pages_vitest_suite_passes_against_a_real_gateway() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    run_batch(
        &litellm_test_suite::test_id!(),
        "src/pages/models.test.tsx",
        &[
            "models-and-endpoints",
            "router-settings",
            "cost-tracking",
            "caching",
            "api-reference",
            "transform-request",
        ],
        &[
            "pages_models::credential_payload_never_renders",
            "pages_models::the_team_of_a_preview_is_chosen_by_its_name",
            "pages_models::org_admin_sees_only_private_groups_and_global_read_only",
            "pages_models::api_reference_renders_documents_as_text_with_no_remote_assets",
            "price_overrides::an_edit_under_an_organization_filter_changes_that_organization_only",
        ],
    )
    .await;
}
