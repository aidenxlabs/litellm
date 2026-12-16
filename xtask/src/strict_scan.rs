use std::path::{Path, PathBuf};

use crate::XtaskError;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScanRule {
    IgnoreAttribute,
    DirectEnvRead,
    DirectSkipFileWrite,
    LiveTestWithoutGate,
    SelectStar,
    RetypedRefusalReason,
    /// `.min(`/`.clamp(` on a line that names a client-derived limit, outside `CLAMP_ALLOWLIST`:
    /// a cap refuses, never clamps (ruling 125).
    ClampedClientValue,
    /// An `_actor` parameter inside an `impl ... *Flows for ...`: an admin service method that
    /// ignores its caller has no authorization check (I76).
    UnusedActorInFlows,
    /// Another copy of `fn actor_orgs`/`fn actor_teams` outside `ACTOR_SCOPE_HELPER_ALLOWLIST`:
    /// the admin reach comes from one helper (visible-scope SSOT).
    ActorScopeHelperCopy,
    /// An `AdminResource` variant that no authz matrix row names.
    AdminResourceWithoutMatrixRow,
    /// A test whose only assertions on a `Result` are `assert!(... .is_err() ...)`-style
    /// predicates: any error passes, a storage failure included (ruling 144, C7).
    IsErrOnlyAssertion,
    /// A code that a `StatusCode` tuple or `RESERVED_CODES` names under `crates` and the
    /// refusal-code registry does not list (ruling 144, C10).
    UnregisteredRefusalCode,
    /// A registered code that no file under `crates` produces any more.
    StaleRefusalCode,
    /// A registered code that no file under `tests/test_suite` names, outside the allowlist.
    UntestedRefusalCode,
    /// A skip call in a test whose id cannot be read, is a literal other than the enclosing
    /// libtest id, or has no `docs/parity/live_debts.toml` row (ruling 144, C6).
    SkipWithoutDebt,
    /// A `sleep(` in a test body outside a deadline or poll loop with no
    /// `// scenario sleep: <reason>` marker on its line (re-audit D19).
    BareSleep,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Violation {
    pub path: PathBuf,
    pub line: usize,
    pub rule: ScanRule,
}

const SCAN_ROOTS: [&str; 2] = ["tests/test_suite", "xtask"];
/// Production roots: scanned for star projections in SQL, direct environment reads, retyped
/// refusal reasons, clamped client limits, unused actors in admin flows and copies of the actor
/// scope helpers; `SCAN_ROOTS` get the test rules.
const SQL_ONLY_ROOTS: [&str; 1] = ["crates"];
/// Macros whose first string literal is SQL checked at compile time; spelled in two halves so
/// this file does not match itself. `true` marks the macros whose first argument is a type.
const SQL_MACROS: [(&str, bool); 3] = [
    (concat!("query", "!("), false),
    (concat!("query_as", "!("), true),
    (concat!("query_scalar", "!("), false),
];
const STAR_PRECEDERS: [&str; 4] = ["SELECT", "DISTINCT", "RETURNING", ","];
const SKIPPED_DIRS: [&str; 3] = ["target", "dist", ".git"];
const IGNORE_NEEDLE: &str = concat!("#[", "ignore");
const ENV_NEEDLES: [&str; 4] = [
    concat!("env::", "var("),
    concat!("env::", "var_os("),
    concat!("env::", "vars("),
    concat!("env::", "vars_os("),
];
const SKIP_FILE_NEEDLE: &str = concat!("skipped", ".tsv");
const LIVE_CALLS: [&str; 2] = ["live::", "live_"];
const LIVE_SUFFIX: &str = "_live";
const SKIP_FILE_ALLOWED: [&str; 4] = [
    "tests/test_suite/src/live.rs",
    "tests/test_suite/suite/harness.rs",
    "xtask/src/parity/cli.rs",
    "xtask/src/release.rs",
];
/// The refusal reasons `Unboundable::refused_under_every_scope` compares as strings (ruling 71).
/// A retyped literal that drifts would admit an unpriced call on a zero bound, so production code
/// names the domain constants. Spelled in two halves so this file does not match itself.
const REFUSAL_REASON_NEEDLES: [&str; 3] = [
    concat!("\"price", "_missing\""),
    concat!("\"price", "_required\""),
    concat!("\"bound", "_required\""),
];

/// Files under `crates` that may spell a refusal reason as a literal: the definitions, and names
/// that share the text but are not a refusal reason.
pub const REFUSAL_REASON_ALLOWLIST: [(&str, &str); 3] = [
    (
        "crates/domain/src/cost/bound.rs",
        "defines the refusal reason constants",
    ),
    (
        "crates/app/src/alerting/detectors_spend.rs",
        "alert kind for settlements that reported unpriced meters",
    ),
    (
        "crates/infra-postgres/src/billing/settle.rs",
        "evidence key of the meters a settlement reported unpriced",
    ),
];

const CLAMP_CALLS: [&str; 2] = [".min(", ".clamp("];
/// Words that mark a line as handling a limit the client may have set (reaudit 2026-12-06c
/// appendix A); `max_turn` also covers `max_turn_secs`.
const CLIENT_LIMIT_NEEDLES: [&str; 15] = [
    "asked",
    "body.",
    "request.",
    "req.",
    "input.",
    "budget",
    "timeout_secs",
    "max_turn",
    "top_k",
    "top_n",
    "limit",
    "count",
    "max_results",
    "maxOutputTokens",
    "max_tokens",
];

/// Clamps under `crates` that the scan accepts: `(file, text on the line, reason)`. The text
/// keeps an entry on its line when other lines of the file move. Each reason says why the value
/// is not a client limit lowered in silence (reaudit 2026-12-06c appendix A, OK rows).
pub const CLAMP_ALLOWLIST: [(&str, &str, &str); 27] = [
    (
        "crates/api-http/src/inbound.rs",
        "limit.max_bytes.min(length)",
        "a declared Content-Length above the maximum is refused first; this only picks the read bound",
    ),
    (
        "crates/app/src/bridge/b1.rs",
        "budget.min(max_tokens - 1)",
        "the effort-table budget of a reasoning_effort tier is a server value; a budget the client states at or above max_tokens is refused (ruling 125)",
    ),
    (
        "crates/app/src/identity/scim.rs",
        "query.count.unwrap_or(DEFAULT_PAGE).clamp(0, MAX_PAGE)",
        "SCIM `count` is truncated by the server (RFC 7644 3.4.2.4), the pagination exception of design 5227",
    ),
    (
        "crates/app/src/inference/audio.rs",
        "body.saturating_add(size).min(data.len())",
        "index arithmetic inside an audio container",
    ),
    (
        "crates/app/src/inference/controls.rs",
        "(*count).min(max_retries)",
        "operator retry counts narrowed to the accepted num_retries; a wider num_retries is refused in domain controls",
    ),
    (
        "crates/app/src/inference/rag/query.rs",
        "self.limits.rerank_timeout",
        "deadline: the earlier of the parent deadline and the operator rerank timeout",
    ),
    (
        "crates/app/src/integrations/payloads.rs",
        "let messages_budget = ",
        "logging payload cut to the policy max_content_bytes (stored log content, not a request)",
    ),
    (
        "crates/app/src/integrations/payloads.rs",
        "let response_budget = ",
        "logging payload cut to the policy max_content_bytes (stored log content, not a request)",
    ),
    (
        "crates/app/src/mcp/call.rs",
        "asked.max(Money::ZERO).min(reserved)",
        "a guardrail cost override settles at no more than the reservation; the excess is logged",
    ),
    (
        "crates/app/src/passthrough/mod.rs",
        "target.body_limit.min(MAX_BODY_BYTES)",
        "internal memory bound for reading a batch-create response; a larger one fails, it is not cut",
    ),
    (
        "crates/app/src/platform/decisions/mod.rs",
        "self.limits.max_image_bytes.min(remaining)",
        "fetch budget from two operator limits; an image over it is refused",
    ),
    (
        "crates/app/src/resources/files.rs",
        "declared.min(limit.file_bytes)",
        "upload reservation size; bytes past the limit are refused with 413, not cut",
    ),
    (
        "crates/app/src/router/queue.rs",
        "self.limits.poll.min(left)",
        "poll pause bounded by the remaining deadline",
    ),
    (
        "crates/app/src/sandbox/session.rs",
        "profile.max_turn_seconds.min(lifetime_secs)",
        "the operator's turn cap held within the session lifetime the client narrowed (ruling 134); no client value is lowered",
    ),
    (
        "crates/app/src/session/engine.rs",
        "self.cfg.limits.max_turn_window",
        "billing observation bounded by the operator turn window, which closes there",
    ),
    (
        "crates/client/src/request.rs",
        "w.min(MAX_RETRY_AFTER)",
        "the SDK bounds the server's Retry-After",
    ),
    (
        "crates/domain/src/guardrails/cel_cost.rs",
        "list_len)",
        "static CEL cost estimate bounded by the configured list length",
    ),
    (
        "crates/domain/src/identity/session.rs",
        "left.min(limit)",
        "session lifetime: the earlier of the idle and the absolute expiry",
    ),
    (
        "crates/domain/src/mcp/semantic.rs",
        "k.min(self.top_k)",
        "the MCP semantic-filter top_k override narrows the platform setting (design 5227 exception)",
    ),
    (
        "crates/domain/src/smart_routing/complexity/post.rs",
        "asked.min(ceiling)",
        "ruling 10: the smaller of the caller's cap and the tier cap",
    ),
    (
        "crates/infra-providers-anthropic/src/chat.rs",
        "budget.min(max_tokens.saturating_sub(1))",
        "the thinking budget comes from the server's reasoning_effort table; below the minimum it is refused",
    ),
    (
        "crates/infra-providers-anthropic/src/lib.rs",
        "counted.min(window)",
        "input bound held to the context window (a bound, it limits nothing sent)",
    ),
    (
        "crates/infra-providers-anthropic/src/text.rs",
        "counted.min(window)",
        "the text completion's input bound held to the context window (a bound, it limits nothing sent)",
    ),
    (
        "crates/infra-providers-aws/src/nova_sonic.rs",
        "cap.min(DEFAULT_MAX_TOKENS)",
        "server default when the client sent none; a client value above the cap is refused by RealtimeEndpoint::refuse_client",
    ),
    (
        "crates/infra-providers-core/src/deadline.rs",
        "end.min(request_budget)",
        "connect deadline bounded by the total deadline",
    ),
    (
        "crates/infra-redis/src/mcp.rs",
        "limit.min(MAX_INDEX_READ)",
        "internal owner-index read bound; callers pass internal limits",
    ),
    (
        "crates/infra-redis/src/mcp.rs",
        "limit.min(MAX_PAGE)",
        "an mcp-sessions limit outside 1..=200 is refused earlier (app mcp/sessions.rs LimitOutOfRange); defensive",
    ),
];

const ACTOR_SCOPE_HELPERS: [&str; 2] = ["fn actor_orgs(", "fn actor_teams("];

/// Files under `crates` that may define `fn actor_orgs`/`fn actor_teams`.
pub const ACTOR_SCOPE_HELPER_ALLOWLIST: [(&str, &str); 1] = [(
    "crates/app/src/platform/mod.rs",
    "the one admin reach helper of the platform resources",
)];

/// Predicates that say only that a value is an error (or not): an `assert!` whose argument holds
/// one of them, and no `matches!`, pins nothing about the error.
const BARE_PREDICATES: [&str; 4] = [".is_ok()", ".is_err()", ".is_some()", ".is_none()"];
/// Assertions that pin a value.
const PINNING_ASSERTIONS: [&str; 6] = [
    "assert_eq!(",
    "assert_ne!(",
    "matches!(",
    ".unwrap_err()",
    ".expect_err(",
    "panic!(",
];
const PLAIN_ASSERT: &str = "assert!(";

/// The test directories of the admin services and the HTTP layers, where tests check refusals:
/// there every bare `.is_err()` assertion is a violation of its own, whatever else the test pins
/// (audit F2). Elsewhere a test is a violation when its only assertions are bare predicates.
const REFUSAL_TEST_DIRS: [&str; 3] = [
    "tests/test_suite/suite/app/admin/",
    "tests/test_suite/suite/http_",
    "tests/test_suite/suite/api_http/",
];

/// Tests that may assert only `.is_err()`: `(file, test name, reason)`. The reason says why the
/// error cannot be pinned (ruling 144, C7).
pub const IS_ERR_ONLY_ALLOWLIST: [(&str, &str, &str); 0] = [];

const MODULE_PREFIXES: [&str; 4] = ["mod ", "pub mod ", "pub(crate) mod ", "pub(super) mod "];
/// The root of the test crate's modules: a file below it has the libtest module path of its
/// relative path.
const SUITE_ROOT: &str = "tests/test_suite/suite/";
const SUITE_CRATE_ROOT_FILE: &str = "main";
/// The live debt register; every skip id must have a `test = "<id>"` row (ruling 144, C6).
pub const LIVE_DEBTS_FILE: &str = "docs/parity/live_debts.toml";
const DEBT_TEST_KEY: &str = "test = ";
/// The helpers that skip a test without its environment, with the position of the test id among
/// their arguments. `live::skip_opportunistic` is not one: an opportunistic skip is no debt.
const SKIP_CALLS: [(&str, usize); 7] = [
    ("live::evaluate(", 1),
    ("live::require(", 0),
    ("require_live(", 0),
    ("ensure_installed(", 0),
    ("cells_recorded(", 0),
    ("recorded(", 0),
    ("shape_missing(", 0),
];
const TEST_ID_MACRO: &str = "test_id!(";

/// Tests whose skip ids the scan accepts: `(file, test name, reason)`.
pub const SKIP_ID_ALLOWLIST: [(&str, &str, &str); 9] = [
    (
        "tests/test_suite/suite/harness.rs",
        "live_gate_skips_with_reason_in_local_mode_and_fails_in_release",
        "tests the live gate itself with synthetic ids written to a private skip log",
    ),
    (
        "tests/test_suite/suite/harness.rs",
        "concurrent_skip_records_stay_whole_rows",
        "tests the live gate itself with synthetic ids written to a private skip log",
    ),
    (
        "tests/test_suite/suite/harness.rs",
        "record_mode_fails_like_release",
        "tests the live gate itself with a synthetic id; record mode fails, it never skips",
    ),
    (
        "tests/test_suite/suite/e2e/recorded/streaming.rs",
        "pre_commit_overload_falls_back",
        "the id is `test_name(..)`, the module path plus the function name; the debt row exists",
    ),
    (
        "tests/test_suite/suite/e2e/recorded/streaming.rs",
        "pre_commit_cut_retries",
        "the id is `test_name(..)`, the module path plus the function name; the debt row exists",
    ),
    (
        "tests/test_suite/suite/e2e/recorded/streaming.rs",
        "post_commit_cut_ends_per_protocol",
        "the id is `test_name(..)`, the module path plus the function name; the debt row exists",
    ),
    (
        "tests/test_suite/suite/e2e/recorded/streaming.rs",
        "hedge_loser_settles_partial_recorded",
        "the id is `test_name(..)`, the module path plus the function name; the debt row exists",
    ),
    (
        "tests/test_suite/suite/e2e/recorded/streaming.rs",
        "stream_usage_not_requested_is_stripped_but_billed",
        "the id is `test_name(..)`, the module path plus the function name; the debt row exists",
    ),
    (
        "tests/test_suite/suite/e2e/recorded/streaming.rs",
        "stream_truncation_samples_partial_evidence",
        "the id is `test_name(..)`, the module path plus the function name; the debt row exists",
    ),
];

const SLEEP_CALL: &str = "sleep(";
/// The marker of a sleep a scenario needs (spacing of timestamps, an injected stall): the line
/// carries `// scenario sleep: <reason>` with a non-empty reason.
pub const SCENARIO_SLEEP_MARKER: &str = "// scenario sleep:";
const LOOP_KEYWORDS: [&str; 3] = ["loop", "while", "for"];
/// Words that make a loop a deadline or poll loop: it reads the clock or leaves on a condition.
const POLL_WORDS: [&str; 5] = ["deadline", "Instant", "elapsed", "break", "return"];

const ADMIN_RESOURCE_FILE: &str = "crates/domain/src/authz.rs";
const ADMIN_RESOURCE_ENUM: &str = "pub enum AdminResource {";
const AUTHZ_MATRIX_FILE: &str = "tests/test_suite/fixtures/admin/authz_matrix.toml";

/// The environment reads allowed under `tests` and `xtask`, by file and by the text of the call
/// (each from its `env::` to its closing parenthesis): a read in a listed file whose call is not
/// listed for that file fails the scan like a read anywhere else. No entry reads a setting: the
/// settings of the suite and of `xtask` come from the settings file (ruling 248, global rule 15).
/// What stays is process context handed on or inspected (`PATH`, `HOME`), cargo's own
/// `CARGO_MANIFEST_DIR`, and the environment under test: a child process the test itself starts
/// that reads what its parent or the product set for it.
pub const ENV_ALLOWLIST: [(&str, &str, &str); 22] = [
    (
        "tests/test_suite/src/process.rs",
        concat!("env::", "var_os(CHILD_VAR)"),
        "child process role selector the test sets on its own re-executed child (`relay_to_child`)",
    ),
    (
        "tests/test_suite/src/console.rs",
        concat!("env::", "var_os(\"PATH\")"),
        "PATH handed to node and playwright after env_clear (process context, not a setting)",
    ),
    (
        "tests/test_suite/src/console.rs",
        concat!("env::", "var_os(\"HOME\")"),
        "the user's home: where Playwright keeps its browsers, handed to playwright (process context, not a setting)",
    ),
    (
        "tests/test_suite/src/sdk.rs",
        concat!("env::", "var_os(\"PATH\")"),
        "PATH handed to node after env_clear (process context, not a setting)",
    ),
    (
        "tests/test_suite/suite/cli/agents.rs",
        concat!("env::", "var(\"PATH\")"),
        "PATH handed to the agent stand-in launcher (process context, not a setting)",
    ),
    (
        "tests/test_suite/suite/cli/mod.rs",
        concat!("env::", "var_os(\"PATH\")"),
        "PATH handed to the CLI child process after env_clear (process context, not a setting)",
    ),
    (
        "tests/test_suite/suite/client/vscode.rs",
        concat!("env::", "var_os(\"PATH\")"),
        "PATH handed to the extension test runner after env_clear (process context, not a setting)",
    ),
    (
        "tests/test_suite/suite/deploy/mod.rs",
        concat!("env::", "var_os(\"PATH\")"),
        "PATH inspection for required tools (process context, not a setting)",
    ),
    (
        "xtask/src/release.rs",
        concat!("env::", "var_os(\"PATH\")"),
        "PATH inspection for the python-free precondition (process context, not a setting)",
    ),
    (
        "xtask/src/repo.rs",
        concat!("env::", "var_os(\"CARGO_MANIFEST_DIR\")"),
        "cargo-provided manifest directory under `cargo run`",
    ),
    (
        "tests/test_suite/suite/infra_cloud_auth/gcp.rs",
        concat!("env::", "var_os(\"GOOGLE_APPLICATION_CREDENTIALS\")"),
        "asserts the ambient credentials variable the product reads (design §8.14) is absent",
    ),
    (
        "tests/test_suite/suite/infra_http/client.rs",
        concat!("env::", "var(CHILD_TARGET_VAR)"),
        "child process role selector the parent test sets on its own re-executed child",
    ),
    (
        "tests/test_suite/suite/infra_integrations/generic_api.rs",
        concat!("env::", "var(\"HOME\")"),
        "home directory of the test user (process context, not a setting)",
    ),
    (
        "tests/test_suite/suite/infra_integrations/otlp.rs",
        concat!("env::", "var(\"HOME\")"),
        "home directory of the test user (process context, not a setting)",
    ),
    (
        "tests/test_suite/suite/infra_secrets/envelope.rs",
        concat!("env::", "var_os(KEK_VAR_A)"),
        "child process role: the variable the `secret://env` backend under test reads, set only in the child",
    ),
    (
        "tests/test_suite/suite/infra_secrets/resolver.rs",
        concat!("env::", "var_os(NON_UTF8_VAR)"),
        "child process role: the variable the `secret://env` backend under test reads, set only in the child",
    ),
    (
        "tests/test_suite/suite/infra_secrets/resolver.rs",
        concat!("env::", "var_os(EMPTY_VAR)"),
        "child process role: the variable the `secret://env` backend under test reads, set only in the child",
    ),
    (
        "tests/test_suite/bin/fake_harness_cli.rs",
        concat!("env::", "vars()"),
        "stand-in CLI child process records the environment the product launched it with",
    ),
    (
        "tests/test_suite/bin/fake_harness_cli.rs",
        concat!("env::", "var(read[\"env\"].as_str().unwrap())"),
        "stand-in CLI child process reads the variable its turn script names, as the product set it",
    ),
    (
        "tests/test_suite/bin/fake_harness_cli.rs",
        concat!("env::", "var(write[\"env\"].as_str().unwrap())"),
        "stand-in CLI child process reads the variable its turn script names, as the product set it",
    ),
    (
        "tests/test_suite/bin/fake_harness_cli.rs",
        concat!("env::", "var(name)"),
        "stand-in CLI child process reads the variable its turn script names, as the product set it",
    ),
    (
        "tests/test_suite/bin/stdio_mcp_fixture.rs",
        concat!("env::", "vars()"),
        "stdio MCP stand-in dumps the environment it was launched with so tests see what the runner passed",
    ),
];

/// Production files under `crates` that read the process environment, each with the number of
/// lines that do and the design rule that allows it (the configuration itself never comes from
/// the environment). A further read in a listed file fails the scan like one in any other file.
pub const CRATE_ENV_READS: [(&str, usize, &str); 6] = [
    (
        "crates/infra-secrets/src/backends/env.rs",
        1,
        "the `secret://env/<VAR>` secret backend (design §8.13 bootstrap credentials of the cloud secret backends, appendix A.3.5 local row)",
    ),
    (
        "crates/infra-cloud-auth/src/azure.rs",
        1,
        "Azure host credential chain: environment service principal, workload identity, managed identity (appendix A.3.5 Azure AD row, design §8.13 host identity rule)",
    ),
    (
        "crates/infra-cloud-auth/src/gcp.rs",
        1,
        "GCP application default credentials take only the file the environment names and the metadata server (design §8.14 cloud SDK boundary)",
    ),
    (
        "crates/cli/src/store/mod.rs",
        1,
        "`ProcessEnv`, the one `EnvSource` of the client CLI: where the user's home and the agent tools keep their files (`HOME`, `CODEX_HOME`, `PI_CODING_AGENT_DIR`) and a caller-set `OPENCODE_CONFIG_CONTENT`; no CLI setting or credential (design §8.27.1, ruling 219)",
    ),
    (
        "crates/server/src/startup.rs",
        1,
        "names of legacy `OTEL_*` variables reported as ignored; values are never read (design §8.19.7)",
    ),
    (
        "crates/infra-postgres/build.rs",
        2,
        "cargo-provided `CARGO_MANIFEST_DIR` and `OUT_DIR` of the build script",
    ),
];

/// The reads each `CRATE_ENV_READS` file may make, by the text of the call (audit F11): a read of
/// another variable in a listed file fails the scan even within the file's count.
pub const CRATE_ENV_READ_CALLS: [(&str, &str); 7] = [
    (
        "crates/infra-secrets/src/backends/env.rs",
        concat!("env::", "var_os(var)"),
    ),
    (
        "crates/infra-cloud-auth/src/azure.rs",
        concat!("env::", "var(name)"),
    ),
    (
        "crates/infra-cloud-auth/src/gcp.rs",
        concat!("env::", "var_os(\"GOOGLE_APPLICATION_CREDENTIALS\")"),
    ),
    ("crates/cli/src/store/mod.rs", concat!("env::", "var(key)")),
    (
        "crates/server/src/startup.rs",
        concat!("env::", "vars_os()"),
    ),
    (
        "crates/infra-postgres/build.rs",
        concat!("env::", "var(\"CARGO_MANIFEST_DIR\")"),
    ),
    (
        "crates/infra-postgres/build.rs",
        concat!("env::", "var(\"OUT_DIR\")"),
    ),
];

/// The environment read calls of `line`, each from its `env::` to its closing parenthesis.
fn env_read_calls(line: &str) -> Vec<&str> {
    ENV_NEEDLES
        .iter()
        .flat_map(|needle| {
            line.match_indices(needle).filter_map(move |(at, _)| {
                matching_close(line, at + needle.len() - 1).and_then(|close| line.get(at..=close))
            })
        })
        .collect()
}

pub(crate) fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), XtaskError> {
    let mut entries: Vec<_> = std::fs::read_dir(dir)?.collect::<Result<_, _>>()?;
    entries.sort_by_key(std::fs::DirEntry::file_name);
    for entry in entries {
        let path = entry.path();
        let name = entry.file_name();
        if entry.file_type()?.is_dir() {
            if !SKIPPED_DIRS.iter().any(|skipped| name == *skipped) {
                rust_files(&path, out)?;
            }
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            out.push(path);
        }
    }
    Ok(())
}

