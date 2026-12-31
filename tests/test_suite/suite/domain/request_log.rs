use std::net::IpAddr;

use jiff::Timestamp;
use litellm_domain::admin::settings::{BodyMode, SettingsError};
use litellm_domain::ids::{OrgId, RequestId, TeamId};
use litellm_domain::request_log::PatternLimits;
use litellm_domain::request_log::redaction::{BodyRedactor, redact_error_message};
use litellm_domain::request_log::retention::{RetentionError, check_patterns, stricter_mode};
use litellm_domain::request_log::{
    AuthFailureDetailLimiter, BodyDecision, ClientKind, GuardrailEffect, Outcome, OutcomeInput,
    PluginStop, RequestLogRecord, RetentionPolicy, RollupKey, RouteFamily, SampleDecision, Stage,
    Surface, body_decision, classify_client, classify_outcome, decide_sample, stored_headers,
    truncate_body, truncate_text,
};
use litellm_util::redaction::SecretRedactor;
use ulid::Ulid;

fn input(status: u16, code: Option<&str>, cancelled: bool, stage: Stage) -> OutcomeInput<'_> {
    OutcomeInput {
        http_status: status,
        error_code: code,
        cancelled_by_client: cancelled,
        stage,
        plugin_stop: None,
    }
}

#[test]
fn classify_outcome_table() {
    let stages = [
        Stage::Auth,
        Stage::Admission,
        Stage::Dispatch,
        Stage::Settlement,
    ];
    let table: [(u16, Outcome); 12] = [
        (200, Outcome::Success),
        (401, Outcome::RejectedAuth),
        (403, Outcome::RejectedForbidden),
        (400, Outcome::RejectedInvalid),
        (404, Outcome::RejectedInvalid),
        (413, Outcome::RejectedInvalid),
        (422, Outcome::RejectedInvalid),
        (429, Outcome::RejectedRateLimit),
        (402, Outcome::RejectedBudget),
        (502, Outcome::UpstreamError),
        (503, Outcome::Unavailable),
        (409, Outcome::RejectedInvalid),
    ];
    for stage in stages {
        for (status, want) in table {
            assert_eq!(
                classify_outcome(&input(status, None, false, stage)),
                want,
                "{status}"
            );
            assert_eq!(
                classify_outcome(&input(status, None, true, stage)),
                Outcome::ClientCancelled,
                "a cancelled client wins over {status}"
            );
        }
    }
    assert_eq!(
        classify_outcome(&input(500, None, false, Stage::Admission)),
        Outcome::GatewayError
    );
    assert_eq!(
        classify_outcome(&input(500, None, false, Stage::Dispatch)),
        Outcome::UpstreamError
    );
    assert_eq!(
        classify_outcome(&input(
            500,
            Some("upstream_failed"),
            false,
            Stage::Settlement
        )),
        Outcome::UpstreamError
    );
    assert_eq!(
        classify_outcome(&input(200, Some("stream_failed"), false, Stage::Dispatch)),
        Outcome::UpstreamError,
        "a stream that failed after its commit point is an upstream error"
    );
}

#[test]
fn outcome_names_round_trip() {
    for outcome in [
        Outcome::Success,
        Outcome::ClientCancelled,
        Outcome::RejectedAuth,
        Outcome::RejectedForbidden,
        Outcome::RejectedInvalid,
        Outcome::RejectedRateLimit,
        Outcome::RejectedBudget,
        Outcome::UpstreamError,
        Outcome::GatewayError,
        Outcome::Unavailable,
        Outcome::BlockedByGuardrail,
        Outcome::AbortedByPlugin,
    ] {
        assert_eq!(outcome.name().parse::<Outcome>(), Ok(outcome));
    }
    assert_eq!(Outcome::BlockedByGuardrail.name(), "blocked_by_guardrail");
    assert_eq!(Outcome::AbortedByPlugin.name(), "aborted_by_plugin");
}

