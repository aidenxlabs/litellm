//! Transition-engine paths the main settlement cases do not take: an abort of nothing, an
//! unknown operation, an uncertain outcome described by an operation detail, the idempotency
//! outcomes of an audited resolution, two free-quota claims in one batch and the logs of a
//! settlement at the reservation.

use litellm_domain::billing::{BillingOpState, SettlementBasis};
use litellm_domain::cost::apply::CostLine;
use litellm_domain::cost::free_quota::FreeQuotaClaim;
use litellm_domain::cost::meter::Meter;
use litellm_domain::ids::{CredentialId, EventId, InstanceId, OperationId, OrgId, UserId};
use litellm_domain::limits::ScopeKind;
use litellm_domain::money::{Money, Quantity, UnitPrice};
use litellm_domain::resource::ResourceRef;
use litellm_domain::router::UpstreamErrorClass;
use litellm_domain::usage::detail::UsageDetail;
use litellm_domain::usage::event::ErrorClass;
use litellm_domain::usage::{SearchTier, Usage};
use litellm_infra_postgres::idempotency::PgIdempotencyRepo;
use litellm_infra_postgres::ids::to_uuid;
use litellm_ports::billing::{
    BillingError, BillingRepo, EventMeta, Lease, ReservationReason, SettleItem, SettleOutcome,
    SettlementBatch,
};
use litellm_ports::billing_ops::{AuditedResolver, ResolveOutcome, ResolveRecord, resolution_body};
use litellm_ports::idempotency::{IdemOutcome, IdempotencyKey, PendingRecords};
use litellm_ports::tenancy::{AuditActorKind, AuditEntry};
use litellm_test_suite::spans::LogCapture;
use serde_json::{Value, json};
use ulid::Ulid;

use super::{Ledger, Table, bounded, dec, llm_detail, money, monthly, settle_item, settlement};

const SEARCH: Meter = Meter::WebSearch(SearchTier::Medium);

/// A dispatched operation of a new request reserving `bound` on a team budget of 1000.
async fn dispatched(l: &Ledger, bound: &str) -> (OperationId, Lease) {
    let op = l
        .repo
        .admit(l.batch(vec![l.budget(ScopeKind::Team, monthly("1000.00"))], bound))
        .await
        .unwrap()
        .ops[0]
        .id;
    let lease = l
        .repo
        .dispatch(&[op], InstanceId::new(Ulid::new()), &[])
        .await
        .unwrap()
        .lease;
    (op, lease)
}

#[tokio::test]
async fn abort_of_no_operation_settles_nothing_and_an_unknown_operation_is_not_found() {
    bounded(async {
        let l = Ledger::open("billing_abort_nothing_and_unknown", 2).await;
        assert!(
            l.repo
                .abort_before_dispatch(&[])
                .await
                .unwrap()
                .items
                .is_empty()
        );
        let unknown = OperationId::new(Ulid::new());
        assert_eq!(
            settle_item(
                &l,
                None,
                settlement(&l, unknown, Money::ZERO, SettlementBasis::Authoritative)
            )
            .await
            .unwrap_err(),
            BillingError::NotFound(unknown)
        );
        assert_eq!(l.count(Table::SpendEvents).await, 0);
        l.close().await;
    })
    .await;
}

#[tokio::test]
async fn uncertain_outcome_of_an_operation_detail_names_its_deployment_in_the_exception_alert() {
    bounded(async {
        let l = Ledger::open("billing_uncertain_operation_detail", 2).await;
        let deployment = l.deployment().await;
        // Admitted before routing and dispatched without a route: the row names no deployment.
        let (op, lease) = dispatched(&l, "0.40").await;
        let mut item = settlement(&l, op, Money::ZERO, SettlementBasis::Unknown);
        item.usage_detail = UsageDetail::Operation {
            resource: ResourceRef::ModelGroup(l.group),
            deployment: Some(deployment),
            provider: Some("openai".to_owned()),
        };
        item.meta = EventMeta {
            error: Some(ErrorClass::Upstream(UpstreamErrorClass::Server)),
            ..EventMeta::default()
        };
        assert_eq!(
            settle_item(&l, Some(lease), item).await.unwrap(),
            SettleOutcome::Applied {
                state: BillingOpState::Uncertain,
                amount: Money::ZERO
            }
        );
        let alerts: Vec<Value> = sqlx::query_scalar!(
            r#"SELECT metadata AS "metadata!" FROM event_outbox WHERE kind = 'alert' ORDER BY created_seq"#
        )
        .fetch_all(&l.pool)
        .await
        .unwrap();
        assert_eq!(alerts.len(), 1, "{alerts:?}");
        assert_eq!(alerts[0]["alert_type"], "llm_exceptions");
        assert_eq!(alerts[0]["deployment_id"], deployment.to_string());
        assert_eq!(alerts[0]["provider"], "openai");
        assert_eq!(l.reserved(ScopeKind::Team).await, dec("0.40"));
        l.close().await;
    })
    .await;
}

