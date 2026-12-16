//! Opens the secrets of a destination (plan D5): the `integration_secret` credential the
//! destination references, decrypted through the credential service and its plaintext cache.
//! Before anything is decrypted the credential is bound to the destination: it must belong to
//! the destination's own scope (a platform destination uses platform credentials, an
//! organization, team or key destination its organization's) and its `allowed_origins` must
//! cover the destination's current endpoint. The values live only as long as the caller keeps
//! the returned map.

use std::collections::BTreeMap;
use std::sync::Arc;

use futures_util::future::BoxFuture;
use litellm_domain::credential::{CredentialKind, CredentialPayload, webhook_url};
use litellm_domain::ids::CredentialId;
use litellm_domain::integrations::binding::{
    BindingError, CredentialFacts, check_binding, check_owner, endpoint_of, origin_allowed,
    scope_owner,
};
use litellm_domain::secret_ref::SecretField;
use litellm_ports::config::CredentialRow;
use litellm_ports::credentials::CredentialRepo;
use litellm_ports::integration::IntegrationRecord;
use litellm_ports::secrets::{Envelope, EnvelopeError, SecretError, SecretResolver};
use litellm_util::secret::SecretValue;

use crate::config::SnapshotHandle;
use crate::secrets::{CredentialService, CredentialServiceError};

/// Why a destination's secrets could not be opened. No variant carries credential material.
/// `NotFound` covers both a missing credential and one that is not the destination's to use.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SecretOpenError {
    #[error("the destination's credential is not available to it")]
    NotFound,
    #[error("the destination's credential cannot be opened")]
    Invalid,
    #[error("an external secret reference is only allowed on global destinations")]
    ReferenceNotAllowed,
    #[error("the destination endpoint is not an allowed origin of its credential")]
    OriginNotAllowed,
    #[error("the secret backend is unavailable")]
    Unavailable,
}

impl From<BindingError> for SecretOpenError {
    fn from(error: BindingError) -> Self {
        match error {
            BindingError::NotFound => Self::NotFound,
            BindingError::OriginNotAllowed => Self::OriginNotAllowed,
        }
    }
}

/// The secrets of a destination, by name.
pub trait IntegrationSecrets: Send + Sync {
    /// Checks, without decrypting, that the destination's credential (if any) belongs to its
    /// scope and covers its endpoint. Destination writes call it so a bad configuration is
    /// refused when it is stored; every send goes through [`IntegrationSecrets::open`], which
    /// repeats it against the current record.
    fn authorize<'a>(
        &'a self,
        rec: &'a IntegrationRecord,
    ) -> BoxFuture<'a, Result<(), SecretOpenError>>;

    fn open<'a>(
        &'a self,
        rec: &'a IntegrationRecord,
    ) -> BoxFuture<'a, Result<BTreeMap<String, SecretValue>, SecretOpenError>>;

    /// The incoming webhook URL of a Slack or Teams alert channel: the `webhook_url` credential
    /// `rec` references, bound to `rec`'s scope and to one of the credential's allowed origins.
    /// [`IntegrationSecrets::open`] never opens such a credential. A store without webhook
    /// credentials has none (fail closed).
    fn open_webhook_url<'a>(
        &'a self,
        _rec: &'a IntegrationRecord,
    ) -> BoxFuture<'a, Result<SecretValue, SecretOpenError>> {
        Box::pin(async { Err(SecretOpenError::NotFound) })
    }
}

/// Where stored credential rows are found, whatever their owner: the caller decides whether
/// the owner fits.
pub trait CredentialRows: Send + Sync {
    fn row(&self, id: CredentialId) -> Option<CredentialRow>;
}

impl CredentialRows for SnapshotHandle {
    fn row(&self, id: CredentialId) -> Option<CredentialRow> {
        let snapshot = self.load();
        snapshot
            .global
            .credentials
            .iter()
            .chain(
                snapshot
                    .orgs
                    .values()
                    .flat_map(|org| org.credentials.iter()),
            )
            .find(|row| row.id == id)
            .cloned()
    }
}

pub struct SecretOpener<R: CredentialRepo, E: Envelope, S: SecretResolver, C: CredentialRows> {
    service: Arc<CredentialService<R, E>>,
    resolver: S,
    rows: C,
}