#[test]
fn only_a_guardrail_block_before_the_call_is_blocked_by_guardrail() {
    assert_eq!(PluginStop::of(true, true), PluginStop::BlockedByGuardrail);
    for (before_call, guardrail_block) in [(true, false), (false, true), (false, false)] {
        assert_eq!(
            PluginStop::of(before_call, guardrail_block),
            PluginStop::AbortedByPlugin,
            "before the call {before_call}, a guardrail block {guardrail_block}"
        );
    }
}

#[test]
fn a_plugin_stop_names_the_outcome_whatever_the_status_unless_the_client_left() {
    for (stop, want) in [
        (PluginStop::BlockedByGuardrail, Outcome::BlockedByGuardrail),
        (PluginStop::AbortedByPlugin, Outcome::AbortedByPlugin),
    ] {
        for status in [200, 400, 403, 451, 500, 503, 504] {
            let stopped = |cancelled| OutcomeInput {
                plugin_stop: Some(stop),
                ..input(
                    status,
                    Some("plugin_unavailable"),
                    cancelled,
                    Stage::Dispatch,
                )
            };
            assert_eq!(classify_outcome(&stopped(false)), want, "{status}");
            assert_eq!(
                classify_outcome(&stopped(true)),
                Outcome::ClientCancelled,
                "a cancelled client wins over a plugin stop at {status}"
            );
        }
    }
}

fn policy(mode: BodyMode) -> RetentionPolicy {
    RetentionPolicy {
        body_mode: mode,
        ..RetentionPolicy::default()
    }
}

#[test]
fn auth_failure_never_stores_a_body() {
    for mode in [BodyMode::None, BodyMode::ErrorsOnly, BodyMode::All] {
        assert_eq!(
            body_decision(
                &policy(mode),
                Outcome::RejectedAuth,
                true,
                GuardrailEffect::None
            ),
            BodyDecision::None
        );
    }
}

#[test]
fn no_principal_never_stores_a_body() {
    assert_eq!(
        body_decision(
            &policy(BodyMode::All),
            Outcome::Success,
            false,
            GuardrailEffect::None
        ),
        BodyDecision::None
    );
}

#[test]
fn guardrail_masked_stores_only_the_masked_version_and_blocked_output_never() {
    assert_eq!(
        body_decision(
            &policy(BodyMode::All),
            Outcome::Success,
            true,
            GuardrailEffect::Masked
        ),
        BodyDecision::Store {
            masked_only: true,
            include_upstream: false
        }
    );
    assert_eq!(
        body_decision(
            &policy(BodyMode::All),
            Outcome::Success,
            true,
            GuardrailEffect::Blocked
        ),
        BodyDecision::None
    );
    assert_eq!(
        body_decision(
            &policy(BodyMode::All),
            Outcome::Success,
            true,
            GuardrailEffect::None
        ),
        BodyDecision::Store {
            masked_only: false,
            include_upstream: false
        }
    );
}

#[test]
fn errors_only_mode_skips_successful_bodies() {
    let p = policy(BodyMode::ErrorsOnly);
    assert_eq!(
        body_decision(&p, Outcome::Success, true, GuardrailEffect::None),
        BodyDecision::None
    );
    assert!(matches!(
        body_decision(&p, Outcome::UpstreamError, true, GuardrailEffect::None),
        BodyDecision::Store { .. }
    ));
    assert_eq!(
        body_decision(
            &policy(BodyMode::None),
            Outcome::UpstreamError,
            true,
            GuardrailEffect::None
        ),
        BodyDecision::None
    );
}

#[test]
fn stored_headers_are_a_whitelist_and_strip_credentials() {
    let h = |n: &str| (n.to_owned(), "v".to_owned());
    let kept = stored_headers(&[
        h("Content-Type"),
        h("User-Agent"),
        h("anthropic-beta"),
        h("openai-beta"),
        h("Authorization"),
        h("x-api-key"),
        h("Cookie"),
        h("x-forwarded-for"),
        h("x-custom"),
    ]);
    let names: Vec<&str> = kept.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(
        names,
        [
            "content-type",
            "user-agent",
            "anthropic-beta",
            "openai-beta"
        ]
    );
}

