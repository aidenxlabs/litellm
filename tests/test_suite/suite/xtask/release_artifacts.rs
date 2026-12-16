//! `xtask release-artifacts` (design §8.27.4 "发布", ruling 219): the release-commit check, the
//! reproducible CLI archive, the asset allowlist behind `SHA256SUMS` and the formula rendered from
//! it, and the build commands. Nothing here builds or publishes.

use std::io::Read as _;
use std::path::Path;
use std::process::Command;

use ::xtask::release_artifacts::{
    CHECKSUMS_FILE, FORMULA_FILE, WINDOWS_TARGET, chart_package_command, check_cli_target,
    checksums_text, cli_archive, cli_build_command, expected_assets, release_version, vsix_asset,
    vsix_package_command, windows_asset, write_checksums_and_formula,
};
use ::xtask::release_check::{
    FORMULA_TARGETS, asset_name, chart_package_version, parse_checksums, verify_formula,
};
use litellm_test_suite::dist_dir;
use sha2::{Digest, Sha256};

use super::release::{commit, git, repo};
use crate::deploy::read_text;

const VERSION: &str = "1.2.3";
const CHART_ASSET: &str = "litellm-1.2.3.tgz";

fn args_of(command: &Command) -> Vec<String> {
    command
        .get_args()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect()
}

fn octal(field: &[u8]) -> u64 {
    let text = String::from_utf8_lossy(field);
    u64::from_str_radix(text.trim_matches(|c: char| c == '\0' || c == ' '), 8).unwrap()
}

#[test]
fn cli_archive_holds_only_the_litellm_binary_at_mode_0755_and_is_reproducible() {
    let binary: Vec<u8> = (0..1300u32).map(|i| (i % 251) as u8).collect();
    let archive = cli_archive(&binary, 1_765_000_000).unwrap();
    assert_eq!(archive, cli_archive(&binary, 1_765_000_000).unwrap());
    assert_ne!(archive, cli_archive(&binary, 1_765_000_001).unwrap());

    let mut tar = Vec::new();
    flate2::read::GzDecoder::new(archive.as_slice())
        .read_to_end(&mut tar)
        .unwrap();
    assert_eq!(tar.len() % 512, 0);
    let header = &tar[..512];
    assert_eq!(&header[..8], b"litellm\0");
    assert_eq!(&header[100..108], b"0000755\0");
    assert_eq!(octal(&header[108..116]), 0, "uid");
    assert_eq!(octal(&header[116..124]), 0, "gid");
    assert_eq!(octal(&header[124..136]), binary.len() as u64);
    assert_eq!(octal(&header[136..148]), 1_765_000_000);
    assert_eq!(header[156], b'0', "a regular file");
    assert_eq!(&header[257..265], b"ustar\x0000");
    let sum: u64 = header
        .iter()
        .enumerate()
        .map(|(at, byte)| {
            if (148..156).contains(&at) {
                32
            } else {
                u64::from(*byte)
            }
        })
        .sum();
    assert_eq!(octal(&header[148..156]), sum, "header checksum");
    assert_eq!(&tar[512..512 + binary.len()], binary.as_slice());
    let data_end = 512 + binary.len().div_ceil(512) * 512;
    assert!(
        tar[512 + binary.len()..].iter().all(|byte| *byte == 0),
        "padding and the end-of-archive blocks are zero"
    );
    assert_eq!(
        tar.len(),
        data_end + 1024,
        "one member, then two zero blocks"
    );
}

/// A release directory of `VERSION` with every asset and leftovers of a previous `finish`.
fn release_dir(case: &str) -> std::path::PathBuf {
    let dir = dist_dir(case).unwrap();
    for name in expected_assets(VERSION, CHART_ASSET) {
        std::fs::write(dir.join(&name), format!("bytes of {name}")).unwrap();
    }
    std::fs::write(dir.join(CHECKSUMS_FILE), "stale").unwrap();
    std::fs::write(dir.join(FORMULA_FILE), "stale").unwrap();
    dir
}

#[test]
fn expected_assets_are_the_formula_archives_windows_chart_and_extension() {
    let names = expected_assets(VERSION, CHART_ASSET);
    for target in FORMULA_TARGETS {
        assert!(names.contains(&asset_name(VERSION, target)), "{target}");
    }
    assert!(names.contains(&windows_asset(VERSION)));
    assert!(windows_asset(VERSION).contains(WINDOWS_TARGET));
    assert!(names.contains(&CHART_ASSET.to_owned()));
    assert!(names.contains(&vsix_asset(VERSION)));
    assert_eq!(names.len(), FORMULA_TARGETS.len() + 3);
}

