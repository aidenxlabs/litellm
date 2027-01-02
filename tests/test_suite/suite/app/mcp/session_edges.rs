//! The use-case seam of the downstream MCP transports (design §8.10.5, §8.10.11, §8.10.12):
//! `McpGateway` over the real authorizer and an in-memory configuration snapshot, with fake
//! catalog, call pipeline and gateway credential slots. What a call comes to on every route, the
//! proxy and tool search listings, the catalog listings and the gateway's own credentials.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::net::IpAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use futures_util::future::BoxFuture;
use http::HeaderMap;
use http::header::AUTHORIZATION;
use litellm_app::auth::{ApiCredentials, AuthError, Credentials, Principal, RequestContext};
use litellm_app::identity::api_auth::{ApiAuthentication, McpAuthenticated};
use litellm_app::mcp::McpPrincipal;
use litellm_app::mcp::call::{CallSource, McpCallError, ToolCallRequest, ToolResume};
use litellm_app::mcp::catalog::{CatalogError, CatalogPage, CatalogTool, ItemPage, ToolPage};
use litellm_app::mcp::continuation::ContinuationSealer;
use litellm_app::mcp::features::{
    CALL_TOOL, FeatureError, PROXY_CALL_TOOL, PROXY_SCHEMA_TOOL, PROXY_SEARCH_TOOL, SEARCH_TOOL,
    ToolCatalog, ToolSearch,
};
use litellm_app::mcp::session::{
    Admission, CatalogLists, McpAccessError, McpAdmission, McpFlowError, McpFlows, McpGateway,
    ToolReply, ToolSearchPresentation,
};
use litellm_app::oauth::envelope::Opened;
use litellm_domain::admission::end_user::RequestIdentities;
use litellm_domain::ids::{McpServerId, RequestId, UserId};
use litellm_domain::mcp::permission::TriState;
use litellm_domain::mcp::session::RouteScope;
use litellm_ports::secrets::{EnvelopeError, SubkeyPurpose, SubkeySource};
use litellm_ports::tenancy::Actor;
use litellm_util::secret::SecretValue;
use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;
use ulid::Ulid;
use zeroize::Zeroizing;

use super::features_edges::{
    Invoker, NoPermissions, authorizer, catalog_tool, client_ip, principal_of, proxy_ids,
    server_row,
};
use crate::app::router::fixture::World;

const CORE_TOOL: &str = "weather-forecast";

/// The catalog of the rig: the tools of tool search and the pages of the catalog listings, or a
/// failure of both while `down` is set.
struct Lists {
    tools: Vec<CatalogTool>,
    down: AtomicBool,
}

impl Lists {
    fn page<T>(&self, items: Vec<T>) -> Result<CatalogPage<T>, CatalogError> {
        if self.down.load(Ordering::SeqCst) {
            return Err(CatalogError::CatalogChanged);
        }
        Ok(CatalogPage {
            items,
            next_cursor: Some("next-page".to_owned()),
            outcomes: BTreeMap::new(),
        })
    }
}

impl ToolCatalog for Lists {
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

impl CatalogLists for Lists {
    fn tools<'a>(
        &'a self,
        _principal: &'a McpPrincipal,
        _scope: &'a RouteScope,
        _cursor: Option<&'a str>,
    ) -> BoxFuture<'a, Result<ToolPage, CatalogError>> {
        Box::pin(async move { self.page(self.tools.clone()) })
    }

    fn prompts<'a>(
        &'a self,
        _principal: &'a McpPrincipal,
        _scope: &'a RouteScope,
        _cursor: Option<&'a str>,
    ) -> BoxFuture<'a, Result<ItemPage, CatalogError>> {
        Box::pin(async move { self.page(vec![json!({ "name": "summarize" })]) })
    }

    fn resources<'a>(
        &'a self,
        _principal: &'a McpPrincipal,
        _scope: &'a RouteScope,
        _cursor: Option<&'a str>,
    ) -> BoxFuture<'a, Result<ItemPage, CatalogError>> {
        Box::pin(async move { self.page(vec![json!({ "uri": "res://report" })]) })
    }

    fn resource_templates<'a>(
        &'a self,
        _principal: &'a McpPrincipal,
        _scope: &'a RouteScope,
        _cursor: Option<&'a str>,
    ) -> BoxFuture<'a, Result<ItemPage, CatalogError>> {
        Box::pin(async move { self.page(vec![json!({ "uriTemplate": "res://{day}" })]) })
    }
}

