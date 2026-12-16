//! Managed agent identity edges (design §8.23.7): the binding fields an administrator writes are
//! validated before anything is stored, a storage failure of the binding writes or reads is
//! answered as such, and the verifier never trusts an agent read it could not make.
//!
//! D2 exception: the agent identity store and its writer are typed stand-ins answering fixed
//! results; the PostgreSQL ones are covered in `infra_postgres`.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use jiff::Timestamp;
use litellm_app::UlidGen;
use litellm_app::admin::failure::AdminFailure;
use litellm_app::agents::identity::{
    AgentIdentityAdmin, ManagedIdentityError, ManagedIdentityVerifier, TrustedProviders,
};
use litellm_app::identity::directory::LoadedProvider;
use litellm_domain::authz::{Caller, Role, RoleGrant, RoleScope, Subject};
use litellm_domain::identity::mapping::RoleSync;
use litellm_domain::identity::provider::{
    JwtClaimMap, JwtConfig, ProviderConfig, ProviderKind, ProviderMode, Unregistered,
};
use litellm_domain::ids::{AgentId, IdentityProviderId, OrgId, UserId};
use litellm_domain::platform::agent::identity::IdentityBinding;
use litellm_domain::platform::agent::record::ExecutionMode;
use litellm_infra_http::{HttpClients, HttpConfig};
use litellm_infra_identity::{JwtSettings, JwtVerifier};
use litellm_ports::agent_identity::{
    AgentIdentityAdminRepo, AgentIdentityError, AgentIdentityRepo, BindingDraft, BindingWriteError,
    ManagedAgentRow,
};
use litellm_ports::identity::ProviderRow;
use litellm_ports::tenancy::{Actor, AuditEntry};
use litellm_util::secret::SecretValue;
use serde_json::json;
use ulid::Ulid;
use url::Url;

const ISSUER: &str = "https://issuer.example";

struct Providers(Vec<Arc<LoadedProvider>>);

impl TrustedProviders for Providers {
    fn of(&self, _owner: Option<OrgId>) -> Vec<Arc<LoadedProvider>> {
        self.0.clone()
    }
}

fn jwt_provider() -> Arc<LoadedProvider> {
    Arc::new(LoadedProvider {
        row: ProviderRow {
            id: IdentityProviderId::new(Ulid::new()),
            owner_org: None,
            name: "entra".to_owned(),
            kind: ProviderKind::Jwt,
            enabled: true,
            mode: ProviderMode::Active,
            config: json!({}),
            credential_id: None,
            aux_credential_id: None,
            max_role: Role::Member,
            role_sync: RoleSync::Sync,
            jit_enabled: false,
            created_by_role: None,
            version: 1,
            jwks_refreshed_at: None,
        },
        config: ProviderConfig::Jwt(JwtConfig {
            issuer: ISSUER.to_owned(),
            audience: "gateway-api".to_owned(),
            jwks_uri: Url::parse("https://issuer.example/jwks").unwrap(),
            tenant_claim: None,
            claim_map: JwtClaimMap::default(),
            max_token_lifetime_s: 86_400,
            unregistered_behavior: Unregistered::Reject,
            user_id_upsert: false,
            allow_admin_scopes: false,
            userinfo: None,
        }),
        mappings: Vec::new(),
    })
}

/// Answers every agent read with `row` (or a storage failure) and every application lookup the
/// same way.
struct Store(Result<Option<ManagedAgentRow>, AgentIdentityError>);

impl AgentIdentityRepo for Store {
    async fn agent(&self, _: AgentId) -> Result<Option<ManagedAgentRow>, AgentIdentityError> {
        self.0.clone()
    }

    async fn agent_of_application(
        &self,
        _: &str,
        _: &str,
        _: &str,
    ) -> Result<Option<AgentId>, AgentIdentityError> {
        self.0.clone().map(|row| row.map(|row| row.id))
    }

    async fn verified_subject(
        &self,
        _: &str,
        _: &str,
        _: &str,
    ) -> Result<bool, AgentIdentityError> {
        Ok(false)
    }

    async fn touch_authenticated(&self, _: AgentId, _: i64) -> Result<(), AgentIdentityError> {
        Ok(())
    }
}

/// Answers every binding write with `answer`.
struct Writes(Result<i64, BindingWriteError>);

impl AgentIdentityAdminRepo for Writes {
    async fn bind(
        &self,
        _: &AuditEntry,
        _: AgentId,
        _: Option<OrgId>,
        _: &BindingDraft,
    ) -> Result<i64, BindingWriteError> {
        self.0.clone()
    }

    async fn unbind(
        &self,
        _: &AuditEntry,
        _: AgentId,
        _: Option<OrgId>,
    ) -> Result<(), BindingWriteError> {
        self.0.clone().map(|_| ())
    }
}

fn agent_row(org: OrgId) -> ManagedAgentRow {
    ManagedAgentRow {
        id: AgentId::new(Ulid::new()),
        owner: Some(org),
        owner_team: None,
        owner_user: None,
        enabled: true,
        mode: ExecutionMode::Autonomous,
        identity_managed: true,
        binding: Some(IdentityBinding {
            active: true,
            issuer: ISSUER.to_owned(),
            tenant_id: "tenant-1".to_owned(),
            client_id: "client-1".to_owned(),
            service_principal_id: Some("sp-1".to_owned()),
            required_roles: BTreeSet::new(),
            required_scopes: BTreeSet::new(),
            revision: 1,
        }),
    }
}

