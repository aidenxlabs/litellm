//! The vendor drivers of plan Task 53 that have public documentation (promptguard, qualifire,
//! enkryptai; design §8.20.10) against the local fake vendor. Request shapes follow the public
//! references cited in each driver (read 2026-11-21). The assertions are about our invariants:
//! which credential goes out, when a request is blocked, that an answer we cannot read never
//! allows, and that nothing leaves without the instance's own key.

use litellm_domain::guardrails::Mode;
use litellm_domain::guardrails::failure::DriverFailure;
use std::collections::BTreeMap;

use litellm_domain::guardrails::input::{
    Direction, GuardrailInput, ImageRef, InlineFile, InlineImage, RequestFacts, Role, TextPath,
    UnscannableRef,
};
use litellm_domain::guardrails::verdict::Verdict;
use litellm_infra_guardrails_saas::enkryptai::EnkryptAiDriver;
use litellm_infra_guardrails_saas::prompt_security::PromptSecurityDriver;
use litellm_infra_guardrails_saas::promptguard::PromptGuardDriver;
use litellm_infra_guardrails_saas::qualifire::QualifireDriver;
use litellm_infra_guardrails_saas::xecguard::XecGuardDriver;
use litellm_ports::guardrail::{GuardrailDriver, PiiVault, ResolvedGuardrail};
use litellm_test_suite::fake_guardrail_vendor::{Behavior, FakeGuardrailVendor};
use litellm_util::secret::SecretValue;
use serde_json::{Value, json};

use super::saas_s1::{
    at, base, body, input_of, keyed, message, refused_at, run, run_input, run_with, with_extra,
};

const KEY: &str = "test-only-vendor-key";

fn guard_config(vendor: &FakeGuardrailVendor, extra: &Value) -> Value {
    base(vendor, extra)
}

fn quali_config(vendor: &FakeGuardrailVendor, extra: &Value) -> Value {
    with_extra(
        base(vendor, &json!({})),
        &with_extra(json!({ "checks": ["prompt_injections"] }), extra),
    )
}

fn enkrypt_config(vendor: &FakeGuardrailVendor, extra: &Value) -> Value {
    with_extra(
        base(vendor, &json!({})),
        &with_extra(json!({ "guardrail_name": "team-guard" }), extra),
    )
}

