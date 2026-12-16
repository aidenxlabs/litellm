use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;

use litellm_cli::settings::SettingsError;
use litellm_cli::settings::claude::{ClaudePatch, merge, read_key, unmerge};
use litellm_cli::settings::codex::{CodexPatch, edit, unedit};
use litellm_cli::settings::undo::{BACKUPS_KEPT, UndoRecord, backup};
use litellm_util::secret::SecretValue;

use super::{Home, run_cli_with_key, stderr};
use crate::client::fixture::{Reply, Script};

const FILE: &str = "settings.json";
const NEW_TOKEN: &str = "sk-gateway-key-new";
const OLD_TOKEN: &str = "sk-previous-token-old";

fn patch(statusline: bool) -> ClaudePatch {
    ClaudePatch {
        base_url: "https://gw.example.test".into(),
        token: SecretValue::new(NEW_TOKEN),
        model: None,
        statusline_command: statusline.then(|| "litellm statusline --claude".to_owned()),
    }
}

fn record(touched: Vec<litellm_cli::settings::undo::Touched>) -> UndoRecord {
    UndoRecord {
        file: FILE.into(),
        backup: None,
        touched,
        created_at: 1,
    }
}

fn key_order(text: &str) -> Vec<String> {
    text.lines()
        .filter_map(|line| line.trim().strip_prefix('"'))
        .filter_map(|rest| rest.split('"').next())
        .map(str::to_owned)
        .collect()
}

#[test]
fn json_merge_touches_only_declared_keys_and_preserves_order() {
    let existing = r#"{"zeta": 1, "theme": "dark", "env": {"KEEP": "yes", "ANTHROPIC_BASE_URL": "old"}, "alpha": [1, 2]}"#;
    let (text, touched) = merge(Path::new(FILE), existing, None, &patch(false)).unwrap();
    let order = key_order(&text);
    let position = |name: &str| order.iter().position(|k| k == name).unwrap();
    assert!(position("zeta") < position("theme"));
    assert!(position("theme") < position("env"));
    assert!(position("env") < position("alpha"));
    let url = read_key(Path::new(FILE), &text, &["env", "ANTHROPIC_BASE_URL"])
        .unwrap()
        .unwrap();
    assert_eq!(url, "https://gw.example.test");
    assert_eq!(
        read_key(Path::new(FILE), &text, &["env", "KEEP"])
            .unwrap()
            .unwrap(),
        "yes"
    );
    assert_eq!(
        read_key(Path::new(FILE), &text, &["alpha"])
            .unwrap()
            .unwrap(),
        serde_json::json!([1, 2])
    );
    assert_eq!(touched.len(), 2);
    assert!(
        read_key(Path::new(FILE), &text, &["statusLine"])
            .unwrap()
            .is_none()
    );
}

#[test]
fn invalid_existing_json_aborts_without_a_result() {
    for existing in ["{not json", "[1,2]"] {
        let err = merge(Path::new(FILE), existing, None, &patch(false)).unwrap_err();
        assert!(
            matches!(
                &err,
                SettingsError::Invalid { path, reason }
                    if path == Path::new(FILE) && reason.starts_with("not a JSON object (")
            ),
            "{existing}: {err:?}"
        );
    }
    assert!(merge(Path::new(FILE), "", None, &patch(false)).is_ok());
}

