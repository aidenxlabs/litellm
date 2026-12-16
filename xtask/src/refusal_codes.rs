//! The refusal-code registry check (ruling 144, C10), run by `xtask strict-scan`.
//!
//! The registry (`REGISTRY_FILE`) holds one `pub const` per wire error code and refusal reason;
//! the price and bound reasons keep their one definition in `COST_BOUND_FILE`. The check fails on
//! a code that a `StatusCode` tuple, `RESERVED_CODES` or a `fn code() -> &'static str` names under
//! `crates` and the registry does not list (`fn code()` methods in `CODE_FN_NOT_WIRE` aside), on a
//! registered code that no file under `crates` produces any more, and on a registered code that no
//! test names (outside `UNTESTED_ALLOWLIST`). A test names a code when the code, or its registry
//! constant, is in a test function that asserts or in a function of the same file that the test
//! reaches through its calls (audit F1): a code only in support code, fixtures or an uncalled
//! helper is untested.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use crate::XtaskError;
use crate::strict_scan::{
    FnItem, ScanRule, Violation, functions, is_ident_byte, line_of, matching_close, relative,
    rust_files, skips_string_or_comment, string_literal,
};

pub const REGISTRY_FILE: &str = "crates/api-http/src/refusal_codes.rs";
/// The price and bound refusal reasons (ruling 71); the registry re-exports them.
pub const COST_BOUND_FILE: &str = "crates/domain/src/cost/bound.rs";
/// The file of `RESERVED_CODES`, every code the protocol error mapping returns (ruling 227).
pub const RESERVED_CODES_FILE: &str = "crates/domain/src/state/plugin.rs";
const RESERVED_CODES_START: &str = "pub const RESERVED_CODES: &[&str] = &[";
const RESERVED_CODES_END: &str = "];";
const STATUS_PREFIX: &str = "StatusCode::";
const CONST_PREFIX: &str = "pub const ";
const CONST_TYPE: &str = ": &str =";
const REGISTRY_PATH: &str = "refusal_codes::";
const CRATES_ROOT: &str = "crates";
const TESTS_ROOT: &str = "tests/test_suite";
const CODE_FN: &str = "fn code(";
const CODE_FN_RETURNS: &str = "-> &'static str";
const IMPL_PREFIX: &str = "impl ";
/// The calls that make a test function assert something.
const ASSERTIONS: [&str; 5] = [
    "assert!(",
    "assert_eq!(",
    "assert_ne!(",
    "assert_matches!(",
    "matches!(",
];

/// `fn code() -> &'static str` methods whose strings are not wire error codes or refusal reasons:
/// `(file, implementing type, reason)`.
pub const CODE_FN_NOT_WIRE: [(&str, &str, &str); 4] = [
    (
        "crates/app/src/alerting/admin.rs",
        "TestResult",
        "the outcome of a channel test (delivered or failed), answered on success, not a refusal",
    ),
    (
        "crates/app/src/router/provenance.rs",
        "Rejection",
        "a log label of a rejected provenance wrapper; the client never reads it",
    ),
    (
        "crates/app/src/prompts/sources.rs",
        "PromptSourceError",
        "the word a prompt sync status shows; the refusal a client reads is prompt_source_unavailable",
    ),
    (
        "crates/ports/src/billing_import.rs",
        "ImportConflict",
        "a row of the billing-import report written by the operator command, not a wire code",
    ),
];

/// Registered codes that no test names: `(code, reason)`. The reason says why no test can reach
/// the refusal.
pub const UNTESTED_ALLOWLIST: [(&str, &str); 0] = [];

/// One registered code: the file and line of its constant, the constant's name and the code.
struct Entry {
    path: PathBuf,
    line: usize,
    name: String,
    code: String,
}

/// Whether `text` is a snake-case code: a lower-case letter, then lower-case letters, digits
/// and underscores.
fn is_code(text: &str) -> bool {
    let mut bytes = text.bytes();
    bytes.next().is_some_and(|first| first.is_ascii_lowercase())
        && bytes.all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
}

/// The `pub const NAME: &str = "code";` constants of `text` (a constant may wrap its value onto
/// the next line).
fn constants(path: &Path, text: &str) -> Vec<Entry> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    for (at, _) in text.match_indices(CONST_PREFIX) {
        let start = at + CONST_PREFIX.len();
        let name_len = bytes.get(start..).map_or(0, |rest| {
            rest.iter().take_while(|b| is_ident_byte(**b)).count()
        });
        let Some(name) = text.get(start..start + name_len) else {
            continue;
        };
        if !text
            .get(start + name_len..)
            .is_some_and(|rest| rest.starts_with(CONST_TYPE))
        {
            continue;
        }
        let mut value_at = start + name_len + CONST_TYPE.len();
        while bytes.get(value_at).is_some_and(u8::is_ascii_whitespace) {
            value_at += 1;
        }
        if let Some((_, code)) = string_literal(text, value_at)
            && is_code(code)
        {
            out.push(Entry {
                path: path.to_path_buf(),
                line: line_of(text, at),
                name: name.to_owned(),
                code: code.to_owned(),
            });
        }
    }
    out
}

