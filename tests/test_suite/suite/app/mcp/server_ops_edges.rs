//! The connector probe of the server operations (design §8.10.15) against a scripted upstream: how
//! a connect or list failure becomes a health class, how a saved server's credential gap stops the
//! probe before it connects, who the probe connects as, and the page and time limits.

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::future::BoxFuture;
use litellm_app::mcp::server_ops::{
    ConnectorProbe, CredentialIssue, ProbeCredentials, ProbeFailure, ProbeLimits, ProbeTarget,
    ServerProbe,
};
use litellm_domain::ids::{InstanceId, McpServerId, OrgId, UserId};
use litellm_domain::mcp::auth::UpstreamAuth;
use litellm_domain::mcp::filter::ServerFilter;
use litellm_domain::mcp::pin::ToolDef;
use litellm_domain::mcp::server::{
    ApprovalStatus, McpServerDef, NetworkExposure, ProtocolPin, UpstreamTransport, Visibility,
};
use litellm_domain::mcp::session::UpstreamRef;
use litellm_ports::config::McpServerRow;
use litellm_ports::mcp::{
    CallContext, ConnectError, CredentialSource, ItemPage, OutboundHeaders, ResolvedCredential,
    ToolPage, ToolResume, UpstreamClient, UpstreamConnector, UpstreamError,
};
use litellm_ports::mcp_server_ops::HealthErrorClass;
use litellm_ports::sandbox::{
    BridgeEndpoint, EnsureRequest, EnsureResponse, InstanceInfo, RunnerError, SandboxRunner,
};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use ulid::Ulid;
use url::Url;

fn row(owner_org: Option<OrgId>) -> McpServerRow {
    McpServerRow {
        id: McpServerId::new(Ulid::new()),
        def: McpServerDef {
            owner_org,
            name: "probed".to_owned(),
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
        },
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

fn tool(name: &str) -> ToolDef {
    ToolDef {
        name: name.to_owned(),
        description: None,
        input_schema: json!({"type": "object"}),
        read_only: false,
    }
}

fn page(names: &[&str], next: Option<&str>) -> Result<ToolPage, UpstreamError> {
    Ok(ToolPage {
        tools: names.iter().map(|name| tool(name)).collect(),
        next_cursor: next.map(str::to_owned),
    })
}

/// The pages `tools/list` answers, in order; an exhausted script answers an empty last page.
struct ScriptedClient {
    pages: Mutex<VecDeque<Result<ToolPage, UpstreamError>>>,
    cursors: Mutex<Vec<Option<String>>>,
}

impl UpstreamClient for ScriptedClient {
    fn session_id(&self) -> Option<String> {
        None
    }
    fn list_tools<'a>(
        &'a self,
        cursor: Option<&'a str>,
        _: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<ToolPage, UpstreamError>> {
        Box::pin(async move {
            self.cursors.lock().unwrap().push(cursor.map(str::to_owned));
            self.pages
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_else(|| page(&[], None))
        })
    }
    fn call_tool<'a>(
        &'a self,
        _: &'a str,
        _: Option<Value>,
        _: Option<&'a ToolResume>,
        _: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Value, UpstreamError>> {
        Box::pin(async { Err(UpstreamError::Unavailable) })
    }
    fn list_prompts<'a>(
        &'a self,
        _: Option<&'a str>,
        _: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<ItemPage, UpstreamError>> {
        Box::pin(async { Err(UpstreamError::Unavailable) })
    }
    fn get_prompt<'a>(
        &'a self,
        _: &'a str,
        _: Option<Value>,
        _: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Value, UpstreamError>> {
        Box::pin(async { Err(UpstreamError::Unavailable) })
    }
    fn list_resources<'a>(
        &'a self,
        _: Option<&'a str>,
        _: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<ItemPage, UpstreamError>> {
        Box::pin(async { Err(UpstreamError::Unavailable) })
    }
    fn list_resource_templates<'a>(
        &'a self,
        _: Option<&'a str>,
        _: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<ItemPage, UpstreamError>> {
        Box::pin(async { Err(UpstreamError::Unavailable) })
    }
    fn read_resource<'a>(
        &'a self,
        _: &'a str,
        _: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Value, UpstreamError>> {
        Box::pin(async { Err(UpstreamError::Unavailable) })
    }
    fn subscribe<'a>(
        &'a self,
        _: &'a str,
        _: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<(), UpstreamError>> {
        Box::pin(async { Err(UpstreamError::Unavailable) })
    }
    fn cancel<'a>(&'a self, _: &'a str) -> BoxFuture<'a, Result<(), UpstreamError>> {
        Box::pin(async { Err(UpstreamError::Unavailable) })
    }
}

/// Answers every connect with `refusal` when one is set, else with the scripted client; it can
/// hold each connect for `delay`. It records who each connect was made for.
struct ScriptedConnector {
    refusal: Option<ConnectError>,
    delay: Duration,
    client: Arc<ScriptedClient>,
    callers: Mutex<Vec<(Option<OrgId>, Option<UserId>)>>,
}

impl ScriptedConnector {
    fn new(
        refusal: Option<ConnectError>,
        pages: Vec<Result<ToolPage, UpstreamError>>,
    ) -> Arc<ScriptedConnector> {
        Arc::new(ScriptedConnector {
            refusal,
            delay: Duration::ZERO,
            client: Arc::new(ScriptedClient {
                pages: Mutex::new(pages.into()),
                cursors: Mutex::new(Vec::new()),
            }),
            callers: Mutex::new(Vec::new()),
        })
    }

    fn connects(&self) -> usize {
        self.callers.lock().unwrap().len()
    }
}

impl UpstreamConnector for ScriptedConnector {
    fn connect<'a>(
        &'a self,
        _: &'a McpServerDef,
        _: &'a ResolvedCredential,
        _: Option<&'a UpstreamRef>,
        ctx: &'a CallContext,
    ) -> BoxFuture<'a, Result<Arc<dyn UpstreamClient>, ConnectError>> {
        Box::pin(async move {
            self.callers
                .lock()
                .unwrap()
                .push((ctx.caller.org, ctx.caller.user));
            if !self.delay.is_zero() {
                tokio::time::sleep(self.delay).await;
            }
            match &self.refusal {
                Some(error) => Err(error.clone()),
                None => Ok(Arc::clone(&self.client) as Arc<dyn UpstreamClient>),
            }
        })
    }
}

