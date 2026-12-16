use std::time::{Duration, Instant};

use super::{Home, cli_command};
use crate::client::fixture::{Reply, Script};

const ORIGINAL: &str = "{\n  \"theme\": \"dark\",\n  \"env\": {\"MINE\": \"1\"}\n}\n";

fn gateway() -> Reply {
    Reply::json(200, r#"{"items":[],"next_cursor":null}"#)
}

async fn gateway_script() -> Script {
    Script::start(|seen| {
        if seen.method == "POST" {
            Reply::json(201, r#"{"key_id":"k1","secret":"sk-up-key"}"#)
        } else if seen.target.starts_with("/admin/v1/me") {
            Reply::json(200, r#"{"teams":["t1"]}"#)
        } else {
            gateway()
        }
    })
    .await
}

fn up_command(home: &Home, url: &str, args: &[&str]) -> tokio::process::Command {
    let mut command = cli_command(home, Some("admin-key"));
    command
        .args(["--base-url", url, "--output", "json"])
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    command
}

fn settings_path(home: &Home) -> std::path::PathBuf {
    home.home().join(".claude/settings.json")
}

async fn wait_until(what: &str, mut condition: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !condition() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn configured(home: &Home) -> bool {
    std::fs::read_to_string(settings_path(home)).is_ok_and(|t| t.contains("ANTHROPIC_BASE_URL"))
}

fn signal(pid: u32, name: &str) {
    let status = std::process::Command::new("kill")
        .args([&format!("-{name}"), &pid.to_string()])
        .status()
        .unwrap();
    assert!(status.success());
}

fn prepare(case: &str) -> Home {
    let home = Home::new(case);
    std::fs::create_dir_all(settings_path(&home).parent().unwrap()).unwrap();
    std::fs::write(settings_path(&home), ORIGINAL).unwrap();
    home
}

#[tokio::test]
async fn up_restores_settings_on_sigterm_and_sigint() {
    let script = gateway_script().await;
    for (case, name) in [("cli_up_sigterm", "TERM"), ("cli_up_sigint", "INT")] {
        let home = prepare(case);
        let mut child = up_command(&home, script.url().as_str(), &["up"])
            .spawn()
            .unwrap();
        wait_until("up to configure", || configured(&home)).await;
        signal(child.id().unwrap(), name);
        let status = child.wait().await.unwrap();
        assert!(status.success(), "{name}: {status:?}");
        assert_eq!(
            std::fs::read_to_string(settings_path(&home)).unwrap(),
            ORIGINAL,
            "{name}"
        );
        assert!(!home.config_dir().join("up.lock").exists());
    }
}

#[tokio::test]
async fn second_up_is_refused_while_first_is_alive_and_down_refuses_a_live_up() {
    let script = gateway_script().await;
    let home = prepare("cli_up_second");
    let mut first = up_command(&home, script.url().as_str(), &["up"])
        .spawn()
        .unwrap();
    wait_until("up to configure", || configured(&home)).await;
    let second = up_command(&home, script.url().as_str(), &["up"])
        .output()
        .await
        .unwrap();
    assert_eq!(second.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&second.stderr).contains("already running"));
    let down = up_command(&home, script.url().as_str(), &["down"])
        .output()
        .await
        .unwrap();
    assert_eq!(down.status.code(), Some(2));
    assert!(
        configured(&home),
        "down must not touch the files of a live up"
    );
    signal(first.id().unwrap(), "TERM");
    first.wait().await.unwrap();
}

#[tokio::test]
async fn down_recovers_after_sigkill_leaves_residue_and_keeps_later_user_edits() {
    let script = gateway_script().await;
    let home = prepare("cli_up_sigkill");
    let mut child = up_command(&home, script.url().as_str(), &["up"])
        .spawn()
        .unwrap();
    wait_until("up to configure", || configured(&home)).await;
    signal(child.id().unwrap(), "KILL");
    child.wait().await.unwrap();
    assert!(
        home.config_dir().join("up.lock").exists(),
        "a killed up leaves its lock"
    );
    let again = up_command(&home, script.url().as_str(), &["up"])
        .output()
        .await
        .unwrap();
    assert_eq!(again.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&again.stderr).contains("litellm down"));
    // The user adds a key of their own while the residue is there.
    let edited = std::fs::read_to_string(settings_path(&home))
        .unwrap()
        .replace("\"theme\"", "\"added\": true, \"theme\"");
    std::fs::write(settings_path(&home), edited).unwrap();
    let down = up_command(&home, script.url().as_str(), &["down"])
        .output()
        .await
        .unwrap();
    assert!(
        down.status.success(),
        "{}",
        String::from_utf8_lossy(&down.stderr)
    );
    let after = std::fs::read_to_string(settings_path(&home)).unwrap();
    assert!(!after.contains("ANTHROPIC_BASE_URL") && !after.contains("sk-up-key"));
    assert!(after.contains("\"added\": true") || after.contains("\"added\":true"));
    assert!(after.contains("MINE"));
    assert!(!home.config_dir().join("up.lock").exists());
}

/// Changes the value `up` wrote for the gateway URL, as a user editing the file would.
fn repoint_base_url(home: &Home) {
    let mut settings: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(settings_path(home)).unwrap()).unwrap();
    settings["env"]["ANTHROPIC_BASE_URL"] = serde_json::json!("https://mine.example.test");
    std::fs::write(settings_path(home), settings.to_string()).unwrap();
}

#[tokio::test]
async fn down_without_a_record_or_a_lock_has_nothing_to_undo() {
    let script = gateway_script().await;
    let home = prepare("cli_down_nothing");
    let down = up_command(&home, script.url().as_str(), &["down"])
        .output()
        .await
        .unwrap();
    assert!(
        down.status.success(),
        "{}",
        String::from_utf8_lossy(&down.stderr)
    );
    assert!(String::from_utf8_lossy(&down.stderr).contains("Nothing to undo."));
    assert_eq!(
        std::fs::read_to_string(settings_path(&home)).unwrap(),
        ORIGINAL
    );
}

#[tokio::test]
async fn up_on_settings_that_are_not_json_fails_and_releases_its_lock() {
    let script = gateway_script().await;
    let home = prepare("cli_up_invalid_settings");
    std::fs::write(settings_path(&home), "{not json").unwrap();
    let up = up_command(&home, script.url().as_str(), &["up"])
        .output()
        .await
        .unwrap();
    assert_eq!(
        up.status.code(),
        Some(1),
        "{}",
        String::from_utf8_lossy(&up.stderr)
    );
    assert_eq!(
        std::fs::read_to_string(settings_path(&home)).unwrap(),
        "{not json"
    );
    assert!(!home.config_dir().join("up.lock").exists());
    assert!(!home.config_dir().join("undo/up.json").exists());
}

#[tokio::test]
async fn a_key_the_user_changed_while_up_ran_is_kept_on_exit() {
    let script = gateway_script().await;
    let home = prepare("cli_up_kept");
    let child = up_command(&home, script.url().as_str(), &["up"])
        .spawn()
        .unwrap();
    wait_until("up to configure", || configured(&home)).await;
    repoint_base_url(&home);
    signal(child.id().unwrap(), "TERM");
    let output = child.wait_with_output().await.unwrap();
    let err = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{err}");
    assert!(err.contains("it was changed while `up` ran"), "{err}");
    let after = std::fs::read_to_string(settings_path(&home)).unwrap();
    assert!(after.contains("https://mine.example.test"), "{after}");
    assert!(!after.contains("sk-up-key"), "{after}");
    assert!(!home.config_dir().join("up.lock").exists());
}

#[tokio::test]
async fn down_after_a_kill_keeps_a_key_the_user_changed() {
    let script = gateway_script().await;
    let home = prepare("cli_down_kept");
    let mut child = up_command(&home, script.url().as_str(), &["up"])
        .spawn()
        .unwrap();
    wait_until("up to configure", || configured(&home)).await;
    signal(child.id().unwrap(), "KILL");
    child.wait().await.unwrap();
    repoint_base_url(&home);
    let down = up_command(&home, script.url().as_str(), &["down"])
        .output()
        .await
        .unwrap();
    let err = String::from_utf8_lossy(&down.stderr);
    assert!(down.status.success(), "{err}");
    assert!(err.contains("it was changed after `up` wrote it"), "{err}");
    let after = std::fs::read_to_string(settings_path(&home)).unwrap();
    assert!(after.contains("https://mine.example.test"), "{after}");
    assert!(
        !after.contains("sk-up-key") && after.contains("MINE"),
        "{after}"
    );
    assert!(!home.config_dir().join("up.lock").exists());
}
