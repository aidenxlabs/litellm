//! Credentials for the management API (design §8.11.4, §8.13; plan P10 Task 16): authorization,
//! audit and metadata-only reads over the existing envelope-encryption service. A credential's
//! payload is accepted on create and update and never read back: nothing here returns, logs or
//! audits it.

use std::future::Future;
use std::sync::Arc;

use litellm_domain::authz::{Action, AdminResource};
use litellm_domain::credential::{CredentialError, CredentialKind, validate_allowed_origins};
use litellm_domain::ids::{CredentialId, EventId, OrgId};
use litellm_domain::integrations::binding::origin_matches;
use litellm_domain::router::policy::Endpoint;
use litellm_ports::admin::{CredentialAdminRepo, ListScope, ProviderDirectory};
pub use litellm_ports::admin::{CredentialMeta, DeploymentRef};
use litellm_ports::clock::IdGen;
use litellm_ports::config::ConfigScope;
use litellm_ports::credentials::{AuditedCredentialRepo, CredentialRepoError};
use litellm_ports::provider::CredentialOffer;
use litellm_ports::secrets::{Envelope, KekStore};
use litellm_ports::tenancy::{Actor, AuditEntry, TenancyRepo};
use litellm_util::secret::SecretValue;
use url::Url;

use super::failure::AdminFailure;
use super::models::{Fields, allowed, field, list_scope, missing_write, repo_failure};
use super::scope::failure as tenancy_failure;
use super::tenancy::{Tenancy, audit_entry};
use crate::secrets::{CredentialService, CredentialServiceError};

/// A new credential. `payload` is the JSON document of its kind.
pub struct CredentialDraft {
    /// `None`: a platform credential.
    pub owner_org: Option<OrgId>,
    pub name: String,
    pub kind: CredentialKind,
    pub payload: SecretValue,
    pub allowed_provider: Option<String>,
    pub allowed_origins: Vec<String>,
    /// The upstream address as written; `check_address` parses it.
    pub base_url: Option<String>,
}

/// Names each required field that `payload` leaves out or blank; what a field holds is not repeated.
fn fail_blank(fields: &mut Fields, kind: CredentialKind, payload: &SecretValue) {
    for name in kind.blank_fields(payload.expose().as_bytes()) {
        fields.fail(&format!("payload.{name}"), "the field is required");
    }
}

/// The rules of a credential's upstream address; `Err` is why `base_url` is refused. The braces
/// are looked for in `raw` because `Url` percent-encodes them.
fn check_address(
    raw: &str,
    provider: Option<&str>,
    global: bool,
    origins: &[String],
) -> Result<Url, String> {
    let Some(provider) = provider else {
        return Err("an address needs `allowed_provider`".to_owned());
    };
    if raw.contains(['{', '}']) {
        return Err("a placeholder of the address is not filled in".to_owned());
    }
    let url = Url::parse(raw).map_err(|e| format!("invalid base_url: {e}"))?;
    let endpoint = Endpoint::Url {
        base_url: url.clone(),
    };
    endpoint
        .check_scheme(provider)
        .and_then(|()| endpoint.validate(global))
        .map_err(|e| e.to_string())?;
    if !origins.is_empty() && !origins.iter().any(|entry| origin_matches(entry, &url)) {
        return Err("the address is outside the origins the credential allows".to_owned());
    }
    Ok(url)
}

fn service_failure(error: CredentialServiceError) -> AdminFailure {
    match error {
        CredentialServiceError::Validation(
            e @ (CredentialError::OriginsRequired
            | CredentialError::InvalidOrigin
            | CredentialError::WebhookUrlOriginNotAllowed),
        ) => field("allowed_origins", &e.to_string()),
        CredentialServiceError::Validation(e) | CredentialServiceError::Payload(e) => {
            field("payload", &e.to_string())
        }
        CredentialServiceError::Repo(CredentialRepoError::DuplicateName) => field(
            "name",
            "a credential with this name already exists for the owner",
        ),
        CredentialServiceError::Repo(CredentialRepoError::VersionConflict) => {
            AdminFailure::VersionConflict
        }
        CredentialServiceError::Repo(CredentialRepoError::StaleKek) => AdminFailure::KekRotating,
        other @ (CredentialServiceError::Envelope(_)
        | CredentialServiceError::Repo(CredentialRepoError::Db(_))) => {
            tracing::error!(error = %other, "a credential write failed");
            AdminFailure::Persistence
        }
    }
}

