//! The adaptive soft floor of the complexity router (design §8.24.3): the bandit pick among the
//! models near the decided tier. A distance penalty makes the floor soft, a hard floor or ceiling
//! is never crossed, and the cost term is the same for every candidate. Posteriors are chosen so
//! one candidate's draw clears the others by a margin no sampling noise closes.

use litellm_domain::smart_routing::adaptive::bandit::{Beta, SplitMix64};
use litellm_domain::smart_routing::complexity::post::Ladder;
use litellm_domain::smart_routing::complexity::soft_floor::{SoftCandidate, SoftInput, pick};
use litellm_domain::smart_routing::profile::{AdaptiveEligible, AdaptiveWeights, ComplexityCfg};
use serde_json::json;

fn ladder() -> Ladder {
    let cfg: ComplexityCfg = serde_json::from_value(json!({"tiers": {
        "SIMPLE": "s", "MEDIUM": "m", "COMPLEX": "c", "REASONING": "r"
    }}))
    .unwrap();
    Ladder::of(&cfg)
}

/// A posterior whose draw is close to 1.
fn strong() -> Beta {
    Beta {
        alpha: 1000.0,
        beta: 1.0,
    }
}

/// A posterior whose draw is close to 0.5.
fn middling() -> Beta {
    Beta {
        alpha: 500.0,
        beta: 500.0,
    }
}

/// A posterior whose draw is close to 0.
fn weak() -> Beta {
    Beta {
        alpha: 1.0,
        beta: 1000.0,
    }
}

fn candidate(model: &str, cell: Beta, tier: &str) -> SoftCandidate {
    SoftCandidate {
        model: model.to_owned(),
        cell,
        observed: true,
        tiers: vec![tier.to_owned()],
    }
}

fn weights(quality: f64, cost: f64) -> AdaptiveWeights {
    AdaptiveWeights { quality, cost }
}

struct Case<'a> {
    ladder: &'a Ladder,
    weights: &'a AdaptiveWeights,
    penalty: f64,
    classified: &'a str,
    hard_floor: Option<&'a str>,
    hard_ceiling: Option<&'a str>,
}

