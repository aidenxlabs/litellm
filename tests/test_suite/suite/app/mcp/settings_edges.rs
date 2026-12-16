//! MCP settings beyond `settings`: a store that cannot be read, a platform document holding
//! other sections only, the public catalog section that only the platform has, and an organization
//! without an override of its own.

use std::collections::HashMap;
use std::sync::Mutex;

use litellm_app::UlidGen;
use litellm_app::mcp::public_registry::PublicCatalogSwitch;
use litellm_app::mcp::settings::{
    Section, SectionFlows, SettingsError, SettingsFlows, SettingsService,
};
use litellm_domain::authz::{Caller, Role, RoleGrant, RoleScope, Subject};
use litellm_domain::ids::{OrgId, UserId};
use litellm_domain::mcp::semantic::SemanticFilterSettings;
use litellm_ports::mcp::{McpSettingsRepo, McpSettingsRepoError, StoredMcpSettings};
use litellm_ports::tenancy::{Actor, AuditEntry};
use serde_json::{Value, json};
use ulid::Ulid;

/// The platform document and the organizations' documents in memory; `down` fails every call.
#[derive(Default)]
struct Docs {
    docs: Mutex<HashMap<Option<OrgId>, StoredMcpSettings>>,
    down: bool,
}

impl Docs {
    fn with_platform(value: Value) -> Docs {
        let docs = Docs::default();
        docs.docs
            .lock()
            .unwrap()
            .insert(None, StoredMcpSettings { value, version: 1 });
        docs
    }
}

impl McpSettingsRepo for Docs {
    async fn get(
        &self,
        owner: Option<OrgId>,
    ) -> Result<Option<StoredMcpSettings>, McpSettingsRepoError> {
        if self.down {
            return Err(McpSettingsRepoError::Db(
                "the settings store is down".to_owned(),
            ));
        }
        Ok(self.docs.lock().unwrap().get(&owner).cloned())
    }

    async fn put(
        &self,
        _: &AuditEntry,
        owner: Option<OrgId>,
        value: &Value,
        _: Option<u64>,
    ) -> Result<StoredMcpSettings, McpSettingsRepoError> {
        if self.down {
            return Err(McpSettingsRepoError::Db(
                "the settings store is down".to_owned(),
            ));
        }
        let mut docs = self.docs.lock().unwrap();
        let version = docs.get(&owner).map_or(1, |stored| stored.version + 1);
        let stored = StoredMcpSettings {
            value: value.clone(),
            version,
        };
        docs.insert(owner, stored.clone());
        Ok(stored)
    }
}

fn platform_admin() -> Actor {
    Actor {
        subject: Subject {
            caller: Caller::Session {
                user: UserId::new(Ulid::new()),
            },
            grants: vec![RoleGrant {
                role: Role::PlatformAdmin,
                scope: RoleScope::Platform,
            }],
        },
        audit_id: "test".to_owned(),
    }
}

#[test]
fn each_section_has_its_document_key() {
    assert_eq!(Section::ToolSearch.key(), "tool_search");
    assert_eq!(Section::ClientAllowlist.key(), "client_allowlist");
    assert_eq!(Section::PublicCatalog.key(), "public_catalog");
}

#[tokio::test]
async fn a_store_that_cannot_be_read_is_unavailable_and_keeps_the_public_catalog_closed() {
    let service = SettingsService::new(
        Docs {
            down: true,
            ..Docs::default()
        },
        UlidGen,
    );
    assert_eq!(
        service
            .effective(OrgId::new(Ulid::new()))
            .await
            .unwrap_err(),
        SettingsError::Unavailable
    );
    assert_eq!(
        service.platform(&platform_admin()).await.unwrap_err(),
        SettingsError::Unavailable
    );
    assert!(!service.public_catalog_enabled().await);
    assert!(!PublicCatalogSwitch::enabled(&service).await);
}

#[tokio::test]
async fn a_platform_document_without_a_semantic_filter_section_runs_the_default_filter() {
    let service = SettingsService::new(
        Docs::with_platform(json!({"tool_search": {"default_on": true}})),
        UlidGen,
    );
    assert_eq!(
        service.effective(OrgId::new(Ulid::new())).await.unwrap(),
        SemanticFilterSettings::default()
    );
    let platform = service.platform(&platform_admin()).await.unwrap();
    assert_eq!(platform.settings, SemanticFilterSettings::default());
    assert_eq!(platform.version, Some(1));
}

#[tokio::test]
async fn the_public_catalog_section_belongs_to_the_platform_document_only() {
    let service = SettingsService::new(Docs::default(), UlidGen);
    let actor = platform_admin();
    let read = service
        .read(&actor, Section::PublicCatalog, None)
        .await
        .unwrap();
    assert_eq!(read.value, json!({"enabled": true}));
    assert_eq!(read.version, None);
    assert!(PublicCatalogSwitch::enabled(&service).await);

    let org = Some(OrgId::new(Ulid::new()));
    assert_eq!(
        service
            .read(&actor, Section::PublicCatalog, org)
            .await
            .unwrap_err(),
        SettingsError::NotFound
    );
    assert_eq!(
        service
            .write(
                &actor,
                Section::PublicCatalog,
                org,
                json!({"enabled": false}),
                None
            )
            .await
            .unwrap_err(),
        SettingsError::NotFound
    );

    let written = service
        .write(
            &actor,
            Section::PublicCatalog,
            None,
            json!({"enabled": false}),
            None,
        )
        .await
        .unwrap();
    assert_eq!(written.value, json!({"enabled": false}));
    assert_eq!(written.effective, json!({"enabled": false}));
    assert_eq!(written.version, Some(1));
    assert!(!service.public_catalog_enabled().await);
    assert!(!PublicCatalogSwitch::enabled(&service).await);
}

#[tokio::test]
async fn an_organization_without_an_override_runs_the_platform_tool_search() {
    let service = SettingsService::new(Docs::default(), UlidGen);
    let actor = platform_admin();
    service
        .write(
            &actor,
            Section::ToolSearch,
            None,
            json!({"default_on": true}),
            None,
        )
        .await
        .unwrap();
    let org = OrgId::new(Ulid::new());
    let view = service
        .read(&actor, Section::ToolSearch, Some(org))
        .await
        .unwrap();
    assert_eq!(view.value, Value::Null);
    assert_eq!(view.effective, json!({"default_on": true}));
    assert_eq!(view.version, None);
    assert!(service.effective_tool_search(org).await.unwrap().default_on);
}
