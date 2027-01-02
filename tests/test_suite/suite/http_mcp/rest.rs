//! `/mcp-rest/tools/*` (plan P7 Task 22).

use std::sync::atomic::Ordering;
use std::time::Duration;

use http::StatusCode;
use litellm_app::mcp::features::CALL_TOOL;
use serde_json::json;
use tower::ServiceExt;

use super::{AUTHORIZE_LINK, config, request, rig, rig_with, send};

#[tokio::test]
async fn tools_list_and_call_use_the_same_use_cases() {
    let rig = rig();
    let listed = send(
        &rig,
        request("GET", "/mcp-rest/tools/list", Some("good-a"), &[], None),
    )
    .await;
    assert_eq!(listed.status, StatusCode::OK);
    assert_eq!(listed.messages[0]["tools"][0]["name"], "echo");
    assert_eq!(listed.messages[0]["nextCursor"], "page-2");
    let next = send(
        &rig,
        request(
            "GET",
            "/mcp-rest/tools/list?cursor=page-2",
            Some("good-a"),
            &[],
            None,
        ),
    )
    .await;
    assert_eq!(next.messages[0]["tools"][0]["name"], "second");

    let called = send(
        &rig,
        request(
            "POST",
            "/mcp-rest/tools/call",
            Some("good-a"),
            &[],
            Some(&json!({"name": "echo", "arguments": {"text": "rest"}})),
        ),
    )
    .await;
    assert_eq!(called.status, StatusCode::OK);
    assert_eq!(called.messages[0]["content"][0]["text"], "rest");
    assert_eq!(rig.flows.seen.calls.load(Ordering::SeqCst), 1);
    assert_eq!(rig.flows.seen.sources.lock().unwrap().as_slice(), ["Rest"]);
}

/// The id a call goes on with is the one the pipeline logs and bills it under
/// (`app::mcp::call`), also when a virtual tool makes the call (`app::mcp::session_edges`).
#[tokio::test]
async fn a_rest_reply_names_the_request_id_its_call_runs_under() {
    let rig = rig();
    let mut named = Vec::new();
    for (tool, status) in [
        ("echo", StatusCode::OK),
        ("fail-setup", StatusCode::PRECONDITION_FAILED),
        (CALL_TOOL, StatusCode::NOT_FOUND),
    ] {
        let reply = send(
            &rig,
            request(
                "POST",
                "/mcp-rest/tools/call",
                Some("good-a"),
                &[],
                Some(&json!({"name": tool})),
            ),
        )
        .await;
        assert_eq!(reply.status, status, "{tool}");
        named.push(reply.headers["x-request-id"].to_str().unwrap().to_owned());
    }
    let ran_under: Vec<String> = rig
        .flows
        .seen
        .request_ids
        .lock()
        .unwrap()
        .iter()
        .map(|id| id.unwrap().to_string())
        .collect();
    assert_eq!(named, ran_under);
    assert!(named[0] != named[1] && named[1] != named[2] && named[0] != named[2]);

    let listed = send(
        &rig,
        request("GET", "/mcp-rest/tools/list", Some("good-a"), &[], None),
    )
    .await;
    assert!(listed.headers.contains_key("x-request-id"));
}

