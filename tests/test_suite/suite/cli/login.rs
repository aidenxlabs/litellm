use std::sync::{Arc, Mutex};
use std::time::Duration;

use litellm_cli::oauth::device::{PollStep, next_step};
use litellm_cli::oauth::pkce::{Verifier, challenge_s256};
use litellm_cli::oauth::{
    AuthError, CliAuthDiscovery, aggregate_resource, check_discovery, login_device, login_loopback,
    parse_callback, refresh,
};
use litellm_cli::store::{CredentialStore, FileStore, StoredCredentials};
use litellm_test_suite::http_fixture::LocalHttp;
use litellm_util::secret::SecretValue;
use url::Url;

use super::Home;
use crate::client::fixture::{Reply, Script};

// RFC 7636 appendix B (checked 2026-12-02): this verifier has this S256 challenge.
#[test]
fn pkce_challenge_matches_rfc7636_vector() {
    let verifier = Verifier::from_text("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk");
    assert_eq!(
        challenge_s256(&verifier),
        "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
    );
    assert_ne!(Verifier::generate().as_str(), Verifier::generate().as_str());
}

fn state() -> SecretValue {
    SecretValue::new("the-state")
}

#[test]
fn callback_accepts_the_code_only_with_the_right_state_and_path() {
    let good = "GET /callback?code=abc&state=the-state HTTP/1.1\r\nHost: x\r\n\r\n";
    assert_eq!(parse_callback(good, &state()).unwrap().expose(), "abc");
    let wrong_state = "GET /callback?code=abc&state=other HTTP/1.1\r\n\r\n";
    assert!(matches!(
        parse_callback(wrong_state, &state()),
        Err(AuthError::Callback(_))
    ));
    let no_state = "GET /callback?code=abc HTTP/1.1\r\n\r\n";
    assert!(parse_callback(no_state, &state()).is_err());
    let other_path = "GET /favicon.ico HTTP/1.1\r\n\r\n";
    assert!(matches!(
        parse_callback(other_path, &state()),
        Err(AuthError::UnexpectedPath)
    ));
    let denied = "GET /callback?error=access_denied&state=the-state HTTP/1.1\r\n\r\n";
    assert!(matches!(
        parse_callback(denied, &state()),
        Err(AuthError::Denied)
    ));
    let post = "POST /callback?code=abc&state=the-state HTTP/1.1\r\n\r\n";
    assert!(parse_callback(post, &state()).is_err());
}

fn discovery(methods: &[&str], version: u32) -> CliAuthDiscovery {
    CliAuthDiscovery {
        contract_version: version,
        issuer: "http://127.0.0.1".into(),
        authorization_endpoint: "http://127.0.0.1/authorize".into(),
        token_endpoint: "http://127.0.0.1/token".into(),
        device_authorization_endpoint: "http://127.0.0.1/oauth/device_authorization".into(),
        revocation_endpoint: "http://127.0.0.1/revoke".into(),
        code_challenge_methods_supported: methods.iter().map(|m| (*m).to_owned()).collect(),
    }
}

#[test]
fn discovery_without_s256_is_refused() {
    assert!(check_discovery(&discovery(&["S256"], 1)).is_ok());
    for methods in [&["plain"][..], &[][..]] {
        let err = check_discovery(&discovery(methods, 1)).unwrap_err();
        assert!(
            matches!(&err, AuthError::Contract(m) if m == "the gateway does not offer S256"),
            "{methods:?}: {err:?}"
        );
    }
    let err = check_discovery(&discovery(&["S256"], 2)).unwrap_err();
    assert!(
        matches!(&err, AuthError::Contract(m) if m == "contract version 2 is not supported"),
        "{err:?}"
    );
}

#[test]
fn device_flow_handles_pending_slow_down_expired_and_denied() {
    let five = Duration::from_secs(5);
    assert_eq!(
        next_step("authorization_pending", five),
        PollStep::Wait(five)
    );
    assert_eq!(
        next_step("slow_down", five),
        PollStep::Wait(Duration::from_secs(10))
    );
    assert_eq!(next_step("expired_token", five), PollStep::Expired);
    assert_eq!(next_step("access_denied", five), PollStep::Denied);
    assert_eq!(next_step("invalid_client", five), PollStep::Fail);
}

