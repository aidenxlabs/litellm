//! Harness billing (plan P9 Task 22, design §8.23.6, §8.7.1) over the real ledger: the session's
//! reservation, the settlement of each reported turn, and how a session that ends settles. The
//! only stand-ins are the price source and the price version, which are the catalog's job.

use std::collections::BTreeMap;
use std::sync::Arc;

use litellm_app::SystemClock;
use litellm_app::auth::Credentials;
use litellm_app::sandbox::{
    BillingScope, ExecutionCharge, ExecutionScope, PriceVersionSource, SandboxBilling,
    SandboxBillingError, SandboxTerms, SessionBilling, SessionEnd, TurnReport, TurnSettlement,
};
use litellm_domain::admission::models::ModelGroupKind;
use litellm_domain::cost::backfill::parse_model_prices;
use litellm_domain::cost::catalog::{Capabilities, CatalogEntry};
use litellm_domain::cost::price::Markup;
use litellm_domain::cost::version::PriceVersion;
use litellm_domain::ids::{HarnessSessionId, OperationId, RequestId, SandboxProfileId};
use litellm_domain::limits::ScopeKind;
use litellm_domain::sandbox::harness::Harness;
use litellm_domain::sandbox::profile::{SandboxPrice, price_entry_name};
use litellm_domain::sandbox::session::HarnessSessionState;
use litellm_domain::usage::ServiceUnit;
use litellm_domain::usage::detail::UsageDetail;
use litellm_infra_postgres::billing::PgBillingRepo;
use litellm_infra_postgres::ids::to_uuid;
use litellm_ports::platform::{SessionBillingState, StoredHarnessSession};
use litellm_ports::provider::{PriceLookup, ProviderId};
use rust_decimal::Decimal;
use serde_json::json;
use ulid::Ulid;

use crate::app::admission::e2e::{Setup, logged_cost, logged_request};
use crate::app::inference::rig::{Rig, STUB, chat, closed_base, offset_from_now};
use crate::app::sandbox::session::claude_code_session;
use crate::infra_postgres::billing::{Ledger, Table, dec, monthly};
use crate::support::bounded;

const MAX_SECONDS: u32 = 100;

struct Prices(BTreeMap<String, Arc<CatalogEntry>>);

impl PriceLookup for Prices {
    fn model(
        &self,
        _: &PriceVersion,
        provider: &ProviderId,
        model: &str,
    ) -> Option<Arc<CatalogEntry>> {
        if provider.0 != "sandbox_profile" {
            return None;
        }
        self.0.get(model).cloned()
    }
}

struct Version(PriceVersion);

impl PriceVersionSource for Version {
    fn current(&self) -> Option<PriceVersion> {
        Some(self.0)
    }
}

fn entry(profile: SandboxProfileId, price: &SandboxPrice) -> Arc<CatalogEntry> {
    let content = json!({"model_price_overrides": {
        price_entry_name(profile): price.override_entry().unwrap()
    }});
    let parsed = parse_model_prices(&content).unwrap();
    let lowered = parsed
        .prices
        .lookup("sandbox_profile", &profile.to_string())
        .unwrap()
        .clone();
    Arc::new(CatalogEntry {
        lowered,
        capabilities: Capabilities::default(),
    })
}

pub(crate) struct Fixture {
    pub(crate) ledger: Ledger,
    pub(crate) billing: SandboxBilling<PgBillingRepo, SystemClock>,
    pub(crate) profile: SandboxProfileId,
    pub(crate) terms: SandboxTerms,
    scope: BillingScope,
}

pub(crate) fn priced(per_second: &str, per_session: &str) -> SandboxPrice {
    SandboxPrice {
        per_second: dec(per_second),
        per_session: dec(per_session),
    }
}

