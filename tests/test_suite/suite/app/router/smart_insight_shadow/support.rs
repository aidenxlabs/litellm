//! The in-memory stores and the callers the cases of this directory share: the profile store
//! stands in for the PostgreSQL repository of router profiles, so a case can name the rows it reads
//! and the store failures it meets.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};

use litellm_domain::admission::models::ModelGroupKind;
use litellm_domain::authz::{Caller, Role, RoleGrant, RoleScope, Subject};
use litellm_domain::ids::{
    ApiKeyId, ModelGroupId, OrgId, RouterProfileId, ShadowEvalJobId, TeamId, UserId,
};
use litellm_domain::smart_routing::profile::{RouterKind, RouterProfileConfig};
use litellm_ports::idempotency::{Guarded, IdempotencyKey};
use litellm_ports::jobs::LeaderLease;
use litellm_ports::router_profiles::{
    CapabilityClaims, ProfileDraft, ProfileRow, ProfileVisibility, RouterProfileAdminRepo,
    RouterProfileStoreError,
};
use litellm_ports::shadow_evals::{
    ActiveLeg, LegFunnel, NewAttempt, ShadowEvalRunRepo, ShadowEvalStoreError, Target, TargetKind,
};
use litellm_ports::tenancy::{Actor, AuditEntry};
use rust_decimal::Decimal;
use serde_json::{Value, json};
use ulid::Ulid;

pub(super) fn actor(grants: Vec<RoleGrant>) -> Actor {
    let user = UserId::new(Ulid::new());
    Actor {
        subject: Subject {
            caller: Caller::Session { user },
            grants,
        },
        audit_id: user.to_string(),
    }
}

pub(super) fn platform_admin() -> Actor {
    actor(vec![RoleGrant {
        role: Role::PlatformAdmin,
        scope: RoleScope::Platform,
    }])
}

pub(super) fn org_admin(org: OrgId) -> Actor {
    actor(vec![RoleGrant {
        role: Role::OrgAdmin,
        scope: RoleScope::Org(org),
    }])
}

/// A caller without any role.
pub(super) fn member() -> Actor {
    actor(Vec::new())
}

pub(super) fn adaptive_config() -> RouterProfileConfig {
    RouterProfileConfig::from_stored(
        RouterKind::Adaptive,
        json!({"available_models": ["weak", "strong"]}),
    )
    .unwrap()
}

/// A complexity configuration over the groups `fast` and `strong`, with `extra` laid over it.
pub(super) fn complexity_json(extra: Value) -> Value {
    let mut config = json!({
        "tiers": {"SIMPLE": "fast", "MEDIUM": "fast", "COMPLEX": "strong", "REASONING": "strong"}
    });
    if let (Some(base), Some(extra)) = (config.as_object_mut(), extra.as_object()) {
        base.extend(extra.clone());
    }
    config
}

pub(super) fn complexity_config(extra: Value) -> RouterProfileConfig {
    RouterProfileConfig::from_stored(RouterKind::Complexity, complexity_json(extra)).unwrap()
}

pub(super) fn profile_row(
    org: Option<OrgId>,
    name: &str,
    config: RouterProfileConfig,
) -> ProfileRow {
    ProfileRow {
        id: RouterProfileId::new(Ulid::new()),
        version: 1,
        draft: ProfileDraft {
            org,
            name: name.to_owned(),
            config,
            default_target: None,
            tags: Vec::new(),
        },
    }
}

#[derive(Default)]
struct ProfilesState {
    rows: Vec<ProfileRow>,
    groups: Vec<(String, ModelGroupKind)>,
    usage: BTreeMap<String, u64>,
    failures: BTreeMap<&'static str, RouterProfileStoreError>,
    mismatch: bool,
    list_calls: u32,
}

/// The router profiles in memory. `fail` makes one method answer an error from then on.
#[derive(Clone, Default)]
pub(super) struct Profiles(Arc<Mutex<ProfilesState>>);

impl Profiles {
    pub(super) fn with(rows: Vec<ProfileRow>) -> Profiles {
        let profiles = Profiles::default();
        profiles.state().rows = rows;
        profiles
    }

    fn state(&self) -> std::sync::MutexGuard<'_, ProfilesState> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn fail(&self, method: &'static str, error: RouterProfileStoreError) {
        self.state().failures.insert(method, error);
    }

    pub(super) fn usable(&self, name: &str, kind: ModelGroupKind) {
        self.state().groups.push((name.to_owned(), kind));
    }

    pub(super) fn set_usage(&self, capability: &str, held: u64) {
        self.state().usage.insert(capability.to_owned(), held);
    }

    /// Every create answers that the idempotency key belongs to another request.
    pub(super) fn answer_mismatch(&self) {
        self.state().mismatch = true;
    }

    pub(super) fn list_calls(&self) -> u32 {
        self.state().list_calls
    }

    pub(super) fn rows(&self) -> Vec<ProfileRow> {
        self.state().rows.clone()
    }

    fn check(&self, method: &'static str) -> Result<(), RouterProfileStoreError> {
        match self.state().failures.get(method) {
            Some(error) => Err(error.clone()),
            None => Ok(()),
        }
    }
}

