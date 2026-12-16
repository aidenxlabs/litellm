//! Effort tiers and budgets of the bridge module: every tier name round-trips and the lowest and
//! highest tiers read their own budgets.

use std::collections::BTreeMap;

use litellm_app::bridge::{Effort, EffortBudgets, EffortTable};

#[test]
fn every_effort_tier_name_parses_back_to_itself_and_unknown_names_are_none() {
    for tier in [
        Effort::Minimal,
        Effort::Low,
        Effort::Medium,
        Effort::High,
        Effort::Xhigh,
    ] {
        assert_eq!(Effort::parse(tier.as_str()), Some(tier));
    }
    assert_eq!(Effort::parse("max"), None);
}

#[test]
fn minimal_and_xhigh_read_the_model_budgets_and_other_models_use_the_default() {
    let budgets = EffortBudgets::new([100, 200, 300, 400, 500]).unwrap();
    let table = EffortTable::new(
        EffortBudgets::default(),
        BTreeMap::from([("custom".to_owned(), budgets)]),
    );
    assert_eq!(table.effort_to_budget("custom", Effort::Minimal), 100);
    assert_eq!(table.effort_to_budget("custom", Effort::Xhigh), 500);
    assert_eq!(table.effort_to_budget("other", Effort::Minimal), 1024);
    assert_eq!(table.effort_to_budget("other", Effort::Xhigh), 8192);
    assert_eq!(table.budget_to_effort("custom", 50), Effort::Minimal);
    assert_eq!(table.budget_to_effort("custom", 500), Effort::Xhigh);
}
