//! The edges of the MCP server features (design §8.10.10, §8.10.11) that the feature suite does
//! not reach: the proxy tool definitions, the error code tables, sampling conversion edges, the
//! production adapters of the sampling models, the subscription store port and the notice router,
//! the session flows over the real authorizer and an in-memory configuration snapshot, and the
//! failure paths of the subscription manager against fake stores, peers and upstreams.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::net::IpAddr;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures_util::future::BoxFuture;
use http::{HeaderMap, HeaderName, HeaderValue};
use litellm_app::admission::AdmissionFailure;
use litellm_app::auth::{AuthError, Principal};
use litellm_app::config::SnapshotHandle;
use litellm_app::error::AppError;
use litellm_app::inference::models::{Model, ModelList, ModelListing, XLitellm};
use litellm_app::mcp::McpPrincipal;
use litellm_app::mcp::authz::{ManagementMode, McpAuthorizer, McpAuthzConfig};
use litellm_app::mcp::call::{
    McpCallError, Reauthorize, ToolCallOutcome, ToolCallRequest, ToolUsage,
};
use litellm_app::mcp::catalog::{CatalogError, CatalogTool};
use litellm_app::mcp::features::{
    CallServices, ClientCaps, DownstreamPeer, ELICITATION_METHOD, ElicitationError,
    ElicitationRelay, FeatureError, ListChangedRouter, ListChangedSink, ListedSamplingModels,
    ListenAdmission, ListenCtx, ListenPermit, LoggingError, LoggingRelay, MESSAGE_NOTIFICATION,
    MemorySubscriptions, ModelCandidate, NoticeRouter, NoticeTargets, PROGRESS_NOTIFICATION,
    PROXY_CALL_TOOL, PROXY_SCHEMA_TOOL, PROXY_SEARCH_TOOL, PeerError, PeerRegistry,
    PortSubscriptions, ProgressMap, ProxyIds, RESOURCE_UPDATED, ROOTS_METHOD, RegistryHit,
    RegistrySearch, RegistrySearchError, ResourceServers, ResourceUpdates, RootsRelay,
    SKILL_SEARCH_TOOL, SamplingChat, SamplingChatCall, SamplingError, SamplingModels,
    SamplingService, ServerRequestHosts, SessionCleanup, SessionCtx, SessionFeatureError,
    SessionFlows, SessionNotices, SessionServices, SessionSubscriber, SubscribeError,
    SubscriptionManager, ToolCatalog, ToolInvoker, ToolSearch, UpstreamCall, UpstreamListen,
    UpstreamLogging, VirtualCall, chat_to_sampling, keyword_rank, proxy_tools, resolve_model,
    sampling_to_chat,
};
use litellm_domain::ids::{McpServerId, McpToolId, ModelGroupId, OrgId, RequestId};
use litellm_domain::mcp::auth::UpstreamAuth;
use litellm_domain::mcp::exposure::ClientAllowlist;
use litellm_domain::mcp::filter::ServerFilter;
use litellm_domain::mcp::permission::{Effective, McpPermissionSet, TriState};
use litellm_domain::mcp::server::{
    ApprovalStatus, McpServerDef, NetworkExposure, ProtocolPin, UpstreamTransport, Visibility,
};
use litellm_domain::mcp::session::{RouteScope, SessionId};
use litellm_domain::money::Money;
use litellm_domain::router::policy::RoutingPolicy;
use litellm_ports::config::{McpServerRow, ServerFeatures};
use litellm_ports::mcp::{
    McpPermissionRepo, McpStoreError, McpSubscriptions, PermissionRepoError, PermissionSubject,
    ServerRequestError, SessionEndHook, UpstreamNotice, UpstreamNoticeSink, UpstreamServerRef,
};
use rust_decimal::Decimal;
use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;
use ulid::Ulid;
use url::Url;
use zeroize::Zeroizing;

use crate::app::router::fixture::World;

/// A public client address: every server with public exposure is visible from it.
pub(crate) const CLIENT: [u8; 4] = [203, 0, 113, 9];

pub(crate) fn client_ip() -> IpAddr {
    IpAddr::from(CLIENT)
}

/// An active, public, gateway-wide (or organization-owned) HTTP server visible to every key.
pub(crate) fn server_row(name: &str, owner_org: Option<OrgId>) -> McpServerRow {
    McpServerRow {
        id: McpServerId::new(Ulid::new()),
        def: McpServerDef {
            owner_org,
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
        default_price: Some(Money::ZERO),
    }
}

/// No key, user, end user or agent has a permission row of its own.
pub(crate) struct NoPermissions;

impl McpPermissionRepo for NoPermissions {
    async fn subject_permissions(
        &self,
        _subjects: &[PermissionSubject],
    ) -> Result<BTreeMap<PermissionSubject, McpPermissionSet>, PermissionRepoError> {
        Ok(BTreeMap::new())
    }
}

/// The real authorizer over the published snapshot, with no internal network.
pub(crate) fn authorizer(handle: SnapshotHandle) -> Arc<McpAuthorizer<NoPermissions>> {
    Arc::new(McpAuthorizer::new(
        handle,
        NoPermissions,
        McpAuthzConfig {
            internal_cidrs: Vec::new(),
            allowlist: ClientAllowlist::default(),
            client_header: HeaderName::from_static("x-mcp-client-id"),
            management_mode: ManagementMode::Restricted,
        },
    ))
}

/// The world's caller as an MCP principal that reaches `servers`.
pub(crate) fn principal_of(principal: &Principal, servers: &[McpServerId]) -> McpPrincipal {
    McpPrincipal {
        principal: Arc::new(principal.clone()),
        access: Effective {
            servers: servers.iter().copied().collect(),
            ..Effective::default()
        },
        upstream_credential: None,
        consumed: HashSet::new(),
        headers: HeaderMap::new(),
        client_ip: Some(client_ip()),
        agent: None,
    }
}

pub(crate) fn catalog_tool(server: McpServerId, name: &str, description: &str) -> CatalogTool {
    CatalogTool {
        server,
        name: name.to_owned(),
        description: Some(description.to_owned()),
        input_schema: json!({
            "type": "object",
            "properties": { "city": { "type": "string" } },
            "required": ["city"],
        }),
    }
}

/// A tool catalog that lists its tools, or fails while `down` is set.
#[derive(Default)]
pub(crate) struct Catalog {
    pub(crate) tools: Vec<CatalogTool>,
    pub(crate) down: AtomicBool,
}

impl ToolCatalog for Catalog {
    fn all_tools<'a>(
        &'a self,
        _principal: &'a McpPrincipal,
        _scope: &'a RouteScope,
    ) -> BoxFuture<'a, Result<Vec<CatalogTool>, FeatureError>> {
        Box::pin(async move {
            if self.down.load(Ordering::SeqCst) {
                return Err(FeatureError::Catalog);
            }
            Ok(self.tools.clone())
        })
    }
}

/// The call pipeline: it records every request and answers with `content`, or refuses as
/// unauthorized while `refuse` is set.
pub(crate) struct Invoker {
    pub(crate) seen: Mutex<Vec<ToolCallRequest>>,
    pub(crate) content: Mutex<Value>,
    pub(crate) refuse: AtomicBool,
}

impl Invoker {
    pub(crate) fn answering(content: Value) -> Arc<Invoker> {
        Arc::new(Invoker {
            seen: Mutex::new(Vec::new()),
            content: Mutex::new(content),
            refuse: AtomicBool::new(false),
        })
    }
}

impl ToolInvoker for Invoker {
    fn invoke<'a>(
        &'a self,
        _principal: &'a McpPrincipal,
        _scope: &'a RouteScope,
        request: ToolCallRequest,
        _cancel: CancellationToken,
    ) -> BoxFuture<'a, Result<ToolCallOutcome, McpCallError>> {
        Box::pin(async move {
            self.seen.lock().unwrap().push(request);
            let server = McpServerId::new(Ulid::new());
            if self.refuse.load(Ordering::SeqCst) {
                return Err(McpCallError::Unauthorized {
                    server,
                    reauthorize: Reauthorize::Unstated,
                });
            }
            Ok(ToolCallOutcome {
                content: self.content.lock().unwrap().clone(),
                is_error: false,
                usage: ToolUsage {
                    server,
                    tool: McpToolId::new(Ulid::new()),
                    calls: 1,
                    cost: Money::ZERO,
                },
                diagnostics: None,
                stopped_by: None,
            })
        })
    }
}

