//! The ticket's routing record and its fail-closed settlement (ruling 232, audit B4): an
//! operation admitted before routing gets the routed deployment written at its dispatch (a key
//! the ticket never admitted is skipped, and cannot be rebound), and a settlement at the
//! reservation of an operation reserved at zero turns to the `Unknown` basis with an ERROR
//! instead of being billed 0.

use litellm_app::admission::{AdmissionFailure, AdmissionShape};
use litellm_domain::cost::bound::Unboundable;
use litellm_domain::money::Money;
use litellm_infra_postgres::ids::to_uuid;
use litellm_ports::billing::{OperationKey, ReservationReason};

use super::e2e::{Setup, Stack};
use crate::support::{bounded, capture_logs, logged_times};

/// `(state, settlement_basis)` of every operation whose row names the stack's deployment.
async fn on_deployment(s: &Stack) -> Vec<(String, Option<String>)> {
    sqlx::query!(
        "SELECT state, settlement_basis FROM billing_operations WHERE deployment_id = $1",
        to_uuid(s.deployment.ulid())
    )
    .fetch_all(&s.fx.h.pool)
    .await
    .unwrap()
    .into_iter()
    .map(|row| (row.state, row.settlement_basis))
    .collect()
}

#[tokio::test]
async fn a_zero_reserved_operation_routed_after_admission_is_dispatched_on_its_deployment_and_settles_uncertain()
 {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    bounded(async {
        let s = Stack::open("adm_ticket_routed_zero", Setup::default()).await;
        let p = s.principal().await;
        let mut plan = s.plan(None);
        plan.deployment = None;
        plan.provider = None;
        plan.unboundable = Some(Unboundable {
            unit: "output_text",
            reason: "output_cap_not_enforced",
        });
        plan.ops[0].bound.amount = Money::ZERO;
        let key = plan.ops[0].key;
        let bound = plan.ops[0].bound.clone();
        let mut t = s
            .service
            .admit(&p, AdmissionShape::CALL, plan)
            .await
            .unwrap();
        assert!(
            t.admit_effects().is_empty(),
            "the plan carried no admit effects"
        );
        assert!(
            on_deployment(&s).await.is_empty(),
            "admitted before routing: the row names no deployment"
        );
        let stranger = OperationKey {
            part_index: 7,
            ..key
        };
        let rebound = s.service.rebound(&p, &mut t, &stranger, bound).await;
        assert!(
            matches!(rebound, Err(AdmissionFailure::InvalidPlan(_))),
            "a key the ticket never admitted cannot be rebound: {rebound:?}"
        );
        t.route(&[stranger, key], s.deployment, "openai");
        s.service.dispatch(&mut t, &[key]).await.unwrap();
        assert_eq!(
            on_deployment(&s).await,
            vec![("dispatched".to_owned(), None)],
            "the dispatch wrote the routed deployment; the stranger key routed nothing"
        );
        let op = t.operation(&key).unwrap();
        let mut item = s.item(op, "0");
        item.settle_at_reservation = Some(ReservationReason::UnreadableUsage);
        let (logs, _guard) = capture_logs();
        s.service.settle(t, vec![item], 0).await.unwrap();
        logged_times(&logs, "settlement_unpriced_on_zero_reservation", 1).await;
        assert_eq!(s.state(op).await, "uncertain");
        s.close().await;
    })
    .await;
}