pub(crate) fn skips_string_or_comment(bytes: &[u8], at: usize) -> Option<usize> {
    match *bytes.get(at)? {
        b'"' => {
            let mut index = at + 1;
            while let Some(byte) = bytes.get(index) {
                match byte {
                    b'\\' => index += 2,
                    b'"' => return Some(index + 1),
                    _ => index += 1,
                }
            }
            Some(bytes.len())
        }
        b'/' if bytes.get(at + 1) == Some(&b'/') => Some(
            bytes
                .get(at..)?
                .iter()
                .position(|b| *b == b'\n')
                .map_or(bytes.len(), |end| at + end),
        ),
        b'\'' => match (bytes.get(at + 1), bytes.get(at + 2), bytes.get(at + 3)) {
            (Some(b'\\'), _, Some(b'\'')) => Some(at + 4),
            (Some(b'\\'), _, _) => Some(at + 2),
            (Some(_), Some(b'\''), _) => Some(at + 3),
            _ => None,
        },
        _ => None,
    }
}

/// The offset of the `}` or `)` that closes the `{` or `(` at `open`; strings, character
/// literals and line comments are skipped.
pub(crate) fn matching_close(text: &str, open: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let (opener, closer) = match bytes.get(open)? {
        b'(' => (b'(', b')'),
        b'{' => (b'{', b'}'),
        _ => return None,
    };
    let mut depth = 0usize;
    let mut index = open;
    while let Some(byte) = bytes.get(index) {
        if let Some(next) = skips_string_or_comment(bytes, index) {
            index = next;
            continue;
        }
        match *byte {
            byte if byte == opener => depth += 1,
            byte if byte == closer => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some(index);
                }
            }
            _ => {}
        }
        index += 1;
    }
    None
}