/// The credential of a saved server: a plain one, or the issue it is scripted to report.
struct Credentials(Result<(), CredentialIssue>);

impl Credentials {
    fn answer(&self) -> Result<ResolvedCredential, CredentialIssue> {
        self.0.map(|()| ResolvedCredential {
            headers: OutboundHeaders::new(BTreeMap::new()),
            kind: CredentialSource::Platform,
            signer: None,
        })
    }
}

impl ProbeCredentials for Credentials {
    fn resolve<'a>(
        &'a self,
        _: &'a McpServerRow,
        _: UserId,
    ) -> BoxFuture<'a, Result<ResolvedCredential, CredentialIssue>> {
        Box::pin(async move { self.answer() })
    }

    fn resolve_service<'a>(
        &'a self,
        _: &'a McpServerRow,
    ) -> BoxFuture<'a, Result<ResolvedCredential, CredentialIssue>> {
        Box::pin(async move { self.answer() })
    }
}

/// A runner whose health route answers or not; nothing else is ever asked of it by a probe.
struct Runner {
    healthy: bool,
}

impl SandboxRunner for Runner {
    async fn ensure(&self, _: &EnsureRequest) -> Result<EnsureResponse, RunnerError> {
        Err(RunnerError::Unavailable)
    }
    async fn delete_instance(&self, _: &InstanceId) -> Result<(), RunnerError> {
        Err(RunnerError::Unavailable)
    }
    async fn list_instances(&self, _: Option<OrgId>) -> Result<Vec<InstanceInfo>, RunnerError> {
        Err(RunnerError::Unavailable)
    }
    async fn health(&self) -> Result<(), RunnerError> {
        if self.healthy {
            Ok(())
        } else {
            Err(RunnerError::Unavailable)
        }
    }
    async fn bridge_client(&self, _: &InstanceId) -> Result<BridgeEndpoint, RunnerError> {
        Err(RunnerError::Unavailable)
    }
}

fn limits(max_pages: usize) -> ProbeLimits {
    ProbeLimits {
        timeout: Duration::from_secs(5),
        max_pages,
    }
}

