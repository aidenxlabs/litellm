use std::path::{Path, PathBuf};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use litellm_test_suite::live::{evaluate, mode, skip_log};
use litellm_test_suite::workspace_root;
use rand::RngCore;

mod audit;
mod compose;
mod crypto;
mod docker;
mod helm;
mod helm_render;
mod homebrew;
mod release;
mod terraform_modules;

pub(crate) const NETWORK_VAR: &str = litellm_test_suite::live::NETWORK;
/// Where the gateway image puts the PDF worker (`deploy/docker/Dockerfile`); every deploy
/// bootstrap names it in `rag.pdf_worker_path` ([协调方按推荐裁定 2026-12-07：ruling 154]).
pub(crate) const IMAGE_PDF_WORKER: &str = "/litellm-pdf-worker";

pub(crate) fn repo_path(rel: &str) -> PathBuf {
    workspace_root().join(rel)
}

pub(crate) fn read_text(rel: &str) -> String {
    std::fs::read_to_string(repo_path(rel)).unwrap_or_else(|e| panic!("{rel}: {e}"))
}

pub(crate) fn read_yaml(rel: &str) -> serde_yaml::Value {
    let mut value: serde_yaml::Value =
        serde_yaml::from_str(&read_text(rel)).unwrap_or_else(|e| panic!("{rel}: {e}"));
    value
        .apply_merge()
        .unwrap_or_else(|e| panic!("{rel}: merge keys: {e}"));
    value
}

pub(crate) fn read_json(rel: &str) -> serde_json::Value {
    litellm_test_suite::read_json(&repo_path(rel)).unwrap_or_else(|e| panic!("{rel}: {e}"))
}

pub(crate) fn file_names(rel_dir: &str) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(repo_path(rel_dir))
        .unwrap_or_else(|e| panic!("{rel_dir}: {e}"))
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

pub(crate) fn on_path(program: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|paths| {
        std::env::split_paths(&paths).any(|dir| Path::new(&dir).join(program).is_file())
    })
}

pub(crate) fn require_live(test: &str, tools: &[&str], network: bool) -> bool {
    let mut missing: Vec<&str> = tools
        .iter()
        .copied()
        .filter(|tool| !on_path(tool))
        .collect();
    if network && !litellm_test_suite::live::present(NETWORK_VAR).unwrap() {
        missing.push(NETWORK_VAR);
    }
    evaluate(mode().unwrap(), test, &missing, skip_log().unwrap()).unwrap()
}

pub(crate) fn parse_duration_seconds(text: &str) -> u64 {
    let (digits, unit) = text.split_at(text.len() - 1);
    let number: u64 = digits
        .parse()
        .unwrap_or_else(|e| panic!("duration `{text}`: {e}"));
    match unit {
        "s" => number,
        "m" => number * 60,
        "h" => number * 3600,
        other => panic!("duration `{text}`: unsupported unit `{other}`"),
    }
}

pub(crate) fn worst_case_shutdown_seconds(
    shutdown_grace: u64,
    close_timeout: u64,
    drain_timeout: Option<u64>,
) -> u64 {
    drain_timeout.unwrap_or(0) + 2 * shutdown_grace + 5 + close_timeout + 5
}

pub(crate) fn check_config_env() -> Vec<(&'static str, String)> {
    let mut kek = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut kek);
    vec![
        (
            "LITELLM_PG_URL",
            "postgres://litellm@127.0.0.1:5432/litellm".to_owned(),
        ),
        (
            "LITELLM_PG_LISTEN_URL",
            "postgres://litellm@127.0.0.1:5432/litellm".to_owned(),
        ),
        ("LITELLM_REDIS_URL", "redis://127.0.0.1:6379".to_owned()),
        ("LITELLM_KEK_K1", STANDARD.encode(kek)),
        ("LITELLM_MASTER_KEY", hex::encode([7u8; 24])),
        ("LITELLM_DRAIN_TOKEN", hex::encode([9u8; 12])),
    ]
}

/// The memory the gateway needs without PDF workers, in MiB (design §8.27.4,
/// [协调方按推荐裁定 2026-12-07：ruling 168]).
pub(crate) const GATEWAY_BASELINE_MIB: u64 = 1024;
/// `rag.pdf_worker_memory_mib` when the bootstrap does not set it (the server's `RagSection`).
const DEFAULT_PDF_WORKER_MEMORY_MIB: u64 = 1024;

/// The smallest container memory limit for a bootstrap whose `[rag]` section is `rag`: the
/// gateway baseline plus `pdf_max_concurrent` workers of `pdf_worker_memory_mib` each, the keys
/// the bootstrap leaves out at their defaults.
pub(crate) fn required_memory_mib(rag: Option<&toml::Table>) -> u64 {
    let key = |name: &str, default: u64| match rag.and_then(|rag| rag.get(name)) {
        Some(value) => u64::try_from(value.as_integer().expect(name)).unwrap(),
        None => default,
    };
    let default_workers =
        u64::try_from(litellm_domain::platform::limits::DEFAULT_PDF_EXTRACTIONS).unwrap();
    let workers = key("pdf_max_concurrent", default_workers);
    GATEWAY_BASELINE_MIB + workers * key("pdf_worker_memory_mib", DEFAULT_PDF_WORKER_MEMORY_MIB)
}

/// A Docker (`3g`, `512m`) or Kubernetes (`3Gi`, `512Mi`) memory quantity in MiB.
pub(crate) fn memory_mib(quantity: &str) -> u64 {
    let (digits, factor) = [("Gi", 1024), ("Mi", 1), ("g", 1024), ("m", 1)]
        .iter()
        .find_map(|(unit, factor)| quantity.strip_suffix(unit).map(|digits| (digits, *factor)))
        .unwrap_or_else(|| panic!("memory quantity `{quantity}` has no supported unit"));
    digits
        .parse::<u64>()
        .unwrap_or_else(|e| panic!("memory quantity `{quantity}`: {e}"))
        * factor
}

/// The `rag.pdf_worker_path` line of a deploy bootstrap that names the image's PDF worker.
pub(crate) fn image_pdf_worker_line() -> String {
    format!("pdf_worker_path = \"{IMAGE_PDF_WORKER}\"")
}

/// Runs `check-config` on a deploy bootstrap. The bootstrap must name the image's PDF worker;
/// `check-config` requires that path to be a file, so on this host it is replaced by the worker
/// the workspace build put next to the server binary, and the rest is checked as written.
pub(crate) fn check_config_passes(case: &str, bootstrap_toml: &str) {
    let named = image_pdf_worker_line();
    assert!(
        bootstrap_toml.contains(&named),
        "{case}: the bootstrap does not name the image's PDF worker (`{named}`)"
    );
    let host_worker = litellm_test_suite::server::binary_path()
        .unwrap()
        .with_file_name("litellm-pdf-worker");
    let host_line = format!(
        "pdf_worker_path = {}",
        toml::Value::from(host_worker.to_str().unwrap())
    );
    let dir = litellm_test_suite::dist_dir(case).unwrap();
    let path = dir.join("litellm.toml");
    std::fs::write(&path, bootstrap_toml.replace(&named, &host_line)).unwrap();
    let env = check_config_env();
    let env: Vec<(&str, &str)> = env.iter().map(|(k, v)| (*k, v.as_str())).collect();
    let out =
        litellm_test_suite::server::run(&["check-config", path.to_str().unwrap()], &env).unwrap();
    assert_eq!(
        out.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

pub(crate) fn at<'a>(value: &'a serde_yaml::Value, path: &str) -> &'a serde_yaml::Value {
    path.split('.').fold(value, |current, key| &current[key])
}
