//! One idempotency digest and header rule for every management write (design §8.11; plan P10
//! Task 5, D6, D28). The record itself is claimed and finished by the repository inside the
//! business transaction; this module decides what the header must be and what the request
//! digest is, so that every route and the key use cases agree, and records the reply of work that
//! is not one transaction ([`recorded`]).

use std::future::Future;

use litellm_ports::config::Grantee;
pub use litellm_ports::idempotency::principal_id;
use litellm_ports::idempotency::{
    IdemOutcome, IdemState, IdempotencyKey, IdempotencyRepo, RequiredPolicy,
};
use litellm_ports::tenancy::Actor;
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::failure::AdminFailure;

/// Runs `work` under the record of `k` for a request whose work is not one transaction and is
/// harmless to repeat (a bulk edit that commits item by item, an import that dedupes by record
/// id, a cache retirement; design §8.11, ruling 145 C2). A live record of the same request
/// answers its stored reply without running `work`; one of another request is a mismatch.
/// Otherwise `work` runs and its reply is claimed and completed in one transaction, so no
/// committed record is ever unfinished: a request that dies before that leaves no record and its
/// retry runs `work` again. A concurrent same-key request that recorded first wins: its reply is
/// answered. The flag says whether the reply is a replay.
pub async fn recorded<R, F, E>(repo: &R, k: &IdempotencyKey, work: F) -> Result<(Value, bool), E>
where
    R: IdempotencyRepo,
    F: Future<Output = Result<Value, E>>,
    E: From<AdminFailure>,
{
    // A stored reply without a body cannot be replayed (D28 keeps no secret-bearing body).
    let replayable = |body: Option<Value>| {
        body.filter(|body| !body.is_null())
            .ok_or(AdminFailure::Persistence)
    };
    match repo.lookup(k).await {
        Err(error) => {
            tracing::error!(%error, "an idempotency record could not be read");
            return Err(AdminFailure::Persistence.into());
        }
        Ok(IdemState::Mismatch) => return Err(AdminFailure::IdempotencyMismatch.into()),
        // A record without a response is still pending: another request holds the key.
        Ok(IdemState::InFlightOrCompleted { response: None, .. }) => {
            return Err(AdminFailure::IdempotencyInProgress.into());
        }
        Ok(IdemState::InFlightOrCompleted {
            response: Some(mut response),
            ..
        }) => {
            let body = response.get_mut("body").map(Value::take);
            return Ok((replayable(body)?, true));
        }
        Ok(IdemState::New) => {}
    }
    let reply = work.await?;
    match repo.record(k, 200, &reply).await {
        Err(error) => {
            tracing::error!(%error, "an idempotency record could not be completed");
            Err(AdminFailure::Persistence.into())
        }
        Ok(IdemOutcome::Fresh) => Ok((reply, false)),
        Ok(IdemOutcome::Mismatch) => Err(AdminFailure::IdempotencyMismatch.into()),
        Ok(IdemOutcome::Replay { status: 0, .. }) => {
            Err(AdminFailure::IdempotencyInProgress.into())
        }
        Ok(IdemOutcome::Replay { body, .. }) => Ok((replayable(body)?, true)),
    }
}

/// Request members never part of the digest (D28: secrets are not digested).
pub const SECRET_FIELDS: [&str; 5] = ["key", "api_key", "secret", "token", "password"];
/// `idempotency_keys.key` length bounds (DDL CHECK).
pub const IDEMPOTENCY_KEY_MAX: usize = 255;

/// The digest of a request: sha256 of the canonical JSON of `{"op", "target", "body"}`. The
/// operation and the target are part of it, so one key reused for another operation or target is
/// a mismatch even with an identical body.
pub fn request_digest(op: &str, target: Option<&str>, body: &Value) -> [u8; 32] {
    let envelope = serde_json::json!({"op": op, "target": target, "body": body});
    let mut canonical = String::new();
    canonical_json(&envelope, &mut canonical);
    Sha256::digest(canonical.as_bytes()).into()
}

/// Canonical JSON (D28): object members sorted by name, secret members dropped, no whitespace.
fn canonical_json(value: &Value, out: &mut String) {
    match value {
        Value::Object(map) => {
            let mut members: Vec<_> = map
                .iter()
                .filter(|(name, _)| !SECRET_FIELDS.contains(&name.as_str()))
                .collect();
            members.sort_by(|a, b| a.0.cmp(b.0));
            out.push('{');
            for (i, (name, member)) in members.into_iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&Value::String(name.clone()).to_string());
                out.push(':');
                canonical_json(member, out);
            }
            out.push('}');
        }
        Value::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                canonical_json(item, out);
            }
            out.push(']');
        }
        scalar => out.push_str(&scalar.to_string()),
    }
}

/// The record of a create whose `Idempotency-Key` is optional (design §8.11, §8.11 ruling 145
/// C2): `None` when the caller sent no key; otherwise the caller's principal, the key and the
/// digest of `op` over `body` (the fields the create is written with). A key that is empty or
/// longer than 255 bytes is refused, as [`resolve`] does.
pub fn create_key(
    actor: &Actor,
    op: &str,
    idem_key: Option<&str>,
    body: &Value,
) -> Result<Option<IdempotencyKey>, AdminFailure> {
    Ok(
        resolve(RequiredPolicy::Optional, idem_key)?.map(|key| IdempotencyKey {
            principal_id: principal_id(actor),
            key,
            request_sha256: request_digest(op, None, body),
        }),
    )
}

/// The digest fields of a grant's grantee, shared by every grant create (agents, prompts, sandbox
/// profiles, search tools) so that one grantee always digests the same.
pub fn grantee_fields(grantee: Grantee) -> Value {
    match grantee {
        Grantee::Org(org) => serde_json::json!({"org_id": org.to_string()}),
        Grantee::Team(team) => serde_json::json!({"team_id": team.to_string()}),
        Grantee::Project(project) => serde_json::json!({"project_id": project.to_string()}),
    }
}

/// The idempotency key of a request: `None` when the route does not require one and the caller
/// sent none; a key that is empty or longer than 255 bytes is refused as `invalid_request`, and a missing one on a required route is `IdempotencyKeyRequired`.
pub fn resolve(
    policy: RequiredPolicy,
    header: Option<&str>,
) -> Result<Option<String>, AdminFailure> {
    match (policy, header) {
        (RequiredPolicy::Required, None) => Err(AdminFailure::IdempotencyKeyRequired),
        (RequiredPolicy::Optional, None) => Ok(None),
        (_, Some(key)) if key.is_empty() || key.len() > IDEMPOTENCY_KEY_MAX => {
            Err(AdminFailure::InvalidRequest {
                reason: format!("Idempotency-Key must be 1 to {IDEMPOTENCY_KEY_MAX} bytes"),
            })
        }
        (_, Some(key)) => Ok(Some(key.to_owned())),
    }
}
