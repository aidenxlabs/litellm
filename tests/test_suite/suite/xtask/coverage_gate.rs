use ::xtask::XtaskError;
use ::xtask::coverage_gate::{Exception, Thresholds, check, parse_exceptions};
use ::xtask::parity::gate::{ParityFinding, ParityRule};
use litellm_test_suite::fixture_path;
use serde_json::{Value, json};

/// One file entry in the shape of the `llvm-cov export` JSON: the path under the checkout and its
/// `segments`. The `summary` it carries deliberately disagrees with the segments (no line
/// covered), so a test that passes shows the gate reads the segments, not `summary.lines`.
fn entry(path: &str, segments: Vec<Value>) -> Value {
    json!({
        "filename": format!("/work/litellm/{path}"),
        "segments": segments,
        "summary": {"lines": {"count": 1, "covered": 0, "percent": 0.0}},
    })
}

/// Segments that instrument lines `1..=count`: one region with count 1 over the first `covered`
/// lines, then one region with count 0 over the rest.
fn spans(count: u32, covered: u32) -> Vec<Value> {
    let mut out = Vec::new();
    if covered > 0 {
        out.push(json!([1, 1, 1, true, true, false]));
        out.push(json!([covered, 99, 0, false, false, false]));
    }
    if count > covered {
        out.push(json!([covered + 1, 1, 0, true, true, false]));
        out.push(json!([count, 99, 0, false, false, false]));
    }
    out
}

/// A file of `count` instrumented lines of which the first `covered` ran.
fn lines_entry(path: &str, count: u32, covered: u32) -> Value {
    entry(path, spans(count, covered))
}

/// Segments that instrument each `(line, count)` as one region opening and closing on that line.
fn segments(lines: &[(u32, u64)]) -> Vec<Value> {
    lines
        .iter()
        .flat_map(|(line, count)| {
            [
                json!([line, 1, count, true, true, false]),
                json!([line, 80, 0, false, false, false]),
            ]
        })
        .collect()
}

fn report(entries: Vec<Value>) -> Value {
    json!({"data": [{"files": entries}]})
}

/// The files given, plus one fully covered file under every threshold prefix and a large fully
/// covered file, so a test judges only the files it names.
fn padded(mut entries: Vec<Value>) -> Value {
    for threshold in Thresholds::design_section_11().0 {
        entries.push(lines_entry(&format!("{}pad.rs", threshold.prefix), 1, 1));
    }
    entries.push(lines_entry("crates/server/src/pad.rs", 100_000, 100_000));
    report(entries)
}

/// A report of the files given as `(path, instrumented lines, covered lines)`, padded.
fn summary(files: &[(&str, u32, u32)]) -> Value {
    padded(
        files
            .iter()
            .map(|(path, count, covered)| lines_entry(path, *count, *covered))
            .collect(),
    )
}

fn findings(report: &Value, exceptions: &[Exception]) -> Vec<ParityFinding> {
    check(report, &Thresholds::design_section_11(), exceptions).unwrap()
}

fn failing(files: &[(&str, u32, u32)], exceptions: &[Exception]) -> usize {
    findings(&summary(files), exceptions).len()
}

fn details(found: &[ParityFinding]) -> Vec<&str> {
    found
        .iter()
        .map(|finding| finding.detail.as_str())
        .collect()
}

#[test]
fn domain_below_100_fails() {
    assert_eq!(failing(&[("crates/domain/src/a.rs", 100, 99)], &[]), 1);
    assert_eq!(failing(&[("crates/domain/src/a.rs", 100, 100)], &[]), 0);
    let findings = check(
        &summary(&[("crates/domain/src/a.rs", 100, 99)]),
        &Thresholds::design_section_11(),
        &[],
    )
    .unwrap();
    assert_eq!(findings[0].rule, ParityRule::R3TestNotPassed);
    assert!(findings[0].blocking);
    assert!(findings[0].detail.contains("crates/domain/src/a.rs"));
}