/// The ordinary authentication chain: every MCP credential is the world's caller. The failure
/// throttle counts what it is told.
struct Auth {
    principal: Arc<Principal>,
    failures: AtomicUsize,
}

impl ApiAuthentication for Auth {
    async fn authenticate_inference(
        &self,
        _creds: Option<&Credentials>,
        _ctx: &RequestContext,
    ) -> Result<Arc<Principal>, AuthError> {
        Err(AuthError::Forbidden)
    }

    async fn authenticate_admin(
        &self,
        _creds: Option<&Credentials>,
        _ctx: &RequestContext,
    ) -> Result<Actor, AuthError> {
        Err(AuthError::Forbidden)
    }

    async fn authenticate_mcp(
        &self,
        _creds: &ApiCredentials,
        _ctx: &RequestContext,
    ) -> Result<McpAuthenticated, AuthError> {
        Ok(McpAuthenticated {
            principal: Arc::clone(&self.principal),
            upstream_credential: None,
            consumed: HashSet::new(),
            client_id: None,
        })
    }

    async fn count_ip_failure(&self, _ip: IpAddr, _reason: &'static str) {
        self.failures.fetch_add(1, Ordering::SeqCst);
    }
}

/// What the gateway's own credential slot decides.
enum Gate {
    Refuse,
    OnlyServer(McpServerId),
    Envelope {
        server: McpServerId,
        subject: String,
    },
}

impl McpAdmission for Gate {
    fn admit<'a>(
        &'a self,
        _creds: &'a ApiCredentials,
        _scope: &'a RouteScope,
    ) -> BoxFuture<'a, Result<Admission, AuthError>> {
        Box::pin(async move {
            match self {
                Gate::Refuse => Err(AuthError::Unauthenticated),
                Gate::OnlyServer(server) => Ok(Admission {
                    only_server: Some(*server),
                    ..Admission::default()
                }),
                Gate::Envelope { server, subject } => Ok(Admission {
                    envelope: Some(Opened {
                        server: *server,
                        subject: subject.clone(),
                        team: None,
                        token: SecretValue::new("upstream-token"),
                    }),
                    ..Admission::default()
                }),
            }
        })
    }
}

/// The key ring of the continuation sealer; `Keys(false)` cannot be read.
struct Keys(bool);

impl SubkeySource for Keys {
    fn subkeys(&self, _: SubkeyPurpose) -> Result<Vec<Zeroizing<[u8; 32]>>, EnvelopeError> {
        if self.0 {
            Ok(vec![Zeroizing::new([9u8; 32])])
        } else {
            Err(EnvelopeError::Decrypt)
        }
    }
}

type Gateway = McpGateway<Auth, NoPermissions, Lists, Invoker, Keys>;

struct Rig {
    gateway: Gateway,
    lists: Arc<Lists>,
    invoker: Arc<Invoker>,
    auth: Arc<Auth>,
    principal: Principal,
    alpha: McpServerId,
    beta: McpServerId,
}

