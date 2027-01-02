//! What a destination may be configured with (§8.19.5, §8.19.9) and the test send: a write
//! refuses what a delivery would refuse, so a bad destination is rejected when it is stored,
//! and the test send answers with a summary that cannot carry the destination's secrets.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use bytes::Bytes;
use futures_util::future::BoxFuture;
use jiff::Timestamp;
use litellm_domain::billing::{ChargePolicy, OperationRole, SettlementBasis, Slot, UsageOrigin};
use litellm_domain::cost::version::{OverridesRevision, PriceVersion};
use litellm_domain::ids::{
    ApiKeyId, CatalogVersionId, CredentialId, DeploymentId, EndUserId, EventId, IntegrationId,
    ModelGroupId, OperationId, OrgId, RequestId, TeamId, UserId,
};
use litellm_domain::integrations::binding::{endpoint_of, inline_secret_path, scope_owner};
use litellm_domain::integrations::{
    DeliveryError, EventBody, EventKind, IntegrationEvent, IntegrationKind, IntegrationScope,
};
use litellm_domain::money::Money;
use litellm_domain::resource::ResourceRef;
use litellm_domain::secret_ref::SCHEME;
use litellm_domain::usage::Usage;
use litellm_domain::usage::detail::UsageDetail;
use litellm_domain::usage::event::{ErrorClass, UsageEvent, UsageEventStatus};
use litellm_ports::clock::{Clock, IdGen};
use litellm_ports::egress::{
    DriverRegistry, Egress, EgressError, EgressProvider, EgressResponse, EndpointPolicy,
};
use litellm_ports::integration::{
    ConfigSchemas, DeliveryCx, IntegrationRecord, IntegrationRepo, RepoError, ResolvedConfig,
};
use litellm_util::redaction::{REDACTED, SecretRedactor};
use serde_json::{Value, json};
use url::Url;

use super::secret_opener::{IntegrationSecrets, SecretOpenError};

/// The most of a destination's answer a test send reports.
pub const SUMMARY_BODY_LIMIT: usize = 512;
/// The phase of a test send whose driver had nothing to send to the destination.
const NOTHING_SENT: &str = "nothing_sent";
/// The tag and the provider of the usage a test send carries, so the destination can tell it from
/// the usage of a call.
const TEST_LABEL: &str = "litellm-test";

/// Who writes the destination: a platform admin anywhere, an org admin only inside their own
/// organization.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigActor {
    PlatformAdmin,
    OrgAdmin(OrgId),
}

/// Why a destination configuration is refused. Paths name the writer's own fields, nothing else
/// from the input is echoed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum IntegrationConfigError {
    #[error("the actor may not configure a destination of this scope")]
    Forbidden,
    #[error("invalid field {path}")]
    InvalidField { path: String },
    #[error("field {path} holds a secret, store it as a credential")]
    InlineSecret { path: String },
    #[error("an external secret reference is only allowed on global destinations")]
    ReferenceNotAllowed,
    #[error("the destination endpoint is missing")]
    EndpointMissing,
    #[error("the destination url is refused")]
    UrlRefused,
    #[error("the destination host is not on the platform allow-list")]
    HostNotAllowed,
}

/// Which organizations a destination receives events of: a global destination only those that
/// consented (`plugin_consents`), every other scope only its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Audience {
    ConsentingOrgs,
    OwnOrg(OrgId),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedIntegration {
    pub kind: IntegrationKind,
    pub scope: IntegrationScope,
    pub endpoint: Url,
    pub audience: Audience,
}

pub struct ConfigValidator {
    schemas: Arc<dyn ConfigSchemas>,
    endpoints: Arc<dyn EndpointPolicy>,
    allowed_hosts: BTreeMap<IntegrationKind, Vec<String>>,
}

impl ConfigValidator {
    /// `allowed_hosts` is `[integrations.allowed_hosts]`: per kind, the hosts (exact, or
    /// `.suffix`) a global destination may name. A kind without an entry is not restricted.
    pub fn new(
        schemas: Arc<dyn ConfigSchemas>,
        endpoints: Arc<dyn EndpointPolicy>,
        allowed_hosts: BTreeMap<IntegrationKind, Vec<String>>,
    ) -> Self {
        Self {
            schemas,
            endpoints,
            allowed_hosts,
        }
    }

