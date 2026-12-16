//! Edges of the management view of managed vector stores, called through its
//! `VectorStoreAdminFlows` contract as the HTTP layer calls it, over the parent module's rig.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use futures_util::future::BoxFuture;
use litellm_app::admin::failure::AdminFailure;
use litellm_app::auth::{AuthError, OwnerSeats, Principal, SeatOwner};
use litellm_app::error::AppError;
use litellm_app::inference::rag::{IngestCall, IngestReply};
use litellm_app::resources::vector_store_admin::{
    IngestDocument, OwnerCallFailure, OwnerDataPlane, VectorStoreAdminFlows, VectorStoreOwnerCalls,
};
use litellm_domain::authz::{Role, RoleScope};
use litellm_domain::ids::{RequestId, TeamId};
use litellm_ports::audit::{AuditEntry, AuditError, AuditSink};
use litellm_ports::idempotency::{IdemOutcome, IdempotencyKey, PendingRecords};
use litellm_ports::keys::KeyError;
use litellm_protocol::vector_stores::SearchRequest;
use serde_json::{Value, json};
use tokio_util::task::TaskTracker;
use ulid::Ulid;

use super::{Vs, actor_with, admin_over, locked, search_req, vs_world};
use crate::support::bounded;

#[tokio::test]
async fn the_management_flows_page_and_read_and_refuse_a_limit_or_cursor_out_of_range() {
    bounded(async {
        let v = vs_world("vs_admin_edges_flows", 1, true).await;
        let owner = v.w.owner().await;
        let store = v.store(&owner, &[]).await;
        let admin = admin_over(&v);
        let actor = actor_with(Role::OrgAdmin, RoleScope::Org(owner.org));
        for limit in [0, 201] {
            assert_eq!(
                VectorStoreAdminFlows::list(&admin, &actor, None, limit).await,
                Err(AdminFailure::InvalidRequest {
                    reason: "`limit` must be a number from 1 to 200".to_owned(),
                }),
                "limit {limit} is refused, not clamped"
            );
        }
        assert_eq!(
            VectorStoreAdminFlows::list(&admin, &actor, Some("not-a-cursor"), 10).await,
            Err(AdminFailure::InvalidRequest {
                reason: "`cursor` is not valid".to_owned(),
            })
        );
        let page = VectorStoreAdminFlows::list(&admin, &actor, None, 200)
            .await
            .unwrap();
        let ids: Vec<&str> = page.items.iter().map(|item| item.id.as_str()).collect();
        assert_eq!(ids, vec![store.id.as_str()]);
        assert_eq!(page.next, None);
        let view = VectorStoreAdminFlows::get(&admin, &actor, &store.id)
            .await
            .unwrap();
        assert_eq!(view.id, store.id);
        assert_eq!((view.org, view.team), (owner.org, owner.team));
        v.close().await;
    })
    .await;
}

// ----- ingest and search run as the store's owner -----

/// The data plane as the test scripts it: an ingest records the request it was sent and takes the
/// next scripted answer; a search answers one hit.
#[derive(Default)]
struct ScriptedPlane {
    answers: Mutex<Vec<Result<IngestReply, AppError>>>,
    sent: Mutex<Vec<Value>>,
}

impl OwnerDataPlane for ScriptedPlane {
    async fn ingest(
        &self,
        _seat: Arc<Principal>,
        _call: IngestCall,
        raw: Vec<u8>,
    ) -> Result<IngestReply, AppError> {
        let request: Value = serde_json::from_slice(&raw)
            .map_err(|_| AppError::Internal("the ingest request is not JSON"))?;
        locked(&self.sent).push(request);
        let mut answers = locked(&self.answers);
        if answers.is_empty() {
            return Err(AppError::Internal("no ingest answer is scripted"));
        }
        answers.remove(0)
    }

    async fn search(
        &self,
        _seat: Arc<Principal>,
        _store: String,
        _request: SearchRequest,
    ) -> Result<Value, AppError> {
        Ok(json!({
            "data": [{"file_id": "file-scripted", "filename": "notes.txt", "score": 0.5}],
            "has_more": false,
        }))
    }
}