impl Rig {
    async fn open(keys: bool, gate: impl FnOnce(McpServerId, &Principal) -> Option<Gate>) -> Rig {
        let mut world = World::new();
        world.user = Some(UserId::new(Ulid::new()));
        let (alpha, beta) = (server_row("alpha", None), server_row("beta", None));
        world.mcp_global.servers = vec![alpha.clone(), beta.clone()];
        let handle = world.publish().await;
        let principal = world.principal();
        let lists = Arc::new(Lists {
            tools: vec![
                catalog_tool(alpha.id, CORE_TOOL, "Forecast for a city"),
                catalog_tool(beta.id, "stocks-quote", "Latest price of a ticker"),
            ],
            down: AtomicBool::new(false),
        });
        let invoker =
            Invoker::answering(json!({ "content": [{ "type": "text", "text": "done" }] }));
        let auth = Arc::new(Auth {
            principal: Arc::new(principal.clone()),
            failures: AtomicUsize::new(0),
        });
        let search = Arc::new(ToolSearch::new(
            Arc::clone(&lists),
            Arc::clone(&invoker),
            proxy_ids(),
        ));
        let gateway = McpGateway::new(
            Arc::clone(&auth),
            authorizer(handle),
            Arc::clone(&lists),
            Arc::clone(&invoker),
            search,
            ToolSearchPresentation {
                default_on: false,
                core_tools: BTreeSet::from([CORE_TOOL.to_owned()]),
            },
            ContinuationSealer::new(Keys(keys)),
        );
        let gateway = match gate(alpha.id, &principal) {
            Some(gate) => gateway.with_admission(Arc::new(gate)),
            None => gateway,
        };
        Rig {
            gateway,
            lists,
            invoker,
            auth,
            principal,
            alpha: alpha.id,
            beta: beta.id,
        }
    }

    fn caller(&self, tool_search: TriState) -> McpPrincipal {
        let mut caller = principal_of(&self.principal, &[self.alpha, self.beta]);
        caller.access.tool_search = tool_search;
        caller
    }

    async fn call(
        &self,
        scope: &RouteScope,
        request: ToolCallRequest,
    ) -> Result<ToolReply, McpFlowError> {
        self.gateway
            .call_tool(
                &self.caller(TriState::On),
                scope,
                request,
                CancellationToken::new(),
            )
            .await
    }

    fn sources(&self) -> Vec<CallSource> {
        self.invoker
            .seen
            .lock()
            .unwrap()
            .iter()
            .map(|request| request.source)
            .collect()
    }
}

fn request(name: &str, arguments: Value) -> ToolCallRequest {
    ToolCallRequest {
        name: name.to_owned(),
        arguments: arguments.as_object().cloned().unwrap_or_else(Map::new),
        meta: None,
        source: CallSource::JsonRpc,
        tags: Vec::new(),
        resume: None,
        end_user: RequestIdentities {
            header: None,
            body_user: None,
            anthropic_user_id: None,
            safety_identifier: None,
        },
        request_id: None,
    }
}

fn resuming(name: &str, arguments: Value, state: Option<&str>) -> ToolCallRequest {
    ToolCallRequest {
        resume: Some(ToolResume {
            request_state: state.map(str::to_owned),
            input_responses: Some(json!({ "ask": { "action": "accept" } })),
        }),
        ..request(name, arguments)
    }
}

fn result(reply: Result<ToolReply, McpFlowError>) -> Value {
    match reply {
        Ok(ToolReply::Result(value)) => value,
        other => panic!("not a result: {other:?}"),
    }
}

fn text(value: &Value) -> &str {
    value["content"][0]["text"].as_str().unwrap()
}

fn names(tools: &[Value]) -> Vec<&str> {
    tools
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect()
}

fn ctx() -> RequestContext {
    RequestContext {
        peer: client_ip(),
        client_ip: client_ip(),
        method: "POST".to_owned(),
        route: "/mcp".to_owned(),
        trusted_peer: false,
        identity_headers: BTreeMap::new(),
        webhook_headers: BTreeMap::new(),
    }
}

fn no_creds() -> ApiCredentials {
    ApiCredentials {
        gateway: None,
        upstream: None,
        consumed: HashSet::new(),
    }
}