fn all(
    vendor: &FakeGuardrailVendor,
    extra: &Value,
) -> Vec<(Box<dyn GuardrailDriver>, ResolvedGuardrail)> {
    vec![
        (
            Box::new(PromptGuardDriver::new()),
            keyed(with_extra(guard_config(vendor, &json!({})), extra)),
        ),
        (
            Box::new(QualifireDriver::new()),
            keyed(with_extra(quali_config(vendor, &json!({})), extra)),
        ),
        (
            Box::new(EnkryptAiDriver::new()),
            keyed(with_extra(enkrypt_config(vendor, &json!({})), extra)),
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

fn decision(value: &str) -> Value {
    json!({ "decision": value })
}

#[tokio::test]
async fn promptguard_sends_the_direction_the_roles_and_its_own_key_header() {
    let vendor = FakeGuardrailVendor::start().await.unwrap();
    vendor.always(Behavior::Json(decision("allow")));
    let cfg = keyed(guard_config(&vendor, &json!({})));
    let driver = PromptGuardDriver::new();
    run_with(
        &driver,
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
    assert_eq!(seen[0].path, at(&vendor, "api/v1/guard"));
    assert_eq!(seen[0].headers["x-api-key"], KEY);
    assert!(seen[0].headers.get("authorization").is_none());
    assert_eq!(
        body(&seen[0]),
        json!({ "direction": "input", "messages": [
            { "role": "system", "content": "rules" },
            { "role": "user", "content": "question" },
        ] })
    );
    assert_eq!(body(&seen[1])["direction"], "output");
    assert_eq!(
        body(&seen[1])["messages"],
        json!([{ "role": "assistant", "content": "reply" }])
    );
}

#[tokio::test]
async fn promptguard_decisions_block_allow_flag_and_never_guess() {
    let vendor = FakeGuardrailVendor::start().await.unwrap();
    let cfg = keyed(guard_config(&vendor, &json!({})));
    let driver = PromptGuardDriver::new();
    let mut flagged = decision("allow");
    flagged["flagged"] = json!(true);
    for (answer, expect) in [
        (decision("allow"), Ok("allow")),
        (decision("block"), Ok("block")),
        (flagged, Ok("flag")),
        (json!({}), Err(DriverFailure::Error)),
        (decision("quarantine"), Err(DriverFailure::Error)),
        (json!({ "decision": null }), Err(DriverFailure::Error)),
        (
            json!({ "decision": "allow", "unscanned": [{ "reason": "too_large" }] }),
            Err(DriverFailure::Error),
        ),
        (
            json!({ "decision": "allow", "unavailable": ["ml_inference_off"] }),
            Err(DriverFailure::Error),
        ),
        (
            json!({ "decision": "allow", "unscanned": [], "unavailable": [] }),
            Ok("allow"),
        ),
    ] {
        vendor.always(Behavior::Json(answer.clone()));
        let got = run(&driver, &vendor, &cfg, &["hello"])
            .await
            .map(|v| word(&v));
        assert_eq!(got, expect, "{answer}");
    }
}

#[tokio::test]
async fn promptguard_redaction_replaces_only_what_lines_up_with_the_sent_texts() {
    let vendor = FakeGuardrailVendor::start().await.unwrap();
    let cfg = keyed(guard_config(&vendor, &json!({})));
    let driver = PromptGuardDriver::new();
    vendor.always(Behavior::Json(
        json!({ "decision": "redact", "redacted_messages": [
        { "role": "user", "content": "keep" }, { "role": "user", "content": "call [PHONE]" }] }),
    ));
    let Ok(Verdict::Modify(edits)) = run(&driver, &vendor, &cfg, &["keep", "call 555-0100"]).await
    else {
        panic!("redaction is a rewrite");
    };
    assert_eq!(edits.texts.len(), 1, "only the text that changed is edited");
    assert_eq!(edits.texts[0].path.as_str(), "/messages/1/content");
    assert_eq!(edits.texts[0].replacement, "call [PHONE]");

    let during = run_with(
        &driver,
        &vendor,
        &cfg,
        Direction::Request,
        Mode::DuringCall,
        &["keep", "call 555-0100"],
        None,
    )
    .await;
    assert!(matches!(during, Ok(Verdict::Flag(_))));

    vendor.always(Behavior::Json(
        json!({ "decision": "redact", "redacted_messages": [
        { "role": "system", "content": "[X]" }, { "role": "user", "content": "[Y]" }] }),
    ));
    assert_eq!(
        run_with(
            &driver,
            &vendor,
            &cfg,
            Direction::Request,
            Mode::PreCall,
            &["only the user text"],
            Some(vec![
                message(Role::System, "rules"),
                message(Role::User, "only the user text")
            ]),
        )
        .await,
        Err(DriverFailure::Error),
        "messages that are not all texts cannot be mapped back"
    );

    for answer in [
        json!({ "decision": "redact" }),
        json!({ "decision": "redact", "redacted_messages": [{ "role": "user", "content": "x" }] }),
        json!({ "decision": "redact", "redacted_messages": [
            { "role": "user", "content": 1 }, { "role": "user", "content": "y" }] }),
    ] {
        vendor.always(Behavior::Json(answer.clone()));
        assert_eq!(
            run(&driver, &vendor, &cfg, &["a", "b"]).await,
            Err(DriverFailure::Error),
            "a redaction that cannot be applied fails closed: {answer}"
        );
    }
}

fn evaluation(flags: &[bool]) -> Value {
    json!({
        "status": "success",
        "score": 90,
        "evaluationResults": [{
            "type": "prompt_injections",
            "results": flags.iter().map(|f| json!({
                "name": "x", "score": 1, "label": "l", "confidence_score": 1,
                "reason": "r", "flagged": f })).collect::<Vec<_>>(),
        }],
    })
}

#[tokio::test]
async fn qualifire_evaluate_sends_the_listed_checks_and_invoke_sends_the_evaluation_id() {
    let vendor = FakeGuardrailVendor::start().await.unwrap();
    vendor.always(Behavior::Json(evaluation(&[false])));
    let driver = QualifireDriver::new();
    let evaluate = keyed(quali_config(
        &vendor,
        &json!({ "checks": ["prompt_injections", "pii_check"] }),
    ));
    run(&driver, &vendor, &evaluate, &["hello"]).await.unwrap();
    let invoke = keyed(with_extra(
        quali_config(&vendor, &json!({})),
        &json!({ "evaluation_id": "eval-1", "checks": [] }),
    ));
    run(&driver, &vendor, &invoke, &["hello"]).await.unwrap();
    let seen = vendor.requests();
    assert_eq!(seen[0].path, at(&vendor, "v1/evaluation/evaluate"));
    assert_eq!(seen[0].headers["x-qualifire-api-key"], KEY);
    assert!(seen[0].headers.get("authorization").is_none());
    assert_eq!(
        body(&seen[0]),
        json!({ "messages": [{ "role": "user", "content": "hello" }],
            "prompt_injections": true, "pii_check": true })
    );
    assert_eq!(seen[1].path, at(&vendor, "v1/evaluation/invoke"));
    assert_eq!(
        body(&seen[1]),
        json!({ "messages": [{ "role": "user", "content": "hello" }], "evaluation_id": "eval-1" })
    );
}

#[tokio::test]
async fn qualifire_monitor_mode_never_blocks() {
    let vendor = FakeGuardrailVendor::start().await.unwrap();
    let driver = QualifireDriver::new();
    let blocking = keyed(quali_config(&vendor, &json!({})));
    let monitor = keyed(quali_config(&vendor, &json!({ "on_flagged": "monitor" })));
    for (cfg, flags, expect) in [
        (&blocking, vec![false, false], "allow"),
        (&blocking, vec![false, true], "block"),
        (&blocking, vec![true, false], "block"),
        (&monitor, vec![false, true], "flag"),
        (&monitor, vec![false], "allow"),
    ] {
        vendor.always(Behavior::Json(evaluation(&flags)));
        let verdict = run(&driver, &vendor, cfg, &["hello"]).await.unwrap();
        assert_eq!(word(&verdict), expect, "{flags:?}");
    }
}

#[tokio::test]
async fn a_qualifire_answer_that_proves_nothing_never_allows() {
    let vendor = FakeGuardrailVendor::start().await.unwrap();
    let cfg = keyed(quali_config(&vendor, &json!({})));
    let mut no_status = evaluation(&[false]);
    no_status.as_object_mut().unwrap().remove("status");
    for answer in [
        json!({}),
        no_status,
        json!({ "status": "success", "evaluationResults": [] }),
        json!({ "status": "success", "evaluationResults": [{ "type": "x", "results": [] }] }),
        json!({ "status": "success", "evaluationResults": [{ "type": "x", "results": [{ "flagged": "no" }] }] }),
        json!({ "status": "success", "evaluationResults": [{ "type": "x" }] }),
        json!({ "status": 1, "evaluationResults": [{ "type": "x", "results": [{ "flagged": false }] }] }),
    ] {
        vendor.always(Behavior::Json(answer.clone()));
        assert_eq!(
            run(&QualifireDriver::new(), &vendor, &cfg, &["hello"]).await,
            Err(DriverFailure::Error),
            "{answer}"
        );
    }
}

#[tokio::test]
async fn qualifire_needs_exactly_one_of_an_evaluation_id_or_checks() {
    let vendor = FakeGuardrailVendor::start().await.unwrap();
    let driver = QualifireDriver::new();
    let cfg = |extra: Value| {
        let mut config = quali_config(&vendor, &json!({}));
        config.as_object_mut().unwrap().remove("checks");
        keyed(with_extra(config, &extra))
    };
    for (extra, ok) in [
        (json!({}), false),
        (json!({ "checks": [] }), false),
        (json!({ "checks": ["pii_check"] }), true),
        (json!({ "evaluation_id": "e" }), true),
        (json!({ "evaluation_id": "" }), false),
        (
            json!({ "evaluation_id": "e", "checks": ["pii_check"] }),
            false,
        ),
        (json!({ "checks": ["tool_use_quality_check"] }), false),
        (json!({ "checks": ["tool_selection_quality_check"] }), false),
        (
            json!({ "on_flagged": "mask", "checks": ["pii_check"] }),
            false,
        ),
    ] {
        assert_eq!(
            driver.validate(&cfg(extra.clone())).await.is_ok(),
            ok,
            "{extra}"
        );
    }
}

fn enkrypt_summary(summary: Value) -> Value {
    json!({ "summary": summary, "details": {}, "result_message": null })
}

#[tokio::test]
async fn enkryptai_sends_the_guardrail_the_mode_and_one_call_per_text() {
    let vendor = FakeGuardrailVendor::start().await.unwrap();
    vendor.always(Behavior::Json(enkrypt_summary(
        json!({ "nsfw": 0, "toxicity": [] }),
    )));
    let cfg = keyed(enkrypt_config(&vendor, &json!({})));
    let driver = EnkryptAiDriver::new();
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
    assert_eq!(seen.len(), 3);
    assert_eq!(seen[0].path, at(&vendor, "guardrails/guardrail/detect"));
    assert_eq!(seen[0].headers["apikey"], KEY);
    assert_eq!(seen[0].headers["x-enkrypt-guardrail"], "team-guard");
    assert_eq!(seen[0].headers["x-enkrypt-mode"], "prompt");
    assert_eq!(seen[2].headers["x-enkrypt-mode"], "response");
    assert!(seen[0].headers.get("authorization").is_none());
    assert_eq!(body(&seen[0]), json!({ "text": "one" }));
    assert_eq!(body(&seen[1]), json!({ "text": "two" }));
}

#[tokio::test]
async fn enkryptai_blocks_on_any_counter_or_toxicity_and_reads_nothing_it_cannot() {
    let vendor = FakeGuardrailVendor::start().await.unwrap();
    let cfg = keyed(enkrypt_config(&vendor, &json!({})));
    let driver = EnkryptAiDriver::new();
    for (summary, expect) in [
        (json!({ "nsfw": 0, "pii": 0, "toxicity": [] }), Ok("allow")),
        (json!({ "injection_attack": 1 }), Ok("block")),
        (json!({ "pii": 2 }), Ok("block")),
        (json!({ "toxicity": ["insult"] }), Ok("block")),
        (json!({ "nsfw": 0, "keyword_detected": 3 }), Ok("block")),
        (json!({ "nsfw": "0" }), Err(DriverFailure::Error)),
        (json!({ "nsfw": null }), Err(DriverFailure::Error)),
        (json!("none"), Err(DriverFailure::Error)),
    ] {
        vendor.always(Behavior::Json(enkrypt_summary(summary.clone())));
        let got = run(&driver, &vendor, &cfg, &["hello"])
            .await
            .map(|v| word(&v));
        assert_eq!(got, expect, "{summary}");
    }
    vendor.always(Behavior::Json(json!({ "details": {} })));
    assert_eq!(
        run(&driver, &vendor, &cfg, &["hello"]).await,
        Err(DriverFailure::Error)
    );
}

#[tokio::test]
async fn enkryptai_stops_at_the_first_block_and_bounds_its_calls() {
    let vendor = FakeGuardrailVendor::start().await.unwrap();
    vendor.then(Behavior::Json(enkrypt_summary(json!({ "pii": 1 }))));
    vendor.always(Behavior::Json(enkrypt_summary(json!({ "pii": 0 }))));
    let cfg = keyed(enkrypt_config(
        &vendor,
        &json!({ "max_calls_per_request": 2 }),
    ));
    let driver = EnkryptAiDriver::new();
    assert!(matches!(
        run(&driver, &vendor, &cfg, &["a", "b"]).await,
        Ok(Verdict::Block(_))
    ));
    assert_eq!(vendor.requests().len(), 1);
    assert_eq!(
        run(&driver, &vendor, &cfg, &["a", "b", "c"]).await,
        Err(DriverFailure::Error)
    );
    assert_eq!(vendor.requests().len(), 1, "over the bound nothing is sent");
}

#[tokio::test]
async fn an_unusable_config_is_refused_by_every_driver_of_the_batch() {
    let vendor = FakeGuardrailVendor::start().await.unwrap();
    for (name, extra, path) in [
        ("promptguard", json!({ "surprise": 1 }), "surprise"),
        ("qualifire", json!({ "surprise": 1 }), "surprise"),
        (
            "enkryptai",
            json!({ "guardrail_name": "" }),
            "guardrail_name",
        ),
        (
            "enkryptai",
            json!({ "guardrail_name": "bad\nname" }),
            "guardrail_name",
        ),
        (
            "enkryptai",
            json!({ "max_calls_per_request": 0 }),
            "max_calls_per_request",
        ),
    ] {
        let (driver, cfg) = all(&vendor, &extra)
            .into_iter()
            .find(|(d, _)| d.name() == name)
            .unwrap();
        assert_eq!(
            driver.validate(&cfg).await,
            refused_at(path),
            "{name} accepted {extra}"
        );
    }
    for (driver, cfg) in all(&vendor, &json!({})) {
        assert!(driver.validate(&cfg).await.is_ok(), "{}", driver.name());
    }
}

#[tokio::test]
async fn a_vendor_failure_never_allows_on_any_driver_of_the_batch() {
    for (behavior, failure) in [
        (Behavior::Status(401), DriverFailure::Error),
        (Behavior::Status(422), DriverFailure::Error),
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
async fn no_driver_of_the_batch_can_use_the_host_identity_or_a_second_credential() {
    let vendor = FakeGuardrailVendor::start().await.unwrap();
    for key in [
        "role_arn",
        "profile",
        "use_default_credentials",
        "credential_chain",
        "api_key",
    ] {
        for (driver, cfg) in all(&vendor, &json!({ key: "x" })) {
            assert!(
                driver.validate(&cfg).await.is_err(),
                "{} accepted {key}",
                driver.name()
            );
        }
    }
    vendor.always(Behavior::Json(decision("allow")));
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
async fn a_conversation_without_text_makes_no_vendor_call() {
    let vendor = FakeGuardrailVendor::start().await.unwrap();
    vendor.always(Behavior::Json(decision("block")));
    for (driver, cfg) in all(&vendor, &json!({})) {
        for texts in [vec![], vec![""]] {
            let verdict = run(driver.as_ref(), &vendor, &cfg, &texts).await;
            assert!(matches!(verdict, Ok(Verdict::Allow)), "{}", driver.name());
        }
    }
    assert!(vendor.requests().is_empty());
}

fn content_chars(node: &Value) -> usize {
    match node {
        Value::Object(map) => map
            .iter()
            .map(|(key, value)| match (key.as_str(), value) {
                ("content", Value::String(text)) => text.chars().count(),
                _ => content_chars(value),
            })
            .sum(),
        Value::Array(items) => items.iter().map(content_chars).sum(),
        _ => 0,
    }
}

#[tokio::test]
async fn an_oversized_structured_conversation_reaches_no_driver_of_the_batch_beyond_the_bound() {
    use futures_util::future::BoxFuture;
    use litellm_domain::guardrails::input::{
        GuardrailInput, OnOversize, OversizeOutcome, RequestFacts, ScanScope, TextPath, TextRef,
        apply_oversize,
    };
    use litellm_domain::ids::ModelGroupId;
    use litellm_ports::guardrail::{
        GuardrailCx, ModelCallError, ModelCallReply, ModelCallRequest, ModelCaller, UnitMeter,
    };
    use ulid::Ulid;

    struct NoModels;
    impl ModelCaller for NoModels {
        fn call<'a>(
            &'a self,
            _group: &'a str,
            _req: ModelCallRequest,
        ) -> BoxFuture<'a, Result<ModelCallReply, ModelCallError>> {
            Box::pin(async { Err(ModelCallError::Unavailable) })
        }
    }

    let big = "x".repeat(400);
    let text = |i: usize| TextRef {
        path: TextPath::new(format!("/messages/{i}/content")),
        text: big.clone(),
    };
    let input = GuardrailInput {
        direction: Direction::Request,
        texts: vec![text(0), text(1)],
        images: Vec::new(),
        unscannable: Vec::new(),
        tools: Vec::new(),
        tool_calls: Vec::new(),
        structured_messages: Some(vec![message(Role::System, &big), message(Role::User, &big)]),
        mcp: None,
        model: ModelGroupId::new(Ulid::from_parts(1, 1)),
        stream_holdback_chars: None,
    };
    let scope = ScanScope {
        max_input_chars: Some(500),
        on_oversize: OnOversize::EvaluatePrefix,
        ..ScanScope::default()
    };
    let OversizeOutcome::Prefix { input: cut, .. } = apply_oversize(input, &scope) else {
        panic!("expected a prefix");
    };
    let probe = FakeGuardrailVendor::start().await.unwrap();
    for (driver, cfg) in all(&probe, &json!({})) {
        let vendor = FakeGuardrailVendor::start().await.unwrap();
        vendor.always(Behavior::Json(json!({
            "decision": "allow", "summary": { "pii": 0 },
            "status": "success",
            "evaluationResults": [{ "type": "x", "results": [{ "flagged": false }] }],
        })));
        let cfg = ResolvedGuardrail {
            config: with_extra(
                cfg.config.clone(),
                &json!({ "api_base": vendor.base().unwrap().to_string() }),
            ),
            ..cfg
        };
        let egress = super::cloud_a::loopback(&vendor);
        let cx = GuardrailCx {
            cfg: &cfg,
            mode: Mode::PreCall,
            input: &cut,
            egress: egress.as_ref(),
            models: &NoModels,
            request: &RequestFacts::default(),
            now: jiff::Timestamp::now(),
            units: &UnitMeter::default(),
            vault: &litellm_ports::guardrail::PiiVault::default(),
        };
        driver.check(&cx).await.unwrap();
        let sent: usize = vendor
            .requests()
            .iter()
            .map(|r| content_chars(&body(r)) + text_of(r))
            .sum();
        assert!(
            (1..=500).contains(&sent),
            "{} sent {sent} characters under a bound of 500",
            driver.name()
        );
    }
}

fn text_of(request: &litellm_test_suite::fake_guardrail_vendor::Received) -> usize {
    body(request)
        .get("text")
        .and_then(Value::as_str)
        .map_or(0, |t| t.chars().count())
}

// Ruling 253: the reference-implementation sub-features of prompt_security (file and image
// sanitization) and xecguard (grounding).

const PNG: &str = "iVBORw0KGgo=";
const PDF: &str = "JVBERi0xLjQ=";

fn ps_config(vendor: &FakeGuardrailVendor, extra: &Value) -> Value {
    with_extra(base(vendor, &json!({ "file_poll_interval_ms": 10 })), extra)
}

fn image_at(input: &mut GuardrailInput, path: &str, content: Option<InlineImage>) {
    input.images.push(ImageRef {
        path: TextPath::new(path),
        media_type: Some("image/png".to_owned()),
        size_bytes: Some(8),
        content,
    });
}

fn with_attachments(texts: &[&str]) -> GuardrailInput {
    let mut input = input_of(Direction::Request, texts);
    image_at(
        &mut input,
        "/messages/0/content/1",
        InlineImage::new("image/png", PNG),
    );
    input.unscannable.push(UnscannableRef {
        path: TextPath::new("/messages/0/content/2"),
        kind: "file".to_owned(),
        content: InlineFile::new("application/pdf", PDF),
    });
    input
}

fn one_image() -> GuardrailInput {
    let mut input = input_of(Direction::Request, &["look"]);
    image_at(
        &mut input,
        "/messages/0/content/1",
        InlineImage::new("image/png", PNG),
    );
    input
}

fn job(id: &str) -> Behavior {
    Behavior::Json(json!({ "jobId": id }))
}

fn job_status(status: &str, action: Option<&str>) -> Behavior {
    match action {
        Some(action) => {
            Behavior::Json(json!({ "status": status, "metadata": { "action": action } }))
        }
        None => Behavior::Json(json!({ "status": status })),
    }
}

fn protect_allow() -> Behavior {
    Behavior::Json(json!({ "result": { "prompt": { "action": "allow" } } }))
}

async fn ps_check(
    vendor: &FakeGuardrailVendor,
    cfg: &ResolvedGuardrail,
    input: &GuardrailInput,
) -> Result<Verdict, DriverFailure> {
    run_input(
        &PromptSecurityDriver::new(),
        vendor,
        cfg,
        Mode::PreCall,
        input,
        (&RequestFacts::default(), &PiiVault::default()),
    )
    .await
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
}

#[tokio::test]
async fn prompt_security_file_and_image_inputs_are_sent_only_with_the_images_category() {
    let vendor = FakeGuardrailVendor::start().await.unwrap();
    let undeclared = keyed(ps_config(&vendor, &json!({})));
    let refused = ps_check(&vendor, &undeclared, &with_attachments(&["hello"])).await;
    assert!(matches!(refused, Err(DriverFailure::Error)), "{refused:?}");
    assert!(
        vendor.requests().is_empty(),
        "nothing leaves without the images category"
    );

    let declared = keyed(ps_config(
        &vendor,
        &json!({ "data_categories": ["images"] }),
    ));
    vendor
        .then(job("job-1"))
        .then(job_status("done", Some("allow")))
        .then(job("job-2"))
        .then(job_status("done", Some("allow")))
        .then(protect_allow());
    let verdict = ps_check(&vendor, &declared, &with_attachments(&["hello"]))
        .await
        .unwrap();
    assert_eq!(word(&verdict), "allow");
    let seen = vendor.requests();
    assert_eq!(seen.len(), 5);
    let sanitize = at(&vendor, "api/sanitizeFile");
    for (upload, name, bytes) in [
        (&seen[0], "image.png", b"\x89PNG\r\n\x1a\n".as_slice()),
        (&seen[2], "document.pdf", b"%PDF-1.4".as_slice()),
    ] {
        assert_eq!(upload.path, sanitize);
        assert_eq!(upload.query, None);
        assert_eq!(upload.headers["app-id"], KEY);
        let content_type = upload.headers["content-type"].to_str().unwrap();
        let boundary = content_type
            .strip_prefix("multipart/form-data; boundary=")
            .unwrap();
        assert!(contains(&upload.body, format!("--{boundary}").as_bytes()));
        assert!(contains(
            &upload.body,
            format!("name=\"file\"; filename=\"{name}\"").as_bytes()
        ));
        assert!(
            contains(&upload.body, bytes),
            "the decoded bytes are uploaded"
        );
        assert!(!contains(&upload.body, KEY.as_bytes()));
    }
    for (poll, id) in [(&seen[1], "job-1"), (&seen[3], "job-2")] {
        assert_eq!(poll.path, sanitize);
        assert_eq!(poll.query.as_deref(), Some(format!("jobId={id}").as_str()));
        assert_eq!(poll.headers["app-id"], KEY);
    }
    assert_eq!(seen[4].path, at(&vendor, "api/protect"));
    assert_eq!(body(&seen[4])["messages"][0]["content"], "hello");

    let mut by_url = input_of(Direction::Request, &["look"]);
    image_at(&mut by_url, "/messages/0/content/1", None);
    let unreadable = ps_check(&vendor, &declared, &by_url).await;
    assert!(
        matches!(unreadable, Err(DriverFailure::Error)),
        "an image the gateway cannot show the vendor is never let through: {unreadable:?}"
    );
    assert_eq!(vendor.requests().len(), 5, "nothing was sent for it");
}

#[tokio::test]
async fn prompt_security_polls_a_sanitization_job_until_done_and_blocks_on_block_or_modify() {
    let vendor = FakeGuardrailVendor::start().await.unwrap();
    let cfg = keyed(ps_config(
        &vendor,
        &json!({ "data_categories": ["images"] }),
    ));
    vendor
        .then(job("job-1"))
        .then(job_status("created", None))
        .then(job_status("in progress", None))
        .then(job_status("done", Some("allow")))
        .then(protect_allow());
    let verdict = ps_check(&vendor, &cfg, &one_image()).await.unwrap();
    assert_eq!(word(&verdict), "allow");
    let polls = vendor
        .requests()
        .iter()
        .filter(|r| r.query.as_deref() == Some("jobId=job-1"))
        .count();
    assert_eq!(polls, 3);
    for action in ["block", "modify"] {
        let vendor = FakeGuardrailVendor::start().await.unwrap();
        let cfg = keyed(ps_config(
            &vendor,
            &json!({ "data_categories": ["images"] }),
        ));
        vendor
            .then(job("job-1"))
            .then(job_status("done", Some(action)));
        let verdict = ps_check(&vendor, &cfg, &one_image()).await.unwrap();
        assert_eq!(word(&verdict), "block", "{action}");
        assert_eq!(
            vendor.requests().len(),
            2,
            "{action}: the texts are not sent once a file blocks"
        );
    }
}

#[tokio::test]
async fn prompt_security_fails_closed_on_a_sanitization_it_cannot_read_or_that_never_ends() {
    for (script, expect) in [
        (vec![Behavior::Json(json!({}))], DriverFailure::Error),
        (
            vec![job("job-1"), job_status("failed", None)],
            DriverFailure::Error,
        ),
        (
            vec![
                job("job-1"),
                Behavior::Json(json!({ "status": "done", "metadata": {} })),
            ],
            DriverFailure::Error,
        ),
        (
            vec![job("job-1"), job_status("done", Some("maybe"))],
            DriverFailure::Error,
        ),
        (
            vec![
                job("job-1"),
                job_status("in progress", None),
                job_status("in progress", None),
            ],
            DriverFailure::Unreachable,
        ),
        (vec![Behavior::Status(503)], DriverFailure::Unreachable),
    ] {
        let vendor = FakeGuardrailVendor::start().await.unwrap();
        let cfg = keyed(ps_config(
            &vendor,
            &json!({ "data_categories": ["images"], "file_poll_attempts": 2 }),
        ));
        for behavior in script.clone() {
            vendor.then(behavior);
        }
        vendor.always(protect_allow());
        let result = ps_check(&vendor, &cfg, &one_image()).await;
        assert_eq!(result, Err(expect), "{script:?}");
        assert!(
            vendor
                .requests()
                .iter()
                .all(|r| r.path != at(&vendor, "api/protect")),
            "{script:?}: a file that was not cleared stops the check"
        );
    }
    let vendor = FakeGuardrailVendor::start().await.unwrap();
    let cfg = keyed(ps_config(
        &vendor,
        &json!({ "data_categories": ["images"] }),
    ));
    let mut not_base64 = input_of(Direction::Request, &["look"]);
    image_at(
        &mut not_base64,
        "/messages/0/content/1",
        InlineImage::new("image/png", "%%%"),
    );
    assert_eq!(
        ps_check(&vendor, &cfg, &not_base64).await,
        Err(DriverFailure::Error)
    );
    assert!(vendor.requests().is_empty());
    for (key, value) in [
        ("file_poll_interval_ms", json!(0)),
        ("file_poll_attempts", json!(0)),
        ("file_poll_attempts", json!(301)),
    ] {
        let mut extra = serde_json::Map::new();
        extra.insert(key.to_owned(), value);
        let bad = keyed(ps_config(&vendor, &Value::Object(extra)));
        assert_eq!(
            PromptSecurityDriver::new().validate(&bad).await,
            refused_at(key)
        );
    }
}

fn xec_config(vendor: &FakeGuardrailVendor, extra: &Value) -> Value {
    base(vendor, extra)
}

fn grounded() -> RequestFacts {
    RequestFacts {
        metadata: BTreeMap::from([(
            "xecguard_grounding_documents".to_owned(),
            json!([
                { "document_id": "d1", "context": "Paris is the capital of France." },
                { "document_id": 7, "context": "malformed" },
                "junk",
            ])
            .to_string(),
        )]),
        ..RequestFacts::default()
    }
}

fn asked() -> GuardrailInput {
    let mut request = input_of(Direction::Request, &["be brief", "What is the capital?"]);
    request.structured_messages = Some(vec![
        message(Role::System, "be brief"),
        message(Role::User, "What is the capital?"),
    ]);
    request
}

async fn xec_check(
    vendor: &FakeGuardrailVendor,
    cfg: &ResolvedGuardrail,
    (mode, input): (Mode, &GuardrailInput),
    (facts, vault): (&RequestFacts, &PiiVault),
) -> Result<Verdict, DriverFailure> {
    run_input(
        &XecGuardDriver::new(),
        vendor,
        cfg,
        mode,
        input,
        (facts, vault),
    )
    .await
}

#[tokio::test]
async fn xecguard_grounding_documents_are_inspected_positions_only() {
    let vendor = FakeGuardrailVendor::start().await.unwrap();
    let cfg = keyed(xec_config(&vendor, &json!({})));
    let (facts, vault) = (grounded(), PiiVault::default());
    vendor.always(Behavior::Json(json!({ "decision": "SAFE" })));
    let request = xec_check(&vendor, &cfg, (Mode::PreCall, &asked()), (&facts, &vault)).await;
    assert_eq!(word(&request.unwrap()), "allow");
    let answer = input_of(Direction::Response, &["Paris.", "", "It is Paris."]);
    let response = xec_check(&vendor, &cfg, (Mode::PostCall, &answer), (&facts, &vault)).await;
    assert_eq!(word(&response.unwrap()), "allow");
    let seen = vendor.requests();
    assert_eq!(seen.len(), 3, "scan, scan, grounding");
    assert_eq!(seen[1].path, at(&vendor, "xecguard/v1/scan"));
    assert_eq!(seen[2].path, at(&vendor, "xecguard/v1/grounding"));
    assert_eq!(
        seen[2].headers["authorization"],
        format!("Bearer {KEY}").as_str()
    );
    assert_eq!(
        body(&seen[2]),
        json!({
            "model": "xecguard_v2",
            "prompt": "What is the capital?",
            "response": "Paris.\nIt is Paris.",
            "documents": [{ "document_id": "d1", "context": "Paris is the capital of France." }],
            "strictness": "BALANCED",
        })
    );

    vendor
        .then(Behavior::Json(json!({ "decision": "SAFE" })))
        .then(Behavior::Json(json!({ "decision": "UNSAFE" })));
    let ungrounded = xec_check(&vendor, &cfg, (Mode::PostCall, &answer), (&facts, &vault))
        .await
        .unwrap();
    assert_eq!(
        word(&ungrounded),
        "block",
        "an answer the documents do not ground is blocked, never rewritten"
    );

    let strict = keyed(xec_config(
        &vendor,
        &json!({ "grounding_strictness": "STRICT" }),
    ));
    vendor.always(Behavior::Json(json!({ "decision": "SAFE" })));
    xec_check(
        &vendor,
        &strict,
        (Mode::PostCall, &answer),
        (&facts, &vault),
    )
    .await
    .unwrap();
    let last = vendor.requests().pop().unwrap();
    assert_eq!(body(&last)["strictness"], "STRICT");
}

#[tokio::test]
async fn xecguard_grounding_without_the_request_prompt_fails_closed_and_without_documents_is_not_called()
 {
    let vendor = FakeGuardrailVendor::start().await.unwrap();
    let cfg = keyed(xec_config(&vendor, &json!({})));
    vendor.always(Behavior::Json(json!({ "decision": "SAFE" })));
    let answer = input_of(Direction::Response, &["Paris."]);
    let unasked = xec_check(
        &vendor,
        &cfg,
        (Mode::PostCall, &answer),
        (&grounded(), &PiiVault::default()),
    )
    .await;
    assert_eq!(
        unasked,
        Err(DriverFailure::Error),
        "documents without the prompt they ground are a failure, never skipped"
    );
    assert_eq!(vendor.requests().len(), 1, "only the scan went out");

    let plain = xec_check(
        &vendor,
        &cfg,
        (Mode::PostCall, &answer),
        (&RequestFacts::default(), &PiiVault::default()),
    )
    .await;
    assert_eq!(word(&plain.unwrap()), "allow");
    assert_eq!(
        vendor.requests().len(),
        2,
        "no documents, no grounding call"
    );

    let vault = PiiVault::default();
    xec_check(
        &vendor,
        &cfg,
        (Mode::PreCall, &asked()),
        (&grounded(), &vault),
    )
    .await
    .unwrap();
    vendor
        .then(Behavior::Json(json!({ "decision": "SAFE" })))
        .then(Behavior::Json(json!({ "decision": "MAYBE" })));
    let unreadable = xec_check(
        &vendor,
        &cfg,
        (Mode::PostCall, &answer),
        (&grounded(), &vault),
    )
    .await;
    assert_eq!(unreadable, Err(DriverFailure::Error));

    let bad = keyed(xec_config(
        &vendor,
        &json!({ "grounding_strictness": "LOOSE" }),
    ));
    assert_eq!(
        XecGuardDriver::new().validate(&bad).await,
        refused_at("grounding_strictness")
    );
}

/// Ruling 253 live acceptance: the vendor facts the fake vendor cannot prove (the sanitizeFile job
/// states and actions, whether grounding answers `decision`). They skip without their environment
/// and are listed in `docs/parity/live_debts.toml`.
mod live {
    use std::sync::Arc;

    use litellm_domain::integrations::IntegrationScope;
    use litellm_ports::egress::EgressProvider;
    use litellm_test_suite::fake_guardrail_vendor::PublicEgressProvider;
    use url::Url;

    use super::super::saas_s1::{instance, run_on};
    use super::*;

    const ONE_PIXEL_PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==";

    fn public(base: &str) -> Arc<dyn litellm_ports::egress::Egress> {
        PublicEgressProvider
            .egress_for(&IntegrationScope::Global, &Url::parse(base).unwrap(), None)
            .unwrap()
    }

    #[tokio::test]
    async fn prompt_security_file_sanitization_roundtrip() {
        let Some(env) = litellm_test_suite::live::require(
            &litellm_test_suite::test_id!(),
            &[
                "LITELLM_TEST_PROMPT_SECURITY_API_BASE",
                "LITELLM_TEST_PROMPT_SECURITY_API_KEY",
            ],
        )
        .unwrap() else {
            return;
        };
        let base = &env["LITELLM_TEST_PROMPT_SECURITY_API_BASE"];
        let cfg = instance(
            json!({ "api_base": base, "data_categories": ["images"] }),
            Some(("api_key", &env["LITELLM_TEST_PROMPT_SECURITY_API_KEY"])),
        );
        let mut input = input_of(Direction::Request, &["What is in this picture?"]);
        image_at(
            &mut input,
            "/messages/0/content/1",
            InlineImage::new("image/png", ONE_PIXEL_PNG),
        );
        let verdict = run_on(
            public(base).as_ref(),
            &PromptSecurityDriver::new(),
            &cfg,
            (Mode::PreCall, &input),
            (&RequestFacts::default(), &PiiVault::default()),
        )
        .await;
        assert!(
            verdict.is_ok(),
            "the sanitization job did not end in a verdict: {verdict:?}"
        );
    }

    #[tokio::test]
    async fn xecguard_grounding_roundtrip() {
        let Some(env) = litellm_test_suite::live::require(
            &litellm_test_suite::test_id!(),
            &["LITELLM_TEST_XECGUARD_API_KEY"],
        )
        .unwrap() else {
            return;
        };
        let base = "https://api-xecguard.cycraft.ai";
        let cfg = instance(
            json!({}),
            Some(("api_key", &env["LITELLM_TEST_XECGUARD_API_KEY"])),
        );
        let (facts, vault) = (grounded(), PiiVault::default());
        let egress = public(base);
        let driver = XecGuardDriver::new();
        run_on(
            egress.as_ref(),
            &driver,
            &cfg,
            (Mode::PreCall, &asked()),
            (&facts, &vault),
        )
        .await
        .unwrap();
        let answer = input_of(Direction::Response, &["Paris is the capital of France."]);
        let verdict = run_on(
            egress.as_ref(),
            &driver,
            &cfg,
            (Mode::PostCall, &answer),
            (&facts, &vault),
        )
        .await;
        assert!(
            verdict.is_ok(),
            "the grounding answer was not a decision: {verdict:?}"
        );
    }
}
