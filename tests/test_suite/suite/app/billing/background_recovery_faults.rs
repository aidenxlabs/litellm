//! The two background-Response recoveries (design §8.18.4.1) against a store whose database
//! answers reads but refuses every write, and whose overdue-cancel read can fail: a response
//! found already ended is left alone, a close that cannot be written is logged and the sweep goes
//! on, and a sweep whose read fails ends nothing.

use std::sync::Arc;
use std::time::Duration;

use futures_util::future::BoxFuture;
use jiff::Timestamp;
use litellm_app::billing::ExpiredOpHook;
use litellm_app::billing::recovery_background::{BackgroundRecovery, CancelSweeper};
use litellm_app::responses::background::BackgroundConfig;
use litellm_app::responses::{Ending, Event, ResponseStore};
use litellm_domain::billing::{BillingOpState, SettlementContract};
use litellm_domain::ids::{
    ApiKeyId, DeploymentId, InstanceId, ModelGroupId, OperationId, OrgId, ResponseId, TeamId,
    UserId,
};
use litellm_domain::responses::{ItemHash, Owner, ResponseProtocol, Viewer};
use litellm_domain::state::response::ResponseState;
use litellm_ports::billing::{ExpireOutcome, ExpiredOp};
use litellm_ports::responses::{
    ConversationRow, DeleteOutcome, PersistOutcome, ResponseRecord, ResponseRow,
    ResponseStoreError, SealedBytes,
};
use litellm_protocol::responses::Item;
use serde_json::Value;
use ulid::Ulid;

use crate::support::{bounded, capture_logs, logged_times};

/// A store whose database answers reads only: `get` and the overdue-cancel read return the rows
/// it holds (the overdue read fails while `overdue_down`); every other call fails.
struct ReadOnlyStore {
    rows: Vec<ResponseRow>,
    overdue_down: bool,
}

fn refused() -> ResponseStoreError {
    ResponseStoreError::Db("the database refuses writes".to_owned())
}

impl ResponseStore for ReadOnlyStore {
    fn get<'a>(
        &'a self,
        id: &'a ResponseId,
    ) -> BoxFuture<'a, Result<Option<ResponseRow>, ResponseStoreError>> {
        let found = self.rows.iter().find(|row| row.id == *id).cloned();
        Box::pin(async move { Ok(found) })
    }

    fn delete<'a>(
        &'a self,
        _id: &'a ResponseId,
        _viewer: &'a Viewer,
        _now: Timestamp,
    ) -> BoxFuture<'a, Result<DeleteOutcome, ResponseStoreError>> {
        Box::pin(async { Err(refused()) })
    }

    fn conversation<'a>(
        &'a self,
        _id: &'a str,
    ) -> BoxFuture<'a, Result<Option<ConversationRow>, ResponseStoreError>> {
        Box::pin(async { Err(refused()) })
    }

    fn load_items<'a>(
        &'a self,
        _team: TeamId,
        _hashes: &'a [ItemHash],
    ) -> BoxFuture<'a, Result<Vec<Item>, ResponseStoreError>> {
        Box::pin(async { Err(refused()) })
    }

    fn put_items<'a>(
        &'a self,
        _team: TeamId,
        _items: &'a [Item],
    ) -> BoxFuture<'a, Result<Vec<ItemHash>, ResponseStoreError>> {
        Box::pin(async { Err(refused()) })
    }

    fn seal_envelope<'a>(
        &'a self,
        _team: TeamId,
        _id: &'a ResponseId,
        _envelope: &'a Value,
    ) -> BoxFuture<'a, Result<SealedBytes, ResponseStoreError>> {
        Box::pin(async { Err(refused()) })
    }

    fn persist_terminal<'a>(
        &'a self,
        _record: &'a ResponseRecord,
    ) -> BoxFuture<'a, Result<PersistOutcome, ResponseStoreError>> {
        Box::pin(async { Err(refused()) })
    }

    fn open_envelope<'a>(
        &'a self,
        _team: TeamId,
        _id: &'a ResponseId,
        _sealed: &'a SealedBytes,
    ) -> BoxFuture<'a, Result<Value, ResponseStoreError>> {
        Box::pin(async { Err(refused()) })
    }

    fn in_flight_owner<'a>(
        &'a self,
        _id: &'a ResponseId,
    ) -> BoxFuture<'a, Result<Option<Owner>, ResponseStoreError>> {
        Box::pin(async { Err(refused()) })
    }

    fn append_events<'a>(
        &'a self,
        _team: TeamId,
        _id: &'a ResponseId,
        _events: &'a [Event],
        _first_content: bool,
    ) -> BoxFuture<'a, Result<u64, ResponseStoreError>> {
        Box::pin(async { Err(refused()) })
    }

    fn events_after<'a>(
        &'a self,
        _team: TeamId,
        _id: &'a ResponseId,
        _after: Option<u64>,
        _limit: u32,
    ) -> BoxFuture<'a, Result<Vec<Event>, ResponseStoreError>> {
        Box::pin(async { Err(refused()) })
    }

    fn request_cancel<'a>(
        &'a self,
        _id: &'a ResponseId,
    ) -> BoxFuture<'a, Result<bool, ResponseStoreError>> {
        Box::pin(async { Err(refused()) })
    }

    fn end_generation<'a>(
        &'a self,
        _team: TeamId,
        _id: &'a ResponseId,
        _end: Ending,
    ) -> BoxFuture<'a, Result<bool, ResponseStoreError>> {
        Box::pin(async { Err(refused()) })
    }

    fn cancel_overdue(
        &self,
        _older_than: Duration,
        _limit: u32,
    ) -> BoxFuture<'_, Result<Vec<ResponseRow>, ResponseStoreError>> {
        let overdue = if self.overdue_down {
            Err(refused())
        } else {
            Ok(self.rows.clone())
        };
        Box::pin(async move { overdue })
    }
}