#[tokio::test]
async fn the_proxy_route_lists_its_three_tools_and_tool_search_lists_core_and_virtual_tools() {
    let rig = Rig::open(true, |_, _| None).await;
    let proxy = rig
        .gateway
        .list_tools(&rig.caller(TriState::Off), &RouteScope::Proxy, None)
        .await
        .unwrap();
    assert_eq!(
        names(&proxy.tools),
        [PROXY_SEARCH_TOOL, PROXY_SCHEMA_TOOL, PROXY_CALL_TOOL]
    );
    assert_eq!((proxy.next_cursor, proxy.meta), (None, None));

    let searched = rig
        .gateway
        .list_tools(&rig.caller(TriState::On), &RouteScope::Aggregate, None)
        .await
        .unwrap();
    assert_eq!(names(&searched.tools), [CORE_TOOL, SEARCH_TOOL, CALL_TOOL]);
    assert_eq!(
        searched.meta, None,
        "a virtual listing has no per-server outcomes"
    );

    let listed = rig
        .gateway
        .list_tools(&rig.caller(TriState::Off), &RouteScope::Aggregate, None)
        .await
        .unwrap();
    assert_eq!(names(&listed.tools), [CORE_TOOL, "stocks-quote"]);
    assert_eq!(listed.next_cursor.as_deref(), Some("next-page"));
    let page: ToolPage = CatalogPage {
        items: Vec::new(),
        next_cursor: None,
        outcomes: BTreeMap::new(),
    };
    assert_eq!(listed.meta, Some(page.meta()));

    rig.lists.down.store(true, Ordering::SeqCst);
    assert_eq!(
        rig.gateway
            .list_tools(&rig.caller(TriState::On), &RouteScope::Aggregate, None)
            .await,
        Err(McpFlowError::Features),
        "a tool catalog that fails under tool search is the features error"
    );
    assert_eq!(
        rig.gateway
            .list_tools(&rig.caller(TriState::Off), &RouteScope::Aggregate, None)
            .await,
        Err(McpFlowError::Catalog(CatalogError::CatalogChanged))
    );
}

#[tokio::test]
async fn prompts_resources_and_templates_are_the_catalog_pages_and_its_failures() {
    let rig = Rig::open(true, |_, _| None).await;
    let caller = rig.caller(TriState::Off);
    let scope = RouteScope::Aggregate;
    let prompts = rig
        .gateway
        .list_prompts(&caller, &scope, None)
        .await
        .unwrap();
    assert_eq!(prompts.items, [json!({ "name": "summarize" })]);
    let resources = rig
        .gateway
        .list_resources(&caller, &scope, Some("cursor"))
        .await
        .unwrap();
    assert_eq!(resources.items, [json!({ "uri": "res://report" })]);
    let templates = rig
        .gateway
        .list_resource_templates(&caller, &scope, None)
        .await
        .unwrap();
    assert_eq!(templates.items, [json!({ "uriTemplate": "res://{day}" })]);

    rig.lists.down.store(true, Ordering::SeqCst);
    let changed = Err(McpFlowError::Catalog(CatalogError::CatalogChanged));
    assert_eq!(
        rig.gateway.list_prompts(&caller, &scope, None).await,
        changed
    );
    assert_eq!(
        rig.gateway.list_resources(&caller, &scope, None).await,
        changed
    );
    assert_eq!(
        rig.gateway
            .list_resource_templates(&caller, &scope, None)
            .await,
        changed
    );
}