pub(crate) fn billing_for(
    ledger: &Ledger,
    profile: SandboxProfileId,
    price: Option<&SandboxPrice>,
) -> SandboxBilling<PgBillingRepo, SystemClock> {
    let entries = price
        .map(|price| (profile.to_string(), entry(profile, price)))
        .into_iter()
        .collect();
    SandboxBilling::new(
        ledger.repo.clone(),
        Arc::new(Prices(entries)),
        Arc::new(Version(ledger.price)),
        SystemClock,
    )
}

pub(crate) async fn fixture(case: &str, price: Option<SandboxPrice>, hard: &str) -> Fixture {
    let ledger = Ledger::open(case, 2).await;
    let profile = SandboxProfileId::new(Ulid::new());
    let billing = billing_for(&ledger, profile, price.as_ref());
    let scope = BillingScope {
        attribution: ledger.attribution(ledger.tenant),
        budgets: vec![ledger.budget(ScopeKind::Team, monthly(hard))],
    };
    Fixture {
        ledger,
        billing,
        profile,
        terms: SandboxTerms {
            profile,
            max_session_seconds: MAX_SECONDS,
        },
        scope,
    }
}

pub(crate) fn stored(
    id: HarnessSessionId,
    turns: u32,
    seconds: u64,
    billing: Option<SessionBillingState>,
) -> StoredHarnessSession {
    let now = jiff::Timestamp::now();
    StoredHarnessSession {
        id,
        org: litellm_domain::ids::OrgId::new(Ulid::new()),
        team: litellm_domain::ids::TeamId::new(Ulid::new()),
        owner_principal: "user:test".to_owned(),
        parent_key: None,
        session_key: None,
        harness: Harness::ClaudeCode,
        profile: SandboxProfileId::new(Ulid::new()),
        status: HarnessSessionState::Idle,
        native_session_id: None,
        runner_id: None,
        workspace_ref: None,
        created_at: now,
        expires_at: now,
        last_turn_at: None,
        heartbeat_at: None,
        turn_started_at: None,
        max_session_seconds: MAX_SECONDS,
        billed_turns: turns,
        billed_seconds: seconds,
        billing,
    }
}

fn report(turn: u32, seconds: u64) -> TurnReport {
    TurnReport {
        turn,
        seconds,
        runner_instance: "runner-1".to_owned(),
        interrupted: false,
    }
}

impl Fixture {
    pub(crate) async fn reserve(&self, session: HarnessSessionId) -> SessionBillingState {
        self.billing
            .reserve(&self.scope, &self.terms, session)
            .await
            .unwrap()
    }

    pub(crate) async fn settled(&self) -> Decimal {
        let scope = self.ledger.scope(ScopeKind::Team);
        let accounts = self.ledger.accounts(ScopeKind::Team, &scope.id).await;
        accounts.first().map_or(Decimal::ZERO, |account| account.2)
    }

    pub(crate) async fn reserved(&self) -> Decimal {
        let scope = self.ledger.scope(ScopeKind::Team);
        let accounts = self.ledger.accounts(ScopeKind::Team, &scope.id).await;
        accounts.first().map_or(Decimal::ZERO, |account| account.1)
    }