#[test]
fn admission_billing_router_modules_must_be_100() {
    for dir in ["admission", "billing", "router"] {
        let path = format!("crates/app/src/{dir}/x.rs");
        assert_eq!(failing(&[(&path, 100, 99)], &[]), 1, "{dir}");
        assert_eq!(failing(&[(&path, 100, 100)], &[]), 0, "{dir}");
    }
}

#[test]
fn other_app_modules_need_90() {
    assert_eq!(failing(&[("crates/app/src/other/x.rs", 100, 89)], &[]), 1);
    assert_eq!(failing(&[("crates/app/src/other/x.rs", 100, 90)], &[]), 0);
}

/// Ruling 265: a file outside the per-file tiers is judged only through its crate's total.
#[test]
fn a_business_file_is_judged_through_its_crate_total_not_on_its_own() {
    assert_eq!(
        failing(
            &[
                ("crates/infra-tokenizer/src/x.rs", 100, 1),
                ("crates/infra-tokenizer/src/y.rs", 10_000, 10_000),
            ],
            &[]
        ),
        0
    );
}

/// Ruling 265: every crate not under the critical, core or utils tiers needs 85% in total.
#[test]
fn a_business_crate_below_85_in_total_fails_and_at_85_passes() {
    let found = findings(
        &summary(&[
            ("crates/infra-tokenizer/src/a.rs", 50, 50),
            ("crates/infra-tokenizer/src/b.rs", 50, 34),
        ]),
        &[],
    );
    assert_eq!(
        details(&found),
        ["crates/infra-tokenizer line coverage 84.00% is below 85% (84 of 100 lines, 0 excepted)"]
    );
    assert!(found[0].blocking);
    assert_eq!(found[0].rule, ParityRule::R3TestNotPassed);
    assert_eq!(
        failing(
            &[
                ("crates/infra-tokenizer/src/a.rs", 50, 50),
                ("crates/infra-tokenizer/src/b.rs", 50, 35),
            ],
            &[]
        ),
        0
    );
}

/// Ruling 265: each business crate is judged on its own total; a well-covered crate does not
/// lift another.
#[test]
fn business_crates_are_judged_one_by_one() {
    let found = findings(
        &summary(&[
            ("crates/infra-tokenizer/src/a.rs", 100, 36),
            ("crates/infra-cloud-auth/src/b.rs", 10_000, 10_000),
        ]),
        &[],
    );
    assert_eq!(
        details(&found),
        ["crates/infra-tokenizer line coverage 36.00% is below 85% (36 of 100 lines, 0 excepted)"]
    );
}

/// Ruling 265: a crate with a per-file threshold on part of its `src/` only (the billing data
/// access layer of infra-postgres) is a business crate as well; a crate whose whole `src/` has a
/// per-file threshold (domain, app, util) is judged per file only.
#[test]
fn only_crates_wholly_under_a_per_file_tier_are_left_out_of_the_business_tier() {
    let found = findings(
        &summary(&[
            ("crates/infra-postgres/src/x.rs", 100, 1),
            ("crates/infra-postgres/src/billing/settle.rs", 100, 100),
        ]),
        &[],
    );
    assert_eq!(
        details(&found),
        ["crates/infra-postgres line coverage 50.75% is below 85% (102 of 201 lines, 0 excepted)"]
    );
    let found = findings(
        &summary(&[
            ("crates/domain/src/a.rs", 100, 99),
            ("crates/app/src/other/x.rs", 100, 89),
            ("crates/util/src/a.rs", 100, 79),
        ]),
        &[],
    );
    assert_eq!(
        details(&found),
        [
            "crates/domain/src/a.rs line coverage 99.00% is below 100% (99 of 100 lines, 0 \
             excepted)",
            "crates/app/src/other/x.rs line coverage 89.00% is below 90% (89 of 100 lines, 0 \
             excepted)",
            "crates/util/src/a.rs line coverage 79.00% is below 80% (79 of 100 lines, 0 excepted)",
        ]
    );
}