fn org_admin(org: OrgId) -> Actor {
    Actor {
        subject: Subject {
            caller: Caller::Session {
                user: UserId::new(Ulid::new()),
            },
            grants: vec![RoleGrant {
                role: Role::OrgAdmin,
                scope: RoleScope::Org(org),
            }],
        },
        audit_id: "org-admin".to_owned(),
    }
}

fn draft() -> BindingDraft {
    BindingDraft {
        provider: "entra".to_owned(),
        issuer: ISSUER.to_owned(),
        tenant_id: "tenant-1".to_owned(),
        client_id: "client-1".to_owned(),
        service_principal_id: Some("sp-1".to_owned()),
        required_roles: vec!["Agent.Invoke".to_owned()],
        required_scopes: Vec::new(),
    }
}

fn failed_field(failure: Result<impl std::fmt::Debug, AdminFailure>) -> String {
    match failure {
        Err(AdminFailure::Validation { fields }) => fields[0].path.clone(),
        other => panic!("expected a validation failure, got {other:?}"),
    }
}

#[tokio::test]
async fn binding_fields_are_validated_before_anything_is_written() {
    let org = OrgId::new(Ulid::new());
    let row = agent_row(org);
    let id = row.id;
    let admin = AgentIdentityAdmin::new(
        Providers(vec![jwt_provider()]),
        Store(Ok(Some(row))),
        Writes(Err(BindingWriteError::Db(
            "a write was attempted".to_owned(),
        ))),
        UlidGen,
    );
    let actor = org_admin(org);
    let cases = [
        (
            BindingDraft {
                tenant_id: "   ".to_owned(),
                ..draft()
            },
            "tenant_id",
        ),
        (
            BindingDraft {
                client_id: "c".repeat(257),
                ..draft()
            },
            "client_id",
        ),
        (
            BindingDraft {
                service_principal_id: Some(String::new()),
                ..draft()
            },
            "service_principal_id",
        ),
        (
            BindingDraft {
                required_roles: (0..65).map(|n| format!("Role.{n}")).collect(),
                ..draft()
            },
            "required_roles",
        ),
        (
            BindingDraft {
                required_scopes: vec!["read".to_owned(), " ".to_owned()],
                ..draft()
            },
            "required_scopes",
        ),
    ];
    for (draft, field) in cases {
        assert_eq!(failed_field(admin.bind(&actor, id, draft).await), field);
    }
}

#[tokio::test]
async fn binding_write_failures_are_answered_as_missing_conflicting_or_unpersisted() {
    let org = OrgId::new(Ulid::new());
    let row = agent_row(org);
    let id = row.id;
    let actor = org_admin(org);
    for (answer, expected) in [
        (Err(BindingWriteError::NotFound), AdminFailure::NotFound),
        (Err(BindingWriteError::Duplicate), AdminFailure::Conflict),
        (
            Err(BindingWriteError::Db("deadlock detected".to_owned())),
            AdminFailure::Persistence,
        ),
    ] {
        let admin = AgentIdentityAdmin::new(
            Providers(vec![jwt_provider()]),
            Store(Ok(Some(row.clone()))),
            Writes(answer),
            UlidGen,
        );
        assert_eq!(admin.bind(&actor, id, draft()).await.unwrap_err(), expected);
        assert_eq!(admin.unbind(&actor, id).await.unwrap_err(), expected);
    }
}

#[tokio::test]
async fn a_failed_agent_read_is_a_persistence_failure_for_admins_and_unavailable_for_tokens() {
    let broken = || Store(Err(AgentIdentityError::Db("connection reset".to_owned())));
    let admin = AgentIdentityAdmin::new(
        Providers(vec![jwt_provider()]),
        broken(),
        Writes(Ok(1)),
        UlidGen,
    );
    let org = OrgId::new(Ulid::new());
    let id = AgentId::new(Ulid::new());
    assert_eq!(
        admin.status(&org_admin(org), id).await,
        Err(AdminFailure::Persistence)
    );

    let verifier = ManagedIdentityVerifier::new(
        Providers(vec![jwt_provider()]),
        JwtVerifier::with_settings(
            HttpClients::new(HttpConfig::default()).unwrap(),
            JwtSettings {
                request_timeout: Duration::from_secs(5),
                ..JwtSettings::default()
            },
        ),
        broken(),
    );
    let segment = |value: serde_json::Value| URL_SAFE_NO_PAD.encode(value.to_string());
    let token = SecretValue::new(format!(
        "{}.{}.c2ln",
        segment(json!({ "alg": "RS256", "typ": "JWT" })),
        segment(json!({ "iss": ISSUER, "tid": "tenant-1", "azp": "client-1" })),
    ));
    assert_eq!(
        verifier.agent_named(&token).await,
        None,
        "an application lookup that fails names no agent"
    );
    assert_eq!(
        verifier
            .authenticate(id, "/v1/chat/completions", &token, Timestamp::now())
            .await,
        Err(ManagedIdentityError::Unavailable)
    );
}
