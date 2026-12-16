use std::collections::{BTreeMap, BTreeSet};

use serde::Deserialize;

use crate::XtaskError;
use crate::parity::gate::{ParityFinding, ParityRule};

#[derive(Debug, Clone, PartialEq)]
pub struct Threshold {
    pub prefix: &'static str,
    pub min_percent: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Thresholds(pub Vec<Threshold>);

/// The line coverage floor over every file under `crates/` (user rule: overall at least 85%).
pub const OVERALL_MIN_PERCENT: f64 = 85.0;
/// The business tier ([用户裁定 265]): the line coverage floor of each crate's total, for every
/// crate under `crates/` whose `src/` is not wholly under a per-file threshold.
pub const BUSINESS_CRATE_MIN_PERCENT: f64 = 85.0;
const CRATES_PREFIX: &str = "crates/";

impl Thresholds {
    pub fn design_section_11() -> Thresholds {
        Thresholds(vec![
            Threshold {
                prefix: "crates/domain/src/",
                min_percent: 100.0,
            },
            Threshold {
                prefix: "crates/app/src/admission/",
                min_percent: 100.0,
            },
            Threshold {
                prefix: "crates/app/src/billing/",
                min_percent: 100.0,
            },
            Threshold {
                prefix: "crates/app/src/router/",
                min_percent: 100.0,
            },
            Threshold {
                prefix: "crates/app/src/",
                min_percent: 90.0,
            },
            // The billing data access layer: user rule "data access layer at least 90%".
            Threshold {
                prefix: "crates/infra-postgres/src/billing/",
                min_percent: 90.0,
            },
            // The utils tier ([用户裁定 265]): every file of the util crate at least 80%.
            Threshold {
                prefix: "crates/util/src/",
                min_percent: 80.0,
            },
        ])
    }

