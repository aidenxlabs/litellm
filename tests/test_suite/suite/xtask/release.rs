use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;

use ::xtask::XtaskError;
use ::xtask::db::{RUN_TEST_SETTINGS_FILE, TEST_SETTINGS_PATH, TestMode, TestSettings};
use ::xtask::parity::gate::{Evaluation, ParityRule, Profile, RunArtifact, evaluate};
use ::xtask::parity::ledger::{Approvers, Ledger, Waiver};
use ::xtask::parity::ratchet::load_rc_report;
use ::xtask::parity::results::{Run, SkipRow, TestOutcome};
use ::xtask::parity::rows::{Row, RowId, RowStatus};
use ::xtask::release::{
    CARGO_STATIC, Context, LiveDebt, OPPORTUNISTIC_REASON, REPLAY_RESULTS_FILE,
    REPLAY_SAMPLE_REASON_PREFIX, ReplayFigures, Report, RunSettings, SKIPPED_FILE, Stage,
    StageOutputs, StageResult, Totals, XTASK_STATIC, assemble_report, check_cleanup_attestation,
    check_drill_records, check_skipped, check_test_args, child_command, coverage_merge_command,
    coverage_report_command, cutover, drill_records_stage, image_scan_stage, live_debts_findings,
    live_debts_stage, live_skip_findings, load_live_debts, parity_stage, parse_live_debts,
    parse_show_env, path_has_python, plan, post_cutover_check, preconditions, remove_stale_skipped,
    replay_gate_args, replay_gate_result, replay_gate_stage, sdk_lock_versions, sha256_hex,
    strict_run_commands, strict_run_profile_dir, workspace_version_is_ga, write_report,
};
use ::xtask::replay::scan_bytes;
use ::xtask::repo::tip_valid;
use jiff::Timestamp;
use litellm_test_suite::{dist_dir, workspace_root};

fn strings(args: &[&str]) -> Vec<String> {
    args.iter().map(|a| (*a).to_owned()).collect()
}

fn run_with_skip(test: &str, reason: &str) -> Run {
    Run {
        listed: [test.to_owned()].into(),
        outcomes: [(test.to_owned(), TestOutcome::Ok)].into(),
        skipped: vec![SkipRow {
            test: test.to_owned(),
            reason: reason.to_owned(),
        }],
    }
}

#[test]
fn extra_libtest_arguments_are_refused() {
    let narrowing = |arg: &str| format!("libtest argument `{arg}` would narrow the strict run");
    let cases: [(&[&str], String); 6] = [
        (&["--skip", "x"], narrowing("--skip")),
        (&["--skip=x"], narrowing("--skip=x")),
        (&["--exact"], narrowing("--exact")),
        (&["--ignored"], narrowing("--ignored")),
        (&["--include-ignored"], narrowing("--include-ignored")),
        (
            &["harness::"],
            "`harness::` looks like a test filter or a detached flag value, use `--flag=value`"
                .to_owned(),
        ),
    ];
    for (bad, expected) in cases {
        let err = check_test_args(&strings(bad)).unwrap_err();
        assert!(
            matches!(&err, XtaskError::Parity(message) if *message == expected),
            "{bad:?}: {err:?}"
        );
    }
    assert!(check_test_args(&strings(&["--test-threads=4", "--nocapture"])).is_ok());
    assert!(check_test_args(&[]).is_ok());
}

#[test]
fn two_test_invocations_are_refused() {
    for profile in [Profile::Rc, Profile::Cutover] {
        let strict_runs = plan(profile)
            .into_iter()
            .filter(|stage| *stage == Stage::StrictRun)
            .count();
        assert_eq!(strict_runs, 1);
    }
}

#[test]
fn skipped_rows_other_than_the_opportunistic_reason_fail() {
    let allowed = run_with_skip("a::one", OPPORTUNISTIC_REASON);
    assert!(check_skipped(&allowed, OPPORTUNISTIC_REASON).is_empty());
    let denied = run_with_skip("a::one", "missing: SOME_VENDOR_KEY");
    let findings = check_skipped(&denied, OPPORTUNISTIC_REASON);
    assert_eq!(findings.len(), 1);
    assert!(findings[0].blocking);
}

#[test]
fn an_ok_run_with_a_skipped_row_for_the_same_test_still_fails_parity() {
    let row = Row {
        id: RowId("A1:x".to_owned()),
        status: (RowStatus::Accepted, None),
        reason_cell: None,
        enterprise: false,
        credentials_ready: None,
        marker: false,
        endpoints: Vec::new(),
    };
    let ledger = Ledger::parse(
        "[meta]\nbaseline = \"abc\"\n[[evidence]]\nid = \"e1\"\nrows = [\"A1:x\"]\ntests = [\"a::one\"]\nkind = \"replay\"\nfresh = \"hours72\"\n",
    )
    .unwrap();
    let now = Timestamp::from_second(1_800_000_000).unwrap();
    let artifact = RunArtifact {
        run: run_with_skip("a::one", OPPORTUNISTIC_REASON),
        started_at: now,
        source_tip: "tip".to_owned(),
        tip_valid: true,
    };
    let approvers = Approvers(Vec::new());
    let report = evaluate(
        &[row],
        &Evaluation {
            ledger: &ledger,
            waivers: &[],
            approvers: &approvers,
            runs: &[artifact],
            profile: Profile::Cutover,
            as_of: now,
            artifact_ok: &|_| true,
        },
    );
    assert!(
        report
            .findings
            .iter()
            .any(|f| f.rule == ParityRule::R3TestNotPassed)
    );
}

#[test]
fn stale_skipped_file_is_removed_before_the_run() {
    let root = dist_dir("release_stale_skipped").unwrap();
    let skipped = root.join("dist/test_suite").join(SKIPPED_FILE);
    std::fs::create_dir_all(skipped.parent().unwrap()).unwrap();
    std::fs::write(&skipped, "old\tmissing: X\n").unwrap();
    assert!(remove_stale_skipped(&root).unwrap());
    assert!(!skipped.exists());
    assert!(!remove_stale_skipped(&root).unwrap());
}

#[test]
fn replay_scan_runs_in_every_profile() {
    assert!(
        XTASK_STATIC
            .iter()
            .any(|args| args.first() == Some(&"replay-scan"))
    );
    assert!(
        CARGO_STATIC
            .iter()
            .any(|args| args.first() == Some(&"clippy"))
    );
}

/// Ruling 165: the Static stage runs the dependency advisory gate in every profile.
#[test]
fn the_static_stage_checks_advisories_bans_and_licenses_with_cargo_deny() {
    assert!(
        CARGO_STATIC.contains(&["deny", "check", "advisories", "bans", "licenses"].as_slice()),
        "{CARGO_STATIC:?}"
    );
}

#[test]
fn stages_run_in_the_documented_order() {
    assert_eq!(
        plan(Profile::Cutover),
        [
            Stage::Preconditions,
            Stage::Static,
            Stage::Build,
            Stage::StrictRun,
            Stage::Coverage,
            Stage::Parity,
            Stage::StrictScan,
            Stage::ReplayGate,
            Stage::BenchVerdicts,
            Stage::DrillRecords,
            Stage::LiveDebts,
            Stage::ImageScan,
            Stage::Report,
        ]
    );
}

#[test]
fn children_get_no_setting_through_the_environment() {
    let command = child_command("cargo", &["--version"], Path::new("."));
    assert_eq!(command.get_envs().count(), 0);
}

const MACHINE_SETTINGS: &str = "network = true\n\n[services]\n\
pg_admin_url = \"postgres:///m?host=/tmp\"\nredis_url = \"redis://127.0.0.1:6379\"\n\n\
[live]\nLITELLM_TEST_OPENAI_API_KEY = \"sk-machine\"\n";

fn machine_root(case: &str, settings: &str) -> PathBuf {
    let root = dist_dir(case).unwrap();
    let file = root.join(TEST_SETTINGS_PATH);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, settings).unwrap();
    root
}

#[test]
fn run_settings_are_the_machine_settings_in_release_mode_and_leave_with_the_run() {
    use std::os::unix::fs::PermissionsExt;

    let root = machine_root("release_run_settings", MACHINE_SETTINGS);
    let profile = root.join("target/release");
    let machine = TestSettings::load(&root.join(TEST_SETTINGS_PATH)).unwrap();
    assert_eq!(machine.mode, TestMode::Local);
    let written = RunSettings::write(&root, &profile).unwrap();
    let path = profile.join(RUN_TEST_SETTINGS_FILE);
    assert_eq!(written.path(), path);
    let mode = std::fs::metadata(&path).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    let run = TestSettings::load(&path).unwrap();
    assert_eq!(
        run,
        TestSettings {
            mode: TestMode::Release,
            ..machine.clone()
        }
    );
    // The machine file is not touched.
    assert_eq!(
        std::fs::read_to_string(root.join(TEST_SETTINGS_PATH)).unwrap(),
        MACHINE_SETTINGS
    );
    drop(written);
    assert!(!path.exists());
}

#[test]
fn run_settings_without_a_machine_file_are_release_mode_alone() {
    let root = dist_dir("release_run_settings_absent").unwrap();
    let profile = root.join("target/release");
    let written = RunSettings::write(&root, &profile).unwrap();
    assert_eq!(
        TestSettings::load(written.path()).unwrap(),
        TestSettings {
            mode: TestMode::Release,
            ..TestSettings::default()
        }
    );
}

