//! Harness sessions (design §8.23.6): who may start, see and end one, the callback key it runs
//! under, and the reaper that ends the ones whose runner went silent or whose time ran out.
//!
//! A session key is issued with the session and lives no longer than it. Its plaintext goes to the
//! runner and nowhere else: it is not in a reply, a log line, a row or an audit entry. A session
//! the caller cannot see is `NotFound`, exactly like one that does not exist.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use futures_util::future::BoxFuture;
use litellm_domain::admission::scopes::PrincipalFacts;
use litellm_domain::authz::{JwtSubject, KeyScope, RoleGrant};
use litellm_domain::ids::{
    ApiKeyId, EventId, HarnessSessionId, MembershipId, ModelGroupId, OrgId, SandboxProfileId,
    ServiceAccountId, TagId,
};
use litellm_domain::integrations::{DeliveryError, EventBody, EventKind, IntegrationEvent};
use litellm_domain::responses::{Access, Owner, Viewer, owns_or_administers};
use litellm_domain::sandbox::harness::{Harness, PrecheckError, SessionRequest, precheck};
use litellm_domain::sandbox::profile::{EgressPolicy, EgressRule, SandboxProfile};
use litellm_domain::sandbox::session::{
    HarnessSessionState, NoModelInCommon, SessionEvent, harness_permitted, session_models,
};
use litellm_domain::sandbox::wire::{WireEgress, WireResources};
use litellm_ports::clock::{Clock, IdGen, SecretRng};
use litellm_ports::jobs::{JobError, JobName, LeaderLease};
use litellm_ports::keys::{KeyKind, KeyOrigin, KeyOwner, KeyWrite, NewKey};
use litellm_ports::platform::{
    AgentScope, HarnessRepoError, HarnessSessionRepo, HarnessSessionStats, NewHarnessSession,
    ParentGrants, SandboxProfileRepo, SessionTag, StoredHarnessSession,
};
use litellm_ports::sandbox::{HarnessCreate, HarnessRunner, RunnerError};
use litellm_ports::telemetry::{GaugeSample, ScrapeSource};
use litellm_ports::tenancy::{AuditActorKind, AuditEntry, NewTag};
use litellm_util::secret::SecretValue;
use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;
use url::Url;

use super::billing::{
    BillingScope, SandboxBillingError, SandboxTerms, SessionBilling, SessionEnd, TurnReport,
    TurnSettlement,
};
use crate::admin::keys::render_issued;
use crate::admin::visible_keyset;
use crate::auth::Principal;
use crate::integrations::InternalConsumer;
use crate::jobs::{Job, Schedule};
use crate::platform::principal_id;

const REAPER: JobName = JobName("harness_reaper");
const REAPER_PERIOD: Duration = Duration::from_secs(60);
const REAPER_ACTOR: &str = "harness-reaper";
const REAPER_PAGE: u32 = 100;
const RENEW_PAGE: u32 = 1000;
const SESSION_ROUTES: &str = "/harness/v1/*";
const HARNESS_TAG: &str = "harness";

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SessionError {
    #[error("not found")]
    NotFound,
    #[error("not permitted")]
    Forbidden,
    #[error("{0}")]
    Invalid(String),
    #[error("the sandbox runner is unavailable")]
    SandboxUnavailable,
    #[error("the sandbox quota is exceeded")]
    QuotaExceeded { retry_after: Duration },
    #[error("the session state is gone")]
    SessionStateLost,
    #[error("the hard budget cannot hold the session")]
    BudgetExceeded,
    #[error("the sandbox profile is not priced")]
    Unpriced,
    #[error("a turn is already running")]
    TurnInProgress,
    #[error("the session has no budget left for a turn")]
    NoTurnBudget,
    #[error("the service is unavailable")]
    Unavailable,
}

fn repo_error(error: HarnessRepoError) -> SessionError {
    match error {
        HarnessRepoError::NotFound => SessionError::NotFound,
        other => {
            tracing::error!(event = "harness_session_store_failed", error = %other);
            SessionError::Unavailable
        }
    }
}

pub(super) fn runner_error(error: RunnerError) -> SessionError {
    match error {
        RunnerError::QuotaExceeded { retry_after } => SessionError::QuotaExceeded { retry_after },
        RunnerError::Unavailable => SessionError::SandboxUnavailable,
        RunnerError::Rejected(reason) => {
            tracing::error!(event = "harness_runner_rejected", %reason);
            SessionError::SandboxUnavailable
        }
    }
}

impl From<PrecheckError> for SessionError {
    fn from(error: PrecheckError) -> SessionError {
        SessionError::Invalid(error.to_string())
    }
}

fn billing_error(error: SandboxBillingError) -> SessionError {
    match error {
        SandboxBillingError::BudgetExceeded => SessionError::BudgetExceeded,
        SandboxBillingError::Unpriced(_) => SessionError::Unpriced,
        SandboxBillingError::Forbidden => SessionError::Forbidden,
        SandboxBillingError::OutOfOrder { .. } => {
            SessionError::Invalid("the turn report is out of order".to_owned())
        }
        SandboxBillingError::NoReservation => SessionError::NoTurnBudget,
        SandboxBillingError::NotReady | SandboxBillingError::Unavailable => {
            SessionError::Unavailable
        }
    }
}

