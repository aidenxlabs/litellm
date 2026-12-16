//! The system role of the LLM tier classifier (design §8.24.3) and the preview the dashboard asks
//! for: the preview is built by the code the live classifier uses, so the two cannot differ.

use std::collections::BTreeMap;

use litellm_domain::smart_routing::complexity::rubric::{
    PromptPreview, preview_prompt, system_prompt,
};
use litellm_domain::smart_routing::profile::{
    ClassificationRubric, ClassifierLlmCfg, ComplexityCfg, ComplexityTier,
};
use litellm_domain::smart_routing::tiers::{TierDefinition, TierDefinitions};
use serde_json::json;

fn cfg(extra: serde_json::Value) -> ComplexityCfg {
    let mut value = json!({"tiers": {
        "SIMPLE": "s", "MEDIUM": "m", "COMPLEX": "c", "REASONING": "r"
    }});
    value
        .as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    serde_json::from_value(value).unwrap()
}

fn llm(extra: serde_json::Value) -> ClassifierLlmCfg {
    let mut value = json!({"model": "judge"});
    value
        .as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    serde_json::from_value(value).unwrap()
}

fn preview<'a>(
    labels: &'a BTreeMap<ComplexityTier, String>,
    edit: impl FnOnce(&mut PromptPreview<'a>),
) -> PromptPreview<'a> {
    let mut preview = PromptPreview {
        tier_definitions: None,
        tier_labels: labels,
        classification_rubric: None,
        context_window_size: 3,
        classification_prompt: None,
        classification_examples: None,
    };
    edit(&mut preview);
    preview
}

#[test]
fn the_preview_of_a_built_in_tier_set_is_the_prompt_the_classifier_sends() {
    let labels = BTreeMap::from([(ComplexityTier::Simple, "Cheap".to_owned())]);
    for rubric in [
        None,
        Some(ClassificationRubric::Chat),
        Some(ClassificationRubric::Agentic),
        Some(ClassificationRubric::Business),
    ] {
        for window in [0, 3] {
            let shown = preview_prompt(&preview(&labels, |p| {
                p.classification_rubric = rubric;
                p.context_window_size = window;
            }))
            .unwrap();
            let sent = system_prompt(
                &cfg(json!({
                    "tier_labels": {"SIMPLE": "Cheap"},
                    "classifier_context_window_size": window,
                })),
                &llm(json!({"classification_rubric": rubric})),
            );
            assert_eq!(shown, sent, "{rubric:?} window {window}");
        }
    }
}

#[test]
fn the_preview_with_the_operators_sections_is_the_prompt_the_classifier_sends() {
    let labels = BTreeMap::new();
    let shown = preview_prompt(&preview(&labels, |p| {
        p.classification_prompt = Some("Rate the effort.");
        p.classification_examples = Some("- hi -> SIMPLE");
    }))
    .unwrap();
    let sent = system_prompt(
        &cfg(json!({
            "classification_prompt": "Rate the effort.",
            "classification_examples": "- hi -> SIMPLE",
        })),
        &llm(json!({})),
    );

    assert_eq!(shown, sent);
    assert!(
        shown.starts_with("Rate the effort.\n\nTiers:\n- SIMPLE:"),
        "{shown}"
    );
    assert!(shown.contains("Calibration examples:\n- hi -> SIMPLE"));
}

#[test]
fn the_preview_of_a_custom_tier_set_is_the_prompt_the_classifier_sends() {
    let labels = BTreeMap::new();
    let definitions = TierDefinitions(vec![
        TierDefinition {
            name: "fast".to_owned(),
            description: Some("quick lookups".to_owned()),
        },
        TierDefinition {
            name: "reasoning".to_owned(),
            description: None,
        },
    ]);
    let shown = preview_prompt(&preview(&labels, |p| {
        p.tier_definitions = Some(&definitions)
    }))
    .unwrap();
    let sent = system_prompt(
        &cfg(json!({
            "tier_definitions": [
                {"name": "fast", "description": "quick lookups"},
                {"name": "reasoning"}
            ],
            "tiers": {"fast": "s", "reasoning": "r"},
        })),
        &llm(json!({})),
    );

    assert_eq!(shown, sent);
    assert!(shown.contains("- fast: quick lookups\n- reasoning: open-ended analysis"));
}