#[test]
fn tighten_never_loosens() {
    let platform = RetentionPolicy {
        body_mode: BodyMode::ErrorsOnly,
        body_retention_days: 10,
        max_body_bytes: 1000,
        success_sample_rate: 0.5,
        ..RetentionPolicy::default()
    };
    let wider = RetentionPolicy {
        body_mode: BodyMode::All,
        body_retention_days: 30,
        max_body_bytes: 5000,
        store_upstream_request: true,
        success_sample_rate: 1.0,
        ..RetentionPolicy::default()
    };
    let effective = RetentionPolicy::tighten(&platform, Some(&wider), Some(&wider));
    assert_eq!(effective, platform, "a wider layer changes nothing");
    let narrower = RetentionPolicy {
        body_mode: BodyMode::None,
        body_retention_days: 3,
        max_body_bytes: 100,
        success_sample_rate: 0.1,
        ..RetentionPolicy::default()
    };
    let effective = RetentionPolicy::tighten(&platform, Some(&narrower), None);
    assert_eq!(effective.body_mode, BodyMode::None);
    assert_eq!(effective.body_retention_days, 3);
    assert_eq!(effective.max_body_bytes, 100);
    assert!((effective.success_sample_rate - 0.1).abs() < f64::EPSILON);
    assert_eq!(
        stricter_mode(BodyMode::All, BodyMode::ErrorsOnly),
        BodyMode::ErrorsOnly
    );
    assert_eq!(wider.loosens(&platform), Some("body_mode"));
    assert_eq!(narrower.loosens(&platform), None);
    let mut upstream = narrower.clone();
    upstream.store_upstream_request = true;
    assert_eq!(upstream.loosens(&platform), Some("store_upstream_request"));
}

#[test]
fn the_client_address_is_stored_by_default_and_any_layer_may_only_turn_it_off() {
    let platform = RetentionPolicy::default();
    assert!(platform.store_client_ip, "stored by default, as before");
    let off = RetentionPolicy {
        store_client_ip: false,
        ..RetentionPolicy::default()
    };
    assert!(!RetentionPolicy::tighten(&platform, Some(&off), None).store_client_ip);
    assert!(!RetentionPolicy::tighten(&platform, None, Some(&off)).store_client_ip);
    assert!(
        !RetentionPolicy::tighten(&off, Some(&platform), Some(&platform)).store_client_ip,
        "a lower layer cannot turn it back on"
    );
    assert_eq!(off.loosens(&platform), None);
    assert_eq!(platform.loosens(&off), Some("store_client_ip"));
    assert!(
        serde_json::from_value::<RetentionPolicy>(serde_json::json!({}))
            .unwrap()
            .store_client_ip
    );
}

#[test]
fn retention_validation_bounds() {
    let mut p = RetentionPolicy::default();
    assert!(p.validate(30, &PatternLimits::default()).is_ok());
    let days = Err(SettingsError {
        path: "body_retention_days",
        reason: "must be at least 1 and at most the platform ceiling",
    });
    p.body_retention_days = 0;
    assert_eq!(p.validate(30, &PatternLimits::default()), days);
    p.body_retention_days = 31;
    assert_eq!(p.validate(30, &PatternLimits::default()), days);
    p.body_retention_days = 30;
    assert!(p.validate(30, &PatternLimits::default()).is_ok());
}

#[test]
fn extra_patterns_over_count_length_or_compile_size_are_rejected() {
    assert!(check_patterns(&vec!["a".to_owned(); 50], &PatternLimits::default()).is_ok());
    let limits = PatternLimits::default();
    let not_compiled = Err(RetentionError::Pattern(
        "a pattern does not compile within its limits",
    ));
    assert_eq!(
        check_patterns(&vec!["a".to_owned(); 51], &limits),
        Err(RetentionError::Pattern("too many patterns"))
    );
    assert_eq!(
        check_patterns(&["a".repeat(501)], &limits),
        Err(RetentionError::Pattern(
            "a pattern is too short or too long"
        ))
    );
    assert_eq!(check_patterns(&["(".to_owned()], &limits), not_compiled);
    assert_eq!(
        check_patterns(&["(a{1000}){1000}".to_owned()], &limits),
        not_compiled,
        "over the compile size limit"
    );
    let mut p = RetentionPolicy::default();
    p.redaction.extra_patterns = vec!["(a{1000}){1000}".to_owned()];
    assert_eq!(
        p.validate(30, &limits),
        Err(SettingsError {
            path: "redaction.extra_patterns",
            reason: "too many patterns, a pattern too long, or one that does not compile within \
                     the size limit",
        })
    );
}