/// Ruling 265: the utils tier is per file, 80%.
#[test]
fn a_util_file_needs_80() {
    assert_eq!(failing(&[("crates/util/src/secret.rs", 16, 12)], &[]), 1);
    assert_eq!(failing(&[("crates/util/src/secret.rs", 5, 4)], &[]), 0);
    assert_eq!(
        failing(
            &[
                ("crates/util/src/secret.rs", 100, 79),
                ("crates/util/src/big.rs", 10_000, 10_000),
            ],
            &[]
        ),
        1,
        "a well-covered util file does not lift another"
    );
}

/// Verified exception lines count as covered in a business crate's total, as they do per file.
#[test]
fn verified_exception_lines_count_toward_a_business_crate_total() {
    let path = "crates/infra-tokenizer/src/a.rs";
    let mut lines: Vec<(u32, u64)> = (1..=84).map(|line| (line, 1)).collect();
    lines.extend((85..=100).map(|line| (line, 0)));
    let report = padded(vec![entry(path, segments(&lines))]);
    assert_eq!(
        details(&findings(&report, &[])),
        ["crates/infra-tokenizer line coverage 84.00% is below 85% (84 of 100 lines, 0 excepted)"]
    );
    assert!(findings(&report, &[exception(path, &[85])]).is_empty());
}

#[test]
fn infra_postgres_billing_needs_90() {
    let path = "crates/infra-postgres/src/billing/settle.rs";
    assert_eq!(failing(&[(path, 100, 89)], &[]), 1);
    assert_eq!(failing(&[(path, 100, 90)], &[]), 0);
}

fn domain_file(lines: &[(u32, u64)]) -> Value {
    padded(vec![entry("crates/domain/src/a.rs", segments(lines))])
}

fn exception(path: &str, lines: &[u32]) -> Exception {
    Exception {
        path: path.to_owned(),
        lines: lines.to_vec(),
        reason: "unreachable arm".to_owned(),
    }
}

/// Ruling 218: an excepted line counts as covered only when the per-line data shows it
/// instrumented and uncovered; an exception for a file the report does not have is a finding.
#[test]
fn verified_exception_lines_count_as_covered_and_an_absent_file_is_a_finding() {
    let report = domain_file(&[(10, 0), (11, 0), (12, 4)]);
    let path = "crates/domain/src/a.rs";
    assert!(findings(&report, &[exception(path, &[10, 11])]).is_empty());
    assert_eq!(findings(&report, &[exception(path, &[10])]).len(), 1);
    let elsewhere = findings(&report, &[exception("crates/domain/src/b.rs", &[10, 11])]);
    assert_eq!(
        details(&elsewhere),
        [
            "coverage exception for `crates/domain/src/b.rs` names a file the coverage report \
             does not have",
            "crates/domain/src/a.rs line coverage 33.33% is below 100% (1 of 3 lines, 0 excepted)",
        ]
    );
}

/// Ruling 218: exceptions match the exact relative path, never a suffix.
#[test]
fn an_exception_matches_its_file_by_exact_path_not_by_suffix() {
    let report = domain_file(&[(10, 0), (11, 0)]);
    let found = findings(&report, &[exception("src/a.rs", &[10, 11])]);
    assert_eq!(found.len(), 2, "{:?}", details(&found));
    assert!(
        found[0]
            .detail
            .contains("`src/a.rs` names a file the coverage report does not have"),
        "{}",
        found[0].detail
    );
}

