//! `domain::admission::tag_mapping`: the `baggage` header to request tag rules (legacy
//! `general_settings.request_tag_mappings`) and their passage through the tag allowlist.

use std::collections::BTreeSet;

use litellm_domain::admission::tag_mapping::{
    MappedTag, RequestTagMappings, TagMappingRefusal, TagMappingRule, TagMappingRuleError,
};
use litellm_domain::admission::tags::{TagCheck, check_request_tags};

fn exact(key: &str, value: &str, tag: &str) -> TagMappingRule {
    TagMappingRule {
        key: key.to_owned(),
        value: Some(value.to_owned()),
        tag: Some(tag.to_owned()),
        tag_prefix: None,
        required: false,
        require_budgeted_tag: false,
    }
}

fn any_value(key: &str, prefix: &str) -> TagMappingRule {
    TagMappingRule {
        key: key.to_owned(),
        value: None,
        tag: None,
        tag_prefix: Some(prefix.to_owned()),
        required: false,
        require_budgeted_tag: false,
    }
}

fn tags(mapped: &[MappedTag]) -> Vec<&str> {
    mapped.iter().map(|tag| tag.tag.as_str()).collect()
}

#[test]
fn an_exact_value_wins_over_the_any_value_rule_of_the_same_key() {
    let mappings = RequestTagMappings::new(vec![
        any_value("team", "team-"),
        exact("team", "core", "core-team"),
    ])
    .unwrap();
    let mapped = mappings.resolve(["team=core"]).unwrap();
    assert_eq!(tags(&mapped), ["core-team"]);
    let mapped = mappings.resolve(["team=search;prop=1"]).unwrap();
    assert_eq!(
        tags(&mapped),
        ["team-search"],
        "properties after `;` are dropped"
    );
    let mapped = mappings.resolve(["other=1, team = ml%20ops"]).unwrap();
    assert_eq!(
        tags(&mapped),
        ["team-ml ops"],
        "members are trimmed and percent-decoded"
    );
}

#[test]
fn several_baggage_headers_are_read_as_one_list() {
    let mappings =
        RequestTagMappings::new(vec![any_value("team", "t-"), any_value("env", "e-")]).unwrap();
    let mapped = mappings.resolve(["team=core", "env=prod"]).unwrap();
    assert_eq!(tags(&mapped), ["t-core", "e-prod"]);
}

#[test]
fn an_unusable_or_unmapped_value_is_skipped_unless_the_key_is_required() {
    let optional = RequestTagMappings::new(vec![exact("team", "core", "core-team")]).unwrap();
    for header in [
        "",
        "team=other",
        "team=",
        "team=a,team=b",
        "team",
        "team=%zz",
    ] {
        assert!(
            optional.resolve([header]).unwrap().is_empty(),
            "`{header}` maps nothing"
        );
    }
    let required = RequestTagMappings::new(vec![TagMappingRule {
        required: true,
        ..exact("team", "core", "core-team")
    }])
    .unwrap();
    for header in ["", "team=other", "team=a,team=b", "team=%0A"] {
        assert_eq!(
            required.resolve([header]),
            Err(TagMappingRefusal {
                key: "team".to_owned()
            }),
            "`{header}` is refused"
        );
    }
    assert_eq!(
        tags(&required.resolve(["team=core"]).unwrap()),
        ["core-team"]
    );
}

#[test]
fn an_oversized_baggage_header_carries_no_values() {
    let required = RequestTagMappings::new(vec![TagMappingRule {
        required: true,
        ..any_value("team", "t-")
    }])
    .unwrap();
    let padded = format!("team=core,pad={}", "x".repeat(8192));
    assert_eq!(required.resolve([padded.as_str()]).unwrap_err().key, "team");
    let many = std::iter::once("team=core".to_owned())
        .chain((0..180).map(|n| format!("k{n}=v")))
        .collect::<Vec<_>>()
        .join(",");
    assert_eq!(required.resolve([many.as_str()]).unwrap_err().key, "team");
}