pub(crate) fn proxy_ids() -> Arc<ProxyIds> {
    Arc::new(ProxyIds::new(vec![Zeroizing::new([5u8; 32])]).unwrap())
}

fn args(value: Value) -> Map<String, Value> {
    value.as_object().unwrap().clone()
}

fn text_of(result: &Value) -> &str {
    result["content"][0]["text"].as_str().unwrap()
}

async fn until(what: &str, mut done: impl FnMut() -> bool) {
    for _ in 0..500 {
        if done() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("timed out waiting for {what}");
}

// ----- tool search and proxy mode -----

#[test]
fn proxy_tools_are_search_schema_and_call_with_the_tool_id_required() {
    let tools = proxy_tools();
    let names: Vec<&str> = tools.iter().map(|tool| tool.name.as_str()).collect();
    assert_eq!(
        names,
        [PROXY_SEARCH_TOOL, PROXY_SCHEMA_TOOL, PROXY_CALL_TOOL]
    );
    assert_eq!(tools[0].input_schema["required"], json!(["query"]));
    assert_eq!(tools[0].input_schema["properties"]["limit"]["maximum"], 50);
    assert_eq!(tools[1].input_schema["required"], json!(["tool_id"]));
    assert_eq!(tools[2].input_schema["required"], json!(["tool_id"]));
    assert_eq!(
        tools[2].input_schema["properties"]["arguments"]["type"],
        "object"
    );
    assert!(tools.iter().all(|tool| !tool.read_only));
}

#[test]
fn a_query_token_inside_a_name_ranks_below_a_whole_name_token() {
    let server = McpServerId::new(Ulid::new());
    let tools = vec![
        catalog_tool(server, "forecaster", "Daily outlook"),
        catalog_tool(server, "fore-cast", "Daily outlook"),
        catalog_tool(server, "radar", "Daily outlook"),
    ];
    let ranked: Vec<&str> = keyword_rank(&tools, "fore", 10)
        .into_iter()
        .map(|tool| tool.name.as_str())
        .collect();
    assert_eq!(
        ranked,
        ["fore-cast", "forecaster"],
        "a whole token of the name scores above a substring of it, a miss is not listed"
    );
}

struct Registry(Result<Vec<RegistryHit>, RegistrySearchError>);

impl RegistrySearch for Registry {
    fn search<'a>(
        &'a self,
        _principal: &'a McpPrincipal,
        _query: &'a str,
        _top_k: usize,
    ) -> BoxFuture<'a, Result<Vec<RegistryHit>, RegistrySearchError>> {
        Box::pin(async move { self.0.clone() })
    }
}

fn search_over(tools: Vec<CatalogTool>) -> (ToolSearch<Catalog, Invoker>, Arc<Invoker>) {
    let invoker = Invoker::answering(json!({ "content": [] }));
    let catalog = Arc::new(Catalog {
        tools,
        down: AtomicBool::new(false),
    });
    (
        ToolSearch::new(catalog, Arc::clone(&invoker), proxy_ids()),
        invoker,
    )
}

#[tokio::test]
async fn virtual_calls_without_a_name_or_with_non_object_arguments_are_unknown_tools() {
    let server = McpServerId::new(Ulid::new());
    let (search, invoker) = search_over(vec![catalog_tool(server, "weather", "Forecast")]);
    let world = World::new();
    let mut caller = principal_of(&world.principal(), &[server]);
    caller.access.tool_search = TriState::On;
    let scope = RouteScope::Aggregate;
    for arguments in [
        json!({ "arguments": {} }),
        json!({ "name": "weather", "arguments": [1, 2] }),
    ] {
        let outcome = search
            .call(
                &caller,
                &scope,
                &args(arguments),
                None,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(matches!(outcome, VirtualCall::UnknownTool), "{outcome:?}");
    }
    let id = ProxyIds::new(vec![Zeroizing::new([5u8; 32])])
        .unwrap()
        .id_for(server, "weather");
    let outcome = search
        .proxy_call(
            &caller,
            &RouteScope::Proxy,
            &args(json!({ "tool_id": id, "arguments": "city=Oslo" })),
            None,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert!(matches!(outcome, VirtualCall::UnknownTool), "{outcome:?}");
    let missing = search
        .proxy_search(&caller, &RouteScope::Proxy, &args(json!({ "limit": 3 })))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(missing["isError"], true);
    assert_eq!(text_of(&missing), "query is required");
    assert!(
        invoker.seen.lock().unwrap().is_empty(),
        "nothing reached the pipeline"
    );
}

#[tokio::test]
async fn a_registry_search_names_only_configured_registries_and_reports_their_failure_as_a_tool_error()
 {
    let (search, _) = search_over(Vec::new());
    let search = search.with_registries(
        None,
        Some(Arc::new(Registry(Err(RegistrySearchError::Unavailable))) as Arc<dyn RegistrySearch>),
    );
    let world = World::new();
    let mut caller = principal_of(&world.principal(), &[]);
    caller.access.tool_search = TriState::On;
    let arguments = args(json!({ "query": "summaries" }));
    assert_eq!(
        search
            .registry_search(&caller, false, "mcp_tool_search", &arguments)
            .await,
        None,
        "a name that is no registry tool has no registry"
    );
    let failed = search
        .registry_search(&caller, false, SKILL_SEARCH_TOOL, &arguments)
        .await
        .unwrap();
    assert_eq!(failed["isError"], true);
    assert_eq!(text_of(&failed), "search is unavailable");
}

// ----- error tables -----

#[test]
fn sampling_elicitation_and_feature_errors_map_to_their_json_rpc_codes() {
    for (error, code) in [
        (SamplingError::MethodNotFound, -32601),
        (SamplingError::NoAuthenticatedCaller, -32001),
        (SamplingError::InvalidParams("messages"), -32602),
        (SamplingError::NoModel, -32000),
        (SamplingError::Refused(AdmissionFailure::Forbidden), -32000),
        (SamplingError::Timeout, -32000),
        (SamplingError::Model, -32603),
        (SamplingError::UnreadableReply, -32603),
        (SamplingError::Cancelled, -32800),
        (
            SamplingError::Client {
                code: -7,
                message: "no".to_owned(),
            },
            -7,
        ),
    ] {
        assert_eq!(error.rpc_code(), code, "{error:?}");
    }
    assert_eq!(
        SamplingError::Refused(AdmissionFailure::Forbidden).admission_status(),
        Some(403)
    );
    assert_eq!(SamplingError::Model.admission_status(), None);
    assert_eq!(
        SamplingError::from_cause(&"inference pipeline down"),
        SamplingError::Model
    );
    for (error, code) in [
        (ElicitationError::NotAllowed, -32601),
        (ElicitationError::UnsupportedMode, -32602),
        (ElicitationError::Disconnected, -32000),
        (ElicitationError::Timeout, -32000),
        (
            ElicitationError::Client {
                code: 12,
                message: "user closed".to_owned(),
            },
            12,
        ),
    ] {
        assert_eq!(error.rpc_code(), code, "{error:?}");
    }
    assert_eq!(FeatureError::from_cause(&"redis down"), FeatureError::Store);
    assert_eq!(
        FeatureError::from(CatalogError::UnknownScope),
        FeatureError::Catalog
    );
}

// ----- sampling conversion -----

fn sampling(messages: Value) -> Value {
    json!({ "messages": messages, "maxTokens": 20 })
}

#[test]
fn sampling_content_outside_the_conversion_table_is_refused_with_its_field() {
    for (messages, field) in [
        (json!([{ "role": "user", "content": "plain" }]), "content"),
        (
            json!([{ "role": "user", "content": { "type": "image", "data": "AAAA" } }]),
            "image",
        ),
        (
            json!([{ "role": "user", "content": { "type": "audio", "data": "AAAA", "mimeType": "video/mp4" } }]),
            "audio",
        ),
        (
            json!([{ "role": "user", "content": { "type": "tool_result", "toolUseId": "t1",
                "content": [{ "type": "image", "data": "AAAA", "mimeType": "image/png" }] } }]),
            "tool_result_content",
        ),
        (
            json!([{ "role": "assistant", "content": { "type": "tool_use", "name": "lookup" } }]),
            "tool_use",
        ),
        (
            json!([{ "role": "assistant", "content": { "type": "image", "data": "AAAA" } }]),
            "content_type",
        ),
        (
            json!([{ "role": "system", "content": { "type": "text", "text": "x" } }]),
            "role",
        ),
    ] {
        assert_eq!(
            sampling_to_chat(&sampling(messages.clone()), "m"),
            Err(SamplingError::InvalidParams(field)),
            "{messages}"
        );
    }
}

#[test]
fn sampling_audio_becomes_input_audio_with_the_mime_subtype_as_format() {
    let chat = sampling_to_chat(
        &sampling(json!([{ "role": "user", "content": [
            { "type": "audio", "data": "UklGRg", "mimeType": "audio/wav" },
        ] }])),
        "m",
    )
    .unwrap();
    assert_eq!(
        chat["messages"][0],
        json!({ "role": "user", "content": [
            { "type": "input_audio", "input_audio": { "data": "UklGRg", "format": "wav" } },
        ] })
    );
}

#[test]
fn a_chat_reply_maps_finish_reasons_refusals_and_empty_arguments() {
    let reply = |finish: &str, message: Value| json!({ "model": "m", "choices": [{ "finish_reason": finish, "message": message }] });
    let length = chat_to_sampling(&reply(
        "length",
        json!({ "role": "assistant", "content": "cut" }),
    ))
    .unwrap();
    assert_eq!(length["stopReason"], "maxTokens");
    let filtered = chat_to_sampling(&reply(
        "content_filter",
        json!({ "role": "assistant", "content": "", "refusal": "I cannot help" }),
    ))
    .unwrap();
    assert_eq!(filtered["stopReason"], "content_filter");
    assert_eq!(
        filtered["content"],
        json!({ "type": "text", "text": "I cannot help" })
    );
    let bare = chat_to_sampling(&reply(
        "tool_calls",
        json!({ "role": "assistant", "tool_calls": [
            { "id": "c1", "type": "function", "function": { "name": "ping", "arguments": "" } },
        ] }),
    ))
    .unwrap();
    assert_eq!(
        bare["content"],
        json!({ "type": "tool_use", "id": "c1", "name": "ping", "input": {} })
    );
    for message in [
        json!({ "role": "assistant", "tool_calls": [
            { "id": "c1", "type": "function", "function": { "arguments": "{}" } },
        ] }),
        json!({ "role": "assistant", "tool_calls": [
            { "id": "c1", "type": "function", "function": { "name": "ping", "arguments": "[1]" } },
        ] }),
        json!({ "role": "assistant", "content": "" }),
    ] {
        assert_eq!(
            chat_to_sampling(&reply("stop", message.clone())),
            Err(SamplingError::UnreadableReply),
            "{message}"
        );
    }
}

#[test]
fn weights_over_equal_candidates_or_no_priced_candidate_fall_back_in_order() {
    let candidate = |name: &str, cost: Option<f64>| ModelCandidate {
        name: name.to_owned(),
        cost_per_mtok: cost,
        max_output_tokens: Some(1_000),
    };
    let one = [candidate("only", Some(3.0)), candidate("free", None)];
    let cheap = json!({ "costPriority": 1.0, "intelligencePriority": 1.0 });
    assert_eq!(
        resolve_model(Some(&cheap), &one, None).as_deref(),
        Some("only"),
        "a single priced model scores the neutral middle and still wins"
    );
    let unpriced = [candidate("free", None)];
    let fast = json!({ "speedPriority": 1.0 });
    assert_eq!(
        resolve_model(Some(&fast), &unpriced, Some("free")).as_deref(),
        Some("free"),
        "weights choose no unpriced model, so the default applies"
    );
}

// ----- the sampling models of the caller's listing -----

enum Listed {
    Models(Vec<Model>),
    Unknown,
    Down,
}

struct Listing(Listed);

impl ModelListing for Listing {
    fn list<'a>(
        &'a self,
        _p: &'a Principal,
        _expand: bool,
    ) -> BoxFuture<'a, Result<ModelList, AppError>> {
        Box::pin(async move {
            match &self.0 {
                Listed::Models(data) => Ok(ModelList {
                    object: "list",
                    data: data.clone(),
                }),
                Listed::Unknown => Err(AppError::NotFound),
                Listed::Down => Err(AppError::Auth(AuthError::Unavailable)),
            }
        })
    }

    fn get<'a>(
        &'a self,
        _p: &'a Principal,
        _id: &'a str,
        _expand: bool,
    ) -> BoxFuture<'a, Result<Model, AppError>> {
        Box::pin(async { Err(AppError::ModelNotFound) })
    }
}