fn probe(
    connector: &Arc<ScriptedConnector>,
    credentials: Result<(), CredentialIssue>,
    limits: ProbeLimits,
) -> ConnectorProbe<Credentials, Runner> {
    ConnectorProbe::new(
        Arc::clone(connector) as Arc<dyn UpstreamConnector>,
        Credentials(credentials),
        Runner { healthy: true },
        limits,
    )
}

fn class(failure: Result<Vec<ToolDef>, ProbeFailure>) -> HealthErrorClass {
    failure.unwrap_err().class()
}

#[test]
fn a_blocked_destination_is_stored_as_unreachable_under_its_own_name() {
    assert_eq!(ProbeFailure::Blocked.class(), HealthErrorClass::Unreachable);
    assert_eq!(ProbeFailure::Blocked.name(), "destination_refused");
    assert_eq!(
        ProbeFailure::Class(HealthErrorClass::Timeout).class(),
        HealthErrorClass::Timeout
    );
}

#[tokio::test]
async fn every_connect_failure_becomes_its_health_class() {
    let cases = [
        (ConnectError::Timeout, HealthErrorClass::Timeout),
        (ConnectError::AuthRejected, HealthErrorClass::AuthRequired),
        (
            ConnectError::InsufficientScope {
                scope: Some("tools:read".to_owned()),
            },
            HealthErrorClass::AuthRequired,
        ),
        (ConnectError::Unavailable, HealthErrorClass::Unreachable),
        (
            ConnectError::RunnerUnavailable,
            HealthErrorClass::Unreachable,
        ),
        (
            ConnectError::RunnerBusy {
                retry_after: Duration::from_secs(3),
            },
            HealthErrorClass::Unreachable,
        ),
        (
            ConnectError::Protocol("bad frame".to_owned()),
            HealthErrorClass::UpstreamError,
        ),
    ];
    let server = row(None);
    for (error, expected) in cases {
        let connector = ScriptedConnector::new(Some(error.clone()), Vec::new());
        let probe = probe(&connector, Ok(()), limits(4));
        let outcome = probe.list_tools(ProbeTarget::Service(&server)).await;
        assert_eq!(class(outcome), expected, "{error:?}");
    }
    let blocked = ScriptedConnector::new(Some(ConnectError::Blocked), Vec::new());
    let outcome = probe(&blocked, Ok(()), limits(4))
        .list_tools(ProbeTarget::Service(&server))
        .await;
    assert_eq!(outcome.unwrap_err(), ProbeFailure::Blocked);
}

#[tokio::test]
async fn every_list_failure_becomes_its_health_class() {
    let cases = [
        (UpstreamError::Timeout, HealthErrorClass::Timeout),
        (UpstreamError::AuthRejected, HealthErrorClass::AuthRequired),
        (
            UpstreamError::InsufficientScope { scope: None },
            HealthErrorClass::AuthRequired,
        ),
        (UpstreamError::Unavailable, HealthErrorClass::Unreachable),
        (UpstreamError::Cancelled, HealthErrorClass::Internal),
        (
            UpstreamError::SessionExpired,
            HealthErrorClass::UpstreamError,
        ),
        (
            UpstreamError::Rpc {
                code: -32601,
                message: "method not found".to_owned(),
                data: None,
            },
            HealthErrorClass::UpstreamError,
        ),
        (
            UpstreamError::Protocol("bad json".to_owned()),
            HealthErrorClass::UpstreamError,
        ),
    ];
    let server = row(None);
    for (error, expected) in cases {
        let connector = ScriptedConnector::new(None, vec![Err(error.clone())]);
        let outcome = probe(&connector, Ok(()), limits(4))
            .list_tools(ProbeTarget::Service(&server))
            .await;
        assert_eq!(class(outcome), expected, "{error:?}");
    }
}

#[tokio::test]
async fn a_saved_server_without_a_usable_credential_is_never_connected() {
    let server = row(Some(OrgId::new(Ulid::new())));
    let admin = UserId::new(Ulid::new());
    for (issue, expected) in [
        (CredentialIssue::Missing, HealthErrorClass::AuthRequired),
        (CredentialIssue::Internal, HealthErrorClass::Internal),
    ] {
        let connector = ScriptedConnector::new(None, Vec::new());
        let probe = probe(&connector, Err(issue), limits(4));
        let saved = probe
            .list_tools(ProbeTarget::Saved {
                row: &server,
                admin,
            })
            .await;
        assert_eq!(class(saved), expected, "{issue:?}");
        let service = probe.list_tools(ProbeTarget::Service(&server)).await;
        assert_eq!(class(service), expected, "{issue:?}");
        assert_eq!(connector.connects(), 0, "{issue:?}");
    }
}

