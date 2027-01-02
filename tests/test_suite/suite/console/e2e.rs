//! The console in a real browser (plan P10 Task 45; D13, OD-9): Playwright specs against a real
//! gateway process serving the built console. Without `browser = true`, the installed
//! Chromium, `node` and `npm` a case is skipped in `local` mode (recorded in `skipped.tsv`) and
//! fails in `release` and `record` mode.

use std::sync::OnceLock;

use litellm_test_suite::console::{
    console_dir, ensure_browser_ready, playwright_available, run_playwright,
};
use litellm_test_suite::live::{TestMode, evaluate};

use super::gateway_seed::seed;
use crate::server::p6_wiring::with_master_key;
use crate::server::{Fixture, STARTUP, set};

/// Builds the console once per test process: a build empties `console/dist` before it writes
/// it again, and the gateways of the batches running beside it serve that directory from disk,
/// so another build made their pages miss `index.html` for a moment.
pub(super) fn build_console() {
    static BUILT: OnceLock<Result<(), String>> = OnceLock::new();
    let built = BUILT.get_or_init(|| {
        let build = std::process::Command::new("npm")
            .args(["run", "build"])
            .current_dir(console_dir())
            .output()
            .map_err(|error| error.to_string())?;
        if build.status.success() {
            Ok(())
        } else {
            Err(String::from_utf8_lossy(&build.stderr).into_owned())
        }
    });
    assert!(built.is_ok(), "{built:?}");
}

