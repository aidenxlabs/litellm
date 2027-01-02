//! `/admin/v1/model-groups`, `/deployments`, `/credentials`, `/meta/providers`, `/meta/models`, the
//! routing resources and `/routing-defaults` (plan P10 Tasks 17 and 18; design §8.11.4) over the real
//! authentication chain and use cases.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use base64::Engine;
use http::{Method, StatusCode};
use litellm_api_http::admin::error::AdminError;
use litellm_api_http::admin::extract::{AdminAuthority, AdminCaller};
use litellm_api_http::session::PublicEdge;
use litellm_app::UlidGen;
use litellm_app::admin::credentials::CredentialsAdmin;
use litellm_app::admin::models::{
    DeploymentRow, ModelsAdmin, ProviderEntry, ReachabilityProbe, RegistryDirectory,
};
use litellm_app::admin::routing::RoutingAdmin;
use litellm_app::admin::settings::SettingsAdmin;
use litellm_app::admin::tenancy::Tenancy;
use litellm_app::secrets::{CredentialService, PlaintextCache};
use litellm_domain::authz::{Caller, Role, RoleGrant, RoleScope, Subject};
use litellm_domain::cost::catalog::parse_document;
use litellm_domain::credential::CredentialKind;
use litellm_domain::ids::UserId;
use litellm_infra_http::{HttpAgentOutbound, HttpClients, HttpConfig};
use litellm_infra_postgres::admin_models::PgModelAdminRepo;
use litellm_infra_postgres::credentials::PgCredentialRepo;
use litellm_infra_postgres::kek::PgKekStore;
use litellm_infra_postgres::settings::PgSettingsRepo;
use litellm_infra_postgres::tenancy::PgTenancyRepo;
use litellm_infra_secrets::KeyRing;
use litellm_ports::admin::{CatalogModels, ProviderDirectory};
use litellm_ports::provider::{
    CallerCredential, CredentialOffer, ProviderId, ProviderRegion, ProviderRegistry, Retirement,
};
use litellm_ports::secrets::{KekId, KekStore};
use litellm_ports::tenancy::{Actor, NewOrg};
use litellm_test_suite::http_fixture::HttpFixture;
use litellm_test_suite::workspace_root;
use litellm_util::secret::SecretValue;
use rand::RngCore;
use rand::rngs::OsRng;
use serde_json::{Value, json};
use ulid::Ulid;
use zeroize::Zeroizing;

use super::admin_identity::{AdminRig, Browser, code};
use super::{Base, body_bytes, body_json, ctx, edge};

pub(super) mod legacy_routes;

pub(super) const KEK: &str = "kek-http-models";
/// The one model the rig's catalog prices for video seconds.
const VIDEO_MODEL: &str = "sora-2";
const CANARY: &str = "sk-test-canary-0123456789";

struct Directory;

impl ProviderDirectory for Directory {
    fn canonical(&self, name: &str) -> Option<String> {
        match name {
            "openai" | "ollama" => Some(name.to_owned()),
            "aiohttp_openai" => Some("openai".to_owned()),
            _ => None,
        }
    }

    fn adapter_max_batch(&self, _deployment: &DeploymentRow) -> Option<u32> {
        None
    }

    fn serves_video(&self, deployment: &DeploymentRow) -> bool {
        deployment.provider == "openai"
    }

    fn credentials(&self, _provider: &str) -> Vec<CredentialOffer> {
        vec![CredentialOffer::of(CredentialKind::ApiKey)]
    }

    fn missing_fields(
        &self,
        _deployment: &DeploymentRow,
        _credential: Option<CredentialKind>,
    ) -> Vec<&'static str> {
        Vec::new()
    }

    /// What the server's own adapters say of a few of them.
    fn providers(&self) -> Vec<ProviderEntry> {
        let registry = crate::infra_providers::p5_assembly::server_registry();
        let openai = ProviderId("openai".to_owned());
        let aliases = BTreeMap::from([("aiohttp_openai".to_owned(), openai)]);
        let mut offered = RegistryDirectory::new(Arc::new(registry), aliases).providers();
        offered.retain(|provider| OFFERED.contains(&provider.id.as_str()));
        offered
    }
}

const OFFERED: [&str; 7] = [
    "gigachat",
    "microsoft_365_copilot",
    "ollama",
    "openai",
    "petals",
    "vertex_ai",
    "watsonx",
];

/// The models of a catalog that prices two OpenAI models, one of them under its provider's
/// prefix, and one Ollama model.
struct Catalog;

impl CatalogModels for Catalog {
    fn names(&self, provider: Option<&str>) -> Vec<String> {
        let document = json!({
            "gpt-test": {"litellm_provider": "openai", "input_cost_per_token": 2e-6},
            "openai/gpt-old": {"litellm_provider": "openai", "input_cost_per_token": 2e-6},
            "ollama/llama3": {"litellm_provider": "ollama", "input_cost_per_token": 0},
        });
        let catalog = parse_document(document.to_string().as_bytes()).unwrap();
        litellm_app::catalog::model_names(&catalog, provider)
    }
}

fn key_ring() -> KeyRing {
    let mut material = Zeroizing::new([0u8; 32]);
    OsRng.fill_bytes(&mut *material);
    let encoded = base64::engine::general_purpose::STANDARD.encode(*material);
    KeyRing::from_material(KekId(KEK.to_owned()), SecretValue::new(encoded)).unwrap()
}

/// The routes of the model resources over the services of `base`.
pub(super) fn routes<Au: AdminAuthority>(base: &Base, auth: Au, edge: PublicEdge) -> Router {
    let no_adapters = ProviderRegistry::new([]).unwrap();
    routes_over(base, auth, edge, Arc::new(Directory), no_adapters)
}

/// [`routes`] with the providers of `directory`, whose keys are tried through `adapters`.
fn routes_over<Au: AdminAuthority>(
    base: &Base,
    auth: Au,
    edge: PublicEdge,
    directory: Arc<dyn ProviderDirectory>,
    adapters: ProviderRegistry,
) -> Router {
    let tenancy = || Tenancy::new(PgTenancyRepo::new(&base.pools), UlidGen);
    let outbound = Arc::new(HttpAgentOutbound::new(
        Arc::new(HttpClients::new(HttpConfig::default()).unwrap()),
        vec!["127.0.0.0/8".parse().unwrap()],
    ));
    let models = Arc::new(
        ModelsAdmin::new(
            PgModelAdminRepo::new(&base.pools),
            tenancy(),
            UlidGen,
            Arc::clone(&directory),
            Arc::new(
                |_owner: Option<litellm_domain::ids::OrgId>,
                 provider: &str,
                 model: &str,
                 family: litellm_domain::usage::detail::EndpointFamily| {
                    family == litellm_domain::usage::detail::EndpointFamily::Video
                        && (provider, model) == ("openai", VIDEO_MODEL)
                },
            ),
            Arc::new(ReachabilityProbe::new(outbound, Arc::new(adapters))),
        )
        .with_info(Arc::new(
            |_owner: Option<litellm_domain::ids::OrgId>, provider: &str, model: &str| {
                let deprecation_date = match (provider, model) {
                    ("openai", "gpt-test") => None,
                    ("openai", "gpt-old") => Some("2026-06-30".to_owned()),
                    _ => return None,
                };
                Some(litellm_app::admin::models::ModelInfo {
                    mode: Some("chat".to_owned()),
                    input_cost_per_token: Some("0.000002".to_owned()),
                    output_cost_per_token: Some("0.000006".to_owned()),
                    max_input_tokens: Some(128_000),
                    max_output_tokens: Some(4096),
                    supports: vec!["function_calling".to_owned()],
                    deprecation_date,
                })
            },
        ))
        .with_catalog(Arc::new(Catalog)),
    );
    let credentials = Arc::new(CredentialsAdmin::new(
        PgModelAdminRepo::new(&base.pools),
        Arc::new(CredentialService::new(
            PgCredentialRepo::new(&base.pools),
            key_ring(),
            Arc::new(PlaintextCache::new(Duration::from_secs(60), 100)),
        )),
        PgKekStore::new(&base.pools),
        tenancy(),
        UlidGen,
        directory,
    ));
    let routing = Arc::new(RoutingAdmin::new(
        PgModelAdminRepo::new(&base.pools),
        UlidGen,
        SettingsAdmin::new(
            PgSettingsRepo::new(&base.pools),
            UlidGen,
            30,
            Default::default(),
        ),
    ));
    litellm_api_http::admin::models::router(auth.clone(), Arc::clone(&models), edge.clone())
        .merge(litellm_api_http::admin::deployments::router(
            auth.clone(),
            models,
            edge.clone(),
        ))
        .merge(litellm_api_http::admin::credentials::router(
            auth.clone(),
            credentials,
            edge.clone(),
        ))
        .merge(litellm_api_http::admin::routing::router(
            auth, routing, edge,
        ))
}