pub(crate) fn line_of(text: &str, offset: usize) -> usize {
    text.as_bytes()
        .iter()
        .take(offset)
        .filter(|b| **b == b'\n')
        .count()
        + 1
}

fn next_open_brace(text: &str, from: usize) -> Option<usize> {
    text.get(from..)?.find('{').map(|at| from + at)
}

fn is_pure_comment(line: &str) -> bool {
    line.trim_start().starts_with("//")
}

fn line_violations(rel: &str, text: &str, path: &Path) -> Vec<Violation> {
    let listed_env_call = |call: &str| {
        ENV_ALLOWLIST
            .iter()
            .any(|(file, listed, _)| *file == rel && *listed == call)
    };
    let skip_file_allowed = SKIP_FILE_ALLOWED.contains(&rel);
    let mut out = Vec::new();
    for (index, line) in text.lines().enumerate() {
        let mut flag = |rule| {
            out.push(Violation {
                path: path.to_path_buf(),
                line: index + 1,
                rule,
            });
        };
        if line.contains(IGNORE_NEEDLE) {
            flag(ScanRule::IgnoreAttribute);
        }
        if ENV_NEEDLES.iter().any(|needle| line.contains(needle)) {
            let calls = env_read_calls(line);
            if calls.is_empty() || !calls.into_iter().all(listed_env_call) {
                flag(ScanRule::DirectEnvRead);
            }
        }
        if !skip_file_allowed && !is_pure_comment(line) && line.contains(SKIP_FILE_NEEDLE) {
            flag(ScanRule::DirectSkipFileWrite);
        }
    }
    out
}