#[test]
fn error_message_is_redacted_by_the_secret_redactor_and_bounded_to_2_kib() {
    let redactor = SecretRedactor::new(16).expect("redactor");
    let secret = "sk-abcdefghijklmnopqrstuvwxyz0123456789";
    let out = redact_error_message(&redactor, &format!("failed with {secret} at /etc/passwd"));
    assert!(!out.contains(secret) && !out.contains("/etc/passwd"));
    let long = redact_error_message(&redactor, &"é".repeat(5000));
    assert!(long.len() <= 2048 && long.is_char_boundary(long.len()));
}

#[test]
fn body_redactor_applies_the_extra_patterns() {
    let redactor = SecretRedactor::new(16).expect("redactor");
    let mut p = RetentionPolicy::default();
    p.redaction.extra_patterns = vec![r"\d{4}-\d{4}".to_owned()];
    let r = BodyRedactor::new(&redactor, &p).expect("compiles");
    let (out, hits) = r.redact("card 1234-5678 and 1111-2222");
    assert_eq!(out, "card REDACTED and REDACTED");
    assert_eq!(hits, 2);
}

#[test]
fn user_agent_and_requested_model_are_truncated_on_char_boundaries() {
    let ua = "é".repeat(200);
    let cut = truncate_text(&ua, 256);
    assert!(cut.len() <= 256 && cut.len().is_multiple_of(2));
    assert_eq!(truncate_text("short", 256), "short");
}

fn ip(n: u8) -> IpAddr {
    IpAddr::from([10, 0, 0, n])
}

fn at(ms: i64) -> Timestamp {
    Timestamp::from_millisecond(1_700_000_000_000 + ms).expect("timestamp")
}

#[test]
fn auth_failure_detail_limiter_is_50_per_second_per_instance_and_20_per_minute_per_ip() {
    let mut limiter = AuthFailureDetailLimiter::new(50, 20);
    let kept = |l: &mut AuthFailureDetailLimiter, n: u8, ms: i64| {
        decide_sample(Outcome::RejectedAuth, 1.0, 0, l, ip(n), at(ms))
    };
    // One IP: 20 rows a minute.
    let mut count = 0;
    for i in 0..30 {
        if kept(&mut limiter, 1, i) == (SampleDecision::Keep { weight: 1 }) {
            count += 1;
        }
    }
    assert_eq!(count, 20);
    assert_eq!(kept(&mut limiter, 1, 59_000), SampleDecision::RollupOnly);
    assert_eq!(
        kept(&mut limiter, 1, 61_000),
        SampleDecision::Keep { weight: 1 },
        "the window slides"
    );
    // Many IPs: 50 rows a second per instance.
    let mut limiter = AuthFailureDetailLimiter::new(50, 20);
    let mut count = 0;
    for n in 0..100u8 {
        if kept(&mut limiter, n, 0) == (SampleDecision::Keep { weight: 1 }) {
            count += 1;
        }
    }
    assert_eq!(count, 50);
    assert_eq!(
        kept(&mut limiter, 200, 1_000),
        SampleDecision::Keep { weight: 1 }
    );
}

#[test]
fn non_auth_failures_are_always_kept() {
    let mut limiter = AuthFailureDetailLimiter::new(0, 0);
    for outcome in [
        Outcome::ClientCancelled,
        Outcome::RejectedForbidden,
        Outcome::RejectedInvalid,
        Outcome::RejectedRateLimit,
        Outcome::RejectedBudget,
        Outcome::UpstreamError,
        Outcome::GatewayError,
        Outcome::Unavailable,
    ] {
        assert_eq!(
            decide_sample(outcome, 0.0, 0, &mut limiter, ip(1), at(0)),
            SampleDecision::Keep { weight: 1 }
        );
    }
}

