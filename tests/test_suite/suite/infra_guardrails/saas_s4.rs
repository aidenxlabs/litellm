//! The vendor drivers of plan Task 55 that have public documentation (cisco_ai_defense,
//! panw_prisma_airs; design §8.20.10) against the local fake vendor. Request shapes follow the
//! public references cited in each driver (read 2026-11-21). The assertions are about our
//! invariants: which credential goes out, when a request is blocked, and that an answer we
//! cannot read never allows.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use ::xtask::gen_integrations::{GUARDRAIL_MANIFEST, parse_manifest};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use futures_util::future::join_all;
use litellm_domain::guardrails::Mode;
use litellm_domain::guardrails::failure::DriverFailure;
use litellm_domain::guardrails::input::{Direction, Role};
use litellm_domain::guardrails::verdict::Verdict;
use litellm_infra_guardrails_saas::cisco::CiscoAiDefenseDriver;
use litellm_infra_guardrails_saas::hiddenlayer::HiddenLayerDriver;
use litellm_infra_guardrails_saas::noma_v2::NomaV2Driver;
use litellm_infra_guardrails_saas::panw::PanwPrismaAirsDriver;
use litellm_ports::guardrail::{GuardrailDriver, ResolvedGuardrail};
use litellm_test_suite::fake_guardrail_vendor::{Behavior, FakeGuardrailVendor, Received};
use litellm_test_suite::spans::set_thread_default;
use litellm_test_suite::workspace_root;
use litellm_util::secret::SecretValue;
use serde_json::{Value, json};
use tracing_subscriber::fmt::MakeWriter;

use super::saas_s1::{at, base, body, keyed, message, refused_at, run, run_with, with_extra};

const KEY: &str = "test-only-vendor-key";

fn cisco_config(vendor: &FakeGuardrailVendor, extra: &Value) -> Value {
    with_extra(
        base(vendor, &json!({})),
        &with_extra(
            json!({ "enabled_rules": ["PII", "Prompt Injection"] }),
            extra,
        ),
    )
}

fn panw_config(vendor: &FakeGuardrailVendor, extra: &Value) -> Value {
    with_extra(
        base(vendor, &json!({})),
        &with_extra(json!({ "profile_name": "profile-1" }), extra),
    )
}