#[test]
fn endpoints_on_another_origin_are_refused() {
    let base = Url::parse("http://127.0.0.1:4000").unwrap();
    assert_eq!(
        litellm_cli::oauth::endpoint_path(&base, "http://127.0.0.1:4000/token").unwrap(),
        "/token"
    );
    assert!(litellm_cli::oauth::endpoint_path(&base, "http://127.0.0.1:4001/token").is_err());
    assert!(litellm_cli::oauth::endpoint_path(&base, "https://evil.test/token").is_err());
}

fn gateway_discovery(origin: &str) -> CliAuthDiscovery {
    let mut found = discovery(&["S256"], 1);
    found.issuer = origin.to_owned();
    found.authorization_endpoint = format!("{origin}/authorize");
    found.token_endpoint = format!("{origin}/token");
    found.device_authorization_endpoint = format!("{origin}/oauth/device_authorization");
    found.revocation_endpoint = format!("{origin}/revoke");
    found
}

// The gateway side is a scripted HTTP peer that answers the OAuth wire format; the browser is
// played by an HTTP client that follows the redirect_uri of the authorization URL.
async fn login_with_browser(
    state_override: Option<&str>,
) -> (
    Result<StoredCredentials, AuthError>,
    Vec<String>,
    Option<String>,
) {
    let script = Script::start(|seen| match seen.target.as_str() {
        "/register" => Reply::json(201, r#"{"client_id":"cid-1"}"#),
        "/token" => Reply::json(
            200,
            r#"{"access_token":"at-1","refresh_token":"rt-1","expires_in":3600}"#,
        ),
        _ => Reply::json(404, "{}"),
    })
    .await;
    let base = script.url();
    let origin = base.as_str().trim_end_matches('/').to_owned();
    let client = script.client();
    let seen_url: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let slot = Arc::clone(&seen_url);
    let state_override = state_override.map(str::to_owned);
    let show = move |url: &str| {
        *slot.lock().unwrap() = Some(url.to_owned());
        let url = url.to_owned();
        let state_override = state_override.clone();
        tokio::spawn(async move {
            let parsed = Url::parse(&url).unwrap();
            let pairs: std::collections::BTreeMap<_, _> =
                parsed.query_pairs().into_owned().collect();
            let state = state_override.unwrap_or_else(|| pairs["state"].clone());
            let callback = format!("{}?code=the-code&state={state}", pairs["redirect_uri"]);
            let browser = LocalHttp::new(Duration::from_secs(30)).unwrap();
            if let Err(error) = browser.get(&callback, &[]).await {
                eprintln!("test browser: {error}");
            }
        });
    };
    let result = login_loopback(&client, &base, &gateway_discovery(&origin), &show).await;
    let authorize_url = seen_url.lock().unwrap().clone();
    let bodies = script
        .seen()
        .iter()
        .map(|s| String::from_utf8_lossy(&s.body).into_owned())
        .collect();
    (result, bodies, authorize_url)
}

#[tokio::test]
async fn loopback_login_exchanges_the_code_with_the_verifier() {
    let (result, bodies, _) = login_with_browser(None).await;
    let creds = result.unwrap();
    assert_eq!(creds.access_token.expose(), "at-1");
    let token_request = bodies
        .iter()
        .find(|b| b.contains("grant_type=authorization_code"))
        .unwrap();
    assert!(token_request.contains("code=the-code") && token_request.contains("code_verifier="));
}

#[tokio::test]
async fn loopback_callback_rejects_wrong_state_and_the_login_fails() {
    let (result, bodies, _) = login_with_browser(Some("forged")).await;
    assert!(matches!(result, Err(AuthError::Callback(_))));
    assert!(
        !bodies
            .iter()
            .any(|b| b.contains("grant_type=authorization_code"))
    );
}

fn saved_creds(home: &Home) -> (FileStore, StoredCredentials) {
    let store = FileStore::new(&home.config_dir());
    let creds = StoredCredentials {
        client_id: "cid-1".into(),
        access_token: SecretValue::new("old-at"),
        refresh_token: Some(SecretValue::new("old-rt")),
        expires_at: 1,
        subject: "u1".into(),
    };
    store.save("default", &creds).unwrap();
    (store, creds)
}

#[tokio::test]
async fn refresh_persists_rotated_token_before_use() {
    let script = Script::start(|_| {
        Reply::json(
            200,
            r#"{"access_token":"new-at","refresh_token":"new-rt","expires_in":3600}"#,
        )
    })
    .await;
    let home = Home::new("cli_refresh_rotates");
    let (store, creds) = saved_creds(&home);
    let base = script.url();
    let origin = base.as_str().trim_end_matches('/').to_owned();
    let renewed = refresh(
        &script.client(),
        &base,
        &gateway_discovery(&origin),
        &store,
        "default",
        &creds,
    )
    .await
    .unwrap();
    assert_eq!(renewed.access_token.expose(), "new-at");
    let on_disk = store.load("default").unwrap().unwrap();
    assert_eq!(on_disk.refresh_token.unwrap().expose(), "new-rt");
    assert_eq!(on_disk.subject, "u1");
}

#[tokio::test]
async fn refresh_reuse_error_clears_credentials_and_exits_3() {
    let script = Script::start(|_| Reply::json(400, r#"{"error":"invalid_grant"}"#)).await;
    let home = Home::new("cli_refresh_invalid_grant");
    let (store, creds) = saved_creds(&home);
    let base = script.url();
    let origin = base.as_str().trim_end_matches('/').to_owned();
    let error = refresh(
        &script.client(),
        &base,
        &gateway_discovery(&origin),
        &store,
        "default",
        &creds,
    )
    .await
    .unwrap_err();
    assert!(matches!(error, AuthError::NotLoggedIn));
    assert!(store.load("default").unwrap().is_none());
    let cli_error = litellm_cli::exit::CliError::from(error);
    assert_eq!(cli_error.exit as u8, 3);
}

fn form_value(body: &str, key: &str) -> Option<String> {
    url::form_urlencoded::parse(body.as_bytes())
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.into_owned())
}

// The management API admits a CLI token only for the aggregate resource `{public_base}/mcp`
// (E-T1-6, server lane 8318a095b1), so the authorization code flow asks for it twice: in the
// authorization request and in the code exchange.
#[tokio::test]
async fn authorization_code_login_requests_the_aggregate_resource_and_admin_scopes() {
    let (result, bodies, authorize_url) = login_with_browser(None).await;
    result.unwrap();
    let authorize = Url::parse(&authorize_url.unwrap()).unwrap();
    let pairs: std::collections::BTreeMap<_, _> = authorize.query_pairs().into_owned().collect();
    let resource = pairs["resource"].clone();
    assert!(
        resource.ends_with("/mcp") && !resource.contains("//mcp"),
        "{resource}"
    );
    assert_eq!(pairs["scope"], "admin:read admin:write");
    let exchange = bodies
        .iter()
        .find(|b| b.contains("grant_type=authorization_code"))
        .unwrap();
    assert_eq!(form_value(exchange, "resource").unwrap(), resource);
}

// The device code is the grant's secret: `{:?}` of the device start shows the user code the user
// types, never the device code (C1-6).
#[test]
fn device_start_debug_never_shows_the_device_code() {
    let start: litellm_cli::oauth::DeviceStart = serde_json::from_str(
        r#"{"device_code":"dc-canary-41f7","user_code":"UC-1","verification_uri":"http://x/device","expires_in":600}"#,
    )
    .unwrap();
    let debug = format!("{start:?}");
    assert!(!debug.contains("dc-canary-41f7"), "{debug}");
    assert!(debug.contains("UC-1"), "{debug}");
    assert_eq!(start.device_code.expose(), "dc-canary-41f7");
}

#[tokio::test]
async fn device_login_requests_the_aggregate_resource_and_admin_scopes() {
    let script = Script::start(|seen| match seen.target.as_str() {
        "/register" => Reply::json(201, r#"{"client_id":"cid-1"}"#),
        "/oauth/device_authorization" => Reply::json(
            200,
            r#"{"device_code":"dc","user_code":"UC","verification_uri":"http://x/device","expires_in":600,"interval":0}"#,
        ),
        "/token" => Reply::json(200, r#"{"access_token":"at","expires_in":3600}"#),
        _ => Reply::json(404, "{}"),
    })
    .await;
    let base = script.url();
    let origin = base.as_str().trim_end_matches('/').to_owned();
    let found = gateway_discovery(&origin);
    login_device(&script.client(), &base, &found, &|_| {})
        .await
        .unwrap();
    let start = script
        .seen()
        .into_iter()
        .find(|s| s.target == "/oauth/device_authorization")
        .unwrap();
    let body = String::from_utf8(start.body).unwrap();
    assert_eq!(
        form_value(&body, "resource").unwrap(),
        aggregate_resource(&found)
    );
    assert_eq!(
        form_value(&body, "scope").unwrap(),
        "admin:read admin:write"
    );
}

#[test]
fn the_aggregate_resource_is_the_issuer_with_the_mcp_path() {
    let mut found = discovery(&["S256"], 1);
    found.issuer = "https://gw.example.test/".into();
    assert_eq!(aggregate_resource(&found), "https://gw.example.test/mcp");
}

#[test]
fn an_endpoint_with_a_query_keeps_it() {
    let base = Url::parse("http://127.0.0.1:4000").unwrap();
    assert_eq!(
        litellm_cli::oauth::endpoint_path(&base, "http://127.0.0.1:4000/token?tenant=a").unwrap(),
        "/token?tenant=a"
    );
}

/// What the test browser does at the loopback listener, in order.
#[derive(Clone, Copy, Debug)]
enum Visit {
    /// Connects and closes without sending a request.
    Empty,
    /// Asks for `/favicon.ico`, as a browser does.
    Favicon,
    /// Follows the redirect with the right state.
    Callback,
}

async fn loopback_with(visits: Vec<Visit>) -> (Result<StoredCredentials, AuthError>, Vec<u16>) {
    let script = Script::start(|seen| match seen.target.as_str() {
        "/register" => Reply::json(201, r#"{"client_id":"cid-1"}"#),
        "/token" => Reply::json(
            200,
            r#"{"access_token":"at-1","refresh_token":"rt-1","expires_in":3600}"#,
        ),
        _ => Reply::json(404, "{}"),
    })
    .await;
    let base = script.url();
    let origin = base.as_str().trim_end_matches('/').to_owned();
    let statuses: Arc<Mutex<Vec<u16>>> = Arc::new(Mutex::new(Vec::new()));
    let record = Arc::clone(&statuses);
    let show = move |url: &str| {
        let url = url.to_owned();
        let visits = visits.clone();
        let record = Arc::clone(&record);
        tokio::spawn(async move {
            let parsed = Url::parse(&url).unwrap();
            let pairs: std::collections::BTreeMap<_, _> =
                parsed.query_pairs().into_owned().collect();
            let redirect = Url::parse(&pairs["redirect_uri"]).unwrap();
            let browser = LocalHttp::new(Duration::from_secs(30)).unwrap();
            for visit in visits {
                let target = match visit {
                    Visit::Empty => {
                        let address = format!(
                            "{}:{}",
                            redirect.host_str().unwrap(),
                            redirect.port().unwrap()
                        );
                        drop(tokio::net::TcpStream::connect(address).await.unwrap());
                        continue;
                    }
                    Visit::Favicon => redirect.join("/favicon.ico").unwrap().to_string(),
                    Visit::Callback => format!(
                        "{}?code=the-code&state={}",
                        pairs["redirect_uri"], pairs["state"]
                    ),
                };
                match browser.get(&target, &[]).await {
                    Ok(reply) => record.lock().unwrap().push(reply.status),
                    Err(error) => eprintln!("test browser: {error}"),
                }
            }
        });
    };
    let result = login_loopback(&script.client(), &base, &gateway_discovery(&origin), &show).await;
    let seen = statuses.lock().unwrap().clone();
    (result, seen)
}

#[tokio::test]
async fn loopback_answers_other_paths_404_and_still_takes_the_callback() {
    let (result, statuses) = loopback_with(vec![Visit::Favicon, Visit::Callback]).await;
    assert_eq!(result.unwrap().access_token.expose(), "at-1");
    assert_eq!(statuses.first(), Some(&404));
}

#[tokio::test]
async fn loopback_gives_up_after_too_many_requests_for_other_paths() {
    let (result, _) = loopback_with(vec![Visit::Favicon; 8]).await;
    assert!(
        matches!(&result, Err(AuthError::Callback(m)) if m == "too many unexpected requests"),
        "{result:?}"
    );
}

#[tokio::test]
async fn a_callback_connection_closed_before_a_request_ends_the_login() {
    let (result, _) = loopback_with(vec![Visit::Empty, Visit::Callback]).await;
    assert!(
        matches!(&result, Err(AuthError::Callback(m)) if m == "not a GET request"),
        "{result:?}"
    );
}

/// Runs the device login against a gateway whose token endpoint answers the `n`th poll with
/// `token(n)`. Returns the outcome and how often the token endpoint was polled.
async fn device_login_answering(
    expires_in: u64,
    token: impl Fn(usize) -> Reply + Send + Sync + 'static,
) -> (Result<StoredCredentials, AuthError>, usize) {
    let polls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counter = Arc::clone(&polls);
    let start = format!(
        r#"{{"device_code":"dc","user_code":"UC","verification_uri":"http://x/device","expires_in":{expires_in},"interval":0}}"#
    );
    let script = Script::start(move |seen| match seen.target.as_str() {
        "/register" => Reply::json(201, r#"{"client_id":"cid-1"}"#),
        "/oauth/device_authorization" => Reply::json(200, &start),
        "/token" => token(counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst)),
        _ => Reply::json(404, "{}"),
    })
    .await;
    let base = script.url();
    let origin = base.as_str().trim_end_matches('/').to_owned();
    let result = login_device(
        &script.client(),
        &base,
        &gateway_discovery(&origin),
        &|_| {},
    )
    .await;
    (result, polls.load(std::sync::atomic::Ordering::SeqCst))
}

fn oauth_error(code: &str) -> Reply {
    Reply::json(400, &format!(r#"{{"error":"{code}"}}"#))
}

#[tokio::test]
async fn device_login_polls_while_pending_and_stops_on_each_final_answer() {
    let (pending_then_ok, polls) = device_login_answering(600, |n| {
        if n == 0 {
            oauth_error("authorization_pending")
        } else {
            Reply::json(200, r#"{"access_token":"at-dev","expires_in":3600}"#)
        }
    })
    .await;
    assert_eq!(pending_then_ok.unwrap().access_token.expose(), "at-dev");
    assert_eq!(polls, 2);

    let (expired, _) = device_login_answering(600, |_| oauth_error("expired_token")).await;
    assert!(matches!(expired, Err(AuthError::Expired)), "{expired:?}");
    let (denied, _) = device_login_answering(600, |_| oauth_error("access_denied")).await;
    assert!(matches!(denied, Err(AuthError::Denied)), "{denied:?}");
    let (failed, _) = device_login_answering(600, |_| oauth_error("invalid_client")).await;
    assert!(
        matches!(&failed, Err(AuthError::Client(litellm_client::ClientError::Api(api))) if api.code == "invalid_client"),
        "{failed:?}"
    );
    let (unreadable, _) = device_login_answering(600, |_| Reply::json(200, "{}")).await;
    assert!(
        matches!(
            unreadable,
            Err(AuthError::Client(
                litellm_client::ClientError::Decode { .. }
            ))
        ),
        "{unreadable:?}"
    );
}

#[tokio::test]
async fn device_code_past_its_lifetime_expires_without_polling() {
    let (result, polls) = device_login_answering(0, |_| {
        Reply::json(200, r#"{"access_token":"at-dev","expires_in":3600}"#)
    })
    .await;
    assert!(matches!(result, Err(AuthError::Expired)), "{result:?}");
    assert_eq!(polls, 0);
}

#[tokio::test]
async fn refresh_without_a_refresh_token_logs_out_and_an_unreadable_answer_keeps_the_login() {
    let script = Script::start(|_| Reply::json(200, "{}")).await;
    let base = script.url();
    let origin = base.as_str().trim_end_matches('/').to_owned();
    let found = gateway_discovery(&origin);

    let home = Home::new("cli_refresh_without_refresh_token");
    let (store, mut creds) = saved_creds(&home);
    creds.refresh_token = None;
    store.save("default", &creds).unwrap();
    let error = refresh(&script.client(), &base, &found, &store, "default", &creds)
        .await
        .unwrap_err();
    assert!(matches!(error, AuthError::NotLoggedIn), "{error:?}");
    assert!(store.load("default").unwrap().is_none());
    assert!(
        script.seen().is_empty(),
        "nothing is sent without a refresh token"
    );

    let home = Home::new("cli_refresh_unreadable_answer");
    let (store, creds) = saved_creds(&home);
    let error = refresh(&script.client(), &base, &found, &store, "default", &creds)
        .await
        .unwrap_err();
    assert!(
        matches!(
            error,
            AuthError::Client(litellm_client::ClientError::Decode { .. })
        ),
        "{error:?}"
    );
    let kept = store.load("default").unwrap().unwrap();
    assert_eq!(kept.access_token.expose(), "old-at");
}

#[tokio::test]
async fn revoke_accepts_an_empty_answer_and_reports_a_server_error() {
    let empty = Script::start(|_| Reply {
        status: 200,
        headers: Vec::new(),
        body: Vec::new(),
    })
    .await;
    let base = empty.url();
    let origin = base.as_str().trim_end_matches('/').to_owned();
    let token = SecretValue::new("rt-1");
    litellm_cli::oauth::revoke(&empty.client(), &base, &gateway_discovery(&origin), &token)
        .await
        .unwrap();
    assert_eq!(empty.seen()[0].target, "/revoke");

    let failing = Script::start(|_| Reply::json(500, "{}")).await;
    let base = failing.url();
    let origin = base.as_str().trim_end_matches('/').to_owned();
    let error = litellm_cli::oauth::revoke(
        &failing.client(),
        &base,
        &gateway_discovery(&origin),
        &token,
    )
    .await
    .unwrap_err();
    assert!(
        matches!(
            error,
            AuthError::Client(litellm_client::ClientError::Server { status: 500 })
        ),
        "{error:?}"
    );
}

/// A gateway that answers the CLI login contract on the origin the request came to, plus
/// `/admin/v1/me`. The first login token is issued already expired, so the next command refreshes.
fn contract_gateway(seen: &crate::client::fixture::Seen) -> Reply {
    let origin = format!("http://{}", seen.headers["host"]);
    let body = String::from_utf8_lossy(&seen.body).into_owned();
    match (seen.method.as_str(), seen.target.as_str()) {
        ("GET", "/.well-known/litellm-cli-auth") => Reply::json(
            200,
            &serde_json::json!({
                "contract_version": 1,
                "issuer": origin,
                "authorization_endpoint": format!("{origin}/authorize"),
                "token_endpoint": format!("{origin}/token"),
                "device_authorization_endpoint": format!("{origin}/oauth/device_authorization"),
                "revocation_endpoint": format!("{origin}/revoke"),
                "code_challenge_methods_supported": ["S256"],
            })
            .to_string(),
        ),
        ("POST", "/register") => Reply::json(201, r#"{"client_id":"cid-cli"}"#),
        ("POST", "/oauth/device_authorization") => Reply::json(
            200,
            r#"{"device_code":"dc","user_code":"UC-CLI","verification_uri":"http://x/device","expires_in":600,"interval":0}"#,
        ),
        ("POST", "/token") if body.contains("grant_type=refresh_token") => Reply::json(
            200,
            r#"{"access_token":"at-renewed","refresh_token":"rt-renewed","expires_in":3600}"#,
        ),
        ("POST", "/token") => Reply::json(
            200,
            r#"{"access_token":"at-first","refresh_token":"rt-first","expires_in":0}"#,
        ),
        ("GET", "/admin/v1/me") => Reply::json(200, r#"{"user_id":"u-cli"}"#),
        ("POST", "/revoke") => Reply {
            status: 200,
            headers: Vec::new(),
            body: Vec::new(),
        },
        _ => Reply::json(404, "{}"),
    }
}

// The command path in process: `login --device` stores the login and the profile's gateway, the
// next command refreshes the expired token first, `logout` revokes and forgets it. The context
// gets the 0600 file store, so the run never reaches the system keyring (the binary opens the
// keyring on macOS and Windows), and a profile of its own keeps it apart from any other login.
#[tokio::test]
async fn device_login_then_refresh_on_use_then_logout_keep_the_file_store_in_step() {
    use clap::Parser as _;
    use litellm_cli::cmd::auth::{self, LoginArgs};
    use litellm_cli::cmd::{Cli, Ctx};
    let script = Script::start(contract_gateway).await;
    let home = Home::new("cli_login_device_commands");
    let profile = format!("login-{}", script.url().port().unwrap());
    let base = script.url();
    let config_dir = home.config_dir();
    let cli = Cli::try_parse_from([
        "litellm",
        "--config-dir",
        &config_dir.display().to_string(),
        "--base-url",
        base.as_str(),
        "--output",
        "json",
        "--profile",
        &profile,
        "whoami",
    ])
    .unwrap();
    let mut ctx = Ctx::new(&cli, Box::new(super::FixedEnv::of(&[]))).unwrap();
    ctx.store = Box::new(FileStore::new(&config_dir));
    let store = FileStore::new(&config_dir);

    auth::login(&ctx, &LoginArgs { device: true })
        .await
        .unwrap();
    let config = std::fs::read_to_string(config_dir.join("config.toml")).unwrap();
    assert!(
        config.contains(&profile) && config.contains("127.0.0.1"),
        "{config}"
    );
    let first = store.load(&profile).unwrap().unwrap();
    assert_eq!(first.client_id, "cid-cli");
    assert_eq!(first.access_token.expose(), "at-first");
    assert_eq!(first.refresh_token.as_ref().unwrap().expose(), "rt-first");
    assert_eq!(first.subject, "u-cli");

    auth::whoami(&ctx).await.unwrap();
    let seen = script.seen();
    let renewed = seen
        .iter()
        .position(|s| String::from_utf8_lossy(&s.body).contains("grant_type=refresh_token"))
        .unwrap();
    let last_me = seen
        .iter()
        .rposition(|s| s.target == "/admin/v1/me")
        .unwrap();
    assert!(renewed < last_me, "the refresh comes before the call");
    assert_eq!(seen[last_me].headers["authorization"], "Bearer at-renewed");
    let rotated = store.load(&profile).unwrap().unwrap();
    assert_eq!(rotated.access_token.expose(), "at-renewed");
    assert_eq!(
        rotated.refresh_token.as_ref().unwrap().expose(),
        "rt-renewed"
    );
    let config = std::fs::read_to_string(config_dir.join("config.toml")).unwrap();
    for secret in ["at-first", "rt-first", "at-renewed", "rt-renewed"] {
        assert!(!config.contains(secret), "{secret} leaked into config.toml");
    }

    auth::logout(&ctx).await.unwrap();
    let revoked: Vec<_> = script
        .seen()
        .into_iter()
        .filter(|s| s.target == "/revoke")
        .collect();
    assert_eq!(revoked.len(), 1);
    assert!(String::from_utf8_lossy(&revoked[0].body).contains("rt-renewed"));
    assert!(store.load(&profile).unwrap().is_none());
    auth::logout(&ctx).await.unwrap();
    let revokes = script
        .seen()
        .iter()
        .filter(|s| s.target == "/revoke")
        .count();
    assert_eq!(
        revokes, 1,
        "a second logout without a login revokes nothing"
    );
}