#[test]
fn undo_record_holds_no_secret_and_unconfigure_restores_the_old_token() {
    let existing = format!(r#"{{"env": {{"ANTHROPIC_AUTH_TOKEN": "{OLD_TOKEN}"}}, "mine": true}}"#);
    let (text, touched) = merge(Path::new(FILE), &existing, None, &patch(true)).unwrap();
    let rec = record(touched);
    let serialized = serde_json::to_string(&rec).unwrap();
    assert!(
        !serialized.contains(OLD_TOKEN) && !serialized.contains(NEW_TOKEN),
        "{serialized}"
    );
    let (restored, kept) = unmerge(Path::new(FILE), &text, &rec, &existing).unwrap();
    assert!(kept.is_empty());
    assert_eq!(
        read_key(Path::new(FILE), &restored, &["env", "ANTHROPIC_AUTH_TOKEN"])
            .unwrap()
            .unwrap(),
        OLD_TOKEN
    );
    assert!(
        read_key(Path::new(FILE), &restored, &["env", "ANTHROPIC_BASE_URL"])
            .unwrap()
            .is_none()
    );
    assert!(
        read_key(Path::new(FILE), &restored, &["statusLine"])
            .unwrap()
            .is_none()
    );
    assert_eq!(
        read_key(Path::new(FILE), &restored, &["mine"])
            .unwrap()
            .unwrap(),
        true
    );
}

#[test]
fn unconfigure_keeps_user_edits_made_after_and_restores_the_rest() {
    let existing = r#"{"statusLine": {"type": "command", "command": "old-line"}}"#;
    let (text, touched) = merge(Path::new(FILE), existing, None, &patch(true)).unwrap();
    let rec = record(touched);
    // The user changes the base URL after configuring.
    let edited = text.replace("https://gw.example.test", "https://mine.example.test");
    let (restored, kept) = unmerge(Path::new(FILE), &edited, &rec, existing).unwrap();
    assert_eq!(kept, ["env.ANTHROPIC_BASE_URL"]);
    assert_eq!(
        read_key(Path::new(FILE), &restored, &["env", "ANTHROPIC_BASE_URL"])
            .unwrap()
            .unwrap(),
        "https://mine.example.test"
    );
    // The status line goes back to what it was.
    assert_eq!(
        read_key(Path::new(FILE), &restored, &["statusLine", "command"])
            .unwrap()
            .unwrap(),
        "old-line"
    );
}

#[test]
fn reconfigure_is_idempotent_and_keeps_the_original_values() {
    let existing = r#"{"env": {"ANTHROPIC_BASE_URL": "https://original.example.test"}}"#;
    let (first, touched) = merge(Path::new(FILE), existing, None, &patch(false)).unwrap();
    let rec = record(touched);
    let (second, touched_again) =
        merge(Path::new(FILE), &first, Some(&rec), &patch(false)).unwrap();
    assert_eq!(first, second);
    let rec_again = record(touched_again);
    let (restored, _) = unmerge(Path::new(FILE), &second, &rec_again, existing).unwrap();
    assert_eq!(
        read_key(Path::new(FILE), &restored, &["env", "ANTHROPIC_BASE_URL"])
            .unwrap()
            .unwrap(),
        "https://original.example.test"
    );
}

#[test]
fn backup_keeps_mode_and_older_backups_are_trimmed() {
    let dir = litellm_test_suite::dist_dir("cli_configure_backup").unwrap();
    let file = dir.join("settings.json");
    std::fs::write(&file, "{}").unwrap();
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o640)).unwrap();
    let first = backup(&file, 100).unwrap().unwrap();
    assert_eq!(
        std::fs::metadata(&first).unwrap().permissions().mode() & 0o777,
        0o640
    );
    for stamp in 101..110 {
        backup(&file, stamp).unwrap();
    }
    let backups = std::fs::read_dir(&dir)
        .unwrap()
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().ends_with(".bak"))
        .count();
    assert_eq!(backups, BACKUPS_KEPT);
    assert!(!first.exists(), "the oldest backup is the one removed");
    assert!(backup(&dir.join("absent.json"), 1).unwrap().is_none());
}

const CODEX_EXISTING: &str =
    "# my codex settings\nmodel = \"o3\"\n\n[model_providers.other]\nname = \"Other\" # keep me\n";

fn codex_patch() -> CodexPatch {
    CodexPatch {
        base_url: "https://gw.example.test/v1".into(),
        env_key: "LITELLM_API_KEY".into(),
        stop_hook_command: None,
    }
}

#[test]
fn toml_edit_preserves_comments_and_unrelated_tables() {
    let (text, touched) = edit(CODEX_EXISTING, None, &codex_patch()).unwrap();
    assert!(text.contains("# my codex settings"));
    assert!(text.contains("name = \"Other\" # keep me"));
    assert!(text.contains("model_provider = \"litellm\""));
    assert!(text.contains("[model_providers.litellm]"));
    assert!(
        !text.contains("sk-"),
        "no key is written to the Codex config"
    );
    let rec = record(touched);
    let (restored, kept) = unedit(&text, &rec).unwrap();
    assert!(kept.is_empty());
    assert_eq!(restored.trim_end(), CODEX_EXISTING.trim_end());
}

#[test]
fn codex_unedit_keeps_a_provider_the_user_repointed() {
    let (text, touched) = edit(CODEX_EXISTING, None, &codex_patch()).unwrap();
    let repointed = text.replace("model_provider = \"litellm\"", "model_provider = \"other\"");
    let (restored, kept) = unedit(&repointed, &record(touched)).unwrap();
    assert_eq!(kept, ["model_provider"]);
    assert!(restored.contains("model_provider = \"other\""));
    assert!(!restored.contains("[model_providers.litellm]"));
}

