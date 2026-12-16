//! The personal connections' own flows (design §7.3.5, [用户裁定 2026-12-04：ruling 28]): the
//! ChatGPT device authorization, the GitHub account lookup and the flows a `PersonalConnector`
//! builds on pinned origins. The loopback server's replies are written here and claim nothing
//! about OpenAI's or GitHub's bytes; the cases check the requests this repository builds and how
//! it reads the answers (live cases skip, E-LIVE-1).

use std::collections::BTreeMap;

use litellm_infra_cloud_auth::CloudAuthError;
use litellm_infra_cloud_auth::device_flow::{
    COPILOT_TOKEN_URL, ChatgptPersonalFlow, CopilotTokenExchange, DeviceFlow, GithubIdentity,
    GithubPersonalFlow, PersonalConnector, PersonalOrigins, PersonalSettings,
};
use litellm_infra_cloud_auth::token_http::TokenEgress;
use litellm_infra_http::{TargetScope, UrlPolicy};
use litellm_ports::provider_connections::{FlowError, FlowPoll, FlowResume, PersonalFlow};
use litellm_test_suite::recording_server::{Recorded, RecordingServer, Reply};
use litellm_util::secret::SecretValue;
use serde_json::json;
use url::Url;

use crate::infra_providers::wire::{http as clients, loopback};

const CLIENT_ID: &str = "app_chatgpt_client";
const DEVICE_AUTH_ID: &str = "deviceauth_0123456789";
const USER_CODE: &str = "ABCD-1234";
const AUTH_CODE: &str = "authcode_0123456789abcdef";
const VERIFIER: &str = "verifier_0123456789abcdef";
const REFRESH: &str = "rt_chatgpt_0123456789abcdef";
const GITHUB_TOKEN: &str = "gho_github_token_0123456789";
const BODY_MARKER: &str = "BODYMARKER-9f8e7d6c";

fn local() -> TokenEgress {
    TokenEgress::new(clients(), TargetScope::Platform(loopback()))
}

fn public() -> TokenEgress {
    TokenEgress::new(clients(), TargetScope::Platform(UrlPolicy::public_only()))
}

fn url(server: &RecordingServer, path: &str) -> Url {
    Url::parse(&format!("{}{path}", server.base_url())).unwrap()
}

fn form(request: &Recorded) -> BTreeMap<String, String> {
    url::form_urlencoded::parse(&request.body)
        .into_owned()
        .collect()
}

fn chatgpt(server: &RecordingServer) -> ChatgptPersonalFlow {
    ChatgptPersonalFlow::new(local(), url(server, "/oauth/token"), CLIENT_ID.to_owned()).unwrap()
}

fn user_code(interval: serde_json::Value) -> Reply {
    Reply::json(
        200,
        &json!({ "device_auth_id": DEVICE_AUTH_ID, "user_code": USER_CODE, "interval": interval }),
    )
}

/// The handle a poll gets: what `start` handed out, as the management API seals it.
fn resume_of(device_code: &SecretValue) -> FlowResume {
    FlowResume {
        device_code: device_code.clone(),
        verification_uri: "https://auth.openai.com/codex/device".to_owned(),
        interval_s: 5,
        expires_in_s: 900,
    }
}

fn handle() -> FlowResume {
    resume_of(&SecretValue::new(
        json!({ "device_auth_id": DEVICE_AUTH_ID, "user_code": USER_CODE }).to_string(),
    ))
}

fn granted() -> Reply {
    Reply::json(
        200,
        &json!({ "authorization_code": AUTH_CODE, "code_verifier": VERIFIER }),
    )
}

fn provider_error(outcome: Result<FlowPoll, FlowError>) -> String {
    match outcome {
        Err(FlowError::Provider(reason)) => reason,
        other => panic!("not a provider failure: {other:?}"),
    }
}