/// The snake-case string literals of `text`, comments skipped.
fn code_literals(text: &str, out: &mut BTreeSet<String>) {
    out.extend(
        literal_codes(text)
            .into_iter()
            .map(|(_, code)| code.to_owned()),
    );
}

/// The snake-case string literals of `text` with their offsets, comments skipped.
fn literal_codes(text: &str) -> Vec<(usize, &str)> {
    let mut out = Vec::new();
    let bytes = text.as_bytes();
    let mut index = 0usize;
    while let Some(&byte) = bytes.get(index) {
        let raw = byte == b'r'
            && (index == 0 || !bytes.get(index - 1).copied().is_some_and(is_ident_byte))
            && matches!(bytes.get(index + 1), Some(b'"' | b'#'));
        if byte == b'"' || raw {
            match string_literal(text, index) {
                Some((start, content)) => {
                    if is_code(content) {
                        out.push((start, content));
                    }
                    let hashes = start - index - 1 - usize::from(raw);
                    index = start + content.len() + 1 + hashes;
                }
                None => index += 1,
            }
        } else if byte == b'/' && bytes.get(index + 1) == Some(&b'*') {
            index = text
                .get(index..)
                .and_then(|rest| rest.find("*/"))
                .map_or(bytes.len(), |end| index + end + 2);
        } else if byte == b'/' || byte == b'\'' {
            index = skips_string_or_comment(bytes, index).unwrap_or(index + 1);
        } else {
            index += 1;
        }
    }
    out
}

/// The type of the `impl` block that holds the offset `at` of `text`.
fn impl_type(text: &str, at: usize) -> Option<&str> {
    let start = text.get(..at)?.rfind(IMPL_PREFIX)? + IMPL_PREFIX.len();
    let rest = text.get(start..)?;
    let rest = match rest.strip_prefix('<') {
        Some(generic) => generic.get(generic.find('>')? + 1..)?.trim_start(),
        None => rest,
    };
    let len = rest.bytes().take_while(|b| is_ident_byte(*b)).count();
    rest.get(..len).filter(|name| !name.is_empty())
}

/// The codes the `fn code() -> &'static str` methods of `text` return, with their offsets;
/// methods of `CODE_FN_NOT_WIRE` for `rel` are left out.
fn code_fn_codes<'a>(rel: &str, text: &'a str) -> Vec<(usize, &'a str)> {
    let mut out = Vec::new();
    for (at, _) in text.match_indices(CODE_FN) {
        let Some(open) = text
            .get(at..)
            .and_then(|rest| rest.find('{'))
            .map(|o| at + o)
        else {
            continue;
        };
        let returns_str = text
            .get(at..open)
            .is_some_and(|signature| signature.contains(CODE_FN_RETURNS));
        let exempt = impl_type(text, at).is_some_and(|ty| {
            CODE_FN_NOT_WIRE
                .iter()
                .any(|(file, name, _)| *file == rel && *name == ty)
        });
        if !returns_str || exempt {
            continue;
        }
        if let Some(close) = matching_close(text, open)
            && let Some(body) = text.get(open..=close)
        {
            out.extend(
                literal_codes(body)
                    .into_iter()
                    .map(|(offset, code)| (open + offset, code)),
            );
        }
    }
    out
}

/// Whether `body` calls an assertion.
fn asserts(body: &str) -> bool {
    ASSERTIONS.iter().any(|needle| body.contains(needle))
}

/// The bodies of the functions of `text` a test reaches: every test function, and every function
/// of the file it calls, directly or through other functions of the file, when one of them
/// asserts.
fn asserted_test_bodies(text: &str) -> Vec<&str> {
    let items = functions(text);
    let calls = |item: &FnItem<'_>| -> Vec<usize> {
        items
            .iter()
            .enumerate()
            .filter(|(_, other)| {
                item.body
                    .match_indices(&format!("{}(", other.name))
                    .any(|(at, _)| {
                        at == 0
                            || !item
                                .body
                                .as_bytes()
                                .get(at - 1)
                                .copied()
                                .is_some_and(is_ident_byte)
                    })
            })
            .map(|(index, _)| index)
            .collect()
    };
    let mut reached = BTreeSet::new();
    for (index, test) in items.iter().enumerate().filter(|(_, item)| item.test) {
        let mut closure = BTreeSet::from([index]);
        let mut frontier = vec![index];
        while let Some(next) = frontier.pop() {
            if let Some(item) = items.get(next) {
                for called in calls(item) {
                    if closure.insert(called) {
                        frontier.push(called);
                    }
                }
            }
        }
        let asserting = asserts(test.body)
            || closure
                .iter()
                .any(|at| items.get(*at).is_some_and(|item| asserts(item.body)));
        if asserting {
            reached.extend(closure);
        }
    }
    reached
        .into_iter()
        .filter_map(|index| items.get(index).map(|item| item.body))
        .collect()
}