#[test]
fn checksums_cover_exactly_the_expected_assets_sorted_by_name() {
    let dir = release_dir("release_artifacts_checksums");
    let expected = expected_assets(VERSION, CHART_ASSET);
    let text = checksums_text(&dir, &expected).unwrap();
    let names: Vec<&str> = text
        .lines()
        .map(|line| line.split_once("  ").unwrap().1)
        .collect();
    let mut sorted = names.clone();
    sorted.sort_unstable();
    assert_eq!(names, sorted);
    assert_eq!(names.len(), expected.len());
    assert!(!names.contains(&CHECKSUMS_FILE) && !names.contains(&FORMULA_FILE));
    let table = parse_checksums(&text).unwrap();
    for name in &expected {
        assert_eq!(
            table[name],
            hex::encode(Sha256::digest(format!("bytes of {name}"))),
            "{name}"
        );
    }
}

#[test]
fn checksums_refuse_a_missing_asset_an_unlisted_file_and_a_directory() {
    let expected = expected_assets(VERSION, CHART_ASSET);

    let dir = release_dir("release_artifacts_missing_asset");
    let windows = windows_asset(VERSION);
    std::fs::remove_file(dir.join(&windows)).unwrap();
    let err = checksums_text(&dir, &expected).unwrap_err();
    assert_eq!(
        err.to_string(),
        format!("release check failed: missing release assets: {windows}")
    );

    let dir = release_dir("release_artifacts_unlisted_file");
    std::fs::write(dir.join("notes.txt"), "draft").unwrap();
    let err = checksums_text(&dir, &expected).unwrap_err();
    assert!(
        err.to_string()
            .contains("`notes.txt` is not a release asset"),
        "{err}"
    );

    let dir = release_dir("release_artifacts_directory");
    std::fs::create_dir(dir.join("nested")).unwrap();
    let err = checksums_text(&dir, &expected).unwrap_err();
    assert!(
        err.to_string().contains("`nested` is not a regular file"),
        "{err}"
    );
}

#[test]
fn finish_writes_checksums_and_a_formula_that_verifies_against_them() {
    let dir = release_dir("release_artifacts_finish");
    let expected = expected_assets(VERSION, CHART_ASSET);
    let template = read_text("deploy/homebrew/litellm.rb");
    write_checksums_and_formula(&dir, VERSION, &expected, &template).unwrap();
    let checksums = std::fs::read_to_string(dir.join(CHECKSUMS_FILE)).unwrap();
    let formula = std::fs::read_to_string(dir.join(FORMULA_FILE)).unwrap();
    let table = parse_checksums(&checksums).unwrap();
    verify_formula(&formula, VERSION, &table).unwrap();
    assert_eq!(table.len(), expected.len());
    assert!(!table.contains_key(FORMULA_FILE));
    let mac = asset_name(VERSION, "aarch64-apple-darwin");
    assert!(formula.contains(&format!("sha256 \"{}\"", table[&mac])));
}

#[test]
fn finish_leaves_no_checksums_or_formula_when_an_asset_is_missing() {
    let dir = release_dir("release_artifacts_finish_refused");
    std::fs::remove_file(dir.join(CHECKSUMS_FILE)).unwrap();
    std::fs::remove_file(dir.join(FORMULA_FILE)).unwrap();
    std::fs::remove_file(dir.join(asset_name(VERSION, "x86_64-unknown-linux-musl"))).unwrap();
    let expected = expected_assets(VERSION, CHART_ASSET);
    let template = read_text("deploy/homebrew/litellm.rb");
    assert!(write_checksums_and_formula(&dir, VERSION, &expected, &template).is_err());
    assert!(!dir.join(CHECKSUMS_FILE).exists());
    assert!(!dir.join(FORMULA_FILE).exists());
}

fn release_tree(case: &str, version: &str) -> std::path::PathBuf {
    let dir = repo(case);
    commit(
        &dir,
        "Cargo.toml",
        &format!("[workspace.package]\nversion = \"{version}\"\n"),
    );
    commit(
        &dir,
        "deploy/helm/litellm/Chart.yaml",
        &format!("apiVersion: v2\nname: litellm\nversion: {version}\nappVersion: \"{version}\"\n"),
    );
    commit(
        &dir,
        "clients/vscode/package.json",
        &format!("{{\"name\":\"litellm-vscode\",\"version\":\"{version}\"}}"),
    );
    dir
}