fn listed_model(
    id: &str,
    mode: Option<&str>,
    prices: Option<(Decimal, Decimal)>,
    max_output: Option<u64>,
) -> Model {
    Model {
        id: id.to_owned(),
        object: "model",
        created: 0,
        owned_by: "litellm",
        x_litellm: XLitellm {
            mode: mode.map(str::to_owned),
            supported_endpoints: Vec::new(),
            max_input_tokens: None,
            max_output_tokens: max_output,
            input_cost_per_mtok: prices.map(|(input, _)| input),
            output_cost_per_mtok: prices.map(|(_, output)| output),
            capabilities: Vec::new(),
            unsupported_capabilities: Vec::new(),
        },
        model_info: None,
    }
}

#[tokio::test]
async fn listed_sampling_models_are_the_chat_models_of_the_callers_listing_with_summed_prices() {
    let mut world = World::new();
    let global = world.group("global-chat", RoutingPolicy::default());
    let own = world.private_group(None, "own-chat");
    let handle = world.publish().await;
    let caller = principal_of(&world.principal(), &[]);
    let listing = Listing(Listed::Models(vec![
        listed_model(
            "priced",
            Some("chat"),
            Some((Decimal::new(25, 1), Decimal::from(10))),
            Some(4_096),
        ),
        listed_model("embedder", Some("embedding"), None, None),
        listed_model("unmoded", None, None, None),
    ]));
    let models = ListedSamplingModels::new(Arc::new(listing), handle.clone());
    assert_eq!(
        models.candidates(&caller).await.unwrap(),
        vec![
            ModelCandidate {
                name: "priced".to_owned(),
                cost_per_mtok: Some(12.5),
                max_output_tokens: Some(4_096),
            },
            ModelCandidate {
                name: "unmoded".to_owned(),
                cost_per_mtok: None,
                max_output_tokens: None,
            },
        ],
        "an embedding model is no sampling candidate; a model without a price has none"
    );
    assert_eq!(
        models.group_name(&caller, global).await.as_deref(),
        Some("global-chat")
    );
    assert_eq!(
        models.group_name(&caller, own).await.as_deref(),
        Some("own-chat")
    );
    assert_eq!(
        models
            .group_name(&caller, ModelGroupId::new(Ulid::new()))
            .await,
        None
    );
    let unknown = ListedSamplingModels::new(Arc::new(Listing(Listed::Unknown)), handle.clone());
    assert_eq!(
        unknown.candidates(&caller).await,
        Err(SamplingError::NoModel),
        "a listing the caller is refused is no model, not a gateway fault"
    );
    let down = ListedSamplingModels::new(Arc::new(Listing(Listed::Down)), handle);
    assert_eq!(down.candidates(&caller).await, Err(SamplingError::Model));
}

// ----- fakes of the subscription ports -----

/// The subscription set of the session records, behind the store port.
#[derive(Default)]
struct Store {
    held: Mutex<BTreeSet<(String, McpServerId, String)>>,
    fail_list: AtomicBool,
    fail_add: AtomicBool,
    fail_remove: AtomicBool,
}

impl Store {
    fn rows(&self) -> Vec<(String, McpServerId, String)> {
        self.held.lock().unwrap().iter().cloned().collect()
    }

    fn put(&self, sid: &str, server: McpServerId, uri: &str) {
        self.held
            .lock()
            .unwrap()
            .insert((sid.to_owned(), server, uri.to_owned()));
    }
}

impl McpSubscriptions for Store {
    async fn add(
        &self,
        sid: &SessionId,
        server: McpServerId,
        uri: &str,
    ) -> Result<(), McpStoreError> {
        if self.fail_add.load(Ordering::SeqCst) {
            return Err(McpStoreError::Unavailable);
        }
        self.put(sid.as_str(), server, uri);
        Ok(())
    }

    async fn remove(
        &self,
        sid: &SessionId,
        server: McpServerId,
        uri: &str,
    ) -> Result<(), McpStoreError> {
        if self.fail_remove.load(Ordering::SeqCst) {
            return Err(McpStoreError::Timeout);
        }
        self.held
            .lock()
            .unwrap()
            .remove(&(sid.as_str().to_owned(), server, uri.to_owned()));
        Ok(())
    }