/// Whose seat the owner's call takes: the given principal, or a refusal.
enum Seat {
    Of(Arc<Principal>),
    Refused(AuthError),
}

struct ScriptedSeat(Seat);

impl OwnerSeats for ScriptedSeat {
    fn owner_seat<'a>(&'a self, _: SeatOwner) -> BoxFuture<'a, Result<Arc<Principal>, AuthError>> {
        let answer = match &self.0 {
            Seat::Of(principal) => Ok(Arc::clone(principal)),
            Seat::Refused(error) => Err(error.clone()),
        };
        Box::pin(std::future::ready(answer))
    }
}

/// An audit sink that keeps its rows, or refuses every row.
#[derive(Default)]
struct Audits {
    rows: Mutex<Vec<AuditEntry>>,
    refuse: bool,
}

impl AuditSink for Audits {
    fn record(&self, entry: AuditEntry) -> BoxFuture<'_, Result<(), AuditError>> {
        let result = if self.refuse {
            Err(AuditError::Persistence)
        } else {
            locked(&self.rows).push(entry);
            Ok(())
        };
        Box::pin(std::future::ready(result))
    }
}

/// Pending records whose holds answer what the test scripts (`Fresh` once the script is used
/// up), and whose settles and releases fail when `fail_writes` is set.
#[derive(Default)]
struct ScriptedRecords {
    holds: Mutex<Vec<Result<IdemOutcome, KeyError>>>,
    settled: Mutex<Vec<String>>,
    released: AtomicUsize,
    fail_writes: bool,
}

impl ScriptedRecords {
    fn written(&self) -> Result<(), KeyError> {
        if self.fail_writes {
            Err(KeyError::Persistence("the record store is down".to_owned()))
        } else {
            Ok(())
        }
    }
}

impl PendingRecords for ScriptedRecords {
    fn hold<'a>(&'a self, _k: &'a IdempotencyKey) -> BoxFuture<'a, Result<IdemOutcome, KeyError>> {
        let mut holds = locked(&self.holds);
        let answer = if holds.is_empty() {
            Ok(IdemOutcome::Fresh)
        } else {
            holds.remove(0)
        };
        Box::pin(std::future::ready(answer))
    }

    fn settle<'a>(
        &'a self,
        _k: &'a IdempotencyKey,
        resource_id: &'a str,
        _body: &'a Value,
    ) -> BoxFuture<'a, Result<(), KeyError>> {
        locked(&self.settled).push(resource_id.to_owned());
        Box::pin(std::future::ready(self.written()))
    }

    fn release<'a>(&'a self, _k: &'a IdempotencyKey) -> BoxFuture<'a, Result<(), KeyError>> {
        self.released.fetch_add(1, Ordering::SeqCst);
        Box::pin(std::future::ready(self.written()))
    }
}

struct OwnerRig {
    calls: VectorStoreOwnerCalls<ScriptedPlane>,
    plane: Arc<ScriptedPlane>,
    audits: Arc<Audits>,
}

fn owner_rig(
    v: &Vs,
    seat: Seat,
    audits: Audits,
    records: Option<Arc<ScriptedRecords>>,
) -> OwnerRig {
    let plane = Arc::new(ScriptedPlane::default());
    let audits = Arc::new(audits);
    let calls = VectorStoreOwnerCalls::new(
        Arc::clone(&v.svc),
        Arc::clone(&plane),
        Arc::new(ScriptedSeat(seat)),
        (
            Arc::clone(&audits) as Arc<dyn AuditSink>,
            Arc::clone(&v.w.rig.svc.clock),
            Arc::new(litellm_app::UlidGen),
        ),
        TaskTracker::new(),
    );
    let calls = match records {
        Some(records) => calls.with_pending_records(records),
        None => calls,
    };
    OwnerRig {
        calls,
        plane,
        audits,
    }
}

fn notes() -> IngestDocument {
    IngestDocument {
        file: Some(json!({
            "filename": "notes.txt",
            "content": "aGVsbG8gc3RvcmU=",
            "content_type": "text/plain",
        })),
        ..IngestDocument::default()
    }
}