/// The key encryption key the routes seal under is the active one.
pub(super) async fn ensure_kek(rig: &AdminRig) {
    PgKekStore::new(&rig.base.pools)
        .initialize(&KekId(KEK.to_owned()))
        .await
        .unwrap();
}

struct Reply {
    status: StatusCode,
    etag: Option<String>,
    body: Value,
}

async fn call(
    rig: &AdminRig,
    who: &Browser,
    method: Method,
    uri: &str,
    body: Option<&Value>,
    if_match: Option<&str>,
) -> Reply {
    let mut req = if method == Method::GET {
        who.get(uri)
    } else {
        who.write(method, uri)
    };
    if let Some(body) = body {
        req = req.json(body);
    }
    if let Some(version) = if_match {
        req = req.header("if-match", version);
    }
    let resp = req.send(&rig.app).await;
    let status = resp.status();
    let etag = resp
        .headers()
        .get("etag")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let bytes = body_bytes(resp).await;
    let body = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap_or(Value::Null)
    };
    Reply { status, etag, body }
}

async fn get(rig: &AdminRig, who: &Browser, uri: &str) -> Reply {
    call(rig, who, Method::GET, uri, None, None).await
}

async fn post(rig: &AdminRig, who: &Browser, uri: &str, body: &Value) -> Reply {
    call(rig, who, Method::POST, uri, Some(body), None).await
}

struct Cast {
    platform: Browser,
    org_admin: Browser,
    viewer: Browser,
    member: Browser,
    org: String,
    other_org: String,
}

async fn cast(rig: &AdminRig) -> Cast {
    rig.bootstrap().await;
    let platform = rig.admin_browser().await;
    let org_admin = rig.browser_with("org-admin@example.test", None, true).await;
    let viewer = rig
        .browser_with("viewer@example.test", Some(Role::PlatformViewer), false)
        .await;
    let member = rig.browser_with("member@example.test", None, false).await;
    let other = rig
        .base
        .tenancy
        .create_org(
            &rig.base.root,
            NewOrg {
                name: "other-org".to_owned(),
            },
        )
        .await
        .unwrap();
    Cast {
        platform,
        org_admin,
        viewer,
        member,
        org: rig.base.org.to_string(),
        other_org: other.to_string(),
    }
}

fn group_body(owner: Option<&str>, name: &str) -> Value {
    match owner {
        Some(owner) => json!({"owner_org_id": owner, "name": name}),
        None => json!({"name": name}),
    }
}

fn id(reply: &Reply) -> String {
    reply.body["id"].as_str().unwrap().to_owned()
}

fn deployment_body(group: &str, base_url: &str) -> Value {
    json!({
        "group_id": group, "provider": "openai", "endpoint": {"kind": "url", "base_url": base_url},
        "upstream_model": "gpt-test"
    })
}