#[tokio::test]
async fn a_chatgpt_flow_starts_with_a_user_code_on_the_token_endpoints_origin() {
    let server = RecordingServer::start().await.unwrap();
    server.queue(user_code(json!(7)));
    let flow = chatgpt(&server);

    let started = flow.start().await.unwrap();

    assert_eq!(flow.host(), "127.0.0.1");
    assert_eq!(started.user_code, USER_CODE);
    assert_eq!(
        started.verification_uri,
        url(&server, "/codex/device").as_str()
    );
    assert_eq!(started.interval_s, 7);
    assert_eq!(started.expires_in_s, 900);
    assert_eq!(started.host, "127.0.0.1");
    let kept: serde_json::Value = serde_json::from_str(started.device_code.expose()).unwrap();
    assert_eq!(
        kept,
        json!({ "device_auth_id": DEVICE_AUTH_ID, "user_code": USER_CODE })
    );
    let request = &server.requests()[0];
    assert_eq!(request.method, "POST");
    assert_eq!(request.path, "/api/accounts/deviceauth/usercode");
    assert_eq!(request.json(), json!({ "client_id": CLIENT_ID }));
}

#[tokio::test]
async fn a_chatgpt_poll_interval_is_read_from_a_number_or_a_string_and_kept_in_bounds() {
    for (interval, seconds) in [
        (json!("9"), 9),
        (json!(0), 1),
        (json!(3600), 60),
        (json!("soon"), 5),
        (json!(null), 5),
        (json!([3]), 5),
    ] {
        let server = RecordingServer::start().await.unwrap();
        server.queue(user_code(interval.clone()));
        let started = chatgpt(&server).start().await.unwrap();
        assert_eq!(started.interval_s, seconds, "{interval}");
    }
    let server = RecordingServer::start().await.unwrap();
    server.queue(Reply::json(
        200,
        &json!({ "device_auth_id": DEVICE_AUTH_ID, "usercode": USER_CODE }),
    ));
    let started = chatgpt(&server).start().await.unwrap();
    assert_eq!(started.user_code, USER_CODE, "the `usercode` spelling");
    assert_eq!(started.interval_s, 5);
}

#[tokio::test]
async fn a_chatgpt_start_that_gets_no_usable_user_code_fails_without_echoing_the_answer() {
    for (reply, reason) in [
        (
            Reply::json(503, &json!({ "detail": BODY_MARKER })),
            "the device endpoint answered 503",
        ),
        (
            Reply::bytes("text/html", BODY_MARKER.as_bytes()),
            "the device endpoint did not answer with a user code",
        ),
        (
            Reply::json(
                200,
                &json!({ "device_auth_id": "", "user_code": USER_CODE }),
            ),
            "the device endpoint answered with an empty code",
        ),
        (
            Reply::json(
                200,
                &json!({ "device_auth_id": DEVICE_AUTH_ID, "user_code": "" }),
            ),
            "the device endpoint answered with an empty code",
        ),
    ] {
        let server = RecordingServer::start().await.unwrap();
        server.queue(reply);
        let Err(FlowError::Provider(shown)) = chatgpt(&server).start().await else {
            panic!("{reason}: not a provider failure");
        };
        assert!(shown.ends_with(reason), "{shown}");
        assert!(!shown.contains(BODY_MARKER), "{shown}");
    }
}

#[tokio::test]
async fn a_chatgpt_poll_is_pending_until_the_user_approves() {
    for status in [403, 404] {
        let server = RecordingServer::start().await.unwrap();
        server.queue(Reply::json(status, &json!({ "detail": "pending" })));

        let polled = chatgpt(&server).poll(&handle()).await.unwrap();

        assert!(matches!(polled, FlowPoll::Pending), "{status}: {polled:?}");
        let requests = server.requests();
        assert_eq!(requests.len(), 1, "nothing is exchanged before approval");
        assert_eq!(requests[0].path, "/api/accounts/deviceauth/token");
        assert_eq!(
            requests[0].json(),
            json!({ "device_auth_id": DEVICE_AUTH_ID, "user_code": USER_CODE })
        );
    }
}