impl From<NoModelInCommon> for SessionError {
    fn from(error: NoModelInCommon) -> SessionError {
        SessionError::Invalid(error.to_string())
    }
}

/// The session lifetime when `harness.session_ttl` is unset; profile writes are checked against
/// the same value.
pub const DEFAULT_SESSION_TTL: Duration = Duration::from_secs(24 * 3600);

/// The lifetime a session is reserved, run and expired for: the client's `timeout_s` narrows the
/// profile's `max_session_seconds`; zero or above it is refused, never fitted (ruling 134).
fn session_lifetime(asked: Option<u32>, profile: &SandboxProfile) -> Result<u32, SessionError> {
    match asked {
        None => Ok(profile.max_session_seconds),
        Some(0) => Err(PrecheckError::TimeoutNotPositive.into()),
        Some(asked) if asked > profile.max_session_seconds => Err(SessionError::Invalid(format!(
            "timeout_s {asked} is above the profile's max_session_seconds {}",
            profile.max_session_seconds
        ))),
        Some(asked) => Ok(asked),
    }
}

/// The session lifetime held to the parent key's expiry, so a session never outlives the key it
/// runs under (design §8.23.6); a parent without an expiry leaves it as it is. A parent with less
/// than a second left starts no session.
fn within_parent(
    lifetime_secs: u32,
    parent_expires: Option<jiff::Timestamp>,
    now: jiff::Timestamp,
) -> Result<u32, SessionError> {
    let Some(expires) = parent_expires else {
        return Ok(lifetime_secs);
    };
    let left = u32::try_from(expires.duration_since(now).as_secs().max(0)).unwrap_or(u32::MAX);
    if left == 0 {
        return Err(SessionError::Forbidden);
    }
    Ok(lifetime_secs.min(left))
}