impl RouterProfileAdminRepo for Profiles {
    async fn get(&self, id: RouterProfileId) -> Result<ProfileRow, RouterProfileStoreError> {
        self.check("get")?;
        self.state()
            .rows
            .iter()
            .find(|row| row.id == id)
            .cloned()
            .ok_or(RouterProfileStoreError::NotFound)
    }

    async fn list(
        &self,
        visible: &ProfileVisibility,
        after: Option<RouterProfileId>,
        limit: u32,
    ) -> Result<Vec<ProfileRow>, RouterProfileStoreError> {
        self.state().list_calls += 1;
        self.check("list")?;
        let mut rows: Vec<ProfileRow> = self
            .state()
            .rows
            .iter()
            .filter(|row| match visible {
                ProfileVisibility::All => true,
                ProfileVisibility::Orgs(orgs) => {
                    row.draft.org.is_some_and(|org| orgs.contains(&org))
                }
            })
            .filter(|row| after.is_none_or(|after| row.id.ulid() > after.ulid()))
            .cloned()
            .collect();
        rows.sort_by_key(|row| row.id.ulid());
        rows.truncate(usize::try_from(limit).unwrap());
        Ok(rows)
    }

    async fn usable_groups(
        &self,
        _: Option<OrgId>,
    ) -> Result<Vec<(String, ModelGroupKind)>, RouterProfileStoreError> {
        self.check("usable_groups")?;
        Ok(self.state().groups.clone())
    }

    async fn create(
        &self,
        _: &AuditEntry,
        id: RouterProfileId,
        draft: &ProfileDraft,
        _: &IdempotencyKey,
        _: &CapabilityClaims,
    ) -> Result<Guarded<ProfileRow>, RouterProfileStoreError> {
        self.check("create")?;
        if self.state().mismatch {
            return Ok(Guarded::Mismatch);
        }
        let row = ProfileRow {
            id,
            version: 1,
            draft: draft.clone(),
        };
        self.state().rows.push(row.clone());
        Ok(Guarded::New(row))
    }

    async fn update(
        &self,
        _: &AuditEntry,
        id: RouterProfileId,
        expected_version: u64,
        draft: &ProfileDraft,
        _: &CapabilityClaims,
    ) -> Result<ProfileRow, RouterProfileStoreError> {
        self.check("update")?;
        let mut state = self.state();
        let row = state
            .rows
            .iter_mut()
            .find(|row| row.id == id)
            .ok_or(RouterProfileStoreError::NotFound)?;
        if row.version != expected_version {
            return Err(RouterProfileStoreError::Conflict);
        }
        row.version += 1;
        row.draft = draft.clone();
        Ok(row.clone())
    }

    async fn delete(
        &self,
        _: &AuditEntry,
        id: RouterProfileId,
        _: Option<OrgId>,
        _: u64,
        _: &CapabilityClaims,
    ) -> Result<(), RouterProfileStoreError> {
        self.check("delete")?;
        self.state().rows.retain(|row| row.id != id);
        Ok(())
    }

    async fn capability_usage(&self) -> Result<BTreeMap<String, u64>, RouterProfileStoreError> {
        self.check("capability_usage")?;
        Ok(self.state().usage.clone())
    }
}

/// The active legs of a run store; nothing else of it is asked by these cases.
pub(super) struct Legs(pub(super) Vec<ActiveLeg>);

impl ShadowEvalRunRepo for Legs {
    async fn active_legs(&self) -> Result<Vec<ActiveLeg>, ShadowEvalStoreError> {
        Ok(self.0.clone())
    }

    async fn attempt_recorded(
        &self,
        _: ShadowEvalJobId,
        _: Ulid,
        _: ModelGroupId,
    ) -> Result<bool, ShadowEvalStoreError> {
        Ok(false)
    }

    async fn record_attempt(&self, _: &NewAttempt) -> Result<bool, ShadowEvalStoreError> {
        Ok(true)
    }

    async fn add_funnel(
        &self,
        _: &[(ShadowEvalJobId, LegFunnel)],
    ) -> Result<(), ShadowEvalStoreError> {
        Ok(())
    }

    async fn key_allowed_models(
        &self,
        _: ApiKeyId,
    ) -> Result<Option<Vec<String>>, ShadowEvalStoreError> {
        Ok(None)
    }

    async fn close_due(
        &self,
        _: &LeaderLease,
    ) -> Result<Vec<ShadowEvalJobId>, ShadowEvalStoreError> {
        Ok(Vec::new())
    }
}

/// A leg sampling every request of the caller's team.
pub(super) fn leg_of(team: TeamId) -> ActiveLeg {
    ActiveLeg {
        id: ShadowEvalJobId::new(Ulid::new()),
        target: Target {
            kind: TargetKind::Team,
            id: team.ulid(),
        },
        routers: vec![ModelGroupId::new(Ulid::new())],
        models: Vec::new(),
        reverse: false,
        baseline_model: None,
        judge_model: "judge".to_owned(),
        shadow_percentage: Decimal::from(100),
        max_budget: Decimal::from(10),
    }
}