#[test]
fn release_version_requires_a_clean_tree_with_the_tag_on_head() {
    let dir = release_tree("release_artifacts_release_commit", VERSION);
    let err = release_version(&dir, "v1.2.3").unwrap_err();
    assert!(
        err.to_string()
            .contains("release tag `v1.2.3` does not exist"),
        "{err}"
    );

    git(&dir, &["tag", "v1.2.3"]);
    assert_eq!(release_version(&dir, "v1.2.3").unwrap(), VERSION);

    std::fs::write(dir.join("stray.txt"), "x").unwrap();
    let err = release_version(&dir, "v1.2.3").unwrap_err();
    assert!(err.to_string().contains("not clean"), "{err}");
    std::fs::remove_file(dir.join("stray.txt")).unwrap();

    commit(&dir, "README.md", "after the tag");
    let err = release_version(&dir, "v1.2.3").unwrap_err();
    assert!(err.to_string().contains("is not on HEAD"), "{err}");
}

#[test]
fn release_version_refuses_versions_that_disagree_with_the_tag() {
    let dir = release_tree("release_artifacts_version_mismatch", VERSION);
    commit(
        &dir,
        "deploy/helm/litellm/Chart.yaml",
        "apiVersion: v2\nname: litellm\nversion: 1.2.3\nappVersion: \"1.2.2\"\n",
    );
    git(&dir, &["tag", "v1.2.3"]);
    let err = release_version(&dir, "v1.2.3").unwrap_err();
    assert!(
        err.to_string().contains("helm chart appVersion is 1.2.2"),
        "{err}"
    );

    let dir = release_tree("release_artifacts_tag_mismatch", VERSION);
    git(&dir, &["tag", "v1.2.4"]);
    let err = release_version(&dir, "v1.2.4").unwrap_err();
    assert!(
        err.to_string()
            .contains("disagrees with the workspace version 1.2.3"),
        "{err}"
    );
}

#[test]
fn release_version_refuses_a_pre_release_client() {
    let dir = release_tree("release_artifacts_pre_release_client", "0.9.0");
    commit(
        &dir,
        "crates/client/Cargo.toml",
        "[package]\nname = \"litellm-client\"\nversion.workspace = true\n",
    );
    commit(
        &dir,
        "console/openapi/admin.json",
        r#"{"paths":{"/admin/v1/keys":{}}}"#,
    );
    git(&dir, &["tag", "v0.9.0"]);
    let err = release_version(&dir, "v0.9.0").unwrap_err();
    assert!(err.to_string().contains("0.y.z pre-release"), "{err}");
}

#[test]
fn cli_build_uses_the_release_profile_the_lock_file_and_the_named_target() {
    let root = Path::new("/r");
    let build = cli_build_command(root, "x86_64-unknown-linux-musl");
    assert_eq!(build.get_program(), "cargo");
    assert_eq!(
        args_of(&build),
        [
            "build",
            "--release",
            "--locked",
            "-p",
            "litellm-cli",
            "--target",
            "x86_64-unknown-linux-musl",
            "--target-dir",
            "/r/target"
        ]
    );
    assert!(
        !args_of(&build)
            .iter()
            .any(|arg| arg.contains("release-fast"))
    );

    let chart = chart_package_command(root, Path::new("/o"));
    assert_eq!(chart.get_program(), "helm");
    assert_eq!(
        args_of(&chart),
        ["package", "/r/deploy/helm/litellm", "--destination", "/o"]
    );
    let vsix = vsix_package_command(root, Path::new("/o"));
    assert_eq!(vsix.get_program(), "sh");
    assert_eq!(
        args_of(&vsix),
        ["/r/clients/vscode/scripts/package.sh", "/o"]
    );
}

#[test]
fn cli_targets_are_the_formula_platforms_only() {
    for target in FORMULA_TARGETS {
        check_cli_target(target).unwrap();
    }
    for other in [WINDOWS_TARGET, "riscv64gc-unknown-linux-gnu", ""] {
        let err = check_cli_target(other).unwrap_err();
        assert!(
            err.to_string().contains("is not a CLI release target"),
            "{err}"
        );
    }
}

#[test]
fn chart_package_version_reads_the_chart_version_not_the_app_version() {
    let chart = "apiVersion: v2\nname: litellm\nversion: 0.4.1\nappVersion: \"1.2.3\"\n";
    assert_eq!(chart_package_version(chart).unwrap(), "0.4.1");
    assert!(chart_package_version("apiVersion: v2\nappVersion: \"1\"\n").is_err());
}
