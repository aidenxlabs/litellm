//! `xtask release-artifacts`: builds and packages the release assets by hand (design §8.27.4
//! "发布", ruling 219: one manual command and the runbook `docs/release/release-artifacts.md`, no
//! CI). Every step first checks that the checkout is the release commit ([`release_version`]).
//! `cli` builds and packs the CLI for one formula platform, `chart` packs the Helm chart, `vsix`
//! packs the VS Code extension, and `finish` writes `SHA256SUMS` over the assets and renders the
//! Homebrew formula from it. The Windows CLI archive, the server image and the signed Terraform
//! provider are made on their own hosts as the runbook says; `finish` refuses a directory that
//! lacks one of the assets it lists or holds a file it does not list.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use sha2::{Digest, Sha256};

use crate::XtaskError;
use crate::openapi_client::DEFAULT_SPEC;
use crate::release_check::{
    ClientMajor, FORMULA_TARGETS, api_path_major, asset_name, chart_package_version,
    check_client_major, check_release_tag, check_versions, collect_versions, fill_formula,
    parse_checksums, verify_formula,
};
use crate::repo::git_text;

/// The checksums file `finish` writes next to the assets.
pub const CHECKSUMS_FILE: &str = "SHA256SUMS";
/// The Homebrew formula `finish` renders next to the assets (published to the tap, not hashed).
pub const FORMULA_FILE: &str = "litellm.rb";
/// The Windows CLI asset, built and zipped on a Windows host by the runbook.
pub const WINDOWS_TARGET: &str = "x86_64-pc-windows-msvc";
const CLI_PACKAGE: &str = "litellm-cli";
const CLI_BINARY: &str = "litellm";
const CHART_DIR: &str = "deploy/helm/litellm";
const CHART_PATH: &str = "deploy/helm/litellm/Chart.yaml";
const VSIX_SCRIPT: &str = "clients/vscode/scripts/package.sh";
const TAR_BLOCK: usize = 512;
/// The largest member a ustar header can state (11 octal digits).
const TAR_MAX_SIZE: u64 = 0o777_7777_7777;

fn release_error(message: impl std::fmt::Display) -> XtaskError {
    XtaskError::Release(message.to_string())
}

/// The version `tag` names, once the checkout at `root` is the release commit: a clean tree,
/// `tag` on HEAD, every artifact version equal to the tag (`check_versions`,
/// `check_release_tag`) and the client major bound to the admin API major. A `0.y.z` client is a
/// pre-release and is not published (design §2.2).
pub fn release_version(root: &Path, tag: &str) -> Result<String, XtaskError> {
    if !git_text(root, &["status", "--porcelain"])?
        .trim()
        .is_empty()
    {
        return Err(release_error(
            "the working tree is not clean; release from a clean checkout of the tag",
        ));
    }
    let head = git_text(root, &["rev-parse", "HEAD"])?.trim().to_owned();
    let tagged = git_text(
        root,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("{tag}^{{commit}}"),
        ],
    )
    .map_err(|_| release_error(format!("release tag `{tag}` does not exist")))?;
    if tagged.trim() != head {
        return Err(release_error(format!(
            "release tag `{tag}` is not on HEAD {head}"
        )));
    }
    let versions = collect_versions(root)?;
    check_versions(&versions)?;
    check_release_tag(tag, &versions.workspace)?;
    if let Some(client) = &versions.client {
        let api = api_path_major(&std::fs::read_to_string(root.join(DEFAULT_SPEC))?)?;
        if check_client_major(client, api)? == ClientMajor::PreRelease {
            return Err(release_error(format!(
                "litellm-client {client} is a 0.y.z pre-release; bump the workspace to {api}.0.0 before a release"
            )));
        }
    }
    Ok(versions.workspace)
}

/// Fails unless `target` is a platform the Homebrew formula downloads.
pub fn check_cli_target(target: &str) -> Result<(), XtaskError> {
    if FORMULA_TARGETS.contains(&target) {
        Ok(())
    } else {
        Err(release_error(format!(
            "`{target}` is not a CLI release target (targets: {})",
            FORMULA_TARGETS.join(", ")
        )))
    }
}

/// `cargo build --release --locked -p litellm-cli --target <target>` into `<root>/target`.
pub fn cli_build_command(root: &Path, target: &str) -> Command {
    let mut command = Command::new("cargo");
    command
        .args([
            "build",
            "--release",
            "--locked",
            "-p",
            CLI_PACKAGE,
            "--target",
            target,
        ])
        .arg("--target-dir")
        .arg(root.join("target"))
        .current_dir(root);
    command
}

/// `helm package deploy/helm/litellm --destination <out>`.
pub fn chart_package_command(root: &Path, out: &Path) -> Command {
    let mut command = Command::new("helm");
    command
        .arg("package")
        .arg(root.join(CHART_DIR))
        .arg("--destination")
        .arg(out)
        .current_dir(root);
    command
}