#[test]
fn a_machine_settings_file_that_does_not_parse_fails_before_the_run() {
    let root = machine_root(
        "release_run_settings_bad",
        "mode = \"release\"\nnetwrok = true\n",
    );
    let profile = root.join("target/release");
    let err = RunSettings::write(&root, &profile).unwrap_err();
    assert!(
        matches!(&err, XtaskError::TestSettings { message, .. } if message.contains("netwrok")),
        "{err}"
    );
    assert!(!profile.join(RUN_TEST_SETTINGS_FILE).exists());
}

#[test]
fn the_suite_finds_the_run_settings_where_the_strict_run_writes_them() {
    let env = parse_show_env(SHOW_ENV_SAMPLE).unwrap();
    let profile = strict_run_profile_dir(&env).unwrap();
    assert_eq!(profile, Path::new("/w/target/release"));
    let written = profile.join(RUN_TEST_SETTINGS_FILE);
    for exe in [
        "/w/target/release/build/litellm-test-suite/0123456789abcdef/out/test_suite-0123456789abcdef",
        "/w/target/release/bench_hot_account",
    ] {
        assert_eq!(
            litellm_test_suite::env::run_settings_path(Path::new(exe)),
            Some(written.clone()),
            "{exe}"
        );
    }
    let without: Vec<(String, String)> = env
        .into_iter()
        .filter(|(key, _)| key != "CARGO_LLVM_COV_TARGET_DIR")
        .collect();
    assert!(strict_run_profile_dir(&without).is_err());
}

/// Lines as `cargo llvm-cov show-env` 0.9.4 prints them (the rustflags joined by U+001F).
const SHOW_ENV_SAMPLE: &str = "LLVM_PROFILE_FILE='/w/target/merge-final-%p-%11m.profraw'\n\
__CARGO_LLVM_COV_RUSTC_WRAPPER=1\n\
__CARGO_LLVM_COV_RUSTC_WRAPPER_RUSTFLAGS='-C\u{1f}instrument-coverage\u{1f}--cfg=coverage'\n\
RUSTC_WRAPPER=/h/.cargo/bin/cargo-llvm-cov\n\
CARGO_LLVM_COV_TARGET_DIR=/w/target\n\
QUOTED='it'\\''s'\\!\n";

#[test]
fn show_env_values_are_read_as_shell_words() {
    let env = parse_show_env(SHOW_ENV_SAMPLE).unwrap();
    let value = |key: &str| {
        env.iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value.as_str())
    };
    assert_eq!(env.len(), 6);
    assert_eq!(
        value("LLVM_PROFILE_FILE"),
        Some("/w/target/merge-final-%p-%11m.profraw")
    );
    assert_eq!(
        value("__CARGO_LLVM_COV_RUSTC_WRAPPER_RUSTFLAGS"),
        Some("-C\u{1f}instrument-coverage\u{1f}--cfg=coverage")
    );
    assert_eq!(value("RUSTC_WRAPPER"), Some("/h/.cargo/bin/cargo-llvm-cov"));
    assert_eq!(value("QUOTED"), Some("it's!"));
    for bad in [
        "NO_EQUALS_SIGN",
        "=value",
        "OPEN='unterminated",
        "TRAILING=\\",
    ] {
        assert!(parse_show_env(bad).is_err(), "{bad}");
    }
}

fn args_of(command: &Command) -> Vec<String> {
    command
        .get_args()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect()
}

fn carries_env(command: &Command, env: &[(String, String)]) -> bool {
    let set: Vec<(String, String)> = command
        .get_envs()
        .filter_map(|(name, value)| {
            value.map(|value| {
                (
                    name.to_string_lossy().into_owned(),
                    value.to_string_lossy().into_owned(),
                )
            })
        })
        .collect();
    env.iter().all(|pair| set.contains(pair))
}

#[test]
fn the_strict_run_builds_every_workspace_bin_instrumented_next_to_the_suite() {
    let env = parse_show_env(SHOW_ENV_SAMPLE).unwrap();
    let commands = strict_run_commands(Path::new("."), &env);
    let unstripped = ["--config", "profile.release.strip=false"];
    assert_eq!(
        args_of(&commands.clean),
        ["llvm-cov", "clean", "--workspace"]
    );
    let bins = args_of(&commands.bins);
    assert_eq!(bins[..4], ["build", "--release", "--workspace", "--bins"]);
    assert_eq!(bins[4..], unstripped);
    let test = ["test", "--release", "--test", "test_suite"];
    let run = args_of(&commands.run);
    assert_eq!(run[..4], test);
    assert_eq!(run[4..], unstripped);
    let list = args_of(&commands.list);
    assert_eq!(list[..6], run[..]);
    assert_eq!(list[6..], ["--", "--list"]);
    // One target directory for all: the bins land next to the test executable that spawns them.
    for command in [
        &commands.clean,
        &commands.bins,
        &commands.list,
        &commands.run,
    ] {
        assert_eq!(command.get_program(), "cargo");
        assert!(carries_env(command, &env), "{:?}", args_of(command));
        assert!(
            !args_of(command)
                .iter()
                .any(|arg| arg.starts_with("--target-dir")),
            "{:?}",
            args_of(command)
        );
    }
    let merge = coverage_merge_command(Path::new("."), &env);
    assert_eq!(
        args_of(&merge),
        ["llvm-cov", "report", "--release", "--json", "-v"]
    );
    assert!(carries_env(&merge, &env));
}

/// The `-v` line of `cargo llvm-cov report --release --json` 0.9.4: the objects sorted by path,
/// the auxiliary binaries of the test package before `out/test_suite-*`.
const MERGE_LOG: &str = "warning: 3 functions have mismatched data\n     Running `/t/bin/llvm-cov \
export -format=text -instr-profile=/w/target/litellm.profdata -object /w/target/release/bench_seed \
-object /w/target/release/build/litellm-test-suite/b990/out/billing_probe -object /w/target/release/build/litellm-test-suite/c4f2/out/test_suite-c4f2 \
-object /w/target/release/litellm-server -ignore-filename-regex '^/w/crates/cli($|/)|^/w/xtask($|/)'`\n";

/// Ruling 238: llvm-cov keeps the first record of a function name, so the export names the test
/// executable first among the objects and keeps every other argument of the logged invocation.
#[test]
fn the_coverage_export_names_the_test_executable_first_among_the_logged_objects() {
    let export = coverage_report_command(Path::new("."), MERGE_LOG).unwrap();
    assert_eq!(export.get_program(), "/t/bin/llvm-cov");
    assert_eq!(
        args_of(&export),
        [
            "export",
            "-format=text",
            "-instr-profile=/w/target/litellm.profdata",
            "-ignore-filename-regex",
            "^/w/crates/cli($|/)|^/w/xtask($|/)",
            "-object",
            "/w/target/release/build/litellm-test-suite/c4f2/out/test_suite-c4f2",
            "-object",
            "/w/target/release/bench_seed",
            "-object",
            "/w/target/release/build/litellm-test-suite/b990/out/billing_probe",
            "-object",
            "/w/target/release/litellm-server",
        ]
    );
    assert_eq!(export.get_current_dir(), Some(Path::new(".")));
}

#[test]
fn a_merge_log_without_one_test_executable_or_without_an_export_is_an_error() {
    let message = |log: &str| match coverage_report_command(Path::new("."), log) {
        Err(XtaskError::Release(message)) => message,
        other => panic!("{:?}", other.map(|command| args_of(&command))),
    };
    let without_test = MERGE_LOG.replace("out/test_suite-c4f2", "out/other-c4f2");
    assert_eq!(
        message(&without_test),
        "the logged `llvm-cov export` names 0 test executables `out/test_suite-*`, expected one"
    );
    let two_tests = MERGE_LOG.replace("out/billing_probe", "out/test_suite-b990");
    assert_eq!(
        message(&two_tests),
        "the logged `llvm-cov export` names 2 test executables `out/test_suite-*`, expected one"
    );
    let report_only = MERGE_LOG.replace("llvm-cov export", "llvm-cov report");
    for log in ["", "warning: no profiles\n", report_only.as_str()] {
        assert_eq!(
            message(log),
            "`cargo llvm-cov report -v` logged no `llvm-cov export` invocation"
        );
    }
    assert_eq!(
        message("     Running `/t/bin/llvm-cov export -object`"),
        "the logged `llvm-cov export` ends in `-object`"
    );
}

fn path_with_interpreter(case: &str, name: &str) -> OsString {
    let dir = dist_dir(case).unwrap();
    for entry in std::fs::read_dir(&dir).unwrap().flatten() {
        std::fs::remove_file(entry.path()).ok();
    }
    std::fs::write(dir.join(name), "#!/bin/sh\n").unwrap();
    std::env::join_paths([dir]).unwrap()
}

/// Ruling 218: the precondition refuses an interpreter on PATH in every profile, so the check
/// itself takes no profile.
#[test]
fn an_interpreter_on_the_path_is_found() {
    let name = format!("py{}", "thon3");
    let path = path_with_interpreter("release_interpreter_path", &name);
    let found = path_has_python(&path).unwrap();
    assert_eq!(found.file_name().unwrap().to_string_lossy(), name);
}