#[tokio::test]
async fn an_approved_chatgpt_flow_exchanges_the_code_with_its_verifier_for_the_refresh_token() {
    let server = RecordingServer::start().await.unwrap();
    server.queue(granted());
    server.queue(Reply::json(
        200,
        &json!({ "access_token": "at", "refresh_token": REFRESH, "id_token": "x" }),
    ));

    let FlowPoll::Granted { token, login } = chatgpt(&server).poll(&handle()).await.unwrap() else {
        panic!("not granted");
    };

    assert_eq!(token.expose(), REFRESH);
    assert_eq!(login, None);
    let exchange = &server.requests()[1];
    assert_eq!(exchange.path, "/oauth/token");
    assert_eq!(
        exchange.header("content-type"),
        Some("application/x-www-form-urlencoded")
    );
    assert_eq!(
        form(exchange),
        BTreeMap::from([
            ("grant_type".to_owned(), "authorization_code".to_owned()),
            ("code".to_owned(), AUTH_CODE.to_owned()),
            (
                "redirect_uri".to_owned(),
                url(&server, "/deviceauth/callback").to_string()
            ),
            ("client_id".to_owned(), CLIENT_ID.to_owned()),
            ("code_verifier".to_owned(), VERIFIER.to_owned()),
        ])
    );
}

#[tokio::test]
async fn a_chatgpt_poll_that_cannot_reach_a_refresh_token_fails_closed() {
    let cases: Vec<(Vec<Reply>, &str)> = vec![
        (
            vec![Reply::json(500, &json!({ "detail": BODY_MARKER }))],
            "the device endpoint answered 500",
        ),
        (
            vec![Reply::bytes("text/html", BODY_MARKER.as_bytes())],
            "the device endpoint did not answer with an authorization code",
        ),
        (
            vec![Reply::json(
                200,
                &json!({ "authorization_code": AUTH_CODE, "code_verifier": "" }),
            )],
            "the device endpoint answered with an empty authorization code",
        ),
        (
            vec![Reply::json(
                200,
                &json!({ "authorization_code": "", "code_verifier": VERIFIER }),
            )],
            "the device endpoint answered with an empty authorization code",
        ),
        (
            vec![
                granted(),
                Reply::json(400, &json!({ "error": BODY_MARKER })),
            ],
            "the token endpoint answered 400",
        ),
        (
            vec![granted(), Reply::bytes("text/html", BODY_MARKER.as_bytes())],
            "the token endpoint did not answer with tokens",
        ),
        (
            vec![
                granted(),
                Reply::json(200, &json!({ "access_token": "at" })),
            ],
            "the token endpoint answered without a refresh token",
        ),
        (
            vec![granted(), Reply::json(200, &json!({ "refresh_token": "" }))],
            "the token endpoint answered without a refresh token",
        ),
    ];
    for (replies, reason) in cases {
        let server = RecordingServer::start().await.unwrap();
        for reply in replies {
            server.queue(reply);
        }
        let shown = provider_error(chatgpt(&server).poll(&handle()).await);
        assert!(shown.ends_with(reason), "{reason}: {shown}");
        for leaked in [BODY_MARKER, AUTH_CODE, VERIFIER] {
            assert!(!shown.contains(leaked), "{leaked} leaked: {shown}");
        }
    }
}

#[tokio::test]
async fn a_chatgpt_handle_that_is_not_the_flows_own_is_refused_before_any_request() {
    let server = RecordingServer::start().await.unwrap();
    server.queue(granted());

    let shown = provider_error(
        chatgpt(&server)
            .poll(&resume_of(&SecretValue::new("not the flow's device code")))
            .await,
    );

    assert_eq!(shown, "the flow handle is unusable");
    assert!(server.requests().is_empty());
}