/// A background response in `status`, its cancel requested at `cancel_requested_at`.
fn background_row(status: ResponseState, cancel_requested_at: Option<Timestamp>) -> ResponseRow {
    let now = Timestamp::now();
    ResponseRow {
        id: ResponseId::from_ulid(Ulid::new()),
        owner: Owner {
            org: OrgId::new(Ulid::new()),
            team: TeamId::new(Ulid::new()),
            user: Some(UserId::new(Ulid::new())),
            service_account: None,
        },
        key: ApiKeyId::new(Ulid::new()),
        model_group: ModelGroupId::new(Ulid::new()),
        origin_deployment: None,
        previous_response: None,
        depth: 0,
        protocol: ResponseProtocol::Responses,
        background: true,
        status,
        cancel_requested_at,
        input_snapshot: Vec::new(),
        output_items: Vec::new(),
        envelope: None,
        usage: None,
        created_at: now,
        expires_at: now + jiff::SignedDuration::from_hours(24),
        deleted_at: None,
        version: 1,
    }
}

fn store(rows: Vec<ResponseRow>, overdue_down: bool) -> Arc<dyn ResponseStore> {
    Arc::new(ReadOnlyStore { rows, overdue_down })
}

/// A dispatched operation whose lease expired, generating `response`.
fn expired_op(response: ResponseId) -> ExpiredOp {
    ExpiredOp {
        id: OperationId::new(Ulid::new()),
        state: BillingOpState::Dispatched,
        contract: SettlementContract::Metered,
        generation: 1,
        lease_owner: Some(InstanceId::new(Ulid::new())),
        org: OrgId::new(Ulid::new()),
        deployment: Some(DeploymentId::new(Ulid::new())),
        response: Some(response),
    }
}

/// The hook finds the background response already completed: it ends nothing (every write of
/// the store would fail) and logs no ending.
#[tokio::test]
async fn the_recovery_hook_leaves_a_background_response_that_already_ended() {
    bounded(async {
        let ended = background_row(ResponseState::Completed, None);
        let id = ended.id;
        let hook = BackgroundRecovery::new(store(vec![ended], false), &BackgroundConfig::default());
        let (logs, guard) = capture_logs();
        hook.on_expired(&expired_op(id), ExpireOutcome::Uncertain)
            .await
            .unwrap();
        drop(guard);
        let text = logs.text();
        assert!(
            !text.contains("background_response_ended_by_recovery"),
            "{text}"
        );
    })
    .await;
}

#[tokio::test]
async fn a_sweep_whose_overdue_read_fails_ends_nothing() {
    bounded(async {
        let overdue = background_row(ResponseState::InProgress, Some(Timestamp::now()));
        let sweeper = CancelSweeper::new(store(vec![overdue], true), BackgroundConfig::default());
        let (logs, _guard) = capture_logs();
        assert_eq!(sweeper.sweep().await, 0);
        logged_times(&logs, "background_cancel_sweep_failed", 1).await;
    })
    .await;
}

/// Of two overdue rows, one ended before the sweep reached it (skipped silently) and one cannot
/// be closed (logged with its id); the sweep ends neither and visits both.
#[tokio::test]
async fn a_sweep_skips_an_ended_response_and_logs_a_close_it_cannot_write() {
    bounded(async {
        let requested = Some(Timestamp::now());
        let ended = background_row(ResponseState::Completed, requested);
        let generating = background_row(ResponseState::InProgress, requested);
        let (ended_id, generating_id) = (ended.id, generating.id);
        let sweeper = CancelSweeper::new(
            store(vec![ended, generating], false),
            BackgroundConfig::default(),
        );
        let (logs, _guard) = capture_logs();
        assert_eq!(sweeper.sweep().await, 0);
        logged_times(&logs, "background_cancel_sweep_failed", 1).await;
        let text = logs.text();
        assert!(text.contains(&generating_id.to_string()), "{text}");
        assert!(!text.contains(&ended_id.to_string()), "{text}");
        assert!(!text.contains("background_cancel_unconfirmed"), "{text}");
    })
    .await;
}