    pub fn validate_integration(
        &self,
        actor: ConfigActor,
        scope: &IntegrationScope,
        kind: IntegrationKind,
        config: &Value,
        credential: Option<CredentialId>,
    ) -> Result<ValidatedIntegration, IntegrationConfigError> {
        let owner = scope_owner(scope);
        match (actor, owner) {
            (ConfigActor::PlatformAdmin, _) => {}
            (ConfigActor::OrgAdmin(own), Some(org)) if own == org => {}
            (ConfigActor::OrgAdmin(_), _) => return Err(IntegrationConfigError::Forbidden),
        }
        if let Some(path) = inline_secret_path(config) {
            return Err(IntegrationConfigError::InlineSecret { path });
        }
        if owner.is_some() && references_secret(config) {
            return Err(IntegrationConfigError::ReferenceNotAllowed);
        }
        self.schemas
            .check(kind, config)
            .map_err(|path| IntegrationConfigError::InvalidField { path })?;
        let endpoint = endpoint_of(config).ok_or(IntegrationConfigError::EndpointMissing)?;
        if owner.is_some() && endpoint.scheme() != "https" {
            return Err(IntegrationConfigError::UrlRefused);
        }
        self.endpoints
            .check_endpoint(scope, &endpoint, credential)
            .map_err(|_| IntegrationConfigError::UrlRefused)?;
        if owner.is_none() && !self.host_allowed(kind, &endpoint) {
            return Err(IntegrationConfigError::HostNotAllowed);
        }
        Ok(ValidatedIntegration {
            kind,
            scope: *scope,
            endpoint,
            audience: owner.map_or(Audience::ConsentingOrgs, Audience::OwnOrg),
        })
    }

    fn host_allowed(&self, kind: IntegrationKind, endpoint: &Url) -> bool {
        let Some(hosts) = self.allowed_hosts.get(&kind) else {
            return true;
        };
        let host = endpoint.host_str().unwrap_or_default();
        hosts.iter().any(|entry| match entry.strip_prefix('.') {
            Some(suffix) => host.ends_with(&format!(".{suffix}")),
            None => host == entry,
        })
    }
}

fn references_secret(config: &Value) -> bool {
    match config {
        Value::String(text) => text.trim_start().to_ascii_lowercase().starts_with(SCHEME),
        Value::Object(map) => map.values().any(references_secret),
        Value::Array(items) => items.iter().any(references_secret),
        _ => false,
    }
}

/// Why a test send did not reach the destination. Each variant is one fixed phase name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum TestSendError {
    #[error("destination not found")]
    NotFound,
    #[error("no driver serves the destination")]
    NoDriver,
    #[error("the destination endpoint is missing")]
    EndpointMissing,
    #[error("the destination's credential is not available to it")]
    CredentialUnusable,
    #[error("the destination endpoint is not an allowed origin of its credential")]
    CredentialOrigin,
    #[error("the secret backend is unavailable")]
    SecretBackend,
    #[error("the destination is refused by the egress policy")]
    DestinationRefused,
    #[error("the destination store is unavailable")]
    Unavailable,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TestVerdict {
    Delivered,
    Failed(&'static str),
}

/// What a test send reports: the destination's status, how long it took and a redacted excerpt
/// of its answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TestSummary {
    pub verdict: TestVerdict,
    pub status: Option<u16>,
    pub elapsed: Duration,
    pub body: String,
}

pub struct TestSendServices {
    pub drivers: Arc<dyn DriverRegistry>,
    pub egress: Arc<dyn EgressProvider>,
    pub secrets: Arc<dyn IntegrationSecrets>,
    pub clock: Arc<dyn Clock>,
    pub ids: Arc<dyn IdGen>,
    pub redactor: SecretRedactor,
}

/// Sends one synthetic event to a stored destination along the same path a delivery takes:
/// the credential binding, the egress policy and the driver.
pub struct ConnectionTester<R> {
    repo: R,
    svc: TestSendServices,
}