const HOOK_COMMAND: &str = "litellm statusline --codex-hook";

fn codex_patch_with_hook() -> CodexPatch {
    CodexPatch {
        stop_hook_command: Some(HOOK_COMMAND.into()),
        ..codex_patch()
    }
}

#[test]
fn codex_stop_hook_is_written_as_a_command_hook_and_undone_with_the_rest() {
    let (text, touched) = edit(CODEX_EXISTING, None, &codex_patch_with_hook()).unwrap();
    let parsed: toml::Table = toml::from_str(&text).unwrap();
    let command = parsed["hooks"]["Stop"][0]["hooks"][0]["command"]
        .as_str()
        .unwrap();
    assert_eq!(command, HOOK_COMMAND);
    assert_eq!(
        parsed["hooks"]["Stop"][0]["hooks"][0]["type"].as_str(),
        Some("command")
    );
    assert!(text.contains("# my codex settings"));
    let (restored, kept) = unedit(&text, &record(touched)).unwrap();
    assert!(kept.is_empty());
    assert_eq!(restored.trim_end(), CODEX_EXISTING.trim_end());
}

#[test]
fn codex_edit_keeps_the_hooks_the_user_declared() {
    let existing = format!(
        "{CODEX_EXISTING}\n[[hooks.Stop]]\n[[hooks.Stop.hooks]]\ntype = \"command\"\ncommand = \"my-hook\"\n"
    );
    let (text, touched) = edit(&existing, None, &codex_patch_with_hook()).unwrap();
    assert!(
        touched
            .iter()
            .all(|t| t.path.first().map(String::as_str) != Some("hooks")),
        "no hook entry is recorded when the user's own hooks stay"
    );
    assert!(text.contains("command = \"my-hook\""));
    assert!(!text.contains(HOOK_COMMAND));
}

#[test]
fn codex_unedit_keeps_a_stop_hook_the_user_changed_since() {
    let (text, touched) = edit(CODEX_EXISTING, None, &codex_patch_with_hook()).unwrap();
    let changed = text.replace(HOOK_COMMAND, "my-own-line");
    let (restored, kept) = unedit(&changed, &record(touched)).unwrap();
    assert_eq!(kept, ["hooks.Stop"]);
    assert!(restored.contains("my-own-line"));
}

// Design §8.27.1 "Codex Stop hook" through the binary: `configure codex --statusline` writes the
// hook into the Codex config and `unconfigure codex` takes it out again, while a config that
// declares its own hooks keeps them and is told the hook was not added.
#[tokio::test]
async fn configure_codex_statusline_installs_the_stop_hook_and_unconfigure_removes_it_while_user_hooks_stay()
 {
    let script = Script::start(gateway_with_a_team()).await;
    let user_hooks = format!(
        "{CODEX_EXISTING}\n[[hooks.Stop]]\n[[hooks.Stop.hooks]]\ntype = \"command\"\ncommand = \"my-hook\"\n"
    );
    for (case, existing, ours) in [
        ("plain", CODEX_EXISTING.to_owned(), true),
        ("user_hooks", user_hooks, false),
    ] {
        let home = Home::new(&format!("cli_configure_codex_stop_hook_{case}"));
        let dir = home.home().join(".codex");
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("config.toml");
        std::fs::write(&file, &existing).unwrap();
        let configured = run_cli_with_key(
            &home,
            script.url().as_str(),
            "admin-key",
            &[],
            None,
            &["configure", "codex", "--statusline"],
        )
        .await;
        assert_eq!(
            configured.status.code(),
            Some(0),
            "{case}: {}",
            stderr(&configured)
        );
        let text = std::fs::read_to_string(&file).unwrap();
        let parsed: toml::Table = toml::from_str(&text).unwrap();
        let stop = &parsed["hooks"]["Stop"];
        assert_eq!(stop.as_array().map(Vec::len), Some(1), "{case}: {text}");
        let command = stop[0]["hooks"][0]["command"].as_str();
        assert!(text.contains("# my codex settings"), "{case}: {text}");
        if ours {
            assert_eq!(command, Some(HOOK_COMMAND), "{case}: {text}");
            assert_eq!(stop[0]["hooks"][0]["type"].as_str(), Some("command"));
        } else {
            assert_eq!(command, Some("my-hook"), "{case}: {text}");
            assert!(
                stderr(&configured).contains("already declares hooks"),
                "{case}: {}",
                stderr(&configured)
            );
        }
        let undone = run_cli_with_key(
            &home,
            script.url().as_str(),
            "admin-key",
            &[],
            None,
            &["unconfigure", "codex"],
        )
        .await;
        assert_eq!(undone.status.code(), Some(0), "{case}: {}", stderr(&undone));
        let restored = std::fs::read_to_string(&file).unwrap();
        assert_eq!(
            toml::from_str::<toml::Table>(&restored).unwrap(),
            toml::from_str::<toml::Table>(&existing).unwrap(),
            "{case}: {restored}"
        );
        assert!(
            restored.contains("# my codex settings"),
            "{case}: {restored}"
        );
        assert!(!restored.contains(HOOK_COMMAND), "{case}: {restored}");
    }
}