#[test]
fn an_excepted_line_that_is_covered_or_not_instrumented_is_a_finding() {
    let report = domain_file(&[(10, 0), (12, 4)]);
    let found = findings(
        &report,
        &[exception("crates/domain/src/a.rs", &[10, 12, 13])],
    );
    assert_eq!(
        details(&found),
        [
            "excepted line 12 of `crates/domain/src/a.rs` is covered; remove it from the exceptions",
            "excepted line 13 of `crates/domain/src/a.rs` is not an instrumented line",
        ]
    );
    assert!(found.iter().all(|finding| finding.blocking));
}

/// Line rules of llvm-cov's `LineCoverageStats`: a region that wraps onto the next line carries
/// its count there, a skipped region and a gap region instrument nothing.
#[test]
fn exception_lines_are_judged_with_the_llvm_cov_line_rules() {
    let lines = vec![
        json!([10, 1, 3, true, true, false]),
        json!([12, 5, 0, false, false, false]),
        json!([20, 1, 0, false, true, false]),
        json!([20, 9, 0, false, false, false]),
        json!([30, 1, 0, true, true, true]),
        json!([30, 9, 0, false, false, false]),
        json!([40, 1, 0, true, true, false]),
        json!([40, 9, 0, false, false, false]),
    ];
    let report = padded(vec![entry("crates/domain/src/a.rs", lines)]);
    let found = findings(
        &report,
        &[exception("crates/domain/src/a.rs", &[11, 20, 30, 40])],
    );
    assert_eq!(
        details(&found),
        [
            "excepted line 11 of `crates/domain/src/a.rs` is covered; remove it from the exceptions",
            "excepted line 20 of `crates/domain/src/a.rs` is not an instrumented line",
            "excepted line 30 of `crates/domain/src/a.rs` is not an instrumented line",
        ]
    );
}

/// Ruling 238: a file's line coverage is counted from its merged segments, whatever its
/// `summary.lines` says.
#[test]
fn file_coverage_is_counted_from_the_segments_not_from_the_summary_lines() {
    let mut half = entry("crates/domain/src/a.rs", segments(&[(10, 1), (11, 0)]));
    half["summary"] = json!({"lines": {"count": 100, "covered": 100, "percent": 100.0}});
    assert_eq!(
        details(&findings(&padded(vec![half]), &[])),
        ["crates/domain/src/a.rs line coverage 50.00% is below 100% (1 of 2 lines, 0 excepted)"]
    );
    let mut full = entry("crates/domain/src/a.rs", segments(&[(10, 1), (11, 2)]));
    full["summary"] = json!({"lines": {"count": 100, "covered": 0, "percent": 0.0}});
    assert!(findings(&padded(vec![full]), &[]).is_empty());
}

#[test]
fn a_file_without_per_line_data_is_an_error_even_without_exceptions() {
    let mut file = lines_entry("crates/domain/src/a.rs", 100, 100);
    file.as_object_mut().unwrap().remove("segments");
    let err = check(&padded(vec![file]), &Thresholds::design_section_11(), &[]).unwrap_err();
    assert!(
        matches!(
            &err,
            XtaskError::Parity(message) if message
                == "`/work/litellm/crates/domain/src/a.rs` has no per-line data (segments): its \
                    coverage cannot be computed"
        ),
        "{err:?}"
    );
}

/// Ruling 218: a gated prefix that no file of the report falls under fails the gate.
#[test]
fn a_gated_prefix_missing_from_the_report_fails() {
    let found = findings(
        &report(vec![lines_entry("crates/domain/src/a.rs", 1, 1)]),
        &[],
    );
    let expected: Vec<String> = Thresholds::design_section_11()
        .0
        .iter()
        .filter(|threshold| threshold.prefix != "crates/domain/src/")
        .map(|threshold| {
            format!(
                "no file of the coverage report is under `{}`",
                threshold.prefix
            )
        })
        .collect();
    assert_eq!(details(&found), expected);
}