/// Credential management.
pub struct CredentialsAdmin<A, CR: AuditedCredentialRepo, E: Envelope, K, TR: TenancyRepo, G: IdGen>
{
    repo: A,
    service: Arc<CredentialService<CR, E>>,
    kek: K,
    tenancy: Tenancy<TR, G>,
    ids: G,
    providers: Arc<dyn ProviderDirectory>,
}

impl<A, CR, E, K, TR, G> CredentialsAdmin<A, CR, E, K, TR, G>
where
    A: CredentialAdminRepo,
    CR: AuditedCredentialRepo,
    E: Envelope,
    K: KekStore,
    TR: TenancyRepo,
    G: IdGen,
{
    pub fn new(
        repo: A,
        service: Arc<CredentialService<CR, E>>,
        kek: K,
        tenancy: Tenancy<TR, G>,
        ids: G,
        providers: Arc<dyn ProviderDirectory>,
    ) -> Self {
        Self {
            repo,
            service,
            kek,
            tenancy,
            ids,
            providers,
        }
    }

    fn audit(&self, actor: &Actor) -> AuditEntry {
        audit_entry(actor, EventId::new(self.ids.ulid()))
    }

    async fn active_kek(&self) -> Result<litellm_ports::secrets::KekId, AdminFailure> {
        self.kek
            .state()
            .await
            .map(|state| state.active)
            .map_err(|error| {
                tracing::error!(%error, "the key encryption key state could not be read");
                AdminFailure::Persistence
            })
    }

    /// The credential, for a caller who may read the credentials of its owner; anyone else sees
    /// no credential.
    async fn readable(
        &self,
        actor: &Actor,
        id: CredentialId,
    ) -> Result<CredentialMeta, AdminFailure> {
        let meta = self
            .repo
            .credential(id)
            .await
            .map_err(repo_failure)?
            .ok_or(AdminFailure::NotFound)?;
        if allowed(
            actor,
            Action::Read(AdminResource::Credentials),
            meta.owner_org,
        ) {
            Ok(meta)
        } else {
            Err(AdminFailure::NotFound)
        }
    }

    /// The credential, for a caller who may write the credentials of its owner; a missing or
    /// foreign credential is refused the same way (D3).
    async fn writable(
        &self,
        actor: &Actor,
        id: CredentialId,
    ) -> Result<CredentialMeta, AdminFailure> {
        let meta = self
            .repo
            .credential(id)
            .await
            .map_err(repo_failure)?
            .ok_or_else(|| missing_write(actor, AdminResource::Credentials))?;
        if allowed(
            actor,
            Action::Write(AdminResource::Credentials),
            meta.owner_org,
        ) {
            Ok(meta)
        } else {
            Err(AdminFailure::Forbidden)
        }
    }

    pub async fn get(
        &self,
        actor: &Actor,
        id: CredentialId,
    ) -> Result<CredentialMeta, AdminFailure> {
        self.readable(actor, id).await
    }

    pub async fn list(
        &self,
        actor: &Actor,
        after: Option<CredentialId>,
        limit: u32,
    ) -> Result<Vec<CredentialMeta>, AdminFailure> {
        let Some(scope) = list_scope(actor, AdminResource::Credentials) else {
            return Ok(Vec::new());
        };
        self.repo
            .credentials(&scope, after, limit)
            .await
            .map_err(repo_failure)
    }

    pub async fn create(
        &self,
        actor: &Actor,
        draft: CredentialDraft,
    ) -> Result<CredentialMeta, AdminFailure> {
        if !allowed(
            actor,
            Action::Write(AdminResource::Credentials),
            draft.owner_org,
        ) {
            return Err(AdminFailure::Forbidden);
        }
        let (provider, base_url) = self.check_draft(&draft)?;
        let scope = draft
            .owner_org
            .map_or(ConfigScope::Global, ConfigScope::Org);
        let kek = self.active_kek().await?;
        let id = self
            .service
            .create_audited(
                &self.audit(actor),
                scope,
                &draft.name,
                draft.kind,
                draft.payload.expose().as_bytes(),
                provider,
                draft.allowed_origins,
                base_url,
                &kek,
            )
            .await
            .map_err(service_failure)?;
        self.repo
            .credential(id)
            .await
            .map_err(repo_failure)?
            .ok_or(AdminFailure::Persistence)
    }

    /// The document rules of a new credential; returns the id of the provider it is bound to and
    /// its parsed address.
    fn check_draft(
        &self,
        draft: &CredentialDraft,
    ) -> Result<(Option<String>, Option<Url>), AdminFailure> {
        let mut fields = Fields::default();
        if draft.kind.creatable() {
            fail_blank(&mut fields, draft.kind, &draft.payload);
        } else {
            fields.fail("kind", "this kind of credential is not created here");
        }
        if draft.name.trim().is_empty() {
            fields.fail("name", "the name is empty");
        }
        let provider = match draft.allowed_provider.as_deref() {
            None => None,
            Some(name) => {
                let canonical = self.providers.canonical(name);
                match canonical.as_deref() {
                    None => fields.fail("allowed_provider", "no adapter answers to this provider"),
                    Some(id) => {
                        let offers = self.providers.credentials(id);
                        if draft.kind.creatable() && !CredentialOffer::takes(&offers, draft.kind) {
                            fields.fail("kind", "the provider takes no credential of this kind");
                        }
                    }
                }
                canonical
            }
        };
        let base_url = draft.base_url.as_deref().and_then(|raw| {
            // An address is not held to origins that are refused themselves.
            let origins: &[String] =
                match validate_allowed_origins(draft.kind, &draft.allowed_origins) {
                    Ok(()) => &draft.allowed_origins,
                    Err(error) => {
                        fields.fail("allowed_origins", &error.to_string());
                        &[]
                    }
                };
            check_address(
                raw,
                // An unknown name is refused above; its address is judged under the name given.
                provider.as_deref().or(draft.allowed_provider.as_deref()),
                draft.owner_org.is_none(),
                origins,
            )
            .map_err(|reason| fields.fail("base_url", &reason))
            .ok()
        });
        fields.finish()?;
        Ok((provider, base_url))
    }

    /// Replaces the payload of a credential; returns the new version and nothing else.
    pub async fn update_payload(
        &self,
        actor: &Actor,
        id: CredentialId,
        expected_version: u64,
        payload: SecretValue,
    ) -> Result<u64, AdminFailure> {
        let meta = self.writable(actor, id).await?;
        if meta.version != expected_version {
            return Err(AdminFailure::VersionConflict);
        }
        let mut fields = Fields::default();
        fail_blank(&mut fields, meta.kind, &payload);
        fields.finish()?;
        let scope = meta.owner_org.map_or(ConfigScope::Global, ConfigScope::Org);
        let kek = self.active_kek().await?;
        self.service
            .update_payload_audited(
                &self.audit(actor),
                id,
                expected_version,
                meta.kind,
                scope,
                payload.expose().as_bytes(),
                &kek,
            )
            .await
            .map_err(service_failure)
    }

    pub async fn rename(
        &self,
        actor: &Actor,
        id: CredentialId,
        expected_version: u64,
        name: &str,
    ) -> Result<u64, AdminFailure> {
        let meta = self.writable(actor, id).await?;
        if meta.version != expected_version {
            return Err(AdminFailure::VersionConflict);
        }
        if name.trim().is_empty() {
            return Err(field("name", "the name is empty"));
        }
        self.repo
            .rename(&self.audit(actor), id, expected_version, name)
            .await
            .map_err(repo_failure)
    }

    /// Sets or, with `None`, clears the upstream address of a credential.
    pub async fn set_base_url(
        &self,
        actor: &Actor,
        id: CredentialId,
        expected_version: u64,
        base_url: Option<String>,
    ) -> Result<u64, AdminFailure> {
        let meta = self.writable(actor, id).await?;
        if meta.version != expected_version {
            return Err(AdminFailure::VersionConflict);
        }
        // A stored credential may name its provider by an alias.
        let provider = meta.allowed_provider.as_deref().map(|name| {
            self.providers
                .canonical(name)
                .unwrap_or_else(|| name.to_owned())
        });
        let base_url = base_url
            .map(|raw| {
                check_address(
                    &raw,
                    provider.as_deref(),
                    meta.owner_org.is_none(),
                    &meta.allowed_origins,
                )
            })
            .transpose()
            .map_err(|reason| field("base_url", &reason))?;
        self.repo
            .set_base_url(&self.audit(actor), id, expected_version, base_url.as_ref())
            .await
            .map_err(repo_failure)
    }

    /// Deletes a credential no deployment uses.
    pub async fn delete(&self, actor: &Actor, id: CredentialId) -> Result<(), AdminFailure> {
        self.writable(actor, id).await?;
        self.tenancy
            .delete_credential(actor, id)
            .await
            .map(|_| ())
            .map_err(tenancy_failure)
    }

    /// The live deployments that use the credential, of the organizations the caller reads.
    pub async fn usage(
        &self,
        actor: &Actor,
        id: CredentialId,
    ) -> Result<Vec<DeploymentRef>, AdminFailure> {
        self.readable(actor, id).await?;
        let scope = match list_scope(actor, AdminResource::Deployments) {
            Some(scope) => scope,
            None => ListScope::Orgs(Vec::new()),
        };
        self.repo.usage(id, &scope).await.map_err(repo_failure)
    }
}

