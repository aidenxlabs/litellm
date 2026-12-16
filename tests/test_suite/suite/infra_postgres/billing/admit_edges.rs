//! Admission and rebound paths the main admission cases do not take: a batch naming another
//! request, an empty batch, a newer snapshot policy than the account's copy, a batch that partly
//! overlaps an admitted one, and every refusal of a rebound (lower bound, another price version,
//! stale lease, a resource account that cannot hold the increase).

use litellm_domain::billing::ChargePolicy;
use litellm_domain::cost::version::{OverridesRevision, PriceVersion};
use litellm_domain::ids::{CatalogVersionId, InstanceId, RequestId};
use litellm_domain::limits::ScopeKind;
use litellm_domain::resource::ResourceRef;
use litellm_ports::billing::{
    AdmissionBatch, AdmitError, BillingError, BillingRepo, BudgetScope, PeriodAnchor,
};
use ulid::Ulid;

use super::{Ledger, Table, bounded, dec, money, monthly, upper_bound};

#[tokio::test]
async fn admission_refuses_an_operation_of_another_request_and_admits_an_empty_batch() {
    bounded(async {
        let l = Ledger::open("billing_admit_foreign_and_empty", 2).await;
        let mut foreign = l.batch(vec![l.budget(ScopeKind::Team, monthly("1.00"))], "0.10");
        foreign.ops[0].key.request_id = RequestId::from_ulid(Ulid::new());
        assert_eq!(
            l.repo.admit(foreign).await.unwrap_err(),
            AdmitError::InvalidBatch("operation of another request")
        );

        let empty = AdmissionBatch {
            effects: Vec::new(),
            request_id: RequestId::from_ulid(Ulid::new()),
            anchor: PeriodAnchor::Transaction,
            attribution: l.attribution(l.tenant),
            budgets: vec![l.budget(ScopeKind::Team, monthly("1.00"))],
            ops: Vec::new(),
        };
        let admitted = l.repo.admit(empty).await.unwrap();
        assert!(admitted.ops.is_empty());
        assert!(admitted.effects.is_empty());
        assert_eq!(l.count(Table::Operations).await, 0);
        assert_eq!(l.count(Table::Accounts).await, 0);
        l.close().await;
    })
    .await;
}

#[tokio::test]
async fn newer_snapshot_policy_overrides_the_account_copy_and_is_written_back() {
    bounded(async {
        let l = Ledger::open("billing_admit_newer_policy", 2).await;
        let team = l.scope(ScopeKind::Team);
        l.repo
            .admit(l.batch(vec![l.budget(ScopeKind::Team, monthly("1.00"))], "0.40"))
            .await
            .unwrap();
        let tightened = || BudgetScope {
            scope: team.clone(),
            budget: monthly("0.50"),
            policy_version: 2,
        };
        // Version 2 lowers the hard limit to 0.50: 0.40 is reserved, so 0.20 does not fit.
        assert_eq!(
            l.repo
                .admit(l.batch(vec![tightened()], "0.20"))
                .await
                .unwrap_err(),
            AdmitError::BudgetExceeded {
                scope: team.clone(),
                available: money("0.10"),
            }
        );
        let accounts = l.accounts(ScopeKind::Team, &team.id).await;
        assert_eq!(accounts.len(), 1);
        assert_eq!(
            (accounts[0].1, accounts[0].3, accounts[0].4),
            (dec("0.40"), Some(dec("1.00")), 1)
        );
        // Within the newer limit the admission reserves and writes the newer copy back.
        l.repo
            .admit(l.batch(vec![tightened()], "0.05"))
            .await
            .unwrap();
        let accounts = l.accounts(ScopeKind::Team, &team.id).await;
        assert_eq!(
            (accounts[0].1, accounts[0].3, accounts[0].4),
            (dec("0.45"), Some(dec("0.50")), 2)
        );
        l.close().await;
    })
    .await;
}

#[tokio::test]
async fn batch_partly_overlapping_an_admitted_one_conflicts_and_writes_nothing() {
    bounded(async {
        let l = Ledger::open("billing_admit_partial_overlap", 2).await;
        let first = l.batch(vec![l.budget(ScopeKind::Team, monthly("1.00"))], "0.10");
        let request = first.request_id;
        l.repo.admit(first.clone()).await.unwrap();
        let mut overlapping = first;
        overlapping
            .ops
            .push(l.op(request, 1, "0.20", ChargePolicy::Billable));
        assert_eq!(
            l.repo.admit(overlapping).await.unwrap_err(),
            AdmitError::Conflict
        );
        assert_eq!(l.count(Table::Operations).await, 1);
        assert_eq!(l.count(Table::Reservations).await, 1);
        assert_eq!(l.reserved(ScopeKind::Team).await, dec("0.10"));
        l.close().await;
    })
    .await;
}

#[tokio::test]
async fn rebound_refuses_lower_foreign_priced_stale_and_over_resource_budget_bounds() {
    bounded(async {
        let l = Ledger::open("billing_rebound_refusals", 2).await;
        let on_group = l
            .scope(ScopeKind::Key)
            .with_resource(ResourceRef::ModelGroup(l.group));
        let budgets = vec![
            l.budget(ScopeKind::Team, monthly("10.00")),
            BudgetScope {
                scope: on_group.clone(),
                budget: monthly("1.00"),
                policy_version: 1,
            },
        ];
        let op = l.repo.admit(l.batch(budgets, "0.40")).await.unwrap().ops[0].id;

        assert_eq!(
            l.repo
                .rebound(op, upper_bound("0.30", l.price), None)
                .await
                .unwrap_err(),
            AdmitError::InvalidBatch("a rebound never lowers the bound")
        );
        let foreign = PriceVersion {
            catalog: CatalogVersionId::new(Ulid::new()),
            overrides: OverridesRevision(0),
        };
        assert_eq!(
            l.repo
                .rebound(op, upper_bound("0.50", foreign), None)
                .await
                .unwrap_err(),
            AdmitError::InvalidBatch(
                "the new bound is priced under another price version than the admission"
            )
        );
        // The resource account holds 0.40 of its 1.00: an increase of 1.10 does not fit there,
        // although the team account could hold it.
        assert_eq!(
            l.repo
                .rebound(op, upper_bound("1.50", l.price), None)
                .await
                .unwrap_err(),
            AdmitError::BudgetExceeded {
                scope: on_group.clone(),
                available: money("0.60"),
            }
        );
        // An unchanged bound locks no account and writes the same bound.
        l.repo
            .rebound(op, upper_bound("0.40", l.price), None)
            .await
            .unwrap();
        assert_eq!(l.resource_account(&on_group).await, (dec("0.40"), dec("0")));
        assert_eq!(l.reserved(ScopeKind::Team).await, dec("0.40"));

        // Once dispatched, a rebound must present the dispatch lease.
        let lease = l
            .repo
            .dispatch(&[op], InstanceId::new(Ulid::new()), &[])
            .await
            .unwrap()
            .lease;
        assert_eq!(
            l.repo
                .rebound(op, upper_bound("0.60", l.price), None)
                .await
                .unwrap_err(),
            AdmitError::Billing(BillingError::StaleGeneration {
                presented: 0,
                current: lease.generation,
            })
        );
        l.repo
            .rebound(op, upper_bound("0.60", l.price), Some(lease))
            .await
            .unwrap();
        assert_eq!(l.resource_account(&on_group).await, (dec("0.60"), dec("0")));
        assert_eq!(l.reserved(ScopeKind::Team).await, dec("0.60"));
        l.close().await;
    })
    .await;
}