/// Refusal reasons spelled as literals in production code outside the allowlist.
fn refusal_reason_violations(rel: &str, text: &str, path: &Path) -> Vec<Violation> {
    if REFUSAL_REASON_ALLOWLIST
        .iter()
        .any(|(allowed, _)| *allowed == rel)
    {
        return Vec::new();
    }
    text.lines()
        .enumerate()
        .filter(|(_, line)| {
            !is_pure_comment(line)
                && REFUSAL_REASON_NEEDLES
                    .iter()
                    .any(|needle| line.contains(needle))
        })
        .map(|(index, _)| Violation {
            path: path.to_path_buf(),
            line: index + 1,
            rule: ScanRule::RetypedRefusalReason,
        })
        .collect()
}

/// Environment reads in production code beyond what `CRATE_ENV_READS` allows for the file: every
/// read when the file has more than its count, otherwise each read whose call
/// `CRATE_ENV_READ_CALLS` does not list for the file.
fn crate_env_violations(rel: &str, text: &str, path: &Path) -> Vec<Violation> {
    let allowed = CRATE_ENV_READS
        .iter()
        .find(|(file, _, _)| *file == rel)
        .map_or(0, |(_, reads, _)| *reads);
    let listed_call = |call: &str| {
        CRATE_ENV_READ_CALLS
            .iter()
            .any(|(file, listed)| *file == rel && *listed == call)
    };
    let reads: Vec<(usize, bool)> = text
        .lines()
        .enumerate()
        .filter(|(_, line)| ENV_NEEDLES.iter().any(|needle| line.contains(needle)))
        .map(|(index, line)| {
            let calls = env_read_calls(line);
            (
                index + 1,
                !calls.is_empty() && calls.into_iter().all(listed_call),
            )
        })
        .collect();
    let over_count = reads.len() > allowed;
    reads
        .into_iter()
        .filter(|(_, listed)| over_count || !listed)
        .map(|(line, _)| Violation {
            path: path.to_path_buf(),
            line,
            rule: ScanRule::DirectEnvRead,
        })
        .collect()
}

fn listed(allowlist: &[(&str, &str, &str)], rel: &str, line: &str) -> bool {
    allowlist
        .iter()
        .any(|(file, text, _)| *file == rel && line.contains(text))
}

/// Clamps of a client-derived limit in production code outside `CLAMP_ALLOWLIST`.
fn clamp_violations(rel: &str, text: &str, path: &Path) -> Vec<Violation> {
    text.lines()
        .enumerate()
        .filter(|(_, line)| {
            !is_pure_comment(line)
                && CLAMP_CALLS.iter().any(|call| line.contains(call))
                && CLIENT_LIMIT_NEEDLES
                    .iter()
                    .any(|needle| line.contains(needle))
                && !listed(&CLAMP_ALLOWLIST, rel, line)
        })
        .map(|(index, _)| Violation {
            path: path.to_path_buf(),
            line: index + 1,
            rule: ScanRule::ClampedClientValue,
        })
        .collect()
}