/// What the HTTP layer needs from credential management.
pub trait CredentialsFlows: Send + Sync + 'static {
    fn get(
        &self,
        actor: &Actor,
        id: CredentialId,
    ) -> impl Future<Output = Result<CredentialMeta, AdminFailure>> + Send;
    fn list(
        &self,
        actor: &Actor,
        after: Option<CredentialId>,
        limit: u32,
    ) -> impl Future<Output = Result<Vec<CredentialMeta>, AdminFailure>> + Send;
    fn create(
        &self,
        actor: &Actor,
        draft: CredentialDraft,
    ) -> impl Future<Output = Result<CredentialMeta, AdminFailure>> + Send;
    fn update_payload(
        &self,
        actor: &Actor,
        id: CredentialId,
        expected_version: u64,
        payload: SecretValue,
    ) -> impl Future<Output = Result<u64, AdminFailure>> + Send;
    fn rename(
        &self,
        actor: &Actor,
        id: CredentialId,
        expected_version: u64,
        name: &str,
    ) -> impl Future<Output = Result<u64, AdminFailure>> + Send;
    fn set_base_url(
        &self,
        actor: &Actor,
        id: CredentialId,
        expected_version: u64,
        base_url: Option<String>,
    ) -> impl Future<Output = Result<u64, AdminFailure>> + Send;
    fn delete(
        &self,
        actor: &Actor,
        id: CredentialId,
    ) -> impl Future<Output = Result<(), AdminFailure>> + Send;
    fn usage(
        &self,
        actor: &Actor,
        id: CredentialId,
    ) -> impl Future<Output = Result<Vec<DeploymentRef>, AdminFailure>> + Send;
}

