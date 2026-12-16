//! The free-quota claim (§8.10) at the earliest instant the calendar can name: the start of its
//! UTC day lies before it, so no quota period can be named and the call claims nothing (logged
//! as an ERROR) instead of claiming against a wrong period.

use std::collections::BTreeMap;

use litellm_app::billing::free_quota::claim_for;
use litellm_domain::cost::lower::lower_entry;
use litellm_domain::ids::CredentialId;
use litellm_domain::usage::{SearchTier, ServerToolKind, Usage};
use serde_json::Value;
use ulid::Ulid;

use crate::support::capture_logs;

/// A catalog entry whose free web-search quota is counted per UTC day.
const PER_PROMPT_MODEL: &str = "gemini-2.5-flash";

#[test]
fn a_claim_whose_period_start_precedes_the_earliest_timestamp_is_none() {
    let catalog: Value =
        litellm_test_suite::read_json(&litellm_test_suite::catalog_path()).unwrap();
    let entry = lower_entry(catalog[PER_PROMPT_MODEL].as_object().unwrap()).unwrap();
    let usage = Usage {
        server_tool_calls: BTreeMap::from([(
            ServerToolKind::WebSearch {
                tier: SearchTier::Medium,
            },
            2,
        )]),
        ..Usage::default()
    };
    let credential = Some(CredentialId::new(Ulid::new()));
    let ordinary: jiff::Timestamp = "2026-11-09T13:30:00Z".parse().unwrap();
    assert!(
        claim_for(
            &entry.prices,
            &usage,
            credential,
            PER_PROMPT_MODEL,
            ordinary
        )
        .is_some(),
        "the same call at an ordinary instant claims"
    );
    let (logs, guard) = capture_logs();
    let claim = claim_for(
        &entry.prices,
        &usage,
        credential,
        PER_PROMPT_MODEL,
        jiff::Timestamp::MIN,
    );
    drop(guard);
    assert!(claim.is_none(), "no period, no claim");
    let text = logs.text();
    assert!(text.contains("free_quota_period_start_failed"), "{text}");
}
