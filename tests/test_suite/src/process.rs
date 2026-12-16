//! Child-process helpers for crash-point tests (plan D10): reading a child's stdout until it
//! announces the point it stopped at.

use std::io::{BufRead, BufReader};
use std::process::ChildStdout;
use std::time::Duration;

use crate::SupportError;

/// Marks the re-executed child of a test started by [`relay_to_child`].
const CHILD_VAR: &str = "LGWTEST_RELAY_CHILD";
const RELAY_TIMEOUT: Duration = Duration::from_secs(300);

/// Whether this process is the child run [`relay_to_child`] started.
pub fn is_relay_child() -> bool {
    std::env::var_os(CHILD_VAR).is_some()
}

/// Runs the libtest case `test` (its full id) again in a child of this test executable whose
/// environment also holds `vars`, and fails unless the child passed exactly that case. For the
/// live cases whose product wiring takes a bootstrap credential from `secret://env/<VAR>`
/// (design §8.13): the test reads the value from its `[live]` settings, never from the
/// environment, and the value reaches the product only in the child's environment (ruling 248;
/// setting it in this process would need unsafe code and would leak into the other tests).
pub async fn relay_to_child(test: &str, vars: &[(&str, &str)]) -> Result<(), SupportError> {
    let mut child = tokio::process::Command::new(std::env::current_exe()?);
    child
        .args([test, "--exact", "--nocapture"])
        .env(CHILD_VAR, "1")
        .kill_on_drop(true);
    for (name, value) in vars {
        child.env(name, value);
    }
    let out = tokio::time::timeout(RELAY_TIMEOUT, child.output())
        .await
        .map_err(|_| SupportError::Timeout(format!("child run of {test}")))??;
    let stdout = String::from_utf8_lossy(&out.stdout);
    if out.status.success() && stdout.contains("1 passed") {
        Ok(())
    } else {
        Err(SupportError::Command(format!(
            "child run of {test} failed ({}): {stdout}",
            out.status
        )))
    }
}

/// Reads lines from `stdout` until one starts with `prefix`, for at most `timeout`. Returns every
/// line read (the matching one last) and the reader for later lines. The read runs on a blocking
/// thread; on a timeout that thread ends when the child's stdout closes (the caller kills it).
pub async fn wait_for_line(
    stdout: BufReader<ChildStdout>,
    prefix: &str,
    timeout: Duration,
) -> Result<(Vec<String>, BufReader<ChildStdout>), SupportError> {
    let wanted = prefix.to_owned();
    let read = tokio::task::spawn_blocking(move || read_until(stdout, &wanted));
    match tokio::time::timeout(timeout, read).await {
        Ok(Ok(found)) => found,
        Ok(Err(join)) => Err(SupportError::Command(format!(
            "stdout reader failed: {join}"
        ))),
        Err(_) => Err(SupportError::Timeout(format!(
            "no `{prefix}` line within {timeout:?}"
        ))),
    }
}

fn read_until(
    mut stdout: BufReader<ChildStdout>,
    prefix: &str,
) -> Result<(Vec<String>, BufReader<ChildStdout>), SupportError> {
    let mut lines = Vec::new();
    loop {
        let mut line = String::new();
        if stdout.read_line(&mut line)? == 0 {
            return Err(SupportError::Command(format!(
                "stdout closed before a `{prefix}` line; read {lines:?}"
            )));
        }
        let line = line.trim_end().to_owned();
        let done = line.starts_with(prefix);
        lines.push(line);
        if done {
            return Ok((lines, stdout));
        }
    }
}
