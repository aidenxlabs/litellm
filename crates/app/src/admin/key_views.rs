//! Listing, reading and editing keys (design §8.11.3; plan P10 Task 13). Reads and edits judge
//! each key by the target its own rows give; a list applies the caller's visible scope in SQL.
//! An edit never widens a key: names, models, tags and the object-permission lists only. Putting
//! a policy or a prompt on a key is the licensed `scoped_*` feature, and requiring body parameters
//! the licensed `enforced_params` feature, checked like at issue.

use litellm_domain::admin::visible_scope;
use litellm_domain::admission::enforced_params::validate_enforced_params;
use litellm_domain::admission::tags::{check_key_tags, validate_tag_name};
use litellm_domain::authz::{
    Action, AdminResource, Decision, Role, authorize, may_manage_member, role_ceiling_allows,
};
use litellm_domain::ids::{ApiKeyId, EventId};
use litellm_domain::keys::KeyNamePattern;
use litellm_domain::license::feature::FeatureId;
use litellm_domain::license::gate::GatedConfig;
use litellm_domain::platform::limits::{
    MAX_ALLOWED_AGENTS, MAX_ALLOWED_SEARCH_TOOLS, MAX_ALLOWED_VECTOR_STORES, MAX_BOUND_POLICIES,
    MAX_BOUND_PROMPTS,
};
use litellm_domain::platform::policy::wire::valid_policy_name;
use litellm_domain::platform::prompt::template::valid_name as valid_prompt_name;
use litellm_domain::platform::search::valid_name as valid_search_tool_name;
use litellm_ports::clock::{Clock, IdGen};
use litellm_ports::idempotency::{IdempotencyKey, IdempotencyRepo, RequiredPolicy};
use litellm_ports::keys::{
    KeyAdminRepo, KeyCeiling, KeyError, KeyOwner, KeyRepo, KeyWrite, StoredKey,
};
pub use litellm_ports::keys::{KeyListFilter, KeyPatch, KeyRow, KeyStateFilter};
use litellm_ports::license::LicenseRepo;
use litellm_ports::tenancy::{Actor, TenancyRepo};

use super::failure::AdminFailure;
use super::idempotent::{principal_id, recorded, request_digest, resolve};
use super::keys::{check_mint_ceiling, check_name_pattern};
use super::tenancy::audit_entry;
use crate::license::{Gate, GatedObject, LicenseError};

pub struct KeyViews<A, R, T, C, G, L, I> {
    admin: A,
    idempotency: I,
    keys: R,
    tenancy: T,
    clock: C,
    ids: G,
    gate: Gate<L, G>,
    name_pattern: Option<KeyNamePattern>,
}

fn invalid(why: &str) -> KeyError {
    KeyError::Validation(why.to_owned())
}