#[test]
fn a_versioned_interpreter_on_the_path_is_found() {
    let name = format!("py{}", "thon3.12");
    let path = path_with_interpreter("release_interpreter_path_rc", &name);
    let found = path_has_python(&path).unwrap();
    assert_eq!(found.file_name().unwrap().to_string_lossy(), name);
}

#[test]
fn unrelated_executables_are_not_interpreters() {
    let path = path_with_interpreter("release_interpreter_path_other", "pythonic-tool");
    assert!(path_has_python(&path).is_none());
}

pub(super) fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args([
            "-c",
            "user.name=alice",
            "-c",
            "user.email=a@example.invalid",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

pub(super) fn repo(case: &str) -> PathBuf {
    let dir = workspace_root().join("dist/test_suite").join(case);
    std::fs::remove_dir_all(&dir).ok();
    std::fs::create_dir_all(&dir).unwrap();
    git(&dir, &["init", "-q"]);
    dir
}

pub(super) fn commit(dir: &Path, rel: &str, body: &str) -> String {
    let path = dir.join(rel);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, body).unwrap();
    git(dir, &["add", rel]);
    git(dir, &["commit", "-q", "-m", rel]);
    git(dir, &["rev-parse", "HEAD"])
}

#[test]
fn artifacts_with_an_invalid_source_tip_are_refused() {
    let dir = repo("release_tip_validity");
    let recorded = commit(&dir, "crates/a/src/lib.rs", "one");
    let after_artifact = commit(&dir, "docs/bench/results/2026-12-01/verdict.toml", "x");
    assert!(tip_valid(&dir, &recorded, &after_artifact).unwrap());
    let after_source = commit(&dir, "crates/a/src/lib.rs", "two");
    assert!(!tip_valid(&dir, &recorded, &after_source).unwrap());
}

#[test]
fn records_on_the_bumped_rc_tip_stay_valid_and_records_from_before_the_bump_are_stale() {
    let dir = repo("release_tip_after_version_bump");
    let before_bump = commit(
        &dir,
        "Cargo.toml",
        "[workspace.package]\nversion = \"0.9.0\"\n",
    );
    let rc_tip = commit(
        &dir,
        "Cargo.toml",
        "[workspace.package]\nversion = \"1.0.0\"\n",
    );
    commit(&dir, "docs/release/drills/2027-01-20.toml", "drill");
    commit(
        &dir,
        "docs/bench/results/2027-01-21/verdict.toml",
        "verdict",
    );
    let head = commit(&dir, "docs/release/cleanup-attestation.toml", "attested");
    assert!(tip_valid(&dir, &rc_tip, &head).unwrap());
    assert!(!tip_valid(&dir, &before_bump, &head).unwrap());
}

#[test]
fn dirty_tree_is_refused_in_cutover_profile() {
    let dir = repo("release_dirty_tree");
    commit(&dir, "crates/a/src/lib.rs", "one");
    std::fs::write(dir.join("crates/a/src/lib.rs"), "dirty").unwrap();
    let ctx = Context {
        root: dir,
        profile: Profile::Cutover,
        out: PathBuf::from("dist/release"),
        runs: Vec::new(),
        rc_report: None,
        images: Vec::new(),
        rehearsal_run: None,
    };
    let outcome = preconditions(&ctx);
    assert_eq!(outcome.stage, Stage::Preconditions);
    assert!(!outcome.ok);
    assert!(outcome.detail.contains("dirty"), "{}", outcome.detail);
}

/// A clean checkout whose workspace (and so `litellm-client`, which takes the workspace version)
/// is at `version` and whose admin OpenAPI document speaks `/admin/v<api>`.
fn release_checkout(case: &str, version: &str, api: u64) -> PathBuf {
    let dir = repo(case);
    commit(
        &dir,
        "Cargo.toml",
        &format!("[workspace]\nmembers = []\n\n[workspace.package]\nversion = \"{version}\"\n"),
    );
    commit(
        &dir,
        ::xtask::openapi_client::DEFAULT_SPEC,
        &format!(
            "{{\"openapi\": \"3.1.0\", \"paths\": {{\"/admin/v{api}/keys\": {{}}, \"/admin/v{api}/teams/{{id}}\": {{}}}}}}"
        ),
    );
    dir
}

/// Plan P12 Task 39b (D11, P11 OD-12): `release-gate --profile cutover` refuses while
/// `release-check` would still print the `0.y.z` pre-release note. The Preconditions stage fails
/// naming the pre-release client, and the cutover condition `version_ga` is false.
#[test]
fn cutover_precondition_fails_while_the_client_version_is_pre_1_0() {
    let dir = release_checkout("release_cutover_pre_1_0", "0.9.4", 1);
    let outcome = preconditions(&context(dir.clone(), Profile::Cutover));
    assert_eq!(outcome.stage, Stage::Preconditions);
    assert!(!outcome.ok);
    assert!(
        outcome.detail.contains("0.9.4") && outcome.detail.contains("pre-release"),
        "the precondition names the pre-release client: {}",
        outcome.detail
    );
    let manifest = std::fs::read_to_string(dir.join("Cargo.toml")).unwrap();
    assert!(!workspace_version_is_ga(&manifest).unwrap());
    let stages: Vec<StageResult> = plan(Profile::Cutover)
        .into_iter()
        .map(|stage| StageResult {
            stage,
            ok: stage != Stage::Preconditions,
            detail: String::new(),
        })
        .collect();
    let state = cutover(&stages, &[], false);
    assert!(!state.all_green());
    assert_eq!(state.failing(), ["python_free_path", "version_ga"]);
}

/// The other half of Task 39b: from 1.0.0 on the client major must equal the `/admin/v<N>` major.
/// A client at the API's major raises no client finding in the cutover Preconditions; a client at
/// another major is refused there like a pre-release one.
#[test]
fn cutover_precondition_passes_when_client_major_equals_the_admin_api_major() {
    let agreeing = preconditions(&context(
        release_checkout("release_cutover_client_agrees", "1.0.0", 1),
        Profile::Cutover,
    ));
    assert!(
        !agreeing.detail.contains("litellm-client"),
        "a client at the API major raises no client finding: {}",
        agreeing.detail
    );
    let manifest = "[workspace.package]\nversion = \"1.0.0\"\n";
    assert!(workspace_version_is_ga(manifest).unwrap());

    let disagreeing = preconditions(&context(
        release_checkout("release_cutover_client_disagrees", "2.0.0", 1),
        Profile::Cutover,
    ));
    assert!(!disagreeing.ok);
    assert!(
        disagreeing
            .detail
            .contains("client major 2 differs from the API path major 1"),
        "a client at another major is refused: {}",
        disagreeing.detail
    );
}

fn sample_report() -> Report {
    Report {
        source_tip: "aaaa".to_owned(),
        head: "bbbb".to_owned(),
        head_at_report: Some("bbbb".to_owned()),
        profile: Profile::Rc,
        started_at: "2026-12-01T00:00:00Z".to_owned(),
        image_digests: vec!["sha256:1".to_owned()],
        config_sha256: vec![("a.toml".to_owned(), "11".to_owned())],
        sdk_locks: vec![("openai".to_owned(), "7.41.0".to_owned())],
        catalog_sha256: "22".to_owned(),
        stages: vec![StageResult {
            stage: Stage::Build,
            ok: true,
            detail: String::new(),
        }],
        totals: Totals {
            passed: 3,
            failed: 0,
            ignored: 1,
            skipped: 1,
        },
        skipped: vec![SkipRow {
            test: "t".to_owned(),
            reason: OPPORTUNISTIC_REASON.to_owned(),
        }],
        waivers: vec!["A1:x approved by lead".to_owned()],
        n_min: Some(10),
        replay_samples: Some(20),
        open_rows: vec!["A1:y".to_owned()],
        cutover: None,
    }
}

fn written(case: &str) -> (PathBuf, serde_json::Value, String) {
    let dir = dist_dir(case).unwrap();
    write_report(&sample_report(), &dir).unwrap();
    let json = serde_json::from_slice(&std::fs::read(dir.join("report.json")).unwrap()).unwrap();
    let markdown = std::fs::read_to_string(dir.join("report.md")).unwrap();
    (dir, json, markdown)
}

#[test]
fn report_carries_every_field_the_design_names() {
    let (_, json, markdown) = written("release_report_fields");
    for key in [
        "source_tip",
        "head",
        "profile",
        "image_digests",
        "config_sha256",
        "sdk_locks",
        "catalog_sha256",
        "stages",
        "totals",
        "skipped",
        "waivers",
        "n_min",
        "replay_samples",
        "open_rows",
        "cutover",
    ] {
        assert!(json.get(key).is_some(), "{key}");
    }
    assert_eq!(json["stages"][0]["stage"], "build");
    assert!(markdown.contains("A1:x approved by lead"));
    assert!(markdown.ends_with("- A1:x approved by lead\n"));
}

#[test]
fn sdk_lock_versions_come_from_the_lock_file() {
    let lock =
        std::fs::read_to_string(workspace_root().join("tests/test_suite/sdk/package-lock.json"))
            .unwrap();
    let versions = sdk_lock_versions(&lock).unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&lock).unwrap();
    for (name, version) in &versions {
        assert_eq!(
            parsed["packages"][format!("node_modules/{name}")]["version"],
            version.as_str()
        );
    }
    assert!(versions.iter().any(|(name, _)| name == "openai"));
    assert!(sdk_lock_versions("{}").is_err());
}

