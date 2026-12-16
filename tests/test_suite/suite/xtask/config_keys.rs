//! `xtask config-keys` (design appendix A.3.14, ruling 143): the committed legacy key list and the
//! A.3.14 disposition table hold the same keys, each once, with well-formed dispositions.

use ::xtask::XtaskError;
use ::xtask::config_keys::{
    ConfigKeyRule, DESIGN, Finding, KEY_LIST, check, exit_code, extract_rows, parse_key_list, run,
};
use ::xtask::release::XTASK_STATIC;
use litellm_test_suite::workspace_root;

const HEADER: &str = "| 旧键 | 旧行为（参考位置） | 处置 | Rust 归属与证据 | 说明 | 状态 | 标记 |\n|---|---|---|---|---|---|---|\n";
const SERVED: &str = "| `general_settings.master_key` | master key | 承接 | `auth.master_key`（`crates/server/src/config.rs:1533`）；§8.1（design:1695） | — | 实现中（键级用例待绑定） | security |";
const NOT_APPLICABLE: &str = "| `general_settings.allow_user_auth` | 免认证 | 不适用 | — | — | 不适用（失败开放开关；Rust 恒为关闭行为） | fail-open |";
const CODE_GAP: &str = "| `litellm_settings.key_alias_pattern` | 别名正则 | CODE GAP | — | 缺少 key 名称格式策略；代码范围 `crates/app/src/admin/keys.rs` | 未开始（CODE GAP） | - |";

fn design_with(rows: &[&str]) -> String {
    format!(
        "### A.3 x\n\n#### A.3.14 旧配置键处置\n\n共 {} 项。\n\n{HEADER}{}\n\n### A.4 y\n",
        rows.len(),
        rows.join("\n")
    )
}

fn keys(list: &[&str]) -> Vec<String> {
    list.iter().map(|key| (*key).to_owned()).collect()
}

const THREE_KEYS: [&str; 3] = [
    "general_settings.allow_user_auth",
    "general_settings.master_key",
    "litellm_settings.key_alias_pattern",
];

fn findings_for(list: &[&str], rows: &[&str]) -> Vec<Finding> {
    check(&keys(list), &extract_rows(&design_with(rows)).unwrap())
}

fn rules(findings: &[Finding]) -> Vec<ConfigKeyRule> {
    findings.iter().map(|finding| finding.rule).collect()
}

#[test]
fn the_committed_key_list_and_design_table_agree_with_no_finding() {
    let findings = run(&workspace_root()).unwrap();
    assert_eq!(findings, Vec::<Finding>::new());
    assert_eq!(exit_code(&findings), 0);
}

#[test]
fn the_committed_key_list_holds_as_many_keys_as_a_3_14_states() {
    let root = workspace_root();
    let list = parse_key_list(&std::fs::read_to_string(root.join(KEY_LIST)).unwrap()).unwrap();
    let design = std::fs::read_to_string(root.join(DESIGN)).unwrap();
    let section = design
        .split_once("#### A.3.14 ")
        .map(|(_, rest)| rest)
        .unwrap();
    let (_, after) = section.split_once("共 ").unwrap();
    let stated: usize = after
        .chars()
        .take_while(char::is_ascii_digit)
        .collect::<String>()
        .parse()
        .unwrap();
    assert_eq!(list.len(), stated);
    assert_eq!(extract_rows(&design).unwrap().len(), stated);
}

/// Every `<root>/<path>:<line>` a cell cites, for the workspace roots the table uses.
fn cited_file_lines(cell: &str) -> Vec<(String, usize)> {
    const ROOTS: [&str; 5] = ["crates/", "config/", "scripts/", "xtask/", "tests/"];
    let path_char = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '/' | '-');
    let mut out = Vec::new();
    for (at, _) in cell.char_indices() {
        let rest = &cell[at..];
        let starts_path = ROOTS.iter().any(|root| rest.starts_with(root));
        let after_boundary = cell[..at].chars().last().is_none_or(|c| !path_char(c));
        if !(starts_path && after_boundary) {
            continue;
        }
        let path: String = rest.chars().take_while(|c| path_char(*c)).collect();
        let digits: String = rest[path.len()..]
            .strip_prefix(':')
            .map(|tail| tail.chars().take_while(char::is_ascii_digit).collect())
            .unwrap_or_default();
        if let Ok(line) = digits.parse() {
            out.push((path, line));
        }
    }
    out
}

#[test]
fn cited_file_lines_reads_each_root_path_with_its_line() {
    assert_eq!(
        cited_file_lines(
            "`crates/a/b.rs:12`、`config.rs:3`、`scripts/schema.sql:16` 与 `x/crates/c.rs:9`"
        ),
        [
            ("crates/a/b.rs".to_owned(), 12),
            ("scripts/schema.sql".to_owned(), 16)
        ]
    );
}

#[test]
fn every_file_line_a_committed_row_cites_exists_in_the_workspace() {
    let root = workspace_root();
    let design = std::fs::read_to_string(root.join(DESIGN)).unwrap();
    let mut missing = Vec::new();
    for row in extract_rows(&design).unwrap() {
        for cell in [&row.home, &row.note, &row.status] {
            for (file, line) in cited_file_lines(cell) {
                let path = root.join(&file);
                let lines = std::fs::read_to_string(&path)
                    .map(|text| text.lines().count())
                    .unwrap_or(0);
                if line == 0 || line > lines {
                    missing.push(format!("{}: {file}:{line}", row.key));
                }
            }
        }
    }
    assert_eq!(missing, Vec::<String>::new());
}

