//! The upstream connector over the 2024-11-05 HTTP+SSE transport against a local legacy server
//! that speaks JSON-RPC by hand: catalogs, prompts and resources, the requests a server makes of a
//! call (sampling, elicitation, roots) and the notifications it sends, and how a failed connect
//! is classed.

use std::collections::HashMap;
use std::convert::Infallible;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use futures_util::future::BoxFuture;
use futures_util::{StreamExt, stream};
use litellm_domain::ids::RequestId;
use litellm_domain::mcp::server::UpstreamTransport;
use litellm_infra_http::{HttpClients, HttpConfig};
use litellm_infra_mcp::McpUpstreamConnector;
use litellm_ports::mcp::{
    CallContext, ConnectError, CredentialSource, OutboundHeaders, ResolvedCredential,
    ServerRequestCaps, ServerRequestError, ServerRequestHandler, ServerRequests, ToolResume,
    UpstreamClient, UpstreamConnector, UpstreamError, UpstreamNotice, UpstreamNoticeSink,
    UpstreamServerRef,
};
use litellm_test_suite::mcp_fixture::ServedRouter;
use litellm_test_suite::wait;
use litellm_util::secret::SecretValue;
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;
use ulid::Ulid;

use super::upstream::{anonymous, config, connector, ctx, def, loopback, pinned};

/// How long the legacy server waits for the client's answer to a request it made.
const ANSWER_WAIT: Duration = Duration::from_secs(5);

/// One legacy SSE session: the stream the server writes to, the requests it waits on and every
/// message the client posted.
#[derive(Default)]
struct Legacy {
    stream: Mutex<Option<mpsc::UnboundedSender<Value>>>,
    pending: Mutex<HashMap<i64, oneshot::Sender<Value>>>,
    posted: Mutex<Vec<Value>>,
    next_id: AtomicI64,
}

impl Legacy {
    fn push(&self, message: Value) {
        if let Some(stream) = self.stream.lock().unwrap().as_ref() {
            assert!(stream.send(message).is_ok(), "the event stream is open");
        }
    }

    fn notify(&self, method: &str, params: Value) {
        self.push(json!({"jsonrpc": "2.0", "method": method, "params": params}));
    }

