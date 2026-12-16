//! `xtask cause-scan` (ruling 146 C1): an awaited call under `crates/` whose error is mapped
//! with a cause-dropping `map_err` is refused unless it is a timer, logs at the site or is
//! allowlisted with a reason.

use ::xtask::cause_scan::{CAUSE_ALLOWLIST, Violation, check, run};
use ::xtask::p8_guards::SourceFile;
use litellm_test_suite::workspace_root;

/// The cause-dropping mapping, spelled in two halves so this file does not hold it whole.
const DROP: &str = concat!(".map_err(", "|_|");
/// A discarded error and a catch-all error arm, spelled in two halves like [`DROP`].
const DISCARD: &str = concat!(".ok", "()");
const ERR_ARM: &str = concat!("Err(", "_) =>");
const NONE: [(String, usize); 0] = [];

fn file(path: &str, content: String) -> SourceFile {
    SourceFile {
        path: path.to_owned(),
        content,
    }
}

fn lines_of(files: &[SourceFile]) -> Vec<(String, usize)> {
    check(files)
        .into_iter()
        .map(|Violation { path, line }| (path, line))
        .collect()
}

#[test]
fn a_cause_dropping_map_err_on_the_line_after_an_await_is_refused() {
    let source = format!(
        "async fn f() {{\n    let x = store\n        .get(id)\n        .await\n        {DROP} X::Unavailable)?;\n}}\n"
    );
    assert_eq!(
        lines_of(&[file("crates/app/src/a.rs", source)]),
        [("crates/app/src/a.rs".to_owned(), 5)]
    );
}

#[test]
fn a_cause_dropping_map_err_on_the_awaited_line_is_refused() {
    let source = format!("async fn f() {{\n    store.get(id).await{DROP} X::Unavailable)\n}}\n");
    assert_eq!(
        lines_of(&[file("crates/infra-redis/src/a.rs", source)]),
        [("crates/infra-redis/src/a.rs".to_owned(), 2)]
    );
}

#[test]
fn a_discarded_error_of_an_awaited_call_is_refused_with_or_without_a_question_mark() {
    let same_line = format!("async fn f() {{\n    let x = store.get(id).await{DISCARD}?;\n}}\n");
    let next_line = format!(
        "async fn f() {{\n    let x = store\n        .get(id)\n        .await\n        {DISCARD};\n}}\n"
    );
    assert_eq!(
        lines_of(&[
            file("crates/app/src/a.rs", same_line),
            file("crates/app/src/b.rs", next_line),
        ]),
        [
            ("crates/app/src/a.rs".to_owned(), 2),
            ("crates/app/src/b.rs".to_owned(), 5),
        ]
    );
}

#[test]
fn a_discarded_error_of_a_conversion_that_is_not_awaited_is_accepted() {
    let source = format!("fn f() {{\n    let v = s.parse::<u32>(){DISCARD};\n}}\n");
    assert_eq!(lines_of(&[file("crates/app/src/a.rs", source)]), NONE);
}

#[test]
fn a_catch_all_err_arm_of_a_match_on_an_awaited_call_is_refused() {
    let source = format!(
        "async fn f() {{\n    match store.get(id).await {{\n        Ok(v) => v,\n        {ERR_ARM} return X::Unavailable,\n    }}\n}}\n"
    );
    assert_eq!(
        lines_of(&[file("crates/app/src/a.rs", source)]),
        [("crates/app/src/a.rs".to_owned(), 4)]
    );
}

#[test]
fn a_catch_all_err_arm_that_logs_or_matches_a_value_that_is_not_awaited_is_accepted() {
    let logs = format!(
        "async fn f() {{\n    match store.get(id).await {{\n        Ok(v) => v,\n        {ERR_ARM} {{\n            tracing::warn!(\"lost\");\n            return X::Unavailable;\n        }}\n    }}\n}}\n"
    );
    let not_awaited = format!(
        "fn f() {{\n    match s.parse::<u32>() {{\n        Ok(v) => v,\n        {ERR_ARM} 0,\n    }}\n}}\n"
    );
    assert_eq!(
        lines_of(&[
            file("crates/app/src/a.rs", logs),
            file("crates/app/src/b.rs", not_awaited),
        ]),
        NONE
    );
}

#[test]
fn a_cause_carrying_constructor_after_an_await_is_accepted() {
    let source = "async fn f() {\n    store\n        .get(id)\n        .await\n        .map_err(|e| X::from_cause(&e))?;\n}\n".to_owned();
    assert_eq!(lines_of(&[file("crates/app/src/a.rs", source)]), NONE);
}

#[test]
fn a_cause_dropping_map_err_of_a_conversion_that_is_not_awaited_is_accepted() {
    let source = format!(
        "fn f() {{\n    let v: T = serde_json::from_slice(&b)\n        {DROP} invalid())?;\n}}\n"
    );
    assert_eq!(lines_of(&[file("crates/app/src/a.rs", source)]), NONE);
}

#[test]
fn an_elapsed_timer_is_accepted_by_its_call_or_its_timeout_variant() {
    let by_call = format!(
        "async fn f() {{\n    tokio::time::timeout(d, work)\n        .await\n        {DROP} E::Busy)?;\n}}\n"
    );
    let by_variant = format!(
        "async fn f() {{\n    let x = run\n        .await\n        {DROP} E::Timeout)?;\n}}\n"
    );
    assert_eq!(
        lines_of(&[
            file("crates/app/src/a.rs", by_call),
            file("crates/app/src/b.rs", by_variant),
        ]),
        NONE
    );
}

#[test]
fn a_closure_that_logs_at_the_site_is_accepted() {
    let source = format!(
        "async fn f() {{\n    work\n        .await\n        {DROP} {{\n            tracing::warn!(\"lost\");\n            E::Gone\n        }})?;\n}}\n"
    );
    assert_eq!(lines_of(&[file("crates/app/src/a.rs", source)]), NONE);
}

#[test]
fn an_allowlisted_site_is_accepted_and_the_same_text_elsewhere_is_refused() {
    let (path, text, _) = CAUSE_ALLOWLIST[0];
    let source = format!(
        "async fn f() {{\n    let b = {text}body, 1)\n        .await\n        {DROP} E::TooLarge)?;\n}}\n"
    );
    assert_eq!(lines_of(&[file(path, source.clone())]), NONE);
    assert_eq!(
        lines_of(&[file("crates/app/src/other.rs", source)]),
        [("crates/app/src/other.rs".to_owned(), 4)]
    );
}

#[test]
fn files_outside_crates_are_not_scanned() {
    let source = format!("async fn f() {{\n    store.get(id).await{DROP} X::Unavailable)\n}}\n");
    assert_eq!(
        lines_of(&[
            file("xtask/src/a.rs", source.clone()),
            file("tests/test_suite/suite/a.rs", source),
        ]),
        NONE
    );
}

#[test]
fn every_allowlist_entry_names_a_crate_file_a_site_text_and_a_reason() {
    for (path, text, reason) in CAUSE_ALLOWLIST {
        assert!(
            path.starts_with("crates/") && path.ends_with(".rs"),
            "{path}"
        );
        assert!(!text.is_empty(), "{path}");
        assert!(reason.len() > 20, "{path}: the reason says why");
    }
}

#[test]
fn the_workspace_has_no_cause_dropping_mapping_after_an_awaited_call() {
    assert_eq!(run(&workspace_root()).unwrap(), vec![]);
}
