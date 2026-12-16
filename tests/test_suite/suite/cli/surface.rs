use std::collections::BTreeSet;

use clap::{Command, CommandFactory as _, ValueHint};
use litellm_cli::cmd::Cli;

/// The options that may take a value although their name sounds like a secret: each names a file
/// that holds the secret, never the secret itself.
const SECRET_FILE_OPTIONS: [&str; 1] = ["api_key_file"];

fn all_args(command: &Command, out: &mut Vec<(String, String, bool, ValueHint)>) {
    for arg in command.get_arguments() {
        out.push((
            arg.get_id().to_string(),
            arg.get_long().unwrap_or_default().to_owned(),
            arg.get_action().takes_values(),
            arg.get_value_hint(),
        ));
    }
    for sub in command.get_subcommands() {
        all_args(sub, out);
    }
}

#[test]
fn no_option_accepts_a_secret_value_on_the_command_line() {
    let mut args = Vec::new();
    all_args(&Cli::command(), &mut args);
    for (id, long, takes_value, hint) in &args {
        let name = format!("{id} {long}");
        let secretish = ["token", "password", "api_key", "api-key", "secret"]
            .iter()
            .any(|word| name.contains(word));
        if SECRET_FILE_OPTIONS.contains(&id.as_str()) {
            assert_eq!(*hint, ValueHint::FilePath, "`{name}` takes a file path");
        } else if secretish {
            assert!(!takes_value, "`{name}` takes a value from the command line");
        }
    }
    let stdin_switch = args
        .iter()
        .find(|(id, ..)| id == "api_key_stdin")
        .expect("--api-key-stdin exists");
    assert!(!stdin_switch.2, "--api-key-stdin is a switch");
    assert!(
        args.iter().any(|(id, ..)| id == "api_key_file"),
        "--api-key-file exists"
    );
}

#[test]
fn no_insecure_option_exists() {
    let mut args = Vec::new();
    all_args(&Cli::command(), &mut args);
    for (id, long, ..) in &args {
        let name = format!("{id} {long}");
        for word in [
            "insecure",
            "no-verify",
            "no_verify",
            "skip-verify",
            "skip_verify",
        ] {
            assert!(
                !name.contains(word),
                "`{name}` looks like a way to turn TLS off"
            );
        }
    }
}

#[test]
fn argv0_lite_behaves_like_litellm() {
    use clap::Parser as _;
    let parse = |program: &str| {
        format!(
            "{:?}",
            Cli::try_parse_from([program, "whoami"]).unwrap().command
        )
    };
    let as_lite = parse("lite");
    let as_litellm = parse("litellm");
    assert_eq!(as_lite, as_litellm);
    assert_eq!(Cli::command().get_name(), "litellm");
}

// The design's command tree (8.27.1). `autoroute start` and `stop` are not part of it (the gateway
// runs the router). Changing the list fails this test.
const DESIGN_COMMANDS: [&str; 27] = [
    "login",
    "logout",
    "whoami",
    "auth",
    "config",
    "keys",
    "models",
    "model-groups",
    "teams",
    "users",
    "orgs",
    "credentials",
    "http",
    "chat",
    "claude",
    "codex",
    "opencode",
    "pi",
    "configure",
    "reconfigure",
    "unconfigure",
    "up",
    "down",
    "statusline",
    "debug",
    "admin",
    "autoroute",
];

#[test]
fn command_tree_matches_design_8_27_1() {
    let implemented: BTreeSet<String> = Cli::command()
        .get_subcommands()
        .map(|c| c.get_name().to_owned())
        .filter(|name| name != "help")
        .collect();
    let design: BTreeSet<String> = DESIGN_COMMANDS
        .iter()
        .chain(&["completion"])
        .map(|s| (*s).to_owned())
        .collect();
    let missing: BTreeSet<String> = design.difference(&implemented).cloned().collect();
    assert!(
        missing.is_empty(),
        "the design lists commands that are not implemented: {missing:?}"
    );
    assert!(
        implemented.is_subset(&design),
        "a command is not in the design tree"
    );
}

#[test]
fn cli_dependency_graph_has_no_aws_lc() {
    let out = std::process::Command::new("cargo")
        .args(["tree", "--offline", "-p", "litellm-cli", "-i", "aws-lc-sys"])
        .current_dir(litellm_test_suite::workspace_root())
        .output()
        .unwrap();
    assert!(
        String::from_utf8_lossy(&out.stdout).trim().is_empty(),
        "litellm-cli pulls in aws-lc-sys:\n{}",
        String::from_utf8_lossy(&out.stdout)
    );
}