    /// Sends a request to the client and returns its answer (the whole JSON-RPC message).
    async fn request(&self, method: &str, params: Value) -> Value {
        let id = 1000 + self.next_id.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = oneshot::channel();
        self.pending.lock().unwrap().insert(id, tx);
        self.push(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        match tokio::time::timeout(ANSWER_WAIT, rx).await {
            Ok(Ok(answer)) => answer,
            _ => json!("no answer"),
        }
    }

    /// The messages the client posted with `method`.
    fn posted(&self, method: &str) -> Vec<Value> {
        self.posted
            .lock()
            .unwrap()
            .iter()
            .filter(|message| message["method"] == method)
            .cloned()
            .collect()
    }

    /// The result of one request of the client, `None` for one the server leaves unanswered.
    async fn answer(&self, method: &str, params: &Value) -> Option<Result<Value, Value>> {
        let page = |key: &str, item: Value, next: &str| {
            let mut page = Value::Object(serde_json::Map::from_iter([(
                key.to_owned(),
                json!([item]),
            )]));
            if params.get("cursor").is_none_or(Value::is_null) {
                page["nextCursor"] = json!(next);
            }
            page
        };
        Some(Ok(match method {
            "initialize" => json!({
                "protocolVersion": params["protocolVersion"],
                "capabilities": {
                    "tools": {"listChanged": true},
                    "prompts": {"listChanged": true},
                    "resources": {"subscribe": true, "listChanged": true},
                    "logging": {},
                },
                "serverInfo": {"name": "legacy-sse", "version": "1"},
            }),
            "tools/list" => json!({
                "tools": (["ask", "echo_params", "fail", "hang"]
                    .map(|name| json!({"name": name, "inputSchema": {"type": "object"}}))),
                "nextCursor": params.get("cursor").is_none_or(Value::is_null).then_some("page-2"),
            }),
            "tools/call" => return self.call(params).await,
            "prompts/list" => page("prompts", json!({"name": "greet"}), "prompts-2"),
            "prompts/get" => json!({
                "description": "a greeting",
                "messages": [{"role": "user", "content": {
                    "type": "text",
                    "text": format!("Hello {}", params["arguments"]["name"].as_str().unwrap_or("?")),
                }}],
            }),
            "resources/list" => page(
                "resources",
                json!({"uri": "file:///notes.txt", "name": "notes"}),
                "resources-2",
            ),
            "resources/templates/list" => page(
                "resourceTemplates",
                json!({"uriTemplate": "file:///{path}", "name": "files"}),
                "templates-2",
            ),
            "resources/read" => json!({"contents": [{
                "uri": params["uri"],
                "mimeType": "text/plain",
                "text": format!("contents of {}", params["uri"].as_str().unwrap_or("?")),
            }]}),
            "resources/subscribe" | "logging/setLevel" | "ping" => json!({}),
            _ => return Some(Err(json!({"code": -32601, "message": "method not found"}))),
        }))
    }

    async fn call(&self, params: &Value) -> Option<Result<Value, Value>> {
        let text = match params["name"].as_str() {
            Some("ask") => {
                let sampling = self
                    .request(
                        "sampling/createMessage",
                        json!({
                            "messages": [{"role": "user", "content": {"type": "text", "text": "hi"}}],
                            "maxTokens": 5,
                        }),
                    )
                    .await;
                let elicitation = self
                    .request(
                        "elicitation/create",
                        json!({
                            "mode": "form",
                            "message": "Your name?",
                            "requestedSchema": {
                                "type": "object",
                                "properties": {"name": {"type": "string"}},
                            },
                        }),
                    )
                    .await;
                let roots = self.request("roots/list", json!({})).await;
                self.notify(
                    "notifications/progress",
                    json!({"progressToken": "tok-1", "progress": 1, "total": 2}),
                );
                self.notify(
                    "notifications/message",
                    json!({"level": "info", "logger": "legacy", "data": "working"}),
                );
                self.notify(
                    "notifications/resources/updated",
                    json!({"uri": "file:///notes.txt"}),
                );
                self.notify("notifications/resources/list_changed", json!({}));
                self.notify("notifications/tools/list_changed", json!({}));
                self.notify("notifications/prompts/list_changed", json!({}));
                json!({"sampling": sampling, "elicitation": elicitation, "roots": roots})
                    .to_string()
            }
            Some("echo_params") => params.to_string(),
            Some("fail") => {
                return Some(Err(json!({
                    "code": -32602,
                    "message": "the tool refuses",
                    "data": {"why": "on purpose"},
                })));
            }
            Some("hang") => return None,
            _ => return Some(Err(json!({"code": -32602, "message": "unknown tool"}))),
        };
        Some(Ok(json!({"content": [{"type": "text", "text": text}]})))
    }
}

async fn open_stream(State(legacy): State<Arc<Legacy>>) -> Response {
    let (tx, rx) = mpsc::unbounded_channel::<Value>();
    *legacy.stream.lock().unwrap() = Some(tx);
    let endpoint = stream::once(async {
        Ok::<_, Infallible>(Bytes::from(
            "event: endpoint\ndata: /messages?session=1\n\n",
        ))
    });
    let messages = stream::unfold(rx, |mut rx| async move {
        let message = rx.recv().await?;
        let event = Bytes::from(format!("event: message\ndata: {message}\n\n"));
        Some((Ok::<_, Infallible>(event), rx))
    });
    (
        [(header::CONTENT_TYPE, "text/event-stream")],
        Body::from_stream(endpoint.chain(messages)),
    )
        .into_response()
}

async fn post_message(State(legacy): State<Arc<Legacy>>, body: Bytes) -> StatusCode {
    let Ok(message) = serde_json::from_slice::<Value>(&body) else {
        return StatusCode::BAD_REQUEST;
    };
    legacy.posted.lock().unwrap().push(message.clone());
    match (message["method"].as_str(), message.get("id")) {
        (Some(method), Some(id)) => {
            let (method, id) = (method.to_owned(), id.clone());
            tokio::spawn(async move {
                let reply = match legacy.answer(&method, &message["params"]).await {
                    Some(Ok(result)) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
                    Some(Err(error)) => json!({"jsonrpc": "2.0", "id": id, "error": error}),
                    None => return,
                };
                legacy.push(reply);
            });
        }
        (None, Some(id)) => {
            let waiting = id
                .as_i64()
                .and_then(|id| legacy.pending.lock().unwrap().remove(&id));
            if let Some(waiting) = waiting {
                assert!(waiting.send(message).is_ok(), "the request still waits");
            }
        }
        _ => {}
    }
    StatusCode::ACCEPTED
}

async fn legacy_server() -> (ServedRouter, Arc<Legacy>) {
    let legacy = Arc::new(Legacy::default());
    let router = Router::new()
        .route("/sse", get(open_stream))
        .route("/messages", axum::routing::post(post_message))
        .with_state(Arc::clone(&legacy));
    (ServedRouter::start(router).await.unwrap(), legacy)
}

fn sse_server(upstream: &ServedRouter) -> litellm_domain::mcp::server::McpServerDef {
    def(
        upstream.url("/sse").unwrap().as_str(),
        UpstreamTransport::Sse,
        pinned(),
    )
}

/// How the handler of a call answers the requests of the upstream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Answering {
    Answer,
    Refuse,
    Unreadable,
}