#[test]
fn a_prefixed_value_that_is_not_a_valid_tag_counts_as_unusable() {
    let mappings = RequestTagMappings::new(vec![any_value("team", "t-")]).unwrap();
    assert!(
        mappings.resolve(["team=a%7Cb"]).unwrap().is_empty(),
        "`|` is not allowed"
    );
    let long = format!("team={}", "v".repeat(300));
    assert!(mappings.resolve([long.as_str()]).unwrap().is_empty());
}

#[test]
fn the_budget_flag_travels_with_the_mapped_tag() {
    let mappings = RequestTagMappings::new(vec![TagMappingRule {
        require_budgeted_tag: true,
        ..exact("team", "core", "core-team")
    }])
    .unwrap();
    assert_eq!(
        mappings.resolve(["team=core"]).unwrap(),
        [MappedTag {
            tag: "core-team".to_owned(),
            require_budget: true
        }]
    );
}

#[test]
fn a_mapped_tag_the_key_may_not_use_is_refused_by_the_tag_rules() {
    let mappings = RequestTagMappings::new(vec![any_value("team", "t-")]).unwrap();
    let mapped: Vec<String> = mappings
        .resolve(["team=finance"])
        .unwrap()
        .into_iter()
        .map(|tag| tag.tag)
        .collect();
    let allowed = BTreeSet::from(["t-core".to_owned()]);
    assert_eq!(
        check_request_tags(&mapped, &allowed, &[]),
        TagCheck::Reject {
            tag: "t-finance".to_owned()
        },
        "the baggage cannot give the request a tag outside the allowlist"
    );
    let allowed = BTreeSet::from(["t-finance".to_owned()]);
    assert_eq!(
        check_request_tags(&mapped, &allowed, &[]),
        TagCheck::Accept(vec!["t-finance".to_owned()])
    );
}

#[test]
fn invalid_rules_are_refused() {
    let cases = [
        (
            TagMappingRule {
                key: "bad key".to_owned(),
                ..any_value("x", "t-")
            },
            TagMappingRuleError::BadKey,
        ),
        (
            TagMappingRule {
                tag: None,
                ..exact("k", "v", "t")
            },
            TagMappingRuleError::ExactNeedsTag,
        ),
        (
            TagMappingRule {
                tag_prefix: Some("p-".to_owned()),
                ..exact("k", "v", "t")
            },
            TagMappingRuleError::ExactNeedsTag,
        ),
        (
            TagMappingRule {
                tag: Some("t".to_owned()),
                ..any_value("k", "p-")
            },
            TagMappingRuleError::AnyValueNeedsPrefix,
        ),
        (exact("k", "", "t"), TagMappingRuleError::EmptyValue),
        (exact("k", "v", "!t"), TagMappingRuleError::BadTag),
        (exact("k", "v", "a|b"), TagMappingRuleError::BadTag),
        (any_value("k", "&p"), TagMappingRuleError::BadTag),
        (any_value("k", ""), TagMappingRuleError::BadTag),
    ];
    for (rule, expected) in cases {
        assert_eq!(
            RequestTagMappings::new(vec![any_value("ok", "o-"), rule.clone()]),
            Err((1, expected)),
            "{rule:?}"
        );
    }
    assert!(RequestTagMappings::new(vec![any_value("k", "p-"); 257]).is_err());
}

#[test]
fn a_plus_in_a_baggage_value_decodes_to_a_space() {
    let mappings = RequestTagMappings::new(vec![any_value("team", "team-")]).unwrap();
    assert_eq!(
        tags(&mappings.resolve(["team=ml+ops"]).unwrap()),
        ["team-ml ops"]
    );
}

#[test]
fn a_gateway_without_mapping_rules_maps_no_baggage() {
    let none = RequestTagMappings::default();
    assert!(none.is_empty());
    assert_eq!(none.resolve(["team=core"]), Ok(Vec::new()));
}