impl<A, R, T, C, G, L, I> KeyViews<A, R, T, C, G, L, I>
where
    A: KeyAdminRepo,
    I: IdempotencyRepo,
    R: KeyRepo,
    T: TenancyRepo,
    C: Clock,
    G: IdGen + 'static,
    L: LicenseRepo + 'static,
{
    pub fn new(
        admin: A,
        idempotency: I,
        keys: R,
        tenancy: T,
        clock: C,
        ids: G,
        gate: Gate<L, G>,
    ) -> Self {
        Self {
            admin,
            idempotency,
            keys,
            tenancy,
            clock,
            ids,
            gate,
            name_pattern: None,
        }
    }

    /// Requires a rename to fit `pattern` (`[keys] name_pattern`); a name an edit leaves as it is
    /// is not checked again, so a key named before the pattern was set stays editable.
    pub fn with_name_pattern(mut self, pattern: Option<KeyNamePattern>) -> Self {
        self.name_pattern = pattern;
        self
    }

    /// Runs a bulk edit under the caller's idempotency key (design §8.11, [`recorded`]): `work`
    /// edits the keys item by item, each in its own transaction at the version the caller read, and
    /// its reply becomes the record. A live record of the same request answers its reply without
    /// running `work`; the same key with another request is a mismatch. A request that dies before
    /// its record commits leaves none: the retry runs again and finds every item it applied at a
    /// newer version, so nothing applies twice. A replay is authorized as of now: every key the
    /// stored reply shows as edited must still be the caller's to edit (as [`Self::update`] judges
    /// it), or the replay is 403, so a caller who lost the right cannot read the result back.
    pub async fn bulk_run<F>(
        &self,
        actor: &Actor,
        idem_key: &str,
        request: &serde_json::Value,
        work: F,
    ) -> Result<serde_json::Value, AdminFailure>
    where
        F: std::future::Future<Output = serde_json::Value> + Send,
    {
        let key = resolve(RequiredPolicy::Required, Some(idem_key))?
            .ok_or(AdminFailure::IdempotencyKeyRequired)?;
        let record = IdempotencyKey {
            principal_id: principal_id(actor),
            key,
            request_sha256: request_digest("keys-bulk-update", None, request),
        };
        let (reply, replayed) = recorded(&self.idempotency, &record, async {
            Ok::<_, AdminFailure>(work.await)
        })
        .await?;
        if replayed {
            self.still_editable(actor, &reply).await?;
        }
        Ok(reply)
    }

    /// The keys a recorded bulk reply shows as edited (`ok: true`) are all still the caller's to
    /// edit. An id that does not parse cannot be judged, so it refuses.
    async fn still_editable(
        &self,
        actor: &Actor,
        reply: &serde_json::Value,
    ) -> Result<(), AdminFailure> {
        let results = reply
            .get("results")
            .and_then(serde_json::Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or_default();
        let applied = results
            .iter()
            .filter(|result| result.get("ok") == Some(&serde_json::Value::Bool(true)));
        for result in applied {
            let id = result
                .get("id")
                .and_then(serde_json::Value::as_str)
                .and_then(|raw| raw.parse::<ApiKeyId>().ok())
                .ok_or(AdminFailure::Forbidden)?;
            self.editable(actor, id)
                .await
                .map_err(|error| match error {
                    KeyError::Forbidden => AdminFailure::Forbidden,
                    other => {
                        tracing::error!(error = %other, "re-authorizing a replayed key edit failed");
                        AdminFailure::Persistence
                    }
                })?;
        }
        Ok(())
    }

    /// The stored key `id` if the caller may edit it: `keys:write` at the key and over its owner.
    /// A missing key is refused like one out of reach (D3).
    async fn editable(&self, actor: &Actor, id: ApiKeyId) -> Result<StoredKey, KeyError> {
        let stored = self.keys.load(id).await.map_err(|e| match e {
            KeyError::NotFound => KeyError::Forbidden,
            other => other,
        })?;
        match authorize(
            &actor.subject,
            &Action::Write(AdminResource::Keys),
            &stored.target,
        ) {
            Decision::Allow => {}
            Decision::Deny(_) => return Err(KeyError::Forbidden),
        }
        self.check_owner(actor, &stored.owner, &stored.target)
            .await?;
        Ok(stored)
    }

    /// The keys the caller may see (`keys:read` over its visible scope), after the key `after`.
    pub async fn list(
        &self,
        actor: &Actor,
        filter: &KeyListFilter,
        after: Option<ApiKeyId>,
        limit: u32,
    ) -> Result<Vec<KeyRow>, KeyError> {
        let scope = visible_scope(&actor.subject, AdminResource::Keys);
        self.admin
            .list_keys(&scope, filter, after, limit, self.clock.now())
            .await
    }

    /// One key, if the caller may read it; a missing key and one the caller cannot see are the
    /// same `NotFound` (D3); a store failure passes through (ruling 146 C3).
    pub async fn get(&self, actor: &Actor, id: ApiKeyId) -> Result<KeyRow, KeyError> {
        let stored = self.keys.load(id).await?;
        match authorize(
            &actor.subject,
            &Action::Read(AdminResource::Keys),
            &stored.target,
        ) {
            Decision::Allow => {}
            Decision::Deny(_) => return Err(KeyError::NotFound),
        }
        self.admin.get_key(id).await
    }

    /// Edits a key in place (`keys:write` at it, over its owner), at `expected_version`.
    pub async fn update(
        &self,
        actor: &Actor,
        id: ApiKeyId,
        expected_version: u64,
        patch: KeyPatch,
    ) -> Result<u64, KeyError> {
        validate(&patch)?;
        let stored = self.editable(actor, id).await?;
        let team = stored.target.team.ok_or(KeyError::Forbidden)?;
        if let litellm_domain::authz::Caller::Key { key, .. } = &actor.subject.caller {
            // An edit by a key never takes a key past the mint ceiling: what the patch sets must lie
            // inside the calling key, and the key must be in the caller's own team and project.
            let own = self.keys.ceiling(*key).await.map_err(|e| match e {
                KeyError::NotFound => KeyError::Forbidden,
                other => other,
            })?;
            let edited = edited(&own, team, stored.target.project, &patch);
            check_mint_ceiling(&actor.subject.caller, Some(&own), &edited)?;
        }
        if let (Some(pattern), Some(name)) = (self.name_pattern.as_ref(), patch.name.as_deref()) {
            let current = self.admin.get_key(id).await?;
            if current.name.as_deref() != Some(name) {
                check_name_pattern(Some(pattern), name)?;
            }
        }
        if patch.disable_global_guardrails.is_some() {
            // Opting a key out of the global guardrails is guardrail governance, not key upkeep:
            // it needs the right to write teams of the key's organization, which the key's own
            // owner and a team admin do not hold.
            let org_level = litellm_domain::authz::Target {
                org: stored.target.org,
                ..litellm_domain::authz::Target::default()
            };
            if authorize(
                &actor.subject,
                &Action::Write(AdminResource::Teams),
                &org_level,
            ) != Decision::Allow
            {
                return Err(KeyError::Forbidden);
            }
        }
        let tags_changed = patch.allowed_tags.is_some() || patch.default_tags.is_some();
        if tags_changed {
            let current = self.admin.get_key(id).await?;
            let allowed = patch.allowed_tags.as_ref().unwrap_or(&current.allowed_tags);
            let default = patch.default_tags.as_ref().unwrap_or(&current.default_tags);
            if !(allowed.is_empty() && default.is_empty()) {
                let tags = self.keys.team_tags(team).await?;
                check_key_tags(allowed, default, &tags.allowed, &tags.registered).map_err(
                    |tag| {
                        KeyError::Validation(format!(
                            "tag `{tag}` is not an allowed tag of the key's team"
                        ))
                    },
                )?;
            }
        }
        for (feature, names) in [
            (FeatureId::ScopedPolicies, patch.policies.as_ref()),
            (FeatureId::ScopedPrompts, patch.allowed_prompts.as_ref()),
            (FeatureId::EnforcedParams, patch.enforced_params.as_ref()),
        ] {
            let Some(names) = names.filter(|n| !n.is_empty()) else {
                continue;
            };
            let object = GatedObject {
                kind: "api_key",
                id: id.to_string(),
                org: stored.target.org,
            };
            let after = GatedConfig::Names(names.iter().cloned().collect());
            self.gate
                .check_write(actor, feature, None, Some(&after), &object)
                .await
                .map_err(|e| match e {
                    LicenseError::LicenseRequired { feature } => {
                        KeyError::LicenseRequired { feature }
                    }
                    other => KeyError::Persistence(other.to_string()),
                })?;
        }
        self.gate_route_acl(actor, id, stored.target.org, &patch)
            .await?;
        let write = KeyWrite {
            audit: audit_entry(actor, EventId::new(self.ids.ulid())),
            event: EventId::new(self.ids.ulid()),
            now: self.clock.now(),
        };
        self.admin
            .update_key(&write, id, expected_version, &patch)
            .await
    }

    /// The passthrough route ACL is the `passthrough_route_acl` feature: without the license a
    /// first or changed list is refused, narrowing a list and clearing it back to the default pass.
    async fn gate_route_acl(
        &self,
        actor: &Actor,
        id: ApiKeyId,
        org: Option<litellm_domain::ids::OrgId>,
        patch: &KeyPatch,
    ) -> Result<(), KeyError> {
        if patch.allowed_passthrough_routes.is_none() && patch.denied_passthrough_routes.is_none() {
            return Ok(());
        }
        let (allowed, denied) = self.admin.passthrough_acl(id).await?;
        let object = GatedObject {
            kind: "api_key",
            id: id.to_string(),
            org,
        };
        let routes = |list: &Option<Vec<String>>| {
            list.as_ref()
                .map(|names| GatedConfig::Routes(names.iter().cloned().collect()))
        };
        for (change, before) in [
            (&patch.allowed_passthrough_routes, allowed),
            (&patch.denied_passthrough_routes, denied),
        ] {
            let Some(after) = change else {
                continue;
            };
            self.gate
                .check_write(
                    actor,
                    FeatureId::PassthroughRouteAcl,
                    routes(&before).as_ref(),
                    routes(after).as_ref(),
                    &object,
                )
                .await
                .map_err(|e| match e {
                    LicenseError::LicenseRequired { feature } => {
                        KeyError::LicenseRequired { feature }
                    }
                    other => KeyError::Persistence(other.to_string()),
                })?;
        }
        Ok(())
    }

    /// The actor edits a key that acts with its owner's roles: it must be that user or outrank
    /// every role the user holds there, or hold a role at or above a ServiceAccount's bound role.
    async fn check_owner(
        &self,
        actor: &Actor,
        owner: &KeyOwner,
        target: &litellm_domain::authz::Target,
    ) -> Result<(), KeyError> {
        let allowed = match owner {
            KeyOwner::User(user) => {
                let me = match actor.subject.caller {
                    litellm_domain::authz::Caller::Session { user } => Some(user),
                    litellm_domain::authz::Caller::Key { owner_user, .. } => owner_user,
                    litellm_domain::authz::Caller::External { user, .. } => user,
                    litellm_domain::authz::Caller::MasterKey => None,
                };
                if me == Some(*user) {
                    true
                } else {
                    let org = target.org.ok_or(KeyError::Forbidden)?;
                    let held =
                        self.tenancy
                            .member_grants(*user, org)
                            .await
                            .map_err(|e| match e {
                                litellm_ports::tenancy::TenancyError::NotFound => {
                                    KeyError::Forbidden
                                }
                                other => KeyError::from(other),
                            })?;
                    may_manage_member(&actor.subject.grants, &held, target)
                }
            }
            KeyOwner::ServiceAccount(_, role) => role_ceiling_allows(
                &actor.subject.grants,
                *role,
                &litellm_domain::authz::Target {
                    project: target.project.filter(|_| *role == Role::ProjectAdmin),
                    owner_user: None,
                    key: None,
                    ..*target
                },
            ),
        };
        if allowed {
            Ok(())
        } else {
            Err(KeyError::Forbidden)
        }
    }
}

/// The key a key caller's edit could yield, for the mint ceiling: the caller's own ceiling with the
/// edited key's place and every field the patch sets, so only what the patch changes is judged.
fn edited(
    own: &KeyCeiling,
    team: litellm_domain::ids::TeamId,
    project: Option<litellm_domain::ids::ProjectId>,
    patch: &KeyPatch,
) -> KeyCeiling {
    let mut edited = own.clone();
    edited.team = team;
    edited.project = project;
    if let Some(models) = &patch.allowed_models {
        edited.allowed_models.clone_from(models);
    }
    if let Some(prompts) = &patch.allowed_prompts {
        edited.allowed_prompts.clone_from(prompts);
    }
    if let Some(tools) = &patch.allowed_search_tools {
        edited.allowed_search_tools.clone_from(tools);
    }
    if let Some(policies) = &patch.policies {
        edited.policies.clone_from(policies);
    }
    if let Some(params) = &patch.enforced_params {
        edited.enforced_params.clone_from(params);
    }
    if let Some(routes) = &patch.allowed_passthrough_routes {
        edited.allowed_passthrough_routes.clone_from(routes);
    }
    if let Some(routes) = &patch.denied_passthrough_routes {
        edited.denied_passthrough_routes.clone_from(routes);
    }
    if let Some(agents) = &patch.allowed_agents {
        edited.allowed_agents.clone_from(agents);
    }
    if let Some(stores) = &patch.allowed_vector_stores {
        edited.allowed_vector_stores = stores
            .as_ref()
            .map(|ids| ids.iter().map(ToString::to_string).collect());
    }
    edited
}

fn validate(patch: &KeyPatch) -> Result<(), KeyError> {
    if patch.name.as_ref().is_some_and(|n| n.trim().is_empty()) {
        return Err(invalid("key name is empty"));
    }
    for tag in patch
        .allowed_tags
        .iter()
        .flatten()
        .chain(patch.default_tags.iter().flatten())
    {
        validate_tag_name(tag).map_err(|e| KeyError::Validation(e.to_string()))?;
    }
    if patch
        .allowed_prompts
        .as_ref()
        .is_some_and(|p| p.len() > MAX_BOUND_PROMPTS || p.iter().any(|n| !valid_prompt_name(n)))
    {
        return Err(invalid(
            "`allowed_prompts` holds too many or invalid prompt names",
        ));
    }
    if patch.allowed_search_tools.as_ref().is_some_and(|p| {
        p.len() > MAX_ALLOWED_SEARCH_TOOLS || p.iter().any(|n| !valid_search_tool_name(n))
    }) {
        return Err(invalid(
            "`allowed_search_tools` holds too many or invalid search tool names",
        ));
    }
    if patch
        .allowed_agents
        .iter()
        .flatten()
        .any(|agents| agents.len() > MAX_ALLOWED_AGENTS)
    {
        return Err(invalid("`allowed_agents` holds too many agents"));
    }
    if patch
        .allowed_vector_stores
        .iter()
        .flatten()
        .any(|stores| stores.len() > MAX_ALLOWED_VECTOR_STORES)
    {
        return Err(invalid(
            "`allowed_vector_stores` holds too many vector stores",
        ));
    }
    if patch
        .policies
        .as_ref()
        .is_some_and(|p| p.len() > MAX_BOUND_POLICIES || p.iter().any(|n| !valid_policy_name(n)))
    {
        return Err(invalid("`policies` holds too many or invalid policy names"));
    }
    if let Some(params) = &patch.enforced_params {
        validate_enforced_params(params).map_err(|e| KeyError::Validation(e.to_string()))?;
    }
    Ok(())
}

/// What the HTTP layer needs from key reads and edits.
pub trait KeyViewFlows: Send + Sync + 'static {
    fn list(
        &self,
        actor: &Actor,
        filter: &KeyListFilter,
        after: Option<ApiKeyId>,
        limit: u32,
    ) -> impl std::future::Future<Output = Result<Vec<KeyRow>, KeyError>> + Send;

    fn get(
        &self,
        actor: &Actor,
        id: ApiKeyId,
    ) -> impl std::future::Future<Output = Result<KeyRow, KeyError>> + Send;

    fn update(
        &self,
        actor: &Actor,
        id: ApiKeyId,
        expected_version: u64,
        patch: KeyPatch,
    ) -> impl std::future::Future<Output = Result<u64, KeyError>> + Send;

    fn bulk_run<F>(
        &self,
        actor: &Actor,
        idem_key: &str,
        request: &serde_json::Value,
        work: F,
    ) -> impl std::future::Future<Output = Result<serde_json::Value, AdminFailure>> + Send
    where
        F: std::future::Future<Output = serde_json::Value> + Send;
}