fn reply(store: &str) -> IngestReply {
    IngestReply {
        id: RequestId::from_ulid(Ulid::new()),
        vector_store_id: store.to_owned(),
        file_id: "file-scripted".to_owned(),
    }
}

#[tokio::test]
async fn an_owner_who_can_no_longer_act_is_a_state_conflict_and_a_failed_seat_lookup_is_persistence()
 {
    bounded(async {
        let v = vs_world("vs_owner_seat_refusals", 1, true).await;
        let owner = v.w.owner().await;
        let store = v.store(&owner, &[]).await;
        let actor = actor_with(Role::OrgAdmin, RoleScope::Org(owner.org));
        let mut moved = (*owner).clone();
        moved.team = TeamId::new(Ulid::new());
        let cases = [
            (
                Seat::Refused(AuthError::Forbidden),
                "the owner of the vector store can no longer act in its team",
            ),
            (
                Seat::Refused(AuthError::Unauthenticated),
                "the owner of the vector store can no longer act in its team",
            ),
            (
                Seat::Of(Arc::new(moved)),
                "the owner of the vector store no longer acts in its team",
            ),
        ];
        for (seat, reason) in cases {
            let rig = owner_rig(&v, seat, Audits::default(), None);
            let ingested = rig.calls.ingest(&actor, &store.id, notes(), None).await;
            assert!(
                matches!(
                    &ingested,
                    Err(OwnerCallFailure::Admin(AdminFailure::StateConflict { reason: got }))
                        if *got == reason
                ),
                "{reason}: {ingested:?}"
            );
            assert!(locked(&rig.plane.sent).is_empty(), "{reason}: nothing ran");
        }
        let down = owner_rig(
            &v,
            Seat::Refused(AuthError::Persistence("the seat store is down".to_owned())),
            Audits::default(),
            None,
        );
        let searched = down
            .calls
            .search(&actor, &store.id, search_req(json!("q")))
            .await;
        assert!(
            matches!(
                searched,
                Err(OwnerCallFailure::Admin(AdminFailure::Persistence))
            ),
            "{searched:?}"
        );
        assert!(locked(&down.audits.rows).is_empty());
        v.close().await;
    })
    .await;
}

#[tokio::test]
async fn an_ingest_sends_the_url_file_id_and_chunking_it_names_and_audits_its_ocr_model() {
    bounded(async {
        let v = vs_world("vs_owner_ingest_fields", 1, true).await;
        let owner = v.w.owner().await;
        let store = v.store(&owner, &[]).await;
        let actor = actor_with(Role::OrgAdmin, RoleScope::Org(owner.org));
        let rig = owner_rig(&v, Seat::Of(Arc::clone(&owner)), Audits::default(), None);
        locked(&rig.plane.answers).push(Ok(reply(&store.id)));
        let document = IngestDocument {
            file: None,
            file_url: Some("https://docs.example.com/a.pdf".to_owned()),
            file_id: Some("file-abc".to_owned()),
            ocr_model: Some("mistral-ocr".to_owned()),
            chunking_strategy: Some(json!({"type": "auto"})),
        };
        let answered = rig
            .calls
            .ingest(&actor, &store.id, document, None)
            .await
            .unwrap();
        assert_eq!(answered.file_id, "file-scripted");
        assert_eq!(
            locked(&rig.plane.sent).clone(),
            vec![json!({
                "ingest_options": {
                    "vector_store": {"vector_store_id": store.id.as_str()},
                    "ocr": {"model": "mistral-ocr"},
                    "chunking_strategy": {"type": "auto"},
                },
                "file_url": "https://docs.example.com/a.pdf",
                "file_id": "file-abc",
            })]
        );
        let rows = locked(&rig.audits.rows).clone();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].action, "vector_store.ingested");
        assert_eq!(rows[0].details["ocr_model"], json!("mistral-ocr"));
        assert_eq!(rows[0].details["file_id"], json!("file-scripted"));

        let unaudited = owner_rig(
            &v,
            Seat::Of(Arc::clone(&owner)),
            Audits {
                refuse: true,
                ..Audits::default()
            },
            None,
        );
        locked(&unaudited.plane.answers).push(Ok(reply(&store.id)));
        let refused = unaudited
            .calls
            .ingest(&actor, &store.id, notes(), None)
            .await;
        assert!(
            matches!(
                refused,
                Err(OwnerCallFailure::Admin(AdminFailure::Persistence))
            ),
            "an ingest whose audit row is not written fails: {refused:?}"
        );
        assert_eq!(
            locked(&unaudited.plane.sent).len(),
            1,
            "the ingest itself ran"
        );
        v.close().await;
    })
    .await;
}