#[tokio::test]
async fn org_admin_manages_private_groups_and_credentials_only() {
    let rig = AdminRig::new("models_http_scope").await;
    ensure_kek(&rig).await;
    let c = cast(&rig).await;
    let own = post(
        &rig,
        &c.org_admin,
        "/admin/v1/model-groups",
        &group_body(Some(&c.org), "own"),
    )
    .await;
    assert_eq!(own.status, StatusCode::CREATED);
    assert_eq!(own.etag.as_deref(), Some("\"1\""));
    for body in [
        group_body(None, "global"),
        group_body(Some(&c.other_org), "foreign"),
    ] {
        let denied = post(&rig, &c.org_admin, "/admin/v1/model-groups", &body).await;
        assert_eq!(denied.status, StatusCode::FORBIDDEN);
        assert_eq!(code(&denied.body), "forbidden");
    }
    let global = post(
        &rig,
        &c.platform,
        "/admin/v1/model-groups",
        &group_body(None, "global"),
    )
    .await;
    assert_eq!(global.status, StatusCode::CREATED);
    let global_id = id(&global);
    assert_eq!(
        get(
            &rig,
            &c.org_admin,
            &format!("/admin/v1/model-groups/{global_id}")
        )
        .await
        .status,
        StatusCode::NOT_FOUND
    );
    let listed = get(&rig, &c.org_admin, "/admin/v1/model-groups").await;
    assert_eq!(listed.body["items"].as_array().unwrap().len(), 1);
    assert_eq!(listed.body["items"][0]["name"], "own");
    assert_eq!(
        get(&rig, &c.platform, "/admin/v1/model-groups").await.body["items"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    // Credentials follow the same ownership.
    let credential = |owner: Option<&str>, name: &str| {
        let mut body = json!({"name": name, "kind": "api_key", "payload": {"api_key": CANARY}});
        if let Some(owner) = owner {
            body["owner_org_id"] = json!(owner);
        }
        body
    };
    assert_eq!(
        post(
            &rig,
            &c.org_admin,
            "/admin/v1/credentials",
            &credential(Some(&c.org), "mine")
        )
        .await
        .status,
        StatusCode::CREATED
    );
    for body in [
        credential(None, "platform"),
        credential(Some(&c.other_org), "foreign"),
    ] {
        assert_eq!(
            post(&rig, &c.org_admin, "/admin/v1/credentials", &body)
                .await
                .status,
            StatusCode::FORBIDDEN
        );
    }
    assert_eq!(
        post(
            &rig,
            &c.platform,
            "/admin/v1/credentials",
            &credential(None, "platform")
        )
        .await
        .status,
        StatusCode::CREATED
    );
    assert_eq!(
        get(&rig, &c.org_admin, "/admin/v1/credentials").await.body["items"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    // Deployments of the organization's group, and the platform's, by the same rule.
    let own_id = id(&own);
    assert_eq!(
        post(
            &rig,
            &c.org_admin,
            "/admin/v1/deployments",
            &deployment_body(&own_id, "https://api.example.com")
        )
        .await
        .status,
        StatusCode::CREATED
    );
    assert_eq!(
        post(
            &rig,
            &c.org_admin,
            "/admin/v1/deployments",
            &deployment_body(&global_id, "https://api.example.com")
        )
        .await
        .status,
        StatusCode::FORBIDDEN
    );
}

fn addressed_credential(name: &str, base_url: Option<&str>) -> Value {
    let mut body = json!({
        "name": name, "kind": "api_key", "allowed_provider": "openai",
        "payload": {"api_key": CANARY}
    });
    if let Some(base_url) = base_url {
        body["base_url"] = json!(base_url);
    }
    body
}

#[tokio::test]
async fn a_credential_shows_its_address() {
    let rig = AdminRig::new("models_http_address").await;
    ensure_kek(&rig).await;
    let c = cast(&rig).await;
    let given = "https://contoso.services.ai.azure.com";
    let stored = "https://contoso.services.ai.azure.com/";
    for (name, sent, shown) in [
        ("with", Some(given), json!(stored)),
        ("without", None, Value::Null),
    ] {
        let created = post(
            &rig,
            &c.platform,
            "/admin/v1/credentials",
            &addressed_credential(name, sent),
        )
        .await;
        assert_eq!(created.status, StatusCode::CREATED, "{name}");
        assert_eq!(created.body.get("base_url"), Some(&shown), "{name}");
        let uri = format!("/admin/v1/credentials/{}", id(&created));
        let read = get(&rig, &c.platform, &uri).await;
        assert_eq!(read.body.get("base_url"), Some(&shown), "{name}");
        let listed = get(&rig, &c.platform, "/admin/v1/credentials").await;
        let item = listed.body["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["name"] == name)
            .unwrap();
        assert_eq!(item.get("base_url"), Some(&shown), "{name}");
    }
}

#[tokio::test]
async fn a_patch_changes_one_of_three() {
    let rig = AdminRig::new("models_http_address_patch").await;
    ensure_kek(&rig).await;
    let c = cast(&rig).await;
    let created = post(
        &rig,
        &c.platform,
        "/admin/v1/credentials",
        &addressed_credential("k", Some("https://one.example.com")),
    )
    .await;
    assert_eq!(created.status, StatusCode::CREATED);
    let uri = format!("/admin/v1/credentials/{}", id(&created));
    let patch = async |who: &Browser, body: Value, version: &str| {
        call(&rig, who, Method::PATCH, &uri, Some(&body), Some(version)).await
    };
    for body in [
        json!({}),
        json!({"name": "n", "base_url": "https://two.example.com"}),
        json!({"name": "n", "base_url": null}),
        json!({"payload": {"api_key": CANARY}, "base_url": "https://two.example.com"}),
    ] {
        let refused = patch(&c.platform, body.clone(), "\"1\"").await;
        assert_eq!(refused.status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(
            refused.body["error"]["message"],
            "send `name`, `payload` or `base_url`, one of the three"
        );
    }
    // The role that may not rename may not change the address either.
    for who in [&c.viewer, &c.member, &c.org_admin] {
        let renamed = patch(who, json!({"name": "n"}), "\"1\"").await;
        let moved = patch(who, json!({"base_url": "https://two.example.com"}), "\"1\"").await;
        assert_eq!(renamed.status, StatusCode::FORBIDDEN);
        assert_eq!(moved.status, renamed.status);
        assert_eq!(code(&moved.body), code(&renamed.body));
    }
    let refused = patch(
        &c.platform,
        json!({"base_url": "ftp://two.example.com"}),
        "\"1\"",
    )
    .await;
    assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        refused.body["error"]["details"]["fields"][0]["path"],
        "base_url"
    );
    let moved = patch(
        &c.platform,
        json!({"base_url": "https://two.example.com"}),
        "\"1\"",
    )
    .await;
    assert_eq!(moved.status, StatusCode::OK);
    assert_eq!(moved.etag.as_deref(), Some("\"2\""));
    let stale = patch(&c.platform, json!({"base_url": null}), "\"1\"").await;
    assert_eq!(stale.status, StatusCode::CONFLICT);
    assert_eq!(code(&stale.body), "version_conflict");
    let shown = get(&rig, &c.platform, &uri).await;
    assert_eq!(shown.body["base_url"], "https://two.example.com/");
    let cleared = patch(&c.platform, json!({"base_url": null}), "\"2\"").await;
    assert_eq!(cleared.status, StatusCode::OK);
    let shown = get(&rig, &c.platform, &uri).await;
    assert_eq!(shown.body.get("base_url"), Some(&Value::Null));
}

#[tokio::test]
async fn platform_viewer_reads_but_cannot_write() {
    let rig = AdminRig::new("models_http_viewer").await;
    ensure_kek(&rig).await;
    let c = cast(&rig).await;
    let group = post(
        &rig,
        &c.platform,
        "/admin/v1/model-groups",
        &group_body(None, "global"),
    )
    .await;
    let group_id = id(&group);
    for uri in [
        "/admin/v1/model-groups",
        "/admin/v1/deployments",
        "/admin/v1/credentials",
    ] {
        assert_eq!(
            get(&rig, &c.viewer, uri).await.status,
            StatusCode::OK,
            "{uri}"
        );
    }
    assert_eq!(
        get(
            &rig,
            &c.viewer,
            &format!("/admin/v1/model-groups/{group_id}")
        )
        .await
        .status,
        StatusCode::OK
    );
    for (method, uri, body) in [
        (
            Method::POST,
            "/admin/v1/model-groups".to_owned(),
            group_body(None, "x"),
        ),
        (
            Method::PATCH,
            format!("/admin/v1/model-groups/{group_id}"),
            json!({"name": "y"}),
        ),
        (
            Method::DELETE,
            format!("/admin/v1/model-groups/{group_id}"),
            Value::Null,
        ),
        (
            Method::POST,
            "/admin/v1/deployments".to_owned(),
            deployment_body(&group_id, "https://api.example.com"),
        ),
        (
            Method::POST,
            "/admin/v1/credentials".to_owned(),
            json!({"name": "k", "kind": "api_key", "payload": {"api_key": CANARY}}),
        ),
        (
            Method::PUT,
            format!("/admin/v1/model-groups/{group_id}/fallbacks"),
            json!({"general": []}),
        ),
        (
            Method::PUT,
            "/admin/v1/routing-defaults".to_owned(),
            json!({}),
        ),
    ] {
        let body = (!body.is_null()).then_some(&body);
        let denied = call(&rig, &c.viewer, method.clone(), &uri, body, Some("\"1\"")).await;
        assert_eq!(denied.status, StatusCode::FORBIDDEN, "{method} {uri}");
    }
}

#[tokio::test]
async fn member_gets_403_on_every_write() {
    let rig = AdminRig::new("models_http_member").await;
    ensure_kek(&rig).await;
    let c = cast(&rig).await;
    let group = post(
        &rig,
        &c.org_admin,
        "/admin/v1/model-groups",
        &group_body(Some(&c.org), "own"),
    )
    .await;
    let group_id = id(&group);
    let deployment = post(
        &rig,
        &c.org_admin,
        "/admin/v1/deployments",
        &deployment_body(&group_id, "https://api.example.com"),
    )
    .await;
    let deployment_id = id(&deployment);
    let credential = post(
        &rig,
        &c.org_admin,
        "/admin/v1/credentials",
        &json!({"owner_org_id": c.org, "name": "k", "kind": "api_key", "payload": {"api_key": CANARY}}),
    )
    .await;
    let credential_id = id(&credential);
    for (method, uri, body) in [
        (
            Method::POST,
            "/admin/v1/model-groups".to_owned(),
            group_body(Some(&c.org), "x"),
        ),
        (
            Method::PATCH,
            format!("/admin/v1/model-groups/{group_id}"),
            json!({"name": "y"}),
        ),
        (
            Method::PUT,
            format!("/admin/v1/model-groups/{group_id}/visibility"),
            json!({"visibility": "private"}),
        ),
        (
            Method::PUT,
            format!("/admin/v1/model-groups/{group_id}/aliases"),
            json!({"aliases": ["a"]}),
        ),
        (
            Method::PUT,
            format!("/admin/v1/model-groups/{group_id}/fallbacks"),
            json!({"general": []}),
        ),
        (
            Method::PUT,
            format!("/admin/v1/model-groups/{group_id}/routing-policy"),
            json!({}),
        ),
        (
            Method::PUT,
            format!("/admin/v1/model-groups/{group_id}/cache-policy"),
            json!({}),
        ),
        (
            Method::DELETE,
            format!("/admin/v1/model-groups/{group_id}"),
            Value::Null,
        ),
        (
            Method::POST,
            "/admin/v1/deployments".to_owned(),
            deployment_body(&group_id, "https://api.example.com"),
        ),
        (
            Method::PATCH,
            format!("/admin/v1/deployments/{deployment_id}"),
            json!({"weight": 2}),
        ),
        (
            Method::POST,
            format!("/admin/v1/deployments/{deployment_id}/disable"),
            Value::Null,
        ),
        (
            Method::POST,
            format!("/admin/v1/deployments/{deployment_id}/test-connection"),
            Value::Null,
        ),
        (
            Method::DELETE,
            format!("/admin/v1/deployments/{deployment_id}"),
            Value::Null,
        ),
        (
            Method::POST,
            "/admin/v1/credentials".to_owned(),
            json!({"owner_org_id": c.org, "name": "z", "kind": "api_key", "payload": {"api_key": CANARY}}),
        ),
        (
            Method::PATCH,
            format!("/admin/v1/credentials/{credential_id}"),
            json!({"name": "q"}),
        ),
        (
            Method::DELETE,
            format!("/admin/v1/credentials/{credential_id}"),
            Value::Null,
        ),
    ] {
        let body = (!body.is_null()).then_some(&body);
        let denied = call(&rig, &c.member, method.clone(), &uri, body, Some("\"1\"")).await;
        assert_eq!(denied.status, StatusCode::FORBIDDEN, "{method} {uri}");
    }
}

#[tokio::test]
async fn group_lifecycle_needs_the_version_last_read() {
    let rig = AdminRig::new("models_http_lifecycle").await;
    let c = cast(&rig).await;
    let created = post(
        &rig,
        &c.platform,
        "/admin/v1/model-groups",
        &json!({"name": "fast", "aliases": ["quick"]}),
    )
    .await;
    let group_id = id(&created);
    let uri = format!("/admin/v1/model-groups/{group_id}");
    // A write without If-Match is 428, with a stale one 409.
    let missing = call(
        &rig,
        &c.platform,
        Method::PATCH,
        &uri,
        Some(&json!({"name": "fast2"})),
        None,
    )
    .await;
    assert_eq!(
        (missing.status, code(&missing.body)),
        (StatusCode::PRECONDITION_REQUIRED, "precondition_required")
    );
    let renamed = call(
        &rig,
        &c.platform,
        Method::PATCH,
        &uri,
        Some(&json!({"name": "fast2"})),
        Some("\"1\""),
    )
    .await;
    assert_eq!(renamed.status, StatusCode::OK);
    assert_eq!(renamed.etag.as_deref(), Some("\"2\""));
    let stale = call(
        &rig,
        &c.platform,
        Method::PATCH,
        &uri,
        Some(&json!({"name": "fast3"})),
        Some("\"1\""),
    )
    .await;
    assert_eq!(
        (stale.status, code(&stale.body)),
        (StatusCode::CONFLICT, "version_conflict")
    );
    let visible = call(
        &rig,
        &c.platform,
        Method::PUT,
        &format!("{uri}/visibility"),
        Some(&json!({"visibility": "public"})),
        Some("\"2\""),
    )
    .await;
    assert_eq!(visible.body["visibility"], "public");
    let aliased = call(
        &rig,
        &c.platform,
        Method::PUT,
        &format!("{uri}/aliases"),
        Some(&json!({"aliases": ["a", "b"]})),
        Some("\"3\""),
    )
    .await;
    assert_eq!(aliased.body["aliases"], json!(["a", "b"]));
    // An unknown body field is a bad request; a name that is invalid for its kind is 422.
    let unknown = call(
        &rig,
        &c.platform,
        Method::PATCH,
        &uri,
        Some(&json!({"nope": 1})),
        Some("\"4\""),
    )
    .await;
    assert_eq!(unknown.status, StatusCode::BAD_REQUEST);
    let bad = post(
        &rig,
        &c.platform,
        "/admin/v1/model-groups",
        &json!({"name": "has*star"}),
    )
    .await;
    assert_eq!(
        (bad.status, code(&bad.body)),
        (StatusCode::UNPROCESSABLE_ENTITY, "validation_failed")
    );
    assert_eq!(
        call(&rig, &c.platform, Method::DELETE, &uri, None, None)
            .await
            .status,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        get(&rig, &c.platform, &uri).await.status,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn credential_get_and_list_never_return_payload_fields() {
    let rig = AdminRig::new("models_http_credential_fields").await;
    ensure_kek(&rig).await;
    let c = cast(&rig).await;
    let created = post(
        &rig,
        &c.org_admin,
        "/admin/v1/credentials",
        &json!({"owner_org_id": c.org, "name": "k", "kind": "api_key", "payload": {"api_key": CANARY},
                "allowed_provider": "aiohttp_openai", "allowed_origins": ["https://api.example.com"]}),
    )
    .await;
    assert_eq!(created.status, StatusCode::CREATED);
    let credential_id = id(&created);
    let one = get(
        &rig,
        &c.org_admin,
        &format!("/admin/v1/credentials/{credential_id}"),
    )
    .await;
    let list = get(&rig, &c.org_admin, "/admin/v1/credentials").await;
    let expected: std::collections::BTreeSet<&str> = [
        "id",
        "owner_org_id",
        "name",
        "kind",
        "allowed_provider",
        "allowed_origins",
        "base_url",
        "version",
        "created_at",
        "updated_at",
    ]
    .into_iter()
    .collect();
    for object in [&created.body, &one.body, &list.body["items"][0]] {
        let fields: std::collections::BTreeSet<&str> = object
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(fields, expected);
    }
    for text in [
        created.body.to_string(),
        one.body.to_string(),
        list.body.to_string(),
    ] {
        assert!(!text.contains(CANARY));
    }
    assert_eq!(one.body["allowed_provider"], "openai");
}

#[tokio::test]
async fn credential_patch_payload_is_write_only_and_returns_new_version_only() {
    let rig = AdminRig::new("models_http_credential_patch").await;
    ensure_kek(&rig).await;
    let c = cast(&rig).await;
    let created = post(
        &rig,
        &c.org_admin,
        "/admin/v1/credentials",
        &json!({"owner_org_id": c.org, "name": "k", "kind": "api_key", "payload": {"api_key": CANARY}}),
    )
    .await;
    let uri = format!("/admin/v1/credentials/{}", id(&created));
    let second = "sk-test-second-0123456789";
    let replaced = call(
        &rig,
        &c.org_admin,
        Method::PATCH,
        &uri,
        Some(&json!({"payload": {"api_key": second}})),
        Some("\"1\""),
    )
    .await;
    assert_eq!(replaced.status, StatusCode::OK);
    assert_eq!(replaced.body, json!({"version": 2}));
    assert_eq!(replaced.etag.as_deref(), Some("\"2\""));
    let renamed = call(
        &rig,
        &c.org_admin,
        Method::PATCH,
        &uri,
        Some(&json!({"name": "k2"})),
        Some("\"2\""),
    )
    .await;
    assert_eq!(renamed.body, json!({"version": 3}));
    // One of the two per request, and the version last read.
    let both = call(
        &rig,
        &c.org_admin,
        Method::PATCH,
        &uri,
        Some(&json!({"name": "k3", "payload": {"api_key": second}})),
        Some("\"3\""),
    )
    .await;
    assert_eq!(both.status, StatusCode::BAD_REQUEST);
    let stale = call(
        &rig,
        &c.org_admin,
        Method::PATCH,
        &uri,
        Some(&json!({"name": "k3"})),
        Some("\"1\""),
    )
    .await;
    assert_eq!(stale.status, StatusCode::CONFLICT);
    let missing = call(
        &rig,
        &c.org_admin,
        Method::PATCH,
        &uri,
        Some(&json!({"name": "k3"})),
        None,
    )
    .await;
    assert_eq!(missing.status, StatusCode::PRECONDITION_REQUIRED);
    let read = get(&rig, &c.org_admin, &uri).await;
    assert!(!read.body.to_string().contains(second));
    assert_eq!(read.body["name"], "k2");
    // The audit rows name the credential and never the payload.
    let audit = sqlx::query_scalar!(
        r#"SELECT concat_ws(' ', action, target_id, details::text) AS "row!" FROM audit_log"#
    )
    .fetch_all(&rig.base.pool)
    .await
    .unwrap()
    .join("\n");
    assert!(!audit.contains(CANARY) && !audit.contains(second));
}

#[tokio::test]
async fn deployment_test_connection_uses_url_policy_for_org_callers() {
    let rig = AdminRig::new("models_http_probe").await;
    let c = cast(&rig).await;
    let upstream = HttpFixture::start(None).await.unwrap();
    let draft = |owner: Option<&str>, base_url: String| {
        let mut body =
            json!({"provider": "ollama", "endpoint": {"kind": "url", "base_url": base_url}});
        if let Some(owner) = owner {
            body["owner_org_id"] = json!(owner);
        }
        body
    };
    for refused in [
        format!("http://127.0.0.1:{}/", upstream.port()),
        "http://10.0.0.5:11434".to_owned(),
    ] {
        let reply = post(
            &rig,
            &c.org_admin,
            "/admin/v1/deployments:test-connection",
            &draft(Some(&c.org), refused),
        )
        .await;
        assert_eq!(
            (reply.status, code(&reply.body)),
            (StatusCode::UNPROCESSABLE_ENTITY, "validation_failed")
        );
    }
    assert_eq!(upstream.connections(), 0);
    // The platform may check a global address on an allowed internal network.
    let allowed = post(
        &rig,
        &c.platform,
        "/admin/v1/deployments:test-connection",
        &draft(None, format!("http://127.0.0.1:{}/", upstream.port())),
    )
    .await;
    assert_eq!(allowed.status, StatusCode::OK);
    assert_eq!(
        (
            allowed.body["reachable"].clone(),
            allowed.body["status"].clone()
        ),
        (json!(true), json!(200))
    );
    // A saved deployment is checked by its writers only.
    let group = post(
        &rig,
        &c.platform,
        "/admin/v1/model-groups",
        &group_body(None, "global"),
    )
    .await;
    let saved = post(
        &rig,
        &c.platform,
        "/admin/v1/deployments",
        &deployment_body(
            &id(&group),
            &format!("http://127.0.0.1:{}/", upstream.port()),
        ),
    )
    .await;
    let uri = format!("/admin/v1/deployments/{}/test-connection", id(&saved));
    assert_eq!(
        post(&rig, &c.platform, &uri, &json!({})).await.status,
        StatusCode::OK
    );
    assert_eq!(
        post(&rig, &c.org_admin, &uri, &json!({})).await.status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        post(&rig, &c.viewer, &uri, &json!({})).await.status,
        StatusCode::FORBIDDEN
    );
}

/// The legacy `POST /health/test_connection` is served by the deployment test-connection routes: a
/// draft and a stored deployment, for the callers who may write them.
#[tokio::test]
async fn a_draft_and_a_stored_deployment_are_tested_by_their_administrators() {
    let rig = AdminRig::new("models_http_probe").await;
    let c = cast(&rig).await;
    let upstream = HttpFixture::start(None).await.unwrap();
    let local = format!("http://127.0.0.1:{}/", upstream.port());
    let draft = |owner: Option<&str>, base_url: &str| {
        let mut body =
            json!({"provider": "ollama", "endpoint": {"kind": "url", "base_url": base_url}});
        if let Some(owner) = owner {
            body["owner_org_id"] = json!(owner);
        }
        body
    };
    let draft_uri = "/admin/v1/deployments:test-connection";
    let refused = post(
        &rig,
        &c.org_admin,
        draft_uri,
        &draft(Some(&c.org), "http://10.0.0.5:11434"),
    )
    .await;
    assert_eq!(
        (refused.status, code(&refused.body)),
        (StatusCode::UNPROCESSABLE_ENTITY, "validation_failed")
    );
    let allowed = post(&rig, &c.platform, draft_uri, &draft(None, &local)).await;
    assert_eq!(allowed.status, StatusCode::OK);
    assert_eq!(allowed.body["reachable"], json!(true));
    assert_eq!(allowed.body["status"], json!(200));

    let group = post(
        &rig,
        &c.platform,
        "/admin/v1/model-groups",
        &group_body(None, "global"),
    )
    .await;
    let saved = post(
        &rig,
        &c.platform,
        "/admin/v1/deployments",
        &deployment_body(&id(&group), &local),
    )
    .await;
    let uri = format!("/admin/v1/deployments/{}/test-connection", id(&saved));
    for (who, expected) in [
        (&c.platform, StatusCode::OK),
        (&c.org_admin, StatusCode::FORBIDDEN),
        (&c.viewer, StatusCode::FORBIDDEN),
    ] {
        assert_eq!(post(&rig, who, &uri, &json!({})).await.status, expected);
    }
}

#[tokio::test]
async fn meta_providers_lists_aliases_without_a_second_adapter_entry() {
    let rig = AdminRig::new("models_http_meta").await;
    let c = cast(&rig).await;
    let reply = get(&rig, &c.member, "/admin/v1/meta/providers").await;
    assert_eq!(reply.status, StatusCode::OK);
    let providers = reply.body["providers"].as_array().unwrap();
    let ids: Vec<&str> = providers
        .iter()
        .map(|p| p["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, OFFERED, "an alias has no entry of its own");
    let of = |id: &str| providers.iter().find(|p| p["id"] == id).unwrap();
    assert_eq!(of("openai")["aliases"], json!(["aiohttp_openai"]));
    // What a form shows of each, and the address it starts with where there is one.
    let offered = ["ollama", "openai"].map(|id| (&of(id)["display_name"], &of(id)["base_url"]));
    assert_eq!(
        offered,
        [
            (&json!("Ollama"), &Value::Null),
            (&json!("OpenAI"), &json!("https://api.openai.com/v1")),
        ]
    );
    // The route needs a signed-in caller.
    let anonymous = super::Req::get("/admin/v1/meta/providers")
        .send(&rig.app)
        .await;
    assert_eq!(anonymous.status(), StatusCode::UNAUTHORIZED);
    let fields = get(&rig, &c.member, "/admin/v1/meta/routing-fields").await;
    assert_eq!(fields.status, StatusCode::OK);
    assert_eq!(fields.body["fallbacks"]["max_chain_len"], 5);
}

/// A form for a credential or a deployment asks for what the provider's own adapter reads.
#[tokio::test]
async fn meta_providers_say_what_each_ones_credentials_and_deployments_hold() {
    let rig = AdminRig::new("models_http_declared").await;
    let c = cast(&rig).await;
    let reply = get(&rig, &c.member, "/admin/v1/meta/providers").await;
    let listed = reply.body["providers"].as_array().unwrap();
    let declared = |id: &str| {
        let provider = listed.iter().find(|p| p["id"] == id).unwrap();
        json!([
            provider["credentials"],
            provider["deployment_fields"],
            provider["caller_credential"],
        ])
    };
    let takes = |kind: &str| json!({"kind": kind, "access_token": false, "choices": {}});
    let text = |name: &str, need: &str| json!({"name": name, "input": "text", "options": [], "need": need});
    assert_eq!(
        declared("watsonx"),
        json!([
            [takes("ibm_iam"), {"kind": "api_key", "access_token": true, "choices": {}}],
            [
                text("project_id", "conditional"),
                text("space_id", "conditional"),
                text("api_version", "optional"),
            ],
            "deployment",
        ])
    );
    assert_eq!(
        declared("gigachat"),
        json!([
            [
                {
                    "kind": "oauth_client_credentials", "access_token": false,
                    "choices": {"scope": ["GIGACHAT_API_PERS", "GIGACHAT_API_B2B", "GIGACHAT_API_CORP"]},
                },
                {"kind": "api_key", "access_token": true, "choices": {}},
            ],
            [{"name": "ca_pem", "input": "long", "options": [], "need": "optional"}],
            "deployment",
        ])
    );
    let vertex = declared("vertex_ai");
    assert_eq!(
        vertex,
        json!([
            [takes("gcp_service_account")],
            [
                text("project", "required"),
                text("location", "required"),
                text("gcs_bucket", "feature"),
                text("vector_store_id", "feature"),
                text("publisher", "optional"),
                {
                    "name": "ranking_location", "input": "choice",
                    "options": ["global", "us", "eu"], "need": "optional",
                },
                text("vertex_engine_id", "optional"),
                text("vertex_collection_id", "optional"),
            ],
            "deployment",
        ])
    );
    assert_eq!(declared("petals"), json!([[], [], "deployment"]));
    assert_eq!(
        declared("microsoft_365_copilot"),
        json!([
            [],
            [
                text("mcp_server", "required"),
                text("time_zone", "optional")
            ],
            "delegated_oauth",
        ])
    );
}

/// A provider of each kind a form tells apart: one with addresses to choose from, three that end or
/// have ended and one with nothing to say.
struct Declared;

impl ProviderDirectory for Declared {
    fn canonical(&self, _name: &str) -> Option<String> {
        None
    }

    fn adapter_max_batch(&self, _deployment: &DeploymentRow) -> Option<u32> {
        None
    }

    fn serves_video(&self, _deployment: &DeploymentRow) -> bool {
        false
    }

    fn credentials(&self, _provider: &str) -> Vec<CredentialOffer> {
        Vec::new()
    }

    fn missing_fields(
        &self,
        _deployment: &DeploymentRow,
        _credential: Option<CredentialKind>,
    ) -> Vec<&'static str> {
        Vec::new()
    }

    fn providers(&self) -> Vec<ProviderEntry> {
        let entry = |id: &str, regions: Vec<ProviderRegion>, retirement| ProviderEntry {
            id: id.to_owned(),
            display_name: id.to_uppercase(),
            base_url: None,
            aliases: Vec::new(),
            credentials: Vec::new(),
            deployment_fields: Vec::new(),
            caller_credential: CallerCredential::Deployment,
            regions,
            retirement,
        };
        let region = |id: &str, name: &str, base_url: &str| ProviderRegion {
            id: id.to_owned(),
            name: name.to_owned(),
            base_url: base_url.to_owned(),
        };
        let day = jiff::civil::date;
        vec![
            entry(
                "placed",
                vec![
                    region(
                        "us-east-1",
                        "US (Virginia)",
                        "https://{workspace_id}.us-east-1.placed.test/v1",
                    ),
                    region("singapore", "Singapore", "https://sg.placed.test/v1"),
                ],
                None,
            ),
            entry(
                "ended",
                Vec::new(),
                Some(Retirement::Announced {
                    on: Some(day(2026, 7, 30)),
                }),
            ),
            entry(
                "ending",
                Vec::new(),
                Some(Retirement::Announced { on: None }),
            ),
            entry(
                "silent",
                Vec::new(),
                Some(Retirement::Unreachable {
                    checked: day(2026, 12, 30),
                }),
            ),
            entry("plain", Vec::new(), None),
        ]
    }
}

/// Somebody signed in with these grants.
#[derive(Clone)]
struct SignedIn(Vec<RoleGrant>);

impl AdminAuthority for SignedIn {
    async fn authenticate(&self, _: &http::request::Parts) -> Result<AdminCaller, AdminError> {
        Ok(AdminCaller {
            actor: Actor {
                subject: Subject {
                    caller: Caller::Session {
                        user: UserId::new(Ulid::new()),
                    },
                    grants: self.0.clone(),
                },
                audit_id: "test".to_owned(),
            },
            ctx: ctx(),
        })
    }
}

/// What the platform's administrator is answered when a draft is tested on the server's adapters.
async fn tested(base: &Base, draft: &Value) -> (StatusCode, Value) {
    let app = routes_over(
        base,
        SignedIn(vec![RoleGrant {
            role: Role::PlatformAdmin,
            scope: RoleScope::Platform,
        }]),
        edge(&[], false, None),
        Arc::new(Directory),
        crate::infra_providers::p5_assembly::server_registry(),
    );
    let reply = super::Req::post("/admin/v1/deployments:test-connection")
        .json(draft)
        .send(&app)
        .await;
    (reply.status(), body_json(reply).await)
}

/// The address of an upstream that lists a model to whoever sends `key`, or to everybody, and the
/// credentials it is asked with.
async fn vendor(key: Option<&'static str>) -> (String, Arc<Mutex<Vec<Option<String>>>>) {
    let asked = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&asked);
    let app = Router::new().fallback(move |headers: http::HeaderMap| {
        let sent = headers
            .get(http::header::AUTHORIZATION)
            .map(|value| value.to_str().unwrap().to_owned());
        let taken = key.is_none_or(|key| sent == Some(format!("Bearer {key}")));
        seen.lock().unwrap().push(sent);
        let (status, answer) = if taken {
            (
                StatusCode::OK,
                json!({"object": "list", "data": [{"id": "gpt-test"}]}),
            )
        } else {
            (
                StatusCode::UNAUTHORIZED,
                json!({"error": {"message": "no such key"}}),
            )
        };
        let kind = [(http::header::CONTENT_TYPE, "application/json")];
        async move { (status, kind, answer.to_string()) }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}/v1", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (address, asked)
}

/// The key of a draft is tried where that bills nothing, the provider's model listing. A listing
/// open to everybody and a provider without one tell nothing of the key, and are not taken for a
/// yes.
#[tokio::test]
async fn the_key_of_a_draft_is_tried_on_the_model_listing_of_its_provider() {
    let base = Base::new("models_http_draft_key").await;
    let right = Some("sk-right");
    for (provider, known, typed, said, tried) in [
        (
            "openai",
            right,
            right,
            "accepted",
            vec!["sk-right", "not-an-issued-key"],
        ),
        (
            "openai",
            right,
            Some("sk-wrong"),
            "refused",
            vec!["sk-wrong"],
        ),
        (
            "openai",
            None,
            Some("sk-any"),
            "not_checked",
            vec!["sk-any", "not-an-issued-key"],
        ),
        ("openai", right, None, "not_checked", vec![]),
        ("vertex_ai", right, right, "not_checked", vec![]),
    ] {
        let (address, asked) = vendor(known).await;
        let mut draft =
            json!({"provider": provider, "endpoint": {"kind": "url", "base_url": address}});
        if let Some(typed) = typed {
            draft["credential_secret"] = json!(typed);
        }
        let (status, reply) = tested(&base, &draft).await;
        assert_eq!(status, StatusCode::OK, "{reply}");
        assert_eq!(reply["credential"], said, "{provider} {typed:?}");
        assert_eq!(reply["reachable"], true);
        // The address itself is asked without a key.
        let tried = tried.into_iter().map(|key| Some(format!("Bearer {key}")));
        let due: Vec<Option<String>> = std::iter::once(None).chain(tried).collect();
        assert_eq!(*asked.lock().unwrap(), due, "{provider} {typed:?}");
    }
    let kept = sqlx::query_scalar!(r#"SELECT count(*) AS "n!" FROM credentials"#)
        .fetch_one(&base.pool)
        .await
        .unwrap();
    assert_eq!(kept, 0, "the key of a draft is not stored");
}

/// A failed check says which field to change. The gateway itself is not at fault, so it is neither
/// a 5xx nor `persistence_unavailable`.
#[tokio::test]
async fn an_address_that_does_not_answer_is_named() {
    let base = Base::new("models_http_silent").await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let silent = listener.local_addr().unwrap();
    let freed = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let closed = freed.local_addr().unwrap();
    drop(freed);
    for (address, reason) in [
        (closed, "the address cannot be reached"),
        (silent, "the address did not answer in time"),
    ] {
        let endpoint = json!({"kind": "url", "base_url": format!("http://{address}/v1")});
        let (status, reply) =
            tested(&base, &json!({"provider": "openai", "endpoint": endpoint})).await;
        assert_eq!(
            (status, code(&reply)),
            (StatusCode::UNPROCESSABLE_ENTITY, "validation_failed")
        );
        assert_eq!(
            reply["error"]["details"]["fields"],
            json!([{"path": "endpoint", "reason": reason}])
        );
    }
}

/// A form has the addresses to choose from and what to warn of without asking anywhere else.
#[tokio::test]
async fn meta_providers_say_where_each_one_is_and_whether_it_ends() {
    let base = Base::new("models_http_regions").await;
    let app = routes_over(
        &base,
        SignedIn(Vec::new()),
        edge(&[], false, None),
        Arc::new(Declared),
        ProviderRegistry::new([]).unwrap(),
    );
    let reply = super::Req::get("/admin/v1/meta/providers").send(&app).await;
    assert_eq!(reply.status(), StatusCode::OK);
    let provider = |id: &str, regions: Value, retirement: Value| {
        json!({
            "id": id,
            "display_name": id.to_uppercase(),
            "base_url": null,
            "aliases": [],
            "credentials": [],
            "deployment_fields": [],
            "caller_credential": "deployment",
            "regions": regions,
            "retirement": retirement,
        })
    };
    let placed = json!([
        {
            "id": "us-east-1",
            "name": "US (Virginia)",
            "base_url": "https://{workspace_id}.us-east-1.placed.test/v1",
        },
        {"id": "singapore", "name": "Singapore", "base_url": "https://sg.placed.test/v1"},
    ]);
    assert_eq!(
        body_json(reply).await,
        json!({"providers": [
            provider("placed", placed, Value::Null),
            provider("ended", json!([]), json!({"kind": "announced", "on": "2026-07-30"})),
            provider("ending", json!([]), json!({"kind": "announced", "on": null})),
            provider("silent", json!([]), json!({"kind": "unreachable", "checked": "2026-12-30"})),
            provider("plain", json!([]), Value::Null),
        ]})
    );
}

/// A form that names a model offers those the price catalog holds for the chosen provider.
#[tokio::test]
async fn meta_models_lists_the_catalog_models_of_a_provider() {
    let rig = AdminRig::new("models_http_catalog").await;
    let c = cast(&rig).await;
    let uri = "/admin/v1/meta/models";
    for (query, models) in [
        ("?provider=openai", json!(["gpt-old", "gpt-test"])),
        // An alias stands for its provider, as it does in a deployment.
        ("?provider=aiohttp_openai", json!(["gpt-old", "gpt-test"])),
        ("?provider=ollama", json!(["llama3"])),
        ("", json!(["gpt-test", "ollama/llama3", "openai/gpt-old"])),
    ] {
        let reply = get(&rig, &c.member, &format!("{uri}{query}")).await;
        assert_eq!(reply.status, StatusCode::OK, "{query}");
        assert_eq!(reply.body, json!({ "models": models }), "{query}");
    }
    let unknown = get(&rig, &c.member, &format!("{uri}?provider=nobody")).await;
    assert_eq!(
        (unknown.status, code(&unknown.body)),
        (StatusCode::UNPROCESSABLE_ENTITY, "validation_failed")
    );
    assert_eq!(
        unknown.body["error"]["details"]["fields"][0]["path"],
        "provider"
    );
    let anonymous = super::Req::get(uri).send(&rig.app).await;
    assert_eq!(anonymous.status(), StatusCode::UNAUTHORIZED);
}

/// A form for a credential has the fields the gateway names for its kind.
#[tokio::test]
async fn meta_credential_kinds_describe_the_payload_of_every_kind() {
    let rig = AdminRig::new("models_http_kinds").await;
    let c = cast(&rig).await;
    let uri = "/admin/v1/meta/credential-kinds";
    let reply = get(&rig, &c.member, uri).await;
    assert_eq!(reply.status, StatusCode::OK);
    let kinds = reply.body["kinds"].as_array().unwrap();
    let names: Vec<&str> = kinds.iter().map(|k| k["kind"].as_str().unwrap()).collect();
    assert_eq!(names, CredentialKind::ALL.map(|kind| kind.name()));
    let of = |name: &str| kinds.iter().find(|k| k["kind"] == name).unwrap();
    assert_eq!(
        of("azure_client_secret"),
        &json!({
            "kind": "azure_client_secret",
            "creatable": true,
            "gateway_only": false,
            "general": false,
            "needs_origins": false,
            "fields": [
                {"name": "tenant_id", "input": "text", "need": "required", "secret": false, "options": [], "only_with": null},
                {"name": "client_id", "input": "text", "need": "required", "secret": false, "options": [], "only_with": null},
                {"name": "client_secret", "input": "text", "need": "required", "secret": true, "options": [], "only_with": null},
                {
                    "name": "cloud", "input": "choice", "need": "optional", "secret": false,
                    "options": ["public", "us_government", "china"], "only_with": null,
                },
            ],
        })
    );
    assert_eq!(
        of("workload_identity")["fields"][3],
        json!({
            "name": "federation_rule_id", "input": "text", "need": "required", "secret": false,
            "options": [], "only_with": {"field": "provider", "option": "anthropic"},
        })
    );
    let need = |name: &str, field: usize| of(name)["fields"][field]["need"].clone();
    assert_eq!(need("aws", 0), "own_identity");
    assert_eq!(need("gcp_service_account", 0), "own_identity");
    assert_eq!(of("ibm_iam")["fields"].as_array().unwrap().len(), 1);
    let flagged = |flag: &str, value: bool| -> Vec<&str> {
        kinds
            .iter()
            .filter(|k| k[flag] == value)
            .map(|k| k["kind"].as_str().unwrap())
            .collect()
    };
    assert_eq!(
        flagged("needs_origins", true),
        ["integration_secret", "webhook_url"]
    );
    let of_kinds = |test: fn(CredentialKind) -> bool| -> Vec<&str> {
        let held = CredentialKind::ALL.into_iter().filter(|kind| test(*kind));
        held.map(|kind| kind.name()).collect()
    };
    let mut not_created = flagged("creatable", false);
    not_created.sort_unstable();
    assert_eq!(
        not_created,
        [
            "identity_secret",
            "oauth_device",
            "oauth_private_key",
            "saml_sp_keypair"
        ]
    );
    assert_eq!(flagged("gateway_only", true), ["workload_identity"]);
    assert_eq!(flagged("general", true), of_kinds(CredentialKind::general));
    // The route needs a signed-in caller.
    let anonymous = super::Req::get(uri).send(&rig.app).await;
    assert_eq!(anonymous.status(), StatusCode::UNAUTHORIZED);
}

/// A resource that exists but is not the caller's and one that does not exist answer alike: reads
/// are 404, writes are 403.
#[tokio::test]
async fn existence_oracle_table() {
    let rig = AdminRig::new("models_http_oracle").await;
    ensure_kek(&rig).await;
    let c = cast(&rig).await;
    let foreign_group = id(&post(
        &rig,
        &c.platform,
        "/admin/v1/model-groups",
        &group_body(Some(&c.other_org), "foreign"),
    )
    .await);
    let foreign_deployment = id(&post(
        &rig,
        &c.platform,
        "/admin/v1/deployments",
        &deployment_body(&foreign_group, "https://api.example.com"),
    )
    .await);
    let foreign_credential = id(&post(
        &rig,
        &c.platform,
        "/admin/v1/credentials",
        &json!({"owner_org_id": c.other_org, "name": "foreign", "kind": "api_key", "payload": {"api_key": CANARY}}),
    )
    .await);
    let nothing = ulid::Ulid::new().to_string();
    let reads = |group: &str, deployment: &str, credential: &str| {
        vec![
            format!("/admin/v1/model-groups/{group}"),
            format!("/admin/v1/model-groups/{group}/fallbacks"),
            format!("/admin/v1/model-groups/{group}/routing-policy"),
            format!("/admin/v1/model-groups/{group}/cache-policy"),
            format!("/admin/v1/deployments/{deployment}"),
            format!("/admin/v1/credentials/{credential}"),
            format!("/admin/v1/credentials/{credential}/usage"),
        ]
    };
    let real = reads(&foreign_group, &foreign_deployment, &foreign_credential);
    let missing = reads(&nothing, &nothing, &nothing);
    for (existing, absent) in real.iter().zip(&missing) {
        let seen = get(&rig, &c.org_admin, existing).await;
        let unseen = get(&rig, &c.org_admin, absent).await;
        assert_eq!(
            (seen.status, seen.body.clone()),
            (unseen.status, unseen.body),
            "{existing}"
        );
        assert_eq!(seen.status, StatusCode::NOT_FOUND);
    }
    let writes = |group: &str, deployment: &str, credential: &str| {
        vec![
            (
                Method::PATCH,
                format!("/admin/v1/model-groups/{group}"),
                json!({"name": "x"}),
            ),
            (
                Method::DELETE,
                format!("/admin/v1/model-groups/{group}"),
                Value::Null,
            ),
            (
                Method::PUT,
                format!("/admin/v1/model-groups/{group}/fallbacks"),
                json!({"general": []}),
            ),
            (
                Method::PUT,
                format!("/admin/v1/model-groups/{group}/routing-policy"),
                json!({}),
            ),
            (
                Method::PATCH,
                format!("/admin/v1/deployments/{deployment}"),
                json!({"weight": 2}),
            ),
            (
                Method::POST,
                format!("/admin/v1/deployments/{deployment}/enable"),
                Value::Null,
            ),
            (
                Method::DELETE,
                format!("/admin/v1/deployments/{deployment}"),
                Value::Null,
            ),
            (
                Method::PATCH,
                format!("/admin/v1/credentials/{credential}"),
                json!({"name": "x"}),
            ),
            (
                Method::DELETE,
                format!("/admin/v1/credentials/{credential}"),
                Value::Null,
            ),
        ]
    };
    let real = writes(&foreign_group, &foreign_deployment, &foreign_credential);
    let absent = writes(&nothing, &nothing, &nothing);
    for ((method, existing, body), (_, missing, _)) in real.iter().zip(&absent) {
        let body = (!body.is_null()).then_some(body);
        let seen = call(
            &rig,
            &c.org_admin,
            method.clone(),
            existing,
            body,
            Some("\"1\""),
        )
        .await;
        let unseen = call(
            &rig,
            &c.org_admin,
            method.clone(),
            missing,
            body,
            Some("\"1\""),
        )
        .await;
        assert_eq!(
            (seen.status, seen.body.clone()),
            (unseen.status, unseen.body),
            "{method} {existing}"
        );
        assert_eq!(seen.status, StatusCode::FORBIDDEN);
    }
}

#[tokio::test]
async fn routing_fallbacks_and_defaults_over_http() {
    let rig = AdminRig::new("models_http_routing").await;
    let c = cast(&rig).await;
    let primary = id(&post(
        &rig,
        &c.platform,
        "/admin/v1/model-groups",
        &group_body(None, "primary"),
    )
    .await);
    let backup = id(&post(
        &rig,
        &c.platform,
        "/admin/v1/model-groups",
        &group_body(None, "backup"),
    )
    .await);
    let uri = format!("/admin/v1/model-groups/{primary}/fallbacks");
    // Names and ids both name a target; the reply lists ids and the new version.
    let put = call(
        &rig,
        &c.platform,
        Method::PUT,
        &uri,
        Some(&json!({"general": ["backup"]})),
        Some("\"1\""),
    )
    .await;
    assert_eq!(put.status, StatusCode::OK);
    assert_eq!(put.body["general"], json!([backup]));
    assert_eq!(put.etag.as_deref(), Some("\"2\""));
    assert_eq!(
        get(&rig, &c.platform, &uri).await.body["general"],
        json!([backup])
    );
    // A cycle is a validation error naming the field.
    let back = format!("/admin/v1/model-groups/{backup}/fallbacks");
    let cycle = call(
        &rig,
        &c.platform,
        Method::PUT,
        &back,
        Some(&json!({"general": [primary]})),
        Some("\"1\""),
    )
    .await;
    assert_eq!(
        (cycle.status, code(&cycle.body)),
        (StatusCode::UNPROCESSABLE_ENTITY, "validation_failed")
    );
    assert_eq!(
        cycle.body["error"]["details"]["fields"][0]["path"],
        "fallbacks"
    );
    // The routing policy and cache policy are typed documents.
    let policy_uri = format!("/admin/v1/model-groups/{primary}/routing-policy");
    let bad = call(
        &rig,
        &c.platform,
        Method::PUT,
        &policy_uri,
        Some(&json!({"nope": 1})),
        Some("\"2\""),
    )
    .await;
    assert_eq!(
        (bad.status, code(&bad.body)),
        (StatusCode::UNPROCESSABLE_ENTITY, "validation_failed")
    );
    assert!(
        bad.body["error"]["details"]["fields"][0]["reason"]
            .as_str()
            .unwrap()
            .contains("nope")
    );
    let cache_uri = format!("/admin/v1/model-groups/{primary}/cache-policy");
    let cache = call(
        &rig,
        &c.platform,
        Method::PUT,
        &cache_uri,
        Some(&json!({"enabled": true, "ttl_s": 90})),
        Some("\"2\""),
    )
    .await;
    assert_eq!(cache.body["cache_policy"]["ttl_s"], 90);
    // The defaults are global and the platform's.
    let defaults = call(
        &rig,
        &c.platform,
        Method::PUT,
        "/admin/v1/routing-defaults",
        Some(&json!({})),
        None,
    )
    .await;
    assert_eq!(defaults.status, StatusCode::OK);
    assert_eq!(defaults.body["namespace"], "routing-defaults");
    assert_eq!(
        call(
            &rig,
            &c.org_admin,
            Method::PUT,
            "/admin/v1/routing-defaults",
            Some(&json!({})),
            Some("\"1\"")
        )
        .await
        .status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        get(&rig, &c.org_admin, "/admin/v1/routing-defaults")
            .await
            .status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        get(&rig, &c.platform, "/admin/v1/routing-defaults")
            .await
            .status,
        StatusCode::OK
    );
}

/// The legacy routes of the model, credential, fallback and router groups are each routed to a
/// route the document has, or recorded as not applicable or owned by another phase.
#[test]
fn legacy_model_and_credential_route_parity() {
    let document: Value =
        serde_json::from_str(&litellm_api_http::admin::openapi::admin_document().unwrap()).unwrap();
    for file in ["g28-models.toml", "g32-routing.toml"] {
        let path = workspace_root()
            .join("tests/test_suite/fixtures/admin/parity")
            .join(file);
        let fixture: toml::Value = std::fs::read_to_string(&path).unwrap().parse().unwrap();
        let rows = fixture["rows"].as_array().unwrap();
        assert!(!rows.is_empty(), "{file} has no rows");
        for row in rows {
            let cells: Vec<&str> = row
                .as_array()
                .unwrap()
                .iter()
                .map(|c| c.as_str().unwrap())
                .collect();
            let [_method, legacy, disposition, target] = cells[..] else {
                panic!("{file}: a row has {} cells: {cells:?}", cells.len());
            };
            match disposition {
                "route" => {
                    let (method, route) = target.split_once(' ').unwrap();
                    assert!(
                        document["paths"][route][method.to_lowercase()].is_object(),
                        "{file}: `{legacy}` maps to `{target}`, which the document lacks"
                    );
                }
                "not_applicable" | "other_phase" => {
                    assert!(!target.is_empty(), "{file}: `{legacy}` gives no reason");
                }
                other => panic!("{file}: `{legacy}` has the disposition `{other}`"),
            }
        }
    }
}

/// Both routes that write the routing defaults run the same check: a fallback must name a live
/// global group.
#[tokio::test]
async fn settings_route_checks_routing_defaults_like_the_dedicated_route() {
    let rig = AdminRig::new("models_http_defaults_check").await;
    let c = cast(&rig).await;
    let private = id(&post(
        &rig,
        &c.platform,
        "/admin/v1/model-groups",
        &group_body(Some(&c.org), "private"),
    )
    .await);
    let global = id(&post(
        &rig,
        &c.platform,
        "/admin/v1/model-groups",
        &group_body(None, "global"),
    )
    .await);
    let with = |group: &str| json!({"fallbacks": {"generic": [group]}});
    for (method, uri) in [
        (Method::PUT, "/admin/v1/settings/routing-defaults"),
        (Method::PUT, "/admin/v1/routing-defaults"),
    ] {
        let refused = call(
            &rig,
            &c.platform,
            method.clone(),
            uri,
            Some(&with(&private)),
            None,
        )
        .await;
        assert_eq!(
            (refused.status, code(&refused.body)),
            (StatusCode::UNPROCESSABLE_ENTITY, "validation_failed"),
            "{uri}"
        );
        let unknown = call(
            &rig,
            &c.platform,
            method,
            uri,
            Some(&with(&ulid::Ulid::new().to_string())),
            None,
        )
        .await;
        assert_eq!(unknown.status, StatusCode::UNPROCESSABLE_ENTITY, "{uri}");
    }
    let ok = call(
        &rig,
        &c.platform,
        Method::PUT,
        "/admin/v1/settings/routing-defaults",
        Some(&with(&global)),
        None,
    )
    .await;
    assert_eq!(ok.status, StatusCode::OK);
}

/// A group listing carries the catalog's price and capability fields of its model, as the legacy
/// `/v2/model/info` did, and null for a group with nothing to price.
#[tokio::test]
async fn model_group_reads_carry_price_and_capability_fields() {
    let rig = AdminRig::new("models_http_info").await;
    let c = cast(&rig).await;
    let group = id(&post(
        &rig,
        &c.platform,
        "/admin/v1/model-groups",
        &group_body(None, "priced"),
    )
    .await);
    let empty = id(&post(
        &rig,
        &c.platform,
        "/admin/v1/model-groups",
        &group_body(None, "empty"),
    )
    .await);
    post(
        &rig,
        &c.platform,
        "/admin/v1/deployments",
        &deployment_body(&group, "https://api.example.com"),
    )
    .await;
    let one = get(
        &rig,
        &c.platform,
        &format!("/admin/v1/model-groups/{group}"),
    )
    .await;
    assert_eq!(one.body["info"]["input_cost_per_token"], "0.000002");
    assert_eq!(one.body["info"]["max_input_tokens"], 128_000);
    assert_eq!(one.body["info"]["supports"], json!(["function_calling"]));
    let listed = get(&rig, &c.platform, "/admin/v1/model-groups").await;
    let items = listed.body["items"].as_array().unwrap();
    let find = |name: &str| items.iter().find(|g| g["name"] == name).unwrap();
    assert_eq!(find("priced")["info"]["output_cost_per_token"], "0.000006");
    assert!(
        find("empty")["info"].is_null(),
        "no deployment, no model to price: {empty}"
    );
}

/// A video deployment states how a failed job is billed (user ruling 76): written without
/// `failed_job_billing`, by create or by patch, it is refused, and a chat model of the same adapter
/// needs no declaration.
#[tokio::test]
async fn video_deployment_without_failed_job_billing_is_refused_on_create_and_patch() {
    let rig = AdminRig::new("models_http_video_billing").await;
    ensure_kek(&rig).await;
    let c = cast(&rig).await;
    let group = id(&post(
        &rig,
        &c.platform,
        "/admin/v1/model-groups",
        &group_body(None, "video"),
    )
    .await);
    let mut video = deployment_body(&group, "https://api.example.com");
    video["upstream_model"] = json!(VIDEO_MODEL);
    let refused = post(&rig, &c.platform, "/admin/v1/deployments", &video).await;
    assert_eq!(
        (refused.status, code(&refused.body)),
        (StatusCode::UNPROCESSABLE_ENTITY, "validation_failed")
    );
    assert_eq!(
        refused.body["error"]["details"]["fields"][0]["path"],
        "params.failed_job_billing"
    );
    assert!(
        refused.body["error"]["details"]["fields"][0]["reason"]
            .as_str()
            .unwrap()
            .contains("failed_job_billing")
    );
    video["params"] = json!({"failed_job_billing": "free"});
    let declared = post(&rig, &c.platform, "/admin/v1/deployments", &video).await;
    assert_eq!(declared.status, StatusCode::CREATED);
    let cleared = call(
        &rig,
        &c.platform,
        Method::PATCH,
        &format!("/admin/v1/deployments/{}", id(&declared)),
        Some(&json!({"params": {}})),
        declared.etag.as_deref(),
    )
    .await;
    assert_eq!(
        (cleared.status, code(&cleared.body)),
        (StatusCode::UNPROCESSABLE_ENTITY, "validation_failed")
    );
    assert_eq!(
        cleared.body["error"]["details"]["fields"][0]["path"],
        "params.failed_job_billing"
    );
    let chat = post(
        &rig,
        &c.platform,
        "/admin/v1/deployments",
        &deployment_body(&group, "https://api.example.com"),
    )
    .await;
    assert_eq!(chat.status, StatusCode::CREATED);
}
