//! Idempotency records of management writes (design §8.11; plan D28, R3).
//!
//! A record is written only inside the business transaction it guards (the issuing
//! [`crate::keys::KeyRepo`] methods and every create that returns [`Guarded`]), so a rolled-back
//! write leaves no record and the same key can be retried. Work that is not one PostgreSQL
//! transaction and is harmless to repeat claims and completes its record in one transaction after
//! the work ([`IdempotencyRepo::record`]). Records hold the request digest, the completion flag
//! and the resource id; a response carrying key plaintext is never stored.

use std::future::Future;

use jiff::SignedDuration;
use litellm_domain::authz::Caller;

use crate::jobs::LeaderLease;
use crate::keys::KeyError;
use crate::tenancy::Actor;

/// How long a record answers retries (D28); the cleanup job deletes it afterwards.
pub const RETENTION: SignedDuration = SignedDuration::from_hours(24);

/// One caller's idempotency key and the digest of the request it was first used with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdempotencyKey {
    /// `user:<ulid>` or `key:<ulid>`.
    pub principal_id: String,
    pub key: String,
    /// sha256 of the canonical request JSON with secret fields removed.
    pub request_sha256: [u8; 32],
}

/// What a live (unexpired) record says about a request.
#[derive(Debug, Clone, PartialEq)]
pub enum IdemState {
    /// No live record: the write may run.
    New,
    /// A record with the same request digest exists.
    InFlightOrCompleted {
        resource_id: Option<String>,
        response: Option<serde_json::Value>,
    },
    /// The key was used with a different request (422).
    Mismatch,
}

pub trait IdempotencyRepo: Send + Sync {
    /// The live record of `k`, compared against its request digest.
    fn lookup(
        &self,
        k: &IdempotencyKey,
    ) -> impl Future<Output = Result<IdemState, KeyError>> + Send;

    /// Claims and completes the record of `k` with the answer of work that already ran, in one
    /// transaction, for a request whose work is not one transaction of its own (a bulk edit that
    /// commits item by item, an import that commits record by record, a cache retirement). Only
    /// work whose repetition is harmless records this way: a request that dies between its work
    /// and this call leaves no record, so the retry runs the work again. `Fresh` means this
    /// answer is now the record; a concurrent request that recorded first is `Replay` with its
    /// answer, or `Mismatch` when it carried another request.
    fn record(
        &self,
        k: &IdempotencyKey,
        status: u16,
        body: &serde_json::Value,
    ) -> impl Future<Output = Result<IdemOutcome, KeyError>> + Send;

    /// Deletes the expired records in one transaction that starts with the lease's fence
    /// (`KeyError::Fenced` for a deposed leader); returns how many went.
    fn delete_expired(
        &self,
        lease: &LeaderLease,
    ) -> impl Future<Output = Result<u64, KeyError>> + Send;
}

/// Records of work whose side effect lies outside PostgreSQL and must not run twice: an upstream
/// OAuth client registration (design §8.11, ruling 150). Unlike every other record, the claim is
/// committed unfinished before the work (the pending record), and completed afterwards in a
/// transaction of its own.
pub trait PendingRecords: Send + Sync {
    /// Claims `k` and commits the record unfinished in one transaction. `Fresh`: the work may run.
    /// A live record of the same request is `Replay` (status 0 and no body while it is pending);
    /// one of another request is `Mismatch`.
    fn hold<'a>(
        &'a self,
        k: &'a IdempotencyKey,
    ) -> futures_util::future::BoxFuture<'a, Result<IdemOutcome, KeyError>>;

    /// Completes the pending record of `k` in one transaction with the id of what the work made
    /// and the 201 reply `body`, which carries no secret.
    fn settle<'a>(
        &'a self,
        k: &'a IdempotencyKey,
        resource_id: &'a str,
        body: &'a serde_json::Value,
    ) -> futures_util::future::BoxFuture<'a, Result<(), KeyError>>;

    /// Deletes the pending record of `k` after work that provably did nothing, so the key can be
    /// retried; a completed record is never deleted.
    fn release<'a>(
        &'a self,
        k: &'a IdempotencyKey,
    ) -> futures_util::future::BoxFuture<'a, Result<(), KeyError>>;
}

/// The idempotency principal of `actor`: `user:<ulid>`, `key:<ulid>`, `external:<audit id>` or
/// `master_key`.
pub fn principal_id(actor: &Actor) -> String {
    match &actor.subject.caller {
        Caller::Session { user } => format!("user:{user}"),
        Caller::Key { key, .. } => format!("key:{key}"),
        Caller::External {
            user: Some(user), ..
        } => format!("user:{user}"),
        Caller::External { user: None, .. } => format!("external:{}", actor.audit_id),
        Caller::MasterKey => "master_key".to_owned(),
    }
}

/// What claiming the slot of a request found (plan P10 Task 5).
#[derive(Debug, Clone, PartialEq)]
pub enum IdemOutcome {
    /// The slot is now this transaction's: run the write, then finish the record.
    Fresh,
    /// The same request already completed: answer with what it answered. A response that carried
    /// a secret was stored without its body (`body = None`) and is never replayed.
    Replay {
        resource_id: Option<String>,
        status: u16,
        body: Option<serde_json::Value>,
    },
    /// The key was used with a different request (422).
    Mismatch,
}

/// Whether a route must carry `Idempotency-Key`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequiredPolicy {
    Required,
    Optional,
}

/// A failed idempotency claim or finish; the text is for the log, never the response.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("idempotency persistence failed: {0}")]
pub struct IdemError(pub String);

/// What a create guarded by an `Idempotency-Key` answered (design §8.11). The claim, the write and
/// the completed record are one transaction of the repository, so a create that dies before its
/// commit leaves neither the resource nor the record.
#[derive(Debug, Clone, PartialEq)]
pub enum Guarded<T> {
    /// The write ran in this request's transaction.
    New(T),
    /// A retry of the same request: what the first attempt created, read again.
    Replay(T),
    /// The key was used with a different request (422).
    Mismatch,
}
