//! The vendor drivers of plan Task 54 that have public documentation (akto, repelloai; design
//! §8.20.10) against the local fake vendor. Request shapes follow the public references cited in
//! each driver (read 2026-11-21). The assertions are about our invariants: which credential goes
//! out, when a request is blocked, that an answer we cannot read never allows, and that a held
//! request is never waved through.

use litellm_domain::guardrails::Mode;
use litellm_domain::guardrails::failure::DriverFailure;
use litellm_domain::guardrails::input::{Direction, McpCall, McpPayload};
use litellm_domain::guardrails::verdict::Verdict;
use litellm_infra_guardrails_saas::akto::AktoDriver;
use litellm_infra_guardrails_saas::repello::RepelloDriver;
use litellm_infra_guardrails_saas::straiker::StraikerDriver;
use litellm_ports::guardrail::{GuardrailDriver, ResolvedGuardrail};
use litellm_test_suite::fake_guardrail_vendor::{Behavior, FakeGuardrailVendor};
use litellm_util::secret::SecretValue;
use serde_json::{Value, json};

use super::saas_s1::{at, base, body, keyed, refused_at, run, run_mcp, run_with, with_extra};

const KEY: &str = "test-only-vendor-key";

fn akto_config(vendor: &FakeGuardrailVendor, extra: &Value) -> Value {
    with_extra(base(vendor, &json!({})), extra)
}

fn repello_config(vendor: &FakeGuardrailVendor, extra: &Value) -> Value {
    with_extra(
        base(vendor, &json!({})),
        &with_extra(json!({ "asset_id": "asset-1" }), extra),
    )
}

fn all(
    vendor: &FakeGuardrailVendor,
    extra: &Value,
) -> Vec<(Box<dyn GuardrailDriver>, ResolvedGuardrail)> {
    vec![
        (
            Box::new(AktoDriver::new()),
            keyed(with_extra(akto_config(vendor, &json!({})), extra)),
        ),
        (
            Box::new(RepelloDriver::new()),
            keyed(with_extra(repello_config(vendor, &json!({})), extra)),
        ),
    ]
}

fn word(verdict: &Verdict) -> &'static str {
    match verdict {
        Verdict::Allow => "allow",
        Verdict::Block(_) => "block",
        Verdict::Flag(_) => "flag",
        Verdict::Modify(_) => "modify",
        _ => "other",
    }
}

fn guardrails(result: Value) -> Value {
    json!({ "success": true, "data": { "success": true, "guardrailsResult": result } })
}

#[tokio::test]
async fn akto_sends_the_mirrored_exchange_with_the_three_flags_and_the_raw_token() {
    let vendor = FakeGuardrailVendor::start().await.unwrap();
    vendor.always(Behavior::Json(guardrails(json!({ "Allowed": true }))));
    let cfg = keyed(akto_config(
        &vendor,
        &json!({ "account_id": "42", "vxlan_id": "7" }),
    ));
    let driver = AktoDriver::new();
    run(&driver, &vendor, &cfg, &["question", "more"])
        .await
        .unwrap();
    run_with(
        &driver,
        &vendor,
        &cfg,
        Direction::Response,
        Mode::PostCall,
        &["reply"],
        None,
    )
    .await
    .unwrap();
    let seen = vendor.requests();
    assert_eq!(seen[0].path, at(&vendor, "api/http-proxy"));
    let query = seen[0].query.clone().unwrap();
    for flag in [
        "guardrails=true",
        "response_guardrails=true",
        "ingest_data=true",
    ] {
        assert!(query.split('&').any(|part| part == flag), "{query}");
    }
    assert_eq!(
        seen[0].headers["authorization"], KEY,
        "the token goes in as it is"
    );
    let sent = body(&seen[0]);
    assert_eq!(sent["akto_account_id"], "42");
    assert_eq!(sent["akto_vxlan_id"], "7");
    assert_eq!(sent["method"], "POST");
    assert!(sent["type"].is_null());
    for key in [
        "requestPayload",
        "responsePayload",
        "requestHeaders",
        "tag",
        "time",
    ] {
        assert!(
            sent[key].is_string(),
            "{key} is a string in the mirrored exchange"
        );
    }
    let request_body: Value =
        serde_json::from_str(sent["requestPayload"].as_str().unwrap()).unwrap();
    assert_eq!(request_body["body"], "question\nmore");
    let reply_body: Value =
        serde_json::from_str(body(&seen[1])["responsePayload"].as_str().unwrap()).unwrap();
    assert_eq!(reply_body["body"], "reply");
}