impl<R: IntegrationRepo> ConnectionTester<R> {
    pub fn new(repo: R, svc: TestSendServices) -> Self {
        Self { repo, svc }
    }

    pub async fn test_connection(&self, id: IntegrationId) -> Result<TestSummary, TestSendError> {
        let rec = self
            .repo
            .by_id(id)
            .await
            .map_err(store_failure)?
            .ok_or(TestSendError::NotFound)?;
        let driver = self
            .svc
            .drivers
            .integration(rec.kind)
            .ok_or(TestSendError::NoDriver)?;
        let endpoint = endpoint_of(&rec.config).ok_or(TestSendError::EndpointMissing)?;
        self.svc
            .secrets
            .authorize(&rec)
            .await
            .map_err(secret_failure)?;
        let secrets = self.svc.secrets.open(&rec).await.map_err(secret_failure)?;
        let egress = self
            .svc
            .egress
            .egress_for(&rec.scope, &endpoint, rec.credential_id)
            .map_err(|_| TestSendError::DestinationRefused)?;
        let capture = Capture::new(egress.as_ref());
        let cfg = ResolvedConfig {
            id: rec.id,
            kind: rec.kind,
            scope: rec.scope,
            config: rec.config.clone(),
            secrets,
        };
        let started = self.svc.clock.now();
        let cx = DeliveryCx {
            cfg: &cfg,
            egress: &capture,
            now: started,
        };
        let sent = driver
            .send(&cx, &[self.synthetic_event(&rec, started)])
            .await;
        let elapsed = self.svc.clock.now().duration_since(started);
        let answer = capture.take();
        Ok(TestSummary {
            verdict: match (sent, &answer) {
                (Ok(()), Some(_)) => TestVerdict::Delivered,
                (Ok(()), None) => TestVerdict::Failed(NOTHING_SENT),
                (Err(error), _) => TestVerdict::Failed(phase(error)),
            },
            status: answer.as_ref().map(|answer| answer.status),
            elapsed: Duration::try_from(elapsed).unwrap_or_default(),
            body: answer.map_or_else(String::new, |answer| self.excerpt(&answer.body)),
        })
    }

    fn synthetic_event(&self, rec: &IntegrationRecord, at: Timestamp) -> IntegrationEvent {
        let kind = test_kind(rec);
        let event_id = EventId::new(self.svc.ids.ulid());
        let (team, key) = match rec.scope {
            IntegrationScope::Global | IntegrationScope::Org(_) => (None, None),
            IntegrationScope::Team { team, .. } => (Some(team), None),
            IntegrationScope::Key { team, key, .. } => (Some(team), Some(key)),
        };
        let mut event = IntegrationEvent {
            schema_version: 1,
            seq: 0,
            event_id,
            kind,
            org: scope_owner(&rec.scope),
            team,
            key,
            body: EventBody::Other(json!({ "synthetic": true })),
            content: None,
        };
        if matches!(kind, EventKind::Usage | EventKind::UsageFailed) {
            event.body = EventBody::Usage(Box::new(self.test_usage(&event, at)));
        }
        event
    }

    /// The usage of a call nobody made: it costs nothing and names whoever the destination may
    /// ask for, by ids that belong to nobody where its scope does not fix them.
    fn test_usage(&self, event: &IntegrationEvent, at: Timestamp) -> UsageEvent {
        let id = || self.svc.ids.ulid();
        let group = ModelGroupId::new(id());
        UsageEvent {
            event_id: event.event_id,
            operation_id: OperationId::new(id()),
            request_id: RequestId::from_ulid(id()),
            attempt_index: 0,
            part_index: 0,
            slot: Slot::PRIMARY,
            role: OperationRole::Primary,
            origin: UsageOrigin::Probe,
            parent_operation_id: None,
            parent_request_id: None,
            org: event.org.unwrap_or_else(|| OrgId::new(id())),
            team: event.team.unwrap_or_else(|| TeamId::new(id())),
            project: None,
            key: Some(event.key.unwrap_or_else(|| ApiKeyId::new(id()))),
            user: Some(UserId::new(id())),
            end_user: Some(EndUserId::new(id())),
            tags: vec![TEST_LABEL.to_owned()],
            resource: ResourceRef::ModelGroup(group),
            charge: ChargePolicy::MeteredOnly,
            settlement_basis: Some(SettlementBasis::ProvenZero),
            price_version: PriceVersion {
                catalog: CatalogVersionId::new(id()),
                overrides: OverridesRevision(0),
            },
            cost: Money::ZERO,
            price_missing: false,
            status: UsageEventStatus::Settled,
            detail: test_detail(group, DeploymentId::new(id())),
            session_id: None,
            credential_source: None,
            event_at: at,
            trace: None,
            timeline: None,
            error: (event.kind == EventKind::UsageFailed).then_some(ErrorClass::Cancelled),
            adjusts_event_id: None,
            agent_actor_id: None,
            agent_target_id: None,
            agent_billing_id: None,
            controls: None,
            imported: false,
        }
    }