#[test]
fn report_never_contains_a_database_url_or_secret_pattern() {
    let (dir, _, _) = written("release_report_secrets");
    for file in ["report.json", "report.md"] {
        let bytes = std::fs::read(dir.join(file)).unwrap();
        assert!(scan_bytes(&bytes).is_empty(), "{file}");
    }
}

#[test]
fn rc_report_round_trips_into_the_ratchet_rc_report() {
    let (dir, _, _) = written("release_rc_round_trip");
    let loaded = load_rc_report(&dir.join("report.json")).unwrap();
    assert_eq!(loaded.source_tip, "aaaa");
    assert_eq!(loaded.head_at_report.as_deref(), Some("bbbb"));
}

/// Ruling 218: an rc report written from a dirty tree carries a null `head_at_report`.
#[test]
fn an_rc_report_from_a_dirty_tree_has_a_null_head_at_report() {
    let dir = dist_dir("release_rc_dirty_tree").unwrap();
    let report = Report {
        head_at_report: None,
        ..sample_report()
    };
    write_report(&report, &dir).unwrap();
    let json: serde_json::Value =
        serde_json::from_slice(&std::fs::read(dir.join("report.json")).unwrap()).unwrap();
    assert!(json["head_at_report"].is_null(), "{json}");
    assert_eq!(json["head"], "bbbb");
    assert_eq!(
        load_rc_report(&dir.join("report.json"))
            .unwrap()
            .head_at_report,
        None
    );
}

mod cutover_state {
    use super::*;

    fn stage(stage: Stage, ok: bool) -> StageResult {
        StageResult {
            stage,
            ok,
            detail: String::new(),
        }
    }

    fn all_stages_ok() -> Vec<StageResult> {
        plan(Profile::Cutover)
            .into_iter()
            .map(|s| stage(s, true))
            .collect()
    }

    const ATTESTED: &str = "expected = [\"production\"]\n\n[[environment]]\nname = \"production\"\nchecked_by = \"lead\"\nchecked_at = \"2026-12-20\"\npython_instances = 0\npython_images = 0\npython_deploy_configs = 0\npython_ops_scripts = 0\n";

    #[test]
    fn cutover_profile_fails_while_any_row_is_open() {
        let green = cutover(&all_stages_ok(), &[], true);
        assert!(green.all_green(), "{:?}", green.failing());
        let open = cutover(&all_stages_ok(), &["A1:x".to_owned()], true);
        assert!(!open.no_open_rows);
        assert_eq!(open.failing(), ["no_open_rows"]);
        let mut stages = all_stages_ok();
        for s in &mut stages {
            if s.stage == Stage::Parity {
                s.ok = false;
            }
        }
        let parity_failed = cutover(&stages, &[], true);
        assert!(!parity_failed.no_open_rows && !parity_failed.artifacts_valid);
    }

    #[test]
    fn every_condition_is_read_from_its_own_stage_and_a_missing_stage_is_not_ok() {
        for (failing_stage, condition) in [
            (Stage::StrictRun, "gates_green"),
            (Stage::Coverage, "gates_green"),
            (Stage::ReplayGate, "replay_fresh"),
            (Stage::BenchVerdicts, "bench_conforming"),
            (Stage::DrillRecords, "drills_recorded"),
            (Stage::LiveDebts, "live_debts_cleared"),
            (Stage::ImageScan, "python_free_path"),
            (Stage::Preconditions, "python_free_path"),
        ] {
            let mut stages = all_stages_ok();
            stages.retain(|s| s.stage != failing_stage);
            let state = cutover(&stages, &[], true);
            assert_eq!(state.failing(), [condition], "{failing_stage:?}");
        }
        assert_eq!(cutover(&[], &[], true).failing().len(), 8);
        assert_eq!(
            cutover(&all_stages_ok(), &[], false).failing(),
            ["version_ga"]
        );
    }

    #[test]
    fn cutover_conditions_do_not_include_the_cleanup_attestation() {
        let green = cutover(&all_stages_ok(), &[], true);
        assert!(green.all_green(), "{:?}", green.failing());
        assert!(
            green
                .items()
                .iter()
                .all(|(name, _)| *name != "cleanup_attested")
        );
    }

    #[test]
    fn post_cutover_check_blocks_without_a_complete_cleanup_attestation() {
        assert!(check_cleanup_attestation(ATTESTED).is_ok());
        assert!(check_cleanup_attestation("").is_err());
        assert!(check_cleanup_attestation("expected = []\n").is_err());
        let err = post_cutover_check(&workspace_root())
            .unwrap_err()
            .to_string();
        assert!(err.contains("no environment has been attested"), "{err}");
        let root = dist_dir("release_post_cutover_check").unwrap();
        assert!(post_cutover_check(&root).is_err(), "no attestation file");
        std::fs::create_dir_all(root.join("docs/release")).unwrap();
        std::fs::write(root.join("docs/release/cleanup-attestation.toml"), ATTESTED).unwrap();
        post_cutover_check(&root).unwrap();
    }

    /// Ruling 218: an empty or absent `expected` makes the check vacuous and is refused even when
    /// every attested environment is clean.
    #[test]
    fn a_cleanup_attestation_with_an_empty_expected_list_is_refused() {
        for text in [
            ATTESTED.replace("expected = [\"production\"]", "expected = []"),
            ATTESTED.replace("expected = [\"production\"]\n", ""),
        ] {
            assert_ne!(text, ATTESTED);
            let err = check_cleanup_attestation(&text).unwrap_err().to_string();
            assert_eq!(
                err, "parity error: cleanup attestation: `expected` names no environment",
                "{text}"
            );
        }
    }

    #[test]
    fn the_committed_cleanup_attestation_expects_production() {
        let text =
            std::fs::read_to_string(workspace_root().join("docs/release/cleanup-attestation.toml"))
                .unwrap();
        let parsed: toml::Value = toml::from_str(&text).unwrap();
        let expected: Vec<&str> = parsed["expected"]
            .as_array()
            .unwrap()
            .iter()
            .map(|name| name.as_str().unwrap())
            .collect();
        assert!(expected.contains(&"production"), "{expected:?}");
    }

    #[test]
    fn a_cleanup_attestation_with_a_gap_a_leftover_or_a_blank_field_is_refused() {
        for (needle, replacement, expected) in [
            (
                "expected = [\"production\"]",
                "expected = [\"production\", \"staging\"]",
                "staging",
            ),
            ("python_images = 0", "python_images = 1", "still has Python"),
            ("checked_by = \"lead\"", "checked_by = \" \"", "blank"),
            (
                "checked_at = \"2026-12-20\"",
                "checked_at = \"soon\"",
                "unreadable date",
            ),
            (
                "python_ops_scripts = 0",
                "python_ops_scripts = 0\nextra = 1",
                "extra",
            ),
        ] {
            let text = ATTESTED.replace(needle, replacement);
            assert_ne!(text, ATTESTED, "{needle}");
            let err = check_cleanup_attestation(&text).unwrap_err().to_string();
            assert!(err.contains(expected), "{needle}: {err}");
        }
        let twice = format!(
            "{ATTESTED}\n{}",
            &ATTESTED[ATTESTED.find("[[environment]]").unwrap()..]
        );
        assert!(
            check_cleanup_attestation(&twice)
                .unwrap_err()
                .to_string()
                .contains("twice")
        );
    }

    #[test]
    fn the_workspace_version_decides_ga_by_its_major() {
        let manifest = |version: &str| format!("[workspace.package]\nversion = \"{version}\"\n");
        assert!(workspace_version_is_ga(&manifest("1.0.0")).unwrap());
        assert!(workspace_version_is_ga(&manifest("2.3.1")).unwrap());
        assert!(!workspace_version_is_ga(&manifest("0.9.4")).unwrap());
        assert!(workspace_version_is_ga("[workspace]\n").is_err());
        assert!(workspace_version_is_ga(&manifest("x.y")).is_err());
    }

    #[test]
    fn the_report_lists_every_cutover_condition_only_for_the_cutover_profile() {
        let dir = dist_dir("release_report_cutover").unwrap();
        let mut report = sample_report();
        write_report(&report, &dir).unwrap();
        let json: serde_json::Value =
            serde_json::from_slice(&std::fs::read(dir.join("report.json")).unwrap()).unwrap();
        assert!(json["cutover"].is_null());
        report.cutover = Some(cutover(&all_stages_ok(), &["A1:y".to_owned()], false));
        write_report(&report, &dir).unwrap();
        let json: serde_json::Value =
            serde_json::from_slice(&std::fs::read(dir.join("report.json")).unwrap()).unwrap();
        assert_eq!(json["cutover"].as_object().unwrap().len(), 9);
        assert_eq!(json["cutover"]["no_open_rows"], false);
        assert_eq!(json["cutover"]["version_ga"], false);
        assert!(json["cutover"].get("cleanup_attested").is_none());
        assert_eq!(json["cutover"]["gates_green"], true);
        let markdown = std::fs::read_to_string(dir.join("report.md")).unwrap();
        assert!(markdown.contains("- version_ga: FAILED"));
        assert!(!markdown.contains("cleanup_attested"));
    }
}

