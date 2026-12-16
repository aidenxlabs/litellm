//! The test environment: the settings file of the test suite (ruling 248) and the namespaced
//! test databases. Only databases whose names match
//! `^litellm_rust_[0-9a-f]{8}_(dev|tpl|t_[0-9a-z]{26})$` may ever be created or dropped, so shared
//! PostgreSQL instances are never touched beyond this namespace.
//!
//! The settings come from a file, never from environment variables (global rule 15, rulings 40
//! and 248): [`TEST_SETTINGS_PATH`] holds the machine's values and is not committed
//! (`tests/test_suite/test-env.example.toml` documents every key), and a strict release run hands
//! its suite a [`RUN_TEST_SETTINGS_FILE`] next to the executables it builds. [`TestSettings::load`]
//! is the one parser of both.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use url::Url;

use crate::XtaskError;

/// The machine settings of the test suite, relative to the workspace root. Ignored by git: each
/// machine writes its own from `tests/test_suite/test-env.example.toml`. An absent file means
/// every setting is unset and the mode is `local`.
pub const TEST_SETTINGS_PATH: &str = "tests/test_suite/test-env.toml";
/// The settings of one strict release run: `xtask release` writes this file into the profile
/// directory it builds the suite into (`<target>/release/`) and removes it when the run ends. A
/// suite executable reads it, when it exists, from its own profile directory instead of
/// [`TEST_SETTINGS_PATH`].
pub const RUN_TEST_SETTINGS_FILE: &str = "test-env.run.toml";

/// How missing live dependencies are treated.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum TestMode {
    /// Missing dependencies skip the test (recorded in `skipped.tsv`).
    #[default]
    Local,
    /// Missing dependencies fail the test.
    Release,
    /// Like `Release`, used when recording live fixtures.
    Record,
}

/// The settings of a test run, every key optional (`tests/test_suite/test-env.example.toml`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TestSettings {
    /// `local` (default), `release` or `record`.
    #[serde(default)]
    pub mode: TestMode,
    /// Tests that need outbound network may run.
    #[serde(default)]
    pub network: bool,
    /// The Playwright browser tests of the console may run.
    #[serde(default)]
    pub browser: bool,
    /// The local PostgreSQL and Redis the suite runs against.
    #[serde(default)]
    pub services: ServiceSettings,
    /// Machine settings of the disaster recovery drills.
    #[serde(default)]
    pub drills: DrillSettings,
    /// The values of the live tests by name (credentials, endpoints, models): a test that names a
    /// key absent here is skipped in `local` mode and fails in `release` and `record` mode.
    #[serde(default)]
    pub live: BTreeMap<String, String>,
}

/// `[services]`: the shared local services.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ServiceSettings {
    /// Admin URL of the dedicated PostgreSQL maintenance database.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pg_admin_url: Option<String>,
    /// Single-node Redis URL.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub redis_url: Option<String>,
}

/// `[drills]`: where the drills find their PostgreSQL client programs.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DrillSettings {
    /// Directory of `pg_dump` and `pg_restore` of the test server's major version; unset: `PATH`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pg_client_bin_dir: Option<PathBuf>,
}

impl TestSettings {
    /// Reads the settings file at `path`. Only an absent file reads as the defaults (every value
    /// unset, `local` mode); a file that cannot be read or parsed, an unknown key or a `[live]`
    /// name that is not an upper-case setting name is an error, never read as unset. The error
    /// names the line and the key but not the refused value, so a credential never reaches a log.
    pub fn load(path: &Path) -> Result<TestSettings, XtaskError> {
        let error = |message: String| XtaskError::TestSettings {
            path: path.to_path_buf(),
            message,
        };
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Ok(TestSettings::default());
            }
            Err(err) => return Err(error(err.to_string())),
        };
        let settings: TestSettings = toml::from_str(&text).map_err(|err| {
            let line = err.span().map_or(0, |span| {
                text.get(..span.start)
                    .map_or(0, |head| head.matches('\n').count())
                    + 1
            });
            error(format!(
                "line {line}: {}",
                without_value(err.message(), &text, err.span())
            ))
        })?;
        if let Some(name) = settings.live.keys().find(|name| !is_setting_name(name)) {
            return Err(error(format!(
                "`[live]` key `{name}` is not an upper-case setting name ([A-Z][A-Z0-9_]*)"
            )));
        }
        Ok(settings)
    }
}

