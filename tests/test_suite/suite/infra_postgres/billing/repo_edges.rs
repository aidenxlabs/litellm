//! The repository calls outside the transition engine: its `Debug` form, dispatch of nothing or
//! of an unknown operation, the read-back after an unconfirmed dispatch, a contract-pause clear
//! under a reused idempotency key, the reason bounds of an adjustment and the billing scope of a
//! request (`BillingScopes`).

use jiff::civil::Date;
use litellm_domain::ids::{ApiKeyId, EndUserId, InstanceId, OperationId, RequestId, UserId};
use litellm_domain::limits::account::AccountKey;
use litellm_domain::limits::{BudgetPeriod, ScopeKind};
use litellm_ports::billing::{BillingError, BillingRepo, BillingScopes};
use litellm_ports::idempotency::IdempotencyKey;
use ulid::Ulid;

use super::{Ledger, bounded, money, monthly};

/// A reserved operation of a new request of the fixture tenant.
async fn reserved(l: &Ledger) -> OperationId {
    l.repo
        .admit(l.batch(vec![l.budget(ScopeKind::Team, monthly("10.00"))], "0.10"))
        .await
        .unwrap()
        .ops[0]
        .id
}

#[tokio::test]
async fn repository_debug_names_its_settings_only() {
    bounded(async {
        let l = Ledger::open("billing_repo_debug", 2).await;
        let shown = format!("{:?}", l.repo);
        assert!(shown.starts_with("PgBillingRepo"), "{shown}");
        assert!(shown.contains("lease_ttl"), "{shown}");
        assert!(shown.contains(".."), "{shown}");
        l.close().await;
    })
    .await;
}

#[tokio::test]
async fn dispatch_of_nothing_or_of_an_unknown_operation_is_refused() {
    bounded(async {
        let l = Ledger::open("billing_dispatch_refusals", 2).await;
        let owner = InstanceId::new(Ulid::new());
        assert_eq!(
            l.repo.dispatch(&[], owner, &[]).await.unwrap_err(),
            BillingError::InvalidTransition {
                from: "none",
                event: "dispatch",
            }
        );
        let unknown = OperationId::new(Ulid::new());
        let op = reserved(&l).await;
        assert_eq!(
            l.repo
                .dispatch(&[op, unknown], owner, &[])
                .await
                .unwrap_err(),
            BillingError::NotFound(unknown)
        );
        // The batch rolled back as a whole.
        assert_eq!(l.state(op).await, "reserved");
        l.close().await;
    })
    .await;
}

#[tokio::test]
async fn dispatch_read_back_refuses_unknown_foreign_and_mixed_operations() {
    bounded(async {
        let l = Ledger::open("billing_dispatch_read_back_refusals", 2).await;
        let owner = InstanceId::new(Ulid::new());
        let unknown = OperationId::new(Ulid::new());
        assert_eq!(
            l.repo
                .dispatch_read_back(&[unknown], owner)
                .await
                .unwrap_err(),
            BillingError::NotFound(unknown)
        );

        let dispatched = reserved(&l).await;
        let still_reserved = reserved(&l).await;
        let lease = l
            .repo
            .dispatch(&[dispatched], owner, &[])
            .await
            .unwrap()
            .lease;
        // Read back by another instance: the operation is held under a lease that is not its own.
        assert_eq!(
            l.repo
                .dispatch_read_back(&[dispatched], InstanceId::new(Ulid::new()))
                .await
                .unwrap_err(),
            BillingError::InvalidTransition {
                from: "dispatched",
                event: "dispatch",
            }
        );
        // One operation under the owner's lease, one still reserved: not one dispatch.
        assert_eq!(
            l.repo
                .dispatch_read_back(&[dispatched, still_reserved], owner)
                .await
                .unwrap_err(),
            BillingError::InvalidTransition {
                from: "reserved",
                event: "dispatch",
            }
        );
        let read = l
            .repo
            .dispatch_read_back(&[dispatched], owner)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(read.lease, lease);
        l.close().await;
    })
    .await;
}

#[tokio::test]
async fn contract_pause_clear_with_a_reused_key_and_another_request_is_a_mismatch() {
    bounded(async {
        let l = Ledger::open("billing_contract_pause_idem_mismatch", 2).await;
        let deployment = l.deployment().await;
        let actor = UserId::new(l.tenant.user);
        let first = IdempotencyKey {
            principal_id: format!("user:{}", l.tenant.user),
            key: "clear-pause-1".to_owned(),
            request_sha256: [1; 32],
        };
        let other = IdempotencyKey {
            request_sha256: [2; 32],
            ..first.clone()
        };
        l.repo
            .clear_contract_pause(deployment, actor, Some(&first))
            .await
            .unwrap();
        assert_eq!(
            l.repo
                .clear_contract_pause(deployment, actor, Some(&other))
                .await
                .unwrap_err(),
            BillingError::IdempotencyMismatch
        );
        l.repo
            .clear_contract_pause(deployment, actor, Some(&first))
            .await
            .unwrap();
        l.close().await;
    })
    .await;
}

#[tokio::test]
async fn adjustment_reason_must_have_one_to_a_thousand_characters() {
    bounded(async {
        let l = Ledger::open("billing_adjust_reason_bounds", 2).await;
        let account = || AccountKey {
            scope: l.scope(ScopeKind::Team),
            period: BudgetPeriod::Month,
            period_start: Date::constant(2026, 12, 1),
        };
        let actor = UserId::new(l.tenant.user);
        for reason in [String::new(), "x".repeat(1001)] {
            assert_eq!(
                l.repo
                    .adjust_budget(account(), money("1.00"), reason, actor, None)
                    .await
                    .unwrap_err(),
                BillingError::InvalidBatch("an adjustment reason has 1 to 1000 characters")
            );
        }
        l.close().await;
    })
    .await;
}

#[tokio::test]
async fn billing_scope_of_a_request_follows_its_key_and_end_user_attribution() {
    bounded(async {
        let l = Ledger::open("billing_scope_of_attribution", 2).await;
        let budgets = || vec![l.budget(ScopeKind::Team, monthly("10.00"))];

        // No key: a scope without key limits.
        let mut keyless = l.batch(budgets(), "0.10");
        keyless.attribution.key = None;
        let request = keyless.request_id;
        l.repo.admit(keyless).await.unwrap();
        let scope = l.repo.scope_of(request).await.unwrap().unwrap();
        assert_eq!(scope.key, None);
        assert_eq!(scope.key_limits, None);
        assert_eq!(scope.org.ulid(), l.tenant.org);
        assert_eq!(scope.team.ulid(), l.tenant.team);

        // A key the ledger cannot read the limits of: no scope.
        let mut unknown_key = l.batch(budgets(), "0.10");
        unknown_key.attribution.key = Some(ApiKeyId::new(Ulid::new()));
        let request = unknown_key.request_id;
        l.repo.admit(unknown_key).await.unwrap();
        assert_eq!(l.repo.scope_of(request).await.unwrap(), None);

        // An end user whose row cannot be read: no scope.
        let mut unknown_end_user = l.batch(budgets(), "0.10");
        unknown_end_user.attribution.end_user = Some(EndUserId::new(Ulid::new()));
        let request = unknown_end_user.request_id;
        l.repo.admit(unknown_end_user).await.unwrap();
        assert_eq!(l.repo.scope_of(request).await.unwrap(), None);

        // A request never admitted.
        assert_eq!(
            l.repo
                .scope_of(RequestId::from_ulid(Ulid::new()))
                .await
                .unwrap(),
            None
        );
        l.close().await;
    })
    .await;
}