#[test]
fn success_sampling_weight_is_the_inverse_rate_and_zero_rate_keeps_nothing() {
    let mut limiter = AuthFailureDetailLimiter::new(50, 20);
    let mut decide = |rate: f64, draw: u64| {
        decide_sample(Outcome::Success, rate, draw, &mut limiter, ip(1), at(0))
    };
    assert_eq!(decide(0.0, 0), SampleDecision::RollupOnly);
    assert_eq!(decide(1.0, u64::MAX), SampleDecision::Keep { weight: 1 });
    assert_eq!(decide(0.1, 0), SampleDecision::Keep { weight: 10 });
    assert_eq!(decide(0.1, u64::MAX), SampleDecision::RollupOnly);
    assert_eq!(decide(0.25, 0), SampleDecision::Keep { weight: 4 });
    assert_eq!(decide(f64::NAN, 0), SampleDecision::RollupOnly);
}

#[test]
fn truncation_respects_utf8_and_sets_the_flag() {
    let (same, cut) = truncate_body(b"abc", 3);
    assert_eq!((same.as_slice(), cut), (b"abc".as_slice(), false));
    let text = "aé".as_bytes(); // 3 bytes, the é is bytes 1..3
    let (out, cut) = truncate_body(text, 2);
    assert_eq!((out.as_slice(), cut), (b"a".as_slice(), true));
    assert!(std::str::from_utf8(&out).is_ok());
}

fn record(outcome: Outcome) -> RequestLogRecord {
    RequestLogRecord {
        request_id: RequestId::from_ulid(Ulid::new()),
        started_at: at(0),
        ended_at: at(15),
        ttft_ms: Some(5),
        instance_id: None,
        surface: Surface::Inference,
        route_family: RouteFamily::new("chat").expect("family"),
        http_status: 200,
        outcome,
        error_code: None,
        error_message: None,
        upstream_status: None,
        key_id: None,
        key_prefix: None,
        org_id: Some(OrgId::new(Ulid::new())),
        team_id: Some(TeamId::new(Ulid::new())),
        project_id: None,
        user_id: None,
        service_account_id: None,
        end_user_id: None,
        agent_id: None,
        client_ip: Some(ip(1)),
        user_agent: Some("claude-code/1.0".to_owned()),
        session_id: None,
        tags: vec![],
        requested_model: None,
        requested_group_id: None,
        served_group_id: None,
        deployment_id: None,
        provider: Some("openai".to_owned()),
        attempts: 1,
        fallback_used: false,
        cache_hit: false,
        stream: false,
        usage_summary: None,
        cost_display: None,
        billed_at: None,
        trace_id: None,
        mcp_server_id: None,
        tool_name: None,
        guardrails: vec![],
        body_stored: false,
        sample_weight: 1,
    }
}

#[test]
fn rollup_key_for_auth_failure_has_no_tenant_dimension_and_no_ip() {
    let ok = RollupKey::from_record(&record(Outcome::Success));
    assert!(ok.org_id.is_some() && ok.team_id.is_some() && ok.provider.is_some());
    assert_eq!(ok.client_kind, ClientKind::ClaudeCode);
    let failed = RollupKey::from_record(&record(Outcome::RejectedAuth));
    assert!(failed.org_id.is_none() && failed.team_id.is_none() && failed.provider.is_none());
    assert!(
        failed.key_id.is_none() && failed.user_id.is_none() && failed.served_group_id.is_none()
    );
    assert_eq!(record(Outcome::Success).duration_ms(), 15);
}

#[test]
fn client_kind_table() {
    let table = [
        ("claude-code/2.0 (cli)", ClientKind::ClaudeCode),
        ("codex_cli_rs/0.1", ClientKind::Codex),
        ("Cursor/0.40", ClientKind::Cursor),
        ("Anthropic/Python 0.40", ClientKind::AnthropicSdk),
        ("OpenAI/Python 1.50", ClientKind::OpenAiSdk),
        ("curl/8.4.0", ClientKind::Curl),
        ("Mozilla/5.0 (Macintosh)", ClientKind::Browser),
        ("", ClientKind::Other),
        ("my-tool", ClientKind::Other),
    ];
    for (ua, want) in table {
        assert_eq!(classify_client(ua), want, "{ua}");
    }
    for kind in [ClientKind::ClaudeCode, ClientKind::Other, ClientKind::Curl] {
        assert_eq!(kind.name().parse::<ClientKind>(), Ok(kind));
    }
}