#[tokio::test]
async fn proxy_calls_search_describe_and_call_by_opaque_id_and_refuse_everything_else() {
    let rig = Rig::open(true, |_, _| None).await;
    let proxy = RouteScope::Proxy;
    let found = result(
        rig.call(
            &proxy,
            request(PROXY_SEARCH_TOOL, json!({ "query": "forecast" })),
        )
        .await,
    );
    let listed: Vec<Value> = serde_json::from_str(text(&found)).unwrap();
    let id = listed[0]["tool_id"].as_str().unwrap().to_owned();
    assert!(
        matches!(
            rig.call(
                &proxy,
                request(
                    PROXY_SEARCH_TOOL,
                    json!({ "query": "forecast", "limit": 0 })
                )
            )
            .await,
            Ok(ToolReply::InvalidArguments)
        ),
        "a limit out of range is invalid arguments, never clamped"
    );
    let schema = result(
        rig.call(&proxy, request(PROXY_SCHEMA_TOOL, json!({ "tool_id": id })))
            .await,
    );
    assert!(text(&schema).contains("city"));
    let called = result(
        rig.call(
            &proxy,
            request(
                PROXY_CALL_TOOL,
                json!({ "tool_id": id, "arguments": { "city": "Oslo" } }),
            ),
        )
        .await,
    );
    assert_eq!(
        called,
        json!({ "content": [{ "type": "text", "text": "done" }], "isError": false })
    );
    assert_eq!(rig.sources(), [CallSource::Proxy]);
    assert_eq!(
        rig.invoker.seen.lock().unwrap()[0].name,
        CORE_TOOL,
        "the id resolves to the tool it was issued for"
    );

    for refused in [
        request(PROXY_CALL_TOOL, json!({ "tool_id": "not-an-id" })),
        request(CORE_TOOL, json!({ "city": "Oslo" })),
    ] {
        let name = refused.name.clone();
        assert!(
            matches!(rig.call(&proxy, refused).await, Ok(ToolReply::UnknownTool)),
            "{name}"
        );
    }
    assert!(
        matches!(
            rig.call(
                &proxy,
                resuming(PROXY_CALL_TOOL, json!({ "tool_id": id }), Some("t"))
            )
            .await,
            Ok(ToolReply::InvalidContinuation)
        ),
        "a virtual tool never resumes"
    );
    assert_eq!(rig.sources().len(), 1, "no refusal reached the pipeline");

    rig.lists.down.store(true, Ordering::SeqCst);
    for name in [PROXY_SEARCH_TOOL, PROXY_SCHEMA_TOOL, PROXY_CALL_TOOL] {
        assert!(
            matches!(
                rig.call(
                    &proxy,
                    request(name, json!({ "query": "x", "tool_id": id }))
                )
                .await,
                Err(McpFlowError::Features)
            ),
            "{name}"
        );
    }
}

#[tokio::test]
async fn tool_search_calls_run_through_the_pipeline_and_pass_its_refusals_on() {
    let rig = Rig::open(true, |_, _| None).await;
    let scope = RouteScope::Aggregate;
    let found = result(
        rig.call(
            &scope,
            request(SEARCH_TOOL, json!({ "query": "ticker price" })),
        )
        .await,
    );
    assert!(text(&found).contains("stocks-quote"));
    assert!(matches!(
        rig.call(
            &scope,
            request(SEARCH_TOOL, json!({ "query": "x", "limit": "5" }))
        )
        .await,
        Ok(ToolReply::InvalidArguments)
    ));
    let called = result(
        rig.call(
            &scope,
            request(
                CALL_TOOL,
                json!({ "name": CORE_TOOL, "arguments": { "city": "Oslo" } }),
            ),
        )
        .await,
    );
    assert_eq!(called["isError"], false);
    assert_eq!(rig.sources(), [CallSource::VirtualTool]);
    assert!(matches!(
        rig.call(
            &scope,
            request(
                CALL_TOOL,
                json!({ "name": CORE_TOOL, "arguments": { "city": 5 } })
            )
        )
        .await,
        Ok(ToolReply::InvalidArguments)
    ));
    assert!(matches!(
        rig.call(&scope, request(CALL_TOOL, json!({ "name": "not-listed" })))
            .await,
        Ok(ToolReply::UnknownTool)
    ));
    assert!(matches!(
        rig.call(
            &scope,
            resuming(SEARCH_TOOL, json!({ "query": "x" }), Some("t"))
        )
        .await,
        Ok(ToolReply::InvalidContinuation)
    ));
    rig.invoker.refuse.store(true, Ordering::SeqCst);
    assert!(matches!(
        rig.call(
            &scope,
            request(
                CALL_TOOL,
                json!({ "name": CORE_TOOL, "arguments": { "city": "Oslo" } })
            )
        )
        .await,
        Ok(ToolReply::Failed(McpCallError::Unauthorized { .. }))
    ));
    rig.lists.down.store(true, Ordering::SeqCst);
    assert!(matches!(
        rig.call(&scope, request(SEARCH_TOOL, json!({ "query": "x" })))
            .await,
        Err(McpFlowError::Features)
    ));
    assert!(matches!(
        rig.call(&scope, request(CALL_TOOL, json!({ "name": CORE_TOOL })))
            .await,
        Err(McpFlowError::Features)
    ));
}