#[test]
fn declares_hooks_sees_every_form_and_ignores_text_that_does_not_parse() {
    use litellm_cli::settings::codex::declares_hooks;
    for text in [
        "[hooks]\n",
        "hooks.Stop = []\n",
        "[[hooks.Stop]]\n[[hooks.Stop.hooks]]\ntype = \"command\"\ncommand = \"x\"\n",
    ] {
        assert!(declares_hooks(text), "{text}");
    }
    assert!(!declares_hooks("model = \"o3\"\n"));
    assert!(!declares_hooks("this is = = not toml"));
}

#[test]
fn statusline_setting_in_claude_settings_is_restored_to_the_previous_value() {
    let previous = serde_json::json!({"type": "command", "command": "old-line", "padding": 2});
    let existing = format!(r#"{{"theme": "dark", "statusLine": {previous}}}"#);
    let (text, touched) = merge(Path::new(FILE), &existing, None, &patch(true)).unwrap();
    let configured = read_key(Path::new(FILE), &text, &["statusLine", "command"])
        .unwrap()
        .unwrap();
    assert_eq!(configured, "litellm statusline --claude");
    let (restored, kept) = unmerge(Path::new(FILE), &text, &record(touched), &existing).unwrap();
    assert!(kept.is_empty());
    assert_eq!(
        read_key(Path::new(FILE), &restored, &["statusLine"])
            .unwrap()
            .unwrap(),
        previous
    );
    assert_eq!(
        read_key(Path::new(FILE), &restored, &["theme"])
            .unwrap()
            .unwrap(),
        "dark"
    );
}

fn gateway_with_a_team() -> impl Fn(&crate::client::fixture::Seen) -> Reply {
    |seen| {
        if seen.method == "POST" {
            Reply::json(
                201,
                r#"{"key_id":"k1","secret":"sk-read-only-key","expires_at":"2099-01-01T00:00:00Z","scopes":["inference"],"replaced_key_ids":[]}"#,
            )
        } else if seen.target.starts_with("/admin/v1/me") {
            Reply::json(200, r#"{"teams":["t1"]}"#)
        } else {
            Reply::json(200, r#"{"items":[],"next_cursor":null}"#)
        }
    }
}

fn entries(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .map(|rows| {
            rows.filter_map(Result::ok)
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    names
}

#[tokio::test]
async fn read_only_target_reports_error_and_changes_nothing() {
    let script = Script::start(gateway_with_a_team()).await;
    for (tool, directory, name, content) in [
        (
            "claude",
            ".claude",
            "settings.json",
            "{\"theme\": \"dark\"}\n",
        ),
        ("codex", ".codex", "config.toml", "model = \"o3\"\n"),
    ] {
        let home = Home::new(&format!("cli_configure_read_only_{tool}"));
        let dir = home.home().join(directory);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join(name);
        std::fs::write(&file, content).unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o444)).unwrap();
        let output = run_cli_with_key(
            &home,
            script.url().as_str(),
            "admin-key",
            &[],
            None,
            &["configure", tool],
        )
        .await;
        assert_eq!(output.status.code(), Some(1), "{tool}: {}", stderr(&output));
        assert!(
            stderr(&output).contains(name),
            "the error names the file: {}",
            stderr(&output)
        );
        assert_eq!(std::fs::read_to_string(&file).unwrap(), content, "{tool}");
        assert_eq!(
            std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o444
        );
        assert_eq!(
            entries(&dir),
            [name],
            "{tool}: no backup was left beside it"
        );
        assert!(
            entries(&home.config_dir().join("undo")).is_empty(),
            "{tool}: no undo record or original copy was left"
        );
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
    }
}

#[test]
fn claude_model_is_written_and_a_file_the_edit_created_is_left_as_an_empty_object() {
    let with_model = ClaudePatch {
        model: Some("router/fast".into()),
        ..patch(false)
    };
    let (text, touched) = merge(Path::new(FILE), "", None, &with_model).unwrap();
    assert_eq!(
        read_key(Path::new(FILE), &text, &["env", "ANTHROPIC_MODEL"])
            .unwrap()
            .unwrap(),
        "router/fast"
    );
    // The file had no text before: the restored document is the empty object, rendered.
    let (restored, kept) = unmerge(Path::new(FILE), &text, &record(touched), "").unwrap();
    assert!(kept.is_empty());
    assert_eq!(restored, "{}\n");
}

#[test]
fn a_secret_the_backup_no_longer_holds_is_removed_on_unconfigure() {
    let existing = format!(r#"{{"env": {{"ANTHROPIC_AUTH_TOKEN": "{OLD_TOKEN}"}}, "mine": true}}"#);
    let (text, touched) = merge(Path::new(FILE), &existing, None, &patch(false)).unwrap();
    let rec = record(touched);
    let (restored, kept) = unmerge(Path::new(FILE), &text, &rec, r#"{"mine": true}"#).unwrap();
    assert!(kept.is_empty());
    assert!(
        read_key(Path::new(FILE), &restored, &["env", "ANTHROPIC_AUTH_TOKEN"])
            .unwrap()
            .is_none()
    );
    assert!(!restored.contains(OLD_TOKEN) && !restored.contains(NEW_TOKEN));
    assert_eq!(
        read_key(Path::new(FILE), &restored, &["mine"])
            .unwrap()
            .unwrap(),
        true
    );
}

#[test]
fn json_doc_edits_of_empty_absent_or_non_object_paths_change_nothing() {
    use litellm_cli::settings::{JsonDoc, key};
    let text = r#"{"env": "flat", "a": 1}"#;
    let mut doc = JsonDoc::parse(Path::new(FILE), text).unwrap();
    let rendered = doc.render().unwrap();
    doc.set(&[], &serde_json::json!(2)).unwrap();
    doc.remove(&[]).unwrap();
    doc.remove(&key(&["missing"])).unwrap();
    doc.remove(&key(&["env", "INNER"])).unwrap();
    assert_eq!(doc.render().unwrap(), rendered);
    assert_eq!(doc.get(&key(&["env"])), Some(serde_json::json!("flat")));
}

#[test]
fn codex_text_that_is_not_toml_is_refused_by_edit_and_unedit() {
    for result in [
        edit("model = = 1", None, &codex_patch()).map(drop),
        unedit("model = = 1", &record(Vec::new())).map(drop),
    ] {
        assert!(
            matches!(
                &result,
                Err(SettingsError::Invalid { path, .. }) if path == Path::new("config.toml")
            ),
            "{result:?}"
        );
    }
}

#[test]
fn codex_previous_provider_is_kept_across_reconfigure_and_put_back_with_the_tables_removed() {
    let existing = "model_provider = \"openai\"\n";
    let (first, touched) = edit(existing, None, &codex_patch()).unwrap();
    assert!(first.contains("model_provider = \"litellm\""));
    let rec = record(touched);
    let (second, touched_again) = edit(&first, Some(&rec), &codex_patch()).unwrap();
    assert_eq!(first, second);
    assert_eq!(rec.touched, touched_again);
    let (restored, kept) = unedit(&second, &record(touched_again)).unwrap();
    assert!(kept.is_empty());
    assert_eq!(restored.trim_end(), existing.trim_end());
}

#[test]
fn codex_unedit_removes_a_provider_the_user_rewrote_as_inline_tables() {
    let (_, touched) = edit("", None, &codex_patch()).unwrap();
    let inline = "model_provider = \"litellm\"\nmodel_providers = { litellm = { name = \"LiteLLM gateway\", base_url = \"https://gw.example.test/v1\", env_key = \"LITELLM_API_KEY\", wire_api = \"responses\" } }\n";
    let (restored, kept) = unedit(inline, &record(touched)).unwrap();
    assert!(kept.is_empty(), "{kept:?}");
    assert!(restored.trim().is_empty(), "{restored}");
}

#[test]
fn undo_records_that_cannot_be_read_or_deleted_are_io_errors() {
    use litellm_cli::settings::undo::{delete, load, record_path};
    let home = Home::new("cli_undo_unreadable");
    let dir = home.config_dir();
    // Deleting a record that is not there is done.
    delete(&dir, "claude").unwrap();
    std::fs::create_dir_all(record_path(&dir, "claude")).unwrap();
    assert!(matches!(
        load(&dir, "claude"),
        Err(SettingsError::Io {
            kind: std::io::ErrorKind::IsADirectory,
            ..
        })
    ));
    assert!(matches!(
        delete(&dir, "claude"),
        Err(SettingsError::Io { .. })
    ));
    assert!(record_path(&dir, "claude").is_dir());
}

#[test]
fn settings_written_to_a_path_without_a_directory_fail_with_an_io_error() {
    let error = litellm_cli::settings::undo::write_settings(Path::new(""), "{}").unwrap_err();
    assert!(matches!(error, SettingsError::Io { .. }), "{error:?}");
}

mod pi_models {
    use std::path::{Path, PathBuf};

    use litellm_cli::settings::SettingsError;
    use litellm_cli::settings::pi::{PiModel, models_json_path, provider_block, restore, sync};
    use serde_json::json;

    use super::super::Home;

    fn block() -> serde_json::Value {
        provider_block(
            "https://gw.example.test/",
            &[PiModel {
                id: "m".into(),
                context_window: Some(200_000),
                max_tokens: Some(8192),
                efforts: Some(vec![
                    "none".into(),
                    "low".into(),
                    "xhigh".into(),
                    "max".into(),
                ]),
            }],
        )
    }

    #[test]
    fn thinking_levels_map_the_efforts_the_model_takes_and_add_the_opt_in_ones() {
        let block = block();
        assert_eq!(block["baseUrl"], "https://gw.example.test/v1");
        let levels = &block["models"][0]["thinkingLevelMap"];
        assert_eq!(levels["off"], "none");
        assert_eq!(levels["low"], "low");
        assert_eq!(levels["minimal"], serde_json::Value::Null);
        assert_eq!(levels["xhigh"], "xhigh");
        assert_eq!(levels["max"], "max");
        assert_eq!(block["models"][0]["reasoning"], true);
    }

    #[test]
    fn models_json_is_under_the_agent_dir_else_under_home() {
        assert_eq!(
            models_json_path(Some("/agent"), Some("/h")),
            Some(PathBuf::from("/agent/models.json"))
        );
        assert_eq!(
            models_json_path(None, Some("/h")),
            Some(PathBuf::from("/h/.pi/agent/models.json"))
        );
        assert_eq!(models_json_path(None, None), None);
    }

    #[test]
    fn providers_that_is_not_an_object_or_an_unreadable_file_is_refused_untouched() {
        let home = Home::new("cli_pi_sync_refusals");
        std::fs::create_dir_all(&home.root).unwrap();
        let path = home.root.join("models.json");
        std::fs::write(&path, r#"{"providers": ["x"]}"#).unwrap();
        let error = sync(&path, &block()).err().unwrap();
        assert!(
            matches!(&error, SettingsError::Invalid { reason, .. } if reason.contains("`providers` is not an object")),
            "{error:?}"
        );
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            r#"{"providers": ["x"]}"#
        );

        let directory = home.root.join("dir-models.json");
        std::fs::create_dir(&directory).unwrap();
        assert!(matches!(
            sync(&directory, &block()),
            Err(SettingsError::Io {
                kind: std::io::ErrorKind::IsADirectory,
                ..
            })
        ));
    }

    #[test]
    fn restore_after_the_file_went_away_is_done_and_a_changed_entry_is_kept() {
        let home = Home::new("cli_pi_restore_edges");
        std::fs::create_dir_all(&home.root).unwrap();
        let path = home.root.join("models.json");

        let synced = sync(&path, &block()).unwrap();
        std::fs::remove_file(&path).unwrap();
        assert!(restore(&synced).unwrap());
        assert!(!path.exists());

        std::fs::write(&path, r#"{"other": 1}"#).unwrap();
        let synced = sync(&path, &block()).unwrap();
        let mut changed: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        changed["providers"]["litellm"]["baseUrl"] = json!("https://mine.example.test/v1");
        std::fs::write(&path, changed.to_string()).unwrap();
        assert!(!restore(&synced).unwrap());
        let after: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(Path::new(&path)).unwrap()).unwrap();
        assert_eq!(
            after["providers"]["litellm"]["baseUrl"],
            "https://mine.example.test/v1"
        );
    }
}