impl<'a> Case<'a> {
    fn new(ladder: &'a Ladder, weights: &'a AdaptiveWeights, classified: &'a str) -> Case<'a> {
        Case {
            ladder,
            weights,
            penalty: 0.0,
            classified,
            hard_floor: None,
            hard_ceiling: None,
        }
    }

    fn picked(&self, candidates: &[SoftCandidate]) -> Option<String> {
        let input = SoftInput {
            ladder: self.ladder,
            classified_tier: self.classified,
            eligible: AdaptiveEligible::All,
            weights: self.weights,
            tier_distance_penalty: self.penalty,
            hard_floor: self.hard_floor,
            hard_ceiling: self.hard_ceiling,
        };
        pick(candidates, &input, &mut SplitMix64(7)).map(|found| found.model.clone())
    }
}

#[test]
fn a_cheap_lower_tier_model_that_scores_well_outweighs_a_small_distance_penalty() {
    let ladder = ladder();
    let weights = weights(1.0, 0.0);
    let candidates = [
        candidate("lower", strong(), "SIMPLE"),
        candidate("classified", middling(), "MEDIUM"),
    ];
    let mut case = Case::new(&ladder, &weights, "MEDIUM");

    case.penalty = 0.1;
    assert_eq!(case.picked(&candidates).as_deref(), Some("lower"));

    case.penalty = 0.9;
    assert_eq!(
        case.picked(&candidates).as_deref(),
        Some("classified"),
        "a large penalty keeps the pick at the classified tier"
    );
}

#[test]
fn a_hard_floor_excludes_a_lower_tier_model_that_would_win() {
    let ladder = ladder();
    let weights = weights(1.0, 0.0);
    let candidates = [
        candidate("lower", strong(), "SIMPLE"),
        candidate("classified", middling(), "MEDIUM"),
        candidate("higher", weak(), "REASONING"),
    ];
    let mut case = Case::new(&ladder, &weights, "MEDIUM");

    assert_eq!(case.picked(&candidates).as_deref(), Some("lower"));

    case.hard_floor = Some("MEDIUM");
    assert_eq!(case.picked(&candidates).as_deref(), Some("classified"));
}

#[test]
fn a_hard_ceiling_excludes_a_higher_tier_model_that_would_win() {
    let ladder = ladder();
    let weights = weights(1.0, 0.0);
    let candidates = [
        candidate("lower", weak(), "SIMPLE"),
        candidate("classified", middling(), "MEDIUM"),
        candidate("higher", strong(), "REASONING"),
    ];
    let mut case = Case::new(&ladder, &weights, "MEDIUM");

    assert_eq!(case.picked(&candidates).as_deref(), Some("higher"));

    case.hard_ceiling = Some("MEDIUM");
    assert_eq!(case.picked(&candidates).as_deref(), Some("classified"));
}

#[test]
fn no_candidate_inside_the_hard_bounds_is_no_pick() {
    let ladder = ladder();
    let weights = weights(1.0, 0.0);
    let candidates = [candidate("lower", strong(), "SIMPLE")];
    let mut case = Case::new(&ladder, &weights, "MEDIUM");
    case.hard_floor = Some("MEDIUM");

    assert_eq!(case.picked(&candidates), None);
}

#[test]
fn a_model_in_two_tiers_is_inside_a_bound_when_any_of_its_tiers_is() {
    let ladder = ladder();
    let weights = weights(1.0, 0.0);
    let straddling = SoftCandidate {
        model: "straddling".to_owned(),
        cell: strong(),
        observed: true,
        tiers: vec!["SIMPLE".to_owned(), "COMPLEX".to_owned()],
    };
    let mut case = Case::new(&ladder, &weights, "MEDIUM");
    case.hard_floor = Some("MEDIUM");

    assert_eq!(
        case.picked(std::slice::from_ref(&straddling)).as_deref(),
        Some("straddling")
    );

    case.hard_floor = None;
    case.hard_ceiling = Some("SIMPLE");
    assert_eq!(case.picked(&[straddling]).as_deref(), Some("straddling"));
}

#[test]
fn the_cost_term_is_the_same_for_every_candidate_so_quality_alone_orders_them() {
    let ladder = ladder();
    let candidates = [
        candidate("first", weak(), "MEDIUM"),
        candidate("second", strong(), "MEDIUM"),
        candidate("third", middling(), "MEDIUM"),
    ];

    let only_cost = weights(0.0, 1.0);
    assert_eq!(
        Case::new(&ladder, &only_cost, "MEDIUM")
            .picked(&candidates)
            .as_deref(),
        Some("first"),
        "with no quality weight every candidate scores the neutral cost and the first wins"
    );

    let default_mix = weights(0.3, 0.7);
    assert_eq!(
        Case::new(&ladder, &default_mix, "MEDIUM")
            .picked(&candidates)
            .as_deref(),
        Some("second"),
        "the neutral cost adds the same to all, so the best draw still wins"
    );
}

#[test]
fn while_a_classified_tier_model_is_unobserved_one_of_those_is_drawn() {
    let ladder = ladder();
    let weights = weights(1.0, 0.0);
    let cold = |model: &str, tier: &str| SoftCandidate {
        observed: false,
        ..candidate(model, weak(), tier)
    };
    let candidates = [
        candidate("observed", strong(), "MEDIUM"),
        cold("cold_a", "MEDIUM"),
        cold("cold_other_tier", "SIMPLE"),
        cold("cold_b", "MEDIUM"),
    ];
    let input = SoftInput {
        ladder: &ladder,
        classified_tier: "MEDIUM",
        eligible: AdaptiveEligible::All,
        weights: &weights,
        tier_distance_penalty: 0.0,
        hard_floor: None,
        hard_ceiling: None,
    };
    // The first word of SplitMix64(7) is odd, so of the two cold MEDIUM models the second is
    // drawn; the observed strong model and the cold model of another tier are not considered.
    let picked = pick(&candidates, &input, &mut SplitMix64(7)).map(|found| found.model.as_str());
    assert_eq!(picked, Some("cold_b"));
}

#[test]
fn eligibility_of_the_classified_tier_only_ignores_a_stronger_model_of_another_tier() {
    let ladder = ladder();
    let weights = weights(1.0, 0.0);
    let candidates = [
        candidate("lower", strong(), "SIMPLE"),
        candidate("classified", middling(), "MEDIUM"),
    ];
    let input = |eligible| SoftInput {
        ladder: &ladder,
        classified_tier: "MEDIUM",
        eligible,
        weights: &weights,
        tier_distance_penalty: 0.0,
        hard_floor: None,
        hard_ceiling: None,
    };
    let picked = |eligible| {
        pick(&candidates, &input(eligible), &mut SplitMix64(7)).map(|found| found.model.clone())
    };
    assert_eq!(picked(AdaptiveEligible::All).as_deref(), Some("lower"));
    assert_eq!(
        picked(AdaptiveEligible::ClassifiedTier).as_deref(),
        Some("classified")
    );
}
