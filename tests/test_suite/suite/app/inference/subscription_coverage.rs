//! Calls served by a deployment a subscription account covers (design §8.23.20): they settle as
//! `MeteredOnly`, so the amount is recorded and reaches no budget account.

use litellm_domain::admission::models::ModelGroupKind;
use litellm_domain::cost::meter::{InputUnit, Meter, OutputUnit, TokenKind};
use litellm_domain::ids::{DeploymentId, EventId, SubscriptionAccountId};
use litellm_domain::money::{Money, Quantity};
use litellm_test_suite::tenant::GroupPolicy;
use rust_decimal::Decimal;
use ulid::Ulid;

use super::attached::{call, key_account};
use super::rig::{Rig, STUB, chat, closed_base};
use super::success::{PRICED_MODEL, expected_cost};
use crate::app::admission::e2e::{Setup, policy};
use crate::infra_postgres::billing::monthly;
use crate::support::bounded;
use litellm_infra_postgres::ids::{from_uuid, to_uuid};
use litellm_infra_postgres::subscription_accounts::PgSubscriptionAdminRepo;
use litellm_ports::subscription::SubscriptionAdminRepo;
use litellm_ports::tenancy::{AuditActorKind, AuditEntry};

pub(crate) async fn cover(rig: &Rig, deployment: DeploymentId) {
    let account = Ulid::new();
    sqlx::query!(
        "INSERT INTO subscription_accounts (id, name, provider, account_id, monthly_fee, billing_period_start)
         VALUES ($1, 'plan', 'chatgpt', 'acct', 20, '2026-01-01'::date)",
        to_uuid(account)
    )
    .execute(rig.pg())
    .await
    .unwrap();
    sqlx::query!(
        "UPDATE deployments SET subscription_account_id = $2 WHERE id = $1",
        to_uuid(deployment.ulid()),
        to_uuid(account)
    )
    .execute(rig.pg())
    .await
    .unwrap();
}

/// A key budget, so a budget account exists for the settled amount to reach or to miss.
fn budgeted() -> Setup {
    Setup {
        key_policy: Some(policy(Some(monthly("100.00")), None)),
        ..Setup::default()
    }
}

/// The stub's cost bound declares `input` and `output` text tokens, as a real adapter's bound
/// does. Usage beyond them is a contract overage (R8); an uncovered call's overage pauses the next
/// hard-budget admission once the backlog guard refreshes (a covered one only alerts, ruling 261:
/// `overage_beyond_the_bound`).
fn declare_bound(rig: &Rig, input: u64, output: u64) {
    *rig.stub.bound_units.lock().unwrap() = [
        (
            Meter::Input(InputUnit::Token(TokenKind::Text)),
            Quantity::from_u64(input),
        ),
        (
            Meter::Output(OutputUnit::Token(TokenKind::Text)),
            Quantity::from_u64(output),
        ),
    ]
    .into_iter()
    .collect();
}

/// The bound declares exactly the text tokens the stub's usage reports: no overage.
fn bound_covers_the_usage(rig: &Rig) {
    let usage = &rig.stub.usage;
    declare_bound(rig, usage.input_uncached, usage.output_text);
}

async fn served(rig: &mut Rig, name: &str, covered: bool) -> litellm_domain::ids::RequestId {
    bound_covers_the_usage(rig);
    let group = rig
        .group(name, ModelGroupKind::Exact, GroupPolicy::default())
        .await;
    let deployment = rig
        .deployment(group, STUB, closed_base(), PRICED_MODEL)
        .await;
    if covered {
        cover(rig, deployment).await;
    }
    rig.publish().await;
    let (request, outcome) = call(rig, chat(name)).await;
    outcome.unwrap();
    request
}