#[derive(Debug)]
struct CallHandler {
    answering: Answering,
    notices: Mutex<Vec<(UpstreamNotice, Value)>>,
}

impl CallHandler {
    fn new(answering: Answering) -> Arc<CallHandler> {
        Arc::new(CallHandler {
            answering,
            notices: Mutex::new(Vec::new()),
        })
    }

    fn reply(
        &self,
        answer: Value,
        unreadable: Value,
        code: i64,
    ) -> Result<Value, ServerRequestError> {
        match self.answering {
            Answering::Answer => Ok(answer),
            Answering::Unreadable => Ok(unreadable),
            Answering::Refuse => Err(ServerRequestError {
                code,
                message: format!("refused with {code}"),
            }),
        }
    }

    fn kinds(&self) -> Vec<UpstreamNotice> {
        self.notices
            .lock()
            .unwrap()
            .iter()
            .map(|(kind, _)| *kind)
            .collect()
    }
}

impl ServerRequestHandler for CallHandler {
    fn create_message<'a>(
        &'a self,
        params: Value,
    ) -> BoxFuture<'a, Result<Value, ServerRequestError>> {
        Box::pin(async move {
            self.reply(
                json!({
                    "model": "fake-model",
                    "role": "assistant",
                    "content": {"type": "text", "text": format!("sampled {}", params["maxTokens"])},
                }),
                json!({"nonsense": true}),
                -32001,
            )
        })
    }

    fn elicit<'a>(&'a self, params: Value) -> BoxFuture<'a, Result<Value, ServerRequestError>> {
        Box::pin(async move {
            self.reply(
                json!({"action": "accept", "content": {"name": params["message"]}}),
                json!({"action": 5}),
                i64::MAX,
            )
        })
    }

    fn list_roots<'a>(&'a self) -> BoxFuture<'a, Result<Value, ServerRequestError>> {
        Box::pin(async move {
            self.reply(
                json!({"roots": [{"uri": "file:///work", "name": "work"}]}),
                json!({"roots": "none"}),
                -32002,
            )
        })
    }

    fn notice<'a>(&'a self, kind: UpstreamNotice, params: Value) -> BoxFuture<'a, ()> {
        Box::pin(async move { self.notices.lock().unwrap().push((kind, params)) })
    }
}

#[derive(Default)]
struct Sink(Mutex<Vec<(UpstreamServerRef, UpstreamNotice, Value)>>);

impl UpstreamNoticeSink for Sink {
    fn notice(&self, server: &UpstreamServerRef, kind: UpstreamNotice, params: Value) {
        self.0.lock().unwrap().push((server.clone(), kind, params));
    }
}

