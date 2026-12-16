//! Gating of tests that need live external dependencies (cloud credentials, network), by the
//! settings of [`crate::env::settings`].

use std::collections::BTreeMap;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::Path;
use std::sync::{Mutex, OnceLock, PoisonError};

pub use xtask::db::TestMode;
use xtask::db::TestSettings;

use crate::env::settings;
use crate::{SupportError, workspace_root};

/// The name of the `network` switch among the names a test requires: present when
/// `network = true`.
pub const NETWORK: &str = "network";
/// The name of the `browser` switch among the names a test requires: present when
/// `browser = true`.
pub const BROWSER: &str = "browser";

/// The `mode` setting (unset means `local`).
pub fn mode() -> Result<TestMode, SupportError> {
    Ok(settings()?.mode)
}

/// The value of the setting `name`: the `network` and `browser` switches when on, otherwise
/// the `[live]` entry of that name.
fn lookup(settings: &TestSettings, name: &str) -> Option<String> {
    match name {
        NETWORK => settings.network.then(|| "true".to_owned()),
        BROWSER => settings.browser.then(|| "true".to_owned()),
        _ => settings.live.get(name).cloned(),
    }
}

/// Whether the setting `name` is present (see [`require`] for the names).
pub fn present(name: &str) -> Result<bool, SupportError> {
    Ok(lookup(settings()?, name).is_some())
}

/// Returns `true` when nothing is missing. Otherwise `Local` appends
/// `<test>\tmissing: A,B` to `skip_log` and returns `false`; other modes fail.
pub fn evaluate(
    mode: TestMode,
    test: &str,
    missing: &[&str],
    skip_log: &Path,
) -> Result<bool, SupportError> {
    if missing.is_empty() {
        return Ok(true);
    }
    let joined = missing.join(",");
    if mode != TestMode::Local {
        return Err(SupportError::MissingLiveDependency {
            test: test.to_owned(),
            missing: missing.iter().map(|m| (*m).to_owned()).collect(),
        });
    }
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(skip_log)?;
    // One `write_all` of the complete row: an `O_APPEND` write is not interleaved with other
    // writers, which `writeln!` (several partial writes) would allow.
    file.write_all(format!("{test}\tmissing: {joined}\n").as_bytes())?;
    eprintln!("SKIPPED {test}: missing {joined}");
    Ok(false)
}

static SKIP_LOG: OnceLock<std::path::PathBuf> = OnceLock::new();
static SKIP_LOG_INIT: Mutex<()> = Mutex::new(());

/// `dist/test_suite/skipped.tsv`, truncated on the first call in each test process.
pub fn skip_log() -> Result<&'static Path, SupportError> {
    if let Some(path) = SKIP_LOG.get() {
        return Ok(path);
    }
    let _guard = SKIP_LOG_INIT.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(path) = SKIP_LOG.get() {
        return Ok(path);
    }
    let dir = workspace_root().join("dist/test_suite");
    std::fs::create_dir_all(&dir)?;
    let path = dir.join("skipped.tsv");
    std::fs::File::create(&path)?;
    Ok(SKIP_LOG.get_or_init(|| path))
}

const OPPORTUNISTIC_REASON: &str = "missing: no opportunistic sample (adr_010 §2)";

/// Records that a test has no opportunistic sample to run against, in every mode.
pub fn skip_opportunistic(test: &str, skip_log: &Path) -> Result<(), SupportError> {
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(skip_log)?;
    file.write_all(format!("{test}\t{OPPORTUNISTIC_REASON}\n").as_bytes())?;
    eprintln!("SKIPPED {test}: no opportunistic sample");
    Ok(())
}

/// A non-empty optional setting of a live test whose required settings are checked by `require`.
pub fn optional(name: &str) -> Result<Option<String>, SupportError> {
    Ok(lookup(settings()?, name).filter(|value| !value.is_empty()))
}

/// Collects the settings `names` (`[live]` keys, [`NETWORK`], [`BROWSER`]): all present gives
/// `Some`; otherwise the test is skipped (`Local`, `None`) or fails (`Release`/`Record`).
pub fn require(
    test: &str,
    names: &[&str],
) -> Result<Option<BTreeMap<String, String>>, SupportError> {
    let settings = settings()?;
    let mut found = BTreeMap::new();
    let mut missing = Vec::new();
    for name in names {
        match lookup(settings, name) {
            Some(value) => {
                found.insert((*name).to_owned(), value);
            }
            None => missing.push(*name),
        }
    }
    let ok = if missing.is_empty() {
        true
    } else {
        evaluate(settings.mode, test, &missing, skip_log()?)?
    };
    Ok(ok.then_some(found))
}

/// The libtest id of the test it expands in: the module path below the test crate root and the
/// function name (`infra_redis::client::cluster_keys_with_same_tag_land_in_one_slot`), which is the
/// id of a `skipped.tsv` row and of `docs/parity/live_debts.toml`. It is derived, never typed, so a
/// skip row cannot name another id than the test that wrote it. Expand it in the test function
/// itself (an async test body counts), not in a helper that several tests share.
#[macro_export]
macro_rules! test_id {
    () => {{
        fn here() {}
        $crate::live::test_id_of(::std::any::type_name_of_val(&here))
    }};
}

/// The libtest id from the type name of the `here` function that `test_id!` declares in a test:
/// drops the crate name, the `{{closure}}` segments of an async body and the trailing `here`.
pub fn test_id_of(type_name: &str) -> String {
    let segments: Vec<&str> = type_name
        .split("::")
        .skip(1)
        .filter(|segment| *segment != "{{closure}}")
        .collect();
    segments
        .split_last()
        .map(|(_, path)| path.join("::"))
        .unwrap_or_default()
}