/// The longest turn of a session: the profile's turn cap, held within the session's own
/// lifetime (a turn cannot outlive its session).
fn session_turn_seconds(profile: &SandboxProfile, lifetime_secs: u32) -> u32 {
    profile.max_turn_seconds.min(lifetime_secs)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionConfig {
    pub heartbeat_timeout: Duration,
    pub max_ttl: Duration,
    pub settle_page: u32,
    pub callback_base_url: Url,
    pub default_resources: WireResources,
}

impl SessionConfig {
    pub fn new(callback_base_url: Url) -> SessionConfig {
        SessionConfig {
            heartbeat_timeout: Duration::from_secs(30),
            max_ttl: DEFAULT_SESSION_TTL,
            settle_page: 1000,
            callback_base_url,
            default_resources: WireResources {
                cpu_millis: 1000,
                memory_mib: 2048,
                pids: 512,
                tmp_disk_mib: 1024,
                max_lifetime_secs: 3600,
                idle_ttl_secs: 300,
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreateSession {
    pub request: SessionRequest,
    pub profile: SandboxProfileId,
    pub models: Vec<String>,
    pub model_group: Option<ModelGroupId>,
}

pub struct SessionParts<S, P, R, G, C, K, L> {
    pub sessions: S,
    pub profiles: P,
    pub runner: R,
    pub ids: G,
    pub clock: C,
    pub rng: K,
    pub billing: L,
}

pub struct SessionService<S, P, R, G, C, K, L> {
    sessions: S,
    profiles: P,
    runner: R,
    ids: G,
    clock: C,
    rng: K,
    billing: L,
    cfg: SessionConfig,
}

/// Who asks, as the session rules need to know them: the key the session runs under, its owner and
/// team, and the roles that decide who else may see a session (§8.15 ownership rule).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionCaller {
    pub org: litellm_domain::ids::OrgId,
    pub team: litellm_domain::ids::TeamId,
    pub project: Option<litellm_domain::ids::ProjectId>,
    pub user: Option<litellm_domain::ids::UserId>,
    pub key: Option<ApiKeyId>,
    pub service_account: Option<ServiceAccountId>,
    pub identity: String,
    /// The JWT subject acting through the key (§8.21.8), recorded in the audit rows of its writes.
    pub jwt_subject: Option<JwtSubject>,
    pub grants: Vec<RoleGrant>,
    pub membership: Option<MembershipId>,
    pub facts: PrincipalFacts,
}

impl SessionCaller {
    pub fn from_principal(principal: &Principal) -> SessionCaller {
        SessionCaller {
            org: principal.org,
            team: principal.team,
            project: principal.project,
            user: principal.user,
            key: principal.key,
            service_account: principal.service_account,
            identity: principal_id(principal).unwrap_or_default(),
            jwt_subject: principal.subject.caller.jwt_subject().cloned(),
            grants: principal.subject.grants.clone(),
            membership: principal.membership,
            facts: principal.facts.clone(),
        }
    }
}

/// Whether the parent key, its project and its team let a session run `harness`.
fn permits(grants: &ParentGrants, harness: Harness) -> bool {
    harness_permitted(
        &grants.key_harnesses,
        &grants.project_harnesses,
        &grants.team_harnesses,
        harness,
    )
}

fn scope_of(principal: &SessionCaller) -> AgentScope {
    AgentScope {
        org: principal.org,
        team: Some(principal.team),
        project: principal.project,
    }
}

impl<S, P, R, G, C, K, L> SessionService<S, P, R, G, C, K, L>
where
    S: HarnessSessionRepo,
    P: SandboxProfileRepo,
    R: HarnessRunner,
    G: IdGen,
    C: Clock,
    K: SecretRng,
    L: SessionBilling,
{
    pub fn new(
        parts: SessionParts<S, P, R, G, C, K, L>,
        cfg: SessionConfig,
    ) -> SessionService<S, P, R, G, C, K, L> {
        SessionService {
            sessions: parts.sessions,
            profiles: parts.profiles,
            runner: parts.runner,
            ids: parts.ids,
            clock: parts.clock,
            rng: parts.rng,
            billing: parts.billing,
            cfg,
        }
    }

    fn event_id(&self) -> EventId {
        EventId::new(self.ids.ulid())
    }

    fn audit_of(&self, principal: &SessionCaller) -> AuditEntry {
        AuditEntry {
            id: self.event_id(),
            actor_kind: AuditActorKind::Key,
            actor_id: principal.identity.clone(),
            jwt_subject: principal.jwt_subject.clone(),
        }
    }

    fn system_audit(&self) -> AuditEntry {
        AuditEntry {
            id: self.event_id(),
            actor_kind: AuditActorKind::System,
            actor_id: REAPER_ACTOR.to_owned(),
            jwt_subject: None,
        }
    }

    fn write(&self, audit: AuditEntry) -> KeyWrite {
        KeyWrite {
            audit,
            event: self.event_id(),
            now: self.clock.now(),
        }
    }

    /// The ownership rule every stored resource shares (§8.15, `owns_or_administers`): same team,
    /// and the creator or an administrator of that team, its organization or the platform. The
    /// creator is the user or service account the stored `owner_principal` names; a session a
    /// bare key created is visible to administrators only.
    fn visible(&self, principal: &SessionCaller, session: &StoredHarnessSession) -> bool {
        let viewer = Viewer {
            org: principal.org,
            team: principal.team,
            user: principal.user,
            service_account: principal.service_account,
            grants: principal.grants.clone(),
        };
        let creator = |prefix: &str| session.owner_principal.strip_prefix(prefix);
        let owner = Owner {
            org: session.org,
            team: session.team,
            user: creator("user:").and_then(|id| id.parse().ok()),
            service_account: creator("service_account:").and_then(|id| id.parse().ok()),
        };
        owns_or_administers(&viewer, &owner) == Access::Granted
    }

    async fn visible_session(
        &self,
        principal: &SessionCaller,
        id: HarnessSessionId,
    ) -> Result<StoredHarnessSession, SessionError> {
        let session = self
            .sessions
            .get(id)
            .await
            .map_err(repo_error)?
            .ok_or(SessionError::NotFound)?;
        if self.visible(principal, &session) {
            Ok(session)
        } else {
            Err(SessionError::NotFound)
        }
    }

    /// Starts a session: the request is checked against the harness matrix, the profile the
    /// caller may use, and the harnesses and models the parent key and its team allow. The
    /// runner is asked first, so a runner that is down leaves no key behind; the key, the session
    /// row and the key's default tags the organization has not registered yet are then written
    /// together (ruling 258), so a session whose tags cannot be written does not start.
    pub async fn create(
        &self,
        principal: &SessionCaller,
        request: CreateSession,
    ) -> Result<StoredHarnessSession, SessionError> {
        let parent = principal.key.ok_or(SessionError::Forbidden)?;
        let owner = principal
            .user
            .map(KeyOwner::User)
            .ok_or(SessionError::Forbidden)?;
        let harness = request.request.harness;
        precheck(&request.request, &harness.capabilities())?;
        let profile = self.granted_profile(principal, request.profile).await?;
        if !profile.profile.allowed_harnesses.contains(&harness) {
            return Err(SessionError::Forbidden);
        }
        let grants = self
            .sessions
            .parent_grants(parent, principal.team)
            .await
            .map_err(repo_error)?;
        if grants.session_key {
            return Err(SessionError::Forbidden);
        }
        if !permits(&grants, harness) {
            return Err(SessionError::Forbidden);
        }
        let models = session_models(&grants.key_models, &request.models)?;
        let model = request
            .models
            .first()
            .or(models.first())
            .cloned()
            .ok_or_else(|| SessionError::Invalid("a session names the model it runs".to_owned()))?;
        if let Err(reason) = profile.profile.within_session_ttl(self.cfg.max_ttl) {
            tracing::error!(
                event = "harness_profile_above_session_ttl",
                profile = %request.profile,
                %reason
            );
            return Err(SessionError::Invalid(reason.to_string()));
        }
        let parent_key = self
            .sessions
            .parent_key(parent)
            .await
            .map_err(repo_error)?
            .filter(|key| key.state.can_authenticate())
            .ok_or(SessionError::Forbidden)?;
        let now = self.clock.now();
        let lifetime_secs = within_parent(
            session_lifetime(request.request.timeout_seconds, &profile.profile)?,
            parent_key.expires_at,
            now,
        )?;
        let lifetime = Duration::from_secs(u64::from(lifetime_secs));
        let expires_at = now
            .checked_add(jiff::SignedDuration::try_from(lifetime).map_err(|_| unavailable())?)
            .map_err(|_| unavailable())?;
        let (secret, issued) = render_issued(&self.rng).map_err(|error| {
            tracing::error!(event = "harness_session_key_render_failed", %error);
            SessionError::Unavailable
        })?;
        let id = HarnessSessionId::new(self.ids.ulid());
        let terms = SandboxTerms {
            profile: request.profile,
            max_session_seconds: lifetime_secs,
        };
        let scope = BillingScope::of(principal, request.profile).map_err(billing_error)?;
        let billing = self
            .billing
            .reserve(&scope, &terms, id)
            .await
            .map_err(billing_error)?;
        let narrowed = SandboxProfile {
            max_session_seconds: lifetime_secs,
            max_turn_seconds: session_turn_seconds(&profile.profile, lifetime_secs),
            ..profile.profile.clone()
        };
        let create = self.harness_create(id, principal, &request.request, &narrowed, model, secret);
        let ensured = match self.runner.create_session(&create).await {
            Ok(ensured) => ensured,
            Err(error) => {
                self.release(&terms, id, &billing).await;
                return Err(runner_error(error));
            }
        };
        let tags = vec![HARNESS_TAG.to_owned(), harness.as_str().to_owned()];
        let session_tags = tags
            .iter()
            .map(|name| SessionTag {
                tag: NewTag {
                    org: principal.org,
                    name: name.clone(),
                    policy: None,
                },
                id: TagId::new(self.ids.ulid()),
                audit: self.audit_of(principal),
            })
            .collect();
        let key = NewKey {
            id: ApiKeyId::new(self.ids.ulid()),
            team: principal.team,
            project: principal.project,
            owner,
            name: format!("harness-session-{id}"),
            scopes: BTreeSet::from([KeyScope::Inference]),
            allowed_models: models,
            allowed_prompts: Vec::new(),
            allowed_search_tools: Vec::new(),
            policies: Vec::new(),
            allowed_tags: tags.clone(),
            default_tags: tags,
            limit_policy: None,
            expires_at: Some(expires_at),
            rotation_interval: None,
            allowed_cidrs: None,
            allowed_routes: Some(vec![SESSION_ROUTES.to_owned()]),
            agent: None,
            allowed_cache_controls: None,
            enforced_params: Vec::new(),
            kind: KeyKind::SandboxSession,
            origin: KeyOrigin::Manual,
        };
        let session = NewHarnessSession {
            id,
            org: principal.org,
            team: principal.team,
            owner_principal: principal.identity.clone(),
            parent_key: parent,
            harness,
            profile: request.profile,
            model_group: request.model_group,
            runner_id: ensured.session_id,
            expires_at,
            max_session_seconds: lifetime_secs,
            billing,
            tags: session_tags,
        };
        let audit = self.audit_of(principal);
        let written = self
            .sessions
            .create(
                &self.write(self.audit_of(principal)),
                &audit,
                &key,
                &issued,
                &session,
            )
            .await;
        match written {
            Ok(stored) => Ok(stored),
            Err(error) => {
                self.discard(principal.org, id).await;
                self.release(&terms, id, &billing).await;
                Err(repo_error(error))
            }
        }
    }

    async fn granted_profile(
        &self,
        principal: &SessionCaller,
        id: SandboxProfileId,
    ) -> Result<litellm_ports::platform::StoredSandboxProfile, SessionError> {
        let visible = self
            .profiles
            .list_visible(scope_of(principal))
            .await
            .map_err(|error| {
                tracing::error!(event = "harness_profile_lookup_failed", %error);
                SessionError::Unavailable
            })?;
        visible
            .into_iter()
            .find(|profile| profile.id == id)
            .ok_or(SessionError::NotFound)
    }

    async fn release(
        &self,
        terms: &SandboxTerms,
        id: HarnessSessionId,
        state: &litellm_ports::platform::SessionBillingState,
    ) {
        if let Err(error) = self.billing.release(terms, id, state).await {
            tracing::error!(event = "harness_reservation_release_failed", session = %id, %error);
        }
    }

    fn harness_create(
        &self,
        id: HarnessSessionId,
        principal: &SessionCaller,
        request: &SessionRequest,
        profile: &SandboxProfile,
        model: String,
        callback_token: SecretValue,
    ) -> HarnessCreate {
        let defaults = self.cfg.default_resources;
        let resources = WireResources {
            cpu_millis: profile
                .cpu
                .and_then(|cpu| (cpu * Decimal::ONE_THOUSAND).ceil().to_u32())
                .unwrap_or(defaults.cpu_millis),
            memory_mib: profile
                .memory_mib
                .and_then(|mib| u32::try_from(mib).ok())
                .unwrap_or(defaults.memory_mib),
            pids: profile.pids.unwrap_or(defaults.pids),
            tmp_disk_mib: profile
                .disk_mib
                .and_then(|mib| u32::try_from(mib).ok())
                .unwrap_or(defaults.tmp_disk_mib),
            max_lifetime_secs: u64::from(profile.max_session_seconds),
            idle_ttl_secs: defaults.idle_ttl_secs,
        };
        let egress = match &profile.egress {
            EgressPolicy::DenyAllExceptGateway => Vec::new(),
            EgressPolicy::Allowlist(rules) => rules
                .iter()
                .filter_map(|rule| match rule {
                    EgressRule::Host(target) => Some(WireEgress {
                        host: target.host.clone(),
                        port: target.port,
                    }),
                    EgressRule::Cidr(_) => None,
                })
                .collect(),
        };
        HarnessCreate {
            session_id: id.ulid(),
            org: principal.org,
            harness: request.harness,
            model,
            permissions: request.permissions,
            instructions: None,
            disable_tools: Vec::new(),
            max_turns: request.max_turns,
            max_turn_seconds: profile.max_turn_seconds,
            resources,
            egress,
            callback_base_url: self.cfg.callback_base_url.clone(),
            callback_token,
            resume: request.resume,
        }
    }

    async fn discard(&self, org: OrgId, id: HarnessSessionId) {
        if let Err(error) = self.runner.delete_session(org, id.ulid()).await {
            tracing::error!(event = "harness_runner_delete_failed", session = %id, %error);
        }
    }

    pub async fn get(
        &self,
        principal: &SessionCaller,
        id: HarnessSessionId,
    ) -> Result<StoredHarnessSession, SessionError> {
        self.visible_session(principal, id).await
    }

    /// The harnesses the caller's key, project and team allow it to start.
    pub async fn harnesses(&self, principal: &SessionCaller) -> Result<Vec<Harness>, SessionError> {
        let parent = principal.key.ok_or(SessionError::Forbidden)?;
        let grants = self
            .sessions
            .parent_grants(parent, principal.team)
            .await
            .map_err(repo_error)?;
        if grants.session_key {
            return Err(SessionError::Forbidden);
        }
        Ok(Harness::ALL
            .iter()
            .copied()
            .filter(|harness| permits(&grants, *harness))
            .collect())
    }

    /// At most `want` sessions of the caller's team it may see with an id above `after`, in id
    /// order (a keyset page, ruling 144 C1).
    pub async fn list(
        &self,
        principal: &SessionCaller,
        after: Option<HarnessSessionId>,
        want: u32,
    ) -> Result<Vec<StoredHarnessSession>, SessionError> {
        let sessions = &self.sessions;
        visible_keyset(
            after,
            want,
            |session: &StoredHarnessSession| session.id,
            move |after, want| sessions.list_team(principal.team, after, want),
            move |rows: Vec<StoredHarnessSession>| {
                std::future::ready(Ok::<_, HarnessRepoError>(
                    rows.into_iter()
                        .filter(|session| self.visible(principal, session))
                        .collect(),
                ))
            },
        )
        .await
        .map_err(repo_error)
    }

    /// Ends the session and revokes its key. Ending a session that already ended is not an error.
    pub async fn delete(
        &self,
        principal: &SessionCaller,
        id: HarnessSessionId,
    ) -> Result<(), SessionError> {
        let session = self.visible_session(principal, id).await?;
        match self
            .sessions
            .apply(
                &self.write(self.audit_of(principal)),
                &self.audit_of(principal),
                id,
                SessionEvent::Closed,
            )
            .await
        {
            Ok(_) => {}
            Err(HarnessRepoError::InvalidTransition(_)) => return Ok(()),
            Err(error) => return Err(repo_error(error)),
        }
        self.settle_and_release(&session, SessionEnd::Closed).await;
        self.discard(session.org, id).await;
        Ok(())
    }

    /// Stops the turn in progress. An idle session has none, which is not an error.
    pub async fn interrupt(
        &self,
        principal: &SessionCaller,
        id: HarnessSessionId,
    ) -> Result<StoredHarnessSession, SessionError> {
        let current = self.visible_session(principal, id).await?;
        match self
            .sessions
            .apply(
                &self.write(self.audit_of(principal)),
                &self.audit_of(principal),
                id,
                SessionEvent::Interrupted,
            )
            .await
        {
            Ok(stored) => Ok(stored),
            Err(HarnessRepoError::InvalidTransition(_)) => Ok(current),
            Err(error) => Err(repo_error(error)),
        }
    }

    /// Whether the session can be resumed: its volume lives as long as the session does.
    pub async fn resume_check(
        &self,
        principal: &SessionCaller,
        id: HarnessSessionId,
    ) -> Result<StoredHarnessSession, SessionError> {
        let session = self.visible_session(principal, id).await?;
        if session.status.is_final() || session.expires_at <= self.clock.now() {
            return Err(SessionError::SessionStateLost);
        }
        Ok(session)
    }

    async fn profile_of(
        &self,
        session: &StoredHarnessSession,
    ) -> Result<litellm_ports::platform::StoredSandboxProfile, SessionError> {
        self.profiles
            .get(session.profile)
            .await
            .map_err(|error| {
                tracing::error!(event = "harness_profile_lookup_failed", %error);
                SessionError::Unavailable
            })?
            .ok_or(SessionError::Unavailable)
    }

    /// The terms the session was reserved under: its own lifetime, not the profile's current one
    /// (ruling 134).
    fn terms_of(session: &StoredHarnessSession) -> SandboxTerms {
        SandboxTerms {
            profile: session.profile,
            max_session_seconds: session.max_session_seconds,
        }
    }

    async fn settle_ended(
        &self,
        session: &StoredHarnessSession,
        end: SessionEnd,
    ) -> Result<(), SessionError> {
        if session.billing.is_none() {
            return Ok(());
        }
        let terms = Self::terms_of(session);
        self.billing
            .settle_end(&terms, session, end)
            .await
            .map_err(billing_error)
    }

    /// Settles the reservation of a session that already ended and lets go of it. A failure is
    /// logged and the reservation stays on the session, so the reaper settles it again.
    async fn settle_and_release(&self, session: &StoredHarnessSession, end: SessionEnd) {
        if let Err(error) = self.settle_ended(session, end).await {
            tracing::error!(event = "harness_end_settlement_failed", session = %session.id, %error);
            if let Err(error) = self.sessions.note_settlement_attempt(session.id).await {
                tracing::error!(event = "harness_settlement_attempt_failed", session = %session.id, %error);
            }
            return;
        }
        if let Err(error) = self.sessions.clear_billing(session.id).await {
            tracing::error!(event = "harness_billing_clear_failed", session = %session.id, %error);
        }
    }

    async fn settle_unsettled(&self) -> Result<(), SessionError> {
        let ended = self
            .sessions
            .billing_unsettled(self.cfg.settle_page)
            .await
            .map_err(repo_error)?;
        for session in ended {
            let end = match session.status {
                HarnessSessionState::Lost => SessionEnd::Lost,
                HarnessSessionState::Expired => SessionEnd::Expired,
                _ => SessionEnd::Closed,
            };
            self.settle_and_release(&session, end).await;
        }
        Ok(())
    }

    /// Starts a turn: the session must hold a reservation for it, and only one turn runs at a
    /// time.
    pub async fn begin_turn(
        &self,
        principal: &SessionCaller,
        id: HarnessSessionId,
        timeout_secs: Option<u32>,
    ) -> Result<StoredHarnessSession, SessionError> {
        let session = self.visible_session(principal, id).await?;
        if session.owner_principal != principal.identity {
            return Err(SessionError::Forbidden);
        }
        if session.billing.is_none() {
            return Err(SessionError::NoTurnBudget);
        }
        if let Some(asked) = timeout_secs {
            let profile = self.profile_of(&session).await?;
            let cap = session_turn_seconds(&profile.profile, session.max_session_seconds);
            if asked > cap {
                return Err(SessionError::Invalid(format!(
                    "timeout_s {asked} is above the session's max turn seconds {cap}"
                )));
            }
        }
        match self
            .sessions
            .apply(
                &self.write(self.audit_of(principal)),
                &self.audit_of(principal),
                id,
                SessionEvent::TurnStarted,
            )
            .await
        {
            Ok(stored) => Ok(stored),
            Err(HarnessRepoError::InvalidTransition(_)) => Err(SessionError::TurnInProgress),
            Err(error) => Err(repo_error(error)),
        }
    }

    /// The report with its seconds held to the time the gateway saw the turn run: the runner
    /// cannot be paid for longer than the turn has been open.
    fn bounded_by_turn_time(
        &self,
        session: &StoredHarnessSession,
        report: &TurnReport,
    ) -> TurnReport {
        let in_flight =
            session.status == HarnessSessionState::Running && report.turn == session.billed_turns;
        let Some(started) = session.turn_started_at.filter(|_| in_flight) else {
            return report.clone();
        };
        let open = u64::try_from(self.clock.now().duration_since(started).as_secs())
            .unwrap_or(0)
            .saturating_add(1);
        if report.seconds <= open {
            return report.clone();
        }
        tracing::warn!(
            event = "sandbox_report_above_turn_time",
            session = %session.id,
            turn = report.turn,
            reported = report.seconds,
            open
        );
        TurnReport {
            seconds: open,
            ..report.clone()
        }
    }

    /// Settles the turn the runner reports and returns the session after it. A report that was
    /// settled before settles nothing again. A session whose hard budget cannot hold what is left
    /// ends here.
    pub async fn end_turn(
        &self,
        principal: &SessionCaller,
        id: HarnessSessionId,
        report: &TurnReport,
    ) -> Result<StoredHarnessSession, SessionError> {
        let session = self.visible_session(principal, id).await?;
        if session.owner_principal != principal.identity {
            return Err(SessionError::Forbidden);
        }
        let terms = Self::terms_of(&session);
        let scope = BillingScope::of(principal, session.profile).map_err(billing_error)?;
        let report = self.bounded_by_turn_time(&session, report);
        let report = &report;
        let settlement = self
            .billing
            .settle_turn(&scope, &terms, &session, report)
            .await
            .map_err(billing_error)?;
        let mut exhausted = false;
        if let TurnSettlement::Settled {
            charged_seconds,
            next,
            budget_exhausted,
            ..
        } = settlement
        {
            self.sessions
                .record_billing(id, report.turn, charged_seconds, next)
                .await
                .map_err(repo_error)?;
            exhausted = budget_exhausted || next.is_none();
        }
        let stored = match self
            .sessions
            .apply(
                &self.write(self.audit_of(principal)),
                &self.audit_of(principal),
                id,
                SessionEvent::TurnEnded,
            )
            .await
        {
            Ok(stored) => stored,
            Err(HarnessRepoError::InvalidTransition(_)) => {
                self.visible_session(principal, id).await?
            }
            Err(error) => return Err(repo_error(error)),
        };
        if exhausted && !stored.status.is_final() {
            self.delete(principal, id).await?;
            return self.visible_session(principal, id).await;
        }
        Ok(stored)
    }

    /// Ends the live sessions of `parent` when it can no longer authenticate: revoked, expired,
    /// blocked for any reason, or deleted (`ApiKeyState::can_authenticate`). A parent that is
    /// usable again (unblocked) keeps its sessions.
    pub async fn end_if_parent_unusable(&self, parent: ApiKeyId) -> Result<usize, SessionError> {
        let key = self.sessions.parent_key(parent).await.map_err(repo_error)?;
        if key.is_some_and(|key| key.state.can_authenticate()) {
            return Ok(0);
        }
        self.end_for_parent(parent).await
    }

    /// Ends every live session that runs under `parent`, which was revoked or blocked.
    pub async fn end_for_parent(&self, parent: ApiKeyId) -> Result<usize, SessionError> {
        let live = self
            .sessions
            .live_of_parent(parent)
            .await
            .map_err(repo_error)?;
        let mut ended = 0;
        for id in live {
            if self.end(id, SessionEvent::Closed).await? {
                ended += 1;
            }
        }
        Ok(ended)
    }

    async fn end(&self, id: HarnessSessionId, event: SessionEvent) -> Result<bool, SessionError> {
        let Some(session) = self.sessions.get(id).await.map_err(repo_error)? else {
            return Ok(false);
        };
        let reason = match event {
            SessionEvent::HeartbeatTimeout => SessionEnd::Lost,
            SessionEvent::DeadlineReached => SessionEnd::Expired,
            _ => SessionEnd::Closed,
        };
        match self
            .sessions
            .apply(
                &self.write(self.system_audit()),
                &self.system_audit(),
                id,
                event,
            )
            .await
        {
            Ok(_) => {
                self.settle_and_release(&session, reason).await;
                self.discard(session.org, id).await;
                Ok(true)
            }
            Err(HarnessRepoError::InvalidTransition(_) | HarnessRepoError::NotFound) => Ok(false),
            Err(error) => Err(repo_error(error)),
        }
    }

    async fn renew_reservations(&self) -> Result<(), SessionError> {
        let live = self
            .sessions
            .billing_live(RENEW_PAGE)
            .await
            .map_err(repo_error)?;
        let renewed = self.billing.renew(&live).await;
        tracing::debug!(
            event = "harness_reservations_renewed",
            live = live.len(),
            renewed
        );
        Ok(())
    }

    /// Ends the sessions whose runner stopped heartbeating (`lost`) or whose time ran out
    /// (`expired`). Two reapers never end one session twice: the second finds it already ended.
    pub async fn reap(&self) -> Result<usize, SessionError> {
        if let Err(error) = self.renew_reservations().await {
            tracing::error!(event = "harness_renew_failed", %error);
        }
        if let Err(error) = self.settle_unsettled().await {
            tracing::error!(event = "harness_settle_pass_failed", %error);
        }
        let now = self.clock.now();
        let silent_since = now
            .checked_sub(
                jiff::SignedDuration::try_from(self.cfg.heartbeat_timeout)
                    .map_err(|_| unavailable())?,
            )
            .map_err(|_| unavailable())?;
        let due = self
            .sessions
            .due(now, silent_since, REAPER_PAGE)
            .await
            .map_err(repo_error)?;
        let mut ended = 0;
        for session in due {
            if matches!(session.event, SessionEvent::HeartbeatTimeout)
                && self.runner_confirms(session.id).await
            {
                continue;
            }
            if self.end(session.id, session.event).await? {
                tracing::warn!(
                    event = "harness_session_reaped",
                    session = %session.id,
                    reason = session.event.name()
                );
                ended += 1;
            }
        }
        Ok(ended)
    }

    /// Whether the runner still holds the live session. The runner has no way to report to the
    /// gateway, so a session silent past the heartbeat timeout is asked about before it is ended;
    /// a runner that does not answer, or answers with a final state, no longer holds it.
    async fn runner_confirms(&self, id: HarnessSessionId) -> bool {
        let session = match self.sessions.get(id).await {
            Ok(Some(session)) => session,
            Ok(None) => return false,
            Err(error) => {
                tracing::error!(event = "harness_probe_lookup_failed", session = %id, %error);
                return false;
            }
        };
        let alive = match self.runner.get_session(session.org, id.ulid()).await {
            Ok(reply) => reply
                .state
                .parse::<HarnessSessionState>()
                .is_ok_and(|state| !state.is_final()),
            Err(_) => false,
        };
        if alive && let Err(error) = self.sessions.heartbeat(id, self.clock.now()).await {
            tracing::error!(event = "harness_heartbeat_failed", session = %id, %error);
        }
        alive
    }

    pub(super) fn runner(&self) -> &R {
        &self.runner
    }
}

fn unavailable() -> SessionError {
    SessionError::Unavailable
}

/// Runs the reaper every minute on the elected instance.
pub struct HarnessReaper<S, P, R, G, C, K, L> {
    pub service: Arc<SessionService<S, P, R, G, C, K, L>>,
}

impl<S, P, R, G, C, K, L> Job for HarnessReaper<S, P, R, G, C, K, L>
where
    S: HarnessSessionRepo + 'static,
    P: SandboxProfileRepo + 'static,
    R: HarnessRunner + 'static,
    G: IdGen + 'static,
    C: Clock + 'static,
    K: SecretRng + 'static,
    L: SessionBilling + 'static,
{
    fn name(&self) -> JobName {
        REAPER
    }

    fn schedule(&self) -> Schedule {
        Schedule::Every(REAPER_PERIOD)
    }

    fn admin_only(&self) -> bool {
        true
    }

    async fn run_once(&self, _lease: &LeaderLease) -> Result<(), JobError> {
        self.service
            .reap()
            .await
            .map(|_| ())
            .map_err(|error| JobError::Job(format!("harness_reaper_failed: {error}")))
    }
}

/// The internal consumer name of [`HarnessKeyRevocationConsumer`]; its cursor row is named after it.
pub const HARNESS_KEY_REVOCATION_CONSUMER: &str = "harness_key_revocation";

const KEY_LIFECYCLE_EVENTS: &[EventKind] = &[EventKind::KeyLifecycle];

/// The key whose state a `key_lifecycle` event changed; an event without a readable key id is
/// `None`. Which change ends its sessions is decided by the key's state, not by the event name.
fn changed_key(event: &IntegrationEvent) -> Option<ApiKeyId> {
    let EventBody::Other(metadata) = &event.body else {
        return None;
    };
    if event.kind != EventKind::KeyLifecycle {
        return None;
    }
    metadata
        .get("key_id")
        .and_then(serde_json::Value::as_str)
        .and_then(|key| key.parse().ok())
}

/// Ends the harness sessions of a parent key that can no longer authenticate (design §8.23.6, P9
/// D-P9T21-CONSUMER): it reads the `key_lifecycle` events of the outbox through the event log,
/// under the cursor, lease and retry rules of every internal consumer, and calls
/// [`SessionService::end_if_parent_unusable`] for the key of each, which reads the key's current
/// state. Ending is idempotent, so a batch redelivered after a failure ends nothing twice; a
/// failure (the state read included) leaves the batch to be retried.
pub struct HarnessKeyRevocationConsumer<S, P, R, G, C, K, L> {
    service: Arc<SessionService<S, P, R, G, C, K, L>>,
}

impl<S, P, R, G, C, K, L> HarnessKeyRevocationConsumer<S, P, R, G, C, K, L> {
    pub fn new(
        service: Arc<SessionService<S, P, R, G, C, K, L>>,
    ) -> HarnessKeyRevocationConsumer<S, P, R, G, C, K, L> {
        HarnessKeyRevocationConsumer { service }
    }
}

impl<S, P, R, G, C, K, L> InternalConsumer for HarnessKeyRevocationConsumer<S, P, R, G, C, K, L>
where
    S: HarnessSessionRepo + 'static,
    P: SandboxProfileRepo + 'static,
    R: HarnessRunner + 'static,
    G: IdGen + 'static,
    C: Clock + 'static,
    K: SecretRng + 'static,
    L: SessionBilling + 'static,
{
    fn name(&self) -> &'static str {
        HARNESS_KEY_REVOCATION_CONSUMER
    }

    fn consumes(&self) -> &'static [EventKind] {
        KEY_LIFECYCLE_EVENTS
    }

    fn handle<'a>(
        &'a self,
        batch: &'a [IntegrationEvent],
    ) -> BoxFuture<'a, Result<(), DeliveryError>> {
        Box::pin(async move {
            for parent in batch.iter().filter_map(changed_key) {
                match self.service.end_if_parent_unusable(parent).await {
                    Ok(0) => {}
                    Ok(ended) => {
                        tracing::info!(event = "harness_sessions_ended_with_parent", key = %parent, ended);
                    }
                    Err(error) => {
                        tracing::warn!(event = "harness_parent_end_failed", key = %parent, %error);
                        return Err(DeliveryError::Retryable { retry_after: None });
                    }
                }
            }
            Ok(())
        })
    }
}

/// `litellm_harness_sessions{state}`: the sessions in each lifecycle state, read at scrape time.
/// Every state is reported, so a state that empties reads zero; no session, team or organization
/// identifier reaches a label.
pub struct HarnessSessionSource<S> {
    stats: S,
}

impl<S> HarnessSessionSource<S> {
    pub fn new(stats: S) -> HarnessSessionSource<S> {
        HarnessSessionSource { stats }
    }
}

impl<S: HarnessSessionStats + 'static> ScrapeSource for HarnessSessionSource<S> {
    fn collect(&self) -> BoxFuture<'_, Vec<GaugeSample>> {
        Box::pin(async move {
            let counts = match self.stats.state_counts().await {
                Ok(counts) => counts,
                Err(error) => {
                    tracing::warn!(event = "harness_sessions_scrape_failed", %error);
                    return Vec::new();
                }
            };
            HarnessSessionState::ALL
                .iter()
                .map(|state| GaugeSample {
                    name: "litellm_harness_sessions",
                    labels: vec![("state", state.name().to_owned())],
                    value: counts
                        .iter()
                        .find(|(counted, _)| counted == state)
                        .map_or(0.0, |(_, sessions)| *sessions as f64),
                })
                .collect()
        })
    }
}
