//! The test environment (see `tests/test_suite/ENVIRONMENT.md`): the suite's settings and the
//! local services they name.
//!
//! Every setting of the suite comes through [`settings`], read once per process from one file and
//! never from environment variables (global rule 15, rulings 40 and 248). The file is the strict
//! run's [`RUN_TEST_SETTINGS_FILE`] in the profile directory of the running executable when
//! `xtask release` has written one there, otherwise the machine file [`TEST_SETTINGS_PATH`];
//! [`TestSettings::load`] parses both and fails closed.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use url::Url;
use xtask::db::{RUN_TEST_SETTINGS_FILE, TEST_SETTINGS_PATH, TestSettings};

use crate::{SupportError, workspace_root};

/// Resolved test service configuration.
#[derive(Debug)]
pub struct TestEnv {
    /// Admin URL of the dedicated PostgreSQL maintenance database.
    pub pg_admin_url: Url,
    /// Single-node Redis URL.
    pub redis_url: String,
    /// Workspace tag shared by database names and Redis key prefixes.
    pub workspace_tag: String,
}

static ENV: OnceLock<TestEnv> = OnceLock::new();
static SETTINGS: OnceLock<TestSettings> = OnceLock::new();

impl TestEnv {
    /// Loads the services once per process; an unset `services.pg_admin_url` or
    /// `services.redis_url` is an error.
    pub fn get() -> Result<&'static TestEnv, SupportError> {
        if let Some(env) = ENV.get() {
            return Ok(env);
        }
        let services = &settings()?.services;
        let pg = services
            .pg_admin_url
            .as_deref()
            .ok_or(SupportError::MissingService("services.pg_admin_url"))?;
        let redis_url = services
            .redis_url
            .clone()
            .ok_or(SupportError::MissingService("services.redis_url"))?;
        let built = TestEnv {
            pg_admin_url: Url::parse(pg)?,
            redis_url,
            workspace_tag: xtask::db::workspace_tag(&workspace_root())?,
        };
        Ok(ENV.get_or_init(|| built))
    }
}

/// The settings of this process, read once from [`settings_path`]. A file that cannot be read
/// or parsed is an error on every call, never read as unset.
pub fn settings() -> Result<&'static TestSettings, SupportError> {
    if let Some(settings) = SETTINGS.get() {
        return Ok(settings);
    }
    let loaded = TestSettings::load(&settings_path()?)?;
    Ok(SETTINGS.get_or_init(|| loaded))
}

/// The settings file of this process: the run settings next to the running executable when they
/// exist (see [`run_settings_path`]), otherwise the machine file under the workspace root.
pub fn settings_path() -> Result<PathBuf, SupportError> {
    let exe = std::env::current_exe()?;
    if let Some(run) = run_settings_path(&exe)
        && run.try_exists()?
    {
        return Ok(run);
    }
    Ok(workspace_root().join(TEST_SETTINGS_PATH))
}

/// Where `xtask release` puts the run settings for the executable `exe`: its profile directory
/// (see [`profile_dir`]).
pub fn run_settings_path(exe: &Path) -> Option<PathBuf> {
    Some(profile_dir(exe)?.join(RUN_TEST_SETTINGS_FILE))
}

/// The path of the workspace bin `name` in the profile directory of the running executable, where
/// the build of the workspace puts it whatever the target directory is. The bin may be missing.
pub fn workspace_bin(name: &str) -> Result<PathBuf, SupportError> {
    let exe = std::env::current_exe()?;
    profile_dir(&exe)
        .map(|dir| dir.join(name))
        .ok_or_else(|| SupportError::Command(format!("unexpected test binary path {exe:?}")))
}

/// The profile directory `<target>/<profile>/` of the executable `exe`: the executable's own
/// directory for a bin; a test executable is in `build/<package>/<hash>/out/` under it.
fn profile_dir(exe: &Path) -> Option<&Path> {
    let dir = exe.parent()?;
    if dir.file_name() == Some(OsStr::new("out")) {
        dir.ancestors().nth(4)
    } else {
        Some(dir)
    }
}
