//! MCP authorization beyond `authz`: the sole server of a server route, a project's grants and
//! permission layer, and the gateway-wide servers an owner reaches. The permission store is an
//! in-memory one: the subjects here have no stored rows.

use std::collections::{BTreeMap, BTreeSet};
use std::net::IpAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use http::{HeaderMap, HeaderName};
use litellm_app::auth::RequestContext;
use litellm_app::mcp::authz::{
    ManagementMode, McpAuthorizer, McpAuthzConfig, McpRequest, reachable_global_server,
};
use litellm_domain::ids::{GrantId, McpServerId, OrgId, ProjectId};
use litellm_domain::mcp::auth::UpstreamAuth;
use litellm_domain::mcp::exposure::ClientAllowlist;
use litellm_domain::mcp::filter::ServerFilter;
use litellm_domain::mcp::permission::McpPermissionSet;
use litellm_domain::mcp::server::{
    ApprovalStatus, McpServerDef, NetworkExposure, ProtocolPin, UpstreamTransport, Visibility,
};
use litellm_domain::mcp::session::RouteScope;
use litellm_ports::config::{Grantee, McpGrantRow, McpGrantTarget, McpPermissionRow, McpServerRow};
use litellm_ports::mcp::{McpPermissionRepo, PermissionRepoError, PermissionSubject};
use ulid::Ulid;
use url::Url;

use crate::app::router::fixture::World;

/// A permission store that holds no row and counts how often it is read.
#[derive(Clone, Default)]
struct NoRows {
    reads: Arc<AtomicUsize>,
}

impl NoRows {
    fn reads(&self) -> usize {
        self.reads.load(Ordering::SeqCst)
    }
}

impl McpPermissionRepo for NoRows {
    async fn subject_permissions(
        &self,
        _: &[PermissionSubject],
    ) -> Result<BTreeMap<PermissionSubject, McpPermissionSet>, PermissionRepoError> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        Ok(BTreeMap::new())
    }
}

fn ctx() -> RequestContext {
    RequestContext {
        peer: IpAddr::from([10, 1, 1, 1]),
        client_ip: IpAddr::from([10, 1, 1, 1]),
        method: "POST".to_owned(),
        route: "/mcp".to_owned(),
        trusted_peer: false,
        identity_headers: BTreeMap::new(),
        webhook_headers: BTreeMap::new(),
    }
}

fn config() -> McpAuthzConfig {
    McpAuthzConfig {
        internal_cidrs: vec!["10.0.0.0/8".parse().unwrap()],
        allowlist: ClientAllowlist::default(),
        client_header: HeaderName::from_static("x-mcp-client-id"),
        management_mode: ManagementMode::Restricted,
    }
}

fn row(name: &str, tweak: impl FnOnce(&mut McpServerDef)) -> McpServerRow {
    let mut def = McpServerDef {
        owner_org: None,
        name: name.to_owned(),
        alias: None,
        short_prefix: None,
        transport: UpstreamTransport::Http,
        url: Some(Url::parse("https://mcp.example.test/rpc").unwrap()),
        protocol: ProtocolPin::Auto,
        stdio_spec: None,
        openapi_spec: None,
        auth: UpstreamAuth::None,
        static_headers: BTreeMap::new(),
        forward_headers: Vec::new(),
        visibility: Visibility::AllKeys,
        network_exposure: NetworkExposure::Public,
        approval_status: ApprovalStatus::Active,
    };
    tweak(&mut def);
    McpServerRow {
        id: McpServerId::new(Ulid::new()),
        def,
        credential_id: None,
        variables_credential_id: None,
        oauth_client: None,
        variables: Vec::new(),
        allow_caller_credential_override: false,
        filter: ServerFilter::default(),
        prompts_enabled: true,
        resources_enabled: true,
        timeout: Duration::from_secs(5),
        rpm: None,
        max_concurrent_requests: None,
        features: Default::default(),
        version: 1,
        default_price: Some(litellm_domain::money::Money::ZERO),
    }
}

fn request<'a>(
    ctx: &'a RequestContext,
    scope: &'a RouteScope,
    headers: &'a HeaderMap,
) -> McpRequest<'a> {
    McpRequest {
        ctx,
        scope,
        headers,
        agent: None,
        end_user: None,
        jwt_client_id: None,
    }
}