mod handbook_names {
    use std::collections::BTreeSet;

    use litellm_test_suite::workspace_root;

    const HANDBOOK: &str = "docs/release/oncall-handbook.md";
    const BASELINE: &str = "docs/parity/alert_baseline.toml";

    fn read(relative: &str) -> String {
        std::fs::read_to_string(workspace_root().join(relative))
            .unwrap_or_else(|err| panic!("{relative}: {err}"))
    }

    /// Every `.rs` file under `crates/` plus the schema, concatenated.
    fn code() -> String {
        let mut text = read("scripts/schema.sql");
        let mut stack = vec![workspace_root().join("crates")];
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(&dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    stack.push(path);
                } else if path.extension().is_some_and(|ext| ext == "rs") {
                    text.push_str(&std::fs::read_to_string(&path).unwrap());
                }
            }
        }
        text
    }

    fn words(text: &str, accept: impl Fn(char) -> bool) -> BTreeSet<String> {
        text.split(|c: char| !accept(c))
            .filter(|word| !word.is_empty())
            .map(str::to_owned)
            .collect()
    }

    fn metric_names(text: &str) -> BTreeSet<String> {
        words(text, |c| {
            c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_'
        })
        .into_iter()
        .filter(|word| word.starts_with("litellm_") && word.len() > "litellm_".len())
        .collect()
    }

    fn routes(text: &str) -> BTreeSet<String> {
        let mut found = BTreeSet::new();
        for prefix in ["/health/", "/admin/v1/"] {
            for (at, _) in text.match_indices(prefix) {
                let route: String = text[at..]
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric() || "/_{}-".contains(*c))
                    .collect();
                found.insert(route);
            }
        }
        found
    }

    fn dotted_keys(text: &str) -> BTreeSet<String> {
        text.split('`')
            .skip(1)
            .step_by(2)
            .filter(|token| {
                token.contains('.')
                    && !token.contains('/')
                    && token
                        .chars()
                        .all(|c| c.is_ascii_lowercase() || c == '_' || c == '.')
            })
            .map(str::to_owned)
            .collect()
    }

    fn has_word(code: &str, word: &str) -> bool {
        code.match_indices(word).any(|(at, _)| {
            let before = code[..at].chars().next_back();
            let after = code[at + word.len()..].chars().next();
            let edge = |c: Option<char>| !c.is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
            edge(before) && edge(after)
        })
    }

    #[test]
    fn handbook_names_exist_in_the_code() {
        let code = code();
        let handbook = read(HANDBOOK);
        let baseline = read(BASELINE);
        let mut missing = Vec::new();
        for name in metric_names(&handbook).union(&metric_names(&baseline)) {
            if !code.contains(&format!("\"{name}\"")) {
                missing.push(format!("metric {name}"));
            }
        }
        for route in routes(&handbook) {
            if !code.contains(&format!("\"{route}")) {
                missing.push(format!("route {route}"));
            }
        }
        for key in dotted_keys(&handbook) {
            if !key.split('.').all(|segment| has_word(&code, segment)) {
                missing.push(format!("configuration key {key}"));
            }
        }
        for name in [
            "bootstrap_config",
            "price_backfill",
            "audit_log",
            "billing_resolutions",
        ] {
            if !has_word(&code, name) {
                missing.push(format!("name {name}"));
            }
        }
        assert!(
            missing.is_empty(),
            "the handbook names things the code does not have: {missing:?}"
        );
    }

    #[test]
    fn the_name_extractors_find_metrics_routes_and_keys() {
        let sample = "see `litellm_a_b` and `GET /admin/v1/x/{id}/y?state=1`, `billing.lease_ttl`, /health/ready.";
        assert_eq!(
            metric_names(sample).into_iter().collect::<Vec<_>>(),
            ["litellm_a_b"]
        );
        assert_eq!(
            routes(sample).into_iter().collect::<Vec<_>>(),
            ["/admin/v1/x/{id}/y", "/health/ready"]
        );
        assert_eq!(
            dotted_keys(sample).into_iter().collect::<Vec<_>>(),
            ["billing.lease_ttl"]
        );
        assert!(has_word("a lease_ttl b", "lease_ttl"));
        assert!(!has_word("a my_lease_ttl_x b", "lease_ttl"));
    }
}

fn debt(test: &str, waived_by: &str) -> LiveDebt {
    LiveDebt {
        test: test.to_owned(),
        group: "G9".to_owned(),
        owner: "owner".to_owned(),
        reason: "no Keycloak here".to_owned(),
        waived_by: waived_by.to_owned(),
    }
}

fn artifact_with(test: &str, ok: bool, skipped: bool, tip_valid: bool) -> RunArtifact {
    let outcome = if ok {
        TestOutcome::Ok
    } else {
        TestOutcome::Failed
    };
    RunArtifact {
        run: Run {
            listed: [test.to_owned()].into(),
            outcomes: [(test.to_owned(), outcome)].into(),
            skipped: skipped
                .then(|| SkipRow {
                    test: test.to_owned(),
                    reason: "missing: LITELLM_TEST_KEYCLOAK_URL".to_owned(),
                })
                .into_iter()
                .collect(),
        },
        started_at: Timestamp::from_second(1_800_000_000).unwrap(),
        source_tip: "tip".to_owned(),
        tip_valid,
    }
}

fn context(root: PathBuf, profile: Profile) -> Context {
    Context {
        root,
        profile,
        out: PathBuf::from("dist/release"),
        runs: Vec::new(),
        rc_report: None,
        images: Vec::new(),
        rehearsal_run: None,
    }
}

#[test]
fn every_live_debt_test_id_must_be_ok_in_a_valid_run() {
    let debts = [debt("a::one", "")];
    let paid = live_debts_findings(
        &debts,
        &[artifact_with("a::one", true, false, true)],
        &[],
        Profile::Cutover,
    );
    assert!(paid.is_empty(), "{paid:?}");
    for (label, run) in [
        ("skipped", artifact_with("a::one", true, true, true)),
        ("failed", artifact_with("a::one", false, false, true)),
        ("invalid tip", artifact_with("a::one", true, false, false)),
    ] {
        let found = live_debts_findings(&debts, &[run], &[], Profile::Cutover);
        assert_eq!(found.len(), 1, "{label}");
        assert_eq!(found[0].rule, ParityRule::R3TestNotPassed, "{label}");
    }
}

#[test]
fn live_debt_ids_must_exist_in_the_test_list() {
    let found = live_debts_findings(
        &[debt("a::typo", "")],
        &[artifact_with("a::one", true, false, true)],
        &[],
        Profile::Cutover,
    );
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].rule, ParityRule::R3EvidenceMissing);
}

/// One run that lists `listed`, all ok, with one skip row `(id, reason)`.
fn artifact_with_skip(listed: &[&str], id: &str, reason: &str) -> RunArtifact {
    RunArtifact {
        run: Run {
            listed: listed.iter().map(|test| (*test).to_owned()).collect(),
            outcomes: listed
                .iter()
                .map(|test| ((*test).to_owned(), TestOutcome::Ok))
                .collect(),
            skipped: vec![SkipRow {
                test: id.to_owned(),
                reason: reason.to_owned(),
            }],
        },
        started_at: Timestamp::from_second(1_800_000_000).unwrap(),
        source_tip: "tip".to_owned(),
        tip_valid: true,
    }
}

#[test]
fn a_skip_row_under_an_id_that_is_not_the_libtest_id_is_a_blocking_finding() {
    const TEST: &str = "infra_redis::client::cluster_keys_with_same_tag_land_in_one_slot";
    let debts = [debt(TEST, "")];
    let runs = [artifact_with_skip(
        &[TEST],
        "infra_redis::cluster_keys_with_same_tag_land_in_one_slot",
        "missing: LITELLM_TEST_REDIS_CLUSTER_URLS",
    )];
    for profile in [Profile::Rc, Profile::Cutover] {
        assert!(live_debts_findings(&debts, &runs, &[], profile).is_empty());
    }
    let found = live_skip_findings(&debts, &runs);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].rule, ParityRule::R5Orphan);
    assert!(found[0].blocking);
    assert!(
        found[0]
            .detail
            .contains("`infra_redis::cluster_keys_with_same_tag_land_in_one_slot`"),
        "{}",
        found[0].detail
    );
}

#[test]
fn an_opportunistic_or_replay_skip_under_an_unlisted_id_is_a_blocking_finding() {
    for reason in [
        OPPORTUNISTIC_REASON.to_owned(),
        format!("{REPLAY_SAMPLE_REASON_PREFIX}s: replay/openai/chat/stream"),
    ] {
        let runs = [artifact_with_skip(&["a::one"], "one", &reason)];
        let found = live_skip_findings(&[], &runs);
        assert_eq!(found.len(), 1, "{reason}: {found:?}");
        assert!(found[0].blocking, "{reason}");
    }
}

