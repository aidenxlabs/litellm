//! The settlement items the call pipeline builds before the ledger sees them (§8.7.1,
//! §8.18.6.2, A.3.13.6, §8.8): what each builder refuses, and the cost adjustment a priced
//! settlement records beside its evidence.

use litellm_app::billing::{
    Pricing, settle_item_for_end, settle_item_for_job, settle_item_mock, settle_item_partial_usage,
};
use litellm_domain::billing::{
    BillingEvent, CallEnd, PartialEvidence, PartialReason, SafetyFactor, SettlementBasis,
};
use litellm_domain::cost::apply::PricingContext;
use litellm_domain::cost::price::{Adjustments, Markup, Prices};
use litellm_domain::cost::version::{OverridesRevision, PriceVersion};
use litellm_domain::ids::{CatalogVersionId, DeploymentId, ModelGroupId, OperationId};
use litellm_domain::jobs::JobTerminal;
use litellm_domain::money::Money;
use litellm_domain::resource::ResourceRef;
use litellm_domain::usage::Usage;
use litellm_domain::usage::detail::UsageDetail;
use litellm_ports::billing::{BillingError, SettleItem};
use rust_decimal::Decimal;
use serde_json::json;
use ulid::Ulid;

use crate::infra_postgres::billing::gpt4o;

/// The adjustment row named by the marked-up pricing.
const MARKUP_ID: &str = "margin-ten-percent";

fn version() -> PriceVersion {
    PriceVersion {
        catalog: CatalogVersionId::new(Ulid::new()),
        overrides: OverridesRevision(0),
    }
}

fn pricing<'a>(
    prices: &'a Prices,
    adjustments: &'a Adjustments,
    version: PriceVersion,
) -> Pricing<'a> {
    Pricing {
        prices,
        adjustments,
        ctx: PricingContext {
            at: "2026-11-09T13:30:00Z".parse().unwrap(),
            explicit_cache: false,
            price_version: version,
        },
    }
}

/// `adjustments` under a cost adjustment of 10 % margin and no discount.
fn marked_up(adjustments: &Adjustments) -> Adjustments {
    adjustments.clone().with_markup(Markup {
        id: MARKUP_ID.to_owned(),
        margin: Decimal::new(1, 1),
        discount: Decimal::ZERO,
    })
}

fn op() -> OperationId {
    OperationId::new(Ulid::new())
}

/// 1000 input and 200 output tokens, as an upstream reported them.
fn answered() -> Usage {
    Usage {
        input_uncached: 1_000,
        output_text: 200,
        ..Usage::default()
    }
}

fn llm(usage: Usage, cache_hit: bool) -> UsageDetail {
    let group = ModelGroupId::new(Ulid::new());
    UsageDetail::Llm {
        requested_group: group,
        served_group: group,
        deployment: DeploymentId::new(Ulid::new()),
        provider: "openai".to_owned(),
        captured_model: None,
        usage,
        cache_hit,
    }
}

/// The detail of an outcome recorded from the operation row alone (no metered usage).
fn operation_row() -> UsageDetail {
    UsageDetail::Operation {
        resource: ResourceRef::ModelGroup(ModelGroupId::new(Ulid::new())),
        deployment: None,
        provider: None,
    }
}

fn refusal(result: Result<SettleItem, BillingError>) -> &'static str {
    match result {
        Err(BillingError::InvalidBatch(reason)) => reason,
        other => panic!("an invalid batch was expected, got {other:?}"),
    }
}

#[test]
fn each_builder_refuses_a_detail_or_basis_its_settlement_cannot_carry() {
    let entry = gpt4o();
    let v = version();
    let p = pricing(&entry.lowered.prices, &entry.lowered.adjustments, v);
    assert_eq!(
        refusal(settle_item_for_job(
            op(),
            JobTerminal::Completed,
            SettlementBasis::PartialEvidence,
            llm(answered(), false),
            None,
            &p,
        )),
        "the end of the job cannot settle on this basis"
    );
    assert_eq!(
        refusal(settle_item_mock(op(), llm(Usage::default(), true), &p)),
        "a mock settles as a model call that is not a cache hit"
    );
    let cut = PartialEvidence {
        observed_input: Some(1_200),
        forwarded_output: 300,
        safety_factor: SafetyFactor::DEFAULT,
        reason: PartialReason::ClientCancelled,
    };
    assert_eq!(
        refusal(settle_item_partial_usage(
            op(),
            cut,
            answered(),
            operation_row(),
            &p,
        )),
        "an operation-row outcome has no metered usage"
    );
    assert_eq!(
        refusal(settle_item_for_end(
            op(),
            CallEnd::CompletedWithUsage,
            operation_row(),
            &p,
        )),
        "an operation-row outcome carries no usage to price"
    );
    // A mock that is not a cache hit settles at 0 by the cache-hit transition.
    let mock = settle_item_mock(op(), llm(answered(), false), &p).unwrap();
    assert_eq!(mock.event, BillingEvent::CacheHitSettle);
    assert_eq!(mock.cost.total, Money::ZERO);
    assert_eq!(mock.cost.price_version, v);
}

#[test]
fn a_priced_job_settlement_records_its_cost_adjustment_beside_the_evidence() {
    let entry = gpt4o();
    let adjusted = marked_up(&entry.lowered.adjustments);
    let p = pricing(&entry.lowered.prices, &adjusted, version());
    let applied = json!({ "id": MARKUP_ID, "margin": "0.1", "discount": "0" });

    let object = settle_item_for_job(
        op(),
        JobTerminal::Failed,
        SettlementBasis::Authoritative,
        llm(answered(), false),
        Some(json!({ "provider_job": "batch_1" })),
        &p,
    )
    .unwrap();
    assert_eq!(
        object.event,
        BillingEvent::AsyncJobFinished {
            basis: SettlementBasis::Authoritative
        }
    );
    assert_ne!(object.cost.total, Money::ZERO, "the usage is priced");
    assert_eq!(
        object.evidence,
        Some(json!({ "provider_job": "batch_1", "cost_adjustment": applied.clone() }))
    );

    // Evidence that is not an object is kept under `evidence`.
    let scalar = settle_item_for_job(
        op(),
        JobTerminal::Completed,
        SettlementBasis::Authoritative,
        llm(answered(), false),
        Some(json!("the provider reported the job done")),
        &p,
    )
    .unwrap();
    assert_eq!(
        scalar.evidence,
        Some(json!({
            "evidence": "the provider reported the job done",
            "cost_adjustment": applied,
        }))
    );

    // A proven-zero end is not priced, so its evidence carries no adjustment.
    let free = settle_item_for_job(
        op(),
        JobTerminal::Cancelled,
        SettlementBasis::ProvenZero,
        llm(answered(), false),
        Some(json!("never ran")),
        &p,
    )
    .unwrap();
    assert_eq!(free.cost.total, Money::ZERO);
    assert_eq!(free.evidence, Some(json!("never ran")));
}