fn call_ctx(handler: Arc<CallHandler>) -> CallContext {
    let mut ctx = ctx();
    ctx.server_requests = Some(ServerRequests {
        ledger_request: RequestId::from_ulid(Ulid::new()),
        capabilities: ServerRequestCaps {
            sampling: true,
            elicitation: true,
            roots: true,
        },
        handler,
    });
    ctx
}

/// The client's answers to the three requests of the `ask` tool, read from its result.
async fn ask(client: &Arc<dyn UpstreamClient>) -> Value {
    let result = client
        .call_tool("ask", None, None, &CancellationToken::new())
        .await
        .unwrap();
    serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap()
}

const ALL_NOTICES: [UpstreamNotice; 6] = [
    UpstreamNotice::Progress,
    UpstreamNotice::Message,
    UpstreamNotice::ResourceUpdated,
    UpstreamNotice::ResourcesListChanged,
    UpstreamNotice::ToolsListChanged,
    UpstreamNotice::PromptsListChanged,
];

#[tokio::test]
async fn a_legacy_sse_server_serves_tools_prompts_and_resources_through_the_connector() {
    let (upstream, legacy) = legacy_server().await;
    let client = connector(loopback())
        .connect(&sse_server(&upstream), &anonymous(), None, &ctx())
        .await
        .unwrap();
    assert_eq!(
        client.session_id(),
        None,
        "the legacy transport has no session id"
    );
    let cancel = CancellationToken::new();

    let first = client.list_tools(None, &cancel).await.unwrap();
    assert_eq!(first.tools.len(), 4);
    assert_eq!(first.next_cursor.as_deref(), Some("page-2"));
    let second = client.list_tools(Some("page-2"), &cancel).await.unwrap();
    assert_eq!(second.next_cursor, None);

    let prompts = client.list_prompts(None, &cancel).await.unwrap();
    assert_eq!(prompts.items.len(), 1);
    assert_eq!(prompts.items[0]["name"], "greet");
    assert_eq!(prompts.next_cursor.as_deref(), Some("prompts-2"));
    let prompt = client
        .get_prompt("greet", Some(json!({"name": "Ada"})), &cancel)
        .await
        .unwrap();
    assert_eq!(prompt["messages"][0]["content"]["text"], "Hello Ada");

    let resources = client
        .list_resources(Some("resources-1"), &cancel)
        .await
        .unwrap();
    assert_eq!(resources.items[0]["uri"], "file:///notes.txt");
    assert_eq!(resources.next_cursor, None);
    let templates = client.list_resource_templates(None, &cancel).await.unwrap();
    assert_eq!(templates.items[0]["uriTemplate"], "file:///{path}");
    assert_eq!(templates.next_cursor.as_deref(), Some("templates-2"));
    let read = client
        .read_resource("file:///notes.txt", &cancel)
        .await
        .unwrap();
    assert_eq!(read["contents"][0]["text"], "contents of file:///notes.txt");

    client
        .subscribe("file:///notes.txt", &cancel)
        .await
        .unwrap();
    client.set_level("debug", &cancel).await.unwrap();
    assert_eq!(
        legacy.posted("resources/subscribe")[0]["params"]["uri"],
        "file:///notes.txt"
    );
    assert_eq!(
        legacy.posted("logging/setLevel")[0]["params"]["level"],
        "debug"
    );

    client.cancel("7").await.unwrap();
    client.cancel("call-abc").await.unwrap();
    wait::until(
        "both cancellations to arrive",
        Duration::from_secs(5),
        || std::future::ready(legacy.posted("notifications/cancelled").len() == 2),
    )
    .await;
    let ids: Vec<Value> = legacy
        .posted("notifications/cancelled")
        .iter()
        .map(|message| message["params"]["requestId"].clone())
        .collect();
    assert_eq!(ids, vec![json!(7), json!("call-abc")]);
}