#[test]
fn a_live_skip_of_a_listed_test_without_a_debt_is_a_blocking_finding() {
    let runs = [artifact_with_skip(
        &["a::one", "a::two"],
        "a::two",
        "missing: LITELLM_TEST_KEYCLOAK_URL",
    )];
    let found = live_skip_findings(&[debt("a::one", "")], &runs);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].rule, ParityRule::R5Orphan);
    assert!(found[0].blocking);
    assert!(
        found[0].detail.contains("matches no debt"),
        "{}",
        found[0].detail
    );
    assert!(live_skip_findings(&[debt("a::two", "")], &runs).is_empty());
}

#[test]
fn opportunistic_and_replay_sample_skips_of_listed_tests_need_no_debt() {
    for reason in [
        OPPORTUNISTIC_REASON.to_owned(),
        format!("{REPLAY_SAMPLE_REASON_PREFIX}s: replay/openai/chat/stream"),
        format!("{REPLAY_SAMPLE_REASON_PREFIX}: replay/bridges/b6/thinking_to_reasoning"),
    ] {
        let runs = [artifact_with_skip(&["a::one"], "a::one", &reason)];
        let found = live_skip_findings(&[], &runs);
        assert!(found.is_empty(), "{reason}: {found:?}");
    }
}

#[test]
fn a_waived_debt_needs_a_matching_waiver_record() {
    let runs = [artifact_with("a::one", true, true, true)];
    let waiver = Waiver {
        row: "live-debt-a-one".to_owned(),
        reason: "not applicable by design".to_owned(),
        proposer: "alice".to_owned(),
        approver: "bob".to_owned(),
        anchor: "a".to_owned(),
    };
    let with_record = live_debts_findings(
        &[debt("a::one", "live-debt-a-one")],
        &runs,
        std::slice::from_ref(&waiver),
        Profile::Cutover,
    );
    assert!(with_record.is_empty(), "{with_record:?}");
    let without_record = live_debts_findings(
        &[debt("a::one", "live-debt-a-one")],
        &runs,
        &[],
        Profile::Cutover,
    );
    assert_eq!(without_record.len(), 1);
    assert_eq!(without_record[0].rule, ParityRule::R4NoWaiver);
}

#[test]
fn live_debt_stage_is_blocking_in_cutover_and_reporting_in_rc() {
    let debts = [debt("a::one", "")];
    let runs = [artifact_with("a::one", true, true, true)];
    let cutover = live_debts_findings(&debts, &runs, &[], Profile::Cutover);
    let rc = live_debts_findings(&debts, &runs, &[], Profile::Rc);
    assert_eq!(cutover.len(), 1);
    assert_eq!(rc.len(), 1);
    assert!(cutover[0].blocking);
    assert!(!rc[0].blocking);
}

#[test]
fn live_debt_stage_with_an_empty_current_run_reports_every_debt_and_blocks_only_in_cutover() {
    let root = workspace_root();
    let total = load_live_debts(&root).unwrap().len();
    for (profile, ok) in [(Profile::Rc, true), (Profile::Cutover, false)] {
        let run_dir = fresh_run_dir("release_live_debts_fresh_run");
        let outcome = live_debts_stage(
            &context(root.clone(), profile),
            &run_dir,
            Timestamp::now(),
            "HEAD",
        );
        assert_eq!(outcome.stage, Stage::LiveDebts);
        assert_eq!(outcome.ok, ok, "{profile:?}");
        assert_eq!(
            outcome.detail,
            format!("{total} debts, {total} unpaid, 0 unaccounted skips")
        );
    }
}

#[test]
fn live_debt_file_refuses_duplicate_blank_and_unknown_entries() {
    const TAIL: &str = "owner = \"o\"\nreason = \"r\"\n";
    let one = format!("[[debt]]\ntest = \"a::one\"\ngroup = \"G1\"\n{TAIL}");
    assert_eq!(parse_live_debts(&one).unwrap().len(), 1);
    assert!(parse_live_debts(&format!("{one}{one}")).is_err());
    assert!(parse_live_debts(&format!("[[debt]]\ntest = \" \"\ngroup = \"G1\"\n{TAIL}")).is_err());
    assert!(parse_live_debts(&format!("{one}extra = 1\n")).is_err());
}

#[test]
fn live_debt_without_an_owner_or_a_reason_is_refused() {
    let head = "[[debt]]\ntest = \"a::one\"\ngroup = \"G1\"\n";
    let refusal = |tail: &str| match parse_live_debts(&format!("{head}{tail}")) {
        Err(XtaskError::Parity(message)) => message,
        other => panic!("expected a live debt refusal for `{tail}`: {other:?}"),
    };
    for (tail, field) in [("reason = \"r\"\n", "owner"), ("owner = \"o\"\n", "reason")] {
        let message = refusal(tail);
        assert!(
            message.starts_with("docs/parity/live_debts.toml: ")
                && message.contains(&format!("missing field `{field}`")),
            "{message}"
        );
    }
    let blank = "docs/parity/live_debts.toml: a debt has an empty test id, group, owner or reason";
    assert_eq!(refusal("owner = \" \"\nreason = \"r\"\n"), blank);
    assert_eq!(refusal("owner = \"o\"\nreason = \"\"\n"), blank);
}

#[test]
fn committed_live_debts_are_transcribed_from_the_register() {
    let root = workspace_root();
    let debts = load_live_debts(&root).unwrap();
    assert_eq!(debts.len(), 463);
    let register =
        std::fs::read_to_string(root.join("docs/superpowers/live-acceptance-register.md")).unwrap();
    let missing: Vec<&str> = debts
        .iter()
        .filter(|debt| {
            let (module, name) = debt.test.rsplit_once("::").unwrap();
            let last_module = module.rsplit("::").next().unwrap();
            !register.contains(&debt.test)
                && !(register.contains(name) && register.contains(last_module))
        })
        .map(|debt| debt.test.as_str())
        .collect();
    assert!(missing.is_empty(), "not in the register: {missing:?}");
    let waivers = std::fs::read_to_string(root.join("docs/parity/waivers.toml")).unwrap();
    let unknown_waivers: Vec<&str> = debts
        .iter()
        .filter(|debt| {
            !debt.waived_by.is_empty()
                && !waivers.contains(&format!("row = \"{}\"", debt.waived_by))
        })
        .map(|debt| debt.test.as_str())
        .collect();
    assert!(
        unknown_waivers.is_empty(),
        "waived by a row that is not in waivers.toml: {unknown_waivers:?}"
    );
    for debt in &debts {
        assert_names_a_test_of_the_suite(&root, &debt.test);
    }
}

/// Asserts that `id` (a test path below the suite root, as libtest lists it) names a test function:
/// the longest module prefix that has a file under `tests/test_suite/suite` holds `fn <name>(`. A
/// shorter prefix covers cases inside an inline `mod` of that file.
fn assert_names_a_test_of_the_suite(root: &Path, id: &str) {
    let (module, name) = id.rsplit_once("::").unwrap();
    let suite = root.join("tests/test_suite/suite");
    let segments: Vec<&str> = module.split("::").collect();
    let file = (1..=segments.len())
        .rev()
        .flat_map(|len| {
            let dir = segments[..len].join("/");
            [
                suite.join(format!("{dir}.rs")),
                suite.join(format!("{dir}/mod.rs")),
            ]
        })
        .find(|path| path.is_file())
        .unwrap_or_else(|| panic!("{id}: no module file under {}", suite.display()));
    let source = std::fs::read_to_string(&file).unwrap();
    let lines: Vec<&str> = source.lines().map(str::trim).collect();
    let macro_case = lines
        .windows(2)
        .any(|pair| pair[0].ends_with("!(") && pair[1] == format!("{name},"));
    assert!(
        source.contains(&format!("fn {name}(")) || macro_case,
        "{id} names no test of {}",
        file.display()
    );
}

const REQUIRED_DRILLS: &str = "cases = [\"e2e::drills::one\", \"e2e::drills::two\"]\n";

/// Commits a strict-run directory at `rel` whose run reports `case` with `outcome` on `tip`, and
/// returns the sha256 of its `run.txt`.
fn drill_run(dir: &Path, rel: &str, tip: &str, case: &str, outcome: &str) -> String {
    let run = format!("test {case} ... {outcome}\n");
    commit(dir, &format!("{rel}/list.txt"), &format!("{case}: test\n"));
    commit(dir, &format!("{rel}/run.txt"), &run);
    commit(
        dir,
        &format!("{rel}/report.json"),
        &format!("{{\"started_at\":\"2026-12-10T00:00:00Z\",\"source_tip\":\"{tip}\"}}"),
    );
    sha256_hex(run.as_bytes())
}

fn drill_record(tip: &str, cases: &[(&str, &str, &str)]) -> String {
    let mut text =
        format!("source_tip = \"{tip}\"\nenvironment = \"staging\"\ndate = \"2026-12-10\"\n");
    for (case, artifact, sha256) in cases {
        text.push_str(&format!(
            "\n[[drills]]\ncase = \"{case}\"\nartifact = \"{artifact}\"\nsha256 = \"{sha256}\"\n"
        ));
    }
    text
}

const RUN_ONE: &str = "docs/release/drills/2026-12-10/one";
const RUN_TWO: &str = "docs/release/drills/2026-12-10/two";