    async fn list(&self, sid: &SessionId) -> Result<Vec<(McpServerId, String)>, McpStoreError> {
        if self.fail_list.load(Ordering::SeqCst) {
            return Err(McpStoreError::Unavailable);
        }
        Ok(self
            .held
            .lock()
            .unwrap()
            .iter()
            .filter(|(held, _, _)| held == sid.as_str())
            .map(|(_, server, uri)| (*server, uri.clone()))
            .collect())
    }
}

struct Permit(Arc<AtomicUsize>);

impl Drop for Permit {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Grants a permit per listen, except at the server it refuses.
#[derive(Default)]
struct Admission {
    live: Arc<AtomicUsize>,
    refuse: Mutex<Option<McpServerId>>,
}

impl ListenAdmission for Admission {
    fn admit<'a>(
        &'a self,
        _principal: &'a McpPrincipal,
        server: McpServerId,
    ) -> BoxFuture<'a, Result<ListenPermit, AdmissionFailure>> {
        Box::pin(async move {
            if *self.refuse.lock().unwrap() == Some(server) {
                return Err(AdmissionFailure::Forbidden);
            }
            self.live.fetch_add(1, Ordering::SeqCst);
            Ok(Box::new(Permit(Arc::clone(&self.live))) as ListenPermit)
        })
    }
}

/// Listens upstream, except at the server it fails.
#[derive(Default)]
struct Upstream {
    seen: Mutex<Vec<(McpServerId, String)>>,
    fail: Mutex<Option<McpServerId>>,
}

impl UpstreamListen for Upstream {
    fn listen<'a>(
        &'a self,
        _principal: &'a McpPrincipal,
        server: McpServerId,
        uri: &'a str,
    ) -> BoxFuture<'a, Result<(), FeatureError>> {
        Box::pin(async move {
            if *self.fail.lock().unwrap() == Some(server) {
                return Err(FeatureError::Store);
            }
            self.seen.lock().unwrap().push((server, uri.to_owned()));
            Ok(())
        })
    }
}

/// A downstream session: who it is now, what it was told, and an error its pushes may fail with.
struct Session {
    principal: Mutex<Option<McpPrincipal>>,
    notices: Mutex<Vec<(String, Value)>>,
    failure: Mutex<Option<PeerError>>,
}

impl Session {
    fn new(principal: Option<McpPrincipal>) -> Arc<Session> {
        Arc::new(Session {
            principal: Mutex::new(principal),
            notices: Mutex::new(Vec::new()),
            failure: Mutex::new(None),
        })
    }

    fn methods(&self) -> Vec<String> {
        self.notices
            .lock()
            .unwrap()
            .iter()
            .map(|(method, _)| method.clone())
            .collect()
    }
}

impl SessionSubscriber for Session {
    fn current<'a>(&'a self) -> BoxFuture<'a, Option<McpPrincipal>> {
        Box::pin(async move { self.principal.lock().unwrap().clone() })
    }

    fn notify<'a>(
        &'a self,
        method: &'a str,
        params: Value,
    ) -> BoxFuture<'a, Result<(), PeerError>> {
        Box::pin(async move {
            self.notices
                .lock()
                .unwrap()
                .push((method.to_owned(), params));
            match self.failure.lock().unwrap().clone() {
                Some(error) => Err(error),
                None => Ok(()),
            }
        })
    }
}

/// A downstream client: its capabilities, the answer to its requests, and a notify failure.
struct Peer {
    caps: ClientCaps,
    answer: Result<Value, PeerError>,
    notify_failure: Option<PeerError>,
    requests: Mutex<Vec<String>>,
    notices: Mutex<Vec<(String, Value)>>,
}

impl Peer {
    fn new(caps: ClientCaps, answer: Result<Value, PeerError>) -> Arc<Peer> {
        Arc::new(Peer {
            caps,
            answer,
            notify_failure: None,
            requests: Mutex::new(Vec::new()),
            notices: Mutex::new(Vec::new()),
        })
    }

    fn notices(&self) -> Vec<(String, Value)> {
        self.notices.lock().unwrap().clone()
    }
}

impl DownstreamPeer for Peer {
    fn caps(&self) -> ClientCaps {
        self.caps
    }

    fn request<'a>(
        &'a self,
        method: &'a str,
        _params: Value,
        _timeout: Duration,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Value, PeerError>> {
        Box::pin(async move {
            self.requests.lock().unwrap().push(method.to_owned());
            self.answer.clone()
        })
    }

    fn notify<'a>(
        &'a self,
        method: &'a str,
        params: Value,
    ) -> BoxFuture<'a, Result<(), PeerError>> {
        Box::pin(async move {
            self.notices
                .lock()
                .unwrap()
                .push((method.to_owned(), params));
            match &self.notify_failure {
                Some(error) => Err(error.clone()),
                None => Ok(()),
            }
        })
    }
}

/// The catalog side of `list_changed`.
#[derive(Default)]
struct Sink(Mutex<Vec<McpServerId>>);

impl ListChangedSink for Sink {
    fn list_changed(&self, server: McpServerId) {
        self.0.lock().unwrap().push(server);
    }
}

/// The upstream side of `logging/setLevel`; the server in `fail` refuses it.
#[derive(Default)]
struct LevelLog {
    set: Mutex<Vec<(McpServerId, String)>>,
    fail: Mutex<Option<McpServerId>>,
}

impl LevelLog {
    fn levels(&self) -> BTreeSet<(McpServerId, String)> {
        self.set.lock().unwrap().iter().cloned().collect()
    }
}

impl UpstreamLogging for LevelLog {
    fn set_level<'a>(
        &'a self,
        _principal: &'a McpPrincipal,
        server: McpServerId,
        level: &'a str,
    ) -> BoxFuture<'a, Result<(), FeatureError>> {
        Box::pin(async move {
            if *self.fail.lock().unwrap() == Some(server) {
                return Err(FeatureError::Store);
            }
            self.set.lock().unwrap().push((server, level.to_owned()));
            Ok(())
        })
    }
}

/// The server each resource uri belongs to, as a listing would show it.
struct Resolver(BTreeMap<String, McpServerId>);

impl ResourceServers for Resolver {
    fn server_of<'a>(
        &'a self,
        _principal: &'a McpPrincipal,
        _scope: &'a RouteScope,
        uri: &'a str,
    ) -> BoxFuture<'a, Option<McpServerId>> {
        Box::pin(async move { self.0.get(uri).copied() })
    }
}

type Manager = SubscriptionManager<PortSubscriptions<Store>, Admission, Upstream>;

struct Subs {
    store: Arc<Store>,
    admission: Arc<Admission>,
    upstream: Arc<Upstream>,
    manager: Arc<Manager>,
}

fn subs() -> Subs {
    let store = Arc::new(Store::default());
    let admission = Arc::new(Admission::default());
    let upstream = Arc::new(Upstream::default());
    let manager = Arc::new(SubscriptionManager::new(
        Arc::new(PortSubscriptions(Arc::clone(&store))),
        Arc::clone(&admission),
        Arc::clone(&upstream),
    ));
    Subs {
        store,
        admission,
        upstream,
        manager,
    }
}

fn sid(name: &str) -> SessionId {
    SessionId::new(name).unwrap()
}

fn reaching(servers: &[McpServerId]) -> McpPrincipal {
    principal_of(&World::new().principal(), servers)
}

fn server() -> McpServerId {
    McpServerId::new(Ulid::new())
}

// ----- the subscription manager's failure paths -----