impl<A, CR, E, K, TR, G> CredentialsFlows for CredentialsAdmin<A, CR, E, K, TR, G>
where
    A: CredentialAdminRepo + 'static,
    CR: AuditedCredentialRepo + 'static,
    E: Envelope + 'static,
    K: KekStore + 'static,
    TR: TenancyRepo + 'static,
    G: IdGen + 'static,
{
    async fn get(&self, actor: &Actor, id: CredentialId) -> Result<CredentialMeta, AdminFailure> {
        CredentialsAdmin::get(self, actor, id).await
    }

    async fn list(
        &self,
        actor: &Actor,
        after: Option<CredentialId>,
        limit: u32,
    ) -> Result<Vec<CredentialMeta>, AdminFailure> {
        CredentialsAdmin::list(self, actor, after, limit).await
    }

    async fn create(
        &self,
        actor: &Actor,
        draft: CredentialDraft,
    ) -> Result<CredentialMeta, AdminFailure> {
        CredentialsAdmin::create(self, actor, draft).await
    }

    async fn update_payload(
        &self,
        actor: &Actor,
        id: CredentialId,
        expected_version: u64,
        payload: SecretValue,
    ) -> Result<u64, AdminFailure> {
        CredentialsAdmin::update_payload(self, actor, id, expected_version, payload).await
    }

    async fn rename(
        &self,
        actor: &Actor,
        id: CredentialId,
        expected_version: u64,
        name: &str,
    ) -> Result<u64, AdminFailure> {
        CredentialsAdmin::rename(self, actor, id, expected_version, name).await
    }

    async fn set_base_url(
        &self,
        actor: &Actor,
        id: CredentialId,
        expected_version: u64,
        base_url: Option<String>,
    ) -> Result<u64, AdminFailure> {
        CredentialsAdmin::set_base_url(self, actor, id, expected_version, base_url).await
    }

    async fn delete(&self, actor: &Actor, id: CredentialId) -> Result<(), AdminFailure> {
        CredentialsAdmin::delete(self, actor, id).await
    }

    async fn usage(
        &self,
        actor: &Actor,
        id: CredentialId,
    ) -> Result<Vec<DeploymentRef>, AdminFailure> {
        CredentialsAdmin::usage(self, actor, id).await
    }
}