#[test]
fn drill_records_cover_the_required_cases_on_a_valid_source_tip() {
    let dir = repo("release_drill_records_valid");
    let tip = commit(&dir, "crates/a/src/lib.rs", "one");
    commit(&dir, "docs/parity/required_drills.toml", REQUIRED_DRILLS);
    let one = drill_run(&dir, RUN_ONE, &tip, "e2e::drills::one", "ok");
    let two = drill_run(&dir, RUN_TWO, &tip, "e2e::drills::two", "ok");
    let head = commit(
        &dir,
        "docs/release/drills/2026-12-10.toml",
        &drill_record(
            &tip,
            &[
                ("e2e::drills::one", RUN_ONE, &one),
                ("e2e::drills::two", RUN_TWO, &two),
            ],
        ),
    );
    let coverage = check_drill_records(&dir, &head).unwrap();
    assert_eq!(coverage.records, 1);
    assert_eq!(coverage.stale_records, 0);
    assert!(coverage.missing.is_empty(), "{coverage:?}");
}

#[test]
fn a_drill_record_on_a_stale_source_tip_covers_nothing() {
    let dir = repo("release_drill_records_stale");
    let tip = commit(&dir, "crates/a/src/lib.rs", "one");
    commit(&dir, "docs/parity/required_drills.toml", REQUIRED_DRILLS);
    let one = drill_run(&dir, RUN_ONE, &tip, "e2e::drills::one", "ok");
    commit(
        &dir,
        "docs/release/drills/2026-12-10.toml",
        &drill_record(&tip, &[("e2e::drills::one", RUN_ONE, &one)]),
    );
    let head = commit(&dir, "crates/a/src/lib.rs", "two");
    let coverage = check_drill_records(&dir, &head).unwrap();
    assert_eq!(coverage.stale_records, 1);
    assert_eq!(coverage.missing, ["e2e::drills::one", "e2e::drills::two"]);
}

/// Ruling 218: the record's tip is valid but the run directory was produced on an older source
/// tip, so the case is not covered.
#[test]
fn a_drill_run_on_a_stale_source_tip_does_not_cover_its_case() {
    let dir = repo("release_drill_run_stale");
    let old = commit(&dir, "crates/a/src/lib.rs", "one");
    let tip = commit(&dir, "crates/a/src/lib.rs", "two");
    commit(&dir, "docs/parity/required_drills.toml", REQUIRED_DRILLS);
    let one = drill_run(&dir, RUN_ONE, &old, "e2e::drills::one", "ok");
    let two = drill_run(&dir, RUN_TWO, &tip, "e2e::drills::two", "ok");
    let head = commit(
        &dir,
        "docs/release/drills/2026-12-10.toml",
        &drill_record(
            &tip,
            &[
                ("e2e::drills::one", RUN_ONE, &one),
                ("e2e::drills::two", RUN_TWO, &two),
            ],
        ),
    );
    let coverage = check_drill_records(&dir, &head).unwrap();
    assert_eq!(coverage.stale_records, 0);
    assert_eq!(coverage.missing, ["e2e::drills::one"]);
}

#[test]
fn a_drill_record_missing_a_required_case_lists_it() {
    let dir = repo("release_drill_records_partial");
    let tip = commit(&dir, "crates/a/src/lib.rs", "one");
    commit(&dir, "docs/parity/required_drills.toml", REQUIRED_DRILLS);
    let one = drill_run(&dir, RUN_ONE, &tip, "e2e::drills::one", "ok");
    let head = commit(
        &dir,
        "docs/release/drills/2026-12-10.toml",
        &drill_record(&tip, &[("e2e::drills::one", RUN_ONE, &one)]),
    );
    assert_eq!(
        check_drill_records(&dir, &head).unwrap().missing,
        ["e2e::drills::two"]
    );
}

#[test]
fn malformed_drill_records_are_refused() {
    let refusal = |dir: &Path, head: &str| match check_drill_records(dir, head) {
        Err(XtaskError::Drill(message)) => message,
        other => panic!("expected a drill record refusal: {other:?}"),
    };
    for label in [
        "artifact_absent",
        "artifact_outside",
        "artifact_a_file",
        "digest_differs",
        "case_failed",
        "no_drill",
        "unknown_key",
    ] {
        let dir = repo(&format!("release_drill_records_bad_{label}"));
        let tip = commit(&dir, "crates/a/src/lib.rs", "one");
        commit(&dir, "docs/parity/required_drills.toml", REQUIRED_DRILLS);
        let ok = drill_run(&dir, RUN_ONE, &tip, "e2e::drills::one", "ok");
        let failed = drill_run(&dir, RUN_TWO, &tip, "e2e::drills::one", "FAILED");
        let entry = |artifact: &str, sha256: &str| {
            drill_record(&tip, &[("e2e::drills::one", artifact, sha256)])
        };
        let text = match label {
            "artifact_absent" => entry("docs/release/drills/none", &ok),
            "artifact_outside" => entry("../outside", &ok),
            "artifact_a_file" => entry(&format!("{RUN_ONE}/run.txt"), &ok),
            "digest_differs" => entry(RUN_ONE, "00"),
            "case_failed" => entry(RUN_TWO, &failed),
            "no_drill" => drill_record(&tip, &[]),
            _ => format!("{}extra = 1\n", drill_record(&tip, &[])),
        };
        let head = commit(&dir, "docs/release/drills/2026-12-10.toml", &text);
        let record = dir.join("docs/release/drills/2026-12-10.toml");
        let message = refusal(&dir, &head);
        let detail = message
            .strip_prefix(&format!("{}: ", record.display()))
            .unwrap_or_else(|| panic!("{label}: the refusal does not name the record: {message}"));
        let not_a_run = |artifact: &str| {
            format!(
                "artifact `{artifact}` of `e2e::drills::one` is not a strict-run directory inside \
                 the repository (list.txt, run.txt, report.json)"
            )
        };
        match label {
            "artifact_absent" => assert_eq!(detail, not_a_run("docs/release/drills/none")),
            "artifact_outside" => assert_eq!(detail, not_a_run("../outside")),
            "artifact_a_file" => assert_eq!(detail, not_a_run(&format!("{RUN_ONE}/run.txt"))),
            "digest_differs" => assert_eq!(
                detail,
                format!(
                    "artifact `{RUN_ONE}` of `e2e::drills::one` has the run.txt sha256 {ok}, the \
                     record says 00"
                )
            ),
            "case_failed" => assert_eq!(
                detail,
                format!("the run `{RUN_TWO}` does not show `e2e::drills::one` passed")
            ),
            "no_drill" => assert_eq!(detail, "the record has no environment or no drill"),
            _ => assert!(
                detail.contains("unknown field `extra`"),
                "{label}: {detail}"
            ),
        }
    }
    let dir = repo("release_drill_records_bad_name");
    let tip = commit(&dir, "crates/a/src/lib.rs", "one");
    commit(&dir, "docs/parity/required_drills.toml", REQUIRED_DRILLS);
    let one = drill_run(&dir, RUN_ONE, &tip, "e2e::drills::one", "ok");
    let head = commit(
        &dir,
        "docs/release/drills/2026-12-11.toml",
        &drill_record(&tip, &[("e2e::drills::one", RUN_ONE, &one)]),
    );
    assert_eq!(
        refusal(&dir, &head),
        format!(
            "{}: the file name is not the record date 2026-12-10",
            dir.join("docs/release/drills/2026-12-11.toml").display()
        )
    );
}

#[test]
fn drill_stage_blocks_missing_coverage_in_cutover_and_reports_it_in_rc() {
    let dir = repo("release_drill_stage_profiles");
    commit(&dir, "crates/a/src/lib.rs", "one");
    let head = commit(&dir, "docs/parity/required_drills.toml", REQUIRED_DRILLS);
    for (profile, ok) in [(Profile::Rc, true), (Profile::Cutover, false)] {
        let outcome = drill_records_stage(&context(dir.clone(), profile), &head);
        assert_eq!(outcome.stage, Stage::DrillRecords);
        assert_eq!(outcome.ok, ok, "{profile:?}");
        assert!(
            outcome.detail.contains("e2e::drills::two"),
            "{}",
            outcome.detail
        );
    }
}

#[test]
fn drill_stage_fails_in_every_profile_when_a_record_is_malformed() {
    let dir = repo("release_drill_stage_malformed");
    commit(&dir, "crates/a/src/lib.rs", "one");
    commit(&dir, "docs/parity/required_drills.toml", REQUIRED_DRILLS);
    let head = commit(&dir, "docs/release/drills/2026-12-10.toml", "not toml [");
    assert!(!drill_records_stage(&context(dir, Profile::Rc), &head).ok);
}

#[test]
fn committed_required_drills_name_cases_of_the_drill_runbook() {
    let root = workspace_root();
    let required = std::fs::read_to_string(root.join("docs/parity/required_drills.toml")).unwrap();
    let runbook = std::fs::read_to_string(root.join("docs/release/dr-drills.md")).unwrap();
    let cases: Vec<&str> = required
        .lines()
        .filter_map(|line| line.trim().strip_prefix('"'))
        .filter_map(|rest| rest.split('"').next())
        .collect();
    assert!(!cases.is_empty());
    for case in cases {
        assert!(case.starts_with("e2e::drills::"), "{case}");
        assert!(runbook.contains(case), "{case} is not in dr-drills.md");
        assert_names_a_test_of_the_suite(&root, case);
    }
}