#[tokio::test]
async fn a_chatgpt_flow_needs_the_token_path_a_client_and_an_endpoint_the_policy_admits() {
    let server = RecordingServer::start().await.unwrap();
    for (egress, endpoint, client, reason) in [
        (
            local(),
            url(&server, "/token"),
            CLIENT_ID,
            "the ChatGPT device flow is not configured",
        ),
        (
            local(),
            url(&server, "/oauth/token"),
            "",
            "the ChatGPT device flow is not configured",
        ),
        (
            public(),
            url(&server, "/oauth/token"),
            CLIENT_ID,
            "the token endpoint must use https",
        ),
        (
            public(),
            Url::parse("https://127.0.0.1/oauth/token").unwrap(),
            CLIENT_ID,
            "the token endpoint is refused by the url policy",
        ),
    ] {
        assert_eq!(
            ChatgptPersonalFlow::new(egress, endpoint.clone(), client.to_owned()).err(),
            Some(CloudAuthError::Token(reason.to_owned())),
            "{endpoint} {client:?}"
        );
    }
    let flow = ChatgptPersonalFlow::new(
        public(),
        Url::parse("https://auth.openai.com/oauth/token").unwrap(),
        CLIENT_ID.to_owned(),
    )
    .unwrap();
    assert_eq!(flow.host(), "auth.openai.com");
    let shown = format!("{flow:?}");
    assert!(
        shown.contains("auth.openai.com") && !shown.contains(CLIENT_ID),
        "{shown}"
    );
}

fn identity(server: &RecordingServer) -> GithubIdentity {
    GithubIdentity::new(local(), url(server, "/user")).unwrap()
}

#[tokio::test]
async fn the_github_login_is_read_with_the_users_token() {
    let server = RecordingServer::start().await.unwrap();
    server.queue(Reply::json(200, &json!({ "login": "octocat", "id": 1 })));
    let lookup = identity(&server);

    assert_eq!(
        lookup.login(&SecretValue::new(GITHUB_TOKEN)).await,
        Some("octocat".to_owned())
    );

    let request = &server.requests()[0];
    assert_eq!(request.method, "GET");
    assert_eq!(request.path, "/user");
    assert_eq!(
        request.header("authorization"),
        Some(format!("token {GITHUB_TOKEN}").as_str())
    );
    assert_eq!(request.header("user-agent"), Some("litellm-gateway"));
    assert!(!format!("{lookup:?}").contains("127.0.0.1"));
    assert_eq!(
        GithubIdentity::github_url().unwrap().as_str(),
        "https://api.github.com/user"
    );
}

#[tokio::test]
async fn a_github_login_that_cannot_be_read_is_none_and_the_connection_goes_on() {
    for reply in [
        Reply::json(401, &json!({ "login": "octocat" })),
        Reply::json(200, &json!({ "login": "" })),
        Reply::json(200, &json!({ "name": "no login" })),
        Reply::bytes("text/html", BODY_MARKER.as_bytes()),
    ] {
        let server = RecordingServer::start().await.unwrap();
        server.queue(reply);
        assert_eq!(
            identity(&server)
                .login(&SecretValue::new(GITHUB_TOKEN))
                .await,
            None
        );
    }
    let closed = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let unreachable = GithubIdentity::new(
        local(),
        Url::parse(&format!("http://{closed}/user")).unwrap(),
    )
    .unwrap();
    assert_eq!(
        unreachable.login(&SecretValue::new(GITHUB_TOKEN)).await,
        None
    );
}

#[test]
fn a_github_account_endpoint_goes_through_the_url_policy() {
    assert_eq!(
        GithubIdentity::new(public(), Url::parse("https://127.0.0.1/user").unwrap()).err(),
        Some(CloudAuthError::Token(
            "the token endpoint is refused by the url policy".to_owned()
        ))
    );
}

fn github_flow(server: &RecordingServer, identity: Option<GithubIdentity>) -> GithubPersonalFlow {
    GithubPersonalFlow::new(
        DeviceFlow::new(
            local(),
            url(server, "/login/device/code"),
            url(server, "/login/oauth/access_token"),
            "client-1".to_owned(),
            Vec::new(),
        )
        .unwrap(),
        CopilotTokenExchange::new(local(), url(server, "/copilot_internal/v2/token")).unwrap(),
        identity,
        "github.com".to_owned(),
    )
}