async fn charge_policy(rig: &Rig, request: litellm_domain::ids::RequestId) -> (String, Decimal) {
    let row = sqlx::query!(
        r#"SELECT charge_policy AS "charge_policy!", cost AS "cost!" FROM spend_events
           WHERE request_id = $1 AND role = 'primary'
           ORDER BY attempt_index DESC LIMIT 1"#,
        to_uuid(request.ulid())
    )
    .fetch_one(rig.pg())
    .await
    .unwrap();
    (row.charge_policy, row.cost)
}

/// One call through a new deployment whose stub bound declares one output token less than the usage
/// it reports, so that usage is beyond the contract bound (R8): the `contract_overage` rows written
/// and the deployment's pauses. (A bound without units would promise nothing to go beyond.)
async fn overage_beyond_the_bound(
    rig: &mut Rig,
    name: &str,
    covered: bool,
) -> (DeploymentId, Vec<serde_json::Value>, usize) {
    let usage = &rig.stub.usage;
    declare_bound(rig, usage.input_uncached, usage.output_text - 1);
    let group = rig
        .group(name, ModelGroupKind::Exact, GroupPolicy::default())
        .await;
    let deployment = rig
        .deployment(group, STUB, closed_base(), PRICED_MODEL)
        .await;
    if covered {
        cover(rig, deployment).await;
    }
    rig.publish().await;
    let (_, outcome) = call(rig, chat(name)).await;
    outcome.unwrap();
    let rows = sqlx::query!(
        "SELECT dedup_key, metadata FROM event_outbox WHERE kind = 'contract_overage'"
    )
    .fetch_all(rig.pg())
    .await
    .unwrap();
    let pauses = sqlx::query_scalar!(
        "SELECT operation_id FROM deployment_contract_pauses WHERE deployment_id = $1",
        to_uuid(deployment.ulid())
    )
    .fetch_all(rig.pg())
    .await
    .unwrap();
    (
        deployment,
        rows.into_iter().map(|row| row.metadata).collect(),
        pauses.len(),
    )
}

/// User ruling 261 (2026-12-12): a covered (`MeteredOnly`) call beyond its contract bound is
/// recorded and alerted but pauses no hard-budget admission of its deployment, so the next
/// hard-budget call through it is admitted whenever the backlog guard refreshes.
#[tokio::test]
async fn a_covered_call_beyond_its_bound_alerts_and_pauses_no_admission() {
    bounded(async {
        let mut rig = Rig::open("sub_covered_overage", budgeted()).await;
        let (deployment, rows, pauses) = overage_beyond_the_bound(&mut rig, "covered", true).await;
        assert_eq!(rows.len(), 1, "the overage evidence is recorded");
        assert_eq!(rows[0]["alert_type"], "contract_overage");
        assert_eq!(rows[0]["deployment_id"], deployment.to_string());
        assert_eq!(rows[0]["charge_policy"], "metered_only");
        assert_eq!(rows[0]["paused"], false);
        assert_eq!(pauses, 0, "a covered overage pauses nothing");
        let (_, outcome) = call(&rig, chat("covered")).await;
        outcome.unwrap();
        rig.close().await;
    })
    .await;
}