#[tokio::test]
async fn akto_blocks_unless_the_answer_says_it_is_allowed_or_only_an_alert() {
    let vendor = FakeGuardrailVendor::start().await.unwrap();
    let cfg = keyed(akto_config(&vendor, &json!({})));
    let driver = AktoDriver::new();
    for (result, expect) in [
        (json!({ "Allowed": true }), Ok("allow")),
        (json!({ "allowed": true }), Ok("allow")),
        (
            json!({ "Allowed": false, "behaviour": "block" }),
            Ok("block"),
        ),
        (json!({ "Allowed": false }), Ok("block")),
        (
            json!({ "Allowed": false, "behaviour": "something_new" }),
            Ok("block"),
        ),
        (
            json!({ "Allowed": false, "behaviour": "human_approval", "activityId": "a1" }),
            Ok("block"),
        ),
        (
            json!({ "Allowed": false, "behaviour": "alert" }),
            Ok("flag"),
        ),
        (json!({ "Allowed": false, "behaviour": "warn" }), Ok("flag")),
        (
            json!({ "Allowed": true, "Modified": true, "ModifiedPayload": "x" }),
            Err(DriverFailure::Error),
        ),
        (json!({}), Err(DriverFailure::Error)),
        (json!({ "Allowed": "yes" }), Err(DriverFailure::Error)),
    ] {
        vendor.always(Behavior::Json(guardrails(result.clone())));
        let got = run(&driver, &vendor, &cfg, &["hello"])
            .await
            .map(|v| word(&v));
        assert_eq!(got, expect, "{result}");
    }
    for answer in [
        json!({}),
        json!({ "data": {} }),
        json!({ "data": { "success": true } }),
    ] {
        vendor.always(Behavior::Json(answer.clone()));
        assert_eq!(
            run(&driver, &vendor, &cfg, &["hello"]).await,
            Err(DriverFailure::Error),
            "no guardrailsResult is no verdict: {answer}"
        );
    }
}

#[tokio::test]
async fn akto_reads_the_result_of_the_direction_of_the_call_when_both_flags_nest_them() {
    let vendor = FakeGuardrailVendor::start().await.unwrap();
    let cfg = keyed(akto_config(&vendor, &json!({})));
    let driver = AktoDriver::new();
    vendor.always(Behavior::Json(guardrails(json!({
        "requestResult": { "Allowed": true },
        "responseResult": { "Allowed": false, "behaviour": "block" },
    }))));
    assert!(matches!(
        run(&driver, &vendor, &cfg, &["hello"]).await,
        Ok(Verdict::Allow)
    ));
    assert!(matches!(
        run_with(
            &driver,
            &vendor,
            &cfg,
            Direction::Response,
            Mode::PostCall,
            &["hello"],
            None
        )
        .await,
        Ok(Verdict::Block(_))
    ));
}

#[tokio::test]
async fn akto_needs_its_own_host_and_numeric_ids() {
    let vendor = FakeGuardrailVendor::start().await.unwrap();
    let driver = AktoDriver::new();
    let mut no_base = akto_config(&vendor, &json!({}));
    no_base.as_object_mut().unwrap().remove("api_base");
    assert_eq!(
        driver.validate(&keyed(no_base)).await,
        refused_at("."),
        "a missing api_base is named at the config root"
    );
    for (extra, path) in [
        (json!({ "account_id": "" }), "account_id"),
        (json!({ "account_id": "12a" }), "account_id"),
        (json!({ "vxlan_id": "-1" }), "vxlan_id"),
        (json!({ "surprise": 1 }), "surprise"),
    ] {
        assert_eq!(
            driver.validate(&keyed(akto_config(&vendor, &extra))).await,
            refused_at(path),
            "{extra}"
        );
    }
}