#[tokio::test]
async fn an_ingest_under_a_key_needs_its_records_and_settles_releases_or_keeps_the_record() {
    bounded(async {
        let v = vs_world("vs_owner_ingest_records", 1, true).await;
        let owner = v.w.owner().await;
        let store = v.store(&owner, &[]).await;
        let actor = actor_with(Role::OrgAdmin, RoleScope::Org(owner.org));

        let unwired = owner_rig(&v, Seat::Of(Arc::clone(&owner)), Audits::default(), None);
        let refused = unwired
            .calls
            .ingest(&actor, &store.id, notes(), Some("k-unwired"))
            .await;
        assert!(
            matches!(
                refused,
                Err(OwnerCallFailure::Admin(AdminFailure::Persistence))
            ),
            "a key without pending records is refused: {refused:?}"
        );
        assert!(locked(&unwired.plane.sent).is_empty());

        let records = Arc::new(ScriptedRecords {
            fail_writes: true,
            ..ScriptedRecords::default()
        });
        locked(&records.holds).extend([
            Err(KeyError::Persistence("the record store is down".to_owned())),
            Ok(IdemOutcome::Replay {
                resource_id: None,
                status: 201,
                body: Some(json!({"id": 7})),
            }),
        ]);
        let rig = owner_rig(
            &v,
            Seat::Of(Arc::clone(&owner)),
            Audits::default(),
            Some(Arc::clone(&records)),
        );
        for key in ["k-hold-failed", "k-unreadable-record"] {
            let refused = rig
                .calls
                .ingest(&actor, &store.id, notes(), Some(key))
                .await;
            assert!(
                matches!(
                    refused,
                    Err(OwnerCallFailure::Admin(AdminFailure::Persistence))
                ),
                "{key}: {refused:?}"
            );
        }
        assert!(locked(&rig.plane.sent).is_empty(), "nothing ran");

        locked(&rig.plane.answers).extend([
            Ok(reply(&store.id)),
            Err(AppError::NotFound),
            Err(AppError::Internal("the provider dropped the upload")),
        ]);
        let settled = rig
            .calls
            .ingest(&actor, &store.id, notes(), Some("k-settled"))
            .await
            .unwrap();
        assert_eq!(
            settled.file_id, "file-scripted",
            "a failed settle keeps the reply"
        );
        assert_eq!(
            locked(&records.settled).clone(),
            vec!["file-scripted".to_owned()]
        );
        let refused = rig
            .calls
            .ingest(&actor, &store.id, notes(), Some("k-refused"))
            .await;
        assert!(
            matches!(refused, Err(OwnerCallFailure::Call(AppError::NotFound))),
            "{refused:?}"
        );
        assert_eq!(
            records.released.load(Ordering::SeqCst),
            1,
            "a refusal before any work releases the key"
        );
        let failed = rig
            .calls
            .ingest(&actor, &store.id, notes(), Some("k-failed"))
            .await;
        assert!(
            matches!(failed, Err(OwnerCallFailure::Call(AppError::Internal(_)))),
            "{failed:?}"
        );
        assert_eq!(
            records.released.load(Ordering::SeqCst),
            1,
            "a failure that may follow stored work keeps the key pending"
        );
        assert_eq!(locked(&rig.plane.sent).len(), 3);
        v.close().await;
    })
    .await;
}