#[tokio::test]
async fn the_service_probe_connects_as_the_servers_organization_and_no_user() {
    let org = OrgId::new(Ulid::new());
    let server = row(Some(org));
    let admin = UserId::new(Ulid::new());
    let connector = ScriptedConnector::new(None, vec![page(&["a"], None), page(&["b"], None)]);
    let probe = probe(&connector, Ok(()), limits(4));
    let service = probe
        .list_tools(ProbeTarget::Service(&server))
        .await
        .unwrap();
    assert_eq!(service, vec![tool("a")]);
    let saved = probe
        .list_tools(ProbeTarget::Saved {
            row: &server,
            admin,
        })
        .await
        .unwrap();
    assert_eq!(saved, vec![tool("b")]);
    assert_eq!(
        *connector.callers.lock().unwrap(),
        [(Some(org), None), (Some(org), Some(admin))]
    );
}

#[tokio::test]
async fn pages_are_followed_by_their_cursor_until_the_last_one() {
    let server = row(None);
    let connector = ScriptedConnector::new(
        None,
        vec![page(&["a"], Some("c1")), page(&["b", "c"], None)],
    );
    let tools = probe(&connector, Ok(()), limits(4))
        .list_tools(ProbeTarget::Service(&server))
        .await
        .unwrap();
    assert_eq!(tools, vec![tool("a"), tool("b"), tool("c")]);
    assert_eq!(
        *connector.client.cursors.lock().unwrap(),
        [None, Some("c1".to_owned())]
    );
}

#[tokio::test]
async fn a_repeated_cursor_is_an_upstream_error() {
    let server = row(None);
    let connector = ScriptedConnector::new(
        None,
        vec![page(&["a"], Some("loop")), page(&["b"], Some("loop"))],
    );
    let outcome = probe(&connector, Ok(()), limits(10))
        .list_tools(ProbeTarget::Service(&server))
        .await;
    assert_eq!(class(outcome), HealthErrorClass::UpstreamError);
    assert_eq!(connector.client.cursors.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn more_pages_than_the_limit_is_an_upstream_error() {
    let server = row(None);
    let connector = ScriptedConnector::new(
        None,
        vec![
            page(&["a"], Some("c1")),
            page(&["b"], Some("c2")),
            page(&["c"], None),
        ],
    );
    let outcome = probe(&connector, Ok(()), limits(2))
        .list_tools(ProbeTarget::Service(&server))
        .await;
    assert_eq!(class(outcome), HealthErrorClass::UpstreamError);
    assert_eq!(
        connector.client.cursors.lock().unwrap().len(),
        2,
        "no page past the limit is read"
    );
}

#[tokio::test]
async fn a_probe_that_outlives_its_timeout_is_a_timeout() {
    let server = row(None);
    let connector = Arc::new(ScriptedConnector {
        refusal: None,
        delay: Duration::from_secs(5),
        client: Arc::new(ScriptedClient {
            pages: Mutex::new(VecDeque::new()),
            cursors: Mutex::new(Vec::new()),
        }),
        callers: Mutex::new(Vec::new()),
    });
    let probe = probe(
        &connector,
        Ok(()),
        ProbeLimits {
            timeout: Duration::from_millis(50),
            max_pages: 4,
        },
    );
    let outcome = probe.list_tools(ProbeTarget::Service(&server)).await;
    assert_eq!(class(outcome), HealthErrorClass::Timeout);
}

#[tokio::test]
async fn runner_reachability_follows_the_runner_health_route() {
    let connector = ScriptedConnector::new(None, Vec::new());
    for healthy in [true, false] {
        let probe = ConnectorProbe::new(
            Arc::clone(&connector) as Arc<dyn UpstreamConnector>,
            Credentials(Ok(())),
            Runner { healthy },
            limits(4),
        );
        assert_eq!(probe.runner_reachable().await, healthy);
    }
    assert_eq!(connector.connects(), 0, "reachability starts nothing");
}