    async fn parts(&self) -> Vec<(i64, String)> {
        sqlx::query!(r#"SELECT part_index, state FROM billing_operations ORDER BY part_index"#)
            .fetch_all(&self.ledger.pool)
            .await
            .unwrap()
            .into_iter()
            .map(|row| (row.part_index, row.state))
            .collect()
    }

    pub(crate) async fn basis(&self, op: OperationId) -> Option<String> {
        sqlx::query_scalar!(
            "SELECT settlement_basis FROM billing_operations WHERE id = $1",
            to_uuid(op.ulid())
        )
        .fetch_one(&self.ledger.pool)
        .await
        .unwrap()
    }

    async fn turn(
        &self,
        session: &StoredHarnessSession,
        turn: u32,
        seconds: u64,
    ) -> TurnSettlement {
        self.billing
            .settle_turn(&self.scope, &self.terms, session, &report(turn, seconds))
            .await
            .unwrap()
    }
}

fn next_of(settlement: TurnSettlement) -> SessionBillingState {
    match settlement {
        TurnSettlement::Settled { next, .. } => next.expect("the turn arms the next operation"),
        TurnSettlement::Duplicate => panic!("not a duplicate"),
    }
}

#[tokio::test]
async fn create_reserves_the_session_upper_bound_and_denies_when_the_hard_budget_is_short() {
    bounded(async {
        let f = fixture(
            "sandbox_billing_reserve",
            Some(priced("0.01", "0.50")),
            "10.00",
        )
        .await;
        f.reserve(HarnessSessionId::new(Ulid::new())).await;
        assert_eq!(f.reserved().await, dec("1.50"));
        f.ledger.close().await;

        let short = fixture(
            "sandbox_billing_short",
            Some(priced("0.01", "0.50")),
            "1.00",
        )
        .await;
        let refused = short
            .billing
            .reserve(
                &short.scope,
                &short.terms,
                HarnessSessionId::new(Ulid::new()),
            )
            .await
            .unwrap_err();
        assert_eq!(refused, SandboxBillingError::BudgetExceeded);
        assert_eq!(short.ledger.count(Table::Operations).await, 0);
        short.ledger.close().await;
    })
    .await;
}

#[tokio::test]
async fn a_profile_without_a_price_is_refused_before_anything_is_reserved() {
    bounded(async {
        let f = fixture("sandbox_billing_unpriced_refused", None, "10.00").await;
        let refused = f
            .billing
            .reserve(&f.scope, &f.terms, HarnessSessionId::new(Ulid::new()))
            .await
            .unwrap_err();
        assert!(
            matches!(refused, SandboxBillingError::Unpriced(_)),
            "{refused:?}"
        );
        assert_eq!(f.ledger.count(Table::Operations).await, 0);
        f.ledger.close().await;
    })
    .await;
}

#[tokio::test]
async fn each_turn_settles_actual_seconds_with_an_incrementing_part_index() {
    bounded(async {
        let f = fixture(
            "sandbox_billing_turns",
            Some(priced("0.01", "0.50")),
            "10.00",
        )
        .await;
        let id = HarnessSessionId::new(Ulid::new());
        let state = f.reserve(id).await;

        let first = f.turn(&stored(id, 0, 0, Some(state)), 0, 30).await;
        let state = next_of(first);
        assert_eq!(f.settled().await, dec("0.80"));
        assert_eq!(f.reserved().await, dec("0.70"));

        next_of(f.turn(&stored(id, 1, 30, Some(state)), 1, 40).await);
        assert_eq!(f.settled().await, dec("1.20"));
        assert_eq!(f.reserved().await, dec("0.30"));
        assert_eq!(
            f.parts().await,
            vec![
                (0, "settled".to_owned()),
                (1, "settled".to_owned()),
                (2, "dispatched".to_owned())
            ]
        );
        f.ledger.close().await;
    })
    .await;
}

#[tokio::test]
async fn runner_report_above_the_remaining_reservation_is_clamped() {
    bounded(async {
        let f = fixture(
            "sandbox_billing_clamp",
            Some(priced("0.01", "0.50")),
            "10.00",
        )
        .await;
        let id = HarnessSessionId::new(Ulid::new());
        let state = f.reserve(id).await;
        let settled = f.turn(&stored(id, 0, 0, Some(state)), 0, 150).await;
        assert_eq!(
            settled,
            TurnSettlement::Settled {
                charged_seconds: 100,
                clamped: true,
                next: None,
                budget_exhausted: false,
            }
        );
        assert_eq!(f.settled().await, dec("1.50"));
        assert_eq!(f.reserved().await, Decimal::ZERO);
        f.ledger.close().await;
    })
    .await;
}

#[tokio::test]
async fn a_report_beyond_what_earlier_turns_left_is_clamped_to_the_rest() {
    bounded(async {
        let f = fixture(
            "sandbox_billing_clamp_rest",
            Some(priced("0.01", "0.50")),
            "10.00",
        )
        .await;
        let id = HarnessSessionId::new(Ulid::new());
        let state = f.reserve(id).await;
        let state = next_of(f.turn(&stored(id, 0, 0, Some(state)), 0, 90).await);
        let settled = f.turn(&stored(id, 1, 90, Some(state)), 1, 60).await;
        assert!(
            matches!(
                settled,
                TurnSettlement::Settled {
                    charged_seconds: 10,
                    clamped: true,
                    ..
                }
            ),
            "{settled:?}"
        );
        assert_eq!(f.settled().await, dec("1.50"));
        f.ledger.close().await;
    })
    .await;
}

#[tokio::test]
async fn lost_runner_settles_partial_evidence_up_to_the_last_heartbeat() {
    bounded(async {
        let f = fixture(
            "sandbox_billing_lost",
            Some(priced("0.01", "0.50")),
            "10.00",
        )
        .await;
        let id = HarnessSessionId::new(Ulid::new());
        let state = f.reserve(id).await;
        let started = jiff::Timestamp::now() - jiff::SignedDuration::from_secs(600);
        let mut running = stored(id, 0, 0, Some(state));
        running.status = HarnessSessionState::Running;
        running.turn_started_at = Some(started);
        running.heartbeat_at = Some(started + jiff::SignedDuration::from_secs(45));
        f.billing
            .settle_end(&f.terms, &running, SessionEnd::Lost)
            .await
            .unwrap();
        assert_eq!(f.settled().await, dec("0.95"));
        assert_eq!(f.reserved().await, Decimal::ZERO);
        assert_eq!(f.basis(state.op).await.as_deref(), Some("partial_evidence"));
        f.ledger.close().await;
    })
    .await;
}

#[tokio::test]
async fn an_explicit_zero_price_settles_zero_cost_but_records_the_metered_units() {
    bounded(async {
        let f = fixture("sandbox_billing_free", Some(priced("0", "0")), "10.00").await;
        let id = HarnessSessionId::new(Ulid::new());
        let state = f.reserve(id).await;
        f.turn(&stored(id, 0, 0, Some(state)), 0, 30).await;
        assert_eq!(f.settled().await, Decimal::ZERO);
        let detail = sqlx::query_scalar!(
            "SELECT detail FROM spend_events WHERE operation_id = $1",
            to_uuid(state.op.ulid())
        )
        .fetch_one(&f.ledger.pool)
        .await
        .unwrap();
        let detail: UsageDetail = serde_json::from_value(detail).unwrap();
        let service = &detail.usage().unwrap().service;
        assert_eq!(
            service.get(&ServiceUnit::SandboxSeconds).map(|q| q.value()),
            Some(dec("30"))
        );
        assert_eq!(
            service
                .get(&ServiceUnit::SandboxSessions)
                .map(|q| q.value()),
            Some(dec("1"))
        );
        f.ledger.close().await;
    })
    .await;
}

#[tokio::test]
async fn closing_a_session_releases_the_unused_reservation() {
    bounded(async {
        let f = fixture(
            "sandbox_billing_close",
            Some(priced("0.01", "0.50")),
            "10.00",
        )
        .await;
        let id = HarnessSessionId::new(Ulid::new());
        let state = f.reserve(id).await;
        let state = next_of(f.turn(&stored(id, 0, 0, Some(state)), 0, 30).await);
        assert_eq!(f.reserved().await, dec("0.70"));
        f.billing
            .settle_end(
                &f.terms,
                &stored(id, 1, 30, Some(state)),
                SessionEnd::Closed,
            )
            .await
            .unwrap();
        assert_eq!(f.reserved().await, Decimal::ZERO);
        assert_eq!(f.settled().await, dec("0.80"));
        f.ledger.close().await;
    })
    .await;
}

#[tokio::test]
async fn session_without_any_turn_settles_only_the_session_price() {
    bounded(async {
        let f = fixture(
            "sandbox_billing_no_turn",
            Some(priced("0.01", "0.50")),
            "10.00",
        )
        .await;
        let id = HarnessSessionId::new(Ulid::new());
        let state = f.reserve(id).await;
        f.billing
            .settle_end(
                &f.terms,
                &stored(id, 0, 0, Some(state)),
                SessionEnd::Expired,
            )
            .await
            .unwrap();
        assert_eq!(f.settled().await, dec("0.50"));
        assert_eq!(f.reserved().await, Decimal::ZERO);
        f.ledger.close().await;
    })
    .await;
}

#[tokio::test]
async fn duplicate_turn_report_is_idempotent() {
    bounded(async {
        let f = fixture(
            "sandbox_billing_duplicate",
            Some(priced("0.01", "0.50")),
            "10.00",
        )
        .await;
        let id = HarnessSessionId::new(Ulid::new());
        let state = f.reserve(id).await;
        let before = stored(id, 0, 0, Some(state));
        let first = next_of(f.turn(&before, 0, 30).await);

        let after = stored(id, 1, 30, Some(first));
        assert_eq!(f.turn(&after, 0, 30).await, TurnSettlement::Duplicate);

        let replay = next_of(f.turn(&before, 0, 30).await);
        assert_eq!(replay.op, first.op);
        assert_eq!(f.settled().await, dec("0.80"));
        assert_eq!(f.reserved().await, dec("0.70"));
        assert_eq!(f.parts().await.len(), 2);
        f.ledger.close().await;
    })
    .await;
}

#[tokio::test]
async fn a_report_for_a_turn_not_yet_due_is_refused() {
    bounded(async {
        let f = fixture(
            "sandbox_billing_order",
            Some(priced("0.01", "0.50")),
            "10.00",
        )
        .await;
        let id = HarnessSessionId::new(Ulid::new());
        let state = f.reserve(id).await;
        let refused = f
            .billing
            .settle_turn(
                &f.scope,
                &f.terms,
                &stored(id, 0, 0, Some(state)),
                &report(2, 10),
            )
            .await
            .unwrap_err();
        assert_eq!(
            refused,
            SandboxBillingError::OutOfOrder {
                expected: 0,
                got: 2
            }
        );
        assert_eq!(f.settled().await, Decimal::ZERO);
        f.ledger.close().await;
    })
    .await;
}

#[tokio::test]
async fn the_next_turn_that_the_hard_budget_cannot_hold_ends_the_budget_not_the_ledger() {
    bounded(async {
        let f = fixture(
            "sandbox_billing_exhausted",
            Some(priced("0.01", "0.50")),
            "1.60",
        )
        .await;
        let id = HarnessSessionId::new(Ulid::new());
        let state = f.reserve(id).await;
        sqlx::query!(
            "UPDATE budget_accounts SET settled = settled + 0.90 WHERE scope_kind = 'team'"
        )
        .execute(&f.ledger.pool)
        .await
        .unwrap();
        let settled = f.turn(&stored(id, 0, 0, Some(state)), 0, 30).await;
        assert!(
            matches!(
                settled,
                TurnSettlement::Settled {
                    charged_seconds: 30,
                    next: None,
                    budget_exhausted: true,
                    ..
                }
            ),
            "{settled:?}"
        );
        assert_eq!(f.settled().await, dec("1.70"));
        f.ledger.close().await;
    })
    .await;
}

#[tokio::test]
async fn the_reservation_is_renewed_by_any_instance_and_only_for_its_own_session() {
    bounded(async {
        let f = fixture(
            "sandbox_billing_renew",
            Some(priced("0.01", "0.50")),
            "10.00",
        )
        .await;
        let id = HarnessSessionId::new(Ulid::new());
        let state = f.reserve(id).await;
        let other_instance = billing_for(&f.ledger, f.profile, Some(&priced("0.01", "0.50")));
        assert_eq!(other_instance.renew(&[(id, state.op)]).await, 1);
        assert_eq!(
            other_instance
                .renew(&[(HarnessSessionId::new(Ulid::new()), state.op)])
                .await,
            0
        );
        f.ledger.close().await;
    })
    .await;
}

/// A price source that lays a margin of 100% over the profile's rates for the calls priced at an
/// instant inside `window` (start, optional end), and prices every other instant, and the lookup
/// that names no instant, at the plain rates.
struct Margined {
    base: Prices,
    window: (jiff::Timestamp, Option<jiff::Timestamp>),
}

impl PriceLookup for Margined {
    fn model(
        &self,
        version: &PriceVersion,
        provider: &ProviderId,
        model: &str,
    ) -> Option<Arc<CatalogEntry>> {
        self.base.model(version, provider, model)
    }