impl<A, R, T, C, G, L, I> KeyViewFlows for KeyViews<A, R, T, C, G, L, I>
where
    A: KeyAdminRepo + 'static,
    I: IdempotencyRepo + 'static,
    R: KeyRepo + 'static,
    T: TenancyRepo + 'static,
    C: Clock + 'static,
    G: IdGen + 'static,
    L: LicenseRepo + 'static,
{
    async fn list(
        &self,
        actor: &Actor,
        filter: &KeyListFilter,
        after: Option<ApiKeyId>,
        limit: u32,
    ) -> Result<Vec<KeyRow>, KeyError> {
        KeyViews::list(self, actor, filter, after, limit).await
    }

    async fn get(&self, actor: &Actor, id: ApiKeyId) -> Result<KeyRow, KeyError> {
        KeyViews::get(self, actor, id).await
    }

    async fn update(
        &self,
        actor: &Actor,
        id: ApiKeyId,
        expected_version: u64,
        patch: KeyPatch,
    ) -> Result<u64, KeyError> {
        KeyViews::update(self, actor, id, expected_version, patch).await
    }

    async fn bulk_run<F>(
        &self,
        actor: &Actor,
        idem_key: &str,
        request: &serde_json::Value,
        work: F,
    ) -> Result<serde_json::Value, AdminFailure>
    where
        F: std::future::Future<Output = serde_json::Value> + Send,
    {
        KeyViews::bulk_run(self, actor, idem_key, request, work).await
    }
}