fn all(
    vendor: &FakeGuardrailVendor,
    extra: &Value,
) -> Vec<(Box<dyn GuardrailDriver>, ResolvedGuardrail)> {
    vec![
        (
            Box::new(CiscoAiDefenseDriver::new()),
            keyed(with_extra(cisco_config(vendor, &json!({})), extra)),
        ),
        (
            Box::new(PanwPrismaAirsDriver::new()),
            keyed(with_extra(panw_config(vendor, &json!({})), extra)),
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

#[tokio::test]
async fn cisco_sends_the_conversation_the_rules_and_its_own_key_header() {
    let vendor = FakeGuardrailVendor::start().await.unwrap();
    vendor.always(Behavior::Json(json!({ "is_safe": true })));
    let cfg = keyed(cisco_config(&vendor, &json!({})));
    run_with(
        &CiscoAiDefenseDriver::new(),
        &vendor,
        &cfg,
        Direction::Request,
        Mode::PreCall,
        &["rules", "question"],
        Some(vec![
            message(Role::System, "rules"),
            message(Role::User, "question"),
        ]),
    )
    .await
    .unwrap();
    let seen = vendor.requests().remove(0);
    assert_eq!(seen.path, at(&vendor, "api/v1/inspect/chat"));
    assert_eq!(seen.headers["x-cisco-ai-defense-api-key"], KEY);
    assert!(seen.headers.get("authorization").is_none());
    assert_eq!(
        body(&seen),
        json!({
            "messages": [
                { "role": "system", "content": "rules" },
                { "role": "user", "content": "question" },
            ],
            "config": { "enabled_rules": [{ "rule_name": "PII" }, { "rule_name": "Prompt Injection" }] },
        })
    );
}

#[tokio::test]
async fn cisco_decides_on_is_safe_alone_and_never_on_an_undocumented_action() {
    let vendor = FakeGuardrailVendor::start().await.unwrap();
    let blocking = keyed(cisco_config(&vendor, &json!({})));
    let monitor = keyed(cisco_config(&vendor, &json!({ "on_flagged": "monitor" })));
    let driver = CiscoAiDefenseDriver::new();
    for (cfg, answer, expect) in [
        (&blocking, json!({ "is_safe": true }), Ok("allow")),
        (
            &blocking,
            json!({ "is_safe": true, "action": "block" }),
            Ok("allow"),
        ),
        (&blocking, json!({ "is_safe": false }), Ok("block")),
        (
            &blocking,
            json!({ "is_safe": false, "action": "allow" }),
            Ok("block"),
        ),
        (&monitor, json!({ "is_safe": false }), Ok("flag")),
        (&monitor, json!({ "is_safe": true }), Ok("allow")),
        (&blocking, json!({}), Err(DriverFailure::Error)),
        (
            &blocking,
            json!({ "action": "allow" }),
            Err(DriverFailure::Error),
        ),
        (
            &blocking,
            json!({ "is_safe": "yes" }),
            Err(DriverFailure::Error),
        ),
        (
            &blocking,
            json!({ "is_safe": null }),
            Err(DriverFailure::Error),
        ),
    ] {
        vendor.always(Behavior::Json(answer.clone()));
        let got = run(&driver, &vendor, cfg, &["hello"])
            .await
            .map(|v| word(&v));
        assert_eq!(got, expect, "{answer}");
    }
}

#[tokio::test]
async fn cisco_needs_exactly_one_of_rules_or_an_integration_profile() {
    let vendor = FakeGuardrailVendor::start().await.unwrap();
    let driver = CiscoAiDefenseDriver::new();
    let cfg = |extra: Value| {
        let mut config = cisco_config(&vendor, &json!({}));
        config.as_object_mut().unwrap().remove("enabled_rules");
        keyed(with_extra(config, &extra))
    };
    for (extra, ok) in [
        (json!({}), false),
        (json!({ "enabled_rules": [] }), false),
        (json!({ "enabled_rules": ["PII"] }), true),
        (json!({ "enabled_rules": ["Made Up Rule"] }), false),
        (json!({ "integration_profile_id": "p" }), true),
        (
            json!({ "integration_profile_id": "p", "integration_profile_version": "2" }),
            true,
        ),
        (json!({ "integration_profile_id": "" }), false),
        (
            json!({ "integration_profile_id": "p", "enabled_rules": ["PII"] }),
            false,
        ),
        (
            json!({ "integration_profile_version": "2", "enabled_rules": ["PII"] }),
            false,
        ),
        (
            json!({ "on_flagged": "mask", "enabled_rules": ["PII"] }),
            false,
        ),
    ] {
        assert_eq!(
            driver.validate(&cfg(extra.clone())).await.is_ok(),
            ok,
            "{extra}"
        );
    }
    let vendor2 = FakeGuardrailVendor::start().await.unwrap();
    vendor2.always(Behavior::Json(json!({ "is_safe": true })));
    let profile = keyed(with_extra(
        {
            let mut c = cisco_config(&vendor2, &json!({}));
            c.as_object_mut().unwrap().remove("enabled_rules");
            c
        },
        &json!({ "integration_profile_id": "prof-9", "integration_profile_version": "3" }),
    ));
    run(&driver, &vendor2, &profile, &["hello"]).await.unwrap();
    assert_eq!(
        body(&vendor2.requests()[0])["config"],
        json!({ "integration_profile_id": "prof-9", "integration_profile_version": "3" })
    );
}

fn manifest_modes(id: &str) -> Vec<Mode> {
    let manifest = parse_manifest(
        &std::fs::read_to_string(workspace_root().join(GUARDRAIL_MANIFEST)).unwrap(),
    )
    .unwrap();
    let entry = manifest
        .driver
        .into_iter()
        .find(|entry| entry.id == id)
        .unwrap();
    entry
        .supported_modes
        .iter()
        .map(|name| {
            Mode::ALL
                .into_iter()
                .find(|mode| mode.name() == name.as_str())
                .unwrap()
        })
        .collect()
}

/// One check of `driver` in `mode`: the answer after the call, the request otherwise.
async fn check_in(
    driver: &dyn GuardrailDriver,
    vendor: &FakeGuardrailVendor,
    cfg: &ResolvedGuardrail,
    mode: Mode,
) -> Result<Verdict, DriverFailure> {
    let (direction, text) = match mode {
        Mode::PostCall => (Direction::Response, "answer"),
        _ => (Direction::Request, "hello"),
    };
    run_with(driver, vendor, cfg, direction, mode, &[text], None).await
}

#[tokio::test]
async fn monitor_mode_never_blocks() {
    let vendor = FakeGuardrailVendor::start().await.unwrap();
    let noma = |extra: Value| {
        keyed(with_extra(
            base(&vendor, &json!({ "application_id": "app-1" })),
            &extra,
        ))
    };
    let cisco = CiscoAiDefenseDriver::new();
    let noma_v2 = NomaV2Driver::new();
    let cases: Vec<(
        &dyn GuardrailDriver,
        ResolvedGuardrail,
        ResolvedGuardrail,
        Vec<Value>,
    )> = vec![
        (
            &cisco as &dyn GuardrailDriver,
            keyed(cisco_config(&vendor, &json!({ "on_flagged": "monitor" }))),
            keyed(cisco_config(&vendor, &json!({}))),
            vec![json!({ "is_safe": false })],
        ),
        (
            &noma_v2 as &dyn GuardrailDriver,
            noma(json!({ "monitor_mode": true })),
            noma(json!({})),
            vec![
                json!({ "action": "BLOCKED" }),
                json!({ "action": "GUARDRAIL_INTERVENED", "texts": ["rewritten"] }),
            ],
        ),
    ];
    for (driver, monitor, enforcing, answers) in cases {
        let modes = manifest_modes(driver.name());
        for mode in modes {
            for answer in &answers {
                vendor.always(Behavior::Json(answer.clone()));
                let watched = check_in(driver, &vendor, &monitor, mode).await;
                assert_eq!(
                    watched.map(|v| word(&v)),
                    Ok("flag"),
                    "{} in {} with {answer} only flags",
                    driver.name(),
                    mode.name()
                );
                let enforced = check_in(driver, &vendor, &enforcing, mode)
                    .await
                    .map(|v| word(&v));
                assert!(
                    matches!(enforced, Ok("block" | "modify" | "flag")),
                    "{} in {} acts on {answer} without monitor: {enforced:?}",
                    driver.name(),
                    mode.name()
                );
            }
        }
        vendor.always(Behavior::Json(
            json!({ "is_safe": false, "action": "BLOCKED" }),
        ));
        let blocking = check_in(driver, &vendor, &enforcing, Mode::PreCall)
            .await
            .map(|v| word(&v));
        assert_eq!(
            blocking,
            Ok("block"),
            "{} blocks without monitor",
            driver.name()
        );
    }
}

#[tokio::test]
async fn panw_sends_the_profile_the_direction_and_chunks_at_the_vendors_limits() {
    let vendor = FakeGuardrailVendor::start().await.unwrap();
    vendor.always(Behavior::Json(
        json!({ "action": "allow", "category": "benign" }),
    ));
    let cfg = keyed(panw_config(&vendor, &json!({})));
    let driver = PanwPrismaAirsDriver::new();
    let long = "x".repeat(25_000);
    run(&driver, &vendor, &cfg, &[long.as_str(), "tail"])
        .await
        .unwrap();
    run_with(
        &driver,
        &vendor,
        &cfg,
        Direction::Response,
        Mode::PostCall,
        &[long.as_str()],
        None,
    )
    .await
    .unwrap();
    let seen = vendor.requests();
    assert_eq!(seen.len(), 2, "one call per check");
    assert_eq!(seen[0].path, at(&vendor, "v1/scan/sync/request"));
    assert_eq!(seen[0].headers["x-pan-token"], KEY);
    assert!(seen[0].headers.get("authorization").is_none());
    let sent = body(&seen[0]);
    assert_eq!(sent["ai_profile"], json!({ "profile_name": "profile-1" }));
    assert!(sent["tr_id"].as_str().is_some_and(|id| !id.is_empty()));
    let prompts: Vec<&str> = sent["contents"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["prompt"].as_str().unwrap())
        .collect();
    assert!(
        prompts.iter().all(|p| p.chars().count() <= 10_000),
        "prompt limit"
    );
    assert_eq!(prompts.concat(), format!("{long}tail"));
    let reply: Vec<String> = body(&seen[1])["contents"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["response"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(reply.len(), 2, "25000 characters at 20000 per item");
    assert!(
        reply.iter().all(|p| p.chars().count() <= 20_000),
        "response limit"
    );
}

#[tokio::test]
async fn panw_follows_the_action_of_the_profile_and_never_guesses() {
    let vendor = FakeGuardrailVendor::start().await.unwrap();
    let cfg = keyed(panw_config(&vendor, &json!({})));
    let driver = PanwPrismaAirsDriver::new();
    for (answer, expect) in [
        (
            json!({ "action": "allow", "category": "benign" }),
            Ok("allow"),
        ),
        (json!({ "action": "allow" }), Ok("allow")),
        (
            json!({ "action": "allow", "category": "malicious" }),
            Ok("flag"),
        ),
        (
            json!({ "action": "block", "category": "malicious" }),
            Ok("block"),
        ),
        (
            json!({ "action": "block", "category": "benign" }),
            Ok("block"),
        ),
        (json!({}), Err(DriverFailure::Error)),
        (json!({ "category": "benign" }), Err(DriverFailure::Error)),
        (json!({ "action": "quarantine" }), Err(DriverFailure::Error)),
        (json!({ "action": null }), Err(DriverFailure::Error)),
    ] {
        vendor.always(Behavior::Json(answer.clone()));
        let got = run(&driver, &vendor, &cfg, &["hello"])
            .await
            .map(|v| word(&v));
        assert_eq!(got, expect, "{answer}");
    }
}

#[tokio::test]
async fn panw_needs_exactly_one_profile_reference() {
    let vendor = FakeGuardrailVendor::start().await.unwrap();
    let driver = PanwPrismaAirsDriver::new();
    let cfg = |extra: Value| {
        let mut config = panw_config(&vendor, &json!({}));
        config.as_object_mut().unwrap().remove("profile_name");
        keyed(with_extra(config, &extra))
    };
    for (extra, ok) in [
        (json!({}), false),
        (json!({ "profile_name": "p" }), true),
        (json!({ "profile_id": "id-1" }), true),
        (json!({ "profile_name": "p", "profile_id": "id-1" }), false),
        (json!({ "profile_name": "" }), false),
    ] {
        assert_eq!(
            driver.validate(&cfg(extra.clone())).await.is_ok(),
            ok,
            "{extra}"
        );
    }
    vendor.always(Behavior::Json(json!({ "action": "allow" })));
    let by_id = cfg(json!({ "profile_id": "id-1" }));
    run(&driver, &vendor, &by_id, &["hello"]).await.unwrap();
    assert_eq!(
        body(&vendor.requests()[0])["ai_profile"],
        json!({ "profile_id": "id-1" })
    );
}

#[tokio::test]
async fn a_vendor_failure_never_allows_on_any_driver_of_the_batch() {
    for (behavior, failure) in [
        (Behavior::Status(400), DriverFailure::Error),
        (Behavior::Status(401), DriverFailure::Error),
        (Behavior::Status(413), DriverFailure::Error),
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
    vendor.always(Behavior::Json(
        json!({ "is_safe": true, "action": "allow" }),
    ));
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
async fn a_call_without_text_makes_no_vendor_call() {
    let vendor = FakeGuardrailVendor::start().await.unwrap();
    vendor.always(Behavior::Json(
        json!({ "is_safe": false, "action": "block" }),
    ));
    for (driver, cfg) in all(&vendor, &json!({})) {
        for texts in [vec![], vec![""]] {
            let verdict = run(driver.as_ref(), &vendor, &cfg, &texts).await;
            assert!(matches!(verdict, Ok(Verdict::Allow)), "{}", driver.name());
        }
    }
    assert!(vendor.requests().is_empty());
}

// Ruling 253: HiddenLayer's SaaS runtime mints its bearer token with the OAuth client credentials
// grant at `auth_url` (the reference's contract). The fake vendor serves the token endpoint and
// the runtime on one origin here; the runner suite covers two origins.

const CLIENT_ID: &str = "client-1";
const CLIENT_SECRET: &str = "client-secret-9";

fn hl_client(vendor: &FakeGuardrailVendor, extra: &Value) -> ResolvedGuardrail {
    let config = with_extra(
        base(
            vendor,
            &json!({ "auth_url": vendor.base().unwrap().to_string() }),
        ),
        extra,
    );
    ResolvedGuardrail {
        secrets: BTreeMap::from([
            ("client_id".to_owned(), SecretValue::new(CLIENT_ID)),
            ("client_secret".to_owned(), SecretValue::new(CLIENT_SECRET)),
        ]),
        ..keyed(config)
    }
}

fn token(value: &str, expires_in: u64) -> Behavior {
    Behavior::Json(
        json!({ "access_token": value, "token_type": "Bearer", "expires_in": expires_in }),
    )
}

fn hl_allow() -> Behavior {
    Behavior::WithHeaders(
        vec![("hl-runtime-action".to_owned(), "allow".to_owned())],
        Box::new(Behavior::Json(json!({}))),
    )
}

fn is_token_request(vendor: &FakeGuardrailVendor, request: &Received) -> bool {
    request.path == at(vendor, "oauth2/token")
}

fn bearers(vendor: &FakeGuardrailVendor) -> Vec<String> {
    vendor
        .requests()
        .iter()
        .filter(|r| !is_token_request(vendor, r))
        .map(|r| r.headers["authorization"].to_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn hiddenlayer_token_is_cached_and_refreshed() {
    let vendor = FakeGuardrailVendor::start().await.unwrap();
    let cfg = hl_client(&vendor, &json!({}));
    let driver = HiddenLayerDriver::new();
    vendor.then(token("tok-1", 3600)).always(hl_allow());
    for _ in 0..2 {
        let verdict = run(&driver, &vendor, &cfg, &["hello"]).await.unwrap();
        assert_eq!(verdict, Verdict::Allow);
    }
    let seen = vendor.requests();
    assert_eq!(seen.len(), 3, "one token, two checks");
    assert!(is_token_request(&vendor, &seen[0]));
    assert_eq!(
        seen[0].query.as_deref(),
        Some("grant_type=client_credentials")
    );
    let basic = format!(
        "Basic {}",
        STANDARD.encode(format!("{CLIENT_ID}:{CLIENT_SECRET}"))
    );
    assert_eq!(seen[0].headers["authorization"], basic.as_str());
    assert_eq!(bearers(&vendor), vec!["Bearer tok-1", "Bearer tok-1"]);

    vendor
        .then(Behavior::Status(401))
        .then(token("tok-2", 3600))
        .always(hl_allow());
    let verdict = run(&driver, &vendor, &cfg, &["hello"]).await.unwrap();
    assert_eq!(
        verdict,
        Verdict::Allow,
        "a 401 refreshes the token and retries once"
    );
    assert_eq!(
        bearers(&vendor),
        vec![
            "Bearer tok-1",
            "Bearer tok-1",
            "Bearer tok-1",
            "Bearer tok-2"
        ]
    );

    let expiring = FakeGuardrailVendor::start().await.unwrap();
    let cfg = hl_client(&expiring, &json!({}));
    expiring
        .then(token("tok-a", 30))
        .then(hl_allow())
        .then(token("tok-b", 30))
        .then(hl_allow());
    for _ in 0..2 {
        run(&driver, &expiring, &cfg, &["hello"]).await.unwrap();
    }
    assert_eq!(
        bearers(&expiring),
        vec!["Bearer tok-a", "Bearer tok-b"],
        "a token inside its refresh window is replaced before it expires"
    );
}

#[tokio::test]
async fn hiddenlayer_token_refresh_is_single_flight_under_concurrency() {
    let vendor = FakeGuardrailVendor::start().await.unwrap();
    let cfg = hl_client(&vendor, &json!({}));
    let driver = HiddenLayerDriver::new();
    vendor
        .then(Behavior::Delayed(
            Duration::from_millis(200),
            Box::new(token("tok-1", 3600)),
        ))
        .always(hl_allow());
    let checks = (0..8).map(|_| run(&driver, &vendor, &cfg, &["hello"]));
    for verdict in join_all(checks).await {
        assert_eq!(verdict, Ok(Verdict::Allow));
    }
    let minted = vendor
        .requests()
        .iter()
        .filter(|r| is_token_request(&vendor, r))
        .count();
    assert_eq!(minted, 1, "concurrent checks share one refresh");
    assert_eq!(bearers(&vendor), vec!["Bearer tok-1"; 8]);
}

#[derive(Clone, Default)]
struct Captured(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Captured {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> MakeWriter<'a> for Captured {
    type Writer = Captured;

    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

#[tokio::test]
async fn hiddenlayer_token_failure_fails_closed_and_never_leaks_the_secret() {
    let logs = Captured::default();
    let _guard = set_thread_default(
        tracing_subscriber::fmt()
            .with_max_level(tracing::Level::TRACE)
            .with_writer(logs.clone())
            .finish(),
    );
    let driver = HiddenLayerDriver::new();
    for (answer, expect) in [
        (Behavior::Status(503), DriverFailure::Unreachable),
        (Behavior::Status(500), DriverFailure::Error),
        (Behavior::Status(400), DriverFailure::Error),
        (
            Behavior::Json(json!({ "token_type": "Bearer" })),
            DriverFailure::Error,
        ),
        (
            Behavior::Json(json!({ "access_token": "" })),
            DriverFailure::Error,
        ),
    ] {
        let vendor = FakeGuardrailVendor::start().await.unwrap();
        let cfg = hl_client(&vendor, &json!({}));
        vendor.then(answer.clone()).always(hl_allow());
        let result = run(&driver, &vendor, &cfg, &["hello"]).await;
        assert_eq!(result, Err(expect), "{answer:?}");
        assert_eq!(vendor.requests().len(), 1, "the runtime is never called");
    }

    let vendor = FakeGuardrailVendor::start().await.unwrap();
    let cfg = hl_client(&vendor, &json!({}));
    vendor
        .then(token("tok-1", 3600))
        .then(Behavior::Status(401))
        .then(token("tok-2", 3600))
        .then(Behavior::Status(401));
    let result = run(&driver, &vendor, &cfg, &["hello"]).await;
    assert_eq!(
        result,
        Err(DriverFailure::Error),
        "a second 401 is a failure"
    );
    assert_eq!(vendor.requests().len(), 4);

    let vendor = FakeGuardrailVendor::start().await.unwrap();
    let cfg = hl_client(&vendor, &json!({}));
    vendor
        .then(token("tok-short", 30))
        .then(hl_allow())
        .then(Behavior::Status(500))
        .then(hl_allow());
    for _ in 0..2 {
        let verdict = run(&driver, &vendor, &cfg, &["hello"]).await;
        assert_eq!(
            verdict,
            Ok(Verdict::Allow),
            "a failed refresh serves the token that has not expired yet"
        );
    }
    assert_eq!(
        bearers(&vendor),
        vec!["Bearer tok-short", "Bearer tok-short"]
    );

    let written = String::from_utf8(
        logs.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone(),
    )
    .unwrap();
    assert!(
        written.contains("refresh failed"),
        "the failed refresh is logged: {written}"
    );
    let basic = STANDARD.encode(format!("{CLIENT_ID}:{CLIENT_SECRET}"));
    let shown = format!("{written}{driver:?}{cfg:?}");
    for secret in [CLIENT_SECRET, basic.as_str(), "tok-1", "tok-2", "tok-short"] {
        assert!(!shown.contains(secret), "{secret} reached a log: {shown}");
    }
}

#[tokio::test]
async fn hiddenlayer_client_credentials_go_with_auth_url_only() {
    let vendor = FakeGuardrailVendor::start().await.unwrap();
    let driver = HiddenLayerDriver::new();
    let good = hl_client(&vendor, &json!({}));
    assert!(driver.validate(&good).await.is_ok());
    let unopened = ResolvedGuardrail {
        secrets: BTreeMap::new(),
        ..good.clone()
    };
    assert!(
        driver.validate(&unopened).await.is_ok(),
        "an instance being saved has no opened secrets yet"
    );
    let with_key = ResolvedGuardrail {
        secrets: good
            .secrets
            .clone()
            .into_iter()
            .chain([("api_key".to_owned(), SecretValue::new(KEY))])
            .collect(),
        ..good.clone()
    };
    assert_eq!(
        driver.validate(&with_key).await,
        refused_at("secrets.api_key")
    );
    for (missing, path) in [
        ("client_id", "secrets.client_id"),
        ("client_secret", "secrets.client_secret"),
    ] {
        let mut secrets = good.secrets.clone();
        secrets.remove(missing);
        let short = ResolvedGuardrail {
            secrets,
            ..good.clone()
        };
        assert_eq!(driver.validate(&short).await, refused_at(path));
    }
    let mut config = good.config.clone();
    config.as_object_mut().unwrap().remove("auth_url");
    let stray = ResolvedGuardrail {
        config,
        ..good.clone()
    };
    assert_eq!(
        driver.validate(&stray).await,
        refused_at("auth_url"),
        "client credentials without a token endpoint are refused"
    );
    for bad in [
        "ftp://auth.example.test",
        "https://auth.example.test/?x=1",
        "not a url",
    ] {
        let wrong = hl_client(&vendor, &json!({ "auth_url": bad }));
        assert_eq!(
            driver.validate(&wrong).await,
            refused_at("auth_url"),
            "{bad}"
        );
    }
}
