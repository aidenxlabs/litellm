//! `xtask config-keys`: every legacy config key the Python proxy reads has exactly one disposition
//! row in design appendix A.3.14, and every row's disposition is well formed (ruling 143).
//!
//! The key list is the committed fixture `tests/test_suite/fixtures/legacy_config_keys.txt`; the
//! gate never reads the Python reference or runs Python. It fails when a listed key has no row, a
//! row names a key the list does not hold, a key has two rows, or a row's disposition is not one
//! of `承接`, `不适用`, `CODE GAP` with the evidence and status that disposition requires.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;

use crate::XtaskError;
use crate::parity::rows::{RowStatus, tables};

/// The committed key list, relative to the workspace root.
pub const KEY_LIST: &str = "tests/test_suite/fixtures/legacy_config_keys.txt";
/// The design document, relative to the workspace root.
pub const DESIGN: &str = "docs/superpowers/specs/2026-10-31-rust-rewrite-design.md";

const SECTION_HEADING: &str = "#### A.3.14 ";
const KEY_SECTIONS: [&str; 4] = [
    "config",
    "general_settings",
    "litellm_settings",
    "router_settings",
];
const COLUMN_KEY: &str = "旧键";
const COLUMN_DISPOSITION: &str = "处置";
const COLUMN_HOME: &str = "Rust 归属与证据";
const COLUMN_NOTE: &str = "说明";
const COLUMN_STATUS: &str = "状态";
const EMPTY_NOTE: &str = "—";

static FILE_LINE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"(crates|config|scripts|xtask|tests)/[A-Za-z0-9_./-]+:[0-9]+").ok()
});
static DESIGN_REF: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"§[0-9]|design:[0-9]+|A\.[0-9]").ok());

/// The one disposition a legacy key carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Disposition {
    /// `承接`: Rust serves the capability; the row cites `file:line` and a design location.
    Served,
    /// `不适用`: the key has no object in the new architecture; the status cell gives the reason.
    NotApplicable,
    /// `CODE GAP`: the capability is missing; the note says what and where.
    CodeGap,
}

impl Disposition {
    pub fn parse(cell: &str) -> Option<Disposition> {
        match cell.trim() {
            "承接" => Some(Disposition::Served),
            "不适用" => Some(Disposition::NotApplicable),
            "CODE GAP" => Some(Disposition::CodeGap),
            _ => None,
        }
    }
}

/// One row of the A.3.14 table, cells as written (backticks removed from the key).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyRow {
    pub key: String,
    pub disposition: String,
    pub home: String,
    pub note: String,
    pub status: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigKeyRule {
    /// A key of the list has no A.3.14 row.
    MissingRow,
    /// An A.3.14 row names a key the list does not hold.
    OrphanRow,
    /// Two A.3.14 rows name the same key.
    DuplicateRow,
    /// The disposition cell is not one of the three dispositions.
    InvalidDisposition,
    /// A `承接` row cites no `file:line` or no design location.
    ServedWithoutEvidence,
    /// The status cell does not fit the disposition (or is not a status at all).
    StatusMismatch,
    /// A `CODE GAP` row does not say what is missing.
    CodeGapWithoutDetail,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub rule: ConfigKeyRule,
    pub key: String,
    pub detail: String,
}

fn finding(rule: ConfigKeyRule, key: &str, detail: impl Into<String>) -> Finding {
    Finding {
        rule,
        key: key.to_owned(),
        detail: detail.into(),
    }
}

/// The keys of the committed list: one `section.key` per line, `#` comments and blank lines
/// skipped. A malformed line, an unknown section or a repeated key is an error.
pub fn parse_key_list(text: &str) -> Result<Vec<String>, XtaskError> {
    let mut seen = BTreeSet::new();
    let mut keys = Vec::new();
    for (index, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let well_formed = line.split_once('.').is_some_and(|(section, key)| {
            KEY_SECTIONS.contains(&section)
                && !key.is_empty()
                && key
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
        });
        if !well_formed {
            return Err(XtaskError::Parity(format!(
                "{KEY_LIST} line {}: `{line}` is not `<section>.<key>` with a known section",
                index + 1
            )));
        }
        if !seen.insert(line.to_owned()) {
            return Err(XtaskError::Parity(format!(
                "{KEY_LIST} line {}: `{line}` is listed twice",
                index + 1
            )));
        }
        keys.push(line.to_owned());
    }
    if keys.is_empty() {
        return Err(XtaskError::Parity(format!("{KEY_LIST} lists no key")));
    }
    Ok(keys)
}

fn column(header: &[&str], name: &str) -> Result<usize, XtaskError> {
    header
        .iter()
        .position(|cell| *cell == name)
        .ok_or_else(|| XtaskError::Parity(format!("A.3.14 table has no `{name}` column")))
}