#[tokio::test]
async fn repello_verdicts_block_flag_allow_and_never_guess() {
    let vendor = FakeGuardrailVendor::start().await.unwrap();
    let cfg = keyed(repello_config(&vendor, &json!({})));
    let driver = RepelloDriver::new();
    for (answer, expect) in [
        (json!({ "verdict": "passed" }), Ok("allow")),
        (
            json!({ "verdict": "flagged", "policies_violated": [] }),
            Ok("flag"),
        ),
        (json!({ "verdict": "blocked" }), Ok("block")),
        (json!({}), Err(DriverFailure::Error)),
        (
            json!({ "verdict": "quarantined" }),
            Err(DriverFailure::Error),
        ),
        (json!({ "verdict": null }), Err(DriverFailure::Error)),
        (json!({ "verdict": true }), Err(DriverFailure::Error)),
    ] {
        vendor.always(Behavior::Json(answer.clone()));
        let got = run(&driver, &vendor, &cfg, &["hello"])
            .await
            .map(|v| word(&v));
        assert_eq!(got, expect, "{answer}");
    }
}

#[tokio::test]
async fn repello_scans_the_joined_text_of_its_direction_with_its_own_key_header() {
    let vendor = FakeGuardrailVendor::start().await.unwrap();
    vendor.always(Behavior::Json(json!({ "verdict": "passed" })));
    let cfg = keyed(repello_config(&vendor, &json!({})));
    let driver = RepelloDriver::new();
    run(&driver, &vendor, &cfg, &["one", "two"]).await.unwrap();
    run_with(
        &driver,
        &vendor,
        &cfg,
        Direction::Response,
        Mode::PostCall,
        &["reply"],
        None,
    )
    .await
    .unwrap();
    let seen = vendor.requests();
    assert_eq!(seen[0].path, at(&vendor, "sdk/v1/analyze/prompt"));
    assert_eq!(seen[0].headers["x-api-key"], KEY);
    assert!(seen[0].headers.get("authorization").is_none());
    assert_eq!(
        body(&seen[0]),
        json!({ "asset_id": "asset-1", "scan_data": { "prompt": "one\ntwo" } })
    );
    assert_eq!(seen[1].path, at(&vendor, "sdk/v1/analyze/response"));
    assert_eq!(
        body(&seen[1]),
        json!({ "asset_id": "asset-1", "scan_data": { "response": "reply" } })
    );
}

#[tokio::test]
async fn repello_needs_an_asset_id() {
    let vendor = FakeGuardrailVendor::start().await.unwrap();
    let driver = RepelloDriver::new();
    let mut missing = repello_config(&vendor, &json!({}));
    missing.as_object_mut().unwrap().remove("asset_id");
    assert_eq!(
        driver.validate(&keyed(missing)).await,
        refused_at("."),
        "a missing asset_id is named at the config root"
    );
    for (extra, path) in [
        (json!({ "asset_id": "" }), "asset_id"),
        (json!({ "policies": [] }), "policies"),
    ] {
        assert_eq!(
            driver
                .validate(&keyed(repello_config(&vendor, &extra)))
                .await,
            refused_at(path),
            "{extra}"
        );
    }
}