/// A fresh audit record of the fixture user (each audited write needs its own id).
fn audit(l: &Ledger) -> AuditEntry {
    AuditEntry {
        id: EventId::new(Ulid::new()),
        actor_kind: AuditActorKind::User,
        actor_id: UserId::new(l.tenant.user).to_string(),
        jwt_subject: None,
    }
}

fn resolve_key(l: &Ledger, key: &str, digest: u8) -> IdempotencyKey {
    IdempotencyKey {
        principal_id: format!("user:{}", l.tenant.user),
        key: key.to_owned(),
        request_sha256: [digest; 32],
    }
}

/// Resolves `op` at 0.20 through the audited, idempotent path under `idem`.
async fn resolve_audited(
    l: &Ledger,
    op: OperationId,
    lease: Lease,
    idem: &IdempotencyKey,
) -> ResolveOutcome {
    let audit = audit(l);
    let details = json!({"verified": "0.20"});
    let record = ResolveRecord {
        idem,
        audit: &audit,
        org: OrgId::new(l.tenant.org),
        decision: "settled",
        details: &details,
    };
    l.repo
        .resolve_audited(
            op,
            lease,
            Some(money("0.20")),
            json!({"invoice": "inv-9"}),
            UserId::new(l.tenant.user),
            &record,
        )
        .await
        .unwrap()
}

#[tokio::test]
async fn audited_resolution_replays_refuses_mismatch_waits_in_progress_and_keeps_a_final_result() {
    bounded(async {
        let l = Ledger::open("billing_resolve_audited_idempotency", 2).await;
        let deployment = l.deployment().await;
        let mut batch = l.batch(vec![l.budget(ScopeKind::Team, monthly("1.00"))], "0.50");
        batch.ops[0].deployment = Some(deployment);
        let op = l.repo.admit(batch).await.unwrap().ops[0].id;
        let dispatch_lease = l
            .repo
            .dispatch(&[op], InstanceId::new(Ulid::new()), &[])
            .await
            .unwrap()
            .lease;
        let mut unknown = settlement(&l, op, Money::ZERO, SettlementBasis::Unknown);
        unknown.usage_detail = llm_detail(&l, deployment, Usage::default());
        settle_item(&l, Some(dispatch_lease), unknown)
            .await
            .unwrap();
        let lease = l
            .repo
            .take_over(op, InstanceId::new(Ulid::new()), &l.worker_facts(op).await)
            .await
            .unwrap();
        let settled = SettleOutcome::Applied {
            state: BillingOpState::Settled,
            amount: money("0.20"),
        };

        let first = resolve_key(&l, "resolve-1", 1);
        let ResolveOutcome::Done { outcome, body } = resolve_audited(&l, op, lease, &first).await
        else {
            panic!("the first resolution is done");
        };
        assert_eq!(outcome, settled);
        // The same request again answers what the first one answered, and settles nothing.
        assert_eq!(
            resolve_audited(&l, op, lease, &first).await,
            ResolveOutcome::Replay { body }
        );
        // The same key with another request.
        assert_eq!(
            resolve_audited(&l, op, lease, &resolve_key(&l, "resolve-1", 2)).await,
            ResolveOutcome::Mismatch
        );
        // A key whose request has not finished.
        let pending = resolve_key(&l, "resolve-pending", 3);
        assert_eq!(
            PgIdempotencyRepo::new(&l.pools)
                .hold(&pending)
                .await
                .unwrap(),
            IdemOutcome::Fresh
        );
        assert_eq!(
            resolve_audited(&l, op, lease, &pending).await,
            ResolveOutcome::InProgress
        );
        // A new request on the settled operation keeps its result (M2).
        assert_eq!(
            resolve_audited(&l, op, lease, &resolve_key(&l, "resolve-2", 4)).await,
            ResolveOutcome::Done {
                outcome: SettleOutcome::Existing {
                    state: BillingOpState::Settled,
                    amount: Some(money("0.20")),
                },
                body: resolution_body(op, "settled", BillingOpState::Settled, Some(money("0.20"))),
            }
        );
        assert_eq!(l.count(Table::SpendEvents).await, 1);
        let accounts = l
            .accounts(ScopeKind::Team, &l.scope(ScopeKind::Team).id)
            .await;
        assert_eq!((accounts[0].1, accounts[0].2), (dec("0"), dec("0.20")));
        l.close().await;
    })
    .await;
}