    /// The crate directory (`crates/<name>`) of a business-tier file: a file under `crates/`
    /// whose crate has no per-file threshold over its whole `src/` (the critical, core and
    /// utils tiers). A crate with a threshold on part of its `src/` only is a business crate.
    fn business_crate<'a>(&self, path: &'a str) -> Option<&'a str> {
        let name = path.strip_prefix(CRATES_PREFIX)?.split('/').next()?;
        let crate_dir = path.get(..CRATES_PREFIX.len() + name.len())?;
        let whole_src = format!("{crate_dir}/src/");
        (!self.0.iter().any(|threshold| threshold.prefix == whole_src)).then_some(crate_dir)
    }

    fn for_path(&self, path: &str) -> Option<&Threshold> {
        self.0
            .iter()
            .filter(|threshold| path.starts_with(threshold.prefix))
            .max_by_key(|threshold| threshold.prefix.len())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Exception {
    pub path: String,
    pub lines: Vec<u32>,
    pub reason: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawExceptions {
    #[serde(default)]
    exception: Vec<Exception>,
}

pub fn parse_exceptions(text: &str) -> Result<Vec<Exception>, XtaskError> {
    let raw: RawExceptions = toml::from_str(text)
        .map_err(|err| XtaskError::Parity(format!("coverage exceptions: {err}")))?;
    for exception in &raw.exception {
        if exception.reason.trim().is_empty()
            || exception.path.trim().is_empty()
            || exception.lines.is_empty()
        {
            return Err(XtaskError::Parity(format!(
                "coverage exception for `{}` needs a path, lines and a reason",
                exception.path
            )));
        }
    }
    Ok(raw.exception)
}

/// One file of the export: its instrumented lines with their execution counts, computed from the
/// file's `segments` (the full export). The gate's percentages and its exception check both read
/// these lines; `summary.lines` is not read, because llvm-cov aggregates it per function
/// (instantiation groups) and it can count lines missed that the merged segments show covered.
struct FileLines {
    path: String,
    lines: BTreeMap<u32, u64>,
}

impl FileLines {
    fn count(&self) -> u64 {
        self.lines.len() as u64
    }

    fn covered(&self) -> u64 {
        self.lines.values().filter(|count| **count > 0).count() as u64
    }
}

/// One entry of a file's `segments`: `[line, column, count, has_count, is_region_entry,
/// is_gap_region]`.
struct Segment {
    line: u32,
    count: u64,
    has_count: bool,
    region_entry: bool,
    gap: bool,
}

fn segment(filename: &str, value: &serde_json::Value) -> Result<Segment, XtaskError> {
    let bad = || XtaskError::Parity(format!("`{filename}` has a malformed segment {value}"));
    let field = |index: usize| value.get(index).ok_or_else(bad);
    let flag = |index: usize| field(index)?.as_bool().ok_or_else(bad);
    let line = field(0)?.as_u64().ok_or_else(bad)?;
    Ok(Segment {
        line: u32::try_from(line).map_err(|_| bad())?,
        count: field(2)?.as_u64().ok_or_else(bad)?,
        has_count: flag(3)?,
        region_entry: flag(4)?,
        gap: match value.get(5) {
            Some(gap) => gap.as_bool().ok_or_else(bad)?,
            None => false,
        },
    })
}

/// The execution count of every instrumented line, computed from the segments as llvm-cov's
/// `LineCoverageStats` does: a line is instrumented when it is not the start of a skipped region
/// and a counted region starts on it or the segment carried over from the lines above has a count;
/// its count is the largest of the carried-over count and the counts of the regions starting on it.
fn line_counts(segments: &[Segment]) -> BTreeMap<u32, u64> {
    let mut out = BTreeMap::new();
    let (Some(first), Some(last)) = (segments.first(), segments.last()) else {
        return out;
    };
    let starts_region = |s: &&Segment| !s.gap && s.has_count && s.region_entry;
    let mut wrapped: Option<&Segment> = None;
    let mut next = 0;
    for line in first.line..=last.line {
        let start = next;
        while segments.get(next).is_some_and(|s| s.line == line) {
            next += 1;
        }
        let on_line = segments.get(start..next).unwrap_or_default();
        let skipped = on_line
            .first()
            .is_some_and(|s| !s.has_count && s.region_entry);
        let region_starts = on_line.iter().filter(starts_region).count();
        if !skipped && (wrapped.is_some_and(|w| w.has_count) || region_starts > 0) {
            let carried = wrapped.map_or(0, |w| w.count);
            let count = on_line
                .iter()
                .filter(starts_region)
                .map(|s| s.count)
                .fold(carried, u64::max);
            out.insert(line, count);
        }
        if let Some(last_on_line) = on_line.last() {
            wrapped = Some(last_on_line);
        }
    }
    out
}

fn relative(filename: &str) -> &str {
    filename
        .find("/crates/")
        .and_then(|at| filename.get(at + 1..))
        .unwrap_or(filename)
}

fn file_lines(summary: &serde_json::Value) -> Result<Vec<FileLines>, XtaskError> {
    let files = summary
        .pointer("/data/0/files")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| XtaskError::Parity("llvm-cov summary has no data[0].files".to_owned()))?;
    files
        .iter()
        .map(|file| {
            let filename = file
                .get("filename")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| {
                    XtaskError::Parity("llvm-cov file entry has no filename".to_owned())
                })?;
            let segments = file
                .get("segments")
                .and_then(serde_json::Value::as_array)
                .ok_or_else(|| {
                    XtaskError::Parity(format!(
                        "`{filename}` has no per-line data (segments): its coverage cannot be computed"
                    ))
                })?;
            let segments = segments
                .iter()
                .map(|value| segment(filename, value))
                .collect::<Result<Vec<_>, _>>()?;
            Ok(FileLines {
                path: relative(filename).to_owned(),
                lines: line_counts(&segments),
            })
        })
        .collect()
}

fn percent(count: u64, covered: u64) -> f64 {
    if count == 0 {
        return 100.0;
    }
    covered as f64 * 100.0 / count as f64
}

fn blocking(detail: String) -> ParityFinding {
    ParityFinding {
        rule: ParityRule::R3TestNotPassed,
        row: None,
        detail,
        blocking: true,
    }
}

