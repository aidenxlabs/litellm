//! The platform feature pages against a real gateway process (plan P10 Task 43): the vitest suite
//! in `console/src/pages/platform.test.tsx`.

use super::pages_common::run_batch;

#[tokio::test(flavor = "multi_thread")]
async fn platform_pages_vitest_suite_passes_against_a_real_gateway() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    run_batch(
        &litellm_test_suite::test_id!(),
        "src/pages/platform.test.tsx",
        &[
            "agents",
            "memory",
            "skills",
            "workflows",
            "search-tools",
            "model-hub-table",
            "telemetry",
            "ui-theme",
            "playground",
        ],
        &[
            "pages_platform::playground_uses_a_short_lived_key_and_never_the_session_cookie",
            "pages_platform::an_agent_is_published_and_withdrawn_at_the_version_that_is_there",
            "pages_platform::who_may_change_a_search_tool_may_test_it",
            "pages_platform::a_field_of_a_model_says_when_there_is_none",
            "pages_platform::the_spend_of_an_agent_asks_for_the_agent",
            "pages_platform::each_part_of_what_a_conversation_can_use_has_its_title",
            "pages_platform::ui_theme_upload_rejects_svg_and_oversize_with_the_server_error_shown",
            "pages_platform::telemetry_and_moyai_nav_hidden_unless_flags_are_on",
            "pages_platform::playground_decisions_and_compliance_reach_the_data_plane_with_the_playground_key",
            "pages_platform::playground_agent_builder_saves_a_definition_the_gateway_judges_and_chats_with_it",
            "pages_platform::playground_realtime_carries_the_key_as_a_subprotocol_and_never_in_the_url",
            "pages_platform::playground_attaches_visible_mcp_servers_and_reads_vector_stores_from_the_live_route",
        ],
    )
    .await;
}
