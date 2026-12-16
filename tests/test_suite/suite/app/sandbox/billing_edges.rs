//! Harness billing edges over the real ledger (design §8.23.6, §8.7.1): a reservation released
//! without a turn, a session that never held one, and a session closed or expired while a turn
//! was still running.

use litellm_app::sandbox::{SessionBilling, SessionEnd};
use litellm_domain::ids::HarnessSessionId;
use litellm_domain::sandbox::session::HarnessSessionState;
use rust_decimal::Decimal;
use ulid::Ulid;

use super::billing::{fixture, priced, stored};
use crate::infra_postgres::billing::dec;
use crate::support::bounded;

#[tokio::test]
async fn releasing_a_reservation_settles_nothing_and_frees_the_whole_bound() {
    bounded(async {
        let f = fixture(
            "sandbox_billing_release",
            Some(priced("0.01", "0.50")),
            "10.00",
        )
        .await;
        let id = HarnessSessionId::new(Ulid::new());
        let state = f.reserve(id).await;
        assert_eq!(f.reserved().await, dec("1.50"));
        f.billing.release(&f.terms, id, &state).await.unwrap();
        assert_eq!(f.reserved().await, Decimal::ZERO);
        assert_eq!(f.settled().await, Decimal::ZERO);
        f.ledger.close().await;
    })
    .await;
}

#[tokio::test]
async fn a_session_that_never_held_a_reservation_ends_without_touching_the_ledger() {
    bounded(async {
        let f = fixture(
            "sandbox_billing_unreserved_end",
            Some(priced("0.01", "0.50")),
            "10.00",
        )
        .await;
        let id = HarnessSessionId::new(Ulid::new());
        f.billing
            .settle_end(&f.terms, &stored(id, 0, 0, None), SessionEnd::Closed)
            .await
            .unwrap();
        assert_eq!(f.settled().await, Decimal::ZERO);
        assert_eq!(f.reserved().await, Decimal::ZERO);
        f.ledger.close().await;
    })
    .await;
}

#[tokio::test]
async fn closing_or_expiring_while_a_turn_runs_settles_the_evidence_up_to_the_last_heartbeat() {
    bounded(async {
        let f = fixture(
            "sandbox_billing_end_running",
            Some(priced("0.01", "0.50")),
            "10.00",
        )
        .await;
        let mut expected = Decimal::ZERO;
        for end in [SessionEnd::Closed, SessionEnd::Expired] {
            let id = HarnessSessionId::new(Ulid::new());
            let state = f.reserve(id).await;
            let started = jiff::Timestamp::now() - jiff::SignedDuration::from_secs(600);
            let mut running = stored(id, 0, 0, Some(state));
            running.status = HarnessSessionState::Running;
            running.turn_started_at = Some(started);
            running.heartbeat_at = Some(started + jiff::SignedDuration::from_secs(45));
            f.billing.settle_end(&f.terms, &running, end).await.unwrap();
            expected += dec("0.95");
            assert_eq!(f.settled().await, expected, "{end:?}");
            assert_eq!(
                f.basis(state.op).await.as_deref(),
                Some("partial_evidence"),
                "{end:?}"
            );
        }
        assert_eq!(f.reserved().await, Decimal::ZERO);
        f.ledger.close().await;
    })
    .await;
}