/// The overall floor stands on its own: util files at their 80% floor can still pull the whole of
/// `crates/` below 85% while every tier passes.
#[test]
fn overall_coverage_of_the_crates_below_85_fails() {
    let found = findings(
        &summary(&[("crates/util/src/big.rs", 1_000_000, 830_000)]),
        &[],
    );
    assert_eq!(found.len(), 1, "{:?}", details(&found));
    assert!(
        found[0]
            .detail
            .starts_with("overall line coverage of crates/ 84."),
        "{}",
        found[0].detail
    );
    assert_eq!(
        failing(&[("crates/util/src/big.rs", 1_000_000, 900_000)], &[]),
        0
    );
}

#[test]
fn exception_without_reason_is_rejected() {
    for text in [
        "[[exception]]\npath = \"crates/domain/src/a.rs\"\nlines = [1]\nreason = \" \"\n",
        "[[exception]]\npath = \"crates/domain/src/a.rs\"\nlines = []\nreason = \"why\"\n",
        "[[exception]]\npath = \"\"\nlines = [1]\nreason = \"why\"\n",
        "[[exception]]\npath = \"crates/domain/src/a.rs\"\nlines = [1]\nreason = \"why\"\nextra = 1\n",
    ] {
        assert!(parse_exceptions(text).is_err(), "{text}");
    }
    assert_eq!(
        parse_exceptions(
            "[[exception]]\npath = \"crates/domain/src/a.rs\"\nlines = [1]\nreason = \"why\"\n"
        )
        .unwrap()
        .len(),
        1
    );
    assert!(parse_exceptions("").unwrap().is_empty());
}

#[test]
fn a_summary_without_files_is_an_error_not_a_pass() {
    let err = check(&json!({"data": []}), &Thresholds::design_section_11(), &[]).unwrap_err();
    assert!(
        matches!(
            &err,
            XtaskError::Parity(message) if message == "llvm-cov summary has no data[0].files"
        ),
        "{err:?}"
    );
    let err = check(
        &json!({"data": [{"files": [{"filename": "/x/crates/domain/src/a.rs"}]}]}),
        &Thresholds::design_section_11(),
        &[],
    )
    .unwrap_err();
    assert!(
        matches!(
            &err,
            XtaskError::Parity(message) if message
                == "`/x/crates/domain/src/a.rs` has no per-line data (segments): its coverage \
                    cannot be computed"
        ),
        "{err:?}"
    );
}

#[test]
fn the_captured_llvm_cov_summary_is_readable_and_names_the_gated_paths() {
    let path = fixture_path("xtask/llvm_cov_summary.json");
    let text = std::fs::read_to_string(&path).unwrap_or_else(|err| {
        panic!(
            "{}: {err}; capture it as fixtures/xtask/CAPTURE.md says",
            path.display()
        )
    });
    let captured: Value = serde_json::from_str(&text).unwrap();
    let found = check(&captured, &Thresholds::design_section_11(), &[]).unwrap();
    // Ruling 238: the numbers are those of the merged segments. The file's `summary.lines` in the
    // fixture reads 434 of 442 and 75 of 78.
    for expected in [
        "crates/domain/src/mcp/openapi.rs line coverage 99.27% is below 100% (406 of 409 lines, 0 \
         excepted)",
        "crates/app/src/router/provenance.rs line coverage 98.72% is below 100% (77 of 78 lines, 0 \
         excepted)",
    ] {
        assert!(details(&found).contains(&expected), "{:?}", details(&found));
    }
    let names: Vec<&str> = captured
        .pointer("/data/0/files")
        .and_then(Value::as_array)
        .unwrap()
        .iter()
        .filter_map(|file| file.get("filename").and_then(Value::as_str))
        .collect();
    for gated in [
        "/crates/domain/src/",
        "/crates/app/src/admission/",
        "/crates/app/src/billing/",
        "/crates/app/src/router/",
        "/crates/infra-postgres/src/billing/",
    ] {
        assert!(names.iter().any(|name| name.contains(gated)), "{gated}");
    }
}
