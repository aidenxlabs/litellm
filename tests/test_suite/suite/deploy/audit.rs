//! The dependency exceptions of `deny.toml` (ruling 165, plan P11 Task 4): every ignored
//! advisory and every `[bans] skip` entry with a reason carries a review date, and the review date
//! is not in the past, so an exception expires instead of passing silently.

use jiff::civil::Date;

use super::read_text;

const REVIEW_MARKER: &str = "Review by ";

fn review_date(reason: &str) -> Option<Date> {
    let start = reason.find(REVIEW_MARKER)? + REVIEW_MARKER.len();
    reason.get(start..start + 10)?.parse().ok()
}

fn today() -> Date {
    jiff::Timestamp::now()
        .to_zoned(jiff::tz::TimeZone::UTC)
        .date()
}

fn deny_toml() -> toml::Value {
    toml::from_str(&read_text("deny.toml")).unwrap()
}

/// `reason` names a review date that has not passed.
fn assert_reviewed_in_time(name: &str, reason: &str, today: Date) {
    let review = review_date(reason)
        .unwrap_or_else(|| panic!("{name} has no `{REVIEW_MARKER}<yyyy-mm-dd>` in its reason"));
    assert!(
        review >= today,
        "{name}: the review date {review} has passed, re-review the exception"
    );
}

#[test]
fn every_deny_ignore_entry_has_reason_and_review_date() {
    let deny = deny_toml();
    let ignores = deny["advisories"]["ignore"].as_array().unwrap();
    let today = today();
    for entry in ignores {
        let id = entry.get("id").and_then(toml::Value::as_str);
        let reason = entry.get("reason").and_then(toml::Value::as_str);
        let (Some(id), Some(reason)) = (id, reason) else {
            panic!("an ignore entry is not {{ id, reason }}: {entry}");
        };
        assert!(!reason.trim().is_empty(), "{id} has an empty reason");
        assert_reviewed_in_time(id, reason, today);
    }
}

/// A `[bans] skip` entry that gives a reason is a dated exception like an advisory ignore: its
/// reason names a review date that has not passed.
#[test]
fn every_deny_bans_skip_entry_with_a_reason_has_a_review_date() {
    let deny = deny_toml();
    let Some(skips) = deny
        .get("bans")
        .and_then(|bans| bans.get("skip"))
        .and_then(toml::Value::as_array)
    else {
        return;
    };
    let today = today();
    for entry in skips {
        let Some(reason) = entry.get("reason").and_then(toml::Value::as_str) else {
            continue;
        };
        let name = entry
            .get("crate")
            .and_then(toml::Value::as_str)
            .unwrap_or_else(|| panic!("a [bans] skip entry with a reason names no crate: {entry}"));
        assert_reviewed_in_time(name, reason, today);
    }
}

#[test]
fn a_review_date_is_read_only_after_its_marker() {
    assert_eq!(
        review_date("blinded. Review by 2027-01-15."),
        Some(Date::new(2027, 1, 15).unwrap())
    );
    assert_eq!(review_date("re-reviewed 2026-12-06, no date"), None);
    assert_eq!(review_date("Review by soon"), None);
}
