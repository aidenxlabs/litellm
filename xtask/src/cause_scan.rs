//! `xtask cause-scan`: an awaited call under `crates/` whose error is mapped with
//! `map_err(|_| ..)`, discarded with `.ok()` (`.await.ok()`, `.await.ok()?`) or caught by an
//! `Err(_) =>` arm of a `match` on the awaited call drops a store, network or task cause without a
//! log line (reaudit 2026-12-07 S9, ruling 146 C1, audit F7). Such a site maps through a
//! cause-carrying constructor instead (`X::from_cause(&e)`, `litellm_ports::cause::transient(..)`), or is listed in
//! [`CAUSE_ALLOWLIST`] with the reason the cause is not worth a line.
//!
//! Accepted without an entry: an awaited `timeout(..)` or a mapping to a `Timeout` variant (an
//! elapsed timer carries no cause), and a closure that logs with `tracing::` itself.

use std::path::Path;

use crate::XtaskError;
use crate::p8_guards::{SourceFile, collect};

/// The text that marks a cause-dropping mapping; spelled in two halves so this file does not
/// match itself.
const NEEDLE: &str = concat!(".map_err(", "|_|");
/// A discarded error: `.await.ok()` and `.await.ok()?`.
const DISCARD: &str = concat!(".ok", "()");
/// A catch-all error arm.
const ERR_ARM: &str = concat!("Err(", "_) =>");
const MATCH_KEYWORD: &str = "match ";
/// Lines above an `Err(_) =>` arm that may hold the `match` on the awaited call.
const MATCH_LINES: usize = 12;
const AWAITED: &str = ".await";
const SCANNED_ROOT: &str = "crates/";
/// Lines before the mapping that hold its receiver (the awaited call).
const RECEIVER_LINES: usize = 4;
/// Lines from the mapping on that hold its closure body.
const BODY_LINES: usize = 3;
const TIMER: &str = "timeout(";
/// The variant an elapsed timer maps to, when the `timeout(` call is further up than the receiver
/// lines (an async block).
const TIMER_VARIANT: &str = "Timeout";
const LOGS: &str = "tracing::";

/// Sites that keep a cause-free mapping: `(file, text in the receiver lines, reason)`. The text
/// keeps an entry on its site when other lines of the file move.
pub const CAUSE_ALLOWLIST: [(&str, &str, &str); 20] = [
    (
        "crates/api-http/src/admin/extract.rs",
        "to_bytes(",
        "a body read past its limit is answered 413; the client's stream is not a gateway fault",
    ),
    (
        "crates/api-http/src/admin/keys.rs",
        "to_bytes(",
        "a body read past its limit is answered as too large; the client's stream is not a gateway fault",
    ),
    (
        "crates/api-http/src/admin/settings.rs",
        "to_bytes(",
        "a body read past its limit is answered 413; the client's stream is not a gateway fault",
    ),
    (
        "crates/api-http/src/alerting.rs",
        "to_bytes(",
        "a body read past its limit is answered 413; the client's stream is not a gateway fault",
    ),
    (
        "crates/api-http/src/guardrails.rs",
        "to_bytes(",
        "a body read past its limit is answered 413; the client's stream is not a gateway fault",
    ),
    (
        "crates/api-http/src/inference/compliance.rs",
        "to_bytes(",
        "a body read past its limit is answered 413; the client's stream is not a gateway fault",
    ),
    (
        "crates/api-http/src/inference/harness.rs",
        "to_bytes(",
        "a body read past its limit is answered 413; the client's stream is not a gateway fault",
    ),
    (
        "crates/api-http/src/integrations.rs",
        "to_bytes(",
        "a body read past its limit is answered 413; the client's stream is not a gateway fault",
    ),
    (
        "crates/api-http/src/memory.rs",
        "to_bytes(",
        "a body read past its limit is answered 413; the client's stream is not a gateway fault",
    ),
    (
        "crates/api-http/src/scim.rs",
        "to_bytes(",
        "a body read past its limit is answered 413; the client's stream is not a gateway fault",
    ),
    (
        "crates/api-http/src/session.rs",
        "to_bytes(",
        "a body read past its limit is answered 413; the client's stream is not a gateway fault",
    ),
    (
        "crates/api-http/src/ui_plugins.rs",
        "to_bytes(",
        "a body read past its limit is answered 413; the client's stream is not a gateway fault",
    ),
    (
        "crates/api-http/src/workflows.rs",
        "to_bytes(",
        "a body read past its limit is answered 413; the client's stream is not a gateway fault",
    ),
    (
        "crates/api-http/src/mcp/legacy.rs",
        "out.send(item)",
        "the client's connection is gone; a closed channel has no other cause",
    ),
    (
        "crates/app/src/oauth/adapters.rs",
        ".actor(user)",
        "UserActors::actor logged the cause (oauth_user_roles_unavailable) before it answered",
    ),
    (
        "crates/app/src/oauth/adapters.rs",
        "UserActors::actor(self, user)",
        "the UserActor impl delegates to UserActors::actor, which logged the cause (oauth_user_roles_unavailable) before it answered",
    ),
    (
        "crates/app/src/mcp/features.rs",
        ".list(sid)",
        "the subscription store adapter logged the cause through FeatureError::from_cause",
    ),
    (
        "crates/api-http/src/session_summary.rs",
        ".sessions.read(",
        "SessionSummaries::read logged the store cause (session_summary_read_failed) before it answered; SessionSummaryUnavailable holds none",
    ),
    (
        "crates/app/src/oauth/registration.rs",
        ".fetch(FetchScope::Anonymous",
        "the client metadata document is at the client's URL; its fetch failure is a client fault and FetchError holds no detail",
    ),
    (
        "crates/sandbox-runner/src/harness/tool_loop.rs",
        "\"the turn was abandoned\"",
        "the turn's reader left; a closed channel has no other cause",
    ),
];