fn sources(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            sources(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

#[test]
fn cost_display_is_never_aggregated() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../crates");
    let mut files = Vec::new();
    sources(&root, &mut files);
    assert!(!files.is_empty());
    for file in files {
        let path = file.to_string_lossy().replace('\\', "/");
        let text = std::fs::read_to_string(&file).expect("source");
        if !text.contains("cost_display") {
            continue;
        }
        let allowed = path.contains("/domain/src/request_log/")
            || path.contains("/infra-postgres/src/request_log/")
            || path.contains("/app/src/request_log/")
            || path.contains("/ports/src/request_log")
            || path.contains("/api-http/src/request_log_mw")
            || path.contains("/app/src/admin/request_logs")
            || path.contains("/api-http/src/admin/request_logs")
            || path.contains("/app/src/session_summary")
            || path.contains("/ports/src/session_summary")
            || path.contains("/infra-redis/src/session_summary")
            || path.contains("/api-http/src/session_summary")
            || path.contains("/cli/src/cmd/statusline")
            || path.contains("/client/src/data/sessions")
            || path.contains("/app/src/inference/");
        assert!(
            allowed,
            "{path} mentions cost_display outside the request log modules"
        );
        for line in text.lines().filter(|l| l.contains("cost_display")) {
            let upper = line.to_ascii_uppercase();
            assert!(
                !upper.contains("SUM(") && !upper.contains("AVG("),
                "{path}: cost_display inside an aggregate: {line}"
            );
        }
    }
}

#[test]
fn retention_days_use_the_retention_cap_minimum() {
    let layer = |days: u32| RetentionPolicy {
        body_retention_days: days,
        ..RetentionPolicy::default()
    };
    let (platform, org, team) = (layer(30), layer(14), layer(60));
    let effective = RetentionPolicy::tighten(&platform, Some(&org), Some(&team));
    assert_eq!(
        effective.body_retention_days, 14,
        "the smallest layer wins, a team cannot widen"
    );
    assert_eq!(
        RetentionPolicy::tighten(&platform, None, Some(&team)).body_retention_days,
        30
    );
    let limits = PatternLimits::default();
    assert!(
        layer(14).validate(14, &limits).is_ok(),
        "the cap itself is allowed"
    );
    let above = layer(15)
        .validate(14, &limits)
        .expect_err("one day above the cap");
    assert_eq!(above.path, "body_retention_days");
    assert!(
        layer(0).validate(14, &limits).is_err(),
        "zero days is no retention, not unlimited"
    );
}

#[test]
fn a_request_counts_on_the_day_the_ledger_has_it() {
    let stamp = |text: &str| text.parse::<Timestamp>().expect("timestamp");
    let arrived = RequestLogRecord {
        started_at: stamp("2026-12-30T23:59:59Z"),
        ended_at: stamp("2026-12-31T00:00:05Z"),
        ..record(Outcome::Success)
    };
    let day = |r: &RequestLogRecord| RollupKey::from_record(r).day.to_string();
    assert_eq!(day(&arrived), "2026-12-30", "the ledger does not have it");
    let billed = RequestLogRecord {
        billed_at: Some(stamp("2026-12-31T00:00:01Z")),
        ..arrived
    };
    assert_eq!(day(&billed), "2026-12-31");
}

/// Every count has a prime of its own, so a sum that leaves one out or takes one twice is another
/// number.
#[test]
fn a_rollup_counts_audio_image_and_video_like_the_ledger() {
    use litellm_domain::request_log::RollupCounts;
    use litellm_domain::usage::{TokenTotals, Usage};
    let usage = Usage {
        input_uncached: 2,
        audio_in: 3,
        image_in: 5,
        video_in: 7,
        output_text: 11,
        output_reasoning: 13,
        audio_out: 17,
        image_out: 19,
        cache_read: 23,
        cache_read_audio: 29,
        cache_read_image: 31,
        cache_write_5m: 37,
        cache_write_1h: 41,
        cache_write_12h: 43,
        ..Usage::default()
    };
    assert_eq!(
        usage.token_totals(),
        TokenTotals {
            input: 2 + 3 + 5 + 7,
            output: 11 + 13 + 17 + 19,
            cache_read: 23 + 29 + 31,
            cache_write: 37 + 41 + 43,
        }
    );
    let counts = RollupCounts::of(&RequestLogRecord {
        usage_summary: Some(usage),
        ..record(Outcome::Success)
    });
    assert_eq!(
        (
            counts.input_tokens,
            counts.output_tokens,
            counts.cache_read_tokens,
            counts.cache_write_tokens,
        ),
        (17, 60, 83, 121)
    );
}

#[test]
fn a_rollup_count_that_does_not_fit_is_the_largest_that_does() {
    use litellm_domain::request_log::RollupCounts;
    use litellm_domain::usage::Usage;
    let counts = RollupCounts::of(&RequestLogRecord {
        usage_summary: Some(Usage {
            input_uncached: u64::MAX,
            audio_in: 1,
            ..Usage::default()
        }),
        ..record(Outcome::Success)
    });
    assert_eq!(counts.input_tokens, i64::MAX);
}

#[test]
fn a_record_lists_the_guardrails_that_decided_on_it_in_order() {
    use litellm_domain::ids::GuardrailId;
    use litellm_domain::request_log::record::GuardrailDecision;
    let (first, second) = (
        GuardrailId::new(Ulid::from_parts(1, 1)),
        GuardrailId::new(Ulid::from_parts(1, 2)),
    );
    let r = RequestLogRecord {
        guardrails: vec![
            GuardrailDecision {
                guardrail_id: first,
                decision: "allow",
                duration_ms: 3,
            },
            GuardrailDecision {
                guardrail_id: second,
                decision: "block",
                duration_ms: 9,
            },
        ],
        ..record(Outcome::RejectedForbidden)
    };
    assert_eq!(r.guardrail_ids(), vec![first, second]);
    assert!(record(Outcome::Success).guardrail_ids().is_empty());
}

#[test]
fn a_cut_inside_a_character_backs_off_to_its_start() {
    assert_eq!(truncate_text("ééé", 3), "é");
    assert_eq!(truncate_text("aé", 2), "a");
    assert_eq!(truncate_text("é", 1), "");
}

#[test]
fn the_built_in_secret_rules_count_as_one_hit() {
    let redactor = SecretRedactor::new(16).expect("redactor");
    let r = BodyRedactor::new(&redactor, &RetentionPolicy::default()).expect("compiles");
    let secret = "sk-abcdefghijklmnopqrstuvwxyz0123456789";
    let (out, hits) = r.redact(&format!("key {secret} and again {secret}"));
    assert!(!out.contains(secret));
    assert_eq!(hits, 1);
    assert_eq!(
        r.redact("nothing secret here"),
        ("nothing secret here".to_owned(), 0)
    );
}

#[test]
fn a_layer_may_not_drop_the_guardrail_mask_or_an_extra_pattern_of_the_layer_above() {
    use litellm_domain::admin::settings::RedactionSettings;
    let with = |patterns: &[&str], mask: bool| RetentionPolicy {
        redaction: RedactionSettings {
            extra_patterns: patterns.iter().map(|p| (*p).to_owned()).collect(),
            use_guardrail_mask: mask,
        },
        ..RetentionPolicy::default()
    };
    let card = r"\d{4}-\d{4}";
    let platform = with(&[card], true);
    assert_eq!(
        with(&[card], false).loosens(&platform),
        Some("redaction.use_guardrail_mask")
    );
    assert_eq!(
        with(&[], true).loosens(&platform),
        Some("redaction.extra_patterns")
    );
    assert_eq!(with(&[card], true).loosens(&platform), None);
    assert_eq!(with(&[card, "ssn-\\d+"], true).loosens(&platform), None);
}

#[test]
fn rollups_fold_new_keys_past_the_cardinality_guard_into_the_key_without_tenant_dimensions() {
    use litellm_domain::request_log::RollupAccumulator;
    let acc = RollupAccumulator::new();
    // `record` gives every record its own organization and team, so each is a new key.
    for _ in 0..100_000 {
        acc.add(&record(Outcome::Success));
    }
    acc.add(&record(Outcome::Success));
    acc.add(&record(Outcome::UpstreamError));
    let drained = acc.drain();
    assert_eq!(drained.requests.len(), 100_001);
    let folded: Vec<_> = drained
        .requests
        .iter()
        .filter(|(key, _)| key.org_id.is_none())
        .collect();
    assert_eq!(folded.len(), 1);
    let (key, counts) = folded[0];
    assert!(key.team_id.is_none() && key.provider.is_none() && key.key_id.is_none());
    assert_eq!(key.route_family.as_str(), "chat");
    assert_eq!((counts.requests, counts.errors), (2, 1));
    assert!(acc.drain().is_empty());
}

#[test]
fn a_tool_call_is_tallied_per_server_and_tool_and_a_failed_flush_is_restored() {
    use litellm_domain::ids::McpServerId;
    use litellm_domain::request_log::{RollupAccumulator, RollupCounts, ToolCounts};
    let server = McpServerId::new(Ulid::from_parts(1, 7));
    let call = RequestLogRecord {
        surface: Surface::Mcp,
        route_family: RouteFamily::new("mcp_tools_call").expect("family"),
        mcp_server_id: Some(server),
        tool_name: Some("search".to_owned()),
        ..record(Outcome::Success)
    };
    let acc = RollupAccumulator::new();
    acc.add(&call);
    let first = acc.drain();
    assert_eq!(first.tools.len(), 1);
    let (tool_key, tool_counts) = first.tools[0].clone();
    assert_eq!(tool_key.mcp_server_id, server);
    assert_eq!(tool_key.tool_name, "search");
    assert_eq!(
        (tool_key.org_id, tool_key.team_id),
        (call.org_id, call.team_id)
    );
    assert_eq!(
        tool_counts,
        ToolCounts {
            calls: 1,
            errors: 0,
            duration_ms_sum: 15,
        }
    );
    let (request_key, request_counts) = first.requests[0].clone();
    acc.restore(first);
    acc.add(&call);
    let second = acc.drain();
    assert_eq!(
        second.tools,
        vec![(
            tool_key,
            ToolCounts {
                calls: 2,
                errors: 0,
                duration_ms_sum: 30,
            }
        )]
    );
    assert_eq!(
        second.requests,
        vec![(
            request_key,
            RollupCounts {
                requests: 2,
                sampled_logs: 2,
                duration_ms_sum: 30,
                ttft_ms_sum: 10,
                ttft_count: 2,
                ..request_counts
            }
        )]
    );

    let rejected = RequestLogRecord {
        outcome: Outcome::RejectedAuth,
        http_status: 401,
        ..call
    };
    acc.add(&rejected);
    let tools = acc.drain().tools;
    assert_eq!(tools.len(), 1);
    assert_eq!((tools[0].0.org_id, tools[0].0.team_id), (None, None));
    assert_eq!(tools[0].1.errors, 1);
}

#[test]
fn the_limiter_tracks_at_most_4096_addresses_until_their_minute_has_passed() {
    let mut limiter = AuthFailureDetailLimiter::new(10_000, 20);
    let address = |n: u32| IpAddr::from(std::net::Ipv4Addr::from(0x0A00_0000 + n));
    for n in 0..4096 {
        assert!(limiter.admit(address(n), at(0)), "{n}");
    }
    assert!(
        !limiter.admit(address(4096), at(0)),
        "a new address beyond the bound is refused"
    );
    assert!(
        limiter.admit(address(0), at(1)),
        "a tracked address keeps its own limit"
    );
    assert!(
        limiter.admit(address(4096), at(61_001)),
        "once the minute has passed the old addresses are dropped"
    );
}
