//! Limit policy templates for the management API (design §8.11.2 `limit-policy-templates`; plan
//! P10 Task 9b, D19). A platform administrator manages the global templates, an organization
//! administrator its own organization's; a global template can be referenced from any
//! organization, an organization's own only from inside it (the repository checks the entity's
//! organization against the template's owner under the row lock).

use litellm_domain::admin::{VisibleScope, visible_scope};
use litellm_domain::authz::{Action, AdminResource, Caller, Decision, Target, authorize};
use litellm_domain::ids::{LimitTemplateId, OrgId};
use litellm_domain::limits::LimitPolicy;
use litellm_ports::clock::IdGen;
use litellm_ports::tenancy::{
    Actor, LimitSource, LimitTarget, LimitTemplateRepo, TemplateReferrers, TemplateRow,
    TenancyError, TenancyRepo,
};

use super::idempotent::create_key;
use super::keys::{KeyWriteBounds, check_key_write_ceilings};
use super::tenancy::{Tenancy, hide_missing, key_refused, permit, require_name, validate_policy};

/// The longest template name the table takes.
const NAME_MAX: usize = 128;

/// The referrers of one kind a read lists; a template with more says so (`truncated`).
const REFERRERS_PER_KIND: u32 = 200;

pub struct LimitTemplateAdmin<R: TenancyRepo, G: IdGen, T> {
    tenancy: Tenancy<R, G>,
    templates: T,
}