/// `message` with the value at `span` of `text` replaced by `<value>` (a parser names the value
/// it refused, and a value may be a credential); a span that is a key (followed by `=`) is kept.
fn without_value(message: &str, text: &str, span: Option<std::ops::Range<usize>>) -> String {
    let Some(span) = span else {
        return message.to_owned();
    };
    let is_key = text
        .get(span.end..)
        .is_some_and(|rest| rest.trim_start().starts_with('='));
    let value = text
        .get(span)
        .map(|token| token.trim().trim_matches(['"', '\'']))
        .unwrap_or_default();
    if is_key || value.is_empty() {
        message.to_owned()
    } else {
        message.replace(value, "<value>")
    }
}

fn is_setting_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    bytes.next().is_some_and(|b| b.is_ascii_uppercase())
        && bytes.all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
}
const SCHEMA_PATH: &str = "scripts/schema.sql";
const PREFIX: &str = "litellm_rust_";
const TAG_LEN: usize = 8;
const ULID_LEN: usize = 26;

/// Which owned database a name refers to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DbKind {
    /// Long-lived development database.
    Dev,
    /// Template database holding the applied schema.
    Template,
    /// Per-test database cloned from the template (or empty).
    Case(ulid::Ulid),
}

/// First 8 hex digits of the SHA-256 of the canonical absolute workspace path.
pub fn workspace_tag(root: &Path) -> Result<String, XtaskError> {
    let canonical = std::fs::canonicalize(root)?;
    let digest = Sha256::digest(canonical.as_os_str().as_encoded_bytes());
    Ok(hex::encode(digest).chars().take(TAG_LEN).collect())
}

/// Database name for `kind` in the workspace identified by `tag`.
pub fn owned_db_name(tag: &str, kind: &DbKind) -> String {
    match kind {
        DbKind::Dev => format!("{PREFIX}{tag}_dev"),
        DbKind::Template => format!("{PREFIX}{tag}_tpl"),
        DbKind::Case(id) => format!("{PREFIX}{tag}_t_{}", id.to_string().to_lowercase()),
    }
}

/// Refuses every name outside the owned namespace.
pub fn assert_owned_name(name: &str) -> Result<(), XtaskError> {
    if is_owned_name(name) {
        Ok(())
    } else {
        Err(XtaskError::ForeignDatabase(name.to_owned()))
    }
}

/// Whether `name` is an owned per-test case database (`litellm_rust_<tag>_t_<ulid>`).
pub fn is_case_name(name: &str) -> bool {
    is_owned_name(name) && name.contains("_t_")
}

fn is_owned_name(name: &str) -> bool {
    let Some(rest) = name.strip_prefix(PREFIX) else {
        return false;
    };
    let Some((tag, kind)) = rest.split_once('_') else {
        return false;
    };
    let tag_ok =
        tag.len() == TAG_LEN && tag.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    let kind_ok = match kind {
        "dev" | "tpl" => true,
        _ => kind.strip_prefix("t_").is_some_and(|id| {
            id.len() == ULID_LEN && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'z'))
        }),
    };
    tag_ok && kind_ok
}

/// An owned database reached through a maintenance-database admin URL.
#[derive(Debug, Clone)]
pub struct DbTarget {
    /// Admin URL pointing at the dedicated maintenance database.
    pub admin_url: Url,
    /// Owned database name.
    pub name: String,
}

impl DbTarget {
    /// The admin URL with its database replaced by `name`; the query (`host`, `port`, ...) is kept.
    pub fn url(&self) -> Url {
        let mut url = self.admin_url.clone();
        url.set_path(&format!("/{}", self.name));
        url
    }
}

/// `createdb --maintenance-db=<admin> [-T template] <name>`.
pub fn create(target: &DbTarget, template: Option<&str>) -> Result<(), XtaskError> {
    assert_owned_name(&target.name)?;
    let mut cmd = Command::new("createdb");
    cmd.arg(format!("--maintenance-db={}", target.admin_url));
    if let Some(tpl) = template {
        assert_owned_name(tpl)?;
        cmd.args(["-T", tpl]);
    }
    cmd.arg(&target.name);
    run(cmd, "createdb")
}

/// Ends this role's other sessions on `target`, then `dropdb --if-exists`.
///
/// `dropdb --force` is not used: it signals every backend attached to the database and fails
/// with `permission denied to terminate process` as soon as one has no advertised role (an
/// autovacuum worker, a session still starting up) while the owned-database role is neither
/// superuser nor `pg_signal_backend` (seen in the PostgreSQL log: each leaked case database
/// carries that error). A plain `DROP DATABASE` itself cancels autovacuum workers and waits for
/// exiting sessions, so only the sessions this role may terminate are ended explicitly.
pub fn drop(target: &DbTarget) -> Result<(), XtaskError> {
    assert_owned_name(&target.name)?;
    // `assert_owned_name` limits the name to `[0-9a-z_]`, so it is safe inside a SQL literal.
    let terminate = format!(
        "SELECT pg_terminate_backend(pid) FROM pg_stat_activity \
         WHERE datname = '{}' AND usename = current_user AND pid <> pg_backend_pid()",
        target.name
    );
    let mut cmd = Command::new("psql");
    cmd.args(["-X", "-q", "-A", "-t", "-v", "ON_ERROR_STOP=1", "-c"])
        .arg(terminate)
        .arg(target.admin_url.as_str());
    run(cmd, "psql")?;
    let mut cmd = Command::new("dropdb");
    cmd.arg("--if-exists")
        .arg(format!("--maintenance-db={}", target.admin_url))
        .arg(&target.name);
    run(cmd, "dropdb")
}