/// The rows of the A.3.14 table: the table whose first header cell is `旧键`, between the
/// `#### A.3.14 ` heading and the next heading. A missing section, table or column is an error.
pub fn extract_rows(design: &str) -> Result<Vec<KeyRow>, XtaskError> {
    let body: Vec<&str> = design
        .lines()
        .skip_while(|line| !line.starts_with(SECTION_HEADING))
        .skip(1)
        .take_while(|line| !line.starts_with('#'))
        .collect();
    if body.is_empty() {
        return Err(XtaskError::Parity(
            "design appendix A.3.14 is missing or empty".to_owned(),
        ));
    }
    let table = tables(&body)?
        .into_iter()
        .find(|table| table.header.first() == Some(&COLUMN_KEY))
        .ok_or_else(|| XtaskError::Parity("A.3.14 has no `旧键` table".to_owned()))?;
    let at = |name| column(&table.header, name);
    let (key, disposition, home, note, status) = (
        at(COLUMN_KEY)?,
        at(COLUMN_DISPOSITION)?,
        at(COLUMN_HOME)?,
        at(COLUMN_NOTE)?,
        at(COLUMN_STATUS)?,
    );
    let cell = |cells: &[&str], index: usize| -> String {
        cells.get(index).copied().unwrap_or_default().to_owned()
    };
    Ok(table
        .rows
        .iter()
        .map(|cells| KeyRow {
            key: cell(cells.as_slice(), key)
                .replace('`', "")
                .trim()
                .to_owned(),
            disposition: cell(cells.as_slice(), disposition),
            home: cell(cells.as_slice(), home),
            note: cell(cells.as_slice(), note),
            status: cell(cells.as_slice(), status),
        })
        .collect())
}

fn matches(pattern: &LazyLock<Option<Regex>>, text: &str) -> bool {
    pattern.as_ref().is_some_and(|regex| regex.is_match(text))
}

fn row_findings(row: &KeyRow) -> Vec<Finding> {
    let key = row.key.as_str();
    let Some(disposition) = Disposition::parse(&row.disposition) else {
        return vec![finding(
            ConfigKeyRule::InvalidDisposition,
            key,
            format!(
                "disposition `{}` is not 承接, 不适用 or CODE GAP",
                row.disposition
            ),
        )];
    };
    let mut out = Vec::new();
    let status = RowStatus::parse(&row.status).ok();
    let status_fits = match (disposition, &status) {
        (Disposition::Served, Some((RowStatus::Accepted | RowStatus::InProgress, _))) => true,
        (Disposition::NotApplicable, Some((RowStatus::NotApplicable, Some(reason)))) => {
            !reason.trim().is_empty()
        }
        (Disposition::CodeGap, Some((RowStatus::NotStarted, _))) => true,
        _ => false,
    };
    if !status_fits {
        out.push(finding(
            ConfigKeyRule::StatusMismatch,
            key,
            format!(
                "status `{}` does not fit disposition `{}` (承接: 已验收 or 实现中; 不适用: 不适用（理由）; CODE GAP: 未开始)",
                row.status, row.disposition
            ),
        ));
    }
    match disposition {
        Disposition::Served
            if !(matches(&FILE_LINE, &row.home) && matches(&DESIGN_REF, &row.home)) =>
        {
            out.push(finding(
                ConfigKeyRule::ServedWithoutEvidence,
                key,
                "a 承接 row cites a Rust file:line and a design location (§, design:N or A.x)",
            ));
        }
        Disposition::CodeGap if matches!(row.note.trim(), "" | EMPTY_NOTE) => {
            out.push(finding(
                ConfigKeyRule::CodeGapWithoutDetail,
                key,
                "a CODE GAP row says what is missing and the code scope in its note",
            ));
        }
        Disposition::Served | Disposition::NotApplicable | Disposition::CodeGap => {}
    }
    out
}

/// Every finding of the gate: the key list and the table must hold the same keys, each once, and
/// each row's disposition must be well formed.
pub fn check(keys: &[String], rows: &[KeyRow]) -> Vec<Finding> {
    let mut by_key: BTreeMap<&str, usize> = BTreeMap::new();
    for row in rows {
        *by_key.entry(row.key.as_str()).or_default() += 1;
    }
    let listed: BTreeSet<&str> = keys.iter().map(String::as_str).collect();
    let mut out: Vec<Finding> = keys
        .iter()
        .filter(|key| !by_key.contains_key(key.as_str()))
        .map(|key| {
            finding(
                ConfigKeyRule::MissingRow,
                key,
                "listed key has no A.3.14 row",
            )
        })
        .collect();
    out.extend(
        by_key
            .iter()
            .filter(|(key, count)| **count > 1 && listed.contains(*key))
            .map(|(key, count)| {
                finding(
                    ConfigKeyRule::DuplicateRow,
                    key,
                    format!("A.3.14 has {count} rows for this key"),
                )
            }),
    );
    out.extend(
        by_key
            .keys()
            .filter(|key| !listed.contains(*key))
            .map(|key| {
                finding(
                    ConfigKeyRule::OrphanRow,
                    key,
                    format!("A.3.14 row names a key {KEY_LIST} does not list"),
                )
            }),
    );
    out.extend(rows.iter().flat_map(row_findings));
    out
}

/// Reads the committed key list and the design under `root` and checks them.
pub fn run(root: &Path) -> Result<Vec<Finding>, XtaskError> {
    let keys = parse_key_list(&std::fs::read_to_string(root.join(KEY_LIST))?)?;
    let rows = extract_rows(&std::fs::read_to_string(root.join(DESIGN))?)?;
    Ok(check(&keys, &rows))
}

/// 0 when there is no finding, 1 otherwise.
pub fn exit_code(findings: &[Finding]) -> u8 {
    u8::from(!findings.is_empty())
}