/// The byte ranges of the bodies of `impl ... *Flows for ...` blocks, the `flows!` form
/// included: from the first `{` after the header to its matching brace.
fn flows_impl_bodies(text: &str) -> Vec<(usize, usize)> {
    let mut bodies = Vec::new();
    let mut offset = 0usize;
    for line in text.split_inclusive('\n') {
        let header = !is_pure_comment(line)
            && line.find("Flows for ").is_some_and(|at| {
                at > 0
                    && line
                        .as_bytes()
                        .get(at - 1)
                        .copied()
                        .is_some_and(is_ident_byte)
            });
        if header
            && let Some(open) = next_open_brace(text, offset)
            && let Some(close) = matching_close(text, open)
        {
            bodies.push((open, close));
        }
        offset += line.len();
    }
    bodies
}

/// `_actor` parameters inside admin flow implementations.
fn unused_actor_violations(text: &str, path: &Path) -> Vec<Violation> {
    let bodies = flows_impl_bodies(text);
    let mut out = Vec::new();
    let mut offset = 0usize;
    for (index, line) in text.split_inclusive('\n').enumerate() {
        let inside = bodies
            .iter()
            .any(|(open, close)| offset > *open && offset < *close);
        if inside && !is_pure_comment(line) && line.contains("_actor:") {
            out.push(Violation {
                path: path.to_path_buf(),
                line: index + 1,
                rule: ScanRule::UnusedActorInFlows,
            });
        }
        offset += line.len();
    }
    out
}

/// Definitions of `actor_orgs`/`actor_teams` outside `ACTOR_SCOPE_HELPER_ALLOWLIST`.
fn actor_helper_violations(rel: &str, text: &str, path: &Path) -> Vec<Violation> {
    if ACTOR_SCOPE_HELPER_ALLOWLIST
        .iter()
        .any(|(allowed, _)| *allowed == rel)
    {
        return Vec::new();
    }
    text.lines()
        .enumerate()
        .filter(|(_, line)| {
            !is_pure_comment(line) && ACTOR_SCOPE_HELPERS.iter().any(|fun| line.contains(fun))
        })
        .map(|(index, _)| Violation {
            path: path.to_path_buf(),
            line: index + 1,
            rule: ScanRule::ActorScopeHelperCopy,
        })
        .collect()
}

/// The variants of `AdminResource` with their lines: the identifiers of the enum body, doc
/// comments and attributes skipped.
fn admin_resource_variants(text: &str) -> Vec<(usize, &str)> {
    let Some(start) = text.find(ADMIN_RESOURCE_ENUM) else {
        return Vec::new();
    };
    let open = start + ADMIN_RESOURCE_ENUM.len() - 1;
    let Some(body) = matching_close(text, open).and_then(|close| text.get(open + 1..close)) else {
        return Vec::new();
    };
    let first_line = line_of(text, open + 1);
    body.lines()
        .enumerate()
        .filter_map(|(index, line)| {
            let trimmed = line.trim();
            let name = trimmed.strip_suffix(',').unwrap_or(trimmed);
            let variant = !name.is_empty() && name.bytes().all(is_ident_byte);
            variant.then_some((first_line + index, name))
        })
        .collect()
}

/// `AdminResource` variants that no row of the authz matrix names. A row names its resource as
/// its third string.
fn matrix_row_violations(root: &Path) -> Result<Vec<Violation>, XtaskError> {
    let enum_path = root.join(ADMIN_RESOURCE_FILE);
    let matrix_path = root.join(AUTHZ_MATRIX_FILE);
    if !enum_path.is_file() || !matrix_path.is_file() {
        return Ok(Vec::new());
    }
    let source = std::fs::read_to_string(&enum_path)?;
    let matrix = std::fs::read_to_string(&matrix_path)?;
    Ok(admin_resource_variants(&source)
        .into_iter()
        .filter(|(_, name)| !matrix.contains(&format!("\", \"{name}\", \"")))
        .map(|(line, _)| Violation {
            path: enum_path.clone(),
            line,
            rule: ScanRule::AdminResourceWithoutMatrixRow,
        })
        .collect())
}

/// One `fn` item of a file with a body.
pub(crate) struct FnItem<'a> {
    pub(crate) name: &'a str,
    offset: usize,
    /// The offset of the body's opening brace in the file.
    open: usize,
    /// The text between the parentheses of the parameter list.
    params: &'a str,
    pub(crate) body: &'a str,
    /// Marked `#[test]` or `#[tokio::test]`.
    pub(crate) test: bool,
    should_panic: bool,
}

/// The declarations an `fn` item line starts with.
const FN_PREFIXES: [&str; 12] = [
    "fn ",
    "async fn ",
    "const fn ",
    "pub fn ",
    "pub async fn ",
    "pub const fn ",
    "pub(crate) fn ",
    "pub(crate) async fn ",
    "pub(crate) const fn ",
    "pub(super) fn ",
    "pub(super) async fn ",
    "pub(super) const fn ",
];

fn is_test_attribute(line: &str) -> bool {
    let line = line.trim();
    line == "#[test]" || line.starts_with("#[tokio::test")
}

fn test_functions(text: &str) -> Vec<FnItem<'_>> {
    functions(text)
        .into_iter()
        .filter(|function| function.test)
        .collect()
}

/// The `fn` items of `text` that have a body, test functions and helpers alike.
pub(crate) fn functions(text: &str) -> Vec<FnItem<'_>> {
    let mut out = Vec::new();
    let mut offset = 0usize;
    let mut recent: Vec<&str> = Vec::new();
    // The open brackets of an attribute spread over several lines (`#[allow(\n ...,\n)]`): its
    // inner lines are part of the attribute and keep the attributes seen so far.
    let mut open_attribute = 0usize;
    for line in text.split_inclusive('\n') {
        let trimmed = line.trim_start();
        let declared = FN_PREFIXES
            .iter()
            .find_map(|prefix| trimmed.strip_prefix(prefix));
        if let Some(rest) = declared {
            let name_at = offset + line.len() - rest.len();
            let name_end = rest
                .find(|c: char| !c.is_alphanumeric() && c != '_')
                .unwrap_or(rest.len());
            if let Some(paren) = text
                .get(name_at..)
                .and_then(|after| after.find('('))
                .map(|at| name_at + at)
                && let Some(paren_close) = matching_close(text, paren)
                && let Some(open) = next_open_brace(text, paren_close)
                && !text
                    .get(paren_close..open)
                    .is_some_and(|signature| signature.contains(';'))
                && let Some(close) = matching_close(text, open)
                && let Some(name) = rest.get(..name_end)
                && let Some(params) = text.get(paren + 1..paren_close)
                && let Some(body) = text.get(open..=close)
            {
                out.push(FnItem {
                    name,
                    offset,
                    open,
                    params,
                    body,
                    test: recent.iter().any(|attribute| is_test_attribute(attribute)),
                    should_panic: recent
                        .iter()
                        .any(|attribute| attribute.contains("#[should_panic")),
                });
            }
        }
        if open_attribute > 0 || trimmed.starts_with("#[") {
            let opened = line.matches('[').count();
            let closed = line.matches(']').count();
            open_attribute = (open_attribute + opened).saturating_sub(closed);
            if trimmed.starts_with("#[") {
                recent.push(line);
            }
        } else if !trimmed.trim().is_empty() {
            recent.clear();
        }
        offset += line.len();
    }
    out
}

/// The inline modules of `text` (`mod name {`, any visibility) as `(open, close, name)`.
fn inline_modules(text: &str) -> Vec<(usize, usize, &str)> {
    let mut modules = Vec::new();
    let mut offset = 0usize;
    for line in text.split_inclusive('\n') {
        let trimmed = line.trim_start();
        let declared = MODULE_PREFIXES
            .iter()
            .find_map(|prefix| trimmed.strip_prefix(prefix));
        if let Some(rest) = declared {
            let name_len = rest.bytes().take_while(|b| is_ident_byte(*b)).count();
            if name_len > 0
                && rest
                    .get(name_len..)
                    .is_some_and(|after| after.trim_start().starts_with('{'))
                && let Some(open) = next_open_brace(text, offset)
                && let Some(close) = matching_close(text, open)
                && let Some(name) = rest.get(..name_len)
            {
                modules.push((open, close, name));
            }
        }
        offset += line.len();
    }
    modules
}