#[tokio::test]
async fn rest_errors_map_to_the_documented_statuses() {
    let rig = rig();
    let call = |name: &'static str| {
        request(
            "POST",
            "/mcp-rest/tools/call",
            Some("good-a"),
            &[],
            Some(&json!({"name": name})),
        )
    };
    let setup = send(&rig, call("fail-setup")).await;
    assert_eq!(setup.status, StatusCode::PRECONDITION_FAILED);
    assert_eq!(setup.messages[0]["error"]["code"], "setup_required");
    let auth = send(&rig, call("fail-auth")).await;
    assert_eq!(auth.status, StatusCode::UNAUTHORIZED);
    assert_eq!(auth.messages[0]["error"]["code"], "authorization_required");
    assert!(auth.messages[0]["error"].get("authorization_url").is_none());
    assert!(auth.headers.get("www-authenticate").is_none());
    let unknown = send(&rig, call("fail-unknown")).await;
    assert_eq!(unknown.status, StatusCode::NOT_FOUND);
    let malformed = send(
        &rig,
        request(
            "POST",
            "/mcp-rest/tools/call",
            Some("good-a"),
            &[],
            Some(&json!({"arguments": {}})),
        ),
    )
    .await;
    assert_eq!(malformed.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn rest_401_for_a_user_grant_carries_the_authorization_link() {
    let rig = rig();
    let reply = send(
        &rig,
        request(
            "POST",
            "/mcp-rest/tools/call",
            Some("good-a"),
            &[],
            Some(&json!({"name": "fail-authorize"})),
        ),
    )
    .await;
    assert_eq!(reply.status, StatusCode::UNAUTHORIZED);
    assert_eq!(reply.messages[0]["error"]["code"], "authorization_required");
    assert_eq!(
        reply.messages[0]["error"]["authorization_url"],
        AUTHORIZE_LINK
    );
    assert!(reply.headers.get("www-authenticate").is_none());
}

#[tokio::test]
async fn rest_401_for_a_delegated_token_carries_the_route_challenge() {
    let rig = rig();
    let reply = send(
        &rig,
        request(
            "POST",
            "/mcp-rest/tools/call",
            Some("good-a"),
            &[],
            Some(&json!({"name": "fail-delegated"})),
        ),
    )
    .await;
    assert_eq!(reply.status, StatusCode::UNAUTHORIZED);
    assert_eq!(reply.messages[0]["error"]["code"], "authorization_required");
    assert!(
        reply.messages[0]["error"]
            .get("authorization_url")
            .is_none()
    );
    assert_eq!(
        reply.headers["www-authenticate"],
        "Bearer resource_metadata=\"https://gateway.test/.well-known/oauth-protected-resource/mcp-rest/tools/call\""
    );
}

#[tokio::test]
async fn rest_requires_authentication_and_the_same_checks() {
    let rig = rig();
    let anonymous = send(
        &rig,
        request("GET", "/mcp-rest/tools/list", None, &[], None),
    )
    .await;
    assert_eq!(anonymous.status, StatusCode::UNAUTHORIZED);
    let cross_site = send(
        &rig,
        request(
            "POST",
            "/mcp-rest/tools/call",
            Some("good-a"),
            &[("origin", "https://evil.example")],
            Some(&json!({"name": "echo"})),
        ),
    )
    .await;
    assert_eq!(cross_site.status, StatusCode::FORBIDDEN);
    assert_eq!(rig.flows.seen.calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn a_rest_tool_call_whose_client_left_runs_on_the_call_tracker_and_shutdown_waits_for_it() {
    let cfg = config();
    let calls = cfg.calls.clone();
    let rig = rig_with(cfg, tower::layer::util::Identity::new());
    let router = rig.router.clone();
    let client = tokio::spawn(async move {
        router
            .oneshot(request(
                "POST",
                "/mcp-rest/tools/call",
                Some("good-a"),
                &[],
                Some(&json!({"name": "slow"})),
            ))
            .await
    });
    tokio::time::timeout(Duration::from_secs(5), async {
        while rig.flows.seen.calls.load(Ordering::SeqCst) == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the call reached the tool");
    client.abort();
    assert!(client.await.unwrap_err().is_cancelled(), "the client left");
    assert_eq!(
        calls.len(),
        1,
        "the call outlives its handler, on the tracker"
    );

    calls.close();
    tokio::time::timeout(Duration::from_millis(100), calls.wait())
        .await
        .expect_err("shutdown waits for the call still running");
    rig.flows.release.notify_one();
    tokio::time::timeout(Duration::from_secs(5), calls.wait())
        .await
        .expect("the released call ends and the tracker drains");
    assert_eq!(rig.flows.finished.load(Ordering::SeqCst), 1);
    assert_eq!(rig.flows.cancelled.load(Ordering::SeqCst), 0);
}