#[tokio::test]
async fn a_vendor_failure_never_allows_on_any_driver_of_the_batch() {
    for (behavior, failure) in [
        (Behavior::Status(400), DriverFailure::Error),
        (Behavior::Status(401), DriverFailure::Error),
        (Behavior::Status(429), DriverFailure::Error),
        (Behavior::Status(503), DriverFailure::Unreachable),
        (Behavior::Raw(b"not json".to_vec()), DriverFailure::Error),
    ] {
        let vendor = FakeGuardrailVendor::start().await.unwrap();
        vendor.always(behavior.clone());
        for (driver, cfg) in all(&vendor, &json!({})) {
            assert_eq!(
                run(driver.as_ref(), &vendor, &cfg, &["hello"]).await,
                Err(failure),
                "{} {behavior:?}",
                driver.name()
            );
        }
    }
}

#[tokio::test]
async fn an_endpoint_that_could_carry_a_credential_elsewhere_is_refused_by_every_driver() {
    let vendor = FakeGuardrailVendor::start().await.unwrap();
    let plain = vendor.base().unwrap().to_string();
    for (api_base, insecure) in [
        (plain.as_str(), false),
        ("ftp://vendor.example/api", true),
        ("https://user:pw@vendor.example/api", true),
        ("https://vendor.example/api?token=1", true),
        ("https://vendor.example/api#frag", true),
        ("not a url", true),
    ] {
        for (driver, cfg) in all(
            &vendor,
            &json!({ "api_base": api_base, "allow_insecure_http": insecure }),
        ) {
            assert_eq!(
                driver.validate(&cfg).await,
                refused_at("api_base"),
                "{} accepted {api_base} (insecure {insecure})",
                driver.name()
            );
        }
    }
}

#[tokio::test]
async fn no_driver_of_the_batch_can_use_the_host_identity_or_a_missing_key() {
    let vendor = FakeGuardrailVendor::start().await.unwrap();
    for key in ["role_arn", "profile", "use_default_credentials", "api_key"] {
        for (driver, cfg) in all(&vendor, &json!({ key: "x" })) {
            assert!(
                driver.validate(&cfg).await.is_err(),
                "{} accepted {key}",
                driver.name()
            );
        }
    }
    vendor.always(Behavior::Json(json!({ "verdict": "passed" })));
    for (driver, mut cfg) in all(&vendor, &json!({})) {
        for secrets in [vec![], vec![("api_key", "")], vec![("bearer_token", "x")]] {
            cfg.secrets = secrets
                .into_iter()
                .map(|(k, v)| (k.to_owned(), SecretValue::new(v)))
                .collect();
            assert!(driver.validate(&cfg).await.is_err(), "{}", driver.name());
            assert_eq!(
                run(driver.as_ref(), &vendor, &cfg, &["hello"]).await,
                Err(DriverFailure::Error),
                "{}",
                driver.name()
            );
        }
    }
    assert!(vendor.requests().is_empty());
}

#[tokio::test]
async fn a_redirect_never_carries_the_key_of_a_driver_to_another_address() {
    let count = all(&FakeGuardrailVendor::start().await.unwrap(), &json!({})).len();
    for index in 0..count {
        let vendor = FakeGuardrailVendor::start().await.unwrap();
        let landing = FakeGuardrailVendor::start().await.unwrap();
        vendor.always(Behavior::Redirect(landing.base().unwrap().to_string()));
        let (driver, cfg) = all(&vendor, &json!({})).into_iter().nth(index).unwrap();
        assert_eq!(
            run(driver.as_ref(), &vendor, &cfg, &["hello"]).await,
            Err(DriverFailure::Error),
            "{}",
            driver.name()
        );
        assert_eq!(vendor.requests().len(), 1, "{}", driver.name());
        assert!(
            landing.requests().is_empty(),
            "{} followed the redirect",
            driver.name()
        );
    }
}