    fn excerpt(&self, body: &[u8]) -> String {
        let text = String::from_utf8_lossy(body);
        let redacted = self
            .svc
            .redactor
            .try_redact_internal(&text)
            .unwrap_or_else(|_| REDACTED.to_owned());
        let end = (0..=SUMMARY_BODY_LIMIT.min(redacted.len()))
            .rev()
            .find(|end| redacted.is_char_boundary(*end))
            .unwrap_or(0);
        redacted.get(..end).unwrap_or_default().to_owned()
    }
}

/// A kind of event the destination takes: the first one it lists, in its record or in the
/// configuration of its driver, and `usage`, which every driver takes, when it lists none.
fn test_kind(rec: &IntegrationRecord) -> EventKind {
    let configured = rec
        .config
        .get("event_kinds")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter_map(|name| name.parse::<EventKind>().ok());
    rec.event_kinds
        .iter()
        .copied()
        .chain(configured)
        .next()
        .unwrap_or(EventKind::Usage)
}

fn test_detail(group: ModelGroupId, deployment: DeploymentId) -> UsageDetail {
    UsageDetail::Llm {
        requested_group: group,
        served_group: group,
        deployment,
        provider: TEST_LABEL.to_owned(),
        captured_model: None,
        usage: Usage::default(),
        cache_hit: false,
    }
}

fn phase(error: DeliveryError) -> &'static str {
    match error {
        DeliveryError::Retryable { .. } => "retryable",
        DeliveryError::PermanentBatch { reason } => reason,
        DeliveryError::PermanentEvent { .. } => "event_rejected",
    }
}

fn secret_failure(error: SecretOpenError) -> TestSendError {
    match error {
        SecretOpenError::Unavailable => TestSendError::SecretBackend,
        SecretOpenError::OriginNotAllowed => TestSendError::CredentialOrigin,
        SecretOpenError::NotFound
        | SecretOpenError::Invalid
        | SecretOpenError::ReferenceNotAllowed => TestSendError::CredentialUnusable,
    }
}

fn store_failure(error: RepoError) -> TestSendError {
    match error {
        RepoError::NotFound => TestSendError::NotFound,
        other => {
            tracing::warn!(error = %other, "destination store failed during a test send");
            TestSendError::Unavailable
        }
    }
}

/// Hands every exchange through to `inner` and keeps the last answer for the summary.
struct Capture<'a> {
    inner: &'a dyn Egress,
    last: Mutex<Option<EgressResponse>>,
}

impl<'a> Capture<'a> {
    fn new(inner: &'a dyn Egress) -> Self {
        Self {
            inner,
            last: Mutex::new(None),
        }
    }

    fn take(&self) -> Option<EgressResponse> {
        self.last
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
    }
}

impl Egress for Capture<'_> {
    fn send<'a>(
        &'a self,
        req: http::Request<Bytes>,
    ) -> BoxFuture<'a, Result<EgressResponse, EgressError>> {
        Box::pin(async move {
            let answer = self.inner.send(req).await?;
            *self.last.lock().unwrap_or_else(PoisonError::into_inner) = Some(answer.clone());
            Ok(answer)
        })
    }
}
