//! `McpBridge`, the MCP side of the tool loop over the real authorizer and an in-memory
//! configuration snapshot (design §8.10.11): the caller is authorized over the whole gateway, and the
//! tools and calls are the catalog's and the call pipeline's own.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use http::{HeaderMap, HeaderName, HeaderValue};
use litellm_app::auth::RequestContext;
use litellm_app::mcp::call::{CallSource, ToolCallRequest};
use litellm_app::mcp::round::{BridgeMcp, McpBridge};
use litellm_domain::admission::end_user::RequestIdentities;
use litellm_domain::mcp::session::RouteScope;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use super::features_edges::{Catalog, Invoker, authorizer, catalog_tool, client_ip, server_row};
use crate::app::router::fixture::World;

fn ctx() -> RequestContext {
    RequestContext {
        peer: client_ip(),
        client_ip: client_ip(),
        method: "POST".to_owned(),
        route: "/v1/chat/completions".to_owned(),
        trusted_peer: false,
        identity_headers: BTreeMap::new(),
        webhook_headers: BTreeMap::new(),
    }
}

#[tokio::test]
async fn the_bridge_authorizes_the_caller_over_the_gateway_and_lists_and_calls_through_its_ports() {
    let mut world = World::new();
    let (alpha, beta) = (server_row("alpha", None), server_row("beta", None));
    world.mcp_global.servers = vec![alpha.clone(), beta.clone()];
    let handle = world.publish().await;
    let catalog = Arc::new(Catalog {
        tools: vec![catalog_tool(
            alpha.id,
            "alpha-forecast",
            "Forecast for a city",
        )],
        down: AtomicBool::new(false),
    });
    let invoker = Invoker::answering(json!({ "content": [{ "type": "text", "text": "sunny" }] }));
    let bridge = McpBridge::new(
        Arc::clone(&catalog),
        Arc::clone(&invoker),
        authorizer(handle),
    );
    let principal = Arc::new(world.principal());

    let consumed = HashSet::from([HeaderName::from_static("x-litellm-api-key")]);
    let caller = bridge
        .principal(
            Arc::clone(&principal),
            &ctx(),
            HeaderMap::new(),
            consumed.clone(),
        )
        .await
        .unwrap();
    assert_eq!(caller.access.servers, BTreeSet::from([alpha.id, beta.id]));
    assert_eq!(caller.consumed, consumed);
    assert_eq!(caller.client_ip, None);
    assert_eq!(caller.agent, None);

    let mut narrowing = HeaderMap::new();
    narrowing.insert(
        HeaderName::from_static("x-mcp-servers"),
        HeaderValue::from_static("beta"),
    );
    let narrowed = bridge
        .principal(principal, &ctx(), narrowing, HashSet::new())
        .await
        .unwrap();
    assert_eq!(
        narrowed.access.servers,
        BTreeSet::from([beta.id]),
        "x-mcp-servers only narrows the gateway-wide access"
    );
    assert_eq!(narrowed.headers["x-mcp-servers"], "beta");

    let tools = bridge.tools(&caller, &RouteScope::Aggregate).await.unwrap();
    assert_eq!(tools, catalog.tools);
    let outcome = bridge
        .call(
            &caller,
            &RouteScope::Aggregate,
            ToolCallRequest {
                name: "alpha-forecast".to_owned(),
                arguments: json!({ "city": "Oslo" }).as_object().cloned().unwrap(),
                meta: None,
                source: CallSource::Bridge,
                tags: Vec::new(),
                resume: None,
                end_user: RequestIdentities {
                    header: None,
                    body_user: None,
                    anthropic_user_id: None,
                    safety_identifier: None,
                },
                request_id: None,
            },
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(outcome.content["content"][0]["text"], "sunny");
    let seen = invoker.seen.lock().unwrap();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].name, "alpha-forecast");
    assert_eq!(seen[0].source, CallSource::Bridge);
}