#[test]
fn a_wholesale_prompt_is_the_classifiers_but_a_custom_tier_set_outranks_it() {
    let plain = system_prompt(
        &cfg(json!({})),
        &llm(json!({"system_prompt": "Answer A or B."})),
    );
    let custom = system_prompt(
        &cfg(json!({
            "tier_definitions": [{"name": "fast", "description": "quick"}, {"name": "slow", "description": "hard"}],
            "tiers": {"fast": "s", "slow": "r"},
        })),
        &llm(json!({"system_prompt": "Answer A or B."})),
    );

    assert_eq!(plain, "Answer A or B.");
    assert!(custom.starts_with("Classify the complexity"), "{custom}");
}

#[test]
fn the_preview_refuses_labels_and_sections_a_profile_would_refuse() {
    let clashing = BTreeMap::from([(ComplexityTier::Simple, "medium".to_owned())]);
    let blank = BTreeMap::from([(ComplexityTier::Simple, " ".to_owned())]);
    let none = BTreeMap::new();
    let too_long = "x".repeat(2001);
    let cases = [
        (preview(&clashing, |_| {}), "tier_labels.SIMPLE"),
        (preview(&blank, |_| {}), "tier_labels.SIMPLE"),
        (
            preview(&none, |p| p.classification_prompt = Some("  ")),
            "classification_prompt",
        ),
        (
            preview(&none, |p| p.classification_prompt = Some(too_long.as_str())),
            "classification_prompt",
        ),
        (
            preview(&none, |p| p.classification_examples = Some("")),
            "classification_examples",
        ),
    ];
    for (case, path) in cases {
        let issues = preview_prompt(&case).unwrap_err();
        assert!(
            issues.iter().any(|issue| issue.path == path),
            "{path}: {issues:?}"
        );
    }
}

#[test]
fn the_non_reasoning_tier_has_criteria_in_the_shared_and_the_business_rubric() {
    let with_tier = cfg(json!({"enable_non_reasoning_tier": true}));
    let shared = system_prompt(&with_tier, &llm(json!({})));
    assert!(
        shared.contains("- NON_REASONING: operational requests whose whole job is to pass information along or put it in a requested shape: relaying or reformatting tool output,"),
        "{shared}"
    );
    let business = system_prompt(
        &with_tier,
        &llm(json!({"classification_rubric": "business"})),
    );
    assert!(
        business.contains("- NON_REASONING: operational requests whose whole job is to pass information along or put it in a requested shape: relaying or reformatting tool or system output,"),
        "{business}"
    );
}

#[test]
fn a_custom_tier_set_answers_by_its_own_names() {
    use litellm_domain::smart_routing::complexity::rubric::{resolve_label, wire_labels};
    let custom = cfg(json!({
        "tier_definitions": [{"name": "fast", "description": "quick"}, {"name": "slow", "description": "hard"}],
        "tiers": {"fast": "s", "slow": "r"},
    }));
    assert_eq!(wire_labels(&custom), ["fast", "slow"]);
    assert_eq!(resolve_label(&custom, " FAST ").as_deref(), Some("fast"));
    assert_eq!(resolve_label(&custom, "SIMPLE"), None);
}

#[test]
fn an_operator_instruction_on_the_legacy_rubric_carries_no_example_section() {
    let prompt = system_prompt(
        &cfg(json!({"classification_prompt": "Rate the effort."})),
        &llm(json!({})),
    );
    assert!(
        prompt.starts_with("Rate the effort.\n\nTiers:\n- SIMPLE: greetings"),
        "{prompt}"
    );
    assert!(!prompt.contains("Calibration examples:"), "{prompt}");
}

#[test]
fn operator_examples_on_a_shipped_preset_keep_the_presets_instructions() {
    let prompt = system_prompt(
        &cfg(json!({"classification_examples": "- hi -> SIMPLE"})),
        &llm(json!({"classification_rubric": "chat"})),
    );
    assert!(
        prompt.starts_with(
            "Classify the complexity of a user request into exactly one tier.\n\nJudge the intellectual difficulty of answering correctly, not how short, long, or technical-sounding the request is.\n\nTiers:\n"
        ),
        "{prompt}"
    );
    assert!(prompt.contains("Calibration examples:\n- hi -> SIMPLE"));
    assert!(
        !prompt.contains("capital of France"),
        "the operator's examples replace the preset's"
    );
}