/// One cause-dropping mapping: the file and its 1-based line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Violation {
    pub path: String,
    pub line: usize,
}

fn awaited(lines: &[&str], index: usize, column: usize) -> bool {
    let Some(before) = lines.get(index).and_then(|line| line.get(..column)) else {
        return false;
    };
    let before = before.trim_end();
    if before.ends_with(AWAITED) {
        return true;
    }
    if !before.trim_start().is_empty() {
        return false;
    }
    lines
        .get(..index)
        .unwrap_or_default()
        .iter()
        .rev()
        .find(|line| !line.trim().is_empty())
        .is_some_and(|line| line.trim_end().ends_with(AWAITED))
}

fn window(lines: &[&str], from: usize, to: usize) -> String {
    let to = to.min(lines.len().saturating_sub(1));
    lines.get(from..=to).unwrap_or_default().join("\n")
}

fn allowlisted(path: &str, receiver: &str) -> bool {
    CAUSE_ALLOWLIST
        .iter()
        .any(|(file, text, _)| *file == path && receiver.contains(text))
}

/// Whether the `Err(_) =>` arm on line `index` belongs to a `match` on an awaited call: a line
/// within `MATCH_LINES` above opens a `match` whose scrutinee is awaited.
fn awaited_match(lines: &[&str], index: usize) -> bool {
    lines
        .get(index.saturating_sub(MATCH_LINES)..index)
        .unwrap_or_default()
        .iter()
        .any(|line| {
            line.find(MATCH_KEYWORD)
                .and_then(|at| line.get(at..))
                .is_some_and(|scrutinee| scrutinee.contains(AWAITED))
        })
}

/// How many lines above line `index` hold the receiver of its cause-dropping form, when it has
/// one.
fn dropped_cause(lines: &[&str], index: usize, line: &str) -> Option<usize> {
    let after_await = |needle: &str| {
        line.find(needle)
            .is_some_and(|column| awaited(lines, index, column))
    };
    if after_await(NEEDLE) || after_await(DISCARD) {
        return Some(RECEIVER_LINES);
    }
    (line.contains(ERR_ARM) && awaited_match(lines, index)).then_some(MATCH_LINES)
}

fn violations_in(file: &SourceFile) -> Vec<Violation> {
    let lines: Vec<&str> = file.content.lines().collect();
    let mut found = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        if line.trim_start().starts_with("//") {
            continue;
        }
        let Some(above) = dropped_cause(&lines, index, line) else {
            continue;
        };
        let receiver = window(&lines, index.saturating_sub(above), index);
        let body = window(&lines, index, index + BODY_LINES);
        let target = window(&lines, index, index + 1);
        if receiver.contains(TIMER)
            || target.contains(TIMER_VARIANT)
            || body.contains(LOGS)
            || allowlisted(&file.path, &receiver)
        {
            continue;
        }
        found.push(Violation {
            path: file.path.clone(),
            line: index + 1,
        });
    }
    found
}

/// Every cause-dropping mapping after an awaited call in the `.rs` files under `crates/`.
pub fn check(files: &[SourceFile]) -> Vec<Violation> {
    files
        .iter()
        .filter(|file| file.path.starts_with(SCANNED_ROOT) && file.path.ends_with(".rs"))
        .flat_map(violations_in)
        .collect()
}

/// [`check`] over the tracked files under `root`.
pub fn run(root: &Path) -> Result<Vec<Violation>, XtaskError> {
    Ok(check(&collect(root)?))
}