/// Names of the owned per-test case databases (`litellm_rust_<tag>_t_<ulid>`) of the workspace
/// tagged `tag`, read from `pg_database` through the maintenance database at `admin_url`.
pub fn list_case_databases(admin_url: &Url, tag: &str) -> Result<Vec<String>, XtaskError> {
    let mut cmd = Command::new("psql");
    cmd.args(["-X", "-q", "-A", "-t", "-v", "ON_ERROR_STOP=1", "-c"])
        .arg("SELECT datname FROM pg_database WHERE datname LIKE 'litellm\\_rust\\_%'")
        .arg(admin_url.as_str());
    let listed = output(cmd, "psql")?;
    let prefix = format!("{PREFIX}{tag}_t_");
    Ok(listed
        .lines()
        .map(str::trim)
        .filter(|name| name.starts_with(&prefix) && is_case_name(name))
        .map(str::to_owned)
        .collect())
}

fn run(cmd: Command, program: &'static str) -> Result<(), XtaskError> {
    output(cmd, program).map(|_| ())
}

/// Runs `cmd` and returns its stdout, or its exit status and stderr when it fails.
fn output(mut cmd: Command, program: &'static str) -> Result<String, XtaskError> {
    let out = cmd.output()?;
    if out.status.success() {
        return Ok(String::from_utf8_lossy(&out.stdout).into_owned());
    }
    Err(XtaskError::Command {
        program,
        status: out.status.code().unwrap_or(-1),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
    })
}

/// Hex SHA-256 of the bytes of `scripts/schema.sql`.
pub fn schema_sha256(root: &Path) -> Result<String, XtaskError> {
    Ok(hex::encode(Sha256::digest(std::fs::read(
        root.join(SCHEMA_PATH),
    )?)))
}

/// Drops and recreates `target`, then applies `scripts/schema.sql` in one transaction with
/// its hash recorded in `schema_meta`.
pub fn reset(root: &Path, target: &DbTarget) -> Result<(), XtaskError> {
    assert_owned_name(&target.name)?;
    let hash = schema_sha256(root)?;
    drop(target)?;
    create(target, None)?;
    let mut cmd = Command::new("psql");
    cmd.args(["-X", "-q", "-1", "-v", "ON_ERROR_STOP=1", "-v"])
        .arg(format!("schema_sha256={hash}"))
        .arg("-f")
        .arg(root.join(SCHEMA_PATH))
        .arg(target.url().as_str());
    run(cmd, "psql")
}

/// The owned database of `kind` for the workspace at `root`, reached through
/// `services.pg_admin_url` of the machine settings file [`TEST_SETTINGS_PATH`]: the same instance
/// and namespace the suite uses, so the template it clones is the one `db-reset tpl` rebuilds.
pub fn target_from_settings(root: &Path, kind: &DbKind) -> Result<DbTarget, XtaskError> {
    let settings = TestSettings::load(&root.join(TEST_SETTINGS_PATH))?;
    let raw = settings
        .services
        .pg_admin_url
        .ok_or(XtaskError::MissingSetting("services.pg_admin_url"))?;
    Ok(DbTarget {
        admin_url: Url::parse(&raw)?,
        name: owned_db_name(&workspace_tag(root)?, kind),
    })
}

/// Rebuilds the dev database from `scripts/schema.sql`, then regenerates (or with `check`
/// verifies) the offline `.sqlx` metadata of every query in the workspace against it.
pub fn sqlx_prepare(root: &Path, check: bool) -> Result<(), XtaskError> {
    let dev = target_from_settings(root, &DbKind::Dev)?;
    reset(root, &dev)?;
    let mut cmd = Command::new("cargo");
    cmd.current_dir(root)
        .args(["sqlx", "prepare", "--workspace"]);
    if check {
        cmd.arg("--check");
    }
    cmd.args([
        "--",
        "--all-targets",
        "--profile",
        "release-fast",
        "--keep-going",
    ])
    .env("DATABASE_URL", dev.url().as_str())
    .env("SQLX_OFFLINE", "false");
    run(cmd, "cargo sqlx prepare")
}