/// The names that follow `refusal_codes::` in `text`.
fn registry_names(text: &str, out: &mut BTreeSet<String>) {
    let bytes = text.as_bytes();
    for (at, _) in text.match_indices(REGISTRY_PATH) {
        let start = at + REGISTRY_PATH.len();
        let len = bytes.get(start..).map_or(0, |rest| {
            rest.iter().take_while(|b| is_ident_byte(**b)).count()
        });
        if let Some(name) = text.get(start..start + len)
            && !name.is_empty()
        {
            out.insert(name.to_owned());
        }
    }
}

/// The codes of `StatusCode::X, "code"` tuples in `text`, with their offsets.
fn status_codes(text: &str) -> Vec<(usize, &str)> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    for (at, _) in text.match_indices(STATUS_PREFIX) {
        let mut index = at + STATUS_PREFIX.len();
        let upper = bytes.get(index..).map_or(0, |rest| {
            rest.iter()
                .take_while(|b| b.is_ascii_uppercase() || **b == b'_')
                .count()
        });
        index += upper;
        if upper == 0 || bytes.get(index) != Some(&b',') {
            continue;
        }
        index += 1;
        while bytes.get(index).is_some_and(u8::is_ascii_whitespace) {
            index += 1;
        }
        if bytes.get(index) == Some(&b'"')
            && let Some((start, code)) = string_literal(text, index)
            && is_code(code)
        {
            out.push((start, code));
        }
    }
    out
}

/// The codes `RESERVED_CODES` lists, with their offsets.
fn reserved_codes(text: &str) -> Vec<(usize, &str)> {
    let Some(start) = text.find(RESERVED_CODES_START) else {
        return Vec::new();
    };
    let body_start = start + RESERVED_CODES_START.len();
    let Some(end) = text
        .get(body_start..)
        .and_then(|rest| rest.find(RESERVED_CODES_END))
    else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut index = body_start;
    while index < body_start + end {
        match text
            .get(index..body_start + end)
            .and_then(|rest| rest.find('"'))
        {
            Some(quote) => match string_literal(text, index + quote) {
                Some((start, code)) => {
                    if is_code(code) {
                        out.push((start, code));
                    }
                    index = start + code.len() + 1;
                }
                None => break,
            },
            None => break,
        }
    }
    out
}

fn files_under(root: &Path, dir: &str) -> Result<Vec<PathBuf>, XtaskError> {
    let mut files = Vec::new();
    let dir = root.join(dir);
    if dir.is_dir() {
        rust_files(&dir, &mut files)?;
    }
    Ok(files)
}

/// The registry violations under `root`; none when the registry file is absent.
pub(crate) fn violations(root: &Path) -> Result<Vec<Violation>, XtaskError> {
    let registry_path = root.join(REGISTRY_FILE);
    if !registry_path.is_file() {
        return Ok(Vec::new());
    }
    let mut entries = constants(&registry_path, &std::fs::read_to_string(&registry_path)?);
    let bound_path = root.join(COST_BOUND_FILE);
    if bound_path.is_file() {
        entries.extend(constants(
            &bound_path,
            &std::fs::read_to_string(&bound_path)?,
        ));
    }
    let registered: BTreeSet<&str> = entries.iter().map(|entry| entry.code.as_str()).collect();

    let mut violations = Vec::new();
    let mut produced = BTreeSet::new();
    for file in files_under(root, CRATES_ROOT)? {
        let rel = relative(root, &file);
        if rel == REGISTRY_FILE {
            continue;
        }
        let text = std::fs::read_to_string(&file)?;
        code_literals(&text, &mut produced);
        let mut named = status_codes(&text);
        named.extend(code_fn_codes(&rel, &text));
        if rel == RESERVED_CODES_FILE {
            named.extend(reserved_codes(&text));
        }
        let mut unregistered: Vec<usize> = named
            .into_iter()
            .filter(|(_, code)| !registered.contains(code))
            .map(|(offset, _)| line_of(&text, offset))
            .collect();
        unregistered.sort_unstable();
        unregistered.dedup();
        violations.extend(unregistered.into_iter().map(|line| Violation {
            path: file.clone(),
            line,
            rule: ScanRule::UnregisteredRefusalCode,
        }));
    }

    let mut tested = BTreeSet::new();
    let mut tested_names = BTreeSet::new();
    for file in files_under(root, TESTS_ROOT)? {
        let text = std::fs::read_to_string(&file)?;
        for body in asserted_test_bodies(&text) {
            code_literals(body, &mut tested);
            registry_names(body, &mut tested_names);
        }
    }

    for entry in &entries {
        let rule = if !produced.contains(&entry.code) {
            ScanRule::StaleRefusalCode
        } else if !tested.contains(&entry.code)
            && !tested_names.contains(&entry.name)
            && !UNTESTED_ALLOWLIST
                .iter()
                .any(|(code, _)| *code == entry.code)
        {
            ScanRule::UntestedRefusalCode
        } else {
            continue;
        };
        violations.push(Violation {
            path: entry.path.clone(),
            line: entry.line,
            rule,
        });
    }
    Ok(violations)
}