#[tokio::test]
async fn a_call_runs_under_the_id_of_its_request_also_through_a_virtual_tool() {
    let rig = Rig::open(true, |_, _| None).await;
    let aggregate = RouteScope::Aggregate;
    let found = result(
        rig.call(
            &RouteScope::Proxy,
            request(PROXY_SEARCH_TOOL, json!({ "query": "forecast" })),
        )
        .await,
    );
    let listed: Value = serde_json::from_str(text(&found)).unwrap();
    let id = listed[0]["tool_id"].as_str().unwrap().to_owned();
    let city = json!({ "city": "Oslo" });
    let calls = [
        (&aggregate, request(CORE_TOOL, city.clone())),
        (
            &aggregate,
            request(CALL_TOOL, json!({ "name": CORE_TOOL, "arguments": city })),
        ),
        (
            &RouteScope::Proxy,
            request(
                PROXY_CALL_TOOL,
                json!({ "tool_id": id, "arguments": { "city": "Oslo" } }),
            ),
        ),
    ];
    for (scope, call) in calls {
        for request_id in [Some(RequestId::from_ulid(Ulid::new())), None] {
            let name = call.name.clone();
            let call = ToolCallRequest {
                request_id,
                ..call.clone()
            };
            result(rig.call(scope, call).await);
            let seen = rig.invoker.seen.lock().unwrap().pop();
            assert_eq!(
                seen.map(|call| (call.name, call.request_id)),
                Some((CORE_TOOL.to_owned(), request_id)),
                "{name}"
            );
        }
    }
}

#[tokio::test]
async fn a_plain_call_keeps_a_rest_source_seals_input_required_and_refuses_a_bad_continuation() {
    let rig = Rig::open(true, |_, _| None).await;
    let scope = RouteScope::Server("alpha".to_owned());
    let rest = ToolCallRequest {
        source: CallSource::Rest,
        ..request(CORE_TOOL, json!({ "city": "Oslo" }))
    };
    let answered = result(rig.call(&scope, rest).await);
    assert_eq!(answered["content"][0]["text"], "done");
    let bridged = ToolCallRequest {
        source: CallSource::Bridge,
        ..request(CORE_TOOL, json!({ "city": "Oslo" }))
    };
    result(rig.call(&scope, bridged).await);
    assert_eq!(
        rig.sources(),
        [CallSource::Rest, CallSource::JsonRpc],
        "a REST call stays REST, every other transport call is JSON-RPC"
    );

    *rig.invoker.content.lock().unwrap() = json!({
        "resultType": "input_required",
        "inputRequests": { "ask": { "method": "elicitation/create" } },
        "requestState": "upstream-secret",
    });
    let asked = result(
        rig.call(&scope, request(CORE_TOOL, json!({ "city": "Oslo" })))
            .await,
    );
    let sealed = asked["requestState"].as_str().unwrap();
    assert!(
        !sealed.is_empty() && sealed != "upstream-secret",
        "the upstream state never reaches the client"
    );

    for state in [None, Some("not-a-sealed-token")] {
        assert!(
            matches!(
                rig.call(
                    &scope,
                    resuming(CORE_TOOL, json!({ "city": "Oslo" }), state)
                )
                .await,
                Ok(ToolReply::InvalidContinuation)
            ),
            "{state:?}"
        );
    }
    assert_eq!(
        rig.sources().len(),
        3,
        "a refused continuation never reaches the pipeline"
    );

    rig.invoker.refuse.store(true, Ordering::SeqCst);
    assert!(matches!(
        rig.call(&scope, request(CORE_TOOL, json!({ "city": "Oslo" })))
            .await,
        Ok(ToolReply::Failed(McpCallError::Unauthorized { .. }))
    ));
}