/// Checks every exception line by line against the per-line data of its file (exact relative
/// path): a line that is not instrumented or is covered is a finding, and so is an exception whose
/// file the report does not have (ruling 218). Returns the verified `(path, line)` pairs.
fn verified_exceptions(
    files: &[FileLines],
    exceptions: &[Exception],
    findings: &mut Vec<ParityFinding>,
) -> BTreeSet<(String, u32)> {
    let mut verified = BTreeSet::new();
    for exception in exceptions {
        let Some(file) = files.iter().find(|file| file.path == exception.path) else {
            findings.push(blocking(format!(
                "coverage exception for `{}` names a file the coverage report does not have",
                exception.path
            )));
            continue;
        };
        for line in &exception.lines {
            match file.lines.get(line) {
                None => findings.push(blocking(format!(
                    "excepted line {line} of `{}` is not an instrumented line",
                    exception.path
                ))),
                Some(0) => {
                    verified.insert((exception.path.clone(), *line));
                }
                Some(_) => findings.push(blocking(format!(
                    "excepted line {line} of `{}` is covered; remove it from the exceptions",
                    exception.path
                ))),
            }
        }
    }
    verified
}

/// Judges a coverage export: verified exceptions, one file at least under every threshold prefix
/// (a gated crate missing from the report fails, ruling 218), each gated file against its
/// threshold, each business-tier crate's total against [`BUSINESS_CRATE_MIN_PERCENT`] (ruling
/// 265), and every file under `crates/` together against [`OVERALL_MIN_PERCENT`]. Line
/// coverage is counted from each file's merged segments (ruling 238), the same per-line data the
/// exceptions are checked against; a file without segments is an error.
pub fn check(
    report: &serde_json::Value,
    thresholds: &Thresholds,
    exceptions: &[Exception],
) -> Result<Vec<ParityFinding>, XtaskError> {
    let files = file_lines(report)?;
    let mut findings = Vec::new();
    let verified = verified_exceptions(&files, exceptions, &mut findings);
    for threshold in &thresholds.0 {
        if !files
            .iter()
            .any(|file| file.path.starts_with(threshold.prefix))
        {
            findings.push(blocking(format!(
                "no file of the coverage report is under `{}`",
                threshold.prefix
            )));
        }
    }
    let mut total = (0_u64, 0_u64);
    let mut business: BTreeMap<&str, (u64, u64, u64, u64)> = BTreeMap::new();
    for file in &files {
        let excepted = verified
            .iter()
            .filter(|(path, _)| *path == file.path)
            .count() as u64;
        let (count, covered_lines) = (file.count(), file.covered());
        let covered = (covered_lines + excepted).min(count);
        if file.path.starts_with(CRATES_PREFIX) {
            total = (total.0 + count, total.1 + covered);
        }
        if let Some(crate_dir) = thresholds.business_crate(&file.path) {
            let sums = business.entry(crate_dir).or_default();
            *sums = (
                sums.0 + count,
                sums.1 + covered,
                sums.2 + covered_lines,
                sums.3 + excepted,
            );
        }
        let Some(threshold) = thresholds.for_path(&file.path) else {
            continue;
        };
        let actual = percent(count, covered);
        if actual + f64::EPSILON < threshold.min_percent {
            findings.push(blocking(format!(
                "{} line coverage {actual:.2}% is below {:.0}% ({} of {} lines, {excepted} excepted)",
                file.path, threshold.min_percent, covered_lines, count
            )));
        }
    }
    for (crate_dir, (count, covered, covered_lines, excepted)) in business {
        let actual = percent(count, covered);
        if actual + f64::EPSILON < BUSINESS_CRATE_MIN_PERCENT {
            findings.push(blocking(format!(
                "{crate_dir} line coverage {actual:.2}% is below {BUSINESS_CRATE_MIN_PERCENT:.0}% ({covered_lines} of {count} lines, {excepted} excepted)"
            )));
        }
    }
    let overall = percent(total.0, total.1);
    if overall + f64::EPSILON < OVERALL_MIN_PERCENT {
        findings.push(blocking(format!(
            "overall line coverage of {CRATES_PREFIX} {overall:.2}% is below {OVERALL_MIN_PERCENT:.0}% ({} of {} lines)",
            total.1, total.0
        )));
    }
    Ok(findings)
}