#[tokio::test]
async fn a_subscription_is_refused_for_a_long_uri_a_full_session_or_a_failing_store_upstream_or_admission()
 {
    let s = subs();
    let a = server();
    let session = Session::new(Some(reaching(&[a])));
    let subscribe = |uri: String| {
        let manager = Arc::clone(&s.manager);
        let session = Arc::clone(&session) as Arc<dyn SessionSubscriber>;
        async move { manager.subscribe(&sid("s1"), session, a, &uri).await }
    };
    assert_eq!(
        subscribe("r".repeat(2_049)).await,
        Err(SubscribeError::InvalidUri)
    );

    s.store.fail_list.store(true, Ordering::SeqCst);
    assert_eq!(
        subscribe("res://a".to_owned()).await,
        Err(SubscribeError::Unavailable)
    );
    s.store.fail_list.store(false, Ordering::SeqCst);

    for i in 0..100 {
        s.store.put("s1", a, &format!("res://held/{i}"));
    }
    assert_eq!(
        subscribe("res://one-more".to_owned()).await,
        Err(SubscribeError::TooMany)
    );
    s.store.held.lock().unwrap().clear();

    *s.upstream.fail.lock().unwrap() = Some(a);
    assert_eq!(
        subscribe("res://a".to_owned()).await,
        Err(SubscribeError::Unavailable)
    );
    assert_eq!(
        s.manager.held_permits(),
        0,
        "a listen that failed upstream gives its permit back"
    );
    *s.upstream.fail.lock().unwrap() = None;

    s.store.fail_add.store(true, Ordering::SeqCst);
    assert_eq!(
        subscribe("res://a".to_owned()).await,
        Err(SubscribeError::Unavailable)
    );
    assert_eq!(s.admission.live.load(Ordering::SeqCst), 0);
    s.store.fail_add.store(false, Ordering::SeqCst);

    *s.admission.refuse.lock().unwrap() = Some(a);
    assert_eq!(
        subscribe("res://a".to_owned()).await,
        Err(SubscribeError::Refused(AdmissionFailure::Forbidden))
    );
    assert!(s.store.rows().is_empty());
}

#[tokio::test]
async fn an_unsubscribe_whose_store_cannot_list_keeps_the_permit() {
    let s = subs();
    let a = server();
    let session = Session::new(Some(reaching(&[a])));
    s.manager
        .subscribe(&sid("s1"), session, a, "res://a")
        .await
        .unwrap();
    s.store.fail_list.store(true, Ordering::SeqCst);
    s.manager
        .unsubscribe(&sid("s1"), a, "res://a")
        .await
        .unwrap();
    assert!(s.store.rows().is_empty(), "the row itself is removed");
    assert_eq!(
        s.manager.held_permits(),
        1,
        "a store that cannot list keeps the listen and its permit"
    );
    s.store.fail_remove.store(true, Ordering::SeqCst);
    assert_eq!(
        s.manager.unsubscribe(&sid("s1"), a, "res://a").await,
        Err(FeatureError::Store)
    );
}

#[tokio::test]
async fn updates_closes_and_revokes_survive_failing_pushes_and_stores() {
    let s = subs();
    let a = server();
    let session = Session::new(Some(reaching(&[a])));
    s.manager
        .subscribe(
            &sid("s1"),
            Arc::clone(&session) as Arc<dyn SessionSubscriber>,
            a,
            "res://a",
        )
        .await
        .unwrap();
    *session.failure.lock().unwrap() = Some(PeerError::Disconnected);
    s.manager.resource_updated(a, "res://a").await;
    assert_eq!(
        session.methods(),
        [RESOURCE_UPDATED],
        "the push was tried while the caller still reaches the server"
    );
    assert_eq!(s.manager.held_permits(), 1, "a failed push closes nothing");

    // The caller lost access, and the store cannot remove: the listen still closes.
    *session.principal.lock().unwrap() = None;
    s.store.fail_remove.store(true, Ordering::SeqCst);
    s.manager.resource_updated(a, "res://a").await;
    assert_eq!(session.methods(), [RESOURCE_UPDATED, MESSAGE_NOTIFICATION]);
    assert_eq!(s.manager.held_permits(), 0);
    assert_eq!(
        s.store.rows(),
        [("s1".to_owned(), a, "res://a".to_owned())],
        "the stored row stays until the session expires"
    );
    s.store.fail_remove.store(false, Ordering::SeqCst);

    // A revoke whose store cannot list still closes the listen and tells the session.
    let other = Session::new(Some(reaching(&[a])));
    s.manager
        .subscribe(
            &sid("s2"),
            Arc::clone(&other) as Arc<dyn SessionSubscriber>,
            a,
            "res://b",
        )
        .await
        .unwrap();
    assert_eq!(s.manager.held_permits(), 1);
    s.store.fail_list.store(true, Ordering::SeqCst);
    s.manager.revoke(&sid("s2")).await;
    assert_eq!(s.manager.held_permits(), 0);
    assert_eq!(other.methods(), [MESSAGE_NOTIFICATION]);
}

#[tokio::test]
async fn forget_removes_the_stored_set_and_tolerates_a_failing_store() {
    let s = subs();
    let a = server();
    s.store.put("s1", a, "res://a");
    s.store.put("s1", a, "res://b");
    s.store.put("s2", a, "res://c");
    s.store.fail_list.store(true, Ordering::SeqCst);
    s.manager.forget(&sid("s1")).await;
    assert_eq!(s.store.rows().len(), 3, "nothing listed, nothing removed");
    s.store.fail_list.store(false, Ordering::SeqCst);
    s.store.fail_remove.store(true, Ordering::SeqCst);
    s.manager.forget(&sid("s1")).await;
    assert_eq!(s.store.rows().len(), 3, "a failed removal keeps the row");
    s.store.fail_remove.store(false, Ordering::SeqCst);
    s.manager.forget(&sid("s1")).await;
    assert_eq!(s.store.rows(), [("s2".to_owned(), a, "res://c".to_owned())]);
}

#[tokio::test]
async fn adopting_a_stream_listens_again_where_the_caller_still_reaches_and_closes_the_rest() {
    let s = subs();
    let (kept, lost, refused, broken) = (server(), server(), server(), server());
    let session = Session::new(Some(reaching(&[kept, refused, broken])));
    let key = sid("s1");
    let adopt = || {
        s.manager
            .adopt(&key, Arc::clone(&session) as Arc<dyn SessionSubscriber>)
    };
    s.store.put("s1", kept, "res://kept/1");
    s.store.put("s1", kept, "res://kept/2");
    s.store.put("s1", lost, "res://lost/1");
    s.store.put("s1", lost, "res://lost/2");
    s.store.put("s1", refused, "res://refused");
    s.store.put("s1", broken, "res://broken");

    s.store.fail_list.store(true, Ordering::SeqCst);
    adopt().await;
    assert_eq!(
        s.manager.held_permits(),
        0,
        "a store that cannot list adopts nothing"
    );
    s.store.fail_list.store(false, Ordering::SeqCst);

    *session.principal.lock().unwrap() = None;
    adopt().await;
    assert_eq!(
        s.manager.held_permits(),
        0,
        "a session that is gone adopts nothing"
    );
    *session.principal.lock().unwrap() = Some(reaching(&[kept, refused, broken]));

    *s.admission.refuse.lock().unwrap() = Some(refused);
    *s.upstream.fail.lock().unwrap() = Some(broken);
    adopt().await;
    let mut listened = s.upstream.seen.lock().unwrap().clone();
    listened.sort();
    assert_eq!(
        listened,
        [
            (kept, "res://kept/1".to_owned()),
            (kept, "res://kept/2".to_owned())
        ]
    );
    assert_eq!(
        s.manager.held_permits(),
        2,
        "one permit for the kept server and one for the server whose listen failed upstream"
    );
    assert!(
        s.store.rows().iter().all(|(_, server, _)| *server != lost),
        "the subscriptions of a server the caller lost are closed"
    );
    assert_eq!(
        session.methods(),
        [MESSAGE_NOTIFICATION],
        "one close notice for the lost server"
    );
}

#[tokio::test]
async fn the_held_server_of_a_uri_is_the_one_server_that_holds_it() {
    let s = subs();
    let (a, b) = (server(), server());
    s.store.put("s1", a, "res://shared");
    s.store.put("s1", b, "res://shared");
    s.store.put("s1", a, "res://own");
    assert_eq!(
        s.manager.held_server(&sid("s1"), "res://own").await,
        Some(a)
    );
    assert_eq!(
        s.manager.held_server(&sid("s1"), "res://shared").await,
        None,
        "two servers hold it"
    );
    assert_eq!(s.manager.held_server(&sid("s1"), "res://none").await, None);
    s.store.fail_list.store(true, Ordering::SeqCst);
    assert_eq!(s.manager.held_server(&sid("s1"), "res://own").await, None);
}