/// A run directory as the strict run leaves it: libtest files and no `report.json`.
fn fresh_run_dir(case: &str) -> PathBuf {
    let dir = dist_dir(case).unwrap();
    for entry in std::fs::read_dir(&dir).unwrap().flatten() {
        std::fs::remove_file(entry.path()).ok();
    }
    std::fs::write(dir.join("list.txt"), "").unwrap();
    std::fs::write(dir.join("run.txt"), "").unwrap();
    dir
}

#[test]
fn parity_stage_reads_the_current_run_without_its_report_file() {
    let root = workspace_root();
    let head = git(&root, &["rev-parse", "HEAD"]);
    let run_dir = fresh_run_dir("release_parity_fresh_run");
    assert!(!run_dir.join("report.json").exists());
    let (outcome, _) = parity_stage(
        &context(root, Profile::Rc),
        &run_dir,
        Timestamp::now(),
        &head,
    );
    assert_eq!(outcome.stage, Stage::Parity);
    assert!(
        !outcome.detail.contains("report.json"),
        "the stage looked for the report of the run in progress: {}",
        outcome.detail
    );
}

/// Ruling 163: the replay gate stage runs the gate on the inputs of the run itself; with none of
/// them it fails in both profiles and names each missing input instead of passing.
#[test]
fn replay_gate_stage_fails_closed_naming_every_missing_input_in_every_profile() {
    let dir = repo("release_replay_gate_missing_inputs");
    commit(&dir, "crates/a/src/lib.rs", "one");
    let run_dir = fresh_run_dir("release_replay_gate_missing_inputs_run");
    for profile in [Profile::Rc, Profile::Cutover] {
        let (outcome, figures) =
            replay_gate_stage(&context(dir.clone(), profile), &run_dir, Timestamp::now());
        assert_eq!(outcome.stage, Stage::ReplayGate);
        assert!(!outcome.ok, "{profile:?}: {}", outcome.detail);
        for named in ["replay results", "rehearsal record", "--rehearsal-run"] {
            assert!(
                outcome.detail.contains(named),
                "{profile:?} does not name {named}: {}",
                outcome.detail
            );
        }
        assert_eq!(figures, ReplayFigures::default());
    }
}

/// Ruling 163: the results come from the run directory, `as_of` is the gate start, the rehearsal
/// record is the newest committed one and the record mode run is the one given on the command line.
#[test]
fn replay_gate_args_come_from_the_run_the_newest_rehearsal_and_the_rehearsal_run() {
    let dir = repo("release_replay_gate_inputs");
    commit(&dir, "docs/release/rehearsals/README.md", "records");
    commit(&dir, "docs/release/rehearsals/2027-01-10.toml", "older");
    commit(&dir, "docs/release/rehearsals/2027-01-20.toml", "newer");
    let run_dir = fresh_run_dir("release_replay_gate_inputs_run");
    std::fs::write(run_dir.join(REPLAY_RESULTS_FILE), "[]").unwrap();
    let record_run = dir.join("record-run");
    let mut ctx = context(dir.clone(), Profile::Cutover);
    ctx.rehearsal_run = Some(record_run.clone());
    let started_at = Timestamp::from_second(1_800_000_000).unwrap();
    let args = replay_gate_args(&ctx, &run_dir, started_at).unwrap();
    assert_eq!(
        args.rehearsal,
        dir.join("docs/release/rehearsals/2027-01-20.toml")
    );
    assert_eq!(args.results, run_dir.join(REPLAY_RESULTS_FILE));
    assert_eq!(args.fixtures, dir.join("tests/test_suite/fixtures/replay"));
    assert_eq!(args.record_run, Some(record_run));
    assert_eq!(args.as_of, started_at);
    assert_eq!(args.root, dir);
    ctx.rehearsal_run = None;
    let missing = replay_gate_args(&ctx, &run_dir, started_at).unwrap_err();
    assert_eq!(missing.len(), 1, "{missing:?}");
    assert!(missing[0].contains("--rehearsal-run"), "{missing:?}");
}

/// Ruling 164: a run without `--images` scanned no runtime image, so the image scan fails in both
/// profiles and the cutover condition `python_free_path` is false.
#[test]
fn image_scan_without_an_image_fails_in_every_profile_and_fails_python_free_path() {
    for profile in [Profile::Rc, Profile::Cutover] {
        let (outcome, digests) = image_scan_stage(&context(workspace_root(), profile));
        assert_eq!(outcome.stage, Stage::ImageScan);
        assert!(!outcome.ok, "{profile:?}");
        assert!(outcome.detail.contains("--images"), "{}", outcome.detail);
        assert!(digests.is_empty());
        let stages: Vec<StageResult> = plan(profile)
            .into_iter()
            .map(|stage| {
                if stage == Stage::ImageScan {
                    outcome.clone()
                } else {
                    StageResult {
                        stage,
                        ok: true,
                        detail: String::new(),
                    }
                }
            })
            .collect();
        assert_eq!(cutover(&stages, &[], true).failing(), ["python_free_path"]);
    }
}

/// Ruling 166: the report lists every waiver of `docs/parity/waivers.toml` with its approver and
/// carries the replay gate's `N_min` and sample count instead of fixed empty values.
#[test]
fn the_report_lists_the_committed_waivers_and_the_replay_gate_figures() {
    use ::xtask::parity::ledger::{load_approvers, load_waivers};

    let root = workspace_root();
    let approvers = load_approvers(&root.join("docs/parity/approvers.toml"), false).unwrap();
    let expected: Vec<String> = load_waivers(&root.join("docs/parity/waivers.toml"), &approvers)
        .unwrap()
        .into_iter()
        .map(|waiver| format!("{} approved by {}", waiver.row, waiver.approver))
        .collect();
    assert!(
        !expected.is_empty(),
        "waivers.toml holds the committed waivers"
    );
    let run = Run {
        listed: Default::default(),
        outcomes: Default::default(),
        skipped: Vec::new(),
    };
    let outputs = StageOutputs {
        open_rows: vec!["A1:y".to_owned()],
        image_digests: vec!["sha256:1".to_owned()],
        replay: ReplayFigures {
            n_min: Some(1200),
            samples: Some(1300),
        },
        tree_clean: false,
    };
    let assemble = |outputs: StageOutputs| {
        assemble_report(
            &context(root.clone(), Profile::Rc),
            Timestamp::now(),
            Vec::new(),
            &run,
            outputs,
            None,
        )
        .unwrap()
    };
    let clean = assemble(StageOutputs {
        tree_clean: true,
        ..outputs.clone()
    });
    assert_eq!(clean.head_at_report.as_deref(), Some(clean.head.as_str()));
    let report = assemble(outputs);
    assert_eq!(
        report.head_at_report, None,
        "a dirty tree has no head_at_report"
    );
    assert_eq!(report.waivers, expected);
    assert_eq!(
        (report.n_min, report.replay_samples),
        (Some(1200), Some(1300))
    );
    assert_eq!(report.open_rows, ["A1:y"]);
    assert_eq!(report.image_digests, ["sha256:1"]);
}

/// Ruling 187: replay findings only report in rc and block in cutover, as bench verdicts and drill
/// records do; a gate that could not read its inputs fails both profiles.
#[test]
fn replay_findings_report_in_rc_and_block_in_cutover_and_a_gate_error_fails_both() {
    use ::xtask::replay_gate::{GateOutcome, NMin, ReplayFinding, ReplayRule};

    let outcome = |findings: Vec<ReplayFinding>| GateOutcome {
        floor: NMin {
            terms: vec![("cells", 30)],
            open: Vec::new(),
            pairs: Vec::new(),
            unresolved: Vec::new(),
        },
        samples: 12,
        findings,
    };
    let missing_cell = ReplayFinding {
        rule: ReplayRule::CellMissing,
        subject: "openai/chat".to_owned(),
        detail: "no passing sample is recorded for this cell".to_owned(),
    };
    for (profile, ok_with_findings) in [(Profile::Rc, true), (Profile::Cutover, false)] {
        let (clean, figures) = replay_gate_result(profile, Ok(outcome(Vec::new())));
        assert!(clean.ok, "{profile:?}: {}", clean.detail);
        assert_eq!(
            figures,
            ReplayFigures {
                n_min: Some(30),
                samples: Some(12)
            }
        );
        let (found, figures) = replay_gate_result(profile, Ok(outcome(vec![missing_cell.clone()])));
        assert_eq!(found.stage, Stage::ReplayGate);
        assert_eq!(found.ok, ok_with_findings, "{profile:?}: {}", found.detail);
        assert!(found.detail.contains("openai/chat"), "{}", found.detail);
        assert_eq!(figures.samples, Some(12));
        let (failed, figures) = replay_gate_result(
            profile,
            Err(XtaskError::Replay("results.json: unreadable".to_owned())),
        );
        assert!(!failed.ok, "{profile:?}");
        assert_eq!(figures, ReplayFigures::default());
    }
}
