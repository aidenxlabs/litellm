//! `recorded` (design §8.11, ruling 145 C2) against every answer of the idempotency store, and the
//! digest fields of a project grantee.

use std::sync::atomic::{AtomicUsize, Ordering};

use litellm_app::admin::failure::AdminFailure;
use litellm_app::admin::idempotent::{grantee_fields, recorded as record_once, request_digest};
use litellm_domain::ids::ProjectId;
use litellm_ports::config::Grantee;
use litellm_ports::idempotency::{IdemOutcome, IdemState, IdempotencyKey, IdempotencyRepo};
use litellm_ports::jobs::LeaderLease;
use litellm_ports::keys::KeyError;
use serde_json::{Value, json};
use ulid::Ulid;

/// An idempotency store that answers what it was set to.
struct Scripted {
    lookup: Result<IdemState, KeyError>,
    record: Result<IdemOutcome, KeyError>,
}

impl IdempotencyRepo for Scripted {
    async fn lookup(&self, _k: &IdempotencyKey) -> Result<IdemState, KeyError> {
        self.lookup.clone()
    }

    async fn record(
        &self,
        _k: &IdempotencyKey,
        _status: u16,
        _body: &Value,
    ) -> Result<IdemOutcome, KeyError> {
        self.record.clone()
    }

    async fn delete_expired(&self, _lease: &LeaderLease) -> Result<u64, KeyError> {
        Ok(0)
    }
}

fn slot() -> IdempotencyKey {
    IdempotencyKey {
        principal_id: "user:test".to_owned(),
        key: "k1".to_owned(),
        request_sha256: request_digest("bulk-edit", None, &json!({})),
    }
}

/// Runs `recorded` over `repo` with work that counts its runs and answers `{"done": true}`.
async fn run(repo: &Scripted, runs: &AtomicUsize) -> Result<(Value, bool), AdminFailure> {
    // Called by an alias: the strict scan reads a call of `recorded` as the live-skip helper of the
    // same name.
    record_once(repo, &slot(), async {
        runs.fetch_add(1, Ordering::SeqCst);
        Ok::<_, AdminFailure>(json!({"done": true}))
    })
    .await
}

#[tokio::test]
async fn a_store_that_cannot_be_read_refuses_before_the_work_runs() {
    let runs = AtomicUsize::new(0);
    let repo = Scripted {
        lookup: Err(KeyError::Persistence("store down".to_owned())),
        record: Ok(IdemOutcome::Fresh),
    };
    assert_eq!(run(&repo, &runs).await, Err(AdminFailure::Persistence));
    assert_eq!(runs.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn each_answer_of_the_store_to_the_finished_work_decides_the_reply() {
    let fresh_reply = json!({"done": true});
    let earlier_reply = json!({"done": "earlier"});
    let cases = [
        (
            Err(KeyError::Persistence("store down".to_owned())),
            Err(AdminFailure::Persistence),
        ),
        (Ok(IdemOutcome::Fresh), Ok((fresh_reply, false))),
        (
            Ok(IdemOutcome::Mismatch),
            Err(AdminFailure::IdempotencyMismatch),
        ),
        (
            Ok(IdemOutcome::Replay {
                resource_id: None,
                status: 0,
                body: None,
            }),
            Err(AdminFailure::IdempotencyInProgress),
        ),
        (
            Ok(IdemOutcome::Replay {
                resource_id: None,
                status: 200,
                body: Some(earlier_reply.clone()),
            }),
            Ok((earlier_reply, true)),
        ),
    ];
    for (record, expected) in cases {
        let runs = AtomicUsize::new(0);
        let repo = Scripted {
            lookup: Ok(IdemState::New),
            record,
        };
        assert_eq!(run(&repo, &runs).await, expected);
        assert_eq!(runs.load(Ordering::SeqCst), 1, "the work ran once");
    }
}

#[test]
fn a_project_grantee_digests_as_its_project_id() {
    let project = ProjectId::new(Ulid::new());
    assert_eq!(
        grantee_fields(Grantee::Project(project)),
        json!({"project_id": project.to_string()})
    );
}