#[tokio::test]
async fn list_changed_drops_a_disconnected_session_and_keeps_one_that_failed_otherwise() {
    let a = server();
    let sink = Arc::new(Sink::default());
    let router = ListChangedRouter::new(Arc::clone(&sink));
    let gone = Session::new(Some(reaching(&[a])));
    *gone.failure.lock().unwrap() = Some(PeerError::Disconnected);
    let slow = Session::new(Some(reaching(&[a])));
    *slow.failure.lock().unwrap() = Some(PeerError::Timeout);
    router.register(sid("gone"), Arc::clone(&gone) as Arc<dyn SessionSubscriber>);
    router.register(sid("slow"), Arc::clone(&slow) as Arc<dyn SessionSubscriber>);
    router
        .list_changed(a, "notifications/tools/list_changed")
        .await;
    assert_eq!(*sink.0.lock().unwrap(), [a]);
    assert_eq!(gone.methods(), ["notifications/tools/list_changed"]);
    assert_eq!(slow.methods(), ["notifications/tools/list_changed"]);
    assert_eq!(
        router.sessions().len(),
        1,
        "only the disconnected session is forgotten"
    );
}

#[tokio::test]
async fn logging_keeps_going_past_a_failing_upstream_and_a_failing_session() {
    let (a, b) = (server(), server());
    let levels = Arc::new(LevelLog::default());
    *levels.fail.lock().unwrap() = Some(b);
    let relay = LoggingRelay::new(Arc::clone(&levels));
    let set = relay
        .set_level(&reaching(&[a, b]), &[a, b], "notice")
        .await
        .unwrap();
    assert_eq!(set, [a], "the server that refused is not reported as set");
    assert_eq!(
        relay.set_level(&reaching(&[a]), &[a], "verbose").await,
        Err(LoggingError::InvalidLevel)
    );
    let failing = Session::new(Some(reaching(&[a])));
    *failing.failure.lock().unwrap() = Some(PeerError::Disconnected);
    let fine = Session::new(Some(reaching(&[a])));
    let params = json!({ "level": "error", "data": "disk full" });
    relay
        .forward(
            a,
            &params,
            &[
                Arc::clone(&failing) as Arc<dyn SessionSubscriber>,
                Arc::clone(&fine) as Arc<dyn SessionSubscriber>,
            ],
        )
        .await;
    assert_eq!(failing.methods(), [MESSAGE_NOTIFICATION]);
    assert_eq!(
        *fine.notices.lock().unwrap(),
        [(MESSAGE_NOTIFICATION.to_owned(), params)]
    );
}

#[tokio::test]
async fn notice_targets_route_list_changed_updates_and_logs_and_a_session_end_closes_everything() {
    let s = subs();
    let a = server();
    let session = Session::new(Some(reaching(&[a])));
    s.manager
        .subscribe(
            &sid("s1"),
            Arc::clone(&session) as Arc<dyn SessionSubscriber>,
            a,
            "res://a",
        )
        .await
        .unwrap();
    let sink = Arc::new(Sink::default());
    let changes = Arc::new(ListChangedRouter::new(Arc::clone(&sink)));
    changes.register(
        sid("s1"),
        Arc::clone(&session) as Arc<dyn SessionSubscriber>,
    );
    let logging = Arc::new(LoggingRelay::new(Arc::new(LevelLog::default())));
    let notices = SessionNotices::new(
        vec![Arc::clone(&s.manager) as Arc<dyn ResourceUpdates>],
        Arc::clone(&changes),
        logging,
    );
    notices
        .list_changed(a, "notifications/prompts/list_changed")
        .await;
    notices.resource_updated(a, "res://a".to_owned()).await;
    notices
        .log(a, json!({ "level": "info", "data": "started" }))
        .await;
    assert_eq!(*sink.0.lock().unwrap(), [a]);
    assert_eq!(
        *session.notices.lock().unwrap(),
        [
            ("notifications/prompts/list_changed".to_owned(), json!({})),
            (RESOURCE_UPDATED.to_owned(), json!({ "uri": "res://a" })),
            (
                MESSAGE_NOTIFICATION.to_owned(),
                json!({ "level": "info", "data": "started" })
            ),
        ]
    );

    let cleanup = SessionCleanup::new(Arc::clone(&s.manager), Arc::clone(&changes));
    cleanup.session_ended("").await;
    assert_eq!(s.manager.held_permits(), 1, "an empty id is no session");
    assert_eq!(changes.sessions().len(), 1);
    cleanup.session_ended("s1").await;
    assert_eq!(s.manager.held_permits(), 0);
    assert!(changes.sessions().is_empty());
    assert!(s.store.rows().is_empty());
    assert_eq!(
        session.methods().last().map(String::as_str),
        Some(MESSAGE_NOTIFICATION)
    );
}

// ----- the notice router -----

#[derive(Default)]
struct Targets(Mutex<Vec<(McpServerId, String)>>);

impl Targets {
    fn events(&self) -> BTreeSet<(McpServerId, String)> {
        self.0.lock().unwrap().iter().cloned().collect()
    }
}

impl NoticeTargets for Targets {
    fn list_changed<'a>(&'a self, server: McpServerId, method: &'static str) -> BoxFuture<'a, ()> {
        Box::pin(async move { self.0.lock().unwrap().push((server, method.to_owned())) })
    }

    fn resource_updated<'a>(&'a self, server: McpServerId, uri: String) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            self.0
                .lock()
                .unwrap()
                .push((server, format!("updated {uri}")))
        })
    }

    fn log<'a>(&'a self, server: McpServerId, params: Value) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            self.0
                .lock()
                .unwrap()
                .push((server, format!("log {params}")))
        })
    }
}

#[tokio::test]
async fn the_notice_router_maps_configured_servers_to_their_targets_once_bound() {
    let mut world = World::new();
    let alpha = server_row("alpha", None);
    let beta = server_row("beta", Some(world.org));
    world.mcp_global.servers = vec![alpha.clone()];
    world.mcp_org.servers = vec![beta.clone()];
    let router = NoticeRouter::new(world.publish().await);
    let global = UpstreamServerRef {
        owner_org: None,
        name: "alpha".to_owned(),
    };
    router.notice(&global, UpstreamNotice::ToolsListChanged, json!({}));

    let targets = Arc::new(Targets::default());
    let late = Arc::new(Targets::default());
    router.bind(Arc::clone(&targets) as Arc<dyn NoticeTargets>);
    router.bind(Arc::clone(&late) as Arc<dyn NoticeTargets>);
    for (kind, params) in [
        (UpstreamNotice::ToolsListChanged, json!({})),
        (UpstreamNotice::PromptsListChanged, json!({})),
        (UpstreamNotice::ResourcesListChanged, json!({})),
        (UpstreamNotice::ResourceUpdated, json!({ "uri": "res://a" })),
        (UpstreamNotice::ResourceUpdated, json!({})),
        (UpstreamNotice::Message, json!({ "level": "info" })),
        (UpstreamNotice::Progress, json!({ "progressToken": "t" })),
    ] {
        router.notice(&global, kind, params);
    }
    let owned = UpstreamServerRef {
        owner_org: Some(world.org),
        name: "beta".to_owned(),
    };
    router.notice(&owned, UpstreamNotice::ToolsListChanged, json!({}));
    for unknown in [
        UpstreamServerRef {
            owner_org: None,
            name: "missing".to_owned(),
        },
        UpstreamServerRef {
            owner_org: Some(OrgId::new(Ulid::new())),
            name: "beta".to_owned(),
        },
    ] {
        router.notice(&unknown, UpstreamNotice::ToolsListChanged, json!({}));
    }
    until("six routed notices", || {
        targets.0.lock().unwrap().len() >= 6
    })
    .await;
    tokio::time::sleep(Duration::from_millis(50)).await; // scenario sleep: a misrouted notice lands here
    assert_eq!(
        targets.events(),
        BTreeSet::from([
            (alpha.id, "notifications/tools/list_changed".to_owned()),
            (alpha.id, "notifications/prompts/list_changed".to_owned()),
            (alpha.id, "notifications/resources/list_changed".to_owned()),
            (alpha.id, "updated res://a".to_owned()),
            (alpha.id, format!("log {}", json!({ "level": "info" }))),
            (beta.id, "notifications/tools/list_changed".to_owned()),
        ]),
        "a notice before the bind, of an unknown server, without a uri or of progress is dropped"
    );
    assert!(late.events().is_empty(), "the first bind stays");
}

// ----- the per-call handler of upstream requests -----

struct OneModel;

