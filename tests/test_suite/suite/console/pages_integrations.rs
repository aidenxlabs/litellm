//! The integration, guardrail, policy, prompt, MCP and vector store pages against a real gateway
//! process (plan P10 Task 42): the vitest suite in `console/src/pages/integrations.test.tsx`.

use super::pages_common::run_batch;

#[tokio::test(flavor = "multi_thread")]
async fn integration_pages_vitest_suite_passes_against_a_real_gateway() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    run_batch(
        &litellm_test_suite::test_id!(),
        "src/pages/integrations.test.tsx",
        &[
            "logging-and-alerts",
            "guardrails",
            "policies",
            "prompts",
            "mcp-servers",
            "vector-stores",
        ],
        &[
            "pages_integrations::every_kind_and_every_scope_is_offered",
            "pages_integrations::destination_and_vendor_secrets_never_render_or_reload",
            "pages_integrations::forms_are_generated_from_the_integration_kinds_schema_and_show_field_paths_on_422",
            "pages_integrations::a_policy_template_is_listed_by_its_title",
            "pages_integrations::the_servers_of_the_catalog_are_listed_by_their_titles",
            "pages_integrations::a_kind_is_asked_for_before_one_is_chosen",
            "pages_integrations::whom_an_integration_is_for_is_chosen_by_name",
            "mcp_servers::saving_without_static_headers_asks_first_and_names_them",
            "mcp_servers::what_the_gateway_never_changes_is_sent_and_not_offered",
            "tool_policies::a_tool_offers_set_or_replace_by_what_it_has",
            "guardrails::a_driver_is_shown_and_opened_by_its_name",
            "guardrails::an_organization_consent_is_granted_listed_and_withdrawn",
            "guardrails::a_reader_sees_the_consents_and_no_button_to_change_them",
            "guardrails::the_drivers_say_which_data_they_need",
            "alert_detectors::the_settings_of_an_organization_are_saved_for_that_organization",
        ],
    )
    .await;
}