impl<R: CredentialRepo, E: Envelope, S: SecretResolver, C: CredentialRows>
    SecretOpener<R, E, S, C>
{
    pub fn new(service: Arc<CredentialService<R, E>>, resolver: S, rows: C) -> Self {
        Self {
            service,
            resolver,
            rows,
        }
    }

    /// The destination's credential row once it is bound to the destination, `None` when the
    /// destination has no credential.
    fn bound_row(&self, rec: &IntegrationRecord) -> Result<Option<CredentialRow>, SecretOpenError> {
        let Some(id) = rec.credential_id else {
            return Ok(None);
        };
        let row = self.rows.row(id).ok_or(SecretOpenError::NotFound)?;
        let facts = CredentialFacts {
            owner_org: row.owner_org,
            owner_user: row.owner_user_id,
            allowed_origins: &row.allowed_origins,
        };
        // A `webhook_url` credential is only ever opened as the URL of a Slack or Teams alert
        // channel (`open_webhook_url`): no destination can template it into a request.
        if row.kind == CredentialKind::WebhookUrl {
            return Err(SecretOpenError::NotFound);
        }
        check_binding(&rec.scope, endpoint_of(&rec.config).as_ref(), facts)?;
        Ok(Some(row))
    }

    /// The URL of the `webhook_url` credential `rec` references, once the credential is its own
    /// scope's and the URL is a valid webhook URL on one of its allowed origins (ruling 147,
    /// C1-1).
    async fn webhook_url_of(
        &self,
        rec: &IntegrationRecord,
    ) -> Result<SecretValue, SecretOpenError> {
        let id = rec.credential_id.ok_or(SecretOpenError::NotFound)?;
        let row = self.rows.row(id).ok_or(SecretOpenError::NotFound)?;
        check_owner(
            &rec.scope,
            CredentialFacts {
                owner_org: row.owner_org,
                owner_user: row.owner_user_id,
                allowed_origins: &row.allowed_origins,
            },
        )?;
        let CredentialPayload::WebhookUrl(webhook) =
            self.service.open(&row).await.map_err(service_error)?
        else {
            return Err(SecretOpenError::Invalid);
        };
        let value = self
            .plain(webhook.url, scope_owner(&rec.scope).is_none())
            .await?;
        let parsed = webhook_url(value.expose()).map_err(|_| SecretOpenError::Invalid)?;
        if !origin_allowed(&row.allowed_origins, &parsed) {
            return Err(SecretOpenError::OriginNotAllowed);
        }
        Ok(value)
    }

    async fn plain(
        &self,
        field: SecretField,
        platform: bool,
    ) -> Result<SecretValue, SecretOpenError> {
        match field {
            SecretField::Inline(value) => Ok(value),
            SecretField::Reference(_) if !platform => Err(SecretOpenError::ReferenceNotAllowed),
            SecretField::Reference(reference) => self
                .resolver
                .resolve(&reference)
                .await
                .map_err(resolve_error),
        }
    }

    async fn open_secrets(
        &self,
        rec: &IntegrationRecord,
    ) -> Result<BTreeMap<String, SecretValue>, SecretOpenError> {
        let Some(row) = self.bound_row(rec)? else {
            return Ok(BTreeMap::new());
        };
        let platform = scope_owner(&rec.scope).is_none();
        let CredentialPayload::IntegrationSecret(secrets) =
            self.service.open(&row).await.map_err(service_error)?
        else {
            return Err(SecretOpenError::Invalid);
        };
        let mut opened = BTreeMap::new();
        for (name, field) in secrets.values {
            opened.insert(name, self.plain(field, platform).await?);
        }
        Ok(opened)
    }
}

impl<R: CredentialRepo, E: Envelope, S: SecretResolver, C: CredentialRows> IntegrationSecrets
    for SecretOpener<R, E, S, C>
{
    fn authorize<'a>(
        &'a self,
        rec: &'a IntegrationRecord,
    ) -> BoxFuture<'a, Result<(), SecretOpenError>> {
        Box::pin(async move { self.bound_row(rec).map(|_| ()) })
    }

    fn open<'a>(
        &'a self,
        rec: &'a IntegrationRecord,
    ) -> BoxFuture<'a, Result<BTreeMap<String, SecretValue>, SecretOpenError>> {
        Box::pin(self.open_secrets(rec))
    }

    fn open_webhook_url<'a>(
        &'a self,
        rec: &'a IntegrationRecord,
    ) -> BoxFuture<'a, Result<SecretValue, SecretOpenError>> {
        Box::pin(self.webhook_url_of(rec))
    }
}

fn service_error(error: CredentialServiceError) -> SecretOpenError {
    match error {
        CredentialServiceError::Envelope(EnvelopeError::Resolve(SecretError::Transport(_))) => {
            SecretOpenError::Unavailable
        }
        _ => SecretOpenError::Invalid,
    }
}

fn resolve_error(error: SecretError) -> SecretOpenError {
    match error {
        SecretError::Transport(_) => SecretOpenError::Unavailable,
        _ => SecretOpenError::Invalid,
    }
}