#[tokio::test]
async fn a_server_route_names_its_sole_server_and_nothing_for_an_ambiguous_or_unknown_name() {
    let alpha = row("alpha", |_| {});
    let twin = row("twin", |_| {});
    let aliased = row("other", |def| def.alias = Some("twin".to_owned()));
    let mut world = World::new();
    world.mcp_global.servers = vec![alpha.clone(), twin.clone(), aliased.clone()];
    let store = NoRows::default();
    let authz = McpAuthorizer::new(world.publish().await, store.clone(), config());
    let principal = world.principal();
    let (ctx, headers) = (ctx(), HeaderMap::new());
    let aggregate = RouteScope::Aggregate;
    let access = authz
        .effective(&principal, &request(&ctx, &aggregate, &headers))
        .await
        .unwrap();
    assert_eq!(
        access.servers,
        BTreeSet::from([alpha.id, twin.id, aliased.id])
    );

    let named = RouteScope::Server("alpha".to_owned());
    assert_eq!(
        authz.sole_server(&principal, &access, &request(&ctx, &named, &headers)),
        Some(alpha.id)
    );
    let by_id = RouteScope::Server(twin.id.to_string());
    assert_eq!(
        authz.sole_server(&principal, &access, &request(&ctx, &by_id, &headers)),
        Some(twin.id)
    );
    let ambiguous = RouteScope::Server("twin".to_owned());
    assert_eq!(
        authz.sole_server(&principal, &access, &request(&ctx, &ambiguous, &headers)),
        None,
        "a name two servers answer to is not guessed at"
    );
    let unknown = RouteScope::Server("nobody".to_owned());
    assert_eq!(
        authz.sole_server(&principal, &access, &request(&ctx, &unknown, &headers)),
        None
    );
    assert_eq!(
        authz.sole_server(&principal, &access, &request(&ctx, &aggregate, &headers)),
        None,
        "an aggregate route names no single server"
    );
    // A server the access does not reach is not named either.
    let narrowed = litellm_domain::mcp::permission::Effective {
        servers: BTreeSet::from([twin.id]),
        ..access.clone()
    };
    assert_eq!(
        authz.sole_server(&principal, &narrowed, &request(&ctx, &named, &headers)),
        None
    );
    assert_eq!(
        store.reads(),
        0,
        "a caller with no key, user, end user or agent reads no stored layer"
    );
}

#[tokio::test]
async fn a_project_grant_and_a_project_permission_layer_apply_to_the_projects_caller_only() {
    let project = ProjectId::new(Ulid::new());
    let granted = row("granted", |def| def.visibility = Visibility::Granted);
    let open = row("open", |_| {});
    let mut world = World::new();
    world.project = Some(project);
    world.mcp_global.servers = vec![granted.clone(), open.clone()];
    world.mcp_org.grants = vec![McpGrantRow {
        id: GrantId::new(Ulid::new()),
        target: McpGrantTarget::Server(granted.id),
        grantee: Grantee::Project(project),
    }];
    world.mcp_org.permissions = vec![McpPermissionRow {
        grantee: Grantee::Project(project),
        permissions: McpPermissionSet {
            servers: Some(BTreeSet::from([granted.id])),
            ..McpPermissionSet::default()
        },
        version: 1,
    }];
    let authz = McpAuthorizer::new(world.publish().await, NoRows::default(), config());
    let (ctx, headers) = (ctx(), HeaderMap::new());
    let aggregate = RouteScope::Aggregate;
    let in_project = world.principal();
    let access = authz
        .effective(&in_project, &request(&ctx, &aggregate, &headers))
        .await
        .unwrap();
    assert_eq!(
        access.servers,
        BTreeSet::from([granted.id]),
        "the project layer narrows the caller to the granted server"
    );

    world.project = None;
    let outside = world.principal();
    let access = authz
        .effective(&outside, &request(&ctx, &aggregate, &headers))
        .await
        .unwrap();
    assert_eq!(
        access.servers,
        BTreeSet::from([open.id]),
        "without the project neither its grant nor its layer applies"
    );
}

#[tokio::test]
async fn only_an_active_gateway_wide_server_is_reachable_for_a_gateway_wide_owner() {
    let active = row("active", |_| {});
    let pending = row("pending", |def| {
        def.approval_status = ApprovalStatus::PendingReview
    });
    let misfiled = row("misfiled", |def| {
        def.owner_org = Some(OrgId::new(Ulid::new()))
    });
    let mut world = World::new();
    world.mcp_global.servers = vec![active.clone(), pending.clone(), misfiled.clone()];
    let snapshot = world.publish().await.load();
    assert_eq!(
        reachable_global_server(&snapshot, active.id).map(|row| row.id),
        Some(active.id)
    );
    for refused in [pending.id, misfiled.id, McpServerId::new(Ulid::new())] {
        assert!(
            reachable_global_server(&snapshot, refused).is_none(),
            "{refused}"
        );
    }
}