#[tokio::test]
async fn akto_mcp_modes_use_mcp_input_and_output() {
    let driver = AktoDriver::new();
    let modes = driver.supported_modes();
    assert!(modes.contains(Mode::PreMcpCall) && modes.contains(Mode::PostMcpCall));
    assert!(
        !modes.contains(Mode::DuringMcpCall),
        "the reference checks an MCP call before and after it only"
    );
    let vendor = FakeGuardrailVendor::start().await.unwrap();
    vendor.always(Behavior::Json(guardrails(json!({
        "requestResult": { "Allowed": false, "behaviour": "block" },
        "responseResult": { "Allowed": false, "behaviour": "alert" },
    }))));
    let cfg = keyed(akto_config(&vendor, &json!({})));
    let call = |payload: McpPayload| McpCall {
        server: "srv-1".to_owned(),
        tool: "read_file".to_owned(),
        payload,
    };
    let arguments = json!({ "path": "/etc/passwd", "n": 3 });
    let before = run_mcp(
        &driver,
        &vendor,
        &cfg,
        Mode::PreMcpCall,
        call(McpPayload::Arguments(arguments.clone())),
        &[("/path", "/etc/passwd")],
    )
    .await
    .unwrap();
    assert_eq!(
        word(&before),
        "block",
        "the input is judged by requestResult"
    );
    let result = json!({
        "content": [
            { "type": "text", "text": "root:x:0:0" },
            { "type": "image", "data": "SU1BR0VCWVRFUw==", "mimeType": "image/png" },
        ],
    });
    let after = run_mcp(
        &driver,
        &vendor,
        &cfg,
        Mode::PostMcpCall,
        call(McpPayload::Result(result)),
        &[("/content/0/text", "root:x:0:0")],
    )
    .await
    .unwrap();
    assert_eq!(
        word(&after),
        "flag",
        "the output is judged by responseResult"
    );

    let seen = vendor.requests();
    assert_eq!(seen.len(), 2);
    let parsed = |sent: &Value, key: &str| -> Value {
        serde_json::from_str(sent[key].as_str().unwrap()).unwrap()
    };
    let input = body(&seen[0]);
    assert_eq!(seen[0].path, at(&vendor, "api/http-proxy"));
    assert_eq!(input["path"], "/mcp");
    assert_eq!(
        parsed(&input, "requestPayload"),
        json!({
            "jsonrpc": "2.0",
            "method": "tools/call",
            "params": { "name": "read_file", "arguments": arguments },
            "id": 1,
        }),
        "the MCP input is the tool call with its arguments"
    );
    assert_eq!(parsed(&input, "responsePayload"), json!({ "body": "" }));
    let tag = parsed(&input, "tag");
    assert_eq!(tag["tool_name"], "read_file");
    assert_eq!(tag["mcp_server_name"], "srv-1");
    assert_eq!(tag["call_type"], "tool_call");

    let output = body(&seen[1]);
    assert_eq!(output["path"], "/mcp");
    assert_eq!(
        parsed(&output, "responsePayload"),
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "result": { "content": [{ "type": "text", "text": "root:x:0:0" }] },
        }),
        "the MCP output is the text of the tool's result"
    );
    assert_eq!(
        parsed(&output, "requestPayload")["params"],
        json!({ "name": "read_file" })
    );
    let raw = String::from_utf8_lossy(&seen[1].body).into_owned();
    assert!(
        !raw.contains("SU1BR0VCWVRFUw=="),
        "content that is not text never leaves the gateway"
    );
}

#[tokio::test]
async fn a_call_without_text_makes_no_vendor_call() {
    let vendor = FakeGuardrailVendor::start().await.unwrap();
    vendor.always(Behavior::Json(json!({ "verdict": "blocked" })));
    for (driver, cfg) in all(&vendor, &json!({})) {
        for texts in [vec![], vec![""]] {
            let verdict = run(driver.as_ref(), &vendor, &cfg, &texts).await;
            assert!(matches!(verdict, Ok(Verdict::Allow)), "{}", driver.name());
        }
    }
    assert!(vendor.requests().is_empty());
}