impl SamplingModels for OneModel {
    fn candidates<'a>(
        &'a self,
        _principal: &'a McpPrincipal,
    ) -> BoxFuture<'a, Result<Vec<ModelCandidate>, SamplingError>> {
        Box::pin(async {
            Ok(vec![ModelCandidate {
                name: "small".to_owned(),
                cost_per_mtok: Some(1.0),
                max_output_tokens: Some(100),
            }])
        })
    }

    fn group_name<'a>(
        &'a self,
        _principal: &'a McpPrincipal,
        _group: ModelGroupId,
    ) -> BoxFuture<'a, Option<String>> {
        Box::pin(async { None })
    }
}

/// The inference pipeline of a sampling call: it answers with the model it was asked for.
struct EchoChat;

impl SamplingChat for EchoChat {
    fn chat<'a>(
        &'a self,
        call: SamplingChatCall<'a>,
    ) -> BoxFuture<'a, Result<Value, SamplingError>> {
        Box::pin(async move {
            let model = call.request["model"].clone();
            Ok(json!({
                "model": model,
                "choices": [{ "finish_reason": "stop",
                              "message": { "role": "assistant", "content": "sampled" } }],
            }))
        })
    }
}

fn session_caller(session: &str) -> McpPrincipal {
    let mut caller = reaching(&[]);
    caller.headers.insert(
        HeaderName::from_static("mcp-session-id"),
        HeaderValue::from_str(session).unwrap(),
    );
    caller
}

fn upstream_call(session: &str, progress: &Arc<ProgressMap>) -> UpstreamCall {
    UpstreamCall {
        principal: session_caller(session),
        features: ServerFeatures {
            allow_sampling: true,
            allow_elicitation: true,
            ..ServerFeatures::default()
        },
        parent: RequestId::from_ulid(Ulid::new()),
        cancel: CancellationToken::new(),
        deadline: Instant::now() + Duration::from_secs(30),
        progress: Some(Arc::clone(progress)),
    }
}

#[tokio::test]
async fn a_call_handler_answers_for_its_own_session_peer_and_maps_peer_failures_to_rpc_errors() {
    let peers = Arc::new(PeerRegistry::default());
    assert_eq!(format!("{peers:?}"), "PeerRegistry(..)");
    let chat: Arc<dyn SamplingChat> = Arc::new(EchoChat);
    let services = CallServices::new(
        Arc::new(SamplingService::new(
            Arc::new(OneModel),
            Arc::new(chat),
            Duration::from_secs(5),
        )),
        Arc::new(ElicitationRelay::new(Duration::from_secs(5))),
        Arc::new(RootsRelay::new(Duration::from_secs(5))),
        Arc::clone(&peers),
    );
    let progress = Arc::new(ProgressMap::default());
    let client = Peer::new(
        ClientCaps {
            elicitation_form: true,
            roots: true,
            ..ClientCaps::default()
        },
        Ok(json!({ "action": "accept" })),
    );
    let _lease = peers.register("sess-ok", Arc::clone(&client) as Arc<dyn DownstreamPeer>);
    let handler = services.handler(upstream_call("sess-ok", &progress));
    assert_eq!(format!("{handler:?}"), "CallBridge(..)");

    let created = handler
        .create_message(json!({
            "messages": [{ "role": "user", "content": { "type": "text", "text": "hi" } }],
            "maxTokens": 10,
            "modelPreferences": { "hints": [{ "name": "small" }] },
        }))
        .await
        .unwrap();
    assert_eq!(created["content"]["text"], "sampled");
    assert_eq!(created["model"], "small");
    assert_eq!(
        handler
            .elicit(
                json!({ "mode": "form", "message": "m", "requestedSchema": { "type": "object" } })
            )
            .await,
        Ok(json!({ "action": "accept" }))
    );
    assert_eq!(
        handler.list_roots().await,
        Ok(json!({ "action": "accept" }))
    );
    assert_eq!(
        *client.requests.lock().unwrap(),
        [ELICITATION_METHOD, ROOTS_METHOD]
    );

    let token = progress.issue(json!("client-token"));
    handler
        .notice(
            UpstreamNotice::Message,
            json!({ "level": "info", "data": "x" }),
        )
        .await;
    handler
        .notice(
            UpstreamNotice::Progress,
            json!({ "progressToken": token, "progress": 1 }),
        )
        .await;
    handler
        .notice(
            UpstreamNotice::Progress,
            json!({ "progressToken": "gw-not-issued", "progress": 2 }),
        )
        .await;
    handler
        .notice(UpstreamNotice::ToolsListChanged, json!({}))
        .await;
    assert_eq!(
        client.notices(),
        [
            (
                MESSAGE_NOTIFICATION.to_owned(),
                json!({ "level": "info", "data": "x" })
            ),
            (
                PROGRESS_NOTIFICATION.to_owned(),
                json!({ "progressToken": "client-token", "progress": 1 })
            ),
        ],
        "a progress token this call did not issue, and a pooled connection's notice, are dropped"
    );

    // A session without a registered peer, a peer without roots, and peers that fail.
    let nobody = services.handler(upstream_call("sess-none", &progress));
    let refused = |code: i64, message: &str| {
        Err::<Value, ServerRequestError>(ServerRequestError {
            code,
            message: message.to_owned(),
        })
    };
    assert_eq!(
        nobody
            .elicit(json!({ "mode": "form", "message": "m" }))
            .await,
        refused(-32000, "the client disconnected")
    );
    assert_eq!(
        nobody.list_roots().await,
        refused(-32000, "the client disconnected")
    );
    nobody
        .notice(UpstreamNotice::Message, json!({ "level": "info" }))
        .await;

    for (session, caps, answer, expected) in [
        (
            "sess-rootless",
            ClientCaps::default(),
            Ok(json!({})),
            refused(-32601, "not supported by the client"),
        ),
        (
            "sess-slow",
            ClientCaps {
                roots: true,
                ..ClientCaps::default()
            },
            Err(PeerError::Timeout),
            refused(-32000, "the client did not answer in time"),
        ),
        (
            "sess-erring",
            ClientCaps {
                roots: true,
                ..ClientCaps::default()
            },
            Err(PeerError::Rpc {
                code: -1,
                message: "no roots today".to_owned(),
                data: None,
            }),
            refused(-1, "no roots today"),
        ),
    ] {
        let peer = Peer::new(caps, answer);
        let _lease = peers.register(session, Arc::clone(&peer) as Arc<dyn DownstreamPeer>);
        let handler = services.handler(upstream_call(session, &progress));
        assert_eq!(handler.list_roots().await, expected, "{session}");
    }

    let deaf = Arc::new(Peer {
        caps: ClientCaps::default(),
        answer: Ok(json!({})),
        notify_failure: Some(PeerError::Disconnected),
        requests: Mutex::new(Vec::new()),
        notices: Mutex::new(Vec::new()),
    });
    let _deaf_lease = peers.register("sess-deaf", Arc::clone(&deaf) as Arc<dyn DownstreamPeer>);
    services
        .handler(upstream_call("sess-deaf", &progress))
        .notice(UpstreamNotice::Message, json!({ "level": "warning" }))
        .await;
    assert_eq!(
        deaf.notices().len(),
        1,
        "the notice was tried and its failure dropped"
    );
}

#[tokio::test]
async fn a_peer_stays_registered_until_its_last_lease_ends() {
    let peers = Arc::new(PeerRegistry::default());
    let peer = Peer::new(ClientCaps::default(), Ok(json!({})));
    let first = peers.register("sess", Arc::clone(&peer) as Arc<dyn DownstreamPeer>);
    let second = peers.register("sess", Arc::clone(&peer) as Arc<dyn DownstreamPeer>);
    drop(first);
    assert!(peers.peer("sess").is_some(), "one request still holds it");
    drop(second);
    assert!(peers.peer("sess").is_none());
}

// ----- the session flows over the real authorizer -----

type Flows = SessionServices<
    NoPermissions,
    PortSubscriptions<Store>,
    Admission,
    Upstream,
    LevelLog,
    Sink,
    Resolver,
>;

struct FlowRig {
    flows: Flows,
    subs: Subs,
    listens: Arc<SubscriptionManager<MemorySubscriptions, Admission, Upstream>>,
    levels: Arc<LevelLog>,
    changes: Arc<ListChangedRouter<Sink>>,
    principal: Principal,
    alpha: McpServerId,
    beta: McpServerId,
}