    fn model_at(
        &self,
        version: &PriceVersion,
        provider: &ProviderId,
        model: &str,
        at: jiff::Timestamp,
    ) -> Option<Arc<CatalogEntry>> {
        let plain = self.model(version, provider, model)?;
        let (from, to) = self.window;
        if from <= at && to.is_none_or(|end| at < end) {
            let markup = Markup {
                id: "margin".to_owned(),
                margin: Decimal::ONE,
                discount: Decimal::ZERO,
            };
            return Some(Arc::new(CatalogEntry::clone(&plain).with_markup(markup)));
        }
        Some(plain)
    }
}

/// Makes the fixture's billing price through [`Margined`] over `window`.
fn with_margin(
    f: &mut Fixture,
    price: &SandboxPrice,
    window: (jiff::Timestamp, Option<jiff::Timestamp>),
) {
    let base = Prices(BTreeMap::from([(
        f.profile.to_string(),
        entry(f.profile, price),
    )]));
    f.billing = SandboxBilling::new(
        f.ledger.repo.clone(),
        Arc::new(Margined { base, window }),
        Arc::new(Version(f.ledger.price)),
        SystemClock,
    );
}

#[tokio::test]
async fn a_margin_prices_the_session_bound_and_each_turn_settlement() {
    bounded(async {
        let price = priced("0.01", "0.50");
        let mut f = fixture("sandbox_billing_margin", Some(price), "10.00").await;
        with_margin(&mut f, &price, (offset_from_now(3600), None));
        let id = HarnessSessionId::new(Ulid::new());
        let state = f.reserve(id).await;
        assert_eq!(
            f.reserved().await,
            dec("3.00"),
            "the session bound is the plain 1.50 with the margin"
        );
        next_of(f.turn(&stored(id, 0, 0, Some(state)), 0, 30).await);
        assert_eq!(
            f.settled().await,
            dec("1.60"),
            "30 seconds and the session, doubled"
        );
        assert_eq!(
            f.reserved().await,
            dec("1.40"),
            "the next operation is bounded under the margin as well"
        );
        f.ledger.close().await;
    })
    .await;
}

#[tokio::test]
async fn a_turn_settles_at_the_instant_its_operation_was_priced_not_when_it_settles() {
    bounded(async {
        let price = priced("0.01", "0.50");
        let mut f = fixture("sandbox_billing_anchor", Some(price), "10.00").await;
        with_margin(&mut f, &price, (offset_from_now(60), None));
        let id = HarnessSessionId::new(Ulid::new());
        let state = f.reserve(id).await;
        assert_eq!(
            f.reserved().await,
            dec("3.00"),
            "the margin is in force now"
        );
        // The operation was priced before the margin started, whatever the time of settlement.
        let anchored = SessionBillingState {
            priced_at: Some(offset_from_now(7200)),
            ..state
        };
        next_of(f.turn(&stored(id, 0, 0, Some(anchored)), 0, 30).await);
        assert_eq!(
            f.settled().await,
            dec("0.80"),
            "the settlement uses the recorded pricing instant, so no margin"
        );
        f.ledger.close().await;
    })
    .await;
}

pub(crate) fn execution_of(f: &Fixture, session: HarnessSessionId) -> ExecutionScope {
    ExecutionScope {
        request: RequestId::from_ulid(session.ulid()),
        scope: f.scope.clone(),
        profile: f.profile,
    }
}

#[tokio::test]
async fn a_code_execution_reserves_its_bound_next_to_the_model_call_and_settles_the_seconds_run() {
    bounded(async {
        let f = fixture(
            "sandbox_billing_execution",
            Some(priced("0.01", "0.50")),
            "10.00",
        )
        .await;
        let id = HarnessSessionId::new(Ulid::new());
        f.reserve(id).await;
        let target = execution_of(&f, id);
        let state = f.billing.reserve_execution(&target, 1, 100).await.unwrap();
        assert_eq!(
            f.reserved().await,
            dec("2.50"),
            "1.50 of the anchor and 1.00 of the execution"
        );
        f.billing
            .settle_execution(&target, 100, &state, ExecutionCharge::Seconds(30))
            .await
            .unwrap();
        assert_eq!(f.settled().await, dec("0.30"));
        assert_eq!(f.reserved().await, dec("1.50"));
        assert_eq!(
            f.parts().await,
            vec![(0, "dispatched".to_owned()), (1, "settled".to_owned())]
        );
        assert_eq!(f.basis(state.op).await.as_deref(), Some("authoritative"));
        f.ledger.close().await;
    })
    .await;
}

/// The code a request ran is part of what the request cost, at the seconds the ledger settled; a run
/// that never started adds nothing.
#[tokio::test]
async fn a_code_execution_is_part_of_the_logged_cost() {
    bounded(async {
        let f = fixture(
            "sandbox_billing_execution_logged",
            Some(priced("0.01", "0.50")),
            "10.00",
        )
        .await;
        let id = HarnessSessionId::new(Ulid::new());
        f.reserve(id).await;
        let target = execution_of(&f, id);
        let first = f.billing.reserve_execution(&target, 1, 100).await.unwrap();
        let second = f.billing.reserve_execution(&target, 2, 100).await.unwrap();
        let unrun = f.billing.reserve_execution(&target, 3, 100).await.unwrap();
        let record = logged_request(async {
            for (state, charge) in [
                (&first, ExecutionCharge::Seconds(30)),
                (&second, ExecutionCharge::Seconds(20)),
                (&unrun, ExecutionCharge::NotRun),
            ] {
                f.billing
                    .settle_execution(&target, 100, state, charge)
                    .await
                    .unwrap();
            }
        })
        .await;
        assert_eq!(f.settled().await, dec("0.50"));
        assert_eq!(logged_cost(&record), Some(dec("0.50")));
        assert_eq!(record.billed_at, Some(first.event_at));
        assert_eq!(record.attempts, 0, "no model was called");
        f.ledger.close().await;
    })
    .await;
}

#[tokio::test]
async fn seconds_above_the_reservation_are_clamped_and_a_run_that_never_started_costs_nothing() {
    bounded(async {
        let f = fixture(
            "sandbox_billing_execution_clamp",
            Some(priced("0.01", "0.50")),
            "10.00",
        )
        .await;
        let id = HarnessSessionId::new(Ulid::new());
        f.reserve(id).await;
        let target = execution_of(&f, id);
        let state = f.billing.reserve_execution(&target, 1, 10).await.unwrap();
        f.billing
            .settle_execution(&target, 10, &state, ExecutionCharge::Seconds(500))
            .await
            .unwrap();
        assert_eq!(f.settled().await, dec("0.10"));
        let unrun = f.billing.reserve_execution(&target, 2, 10).await.unwrap();
        f.billing
            .settle_execution(&target, 10, &unrun, ExecutionCharge::NotRun)
            .await
            .unwrap();
        assert_eq!(f.settled().await, dec("0.10"));
        f.ledger.close().await;
    })
    .await;
}

#[tokio::test]
async fn an_execution_the_hard_budget_cannot_hold_or_a_profile_without_a_price_is_refused() {
    bounded(async {
        let f = fixture(
            "sandbox_billing_execution_budget",
            Some(priced("0.01", "0.50")),
            "2.00",
        )
        .await;
        let id = HarnessSessionId::new(Ulid::new());
        f.reserve(id).await;
        let refused = f
            .billing
            .reserve_execution(&execution_of(&f, id), 1, 100)
            .await
            .unwrap_err();
        assert_eq!(refused, SandboxBillingError::BudgetExceeded);
        assert_eq!(f.ledger.count(Table::Operations).await, 1);
        f.ledger.close().await;

        let unpriced = fixture("sandbox_billing_execution_unpriced", None, "10.00").await;
        let refused = unpriced
            .billing
            .reserve_execution(
                &execution_of(&unpriced, HarnessSessionId::new(Ulid::new())),
                1,
                10,
            )
            .await
            .unwrap_err();
        assert!(
            matches!(refused, SandboxBillingError::Unpriced(_)),
            "{refused:?}"
        );
        assert_eq!(unpriced.ledger.count(Table::Operations).await, 0);
        unpriced.ledger.close().await;
    })
    .await;
}

#[tokio::test]
async fn harness_model_calls_are_attributed_to_the_parent_team_with_origin_harness_and_tags() {
    bounded(async {
        let mut rig = Rig::open("harness_model_call_attribution", Setup::default()).await;
        let group = rig
            .group("alpha", ModelGroupKind::Exact, Default::default())
            .await;
        rig.deployment(group, STUB, closed_base(), "gpt-4o").await;
        rig.publish().await;
        // The session is created the way production creates it (ruling 258/259): its key carries the
        // default tags `harness` and `claude_code`, registered in the organization by the creation.
        let (session_key, secret) = claude_code_session(&mut rig, &["alpha"]).await;
        let session_key = session_key.map(|key| to_uuid(key.ulid()));
        let tags = ["harness", "claude_code"];
        let org = rig.org();

        let mut inbound = rig.inbound(chat("alpha"), &[]);
        inbound.creds = Some(Credentials::Bearer(secret));
        inbound.ctx.route = "/harness/v1/chat/completions".to_owned();
        let request = inbound.request_id;
        rig.pipe.run(inbound).await.unwrap();
        let standard = rig.inbound(chat("alpha"), &[]);
        let user_request = standard.request_id;
        rig.pipe.run(standard).await.unwrap();

        let event = |request: litellm_domain::ids::RequestId| {
            let pool = rig.pg().clone();
            async move {
                let e = sqlx::query!(
                    "SELECT key_id, team_id, org_id, origin, tags FROM spend_events
                      WHERE request_id = $1",
                    to_uuid(request.ulid())
                )
                .fetch_one(&pool)
                .await
                .unwrap();
                (e.key_id, e.team_id, e.org_id, e.origin, e.tags)
            }
        };
        let (key, team, org_id, origin, recorded) = event(request).await;
        assert_eq!(key, session_key);
        assert_eq!(
            team,
            to_uuid(rig.stack.fx.team.ulid()),
            "the session key's calls are spent by the team of its parent key"
        );
        assert_eq!(org_id, to_uuid(org.ulid()));
        assert_eq!(origin, "harness");
        for tag in tags {
            assert!(recorded.iter().any(|t| t == tag), "{tag}: {recorded:?}");
        }
        let (_, _, _, origin, _) = event(user_request).await;
        assert_eq!(origin, "user", "a standard key's call stays the user's");
        rig.close().await;
    })
    .await;
}
