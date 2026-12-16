//! The test settings file (ruling 248): one parser for the suite and `xtask`, an absent file
//! reads as "nothing set", anything else that is wrong fails closed, and an error never shows a
//! value.

use std::path::{Path, PathBuf};

use ::xtask::XtaskError;
use ::xtask::db::{
    DbKind, DrillSettings, ServiceSettings, TEST_SETTINGS_PATH, TestMode, TestSettings,
    target_from_settings,
};
use litellm_test_suite::{dist_dir, workspace_root};

fn settings_file(case: &str, text: &str) -> PathBuf {
    let path = dist_dir(case).unwrap().join("test-env.toml");
    std::fs::write(&path, text).unwrap();
    path
}

fn load_error(case: &str, text: &str) -> String {
    match TestSettings::load(&settings_file(case, text)) {
        Err(XtaskError::TestSettings { message, .. }) => message,
        other => panic!("expected a settings error: {other:?}"),
    }
}

#[test]
fn an_absent_settings_file_is_local_mode_with_nothing_set() {
    let absent = dist_dir("test_settings_absent")
        .unwrap()
        .join("test-env.toml");
    assert_eq!(
        TestSettings::load(&absent).unwrap(),
        TestSettings::default()
    );
    assert_eq!(TestSettings::default().mode, TestMode::Local);
    assert!(!TestSettings::default().network && !TestSettings::default().browser);
}

#[test]
fn every_key_of_the_settings_file_is_read() {
    let path = settings_file(
        "test_settings_full",
        "mode = \"record\"\nnetwork = true\nbrowser = true\n\n[services]\n\
         pg_admin_url = \"postgres:///t?host=/tmp\"\nredis_url = \"redis://127.0.0.1:6379\"\n\n\
         [drills]\npg_client_bin_dir = \"/opt/pg16/bin\"\n\n\
         [live]\nLITELLM_TEST_OPENAI_API_KEY = \"\"\nLITELLM_TEST_REDIS_CLUSTER_URLS = \"redis://a,redis://b\"\n",
    );
    let settings = TestSettings::load(&path).unwrap();
    assert_eq!(
        settings,
        TestSettings {
            mode: TestMode::Record,
            network: true,
            browser: true,
            services: ServiceSettings {
                pg_admin_url: Some("postgres:///t?host=/tmp".to_owned()),
                redis_url: Some("redis://127.0.0.1:6379".to_owned()),
            },
            drills: DrillSettings {
                pg_client_bin_dir: Some(PathBuf::from("/opt/pg16/bin")),
            },
            live: [
                ("LITELLM_TEST_OPENAI_API_KEY", ""),
                ("LITELLM_TEST_REDIS_CLUSTER_URLS", "redis://a,redis://b"),
            ]
            .into_iter()
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .collect(),
        }
    );
}

#[test]
fn the_committed_template_parses_to_the_defaults() {
    let template = workspace_root().join("tests/test_suite/test-env.example.toml");
    assert!(template.is_file(), "{}", template.display());
    let settings = TestSettings::load(&template).unwrap();
    assert_eq!(settings.mode, TestMode::Local);
    assert!(!settings.network && !settings.browser);
    assert!(settings.live.is_empty());
}

#[test]
fn the_machine_settings_file_is_not_committed() {
    let ignored = std::process::Command::new("git")
        .arg("-C")
        .arg(workspace_root())
        .args(["check-ignore", "-q", TEST_SETTINGS_PATH])
        .status()
        .unwrap();
    assert!(
        ignored.success(),
        "{TEST_SETTINGS_PATH} must be ignored by git"
    );
}

#[test]
fn an_unknown_key_fails_closed_naming_the_line() {
    let message = load_error(
        "test_settings_unknown",
        "network = false\n\n[services]\nredis = \"redis://u:s3cret-pw@h\"\n",
    );
    assert!(message.starts_with("line "), "{message}");
    assert!(message.contains("unknown field `redis`"), "{message}");
    assert!(!message.contains("s3cret-pw"), "{message}");
}

#[test]
fn a_refused_value_is_never_shown() {
    for (case, text, value) in [
        (
            "test_settings_type",
            "network = \"sk-live-91c2\"\n",
            "sk-live-91c2",
        ),
        (
            "test_settings_live_type",
            "[live]\nKEY = 918273645\n",
            "918273645",
        ),
        ("test_settings_mode", "mode = \"relase\"\n", "relase"),
    ] {
        let message = load_error(case, text);
        assert!(message.starts_with("line "), "{message}");
        assert!(!message.contains(value), "{message}");
    }
}

#[test]
fn a_live_name_that_is_not_an_upper_case_setting_name_fails_closed() {
    for name in ["lower_case", "network", "9LIVES", "HAS-DASH"] {
        let message = load_error(
            "test_settings_live_name",
            &format!("[live]\n\"{name}\" = \"x\"\n"),
        );
        assert!(message.contains(&format!("`{name}`")), "{message}");
    }
}

#[test]
fn an_unreadable_settings_file_is_an_error_not_unset() {
    let dir = dist_dir("test_settings_unreadable").unwrap();
    let path = dir.join("test-env.toml");
    std::fs::create_dir(&path).unwrap();
    assert!(matches!(
        TestSettings::load(&path),
        Err(XtaskError::TestSettings { .. })
    ));
}

fn workspace_with(case: &str, settings: Option<&str>) -> PathBuf {
    let root = dist_dir(case).unwrap();
    if let Some(text) = settings {
        let file = root.join(TEST_SETTINGS_PATH);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }
    root
}

#[test]
fn xtask_databases_are_reached_through_the_same_settings_file() {
    let root = workspace_with(
        "test_settings_xtask_db",
        Some("[services]\npg_admin_url = \"postgres:///litellm_rust_test?host=/tmp\"\n"),
    );
    let target = target_from_settings(&root, &DbKind::Dev).unwrap();
    assert_eq!(target.admin_url.path(), "/litellm_rust_test");
    assert!(target.name.ends_with("_dev"), "{}", target.name);

    let unset = workspace_with("test_settings_xtask_db_unset", None);
    assert!(matches!(
        target_from_settings(&unset, &DbKind::Dev),
        Err(XtaskError::MissingSetting("services.pg_admin_url"))
    ));
    let bad = workspace_with("test_settings_xtask_db_bad", Some("[services]\npg = 1\n"));
    assert!(matches!(
        target_from_settings(&bad, &DbKind::Template),
        Err(XtaskError::TestSettings { .. })
    ));
}

#[test]
fn the_settings_path_is_the_machine_file_outside_a_strict_run() {
    let exe = std::env::current_exe().unwrap();
    let run = litellm_test_suite::env::run_settings_path(&exe).unwrap();
    let path = litellm_test_suite::env::settings_path().unwrap();
    if run.exists() {
        assert_eq!(path, run);
    } else {
        assert_eq!(path, workspace_root().join(TEST_SETTINGS_PATH));
    }
    assert!(Path::new(&path).is_absolute());
}