/// Builds the console and runs the specs named `file` against a gateway that serves it.
async fn run_batch(test: &str, file: &str, expected: &[&str]) {
    if !ensure_browser_ready(test).unwrap() {
        return;
    }
    build_console();
    let fx = Fixture::new(test);
    let mut config = with_master_key(&fx);
    let dist = console_dir().join("dist");
    set(
        &mut config,
        "console.dist_dir",
        toml::Value::String(dist.display().to_string()),
    );
    set(
        &mut config,
        "request_log.policy_refresh",
        toml::Value::String("1s".to_owned()),
    );
    // One spec file walks every page as one caller several times in well under a minute: more than
    // the 600 management reads a caller has per minute.
    set(
        &mut config,
        "admin.rate_limit.read_per_min",
        toml::Value::Integer(100_000),
    );
    let server = fx.spawn(test, &config, &[]);
    server.wait_ready(STARTUP).await.unwrap();
    let seed = seed(&fx, &server).await;
    let file = file.to_owned();
    let report = tokio::task::spawn_blocking(move || {
        run_playwright(&file, &[("LITELLM_CONSOLE_SEED", seed.as_str())]).unwrap()
    })
    .await
    .unwrap();
    assert_eq!(report.failed, 0, "{:#?}", report.failures);
    assert_eq!(report.skipped, 0);
    for case in expected {
        assert!(
            report.names.iter().any(|name| name == case),
            "{case} did not run: {:?}",
            report.names
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn shell() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    run_batch(
        &litellm_test_suite::test_id!(),
        "shell.spec.ts",
        &[
            "cookie_login_sets_csrf_and_survives_reload",
            "csp_violation_count_is_zero",
            "color_contrast_has_no_violations",
            "type_scale_and_buttons_follow_the_design",
            "text_is_set_in_the_font_of_the_console",
            "chart_colors_reach_three_to_one",
            "navigation_sets_the_pages_apart_from_their_groups",
            "the_search_fills_the_bar_on_a_phone",
            "controls_have_the_sizes_of_the_design",
            "controls_tabs_and_cards_have_the_form_of_the_design",
            "sections_of_a_page_are_tabs",
            "what_belongs_together_stands_in_one_row",
            "what_a_phone_shows_has_room_for_its_words",
            "a_long_name_of_a_model_leaves_the_message_box_in_view",
            "a_field_for_a_picture_is_no_wider_than_the_form_above_it",
            "the_column_of_a_group_stands_beside_the_page",
            "narrow_navigation_opens_closes_and_returns_focus",
            "assistant_takes_its_own_room_and_covers_nothing",
        ],
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn session_flow_with_real_cookies() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    run_batch(
        &litellm_test_suite::test_id!(),
        "shell.spec.ts",
        &["session_flow_with_real_cookies"],
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn aria() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    run_batch(
        &litellm_test_suite::test_id!(),
        "aria.spec.ts",
        &["aria_opens_with_the_shortcut_and_reaches_the_playground_key_route"],
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn api_keys_page() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    run_batch(
        &litellm_test_suite::test_id!(),
        "api-keys.spec.ts",
        &[
            "api_key_create_shows_the_secret_once_and_never_after_reload",
            "api_key_rotate_shows_the_new_secret_once",
        ],
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn change_password_page() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    run_batch(
        &litellm_test_suite::test_id!(),
        "change-password.spec.ts",
        &["change_password_with_real_cookies_and_back"],
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn prompts_page() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    run_batch(
        &litellm_test_suite::test_id!(),
        "prompts.spec.ts",
        &["prompt_page_offers_create_to_a_writer_only"],
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn credentials_page() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    run_batch(
        &litellm_test_suite::test_id!(),
        "credentials.spec.ts",
        &[
            "credential_create_shows_no_secret_afterwards",
            "credential_of_azure_ai_foundry_keeps_its_address",
        ],
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn form_controls() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    run_batch(
        &litellm_test_suite::test_id!(),
        "controls.spec.ts",
        &[
            "a_deployment_is_made_of_a_provider_and_a_model_that_are_offered",
            "a_project_is_limited_to_models_and_tools_that_are_chosen",
            "a_limit_policy_is_filled_in_and_edited_field_by_field",
            "an_instant_is_chosen_in_the_time_zone_of_the_reader_and_taken_away_again",
        ],
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn json_view() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    run_batch(
        &litellm_test_suite::test_id!(),
        "json-view.spec.ts",
        &[
            "a_deployment_is_finished_in_json_and_sent_whole",
            "a_secret_stays_covered_in_json",
            "what_belongs_to_the_row_cannot_be_rewritten",
            "a_team_is_edited_in_json",
            "the_limits_of_a_team_are_taken_away_in_json",
            "an_mcp_server_is_edited_in_json",
            "the_members_of_an_access_group_change_one_kind_at_a_time",
            "the_json_view_fits_a_phone",
            "a_destination_and_an_agent_are_made_in_json",
        ],
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn cost_tracking_page() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    run_batch(
        &litellm_test_suite::test_id!(),
        "cost-tracking.spec.ts",
        &["price_override_and_cost_adjustment_edits_are_written_and_the_adjustment_under_if_match"],
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn logs_page() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    run_batch(
        &litellm_test_suite::test_id!(),
        "logs.spec.ts",
        &[
            "request_log_body_view_is_for_the_platform_admin_only",
            "a_request_is_read_on_a_phone",
        ],
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn spend_export_page() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    run_batch(
        &litellm_test_suite::test_id!(),
        "spend-export.spec.ts",
        &["spend_export_create_progress_and_download"],
    )
    .await;
}

#[test]
fn missing_browser_skips_in_local_mode_and_fails_in_release_mode() {
    let missing = [litellm_test_suite::live::BROWSER, "playwright_browsers"];
    let log = std::env::temp_dir().join("console_e2e_skip.tsv");
    assert!(!evaluate(TestMode::Local, "console_e2e::probe", &missing, &log).unwrap());
    assert!(evaluate(TestMode::Release, "console_e2e::probe", &missing, &log).is_err());
    assert!(evaluate(TestMode::Record, "console_e2e::probe", &missing, &log).is_err());
    // The probe the cases use names exactly what is missing, or nothing.
    let names = playwright_available().unwrap();
    assert!(names.iter().all(|n| {
        [
            litellm_test_suite::live::BROWSER,
            "playwright_browsers",
            "node",
            "npm",
        ]
        .contains(n)
    }));
}

/// The case title of a page batch's spec: one per batch, see `console/e2e/support/pages.ts`.
fn batch_case(batch: &str) -> String {
    format!("{batch}_pages_show_every_declared_function_to_the_platform_administrator")
}

#[tokio::test(flavor = "multi_thread")]
async fn top() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    run_batch(
        &litellm_test_suite::test_id!(),
        "top.spec.ts",
        &[&batch_case("top")],
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn tenancy() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    run_batch(
        &litellm_test_suite::test_id!(),
        "tenancy.spec.ts",
        &[&batch_case("tenancy")],
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn admin_panel() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    run_batch(
        &litellm_test_suite::test_id!(),
        "admin-panel.spec.ts",
        &[
            &batch_case("admin_panel"),
            "the_save_bar_covers_no_field",
            "the_answer_to_a_save_is_in_view",
            "a_refused_field_is_shown_whole",
        ],
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn models() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    run_batch(
        &litellm_test_suite::test_id!(),
        "models.spec.ts",
        &[
            &batch_case("models"),
            "a_deployment_takes_the_address_of_its_credential_and_keeps_it",
        ],
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn usage() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    run_batch(
        &litellm_test_suite::test_id!(),
        "usage.spec.ts",
        &[
            &batch_case("usage"),
            "the_spend_overview_fits_its_place",
            "a_day_of_the_chart_is_read_by_touch",
        ],
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn integrations() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    run_batch(
        &litellm_test_suite::test_id!(),
        "integrations.spec.ts",
        &[&batch_case("integrations")],
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn platform() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    run_batch(
        &litellm_test_suite::test_id!(),
        "platform.spec.ts",
        &[&batch_case("platform")],
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn csp_has_zero_violations_on_every_route() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    run_batch(
        &litellm_test_suite::test_id!(),
        "routes.spec.ts",
        &["csp_has_zero_violations_on_every_route"],
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn color_contrast_and_focus_visibility() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    run_batch(
        &litellm_test_suite::test_id!(),
        "routes.spec.ts",
        &["color_contrast_and_focus_visibility"],
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn three_states_for_every_page() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    run_batch(
        &litellm_test_suite::test_id!(),
        "routes.spec.ts",
        &[
            "nobody_is_offered_what_the_gateway_refuses_them",
            "three_states_for_every_page",
        ],
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn phone_layout() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    run_batch(
        &litellm_test_suite::test_id!(),
        "routes.spec.ts",
        &[
            "every_page_fits_a_phone_and_shows_one_primary_action",
            "a_panel_that_covers_the_page_keeps_the_focus",
        ],
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn i18n() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    run_batch(
        &litellm_test_suite::test_id!(),
        "i18n.spec.ts",
        &[
            "switches_language_live_across_login_topbar_and_reload",
            "follows_zh_cn_browser_locale_when_site_default_is_auto_and_fits_mobile",
        ],
    )
    .await;
}