impl FlowRig {
    async fn open() -> FlowRig {
        let mut world = World::new();
        let (alpha, beta) = (server_row("alpha", None), server_row("beta", None));
        world.mcp_global.servers = vec![alpha.clone(), beta.clone()];
        let handle = world.publish().await;
        let subs = subs();
        let listens = Arc::new(SubscriptionManager::new(
            Arc::new(MemorySubscriptions::default()),
            Arc::clone(&subs.admission),
            Arc::clone(&subs.upstream),
        ));
        let levels = Arc::new(LevelLog::default());
        let changes = Arc::new(ListChangedRouter::new(Arc::new(Sink::default())));
        let resolver = Resolver(BTreeMap::from([
            ("res://alpha/a".to_owned(), alpha.id),
            ("res://beta/report".to_owned(), beta.id),
        ]));
        let flows = SessionServices::new(
            authorizer(handle),
            Arc::clone(&subs.manager),
            Arc::new(LoggingRelay::new(Arc::clone(&levels))),
            Arc::clone(&changes),
            Arc::new(resolver),
            Arc::clone(&listens),
        );
        FlowRig {
            flows,
            subs,
            listens,
            levels,
            changes,
            principal: world.principal(),
            alpha: alpha.id,
            beta: beta.id,
        }
    }

    fn caller(&self) -> McpPrincipal {
        principal_of(&self.principal, &[self.alpha, self.beta])
    }

    fn ctx(&self, session: &str, scope: RouteScope, peer: &Arc<Peer>) -> SessionCtx {
        SessionCtx {
            sid: sid(session),
            principal: self.caller(),
            scope,
            client_ip: client_ip(),
            peer: Arc::clone(peer) as Arc<dyn DownstreamPeer>,
        }
    }
}

fn on(name: &str) -> RouteScope {
    RouteScope::Server(name.to_owned())
}

#[tokio::test]
async fn a_server_route_subscription_is_held_at_its_server_and_updates_reach_the_session_peer() {
    let rig = FlowRig::open().await;
    assert_eq!(format!("{:?}", rig.flows), "SessionServices(..)");
    let peer = Peer::new(ClientCaps::default(), Ok(json!({})));
    rig.flows
        .subscribe(rig.ctx("sess-a", on("alpha"), &peer), "res://alpha/a")
        .await
        .unwrap();
    assert_eq!(
        rig.subs.store.rows(),
        [("sess-a".to_owned(), rig.alpha, "res://alpha/a".to_owned())]
    );
    assert_eq!(
        *rig.subs.upstream.seen.lock().unwrap(),
        [(rig.alpha, "res://alpha/a".to_owned())]
    );
    assert_eq!(
        rig.changes.sessions().len(),
        1,
        "the session hears of list_changed"
    );

    // The caller is authorized again from the configuration before the update is pushed.
    rig.subs
        .manager
        .resource_updated(rig.alpha, "res://alpha/a")
        .await;
    assert_eq!(
        peer.notices(),
        [(
            RESOURCE_UPDATED.to_owned(),
            json!({ "uri": "res://alpha/a" })
        )]
    );

    rig.flows
        .unsubscribe(rig.ctx("sess-a", on("alpha"), &peer), "res://alpha/a")
        .await
        .unwrap();
    assert!(rig.subs.store.rows().is_empty());
    assert_eq!(rig.subs.manager.held_permits(), 0);
    assert_eq!(
        rig.flows
            .unsubscribe(rig.ctx("sess-a", on("alpha"), &peer), "res://alpha/a")
            .await,
        Err(SessionFeatureError::UnknownResource),
        "a uri the session does not hold is unknown"
    );
}

#[tokio::test]
async fn an_aggregate_subscription_resolves_its_server_from_the_listing_and_other_routes_do_not() {
    let rig = FlowRig::open().await;
    let peer = Peer::new(ClientCaps::default(), Ok(json!({})));
    rig.flows
        .subscribe(
            rig.ctx("sess-b", RouteScope::Aggregate, &peer),
            "res://beta/report",
        )
        .await
        .unwrap();
    assert_eq!(
        *rig.subs.upstream.seen.lock().unwrap(),
        [(rig.beta, "res://beta/report".to_owned())]
    );
    assert_eq!(
        rig.flows
            .subscribe(
                rig.ctx("sess-b", RouteScope::Aggregate, &peer),
                "res://nowhere"
            )
            .await,
        Err(SessionFeatureError::UnknownResource)
    );
    assert_eq!(
        rig.flows
            .subscribe(
                rig.ctx("sess-b", RouteScope::Proxy, &peer),
                "res://beta/report"
            )
            .await,
        Err(SessionFeatureError::UnknownResource),
        "the proxy route names no resource server"
    );
    assert_eq!(
        rig.flows
            .subscribe(rig.ctx("sess-b", on("gamma"), &peer), "res://beta/report")
            .await,
        Err(SessionFeatureError::UnknownResource),
        "a server route the caller does not reach resolves nothing"
    );
    assert_eq!(
        rig.flows
            .subscribe(
                rig.ctx("sess-b", RouteScope::Toolset("kit".to_owned()), &peer),
                "res://beta/report"
            )
            .await,
        Err(SessionFeatureError::Subscribe(SubscribeError::NotVisible)),
        "the configuration no longer grants the toolset, so the caller is authorized for nothing"
    );
}

#[tokio::test]
async fn set_level_goes_to_the_named_server_every_reached_server_or_none() {
    let rig = FlowRig::open().await;
    let peer = Peer::new(ClientCaps::default(), Ok(json!({})));
    rig.flows
        .set_level(rig.ctx("sess-c", on("alpha"), &peer), "warning")
        .await
        .unwrap();
    assert_eq!(
        rig.levels.levels(),
        BTreeSet::from([(rig.alpha, "warning".to_owned())])
    );
    rig.flows
        .set_level(rig.ctx("sess-c", RouteScope::Aggregate, &peer), "error")
        .await
        .unwrap();
    rig.flows
        .set_level(rig.ctx("sess-c", RouteScope::Proxy, &peer), "debug")
        .await
        .unwrap();
    assert_eq!(
        rig.levels.levels(),
        BTreeSet::from([
            (rig.alpha, "warning".to_owned()),
            (rig.alpha, "error".to_owned()),
            (rig.beta, "error".to_owned()),
        ]),
        "the proxy route sets no upstream level"
    );
    assert_eq!(
        rig.flows
            .set_level(rig.ctx("sess-c", RouteScope::Aggregate, &peer), "loud")
            .await,
        Err(SessionFeatureError::Logging(LoggingError::InvalidLevel))
    );
}

#[tokio::test]
async fn a_listen_subscribes_for_the_life_of_its_stream_and_gives_everything_back() {
    let rig = FlowRig::open().await;
    let peer = Peer::new(ClientCaps::default(), Ok(json!({})));
    let listen_ctx = |scope: RouteScope| ListenCtx {
        principal: rig.caller(),
        scope,
        client_ip: client_ip(),
        peer: Arc::clone(&peer) as Arc<dyn DownstreamPeer>,
    };
    let ended = CancellationToken::new();
    ended.cancel();
    rig.flows
        .listen(
            listen_ctx(on("alpha")),
            vec!["res://alpha/a".to_owned(), "res://alpha/a".to_owned()],
            ended.clone(),
        )
        .await
        .unwrap();
    assert_eq!(
        *rig.subs.upstream.seen.lock().unwrap(),
        [(rig.alpha, "res://alpha/a".to_owned())],
        "a duplicate uri is listened to once"
    );
    assert_eq!(
        rig.listens.held_permits(),
        0,
        "the ended listen holds no permit"
    );
    assert_eq!(rig.subs.admission.live.load(Ordering::SeqCst), 0);
    assert!(rig.changes.sessions().is_empty());

    let too_many: Vec<String> = (0..101).map(|i| format!("res://alpha/{i}")).collect();
    assert_eq!(
        rig.flows
            .listen(listen_ctx(on("alpha")), too_many, ended.clone())
            .await,
        Err(SessionFeatureError::Subscribe(SubscribeError::TooMany))
    );
    assert_eq!(
        rig.flows
            .listen(
                listen_ctx(RouteScope::Aggregate),
                vec!["res://beta/report".to_owned(), "res://nowhere".to_owned()],
                ended,
            )
            .await,
        Err(SessionFeatureError::UnknownResource),
        "one unseen uri refuses the whole listen"
    );
    assert_eq!(rig.subs.upstream.seen.lock().unwrap().len(), 1);
}