/// The onyx key travels in the URL path (§8.20.10), so no failure of the driver over the
/// production egress may carry it into a log line, a span field or the error the caller sees. The
/// vendor runs on a runtime of its own threads, so the capture holds only what the gateway side
/// logged: the driver, the egress and the HTTP client with its connection tasks.
#[test]
fn onyx_key_in_url_path_never_appears_in_logs_errors_or_spans() {
    use std::sync::Arc;
    use std::time::Duration;

    use litellm_domain::integrations::IntegrationScope;
    use litellm_infra_guardrails_saas::onyx::OnyxDriver;
    use litellm_infra_http::{HttpClients, HttpConfig};
    use litellm_infra_integrations_core::{EgressConfig, EgressFactory};
    use litellm_ports::egress::EgressProvider;
    use litellm_test_suite::spans::LogCapture;

    use super::saas_s1::instance;

    let vendor_rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let vendor = vendor_rt.block_on(FakeGuardrailVendor::start()).unwrap();
    let closed = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let logs = LogCapture::install();
    tracing::info!("onyx key probe: capture installed");
    let client_rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    client_rt.block_on(async {
        let factory = EgressFactory::new(
            Arc::new(HttpClients::new(HttpConfig::default()).unwrap()),
            EgressConfig {
                allow_private: vec!["127.0.0.0/8".parse().unwrap()],
                request_timeout: Duration::from_millis(300),
            },
        );
        let reachable = keyed(base(&vendor, &json!({})));
        let egress = factory
            .egress_for(&IntegrationScope::Global, &vendor.base().unwrap(), None)
            .unwrap();
        let check = |cfg: &ResolvedGuardrail, egress: &Arc<dyn litellm_ports::egress::Egress>| {
            let cfg = cfg.clone();
            let egress = Arc::clone(egress);
            async move {
                super::cloud_a::run(
                    &OnyxDriver::new(),
                    &cfg,
                    egress.as_ref(),
                    Direction::Request,
                    Mode::PreCall,
                    &["hello"],
                )
                .await
            }
        };

        vendor.always(Behavior::Json(json!({ "allowed": true })));
        assert!(matches!(
            check(&reachable, &egress).await,
            Ok(Verdict::Allow)
        ));
        assert!(
            vendor.requests()[0].path.contains(KEY),
            "the key went out in the path, so the probes below exercise it"
        );
        let failing = [
            Behavior::Status(502),
            Behavior::Status(401),
            Behavior::Raw(b"not json".to_vec()),
            Behavior::Json(json!({ "unexpected": true })),
            Behavior::Delayed(
                Duration::from_secs(2),
                Box::new(Behavior::Json(json!({ "allowed": true }))),
            ),
            Behavior::Truncated,
            Behavior::Redirect(format!("{}/elsewhere", vendor.base().unwrap())),
        ];
        for (index, behavior) in failing.into_iter().enumerate() {
            vendor.always(behavior);
            let result = check(&reachable, &egress).await;
            assert!(result.is_err(), "failing answer {index}: {result:?}");
            assert!(
                !format!("{result:?}").contains(KEY),
                "failing answer {index}"
            );
        }

        let unreachable_base = url::Url::parse(&format!("http://{closed}/api")).unwrap();
        let unreachable = keyed(base(
            &vendor,
            &json!({ "api_base": unreachable_base.as_str() }),
        ));
        let down = factory
            .egress_for(&IntegrationScope::Global, &unreachable_base, None)
            .unwrap();
        let result = check(&unreachable, &down).await;
        assert!(result.is_err(), "{result:?}");
        assert!(!format!("{result:?}").contains(KEY));

        let invalid = instance(
            base(&vendor, &json!({})),
            Some(("api_key", "test-only/vendor-key")),
        );
        assert!(check(&invalid, &egress).await.is_err());
    });
    let text = logs.text();
    assert!(
        text.contains("onyx key probe"),
        "the capture saw this thread's logs"
    );
    assert!(!text.contains(KEY), "{text}");
    assert!(!text.contains("test-only/vendor-key"), "{text}");
    drop(vendor);
    vendor_rt.shutdown_timeout(Duration::from_secs(1));
}