#[tokio::test]
async fn tool_calls_carry_meta_and_resume_fields_and_upstream_errors_keep_their_code() {
    let (upstream, _legacy) = legacy_server().await;
    let client = connector(loopback())
        .connect(&sse_server(&upstream), &anonymous(), None, &ctx())
        .await
        .unwrap();
    let cancel = CancellationToken::new();
    let resume = ToolResume {
        request_state: Some("state-1".to_owned()),
        input_responses: Some(json!({"name": "Ada"})),
    };
    let echoed = client
        .call_tool_with_meta(
            "echo_params",
            Some(json!({"a": 1})),
            Some(&resume),
            Some(json!({"progressToken": "p-1", "trace": "t-1"})),
            &cancel,
        )
        .await
        .unwrap();
    let params: Value =
        serde_json::from_str(echoed["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(params["arguments"], json!({"a": 1}));
    assert_eq!(params["_meta"]["trace"], "t-1");
    assert_eq!(params["requestState"], "state-1");
    assert_eq!(params["inputResponses"], json!({"name": "Ada"}));

    let refused = client.call_tool("fail", None, None, &cancel).await;
    assert_eq!(
        refused,
        Err(UpstreamError::Rpc {
            code: -32602,
            message: "the tool refuses".to_owned(),
            data: Some(json!({"why": "on purpose"})),
        })
    );
    for bad in [json!(["not", "an", "object"]), json!("text")] {
        assert!(matches!(
            client
                .call_tool("echo_params", Some(bad.clone()), None, &cancel)
                .await,
            Err(UpstreamError::Protocol(_))
        ));
        assert!(matches!(
            client.get_prompt("greet", Some(bad), &cancel).await,
            Err(UpstreamError::Protocol(_))
        ));
    }
}

#[tokio::test]
async fn an_unanswered_call_times_out_at_the_request_timeout() {
    let (upstream, _legacy) = legacy_server().await;
    let mut cfg = config(loopback());
    cfg.limits.request_timeout = Duration::from_millis(700);
    let client = McpUpstreamConnector::new(HttpClients::new(HttpConfig::default()).unwrap(), cfg)
        .connect(&sse_server(&upstream), &anonymous(), None, &ctx())
        .await
        .unwrap();
    assert_eq!(
        client
            .call_tool("hang", None, None, &CancellationToken::new())
            .await,
        Err(UpstreamError::Timeout)
    );
}

#[tokio::test]
async fn a_call_connection_answers_the_upstream_requests_through_the_call_handler() {
    let (upstream, legacy) = legacy_server().await;
    let handler = CallHandler::new(Answering::Answer);
    let client = connector(loopback())
        .connect(
            &sse_server(&upstream),
            &anonymous(),
            None,
            &call_ctx(Arc::clone(&handler)),
        )
        .await
        .unwrap();
    let declared = &legacy.posted("initialize")[0]["params"]["capabilities"];
    assert!(declared.get("sampling").is_some(), "{declared}");
    assert!(declared.get("roots").is_some(), "{declared}");
    assert!(declared["elicitation"].get("form").is_some(), "{declared}");

    let answers = ask(&client).await;
    assert_eq!(
        answers["sampling"]["result"]["content"]["text"],
        "sampled 5"
    );
    assert_eq!(answers["sampling"]["result"]["model"], "fake-model");
    assert_eq!(answers["elicitation"]["result"]["action"], "accept");
    assert_eq!(
        answers["elicitation"]["result"]["content"]["name"],
        "Your name?"
    );
    assert_eq!(
        answers["roots"]["result"]["roots"][0]["uri"],
        "file:///work"
    );

    wait::until(
        "the six notices of the call",
        Duration::from_secs(5),
        || std::future::ready(handler.kinds().len() == ALL_NOTICES.len()),
    )
    .await;
    let mut kinds = handler.kinds();
    kinds.sort_by_key(|kind| ALL_NOTICES.iter().position(|known| known == kind));
    assert_eq!(kinds, ALL_NOTICES.to_vec());
    let notices = handler.notices.lock().unwrap().clone();
    let progress = notices
        .iter()
        .find(|(kind, _)| *kind == UpstreamNotice::Progress)
        .unwrap();
    assert_eq!(progress.1["progressToken"], "tok-1");
    let updated = notices
        .iter()
        .find(|(kind, _)| *kind == UpstreamNotice::ResourceUpdated)
        .unwrap();
    assert_eq!(updated.1["uri"], "file:///notes.txt");
}

#[tokio::test]
async fn refused_or_unreadable_answers_reach_the_upstream_as_json_rpc_errors() {
    for (answering, expected) in [
        (
            Answering::Refuse,
            [
                (-32001, "refused with -32001"),
                // A code outside the JSON-RPC integer range is an internal error.
                (-32603, "refused with 9223372036854775807"),
                (-32002, "refused with -32002"),
            ],
        ),
        (
            Answering::Unreadable,
            [(-32603, "the request is not readable"); 3],
        ),
    ] {
        let (upstream, _legacy) = legacy_server().await;
        let client = connector(loopback())
            .connect(
                &sse_server(&upstream),
                &anonymous(),
                None,
                &call_ctx(CallHandler::new(answering)),
            )
            .await
            .unwrap();
        let answers = ask(&client).await;
        for (request, (code, message)) in ["sampling", "elicitation", "roots"].iter().zip(expected)
        {
            assert_eq!(
                answers[request]["error"]["code"], code,
                "{answering:?} {request}"
            );
            assert_eq!(
                answers[request]["error"]["message"], message,
                "{answering:?} {request}"
            );
        }
    }
}

#[tokio::test]
async fn a_pooled_connection_refuses_upstream_requests_and_reports_notices_to_its_sink() {
    let (upstream, _legacy) = legacy_server().await;
    let sink = Arc::new(Sink::default());
    let server = sse_server(&upstream);
    let client = connector(loopback())
        .with_notices(Arc::clone(&sink) as Arc<dyn UpstreamNoticeSink>)
        .connect(&server, &anonymous(), None, &ctx())
        .await
        .unwrap();
    let answers = ask(&client).await;
    for request in ["sampling", "elicitation", "roots"] {
        assert_eq!(answers[request]["error"]["code"], -32601, "{request}");
        assert_eq!(answers[request]["error"]["message"], "method not found");
    }
    wait::until(
        "the six notices at the sink",
        Duration::from_secs(5),
        || std::future::ready(sink.0.lock().unwrap().len() == ALL_NOTICES.len()),
    )
    .await;
    for (from, _, _) in sink.0.lock().unwrap().iter() {
        assert_eq!(
            from,
            &UpstreamServerRef {
                owner_org: None,
                name: server.name.clone(),
            }
        );
    }

    // Without a sink the notices of a pooled connection go nowhere, and its calls still work.
    let (upstream, _legacy) = legacy_server().await;
    let quiet = connector(loopback())
        .connect(&sse_server(&upstream), &anonymous(), None, &ctx())
        .await
        .unwrap();
    assert_eq!(ask(&quiet).await["roots"]["error"]["code"], -32601);
}

/// A legacy SSE endpoint whose GET answers `status` with `headers` and `body`.
async fn answering(
    status: StatusCode,
    content_type: &'static str,
    body: &'static str,
) -> ServedRouter {
    let router = Router::new().route(
        "/sse",
        get(move || async move {
            (
                status,
                [
                    (header::CONTENT_TYPE, content_type),
                    (
                        header::WWW_AUTHENTICATE,
                        "Bearer error=\"insufficient_scope\"",
                    ),
                ],
                body,
            )
        }),
    );
    ServedRouter::start(router).await.unwrap()
}

#[tokio::test]
async fn a_failed_legacy_sse_connect_is_classed_by_what_the_upstream_answered() {
    let sse = "text/event-stream";
    let cases = [
        (
            StatusCode::UNAUTHORIZED,
            sse,
            "",
            ConnectError::AuthRejected,
        ),
        (
            StatusCode::FORBIDDEN,
            sse,
            "",
            ConnectError::InsufficientScope { scope: None },
        ),
        (StatusCode::BAD_GATEWAY, sse, "", ConnectError::Unavailable),
        (
            StatusCode::OK,
            "application/json",
            "{}",
            ConnectError::Unavailable,
        ),
        (
            StatusCode::OK,
            sse,
            "event: message\ndata: {}\n\n",
            ConnectError::Protocol("no endpoint event".to_owned()),
        ),
        (
            StatusCode::OK,
            sse,
            "event: endpoint\ndata: http://[::1\n\n",
            ConnectError::Protocol("no endpoint event".to_owned()),
        ),
    ];
    for (status, content_type, body, expected) in cases {
        let upstream = answering(status, content_type, body).await;
        let err = connector(loopback())
            .connect(&sse_server(&upstream), &anonymous(), None, &ctx())
            .await
            .err()
            .unwrap();
        assert_eq!(err, expected, "{status} {content_type} {body:?}");
    }
}

#[tokio::test]
async fn a_legacy_sse_stream_without_an_endpoint_in_time_is_a_timeout() {
    let upstream = ServedRouter::start(Router::new().route(
        "/sse",
        get(|| async {
            (
                [(header::CONTENT_TYPE, "text/event-stream")],
                Body::from_stream(stream::pending::<Result<Bytes, Infallible>>()),
            )
        }),
    ))
    .await
    .unwrap();
    let mut cfg = config(loopback());
    cfg.limits.request_timeout = Duration::from_millis(500);
    let err = McpUpstreamConnector::new(HttpClients::new(HttpConfig::default()).unwrap(), cfg)
        .connect(&sse_server(&upstream), &anonymous(), None, &ctx())
        .await
        .err()
        .unwrap();
    assert_eq!(err, ConnectError::Timeout);
}

#[tokio::test]
async fn a_legacy_sse_connect_that_cannot_be_sent_is_refused_before_the_upstream() {
    let (upstream, legacy) = legacy_server().await;
    let unusable = ResolvedCredential {
        headers: OutboundHeaders::new(std::collections::BTreeMap::from([(
            "authorization".to_owned(),
            SecretValue::new("Bearer a\nb"),
        )])),
        kind: CredentialSource::Platform,
        signer: None,
    };
    let err = connector(loopback())
        .connect(&sse_server(&upstream), &unusable, None, &ctx())
        .await
        .err()
        .unwrap();
    assert_eq!(
        err,
        ConnectError::Protocol("unusable credential header".to_owned())
    );
    assert!(legacy.posted.lock().unwrap().is_empty());

    // A server that is not there: a port bound and closed again.
    let closed = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let server = def(
        &format!("http://{closed}/sse"),
        UpstreamTransport::Sse,
        pinned(),
    );
    let err = connector(loopback())
        .connect(&server, &anonymous(), None, &ctx())
        .await
        .err()
        .unwrap();
    assert_eq!(err, ConnectError::Unavailable);
}

/// A legacy server whose message endpoint refuses what the client posts.
async fn refusing_posts(status: StatusCode) -> ServedRouter {
    let router = Router::new()
        .route(
            "/sse",
            get(|| async {
                let endpoint = Bytes::from("event: endpoint\ndata: /messages\n\n");
                (
                    [(header::CONTENT_TYPE, "text/event-stream")],
                    Body::from_stream(
                        stream::once(async move { Ok::<_, Infallible>(endpoint) })
                            .chain(stream::pending()),
                    ),
                )
            }),
        )
        .route(
            "/messages",
            axum::routing::post(move || async move {
                (
                    status,
                    [(header::WWW_AUTHENTICATE, "Bearer realm=\"legacy\"")],
                )
            }),
        );
    ServedRouter::start(router).await.unwrap()
}

#[tokio::test]
async fn a_refused_post_of_the_initialize_request_fails_the_connect_with_its_class() {
    for (status, expected) in [
        (StatusCode::UNAUTHORIZED, ConnectError::AuthRejected),
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            ConnectError::Protocol("upstream protocol error".to_owned()),
        ),
    ] {
        let upstream = refusing_posts(status).await;
        let err = connector(loopback())
            .connect(&sse_server(&upstream), &anonymous(), None, &ctx())
            .await
            .err()
            .unwrap();
        assert_eq!(err, expected, "{status}");
    }
}
