//! The console shell against a real gateway process (plan P10 Task 36; D13): the vitest suite in
//! `console/src/shell` signs in over real HTTP as seeded principals.

use litellm_test_suite::console::{ensure_installed, run_vitest};

use super::gateway_seed::seed;
use super::pages_common::run_batch;
use crate::server::Fixture;
use crate::server::p6_wiring::with_master_key;

const CASES: [&str; 50] = [
    "nav_hides_items_without_permission_but_the_server_still_returns_403",
    "brand_logo_and_banner_from_the_ui_config_render_as_an_image_url_and_as_text",
    "brand_theme_and_favicon_apply_to_the_document_and_clear_when_unset",
    "nav_visibility_lists_only_the_named_pages_to_a_caller_without_ui_settings_write",
    "nav_lists_the_personal_and_the_management_pages_in_two_groups",
    "page_access_closes_unlisted_pages_in_the_console_but_the_server_still_decides_each_call",
    "page_lists_come_with_the_signed_in_caller_and_never_with_the_public_ui_config",
    "unreadable_page_lists_open_no_page_and_list_nothing",
    "landing_goes_to_the_first_page_page_access_opens_when_the_preferred_one_is_closed",
    "landing_shows_the_closed_notice_only_when_page_access_opens_no_page_the_caller_may_use",
    "tenant_text_renders_as_text_not_markup",
    "csrf_header_is_sent_on_unsafe_requests_and_never_on_get",
    "data_plane_calls_omit_credentials_and_use_bearer",
    "unauthorized_redirects_to_login_with_a_same_origin_return_to",
    "off_origin_return_to_is_ignored",
    "if_match_comes_from_the_last_etag_and_a_conflict_prompts_a_reload",
    "rate_limited_shows_retry_after_and_does_not_retry_unsafe_requests",
    "axe_has_no_serious_or_critical_violations_on_the_shell",
    "keyboard_navigation_reaches_the_skip_link_nav_and_main",
    "focus_returns_to_the_trigger_when_a_dialog_closes",
    "missing_i18n_key_fails_the_test",
    "legacy_bookmarks_redirect",
    "nav_groups_hold_every_listed_page_exactly_once",
    "nav_pages_have_a_drawing_each_before_their_name",
    "nav_shows_every_group_and_scrolls_to_the_open_page",
    "page_title_follows_the_name_of_its_group",
    "the_group_column_lists_the_pages_of_the_open_page",
    "nav_search_lists_matching_pages_of_the_caller_only",
    "search_finds_settings_teams_and_keys",
    "search_finds_no_section_the_gateway_refuses_the_caller",
    "search_asks_only_for_what_may_be_read",
    "search_shows_the_rest_when_a_part_fails",
    "search_keeps_the_entry_the_reader_is_at",
    "search_sends_the_start_of_a_pasted_key_only",
    "slash_opens_the_search_but_not_while_typing",
    "account_area_shows_the_role_and_user_id_and_signs_out",
    "the_account_menu_names_the_role_and_signs_out",
    "the_menu_keeps_the_focus_and_gives_it_back",
    "arrows_move_through_the_menu",
    "a_favourite_is_kept_for_its_reader",
    "recent_pages_list_the_last_four",
    "the_menu_offers_a_key_only_to_who_may_make_one",
    "the_gateway_banner_is_inside_main",
    "refusals_show_at_the_level_of_what_went_wrong",
    "refusals_name_their_fields_in_whatever_form_the_gateway_lists_them",
    "side_panel_takes_the_focus_and_gives_it_back",
    "row_menu_moves_with_the_arrow_keys_and_closes_with_escape",
    "a_row_menu_stays_until_its_button_is_scrolled_away",
    "escape_closes_only_the_topmost_of_a_dialog_a_menu_and_the_panel",
    "side_panel_that_holds_a_secret_ignores_escape_and_says_why",
];

#[tokio::test(flavor = "multi_thread")]
async fn shell_vitest_suite_passes_against_a_real_gateway() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    if !ensure_installed(&litellm_test_suite::test_id!()).unwrap() {
        return;
    }
    let fx = Fixture::new("console_shell");
    let server = fx.spawn("console_shell", &with_master_key(&fx), &[]);
    server.wait_ready(crate::server::STARTUP).await.unwrap();
    let seed = seed(&fx, &server).await;
    let report = tokio::task::spawn_blocking(move || {
        run_vitest(
            "src/shell/shell.test.tsx",
            &[("LITELLM_CONSOLE_SEED", seed.as_str())],
        )
        .unwrap()
    })
    .await
    .unwrap();
    assert_eq!(report.failed, 0, "{:#?}", report.failures);
    assert_eq!(report.skipped, 0);
    for case in CASES {
        assert!(
            report.names.iter().any(|name| name == case),
            "{case} did not run: {:?}",
            report.names
        );
    }
}

/// What holds of every page as it is declared: the vitest suite in `console/src/pages/pageRegistry.test.tsx`. The
/// cases named here find a form that was added without its JSON, shows a secret in it, or clears what it does not say.
#[tokio::test(flavor = "multi_thread")]
async fn page_registry_vitest_suite_passes_against_a_real_gateway() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    run_batch(
        &litellm_test_suite::test_id!(),
        "src/pages/pageRegistry.test.tsx",
        &[],
        &[
            "every write form can be written as JSON",
            "whatever else makes something offers JSON too",
            "every secret of a request is covered in its JSON",
            "a form that replaces is filled in first and says what it keeps",
            "every form shows again what it made of itself",
        ],
    )
    .await;
}