impl<R, G, T> LimitTemplateAdmin<R, G, T>
where
    R: TenancyRepo,
    G: IdGen,
    T: LimitTemplateRepo,
{
    pub fn new(tenancy: Tenancy<R, G>, templates: T) -> Self {
        LimitTemplateAdmin { tenancy, templates }
    }

    fn check_fields(name: Option<&str>, policy: Option<&LimitPolicy>) -> Result<(), TenancyError> {
        if let Some(name) = name {
            require_name("template name", name)?;
            if name.chars().count() > NAME_MAX {
                return Err(TenancyError::Validation(format!(
                    "template name is at most {NAME_MAX} characters"
                )));
            }
        }
        validate_policy(policy)
    }

    /// `limits:write` at the template's owner: the organization, or platform-wide for a global
    /// template.
    fn permit_write(actor: &Actor, owner: Option<OrgId>) -> Result<(), TenancyError> {
        let target = Target {
            org: owner,
            ..Target::default()
        };
        permit(actor, AdminResource::Limits, &target)
    }

    pub async fn create_template(
        &self,
        actor: &Actor,
        owner_org: Option<OrgId>,
        name: String,
        policy: LimitPolicy,
        idem_key: Option<&str>,
    ) -> Result<LimitTemplateId, TenancyError> {
        Self::check_fields(Some(&name), Some(&policy))?;
        match owner_org {
            Some(org) => {
                self.tenancy
                    .authorized_target(actor, AdminResource::Limits, LimitTarget::Org(org))
                    .await?;
            }
            None => Self::permit_write(actor, None)?,
        }
        let idem = create_key(
            actor,
            "limit-policy-templates-create",
            idem_key,
            &serde_json::json!({"owner_org_id": owner_org, "name": name, "policy": policy}),
        )
        .map_err(key_refused)?;
        let id = LimitTemplateId::new(self.tenancy.next_ulid());
        self.templates
            .create_template(
                &self.tenancy.audit(actor),
                id,
                owner_org,
                &name,
                &policy,
                idem.as_ref(),
            )
            .await
    }

    /// A template the caller may read: global ones to any reader of limits, an organization's own
    /// to that organization's readers; anything else is `NotFound`.
    pub async fn get_template(
        &self,
        actor: &Actor,
        id: LimitTemplateId,
    ) -> Result<TemplateRow, TenancyError> {
        let row = self.templates.get_template(id).await?;
        let readable = match row.owner_org {
            Some(org) => {
                let target = Target {
                    org: Some(org),
                    ..Target::default()
                };
                authorize(
                    &actor.subject,
                    &Action::Read(AdminResource::Limits),
                    &target,
                ) == Decision::Allow
            }
            None => {
                visible_scope(&actor.subject, AdminResource::Limits)
                    != litellm_domain::admin::VisibleScope::Nothing
            }
        };
        if readable {
            Ok(row)
        } else {
            Err(TenancyError::NotFound)
        }
    }

    pub async fn list_templates(
        &self,
        actor: &Actor,
        after: Option<LimitTemplateId>,
        limit: u32,
    ) -> Result<Vec<TemplateRow>, TenancyError> {
        let scope = visible_scope(&actor.subject, AdminResource::Limits);
        self.templates.list_templates(&scope, after, limit).await
    }

    /// The teams, key lineages and end users of the caller's visible scope that refer to a
    /// template the caller may read. The entities of other organizations are not listed, even
    /// when the template is global: the scope is the one every limits read uses.
    pub async fn template_referrers(
        &self,
        actor: &Actor,
        id: LimitTemplateId,
    ) -> Result<TemplateReferrers, TenancyError> {
        self.get_template(actor, id).await?;
        let scope = visible_scope(&actor.subject, AdminResource::Limits);
        self.templates
            .template_referrers(&scope, id, REFERRERS_PER_KIND)
            .await
    }

    async fn row_for_write(
        &self,
        actor: &Actor,
        id: LimitTemplateId,
    ) -> Result<TemplateRow, TenancyError> {
        let row = self
            .templates
            .get_template(id)
            .await
            .map_err(|e| hide_missing(actor, AdminResource::Limits, e))?;
        Self::permit_write(actor, row.owner_org)?;
        Ok(row)
    }

    /// A new policy reaches every referrer at once. A key (`Caller::Key`) changing the policy of a
    /// template that a live key lineage refers to, its own included, is held to the limit part of
    /// the mint ceiling (ruling 257, design §8.11.3): the new policy must lie within the calling
    /// key's lineage limit as it stands, by the one check `keys::check_key_write_ceilings`.
    /// Sessions, the master key and external callers are bounded by their roles alone.
    pub async fn update_template(
        &self,
        actor: &Actor,
        id: LimitTemplateId,
        expected_version: u64,
        name: Option<String>,
        policy: Option<LimitPolicy>,
    ) -> Result<u64, TenancyError> {
        Self::check_fields(name.as_deref(), policy.as_ref())?;
        self.row_for_write(actor, id).await?;
        if let (Caller::Key { .. }, Some(policy)) = (&actor.subject.caller, policy.as_ref()) {
            let referrers = self
                .templates
                .template_referrers(&VisibleScope::Platform, id, 1)
                .await?;
            if !referrers.keys.is_empty() {
                check_key_write_ceilings(
                    &self.tenancy.repo,
                    None,
                    &actor.subject.caller,
                    KeyWriteBounds::limit(Some(policy)),
                )
                .await?;
            }
        }
        self.templates
            .update_template(
                &self.tenancy.audit(actor),
                id,
                expected_version,
                name.as_deref(),
                policy.as_ref(),
            )
            .await
    }

    /// Refused with the number of referrers while any live team, end user or key refers to it.
    pub async fn delete_template(
        &self,
        actor: &Actor,
        id: LimitTemplateId,
    ) -> Result<(), TenancyError> {
        self.row_for_write(actor, id).await?;
        self.templates
            .delete_template(&self.tenancy.audit(actor), id)
            .await
    }

    /// Sets what an entity's limits come from: its own policy, a template, or nothing. The entity
    /// takes either an inline policy or a template, never both. Needs `limits:write` at the
    /// entity. A key setting a key's template or clearing it is held to the limit part of the
    /// mint ceiling (ruling 257), as an inline policy is in `Tenancy::set_limit_policy`
    /// (`keys::check_key_write_ceilings`): the template's policy, or no limit at all, must lie within
    /// the calling key's. A template that is missing and one of another organization are the same
    /// refusal to everyone but the platform.
    pub async fn assign_limit_source(
        &self,
        actor: &Actor,
        target: LimitTarget,
        source: Option<LimitSource>,
        expected_version: u64,
    ) -> Result<u64, TenancyError> {
        let refused = |e| hide_missing(actor, AdminResource::Limits, e);
        match source {
            Some(LimitSource::Inline(policy)) => {
                self.tenancy
                    .set_limit_policy(actor, target, Some(policy), expected_version)
                    .await
            }
            Some(LimitSource::Template(template)) => {
                let at = self
                    .tenancy
                    .authorized_target(actor, AdminResource::Limits, target)
                    .await?;
                if let LimitTarget::Key(_) = target {
                    let found = self.templates.get_template(template).await;
                    let policy = found.map_err(refused)?.policy;
                    check_key_write_ceilings(
                        &self.tenancy.repo,
                        at.team.map(|team| (team, at.project)),
                        &actor.subject.caller,
                        KeyWriteBounds::limit(Some(&policy)),
                    )
                    .await?;
                }
                self.templates
                    .assign_template(
                        &self.tenancy.audit(actor),
                        target,
                        Some(template),
                        expected_version,
                    )
                    .await
                    .map_err(refused)
            }
            None => {
                self.tenancy
                    .authorized_target(actor, AdminResource::Limits, target)
                    .await?;
                if let LimitTarget::Key(_) = target {
                    check_key_write_ceilings(
                        &self.tenancy.repo,
                        None,
                        &actor.subject.caller,
                        KeyWriteBounds::limit(None),
                    )
                    .await?;
                }
                self.templates
                    .assign_template(&self.tenancy.audit(actor), target, None, expected_version)
                    .await
            }
        }
    }
}

flows! {
    /// What the HTTP layer needs from limit policy templates.
    LimitTemplateFlows for LimitTemplateAdmin<R, G, T>,
    impl [R: TenancyRepo + 'static, G: IdGen + 'static, T: LimitTemplateRepo + 'static]
    where [] {
        fn create_template(&self, actor: &Actor, owner_org: Option<OrgId>, name: String, policy: LimitPolicy, idem_key: Option<&str>) -> Result<LimitTemplateId, TenancyError>;
        fn get_template(&self, actor: &Actor, id: LimitTemplateId) -> Result<TemplateRow, TenancyError>;
        fn list_templates(&self, actor: &Actor, after: Option<LimitTemplateId>, limit: u32) -> Result<Vec<TemplateRow>, TenancyError>;
        fn update_template(&self, actor: &Actor, id: LimitTemplateId, expected_version: u64, name: Option<String>, policy: Option<LimitPolicy>) -> Result<u64, TenancyError>;
        fn delete_template(&self, actor: &Actor, id: LimitTemplateId) -> Result<(), TenancyError>;
        fn template_referrers(&self, actor: &Actor, id: LimitTemplateId) -> Result<TemplateReferrers, TenancyError>;
        fn assign_limit_source(&self, actor: &Actor, target: LimitTarget, source: Option<LimitSource>, expected_version: u64) -> Result<u64, TenancyError>;
    }
}