fn github_resume() -> FlowResume {
    FlowResume {
        device_code: SecretValue::new("device-code-0123"),
        verification_uri: "https://github.com/login/device".to_owned(),
        interval_s: 5,
        expires_in_s: 900,
    }
}

#[tokio::test]
async fn a_granted_github_connection_carries_the_accounts_login() {
    let server = RecordingServer::start().await.unwrap();
    server.queue(Reply::json(200, &json!({ "access_token": GITHUB_TOKEN })));
    server.queue(Reply::json(
        200,
        &json!({ "token": "tid=seat", "expires_at": 1_900_000_000 }),
    ));
    server.queue(Reply::json(200, &json!({ "login": "octocat" })));
    let flow = github_flow(&server, Some(identity(&server)));

    let FlowPoll::Granted { token, login } = flow.poll(&github_resume()).await.unwrap() else {
        panic!("not granted");
    };

    assert_eq!(
        token.expose(),
        GITHUB_TOKEN,
        "the GitHub token is stored, not the seat token"
    );
    assert_eq!(login.as_deref(), Some("octocat"));
    let paths: Vec<String> = server.requests().into_iter().map(|r| r.path).collect();
    assert_eq!(
        paths,
        [
            "/login/oauth/access_token",
            "/copilot_internal/v2/token",
            "/user"
        ]
    );
}

#[tokio::test]
async fn a_seat_check_that_fails_fails_the_poll_and_stores_nothing() {
    let server = RecordingServer::start().await.unwrap();
    server.queue(Reply::json(200, &json!({ "access_token": GITHUB_TOKEN })));
    server.queue(Reply::json(502, &json!({ "message": BODY_MARKER })));
    let flow = github_flow(&server, Some(identity(&server)));

    let shown = provider_error(flow.poll(&github_resume()).await);

    assert!(
        shown.ends_with("the token endpoint answered 502"),
        "{shown}"
    );
    assert!(!shown.contains(BODY_MARKER) && !shown.contains(GITHUB_TOKEN));
    assert_eq!(
        server.requests().len(),
        2,
        "no login is read for a failed seat check"
    );
}

fn origins() -> PersonalOrigins {
    PersonalOrigins::new(
        &["acme.ghe.com".to_owned()],
        Url::parse(COPILOT_TOKEN_URL).unwrap(),
    )
    .unwrap()
}

fn settings(token_endpoint: &Url) -> PersonalSettings<'_> {
    PersonalSettings {
        token_endpoint,
        client_id: "client-1",
        scopes: &[],
    }
}

#[test]
fn a_connector_builds_each_providers_flow_bound_to_its_pinned_host() {
    let connector = PersonalConnector::new(public(), origins());
    for (provider, endpoint, host) in [
        (
            "github_copilot",
            "https://github.com/login/oauth/access_token",
            "github.com",
        ),
        (
            "github_copilot",
            "https://acme.ghe.com/login/oauth/access_token",
            "acme.ghe.com",
        ),
        (
            "chatgpt",
            "https://auth.openai.com/oauth/token",
            "auth.openai.com",
        ),
    ] {
        let endpoint = Url::parse(endpoint).unwrap();
        let flow = connector
            .flow(provider, settings(&endpoint))
            .unwrap_or_else(|error| panic!("{provider} {endpoint}: {error}"));
        assert_eq!(flow.host(), host);
    }
    let endpoint = Url::parse("https://auth.openai.com/oauth/token").unwrap();
    assert!(matches!(
        connector.flow("xai", settings(&endpoint)),
        Err(FlowError::NotConfigured)
    ));
    let shown = format!("{connector:?}");
    assert!(shown.contains("acme.ghe.com"), "{shown}");
}
