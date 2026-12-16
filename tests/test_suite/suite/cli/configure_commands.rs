//! `configure`, `reconfigure` and `unconfigure` through the binary: the settings files of
//! Claude Code and Codex are written with an undo record and put back from it.

use std::os::unix::fs::PermissionsExt as _;
use std::path::PathBuf;

use super::{Home, run_cli_with_key, stderr};
use crate::client::fixture::{Reply, Script};

const API_KEY: &str = "admin-key";
const ISSUED_KEY: &str = "sk-configured-key";

async fn gateway() -> Script {
    Script::start(|seen| {
        if seen.method == "POST" {
            Reply::json(
                201,
                &format!(
                    r#"{{"key_id":"k1","secret":"{ISSUED_KEY}","expires_at":"2099-01-01T00:00:00Z","scopes":["inference"],"replaced_key_ids":[]}}"#
                ),
            )
        } else if seen.target.starts_with("/admin/v1/me") {
            Reply::json(200, r#"{"teams":["t1"]}"#)
        } else {
            Reply::json(200, r#"{"items":[],"next_cursor":null}"#)
        }
    })
    .await
}

fn claude_settings(home: &Home) -> PathBuf {
    home.home().join(".claude").join("settings.json")
}

fn undo_record(home: &Home, name: &str) -> PathBuf {
    home.config_dir().join("undo").join(format!("{name}.json"))
}

fn read_json(path: &std::path::Path) -> serde_json::Value {
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

#[tokio::test]
async fn claude_configure_then_reconfigure_then_unconfigure_keeps_a_user_edit() {
    let script = gateway().await;
    let home = Home::new("cli_configure_claude_roundtrip");
    let url = script.url();
    let run = |args: &'static [&'static str]| {
        run_cli_with_key(&home, url.as_str(), API_KEY, &[], None, args)
    };

    let configured = run(&["configure", "claude", "--statusline"]).await;
    assert!(configured.status.success(), "{}", stderr(&configured));
    assert!(stderr(&configured).contains("Claude Code now uses the gateway"));
    let settings = read_json(&claude_settings(&home));
    assert_eq!(settings["env"]["ANTHROPIC_AUTH_TOKEN"], ISSUED_KEY);
    assert_eq!(
        settings["statusLine"]["command"],
        "litellm statusline --claude"
    );
    let record = read_json(&undo_record(&home, "claude"));
    assert_eq!(
        record["backup"],
        serde_json::Value::Null,
        "the file did not exist before"
    );

    let reconfigured = run(&["reconfigure", "claude", "--statusline"]).await;
    assert!(reconfigured.status.success(), "{}", stderr(&reconfigured));
    assert_eq!(
        read_json(&undo_record(&home, "claude"))["created_at"],
        record["created_at"],
        "the record of the first configure is kept"
    );

    let mut edited = read_json(&claude_settings(&home));
    edited["env"]["ANTHROPIC_BASE_URL"] = serde_json::json!("https://mine.example.test");
    std::fs::write(claude_settings(&home), edited.to_string()).unwrap();
    let unconfigured = run(&["unconfigure", "claude"]).await;
    assert!(unconfigured.status.success(), "{}", stderr(&unconfigured));
    assert!(
        stderr(&unconfigured).contains("it was changed after it was configured"),
        "{}",
        stderr(&unconfigured)
    );
    let after = read_json(&claude_settings(&home));
    assert_eq!(
        after["env"]["ANTHROPIC_BASE_URL"],
        "https://mine.example.test"
    );
    assert!(
        after["env"].get("ANTHROPIC_AUTH_TOKEN").is_none(),
        "{after}"
    );
    assert!(after.get("statusLine").is_none(), "{after}");
    assert!(!undo_record(&home, "claude").exists());

    let nothing = run(&["unconfigure", "claude"]).await;
    assert_eq!(nothing.status.code(), Some(2), "{}", stderr(&nothing));
    assert!(stderr(&nothing).contains("there is nothing to undo"));
}

#[tokio::test]
async fn codex_configure_under_codex_home_keeps_declared_hooks_and_unconfigure_puts_it_back() {
    let script = gateway().await;
    let home = Home::new("cli_configure_codex_roundtrip");
    let codex_home = home.root.join("codex-home");
    std::fs::create_dir_all(&codex_home).unwrap();
    let file = codex_home.join("config.toml");
    let original = "model = \"o3\"\n\n[[hooks.Stop]]\n[[hooks.Stop.hooks]]\ntype = \"command\"\ncommand = \"my-hook\"\n";
    std::fs::write(&file, original).unwrap();
    let codex_home_text = codex_home.display().to_string();
    let env = [("CODEX_HOME", codex_home_text.as_str())];

    let configured = run_cli_with_key(
        &home,
        script.url().as_str(),
        API_KEY,
        &env,
        None,
        &["configure", "codex", "--statusline"],
    )
    .await;
    assert!(configured.status.success(), "{}", stderr(&configured));
    let err = stderr(&configured);
    assert!(err.contains("Codex now uses the gateway"), "{err}");
    assert!(
        err.contains("already declares hooks; the Stop hook was not added"),
        "{err}"
    );
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(text.contains("model_provider = \"litellm\""), "{text}");
    assert!(text.contains("command = \"my-hook\""), "{text}");
    assert!(!text.contains("litellm statusline --codex-hook"), "{text}");
    assert!(
        !text.contains(ISSUED_KEY),
        "no key is written to the Codex config"
    );
    let record = read_json(&undo_record(&home, "codex"));
    let original_copy = PathBuf::from(record["backup"].as_str().unwrap());
    assert_eq!(std::fs::read_to_string(&original_copy).unwrap(), original);
    assert!(
        !home.home().join(".codex").exists(),
        "CODEX_HOME is where Codex reads its config"
    );

    // The user points Codex at a provider of their own after the configure.
    std::fs::write(
        &file,
        text.replace("model_provider = \"litellm\"", "model_provider = \"other\""),
    )
    .unwrap();
    let unconfigured = run_cli_with_key(
        &home,
        script.url().as_str(),
        API_KEY,
        &env,
        None,
        &["unconfigure", "codex"],
    )
    .await;
    assert!(unconfigured.status.success(), "{}", stderr(&unconfigured));
    assert!(
        stderr(&unconfigured).contains("kept `model_provider`"),
        "{}",
        stderr(&unconfigured)
    );
    let restored = std::fs::read_to_string(&file).unwrap();
    assert!(
        restored.contains("model_provider = \"other\""),
        "{restored}"
    );
    assert!(
        !restored.contains("[model_providers.litellm]"),
        "{restored}"
    );
    assert!(restored.contains("command = \"my-hook\""), "{restored}");
    assert!(!undo_record(&home, "codex").exists());
    assert!(
        !original_copy.exists(),
        "the kept original goes with the record"
    );
}

#[tokio::test]
async fn claude_settings_that_cannot_be_read_are_an_error() {
    let script = gateway().await;
    let home = Home::new("cli_configure_settings_is_a_directory");
    std::fs::create_dir_all(claude_settings(&home)).unwrap();
    let output = run_cli_with_key(
        &home,
        script.url().as_str(),
        API_KEY,
        &[],
        None,
        &["configure", "claude"],
    )
    .await;
    assert_eq!(output.status.code(), Some(1), "{}", stderr(&output));
    assert!(
        stderr(&output).contains("cannot read"),
        "{}",
        stderr(&output)
    );
    assert!(!undo_record(&home, "claude").exists());
}

#[tokio::test]
async fn a_refused_settings_write_leaves_the_undo_record_as_it_was() {
    let script = gateway().await;
    let home = Home::new("cli_configure_refused_write");
    let claude_dir = home.home().join(".claude");
    std::fs::create_dir_all(&claude_dir).unwrap();
    let url = script.url();
    let configure = |command: &'static str| {
        run_cli_with_key(
            &home,
            url.as_str(),
            API_KEY,
            &[],
            None,
            match command {
                "configure" => &["configure", "claude"][..],
                _ => &["reconfigure", "claude"][..],
            },
        )
    };
    let read_only = || {
        std::fs::set_permissions(&claude_dir, std::fs::Permissions::from_mode(0o500)).unwrap();
    };
    let writable = || {
        std::fs::set_permissions(&claude_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    };

    // First configure: the file cannot be created, so no record is left.
    read_only();
    let refused = configure("configure").await;
    writable();
    assert_eq!(refused.status.code(), Some(1), "{}", stderr(&refused));
    assert!(!undo_record(&home, "claude").exists());
    assert!(!claude_settings(&home).exists());

    // With a record from an earlier configure, a refused write puts that record back.
    let first = configure("configure").await;
    assert!(first.status.success(), "{}", stderr(&first));
    let earlier = std::fs::read_to_string(undo_record(&home, "claude")).unwrap();
    std::fs::remove_file(claude_settings(&home)).unwrap();
    read_only();
    let again = configure("reconfigure").await;
    writable();
    assert_eq!(again.status.code(), Some(1), "{}", stderr(&again));
    assert_eq!(
        std::fs::read_to_string(undo_record(&home, "claude")).unwrap(),
        earlier
    );
    assert!(!claude_settings(&home).exists());
}