async fn credential(l: &Ledger) -> CredentialId {
    let id = Ulid::new();
    sqlx::query!(
        "INSERT INTO credentials (id, name, credential_kind, ciphertext, wrapped_dek, kek_id)
         VALUES ($1, $2, 'api_key', '\\x00'::bytea, '\\x00'::bytea, 'kek-test')",
        to_uuid(id),
        format!("cred-{id}")
    )
    .execute(&l.pool)
    .await
    .unwrap();
    CredentialId::new(id)
}

async fn used(l: &Ledger, credential: CredentialId) -> Vec<i64> {
    sqlx::query_scalar!(
        r#"SELECT used FROM free_quota_counters WHERE credential_id = $1 ORDER BY period_start"#,
        to_uuid(credential.ulid())
    )
    .fetch_all(&l.pool)
    .await
    .unwrap()
}

/// A settlement of `op` whose only priced line is `claim.units` searches at 1.00 each.
fn searched(l: &Ledger, op: OperationId, claim: FreeQuotaClaim) -> SettleItem {
    let quantity = Quantity::from_u64(claim.units);
    let unit_price = UnitPrice::new(dec("1.00")).unwrap();
    let amount = unit_price.times(quantity).unwrap();
    let mut item = settlement(l, op, amount, SettlementBasis::Authoritative);
    item.cost.lines = vec![CostLine {
        meter: SEARCH,
        quantity,
        unit_price,
        amount,
    }];
    item.free_quota = Some(claim);
    item
}

#[tokio::test]
async fn two_free_quota_claims_in_one_batch_each_count_on_their_own_credential() {
    bounded(async {
        let l = Ledger::open("billing_two_free_quota_claims", 2).await;
        let credentials = [credential(&l).await, credential(&l).await];
        let mut ops = Vec::new();
        for _ in credentials {
            ops.push(
                l.repo
                    .admit(l.batch(vec![l.budget(ScopeKind::Team, monthly("1000.00"))], "5.00"))
                    .await
                    .unwrap()
                    .ops[0]
                    .id,
            );
        }
        let lease = l
            .repo
            .dispatch(&ops, InstanceId::new(Ulid::new()), &[])
            .await
            .unwrap()
            .lease;
        let claim = |credential: CredentialId| FreeQuotaClaim {
            credential,
            group: "grounding".to_owned(),
            period_start: "2026-11-01T00:00:00Z".parse().unwrap(),
            allowance: 5,
            units: 2,
            meter: SEARCH,
        };
        // Listed in reverse credential order: the counters are locked in key order regardless.
        let items = vec![
            searched(&l, ops[1], claim(credentials[1])),
            searched(&l, ops[0], claim(credentials[0])),
        ];
        let settled = l
            .repo
            .settle(SettlementBatch {
                effects: Vec::new(),
                release: Vec::new(),
                lease: Some(lease),
                items,
            })
            .await
            .unwrap();
        assert_eq!(settled.items.len(), 2);
        for item in &settled.items {
            assert_eq!(
                item.outcome,
                SettleOutcome::Applied {
                    state: BillingOpState::Settled,
                    amount: Money::ZERO
                }
            );
        }
        for credential in credentials {
            assert_eq!(used(&l, credential).await, vec![2]);
        }
        l.close().await;
    })
    .await;
}

#[tokio::test]
async fn settlement_at_the_reservation_logs_the_reported_amount_and_refuses_a_zero_reservation() {
    bounded(async {
        let logs = LogCapture::install();
        let l = Ledger::open("billing_reservation_settlement_logs", 2).await;
        let at_reservation = |op: OperationId| SettleItem {
            settle_at_reservation: Some(ReservationReason::UnreadableUsage),
            ..settlement(&l, op, money("0.10"), SettlementBasis::Authoritative)
        };

        let (zero, zero_lease) = dispatched(&l, "0").await;
        assert_eq!(
            settle_item(&l, Some(zero_lease), at_reservation(zero))
                .await
                .unwrap_err(),
            BillingError::InvalidBatch(
                "an operation reserved at zero cannot settle at its reservation"
            )
        );
        assert_eq!(l.state(zero).await, "dispatched");

        let (op, lease) = dispatched(&l, "0.40").await;
        assert_eq!(
            settle_item(&l, Some(lease), at_reservation(op))
                .await
                .unwrap(),
            SettleOutcome::Applied {
                state: BillingOpState::Settled,
                amount: money("0.40")
            }
        );
        let text = logs.text();
        assert!(
            text.contains("settlement_at_zero_reservation_refused"),
            "{text}"
        );
        assert!(text.contains("settlement_at_reservation"), "{text}");
        assert!(text.contains("reserved=0.40"), "{text}");
        assert!(text.contains("reported=0.10"), "{text}");
        l.close().await;
    })
    .await;
}
