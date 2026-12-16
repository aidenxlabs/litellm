mod admin;
mod agents;
mod autoroute;
mod chat;
mod configure;
mod configure_commands;
mod credentials;
mod debug;
mod exit_codes;
mod keys;
mod login;
mod login_e2e;
mod models;
mod output;
mod redaction;
mod statusline;
mod surface;
mod tenancy;
mod updown;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Output;

use litellm_cli::store::EnvSource;

/// An environment given as a fixed table.
pub(crate) struct FixedEnv(pub BTreeMap<String, String>);

impl FixedEnv {
    pub fn of(pairs: &[(&str, &str)]) -> FixedEnv {
        FixedEnv(
            pairs
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect(),
        )
    }
}

impl EnvSource for FixedEnv {
    fn var(&self, key: &str) -> Option<String> {
        self.0.get(key).cloned()
    }
}

/// The built `litellm` binary next to the test binary (`cargo build --profile release-fast -p
/// litellm-cli` builds it).
pub(crate) fn cli_binary() -> PathBuf {
    let exe = std::env::current_exe().unwrap();
    let binary = exe
        .parent()
        .and_then(|p| p.parent())
        .unwrap()
        .join("litellm");
    assert!(
        binary.exists(),
        "{} is missing; run `cargo build --profile release-fast -p litellm-cli`",
        binary.display()
    );
    binary
}

/// A scratch home with an unborn config directory (the CLI creates it at 0700).
pub(crate) struct Home {
    pub root: PathBuf,
}

impl Home {
    pub fn new(case: &str) -> Home {
        Home {
            root: litellm_test_suite::dist_dir(case).unwrap(),
        }
    }

    pub fn config_dir(&self) -> PathBuf {
        self.root.join("cfg")
    }

    pub fn home(&self) -> PathBuf {
        self.root.join("home")
    }

    /// Writes `key` to a 0600 file under the scratch root, for `--api-key-file`.
    pub fn api_key_file(&self, key: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt as _;
        let path = self.root.join("api-key");
        std::fs::write(&path, key).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        path
    }
}

/// The binary with a cleared environment (`PATH` and `HOME` only), the scratch config directory
/// through `--config-dir` and, when given, an API key through `--api-key-file`.
pub(crate) fn cli_command(home: &Home, api_key: Option<&str>) -> tokio::process::Command {
    let mut command = tokio::process::Command::new(cli_binary());
    command
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", home.home())
        .arg("--config-dir")
        .arg(home.config_dir());
    if let Some(key) = api_key {
        command.arg("--api-key-file").arg(home.api_key_file(key));
    }
    command
}

/// Runs the binary with exactly this environment plus the given extras.
pub(crate) async fn run_cli(
    home: &Home,
    base_url: &str,
    extra_env: &[(&str, &str)],
    stdin: Option<&str>,
    args: &[&str],
) -> Output {
    run(cli_command(home, None), base_url, extra_env, stdin, args).await
}

/// `run_cli` authenticated with `api_key`, given through `--api-key-file`.
pub(crate) async fn run_cli_with_key(
    home: &Home,
    base_url: &str,
    api_key: &str,
    extra_env: &[(&str, &str)],
    stdin: Option<&str>,
    args: &[&str],
) -> Output {
    run(
        cli_command(home, Some(api_key)),
        base_url,
        extra_env,
        stdin,
        args,
    )
    .await
}

async fn run(
    mut command: tokio::process::Command,
    base_url: &str,
    extra_env: &[(&str, &str)],
    stdin: Option<&str>,
    args: &[&str],
) -> Output {
    use tokio::io::AsyncWriteExt as _;
    command
        .args(["--base-url", base_url, "--output", "json"])
        .args(args)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    for (key, value) in extra_env {
        command.env(key, value);
    }
    let mut child = command.spawn().unwrap();
    let mut input = child.stdin.take().unwrap();
    if let Some(text) = stdin {
        input.write_all(text.as_bytes()).await.unwrap();
    }
    drop(input);
    child.wait_with_output().await.unwrap()
}

pub(crate) fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

pub(crate) fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}