/// `sh clients/vscode/scripts/package.sh <out>` (installs from the lock file, builds, packs).
pub fn vsix_package_command(root: &Path, out: &Path) -> Command {
    let mut command = Command::new("sh");
    command
        .arg(root.join(VSIX_SCRIPT))
        .arg(out)
        .current_dir(root);
    command
}

fn run(mut command: Command, program: &'static str) -> Result<(), XtaskError> {
    let status = command.status()?;
    if status.success() {
        Ok(())
    } else {
        Err(XtaskError::Command {
            program,
            status: status.code().unwrap_or(-1),
            stderr: String::from("see the output above"),
        })
    }
}

/// Copies `bytes` into the header at `at`.
fn put(header: &mut [u8], at: usize, bytes: &[u8]) -> Result<(), XtaskError> {
    header
        .get_mut(at..at + bytes.len())
        .ok_or_else(|| release_error("tar header field out of range"))?
        .copy_from_slice(bytes);
    Ok(())
}

/// A numeric field: `width - 1` zero-padded octal digits and a NUL.
fn octal_field(header: &mut [u8], at: usize, width: usize, value: u64) -> Result<(), XtaskError> {
    let mut digits = format!("{value:0w$o}", w = width - 1).into_bytes();
    if digits.len() != width - 1 {
        return Err(release_error(format!(
            "{value} does not fit a {width}-byte tar field"
        )));
    }
    digits.push(0);
    put(header, at, &digits)
}

/// The ustar header of the one archive member `name` (mode 0755, owner 0:0).
fn tar_header(name: &str, size: u64, mtime: u64) -> Result<[u8; TAR_BLOCK], XtaskError> {
    if name.len() > 99 || size > TAR_MAX_SIZE {
        return Err(release_error(
            "the archive member does not fit a ustar header",
        ));
    }
    let mut header = [0u8; TAR_BLOCK];
    put(&mut header, 0, name.as_bytes())?;
    octal_field(&mut header, 100, 8, 0o755)?;
    octal_field(&mut header, 108, 8, 0)?;
    octal_field(&mut header, 116, 8, 0)?;
    octal_field(&mut header, 124, 12, size)?;
    octal_field(&mut header, 136, 12, mtime)?;
    put(&mut header, 148, b"        ")?;
    put(&mut header, 156, b"0")?;
    put(&mut header, 257, b"ustar\0")?;
    put(&mut header, 263, b"00")?;
    let sum: u64 = header.iter().map(|byte| u64::from(*byte)).sum();
    let mut checksum = format!("{sum:06o}").into_bytes();
    if checksum.len() != 6 {
        return Err(release_error("tar header checksum does not fit"));
    }
    checksum.extend_from_slice(b"\0 ");
    put(&mut header, 148, &checksum)?;
    Ok(header)
}

/// A gzip-compressed ustar archive with the one member `litellm` (mode 0755, owner 0:0,
/// modification time `mtime`): the same input gives the same bytes.
pub fn cli_archive(binary: &[u8], mtime: u64) -> Result<Vec<u8>, XtaskError> {
    let size = u64::try_from(binary.len()).map_err(release_error)?;
    let mut tar = Vec::with_capacity(binary.len() + 4 * TAR_BLOCK);
    tar.extend_from_slice(&tar_header(CLI_BINARY, size, mtime)?);
    tar.extend_from_slice(binary);
    let padding = (TAR_BLOCK - binary.len() % TAR_BLOCK) % TAR_BLOCK;
    tar.resize(tar.len() + padding + 2 * TAR_BLOCK, 0);
    let mut encoder = flate2::GzBuilder::new()
        .mtime(0)
        .write(Vec::new(), flate2::Compression::best());
    encoder.write_all(&tar)?;
    Ok(encoder.finish()?)
}

/// The commit time of HEAD, the modification time of every packed member.
fn head_time(root: &Path) -> Result<u64, XtaskError> {
    let text = git_text(root, &["log", "-1", "--format=%ct", "HEAD"])?;
    text.trim()
        .parse()
        .map_err(|_| release_error(format!("unreadable commit time `{}`", text.trim())))
}

/// `release-artifacts cli`: builds the CLI for `target` and writes
/// `litellm-<version>-<target>.tar.gz` into `out`.
pub fn package_cli(
    root: &Path,
    out: &Path,
    tag: &str,
    target: &str,
) -> Result<PathBuf, XtaskError> {
    check_cli_target(target)?;
    let version = release_version(root, tag)?;
    run(cli_build_command(root, target), "cargo")?;
    let binary = std::fs::read(
        root.join("target")
            .join(target)
            .join("release")
            .join(CLI_BINARY),
    )?;
    let archive = cli_archive(&binary, head_time(root)?)?;
    std::fs::create_dir_all(out)?;
    let path = out.join(asset_name(&version, target));
    std::fs::write(&path, archive)?;
    Ok(path)
}