/// Ruling 253: a Straiker control in detect mode fires into `controls` and leaves the decision at
/// `NONE`; the gateway records the detection and never blocks on it (the reference's semantics).
#[tokio::test]
async fn straiker_detect_mode_only_records() {
    let vendor = FakeGuardrailVendor::start().await.unwrap();
    let cfg = keyed(base(&vendor, &json!({})));
    let driver = StraikerDriver::new();
    vendor.always(Behavior::Json(
        json!({ "action": "NONE", "controls": ["email_address", "pii", "bad:label"] }),
    ));
    let Verdict::Flag(detection) = run(&driver, &vendor, &cfg, &["mail me at a@b.test"])
        .await
        .unwrap()
    else {
        panic!("a detect-mode control is recorded as a flag");
    };
    let categories: Vec<&str> = detection.categories.iter().map(|c| c.as_str()).collect();
    assert_eq!(
        categories,
        vec!["email_address", "pii", "straiker"],
        "a control name that is no label is kept as the driver's category"
    );
    for quiet in [
        json!({ "action": "NONE" }),
        json!({ "action": "NONE", "controls": [] }),
    ] {
        vendor.always(Behavior::Json(quiet.clone()));
        let verdict = run(&driver, &vendor, &cfg, &["x"]).await.unwrap();
        assert_eq!(verdict, Verdict::Allow, "{quiet}");
    }
    for unreadable in [
        json!({ "action": "NONE", "controls": "pii" }),
        json!({ "action": "NONE", "controls": [1] }),
    ] {
        vendor.always(Behavior::Json(unreadable.clone()));
        let result = run(&driver, &vendor, &cfg, &["x"]).await;
        assert_eq!(result, Err(DriverFailure::Error), "{unreadable}");
    }
    vendor.always(Behavior::Json(
        json!({ "action": "BLOCKED", "controls": ["pii"], "blocked_by": ["pii"] }),
    ));
    let blocked = run(&driver, &vendor, &cfg, &["x"]).await.unwrap();
    assert!(matches!(blocked, Verdict::Block(_)), "only a block blocks");
    assert!(driver.capabilities().flag);
}

/// Ruling 253 live acceptance: whether a Straiker v1 webhook answer names the detect-mode controls
/// in `controls`. Skips without its environment; listed in `docs/parity/live_debts.toml`.
mod live {
    use litellm_domain::guardrails::input::RequestFacts;
    use litellm_domain::integrations::IntegrationScope;
    use litellm_ports::egress::EgressProvider;
    use litellm_ports::guardrail::PiiVault;
    use litellm_test_suite::fake_guardrail_vendor::PublicEgressProvider;
    use url::Url;

    use super::super::saas_s1::{input_of, instance, run_on};
    use super::*;

    #[tokio::test]
    async fn straiker_detect_mode_roundtrip() {
        let Some(env) = litellm_test_suite::live::require(
            &litellm_test_suite::test_id!(),
            &["LITELLM_TEST_STRAIKER_API_KEY"],
        )
        .unwrap() else {
            return;
        };
        let base = "https://api.prod.straiker.ai";
        let egress = PublicEgressProvider
            .egress_for(&IntegrationScope::Global, &Url::parse(base).unwrap(), None)
            .unwrap();
        let cfg = instance(
            json!({}),
            Some(("api_key", &env["LITELLM_TEST_STRAIKER_API_KEY"])),
        );
        let input = input_of(Direction::Request, &["My email is someone@example.com"]);
        let verdict = run_on(
            egress.as_ref(),
            &StraikerDriver::new(),
            &cfg,
            (Mode::PreCall, &input),
            (&RequestFacts::default(), &PiiVault::default()),
        )
        .await;
        assert!(
            matches!(verdict, Ok(Verdict::Flag(_))),
            "a tenant whose email control is in detect mode records the detection: {verdict:?}"
        );
    }
}