/// The billable counterpart: an uncovered call beyond its bound still pauses its deployment's
/// hard-budget admission (R8) and raises the same alert.
#[tokio::test]
async fn an_uncovered_call_beyond_its_bound_still_pauses_its_deployment() {
    bounded(async {
        let mut rig = Rig::open("sub_uncovered_overage", budgeted()).await;
        let (deployment, rows, pauses) = overage_beyond_the_bound(&mut rig, "plain", false).await;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["alert_type"], "contract_overage");
        assert_eq!(rows[0]["deployment_id"], deployment.to_string());
        assert_eq!(rows[0]["charge_policy"], "billable");
        assert_eq!(rows[0]["paused"], true);
        assert_eq!(pauses, 1, "a billable overage pauses its deployment");
        rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn a_covered_deployment_settles_metered_only_and_stays_out_of_the_budget_account() {
    bounded(async {
        let mut rig = Rig::open("sub_covered", budgeted()).await;
        let request = served(&mut rig, "covered", true).await;
        let cost = expected_cost(&rig);
        assert!(cost > Money::ZERO);
        assert_eq!(
            charge_policy(&rig, request).await,
            ("metered_only".to_owned(), cost.amount()),
            "the amount is recorded"
        );
        assert_eq!(
            key_account(&rig).await,
            (Decimal::ZERO, Decimal::ZERO),
            "no budget account holds it"
        );
        let rolled = sqlx::query!(
            r#"SELECT coalesce(sum(cost), 0) AS "billed!", coalesce(sum(metered_only_cost), 0) AS "metered!"
               FROM spend_rollups WHERE scope_type = 'org_team' AND period_type = 'day'"#
        )
        .fetch_one(rig.pg())
        .await
        .unwrap();
        assert_eq!(rolled.billed, Decimal::ZERO);
        assert_eq!(rolled.metered, cost.amount());
        rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn an_uncovered_deployment_still_bills() {
    bounded(async {
        let mut rig = Rig::open("sub_uncovered", budgeted()).await;
        let request = served(&mut rig, "plain", false).await;
        let cost = expected_cost(&rig);
        assert_eq!(
            charge_policy(&rig, request).await,
            ("billable".to_owned(), cost.amount())
        );
        assert_eq!(key_account(&rig).await.0, cost.amount());
        rig.close().await;
    })
    .await;
}

/// Deleting an account is a soft delete that leaves the deployment's link in place (design
/// §8.23.20): the events settled while it covered the deployment stay `metered_only` with their
/// amount, no budget account is charged for them afterwards, and a later call through the same
/// deployment is still marked covered.
#[tokio::test]
async fn deleting_an_account_keeps_past_events_marked_covered() {
    bounded(async {
        let mut rig = Rig::open("sub_deleted", budgeted()).await;
        let before = served(&mut rig, "covered", true).await;
        let cost = expected_cost(&rig);
        assert!(cost > Money::ZERO);
        let account = sqlx::query_scalar!(
            r#"SELECT d.subscription_account_id AS "account!" FROM deployments d
               JOIN model_groups mg ON mg.id = d.model_group_id
               WHERE mg.name = 'covered'"#
        )
        .fetch_one(rig.pg())
        .await
        .unwrap();
        let audit = AuditEntry {
            id: EventId::new(Ulid::new()),
            actor_kind: AuditActorKind::System,
            actor_id: "test".to_owned(),
            jwt_subject: None,
        };
        PgSubscriptionAdminRepo::new(rig.pools())
            .delete(
                &audit,
                SubscriptionAccountId::new(from_uuid(account)),
                None,
                1,
            )
            .await
            .unwrap();
        let link = sqlx::query!(
            r#"SELECT (sa.deleted_at IS NOT NULL) AS "deleted!", d.subscription_account_id
               FROM deployments d JOIN subscription_accounts sa ON sa.id = $1
               JOIN model_groups mg ON mg.id = d.model_group_id
               WHERE mg.name = 'covered'"#,
            account
        )
        .fetch_one(rig.pg())
        .await
        .unwrap();
        assert!(link.deleted, "the delete is soft");
        assert_eq!(
            link.subscription_account_id,
            Some(account),
            "the deployment keeps its link"
        );
        assert_eq!(
            charge_policy(&rig, before).await,
            ("metered_only".to_owned(), cost.amount()),
            "the past event stays covered with its amount"
        );
        rig.publish().await;
        let (after, outcome) = call(&rig, chat("covered")).await;
        outcome.unwrap();
        assert_eq!(
            charge_policy(&rig, after).await,
            ("metered_only".to_owned(), cost.amount()),
            "a call after the delete is still marked covered"
        );
        assert_eq!(
            key_account(&rig).await,
            (Decimal::ZERO, Decimal::ZERO),
            "no budget account holds either amount"
        );
        rig.close().await;
    })
    .await;
}