/// The file name `helm package` gives the chart of the checkout at `root`.
fn chart_asset(root: &Path) -> Result<String, XtaskError> {
    let version = chart_package_version(&std::fs::read_to_string(root.join(CHART_PATH))?)?;
    Ok(format!("litellm-{version}.tgz"))
}

/// The file name the VS Code package script gives the extension of `version`.
pub fn vsix_asset(version: &str) -> String {
    format!("litellm-vscode-{version}.vsix")
}

/// The Windows CLI archive of `version`, made by the runbook.
pub fn windows_asset(version: &str) -> String {
    format!("litellm-{version}-{WINDOWS_TARGET}.zip")
}

fn require_written(out: &Path, name: &str, step: &str) -> Result<PathBuf, XtaskError> {
    let path = out.join(name);
    if path.is_file() {
        Ok(path)
    } else {
        Err(release_error(format!(
            "{step} did not write {}",
            path.display()
        )))
    }
}

/// `release-artifacts chart`: packs the Helm chart into `out`.
pub fn package_chart(root: &Path, out: &Path, tag: &str) -> Result<PathBuf, XtaskError> {
    release_version(root, tag)?;
    std::fs::create_dir_all(out)?;
    run(chart_package_command(root, out), "helm")?;
    require_written(out, &chart_asset(root)?, "helm package")
}

/// `release-artifacts vsix`: packs the VS Code extension into `out`.
pub fn package_vsix(root: &Path, out: &Path, tag: &str) -> Result<PathBuf, XtaskError> {
    let version = release_version(root, tag)?;
    std::fs::create_dir_all(out)?;
    run(vsix_package_command(root, out), "sh")?;
    require_written(out, &vsix_asset(&version), "the VS Code package script")
}

/// Every asset a release directory of `version` holds before `finish`: the four formula
/// archives, the Windows archive, the chart package and the extension.
pub fn expected_assets(version: &str, chart_asset: &str) -> Vec<String> {
    let mut names: Vec<String> = FORMULA_TARGETS
        .iter()
        .map(|target| asset_name(version, target))
        .collect();
    names.push(windows_asset(version));
    names.push(chart_asset.to_owned());
    names.push(vsix_asset(version));
    names.sort();
    names
}

/// `sha256sum` lines for the assets of `dir`, sorted by name. The assets must be exactly
/// `expected`: a missing one, an unlisted file or a subdirectory is refused, never skipped. A
/// checksums file or formula a previous `finish` wrote is not an asset.
pub fn checksums_text(dir: &Path, expected: &[String]) -> Result<String, XtaskError> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| release_error("an asset name is not UTF-8"))?;
        if name == CHECKSUMS_FILE || name == FORMULA_FILE {
            continue;
        }
        if !entry.file_type()?.is_file() {
            return Err(release_error(format!("`{name}` is not a regular file")));
        }
        if !expected.contains(&name) {
            return Err(release_error(format!(
                "`{name}` is not a release asset; remove it from {}",
                dir.display()
            )));
        }
        found.push(name);
    }
    found.sort();
    let missing: Vec<&str> = expected
        .iter()
        .filter(|name| !found.contains(*name))
        .map(String::as_str)
        .collect();
    if !missing.is_empty() {
        return Err(release_error(format!(
            "missing release assets: {}",
            missing.join(", ")
        )));
    }
    let mut text = String::new();
    for name in found {
        let digest = Sha256::digest(std::fs::read(dir.join(&name))?);
        text.push_str(&hex::encode(digest));
        text.push_str("  ");
        text.push_str(&name);
        text.push('\n');
    }
    Ok(text)
}

/// Writes `SHA256SUMS` over the assets of `out` and the formula rendered from it, after the
/// rendered formula passes `verify_formula` against that same file.
pub fn write_checksums_and_formula(
    out: &Path,
    version: &str,
    expected: &[String],
    template: &str,
) -> Result<(), XtaskError> {
    let text = checksums_text(out, expected)?;
    let table = parse_checksums(&text)?;
    let formula = fill_formula(template, version, &table)?;
    verify_formula(&formula, version, &table)?;
    std::fs::write(out.join(CHECKSUMS_FILE), text)?;
    std::fs::write(out.join(FORMULA_FILE), formula)?;
    Ok(())
}

/// `release-artifacts finish`: on the release commit, checksums and the Homebrew formula.
pub fn finish(root: &Path, out: &Path, tag: &str, template: &str) -> Result<(), XtaskError> {
    let version = release_version(root, tag)?;
    let expected = expected_assets(&version, &chart_asset(root)?);
    write_checksums_and_formula(out, &version, &expected, template)
}
