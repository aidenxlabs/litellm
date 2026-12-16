//! Accrual paths the idempotent-accrual case does not take: an accrual naming a parent, a cost
//! priced under another version, a key already admitted and still reserved, and a key whose
//! operation was archived (replayed from its tombstone).

use std::collections::BTreeSet;

use jiff::civil::Date;
use litellm_domain::billing::{BillingOpState, ChargePolicy, OperationRole, Slot, UsageOrigin};
use litellm_domain::cost::apply::CostBreakdown;
use litellm_domain::cost::version::{OverridesRevision, PriceVersion};
use litellm_domain::ids::{CatalogVersionId, ContainerId, OperationId, RequestId};
use litellm_domain::limits::ScopeKind;
use litellm_domain::resource::ResourceRef;
use litellm_domain::usage::Usage;
use litellm_domain::usage::detail::UsageDetail;
use litellm_infra_postgres::ids::to_uuid;
use litellm_ports::billing::{Accrual, BillingError, BillingRepo, OperationKey, SettleOutcome};
use ulid::Ulid;

use super::{Ledger, Table, bounded, dec, money, monthly};

/// The UTC start of the current day: an anchor inside every accrual window.
fn today_start() -> jiff::Timestamp {
    jiff::Timestamp::now()
        .to_zoned(jiff::tz::TimeZone::UTC)
        .start_of_day()
        .unwrap()
        .timestamp()
}

/// A storage accrual of 1.00 on the team budget for `request` (attempt 0, primary slot).
fn accrual(l: &Ledger, request: RequestId) -> Accrual {
    let container = ContainerId::new(Ulid::new());
    let mut spec = l.op(request, 0, "1.00", ChargePolicy::Billable);
    spec.role = OperationRole::StorageAccrual;
    spec.origin = UsageOrigin::System;
    spec.resource = ResourceRef::Container(container);
    Accrual {
        attribution: l.attribution(l.tenant),
        budgets: vec![l.budget(ScopeKind::Team, monthly("10.00"))],
        spec,
        detail: UsageDetail::Storage {
            resource: container,
            day: Date::constant(2026, 11, 1),
            usage: Usage::estimated(),
        },
        cost: CostBreakdown {
            total: money("1.00"),
            lines: Vec::new(),
            price_missing: BTreeSet::new(),
            price_tier_fallback: BTreeSet::new(),
            price_version: l.price,
        },
        period_anchor: today_start(),
    }
}

#[tokio::test]
async fn accrual_with_a_parent_or_a_foreign_priced_cost_writes_nothing() {
    bounded(async {
        let l = Ledger::open("billing_accrual_refusals", 2).await;
        let request = RequestId::from_ulid(Ulid::new());
        let mut with_parent = accrual(&l, request);
        with_parent.spec.parent = Some(OperationKey {
            request_id: RequestId::from_ulid(Ulid::new()),
            attempt_index: 0,
            part_index: 0,
            slot: Slot::PRIMARY,
        });
        assert_eq!(
            l.repo.accrue(with_parent).await.unwrap_err(),
            BillingError::InvalidBatch("an accrual has no parent operation")
        );

        let mut foreign = accrual(&l, request);
        foreign.cost.price_version = PriceVersion {
            catalog: CatalogVersionId::new(Ulid::new()),
            overrides: OverridesRevision(0),
        };
        assert_eq!(
            l.repo.accrue(foreign).await.unwrap_err(),
            BillingError::InvalidBatch(
                "the cost is priced under another price version than the admission"
            )
        );
        // The operation S1 inserted rolled back with the refusal.
        assert_eq!(l.count(Table::Operations).await, 0);
        assert_eq!(l.count(Table::Accounts).await, 0);
        assert_eq!(l.count(Table::SpendEvents).await, 0);
        l.close().await;
    })
    .await;
}

#[tokio::test]
async fn accrual_of_a_key_admitted_and_still_reserved_is_an_invalid_transition() {
    bounded(async {
        let l = Ledger::open("billing_accrual_reserved_key", 2).await;
        let batch = l.batch(vec![l.budget(ScopeKind::Team, monthly("10.00"))], "0.30");
        let request = batch.request_id;
        let op = l.repo.admit(batch).await.unwrap().ops[0].id;
        assert_eq!(
            l.repo.accrue(accrual(&l, request)).await.unwrap_err(),
            BillingError::InvalidTransition {
                from: "reserved",
                event: "accrue",
            }
        );
        assert_eq!(l.state(op).await, "reserved");
        assert_eq!(l.count(Table::Operations).await, 1);
        assert_eq!(l.reserved(ScopeKind::Team).await, dec("0.30"));
        l.close().await;
    })
    .await;
}

#[tokio::test]
async fn accrual_of_an_archived_key_replays_its_tombstone() {
    bounded(async {
        let l = Ledger::open("billing_accrual_archived_key", 2).await;
        let request = RequestId::from_ulid(Ulid::new());
        let archived = OperationId::new(Ulid::new());
        sqlx::query!(
            "WITH archived AS (
               INSERT INTO billing_operations_archive
                 (request_month, operation_id, request_id, attempt_index, part_index, slot,
                  final_state, terminal_at)
               VALUES (date_trunc('month', now() AT TIME ZONE 'UTC')::date, $1, $2, 0, 0, 0,
                       'settled', clock_timestamp())
               RETURNING operation_id)
             INSERT INTO billing_operation_tombstones
               (operation_id, request_month, final_state, settled_amount)
             SELECT operation_id, date_trunc('month', now() AT TIME ZONE 'UTC')::date, 'settled',
                    0.70
               FROM archived",
            to_uuid(archived.ulid()),
            to_uuid(request.ulid())
        )
        .execute(&l.pool)
        .await
        .unwrap();
        let replayed = l.repo.accrue(accrual(&l, request)).await.unwrap();
        assert_eq!(replayed.items.len(), 1);
        assert_eq!(replayed.items[0].op, archived);
        assert_eq!(
            replayed.items[0].outcome,
            SettleOutcome::Existing {
                state: BillingOpState::Settled,
                amount: Some(money("0.70")),
            }
        );
        assert_eq!(l.count(Table::Operations).await, 0);
        assert_eq!(l.count(Table::SpendEvents).await, 0);
        l.close().await;
    })
    .await;
}