fn live_module_ranges(text: &str) -> Vec<(usize, usize)> {
    inline_modules(text)
        .into_iter()
        .filter(|(_, _, name)| *name == "live")
        .map(|(open, close, _)| (open, close))
        .collect()
}

fn gate_violations(text: &str, path: &Path) -> Vec<Violation> {
    let ranges = live_module_ranges(text);
    test_functions(text)
        .into_iter()
        .filter(|function| {
            let live_named = function.name.ends_with(LIVE_SUFFIX);
            let in_live_module = ranges
                .iter()
                .any(|(open, close)| function.offset > *open && function.offset < *close);
            (live_named || in_live_module)
                && !LIVE_CALLS.iter().any(|call| function.body.contains(call))
        })
        .map(|function| Violation {
            path: path.to_path_buf(),
            line: line_of(text, function.offset),
            rule: ScanRule::LiveTestWithoutGate,
        })
        .collect()
}

/// Whether the byte at `at` of `text` is code: not inside a string, a character literal or a
/// line comment.
fn in_code(text: &str, at: usize) -> bool {
    let bytes = text.as_bytes();
    let mut index = 0usize;
    while index < at {
        match skips_string_or_comment(bytes, index) {
            Some(next) if next > at => return false,
            Some(next) => index = next,
            None => index += 1,
        }
    }
    true
}

/// The offsets of `needle` in `body` that are code; a needle that starts with an identifier
/// must not be the tail of a longer one.
fn code_matches<'a>(body: &'a str, needle: &'a str) -> impl Iterator<Item = usize> + 'a {
    let bytes = body.as_bytes();
    let word = needle.bytes().next().is_some_and(is_ident_byte);
    body.match_indices(needle)
        .map(|(at, _)| at)
        .filter(move |at| {
            let joined = *at > 0 && bytes.get(at - 1).copied().is_some_and(is_ident_byte);
            !(word && joined) && in_code(body, *at)
        })
}

/// The `assert!(...)` spans of `body` that hold a bare predicate and no `matches!`, as
/// `(start, end, holds .is_err())`.
fn bare_predicate_asserts(body: &str) -> Vec<(usize, usize, bool)> {
    let mut spans = Vec::new();
    for at in code_matches(body, PLAIN_ASSERT) {
        let open = at + PLAIN_ASSERT.len() - 1;
        let Some(span) = matching_close(body, open).and_then(|close| body.get(at..=close)) else {
            continue;
        };
        if BARE_PREDICATES
            .iter()
            .any(|predicate| span.contains(predicate))
            && !span.contains("matches!(")
        {
            spans.push((at, at + span.len() - 1, span.contains(".is_err()")));
        }
    }
    spans
}

/// Whether `body` pins a value outside its bare-predicate spans: a pinning assertion, or an
/// `assert!` without a bare predicate.
fn pins_a_value(body: &str, bare: &[(usize, usize, bool)]) -> bool {
    let outside = |at: usize| {
        !bare
            .iter()
            .any(|(start, end, _)| at >= *start && at <= *end)
    };
    PINNING_ASSERTIONS
        .iter()
        .chain([&PLAIN_ASSERT])
        .any(|needle| code_matches(body, needle).any(outside))
}

/// Bare `.is_err()` assertions outside `IS_ERR_ONLY_ALLOWLIST` and `#[should_panic]` tests: in
/// `REFUSAL_TEST_DIRS` each one at its line, elsewhere a test whose only assertions are bare
/// predicates at the test's line.
fn is_err_only_violations(rel: &str, text: &str, path: &Path) -> Vec<Violation> {
    let per_assertion = REFUSAL_TEST_DIRS.iter().any(|dir| rel.starts_with(dir));
    let mut out = Vec::new();
    for function in test_functions(text) {
        let allowed = function.should_panic
            || IS_ERR_ONLY_ALLOWLIST
                .iter()
                .any(|(file, name, _)| *file == rel && *name == function.name);
        let bare = bare_predicate_asserts(function.body);
        if allowed || !bare.iter().any(|(_, _, is_err)| *is_err) {
            continue;
        }
        let violation = |offset: usize| Violation {
            path: path.to_path_buf(),
            line: line_of(text, offset),
            rule: ScanRule::IsErrOnlyAssertion,
        };
        if per_assertion {
            out.extend(
                bare.iter()
                    .filter(|(_, _, is_err)| *is_err)
                    .map(|(start, _, _)| violation(function.open + start)),
            );
        } else if !pins_a_value(function.body, &bare) {
            out.push(violation(function.offset));
        }
    }
    out
}

/// Whether `word` occurs in `text` as a whole identifier.
fn has_word(text: &str, word: &str) -> bool {
    let bytes = text.as_bytes();
    text.match_indices(word).any(|(at, _)| {
        let before = at == 0 || !bytes.get(at - 1).copied().is_some_and(is_ident_byte);
        let after = !bytes
            .get(at + word.len())
            .copied()
            .is_some_and(is_ident_byte);
        before && after
    })
}

/// Whether the byte at `at` of `body` lies inside a deadline or poll loop: a `loop`, `while` or
/// `for` block that is a `while`, or that reads the clock or leaves on a condition.
fn in_poll_loop(body: &str, at: usize) -> bool {
    let bytes = body.as_bytes();
    LOOP_KEYWORDS.iter().any(|keyword| {
        body.match_indices(keyword).any(|(start, _)| {
            let bounded = (start == 0 || !bytes.get(start - 1).copied().is_some_and(is_ident_byte))
                && !bytes
                    .get(start + keyword.len())
                    .copied()
                    .is_some_and(is_ident_byte);
            let Some(open) = next_open_brace(body, start).filter(|open| bounded && *open < at)
            else {
                return false;
            };
            let Some(span) = matching_close(body, open)
                .filter(|close| *close > at)
                .and_then(|close| body.get(start..=close))
            else {
                return false;
            };
            *keyword == "while" || POLL_WORDS.iter().any(|word| has_word(span, word))
        })
    })
}

/// Sleeps in test bodies outside a deadline or poll loop whose line carries no
/// `// scenario sleep: <reason>` marker.
fn bare_sleep_violations(text: &str, path: &Path) -> Vec<Violation> {
    let mut out = Vec::new();
    for function in test_functions(text) {
        let body = function.body;
        for at in code_matches(body, SLEEP_CALL) {
            let line_start = body
                .get(..at)
                .and_then(|head| head.rfind('\n'))
                .map_or(0, |nl| nl + 1);
            let line_end = body
                .get(at..)
                .and_then(|tail| tail.find('\n'))
                .map_or(body.len(), |nl| at + nl);
            let marked = body.get(line_start..line_end).is_some_and(|line| {
                line.find(SCENARIO_SLEEP_MARKER).is_some_and(|marker| {
                    line.get(marker + SCENARIO_SLEEP_MARKER.len()..)
                        .is_some_and(|reason| !reason.trim().is_empty())
                })
            });
            if !marked && !in_poll_loop(body, at) {
                out.push(Violation {
                    path: path.to_path_buf(),
                    line: line_of(text, function.open + at),
                    rule: ScanRule::BareSleep,
                });
            }
        }
    }
    out
}

/// The libtest module path of a file under `SUITE_ROOT`; `None` for other files.
fn suite_module_path(rel: &str) -> Option<Vec<&str>> {
    let module = rel.strip_prefix(SUITE_ROOT)?.strip_suffix(".rs")?;
    let mut segments: Vec<&str> = module.split('/').collect();
    if segments.last().is_some_and(|last| *last == "mod") {
        segments.pop();
    }
    if segments == [SUITE_CRATE_ROOT_FILE] {
        segments.clear();
    }
    Some(segments)
}

