//! The standalone `audit_log` writer (design §6.1).

use futures_util::future::BoxFuture;
use litellm_domain::authz::JwtSubject;
use litellm_ports::audit::{AuditEntry, AuditError, AuditSink};
use litellm_util::redaction::{JsonKeys, REDACTED, default_redactor};
use serde_json::Value;
use sqlx::PgPool;

use crate::ids::to_uuid;
use crate::pools::PgPools;

/// `details` as every audit row stores it: each string passed through the secret redactor, so a
/// secret shape in free text (an echoed webhook reply, an upstream error) never reaches
/// `audit_log` or the outbox (design §8.9, ruling 147: security re-audit C1-3). Every writer of a
/// caller-supplied `details` goes through it. Fails closed: without a redactor no text is kept.
pub(crate) fn scrubbed(details: &Value) -> Value {
    match default_redactor() {
        Some(redactor) => redactor.redact_json(details, JsonKeys::Keep),
        None => {
            tracing::error!(event = "audit_redactor_unavailable");
            serde_json::json!({ "details": REDACTED })
        }
    }
}

/// [`scrubbed`] `details` with the JWT subject that acted through the actor's key (§8.21.8) under
/// `jwt_subject` (`{provider, subject}`). The gateway's value replaces any `jwt_subject` the writer
/// supplied; `details` that are not an object are kept under `details` beside it, so the subject
/// is never dropped. Without a subject this is [`scrubbed`].
pub(crate) fn attributed(details: &Value, jwt: Option<&JwtSubject>) -> Value {
    let kept = scrubbed(details);
    let Some(jwt) = jwt else {
        return kept;
    };
    let subject = serde_json::json!({
        "provider": jwt.provider.to_string(),
        "subject": jwt.subject,
    });
    match kept {
        Value::Object(mut map) => {
            map.insert("jwt_subject".to_owned(), subject);
            Value::Object(map)
        }
        other => serde_json::json!({ "details": other, "jwt_subject": subject }),
    }
}

/// Audit rows through the admin pool.
#[derive(Debug, Clone)]
pub struct PgAuditSink {
    pool: PgPool,
}

impl PgAuditSink {
    pub fn new(pools: &PgPools) -> PgAuditSink {
        PgAuditSink {
            pool: pools.admin().clone(),
        }
    }
}

impl AuditSink for PgAuditSink {
    fn record(&self, entry: AuditEntry) -> BoxFuture<'_, Result<(), AuditError>> {
        Box::pin(async move {
            sqlx::query!(
                "INSERT INTO audit_log
                   (id, actor_kind, actor_id, action, target_kind, target_id, org_id, details)
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
                to_uuid(entry.id.ulid()),
                entry.actor_kind.name(),
                entry.actor_id,
                entry.action,
                entry.target_kind,
                entry.target_id,
                entry.org.map(|org| to_uuid(org.ulid())),
                attributed(&entry.details, entry.jwt_subject.as_ref()),
            )
            .execute(&self.pool)
            .await
            .map(|_| ())
            .map_err(|error| {
                tracing::error!(event = "audit_write_failed", %error);
                AuditError::Persistence
            })
        })
    }
}