#[test]
fn a_well_formed_table_for_every_listed_key_passes() {
    let findings = findings_for(&THREE_KEYS, &[SERVED, NOT_APPLICABLE, CODE_GAP]);
    assert_eq!(findings, Vec::<Finding>::new());
}

#[test]
fn a_listed_key_without_a_row_is_reported_missing() {
    let findings = findings_for(&THREE_KEYS, &[SERVED, NOT_APPLICABLE]);
    assert_eq!(rules(&findings), [ConfigKeyRule::MissingRow]);
    assert_eq!(findings[0].key, "litellm_settings.key_alias_pattern");
    assert_eq!(exit_code(&findings), 1);
}

#[test]
fn a_row_for_an_unlisted_key_is_reported_orphan() {
    let findings = findings_for(&["general_settings.master_key"], &[SERVED, NOT_APPLICABLE]);
    assert_eq!(rules(&findings), [ConfigKeyRule::OrphanRow]);
    assert_eq!(findings[0].key, "general_settings.allow_user_auth");
}

#[test]
fn two_rows_for_one_key_are_reported_duplicate() {
    let findings = findings_for(&["general_settings.master_key"], &[SERVED, SERVED]);
    assert_eq!(rules(&findings), [ConfigKeyRule::DuplicateRow]);
}

#[test]
fn an_unknown_disposition_is_refused() {
    let row = SERVED.replace("| 承接 |", "| 部分承接 |");
    let findings = findings_for(&["general_settings.master_key"], &[&row]);
    assert_eq!(rules(&findings), [ConfigKeyRule::InvalidDisposition]);
}

#[test]
fn a_served_row_without_a_file_line_is_refused() {
    let row = SERVED.replace("（`crates/server/src/config.rs:1533`）", "");
    let findings = findings_for(&["general_settings.master_key"], &[&row]);
    assert_eq!(rules(&findings), [ConfigKeyRule::ServedWithoutEvidence]);
}

#[test]
fn a_served_row_without_a_design_location_is_refused() {
    let row = SERVED.replace("；§8.1（design:1695）", "");
    let findings = findings_for(&["general_settings.master_key"], &[&row]);
    assert_eq!(rules(&findings), [ConfigKeyRule::ServedWithoutEvidence]);
}

#[test]
fn a_status_that_does_not_fit_the_disposition_is_refused() {
    let served_not_applicable = SERVED.replace("实现中（键级用例待绑定）", "不适用（x）");
    let not_applicable_without_reason =
        NOT_APPLICABLE.replace("不适用（失败开放开关；Rust 恒为关闭行为）", "不适用");
    let code_gap_in_progress = CODE_GAP.replace("未开始（CODE GAP）", "实现中");
    let unknown_status = SERVED.replace("实现中（键级用例待绑定）", "done");
    for (key, row) in [
        ("general_settings.master_key", served_not_applicable),
        (
            "general_settings.allow_user_auth",
            not_applicable_without_reason,
        ),
        ("litellm_settings.key_alias_pattern", code_gap_in_progress),
        ("general_settings.master_key", unknown_status),
    ] {
        let findings = findings_for(&[key], &[&row]);
        assert_eq!(rules(&findings), [ConfigKeyRule::StatusMismatch], "{row}");
    }
}

#[test]
fn a_code_gap_row_without_detail_is_refused() {
    let row = CODE_GAP.replace(
        "缺少 key 名称格式策略；代码范围 `crates/app/src/admin/keys.rs`",
        "—",
    );
    let findings = findings_for(&["litellm_settings.key_alias_pattern"], &[&row]);
    assert_eq!(rules(&findings), [ConfigKeyRule::CodeGapWithoutDetail]);
}

#[test]
fn a_malformed_or_repeated_key_list_line_is_an_error() {
    for text in [
        "general_settings.master_key\ngeneral_settings.master_key\n",
        "unknown_section.key\n",
        "general_settings.Master-Key\n",
        "general_settings\n",
        "# only a comment\n",
    ] {
        assert!(
            matches!(parse_key_list(text), Err(XtaskError::Parity(_))),
            "{text}"
        );
    }
    assert_eq!(
        parse_key_list("# c\n\ngeneral_settings.master_key\nconfig.enable_jwt_auth\n").unwrap(),
        keys(&["general_settings.master_key", "config.enable_jwt_auth"])
    );
}

#[test]
fn a_design_without_the_a_3_14_table_is_an_error() {
    assert!(matches!(
        extract_rows("### A.3 x\n\n#### A.3.13 y\n\n| k | 状态 |\n|---|---|\n"),
        Err(::xtask::XtaskError::Parity(_))
    ));
    assert!(matches!(
        extract_rows("#### A.3.14 旧配置键处置\n\n| k | 状态 |\n|---|---|\n| a | 未开始 |\n"),
        Err(::xtask::XtaskError::Parity(_))
    ));
}

#[test]
fn the_release_gate_runs_config_keys_in_its_static_stage() {
    assert!(
        XTASK_STATIC
            .iter()
            .any(|args| args == &["config-keys"].as_slice())
    );
}