/// The top-level arguments of the call whose `(` is at `open`.
fn call_arguments(text: &str, open: usize) -> Vec<&str> {
    let Some(close) = matching_close(text, open) else {
        return Vec::new();
    };
    let bytes = text.as_bytes();
    let mut arguments = Vec::new();
    let mut depth = 0usize;
    let mut start = open + 1;
    let mut index = open + 1;
    while index < close {
        if let Some(next) = skips_string_or_comment(bytes, index) {
            index = next;
            continue;
        }
        match bytes.get(index) {
            Some(b'(' | b'[' | b'{') => depth += 1,
            Some(b')' | b']' | b'}') => depth = depth.saturating_sub(1),
            Some(b',') if depth == 0 => {
                arguments.extend(text.get(start..index));
                start = index + 1;
            }
            _ => {}
        }
        index += 1;
    }
    arguments.extend(text.get(start..close));
    arguments
}

/// The string literal `const name: &str = "...";` defines in `text`.
fn const_literal<'a>(text: &'a str, name: &str) -> Option<&'a str> {
    let needle = format!("const {name}: &str =");
    let at = text.find(&needle)? + needle.len();
    let value = at + text.get(at..)?.len() - text.get(at..)?.trim_start().len();
    string_literal(text, value).map(|(_, literal)| literal)
}

/// A resolved skip id: derived from the test path, or a literal.
enum SkipId<'a> {
    Derived,
    Literal(&'a str),
}

/// The id an argument names: `test_id!()`, a string literal, a local bound to either, or a
/// constant of the test or the file. `None` when it cannot be read statically.
fn skip_id<'a>(argument: &'a str, body: &'a str, text: &'a str) -> Option<SkipId<'a>> {
    let argument = argument.trim().trim_start_matches('&').trim_start();
    if argument.contains(TEST_ID_MACRO) {
        return Some(SkipId::Derived);
    }
    if argument.starts_with('"') {
        return string_literal(argument, 0).map(|(_, literal)| SkipId::Literal(literal));
    }
    if argument.is_empty() || !argument.bytes().all(is_ident_byte) {
        return None;
    }
    for binding in [
        format!("let {argument} = "),
        format!("let {argument}: &str = "),
    ] {
        if let Some(at) = body.find(&binding) {
            let start = at + binding.len();
            let expression = body
                .get(start..start + body.get(start..)?.find(';')?)?
                .trim();
            if expression.contains(TEST_ID_MACRO) {
                return Some(SkipId::Derived);
            }
            return string_literal(expression, 0)
                .filter(|(_, literal)| literal.len() + 2 == expression.len())
                .map(|(_, literal)| SkipId::Literal(literal));
        }
    }
    const_literal(body, argument)
        .or_else(|| const_literal(text, argument))
        .map(SkipId::Literal)
}

/// The ids `LIVE_DEBTS_FILE` lists.
fn debt_ids(debts: &str) -> Vec<&str> {
    debts
        .lines()
        .filter_map(|line| line.trim().strip_prefix(DEBT_TEST_KEY))
        .filter_map(|value| string_literal(value, 0).map(|(_, id)| id))
        .collect()
}

/// The parameter names of a parameter list, `self` left out.
fn param_names(params: &str) -> Vec<&str> {
    let bytes = params.as_bytes();
    let mut names = Vec::new();
    let mut depth = 0usize;
    let mut start = 0usize;
    for (index, byte) in bytes.iter().enumerate() {
        match byte {
            b'(' | b'[' | b'{' | b'<' => depth += 1,
            b')' | b']' | b'}' | b'>' => depth = depth.saturating_sub(1),
            b',' if depth == 0 => {
                names.extend(params.get(start..index));
                start = index + 1;
            }
            _ => {}
        }
    }
    names.extend(params.get(start..));
    names
        .into_iter()
        .filter_map(|param| {
            let pattern = param.split(':').next()?.trim();
            let name = pattern.strip_prefix("mut ").unwrap_or(pattern).trim();
            (!name.is_empty() && name != "self" && name.bytes().all(is_ident_byte)).then_some(name)
        })
        .collect()
}

/// The position among `params` of the parameter an id argument forwards (`test`, `&test`).
fn forwarded_param(argument: &str, params: &[&str]) -> Option<usize> {
    let argument = argument.trim().trim_start_matches('&').trim_start();
    params.iter().position(|param| *param == argument)
}

/// The skip calls of `body` among `needles`, as `(offset in body, id argument)`; a method call
/// (`rig.recorded()`) is not one.
fn skip_calls<'a>(body: &'a str, needles: &'a [(String, usize)]) -> Vec<(usize, Option<&'a str>)> {
    let bytes = body.as_bytes();
    let mut out = Vec::new();
    for (needle, position) in needles {
        for at in code_matches(body, needle) {
            if at > 0 && bytes.get(at - 1) == Some(&b'.') {
                continue;
            }
            let arguments = call_arguments(body, at + needle.len() - 1);
            out.push((at, arguments.get(*position).copied()));
        }
    }
    out
}