#[tokio::test]
async fn a_gateway_whose_continuation_keys_cannot_be_read_fails_internally_instead_of_leaking() {
    let rig = Rig::open(false, |_, _| None).await;
    let scope = RouteScope::Aggregate;
    *rig.invoker.content.lock().unwrap() = json!({
        "resultType": "input_required",
        "requestState": "upstream-secret",
    });
    assert!(matches!(
        rig.call(&scope, request(CORE_TOOL, json!({ "city": "Oslo" })))
            .await,
        Ok(ToolReply::Failed(McpCallError::Internal))
    ));
    let token = "A".repeat(36);
    assert!(
        matches!(
            rig.call(
                &scope,
                resuming(CORE_TOOL, json!({ "city": "Oslo" }), Some(token.as_str()))
            )
            .await,
            Ok(ToolReply::Failed(McpCallError::Internal))
        ),
        "a token that cannot be opened for want of keys is an internal failure"
    );
    assert_eq!(rig.sources().len(), 1);
}

#[tokio::test]
async fn the_gateway_credential_slot_narrows_refuses_or_binds_an_envelope() {
    let plain = Rig::open(true, |_, _| None).await;
    let session = plain
        .gateway
        .authenticate(
            no_creds(),
            &ctx(),
            &RouteScope::Aggregate,
            &HeaderMap::new(),
        )
        .await
        .unwrap();
    assert_eq!(
        session.access.servers,
        BTreeSet::from([plain.alpha, plain.beta])
    );
    assert_eq!(session.client_ip, Some(client_ip()));
    assert!(session.headers.get(AUTHORIZATION).is_none());

    let alpha_route = RouteScope::Server("alpha".to_owned());
    let narrowed = Rig::open(true, |alpha, _| Some(Gate::OnlyServer(alpha))).await;
    let sole = narrowed
        .gateway
        .authenticate(no_creds(), &ctx(), &alpha_route, &HeaderMap::new())
        .await
        .unwrap();
    assert!(sole.access.servers.contains(&narrowed.alpha));
    assert!(
        matches!(
            narrowed
                .gateway
                .authenticate(
                    no_creds(),
                    &ctx(),
                    &RouteScope::Aggregate,
                    &HeaderMap::new()
                )
                .await,
            Err(McpAccessError::Auth(AuthError::Forbidden))
        ),
        "a credential good for one server only is refused on a route that names none"
    );

    let enveloped = Rig::open(true, |alpha, principal| {
        Some(Gate::Envelope {
            server: alpha,
            subject: principal
                .user
                .map(|user| user.to_string())
                .unwrap_or_default(),
        })
    })
    .await;
    let bound = enveloped
        .gateway
        .authenticate(no_creds(), &ctx(), &alpha_route, &HeaderMap::new())
        .await
        .unwrap();
    assert_eq!(bound.headers[AUTHORIZATION], "Bearer upstream-token");
    assert_eq!(
        bound.upstream_credential.as_ref().map(SecretValue::expose),
        Some("upstream-token")
    );
    assert!(
        matches!(
            enveloped
                .gateway
                .authenticate(
                    no_creds(),
                    &ctx(),
                    &RouteScope::Aggregate,
                    &HeaderMap::new()
                )
                .await,
            Err(McpAccessError::Auth(AuthError::Forbidden))
        ),
        "an envelope is only for the route of the one server it was issued for"
    );

    let foreign = Rig::open(true, |alpha, _| {
        Some(Gate::Envelope {
            server: alpha,
            subject: "someone-else".to_owned(),
        })
    })
    .await;
    assert!(
        matches!(
            foreign
                .gateway
                .authenticate(no_creds(), &ctx(), &alpha_route, &HeaderMap::new())
                .await,
            Err(McpAccessError::Auth(AuthError::Forbidden))
        ),
        "an envelope of another user is refused"
    );

    let refused = Rig::open(true, |_, _| Some(Gate::Refuse)).await;
    assert!(matches!(
        refused
            .gateway
            .authenticate(
                no_creds(),
                &ctx(),
                &RouteScope::Aggregate,
                &HeaderMap::new()
            )
            .await,
        Err(McpAccessError::Auth(AuthError::Unauthenticated))
    ));
    assert_eq!(
        refused.auth.failures.load(Ordering::SeqCst),
        1,
        "a refused gateway credential counts against the source IP"
    );
}