#[test]
fn scripts_are_generated_for_every_supported_shell_and_contain_registered_commands() {
    use clap_complete::Shell;
    for shell in [
        Shell::Bash,
        Shell::Zsh,
        Shell::Fish,
        Shell::PowerShell,
        Shell::Elvish,
    ] {
        let mut out = Vec::new();
        litellm_cli::cmd::completion::write(shell, &mut out);
        let script = String::from_utf8(out).unwrap();
        for command in [
            "login",
            "keys",
            "model-groups",
            "statusline",
            "autoroute",
            "completion",
            "chat",
        ] {
            assert!(script.contains(command), "{shell} script lacks `{command}`");
        }
    }
}

#[tokio::test]
async fn completion_and_help_print_without_reading_a_profile() {
    let home = super::Home::new("cli_surface_completion");
    let completion = super::run_cli(
        &home,
        "http://127.0.0.1:1",
        &[],
        None,
        &["completion", "bash"],
    )
    .await;
    assert!(
        completion.status.success(),
        "{}",
        super::stderr(&completion)
    );
    assert!(super::stdout(&completion).contains("litellm"));
    assert!(
        !home.config_dir().exists(),
        "a completion script needs no config directory"
    );
    let help = super::run_cli(&home, "http://127.0.0.1:1", &[], None, &["--help"]).await;
    assert_eq!(help.status.code(), Some(0), "{}", super::stderr(&help));
    assert!(super::stdout(&help).contains("Command line for the LiteLLM gateway"));
}

#[tokio::test]
async fn unusable_global_options_are_usage_errors() {
    use std::os::unix::fs::PermissionsExt as _;
    let home = super::Home::new("cli_surface_unusable_options");

    // No --base-url and no profile URL.
    let no_url = super::cli_command(&home, Some("admin-key"))
        .arg("whoami")
        .output()
        .await
        .unwrap();
    assert_eq!(no_url.status.code(), Some(2), "{}", super::stderr(&no_url));
    assert!(super::stderr(&no_url).contains("no gateway URL"));

    // A private key file that is not text.
    let key_file = home.root.join("binary-key");
    std::fs::write(&key_file, [0xff_u8, 0xfe, 0x00]).unwrap();
    std::fs::set_permissions(&key_file, std::fs::Permissions::from_mode(0o600)).unwrap();
    let unreadable = super::cli_command(&home, None)
        .arg("--api-key-file")
        .arg(&key_file)
        .args(["--base-url", "http://127.0.0.1:1", "whoami"])
        .output()
        .await
        .unwrap();
    assert_eq!(
        unreadable.status.code(),
        Some(2),
        "{}",
        super::stderr(&unreadable)
    );
    assert!(super::stderr(&unreadable).contains("cannot read the --api-key-file"));

    // A CA bundle that is not there.
    let missing = home.root.join("missing-ca.pem");
    let no_bundle = super::run_cli_with_key(
        &home,
        "http://127.0.0.1:1",
        "admin-key",
        &[],
        None,
        &["--ca-bundle", missing.to_str().unwrap(), "whoami"],
    )
    .await;
    assert_eq!(
        no_bundle.status.code(),
        Some(2),
        "{}",
        super::stderr(&no_bundle)
    );
    assert!(super::stderr(&no_bundle).contains("cannot read the CA bundle"));
}

#[tokio::test]
async fn a_ca_bundle_given_on_the_command_line_is_trusted() {
    let server = crate::client::fixture::TlsServer::start().await;
    let home = super::Home::new("cli_surface_ca_bundle");
    let bundle = home.root.join("ca.pem");
    std::fs::write(&bundle, &server.ca_pem).unwrap();
    let output = super::run_cli_with_key(
        &home,
        server.url().as_str(),
        "admin-key",
        &[],
        None,
        &[
            "--ca-bundle",
            bundle.to_str().unwrap(),
            "http",
            "GET",
            "/admin/v1/me",
        ],
    )
    .await;
    assert!(output.status.success(), "{}", super::stderr(&output));
    let answer: serde_json::Value = serde_json::from_str(&super::stdout(&output)).unwrap();
    assert_eq!(answer, serde_json::json!({"ok": true}));

    let untrusted = super::run_cli_with_key(
        &home,
        server.url().as_str(),
        "admin-key",
        &[],
        None,
        &["http", "GET", "/admin/v1/me"],
    )
    .await;
    assert!(
        !untrusted.status.success(),
        "the self-signed gateway is refused without the bundle"
    );
}