/// `SKIP_CALLS` and the helpers of the file that forward one of their parameters to a skip call
/// as its id, as `(call needle, id position)` (audit F12).
fn skip_needles(items: &[FnItem<'_>]) -> Vec<(String, usize)> {
    let mut needles: Vec<(String, usize)> = SKIP_CALLS
        .iter()
        .map(|(needle, position)| ((*needle).to_owned(), *position))
        .collect();
    loop {
        let mut grew = false;
        for item in items.iter().filter(|item| !item.test) {
            let needle = format!("{}(", item.name);
            if needles.iter().any(|(known, _)| *known == needle) {
                continue;
            }
            let params = param_names(item.params);
            let forwarded = skip_calls(item.body, &needles)
                .into_iter()
                .find_map(|(_, argument)| forwarded_param(argument?, &params));
            if let Some(position) = forwarded {
                needles.push((needle, position));
                grew = true;
            }
        }
        if !grew {
            return needles;
        }
    }
}

/// Skip calls whose id is unreadable, is a literal other than the enclosing libtest id, or has no
/// live debt row: in test bodies, calls of `SKIP_CALLS` and of the file's forwarding helpers; in
/// helper bodies (audit F12), a call whose id is neither a forwarded parameter nor a literal with a
/// debt row. Tests in `SKIP_ID_ALLOWLIST` are accepted.
fn skip_debt_violations(rel: &str, text: &str, path: &Path, debts: &[&str]) -> Vec<Violation> {
    let Some(module) = suite_module_path(rel) else {
        return Vec::new();
    };
    let modules = inline_modules(text);
    let items = functions(text);
    let needles = skip_needles(&items);
    let mut out = Vec::new();
    for function in &items {
        if SKIP_ID_ALLOWLIST
            .iter()
            .any(|(file, name, _)| *file == rel && *name == function.name)
        {
            continue;
        }
        let body = function.body;
        let libtest_id = function.test.then(|| {
            let mut path_segments = module.clone();
            let mut enclosing: Vec<&(usize, usize, &str)> = modules
                .iter()
                .filter(|(open, close, _)| function.offset > *open && function.offset < *close)
                .collect();
            enclosing.sort_by_key(|(open, _, _)| *open);
            path_segments.extend(enclosing.into_iter().map(|(_, _, name)| *name));
            path_segments.push(function.name);
            path_segments.join("::")
        });
        let params = param_names(function.params);
        for (at, argument) in skip_calls(body, &needles) {
            let accepted = match &libtest_id {
                Some(libtest_id) => argument
                    .and_then(|argument| skip_id(argument, body, text))
                    .is_some_and(|id| {
                        let id = match id {
                            SkipId::Derived => libtest_id.as_str(),
                            SkipId::Literal(literal) => literal,
                        };
                        id == libtest_id.as_str() && debts.contains(&id)
                    }),
                None => argument.is_some_and(|argument| {
                    forwarded_param(argument, &params).is_some()
                        || matches!(
                            skip_id(argument, body, text),
                            Some(SkipId::Literal(literal)) if debts.contains(&literal)
                        )
                }),
            };
            if !accepted {
                out.push(Violation {
                    path: path.to_path_buf(),
                    line: line_of(text, function.open + at),
                    rule: ScanRule::SkipWithoutDebt,
                });
            }
        }
    }
    out
}

pub(crate) fn is_ident_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// The content of the Rust string literal (`"..."`, `r"..."` or `r#"..."#`) starting at `at`,
/// with the offset of its first content byte.
pub(crate) fn string_literal(text: &str, at: usize) -> Option<(usize, &str)> {
    let bytes = text.as_bytes();
    if bytes.get(at) == Some(&b'"') {
        let start = at + 1;
        let mut index = start;
        while let Some(byte) = bytes.get(index) {
            match byte {
                b'\\' => index += 2,
                b'"' => return Some((start, text.get(start..index)?)),
                _ => index += 1,
            }
        }
        return None;
    }
    if bytes.get(at) != Some(&b'r') {
        return None;
    }
    let hashes = bytes
        .get(at + 1..)?
        .iter()
        .take_while(|b| **b == b'#')
        .count();
    let quote = at + 1 + hashes;
    if bytes.get(quote) != Some(&b'"') {
        return None;
    }
    let start = quote + 1;
    let closing = format!("\"{}", "#".repeat(hashes));
    let end = text.get(start..)?.find(&closing)?;
    Some((start, text.get(start..start + end)?))
}

/// The SQL tokens with their byte offsets: upper-cased words and single punctuation bytes;
/// string literals, quoted identifiers and comments are skipped.
fn sql_tokens(sql: &str) -> Vec<(usize, String)> {
    let bytes = sql.as_bytes();
    let mut tokens = Vec::new();
    let mut index = 0usize;
    while let Some(&byte) = bytes.get(index) {
        let skip_to = match byte {
            b'\'' | b'"' => bytes
                .get(index + 1..)
                .and_then(|rest| rest.iter().position(|b| *b == byte))
                .map_or(bytes.len(), |end| index + end + 2),
            b'-' if bytes.get(index + 1) == Some(&b'-') => sql
                .get(index..)
                .and_then(|rest| rest.find('\n'))
                .map_or(bytes.len(), |end| index + end),
            b'/' if bytes.get(index + 1) == Some(&b'*') => sql
                .get(index..)
                .and_then(|rest| rest.find("*/"))
                .map_or(bytes.len(), |end| index + end + 2),
            _ => index,
        };
        if skip_to != index {
            index = skip_to;
        } else if is_ident_byte(byte) {
            let len = bytes.get(index..).map_or(0, |rest| {
                rest.iter().take_while(|b| is_ident_byte(**b)).count()
            });
            let word = sql.get(index..index + len).unwrap_or_default();
            tokens.push((index, word.to_ascii_uppercase()));
            index += len;
        } else {
            if !byte.is_ascii_whitespace() {
                tokens.push((index, char::from(byte).to_string()));
            }
            index += 1;
        }
    }
    tokens
}

/// Offsets of the star projections in `sql`: a `*` or a qualified `alias.*` that directly
/// follows SELECT, DISTINCT, RETURNING or a select-list comma. `count(*)`, a row value such as
/// `f(t.*)` and a multiplication are not projections.
fn star_projections(sql: &str) -> Vec<usize> {
    let tokens = sql_tokens(sql);
    let token = |at: usize| tokens.get(at).map(|(_, token)| token.as_str());
    let mut out = Vec::new();
    for (at, (offset, current)) in tokens.iter().enumerate() {
        if current != "*" {
            continue;
        }
        let qualified = at >= 2
            && token(at - 1) == Some(".")
            && token(at - 2).is_some_and(|word| word.bytes().all(is_ident_byte));
        let head = if qualified { at - 2 } else { at };
        if head > 0 && token(head - 1).is_some_and(|prev| STAR_PRECEDERS.contains(&prev)) {
            out.push(*offset);
        }
    }
    out
}

/// The SQL text of every compile-time checked sqlx macro in `text` (the first string literal of
/// `query!`, `query_as!` after its type argument, `query_scalar!`), with the byte offset of its
/// first content byte. Shared by the star-projection rule and `schema_lint`.
pub(crate) fn macro_sql(text: &str) -> Vec<(usize, &str)> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    for (needle, typed) in SQL_MACROS {
        let mut from = 0usize;
        while let Some(found) = text.get(from..).and_then(|rest| rest.find(needle)) {
            let at = from + found;
            from = at + needle.len();
            if at > 0 && bytes.get(at - 1).copied().is_some_and(is_ident_byte) {
                continue;
            }
            let mut arg = from;
            if typed {
                match text.get(arg..).and_then(|rest| rest.find(',')) {
                    Some(comma) => arg += comma + 1,
                    None => continue,
                }
            }
            while bytes.get(arg).is_some_and(u8::is_ascii_whitespace) {
                arg += 1;
            }
            if let Some(found) = string_literal(text, arg) {
                out.push(found);
            }
        }
    }
    out.sort_by_key(|(start, _)| *start);
    out
}

/// Star projections inside the SQL text of the compile-time checked sqlx macros (design §3:
/// every query names its columns).
fn sql_violations(text: &str, path: &Path) -> Vec<Violation> {
    let mut out: Vec<Violation> = macro_sql(text)
        .into_iter()
        .flat_map(|(start, sql)| {
            star_projections(sql)
                .into_iter()
                .map(move |offset| Violation {
                    path: path.to_path_buf(),
                    line: line_of(text, start + offset),
                    rule: ScanRule::SelectStar,
                })
        })
        .collect();
    out.sort_by_key(|violation| violation.line);
    out
}

pub(crate) fn relative(root: &Path, file: &Path) -> String {
    file.strip_prefix(root)
        .unwrap_or(file)
        .to_string_lossy()
        .replace('\\', "/")
}

pub fn scan(root: &Path) -> Result<Vec<Violation>, XtaskError> {
    let mut files = Vec::new();
    for scan_root in SCAN_ROOTS {
        let dir = root.join(scan_root);
        if dir.is_dir() {
            rust_files(&dir, &mut files)?;
        }
    }
    let mut sql_only = Vec::new();
    for scan_root in SQL_ONLY_ROOTS {
        let dir = root.join(scan_root);
        if dir.is_dir() {
            rust_files(&dir, &mut sql_only)?;
        }
    }
    let debts_path = root.join(LIVE_DEBTS_FILE);
    let debts_text = if debts_path.is_file() {
        Some(std::fs::read_to_string(&debts_path)?)
    } else {
        None
    };
    let debts = debts_text.as_deref().map(debt_ids);
    let mut violations = Vec::new();
    for file in files {
        let text = std::fs::read_to_string(&file)?;
        let rel = relative(root, &file);
        violations.extend(line_violations(&rel, &text, &file));
        violations.extend(gate_violations(&text, &file));
        violations.extend(is_err_only_violations(&rel, &text, &file));
        violations.extend(bare_sleep_violations(&text, &file));
        if let Some(debts) = &debts {
            violations.extend(skip_debt_violations(&rel, &text, &file, debts));
        }
        violations.extend(sql_violations(&text, &file));
    }
    for file in sql_only {
        let text = std::fs::read_to_string(&file)?;
        let rel = relative(root, &file);
        violations.extend(sql_violations(&text, &file));
        violations.extend(refusal_reason_violations(&rel, &text, &file));
        violations.extend(crate_env_violations(&rel, &text, &file));
        violations.extend(clamp_violations(&rel, &text, &file));
        violations.extend(unused_actor_violations(&text, &file));
        violations.extend(actor_helper_violations(&rel, &text, &file));
    }
    violations.extend(matrix_row_violations(root)?);
    violations.extend(crate::refusal_codes::violations(root)?);
    Ok(violations)
}
