//! The bounds and cross-key rules of the bootstrap configuration ([协调方按推荐裁定 2026-12-07：
//! ruling 144] C3, C4, C9): every numeric key out of its range and every cross-key rule broken is
//! refused at load with the key path, never clamped; the secret keys accept only `secret://`
//! references and a value given inline is refused without being echoed.

use super::config::check_config;
use super::{Fixture, STARTUP, set, str_field};

fn text(value: &str) -> toml::Value {
    toml::Value::String(value.to_owned())
}

/// One edit of `fx.config()`: `key = value`.
fn edit(key: &str, value: impl Into<toml::Value>) -> (String, toml::Value) {
    (key.to_owned(), value.into())
}

/// A configuration that must be refused: the key its error names, the edits that break the rule
/// and a text the error carries.
struct Refusal {
    key: String,
    edits: Vec<(String, toml::Value)>,
    expected: String,
}

fn refusal(key: &str, edits: Vec<(String, toml::Value)>, expected: &str) -> Refusal {
    Refusal {
        key: key.to_owned(),
        edits,
        expected: expected.to_owned(),
    }
}

/// Runs `check-config` on `fx.config()` with `edits` applied; exit code and stderr.
fn check_with(fx: &Fixture, case: &str, edits: &[(String, toml::Value)]) -> (Option<i32>, String) {
    let mut config = fx.config();
    for (key, value) in edits {
        set(&mut config, key, value.clone());
    }
    check_config(case, &toml::to_string(&config).unwrap())
}

/// Each case must exit 2 with its key and expected text in the error; the survivors are reported
/// together.
fn assert_refused(fx: &Fixture, prefix: &str, cases: &[Refusal]) {
    let mut survivors = Vec::new();
    for (index, case) in cases.iter().enumerate() {
        let (code, stderr) = check_with(fx, &format!("{prefix}_{index}"), &case.edits);
        if code != Some(2) || !stderr.contains(&case.key) || !stderr.contains(&case.expected) {
            survivors.push(format!(
                "{} {:?}: exit {code:?}: {stderr}",
                case.key, case.edits
            ));
        }
    }
    assert!(
        survivors.is_empty(),
        "accepted or misreported: {survivors:#?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn body_days_above_the_body_retention_cap_is_refused_not_clamped() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    let fx = Fixture::new("server_rules_body_days");
    let (code, stderr) = check_with(
        &fx,
        "server_rules_body_days_equal",
        &[
            edit("retention.body_days", 20),
            edit("retention.body_retention_cap_days", 20),
        ],
    );
    assert_eq!(code, Some(0), "a default at the cap is accepted: {stderr}");
    let rule = "must not exceed retention.body_retention_cap_days";
    assert_refused(
        &fx,
        "server_rules_body_days",
        &[
            refusal(
                "retention.body_days",
                vec![
                    edit("retention.body_days", 21),
                    edit("retention.body_retention_cap_days", 20),
                ],
                rule,
            ),
            // Above the default cap of 30.
            refusal(
                "retention.body_days",
                vec![edit("retention.body_days", 31)],
                rule,
            ),
        ],
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn retention_days_out_of_range_are_refused_naming_the_key() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    let fx = Fixture::new("server_rules_retention");
    let mut cases = vec![refusal(
        "retention.request_log_days",
        vec![edit("retention.request_log_days", 3651)],
        "between 0 and 3650",
    )];
    for key in [
        "retention.body_retention_cap_days",
        "retention.autorouter_baseline_days",
        "retention.smart_rollup_event_days",
        "retention.telemetry_report_days",
    ] {
        cases.push(refusal(key, vec![edit(key, 0)], "between 1 and 3650"));
        cases.push(refusal(key, vec![edit(key, 3651)], "between 1 and 3650"));
    }
    assert_refused(&fx, "server_rules_retention", &cases);
}

#[tokio::test(flavor = "multi_thread")]
async fn stdio_spec_ceilings_out_of_range_are_refused_without_a_runner() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    let fx = Fixture::new("server_rules_sandbox");
    let mut cases = Vec::new();
    for (key, max) in [
        ("sandbox_client.max_cpu_millis", 64_000),
        ("sandbox_client.max_memory_mib", 262_144),
        ("sandbox_client.max_pids", 65_536),
        ("sandbox_client.max_tmp_disk_mib", 1_048_576),
    ] {
        let range = format!("between 1 and {max}");
        cases.push(refusal(key, vec![edit(key, 0)], &range));
        cases.push(refusal(key, vec![edit(key, max + 1)], &range));
    }
    for key in ["sandbox_client.max_lifetime", "sandbox_client.max_idle_ttl"] {
        cases.push(refusal(key, vec![edit(key, "8d")], "between 5 and 604800"));
        cases.push(refusal(key, vec![edit(key, "4s")], "between 5 and 604800"));
    }
    assert_refused(&fx, "server_rules_sandbox", &cases);
}

#[tokio::test(flavor = "multi_thread")]
async fn counts_and_intervals_without_a_range_before_are_refused_out_of_range() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    let fx = Fixture::new("server_rules_counts");
    assert_refused(
        &fx,
        "server_rules_counts",
        &[
            refusal(
                "request_log.write_retries",
                vec![edit("request_log.write_retries", 11)],
                "between 0 and 10",
            ),
            refusal(
                "request_log.drop_warning_threshold",
                vec![edit("request_log.drop_warning_threshold", 100_000_001)],
                "between 0 and 100000000",
            ),
            refusal(
                "redis.health_interval",
                vec![edit("redis.health_interval", "50ms")],
                "between 100 and 3600000",
            ),
            refusal(
                "redis.health_interval",
                vec![edit("redis.health_interval", "2h")],
                "between 100 and 3600000",
            ),
            refusal(
                "telemetry.prometheus.max_series_per_metric",
                vec![edit(
                    "telemetry.prometheus.max_series_per_metric",
                    1_000_001,
                )],
                "between 1 and 1000000",
            ),
            refusal(
                "policy.draft_cache_ttl",
                vec![edit("policy.draft_cache_ttl", "2h")],
                "between 1 and 3600",
            ),
            refusal(
                "policy.cel_deadline",
                vec![edit("policy.cel_deadline", "11s")],
                "between 1 and 10000",
            ),
            // The queue priority is a u8: its type is the 0 to 255 range of the design (§8.24.8).
            refusal(
                "router.queue_default_priority",
                vec![edit("router.queue_default_priority", 256)],
                "invalid value",
            ),
        ],
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn cross_key_rules_without_a_refusal_test_before_are_refused() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    let fx = Fixture::new("server_rules_cross");
    assert_refused(
        &fx,
        "server_rules_cross",
        &[
            refusal(
                "router.queue_max_per_principal",
                vec![
                    edit("router.queue_max_len", 10),
                    edit("router.queue_max_per_principal", 11),
                ],
                "between 1 and 10",
            ),
            refusal(
                "postgres.rds_iam.retry_interval",
                vec![
                    edit("postgres.rds_iam.region", "us-east-1"),
                    edit("postgres.rds_iam.refresh_before", "60s"),
                    edit("postgres.rds_iam.retry_interval", "60s"),
                ],
                "must be shorter than postgres.rds_iam.refresh_before",
            ),
        ],
    );
}

/// Ruling 144 (C3): the nine secret keys take only `secret://` references. Each is given a
/// plaintext value; the load fails naming the key path, and the value is never echoed.
#[tokio::test(flavor = "multi_thread")]
async fn inline_plaintext_in_a_secret_key_is_refused_naming_only_the_key() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    let fx = Fixture::new("server_rules_inline_secret");
    let canary = format!("INLINE-SECRET-CANARY-{}", ulid::Ulid::new());
    let otlp_endpoint = || vec![edit("telemetry.otlp.endpoint", "http://collector:4318")];
    type Case = (&'static str, &'static str, Vec<(String, toml::Value)>);
    let cases: [Case; 9] = [
        ("server.drain_token", "server.drain_token", vec![]),
        ("auth.master_key", "auth.master_key", vec![]),
        (
            "alerting.spend_capture.openai.admin_key",
            "alerting.spend_capture.openai.admin_key",
            vec![],
        ),
        ("harness.client_key", "harness.client_key", vec![]),
        ("harness.signing_key", "harness.signing_key", vec![]),
        (
            "sandbox_client.client_key",
            "sandbox_client.client_key",
            vec![],
        ),
        (
            "sandbox_client.signing_key",
            "sandbox_client.signing_key",
            vec![],
        ),
        ("telemetry.sentry.dsn", "telemetry.sentry.dsn", vec![]),
        (
            "telemetry.otlp.headers",
            "telemetry.otlp.headers.x-token",
            otlp_endpoint(),
        ),
    ];
    let mut survivors = Vec::new();
    for (index, (key, target, mut edits)) in cases.into_iter().enumerate() {
        edits.push(edit(target, canary.as_str()));
        let (code, stderr) =
            check_with(&fx, &format!("server_rules_inline_secret_{index}"), &edits);
        if code != Some(2)
            || !stderr.contains(key)
            || !stderr.contains("not a secret:// reference")
            || stderr.contains("INLINE-SECRET-CANARY")
        {
            survivors.push(format!("{key}: exit {code:?}: {stderr}"));
        }
    }
    assert!(
        survivors.is_empty(),
        "inline plaintext accepted or echoed: {survivors:#?}"
    );
    let (code, stderr) = check_with(
        &fx,
        "server_rules_inline_secret_reference",
        &[edit("server.drain_token", fx.secret_ref("drain_token"))],
    );
    assert_eq!(code, Some(0), "a reference is accepted: {stderr}");
}

/// A referenced secret is checked once resolved: a short drain token and a blank spend capture
/// admin key stop the `secrets_kek` step with exit 2 and never reach the output.
#[tokio::test(flavor = "multi_thread")]
async fn a_resolved_secret_that_breaks_its_rule_exits_2_without_echo() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    let fx = Fixture::new("server_rules_resolved_secret");
    let short = "SHORT-CANARY";
    for (case, key, name, value, kind) in [
        (
            "server_rules_resolved_drain",
            "server.drain_token",
            "drain_token",
            short,
            "drain_token_invalid",
        ),
        (
            "server_rules_resolved_admin_key",
            "alerting.spend_capture.openai.admin_key",
            "openai_admin_key",
            "   ",
            "openai_bill_key_invalid",
        ),
    ] {
        let mut config = fx.config();
        set(&mut config, key, text(&fx.secret_file(name, value)));
        let mut server = fx.spawn(case, &config, &[]);
        let status = server.wait_exit(STARTUP).await.unwrap();
        assert_eq!(status.code(), Some(2), "{key}: {}", server.output_text());
        let failed = server
            .wait_for_log(|line| line["message"] == "startup_failed", STARTUP)
            .await
            .unwrap();
        assert_eq!(str_field(&failed, "step"), Some("secrets_kek"), "{failed}");
        assert_eq!(str_field(&failed, "error_kind"), Some(kind), "{failed}");
        assert!(
            str_field(&failed, "error").unwrap().contains(key),
            "{failed}"
        );
        assert!(
            !server.output_text().contains(short),
            "{}",
            server.output_text()
        );
    }
}

/// [协调方按推荐裁定 2026-12-08：ruling 214] Every numeric key without a range before has one: a
/// duration below or above it is refused naming the key and the range, never clamped.
#[tokio::test(flavor = "multi_thread")]
async fn duration_keys_outside_their_range_are_refused_naming_the_key_and_range() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    let fx = Fixture::new("server_rules_durations");
    let table: &[(&str, &str, &str)] = &[
        ("server.shutdown_grace", "11m", "between 1s and 10m"),
        ("server.shutdown_grace", "500ms", "between 1s and 10m"),
        ("server.header_read_timeout", "6m", "between 1s and 5m"),
        ("server.drain_timeout", "11m", "between 1s and 10m"),
        (
            "server.http2.keep_alive_interval",
            "2h",
            "between 1s and 1h",
        ),
        (
            "server.http2.keep_alive_timeout",
            "11m",
            "between 1s and 10m",
        ),
        (
            "server.inbound.body_idle_timeout",
            "11m",
            "between 1s and 10m",
        ),
        (
            "server.inbound.body_read_timeout",
            "2h",
            "between 1s and 1h",
        ),
        (
            "server.inbound.event_logging_body_timeout",
            "61s",
            "between 1s and 1m",
        ),
        (
            "postgres.admission_statement_timeout",
            "500us",
            "between 1ms and 1m",
        ),
        (
            "postgres.admission_statement_timeout",
            "61s",
            "between 1ms and 1m",
        ),
        (
            "postgres.pools.acquire_timeout",
            "50ms",
            "between 100ms and 5m",
        ),
        (
            "postgres.pools.acquire_timeout",
            "6m",
            "between 100ms and 5m",
        ),
        (
            "postgres.pools.analytics_statement_timeout",
            "500us",
            "between 1ms and 1h",
        ),
        (
            "postgres.pools.analytics_statement_timeout",
            "2h",
            "between 1ms and 1h",
        ),
        ("postgres.pools.close_timeout", "11m", "between 1s and 10m"),
        ("postgres.watchdog.interval", "2h", "between 1s and 1h"),
        ("postgres.watchdog.cooldown", "2h", "between 1s and 1h"),
        ("secrets.cache_ttl", "500ms", "between 1s and 1h"),
        ("secrets.cache_ttl", "2h", "between 1s and 1h"),
        ("auth.cache_ttl", "2h", "between 1s and 1h"),
        ("auth.negative_ttl", "2h", "between 1s and 1h"),
        ("billing.recovery_interval", "2h", "between 1s and 1h"),
        ("billing.backlog.refresh", "50ms", "between 100ms and 10m"),
        ("billing.backlog.refresh", "11m", "between 100ms and 10m"),
        (
            "billing.retention.month_margin",
            "30s",
            "between 1m and 7days",
        ),
        (
            "billing.retention.month_margin",
            "8d",
            "between 1m and 7days",
        ),
        ("keys.rotation_grace", "31d", "between 1s and 30days"),
        ("keys.claim_window", "31d", "between 1s and 30days"),
        ("config_sync.deadline", "2h", "between 1s and 1h"),
        ("readiness.probe_timeout", "61s", "between 1ms and 1m"),
        ("readiness.probe_max_age", "11m", "between 1s and 10m"),
        ("http.connect_timeout", "50ms", "between 100ms and 5m"),
        ("http.connect_timeout", "6m", "between 100ms and 5m"),
        ("http.request_timeout", "7h", "between 1s and 6h"),
        (
            "inference.stream_write_timeout",
            "11m",
            "between 1s and 10m",
        ),
        (
            "guardrails.retrieval_originals_ttl",
            "25h",
            "between 1s and 1day",
        ),
        ("guardrails.retrieval_timeout", "2h", "between 1s and 1h"),
        ("cache.lookup_timeout", "11s", "between 1ms and 10s"),
        ("compression.originals_ttl", "25h", "between 1s and 1day"),
        ("compression.embed_timeout", "6m", "between 1s and 5m"),
        ("compression.timeout", "2h", "between 1s and 1h"),
        ("code_exec.round_timeout", "2h", "between 1s and 1h"),
        (
            "telemetry.metrics.scrape_timeout",
            "50ms",
            "between 100ms and 1m",
        ),
        (
            "telemetry.metrics.scrape_timeout",
            "61s",
            "between 100ms and 1m",
        ),
        ("mcp.session_idle_timeout", "30s", "between 1m and 1day"),
        ("mcp.session_idle_timeout", "25h", "between 1m and 1day"),
        (
            "mcp.semantic_filter_index_ttl",
            "31d",
            "between 1s and 30days",
        ),
        ("uploads.idle_timeout", "11m", "between 1s and 10m"),
        ("uploads.total_timeout", "25h", "between 1s and 1day"),
        ("request_log.batch_interval", "61s", "between 1ms and 1m"),
        ("request_log.rollup_interval", "2h", "between 1s and 1h"),
        (
            "request_log.statement_timeout",
            "11m",
            "between 1ms and 10m",
        ),
        ("request_log.retry_backoff", "61s", "between 1ms and 1m"),
        ("request_log.alert_after", "25h", "between 1s and 1day"),
        ("request_log.shutdown_grace", "11m", "between 1s and 10m"),
        ("request_log.policy_refresh", "2h", "between 1s and 1h"),
        (
            "request_log.query_statement_timeout",
            "11m",
            "between 1ms and 10m",
        ),
        (
            "request_log.drop_warning_window",
            "25h",
            "between 1s and 1day",
        ),
    ];
    let cases: Vec<Refusal> = table
        .iter()
        .map(|&(key, value, range)| refusal(key, vec![edit(key, value)], range))
        .collect();
    assert_refused(&fx, "server_rules_durations", &cases);
}

/// [协调方按推荐裁定 2026-12-08：ruling 214] As above for the count and byte size keys.
#[tokio::test(flavor = "multi_thread")]
async fn count_and_size_keys_outside_their_range_are_refused_naming_the_key_and_range() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    let fx = Fixture::new("server_rules_sizes");
    let table: &[(&str, i64, &str)] = &[
        (
            "server.http1.max_buf_size",
            1_048_577,
            "between 8192 and 1048576",
        ),
        (
            "server.http2.max_concurrent_streams",
            10_001,
            "between 1 and 10000",
        ),
        (
            "server.http2.max_header_list_size",
            1_023,
            "between 1024 and 1048576",
        ),
        (
            "server.http2.max_header_list_size",
            1_048_577,
            "between 1024 and 1048576",
        ),
        (
            "server.inbound.max_body_bytes",
            1_023,
            "between 1024 and 1073741824",
        ),
        (
            "server.inbound.max_body_bytes",
            1_073_741_825,
            "between 1024 and 1073741824",
        ),
        (
            "server.inbound.max_concurrency",
            1_000_001,
            "between 1 and 1000000",
        ),
        ("postgres.pools.auth", 1_001, "between 1 and 1000"),
        ("postgres.pools.admission", 1_001, "between 1 and 1000"),
        ("postgres.pools.admin", 1_001, "between 1 and 1000"),
        ("postgres.pools.jobs", 1_001, "between 1 and 1000"),
        ("postgres.pools.analytics", 1_001, "between 1 and 1000"),
        ("postgres.pools.logging", 1_001, "between 1 and 1000"),
        ("auth.cache_capacity", 10_000_001, "between 1 and 10000000"),
        ("auth.fail_threshold", 100_001, "between 1 and 100000"),
        ("billing.recovery_batch", 10_001, "between 1 and 10000"),
        (
            "billing.backlog.org_deployment_threshold",
            10_000_001,
            "between 1 and 10000000",
        ),
        (
            "billing.backlog.platform_deployment_threshold",
            10_000_001,
            "between 1 and 10000000",
        ),
        (
            "billing.retention.spend_events_max_bytes",
            1_048_575,
            "between 1048576 and 1125899906842624",
        ),
        (
            "billing.retention.spend_events_max_bytes",
            1_125_899_906_842_625,
            "between 1048576 and 1125899906842624",
        ),
        ("inference.part_buffer", 65_537, "between 1 and 65536"),
        (
            "inference.claude_code_telemetry_max_bytes",
            1_023,
            "between 1024 and 67108864",
        ),
        (
            "inference.claude_code_telemetry_max_bytes",
            67_108_865,
            "between 1024 and 67108864",
        ),
        ("guardrails.retrieval_max_reruns", 0, "between 1 and 100"),
        ("guardrails.retrieval_max_reruns", 101, "between 1 and 100"),
        (
            "cache.l1_capacity_bytes",
            1_048_575,
            "between 1048576 and 68719476736",
        ),
        (
            "cache.l1_capacity_bytes",
            68_719_476_737,
            "between 1048576 and 68719476736",
        ),
        (
            "compression.trigger_tokens",
            10_000_001,
            "between 1 and 10000000",
        ),
        ("compression.max_reruns", 101, "between 1 and 100"),
        (
            "passthrough.anonymous_per_minute",
            100_001,
            "between 1 and 100000",
        ),
        (
            "admin.rate_limit.read_per_min",
            100_001,
            "between 1 and 100000",
        ),
        (
            "admin.rate_limit.write_per_min",
            100_001,
            "between 1 and 100000",
        ),
        (
            "admin.rate_limit.expensive_per_min",
            100_001,
            "between 1 and 100000",
        ),
        (
            "admin.rate_limit.invitation_per_min",
            100_001,
            "between 1 and 100000",
        ),
        ("admin.limits.bulk_max_items", 10_001, "between 1 and 10000"),
        (
            "admin.limits.export_max_rows",
            100_000_001,
            "between 1 and 100000000",
        ),
        (
            "request_log.queue_capacity",
            10_000_001,
            "between 1 and 10000000",
        ),
        ("request_log.batch_rows", 100_001, "between 1 and 100000"),
        (
            "request_log.max_redaction_patterns",
            1_001,
            "between 1 and 1000",
        ),
        (
            "request_log.max_redaction_pattern_chars",
            10_001,
            "between 1 and 10000",
        ),
        (
            "request_log.auth_failure_per_second",
            100_001,
            "between 1 and 100000",
        ),
        (
            "request_log.auth_failure_per_ip_per_minute",
            100_001,
            "between 1 and 100000",
        ),
        ("request_log.rollup_days", 3_651, "between 1 and 3650"),
        ("request_log.health_check_days", 3_651, "between 1 and 3650"),
        (
            "request_log.trace_max_spans",
            100_001,
            "between 1 and 100000",
        ),
    ];
    let cases: Vec<Refusal> = table
        .iter()
        .map(|&(key, value, range)| refusal(key, vec![edit(key, value)], range))
        .collect();
    assert_refused(&fx, "server_rules_sizes", &cases);
}

/// [协调方按推荐裁定 2026-12-08：ruling 214] The ranges of the optional sections and of the keys
/// checked while their section is read: `[cache.semantic]`, `[cache.object]`, `[heartbeat]` and
/// `[catalog]`.
#[tokio::test(flavor = "multi_thread")]
async fn keys_of_optional_and_converted_sections_outside_their_range_are_refused() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    let fx = Fixture::new("server_rules_sections");
    let semantic = |key: &str, value: toml::Value, range: &str| {
        refusal(
            key,
            vec![edit("cache.semantic.backend", "redis"), edit(key, value)],
            range,
        )
    };
    let object = |key: &str, value: i64, range: &str| {
        refusal(
            key,
            vec![
                edit("cache.object.backend", "s3"),
                edit("cache.object.endpoint", "https://objects.example"),
                edit("cache.object.bucket", "cache-bucket"),
                edit("cache.object.region", "us-east-1"),
                edit(key, value),
            ],
            range,
        )
    };
    let alone = |key: &str, value: &str, range: &str| refusal(key, vec![edit(key, value)], range);
    assert_refused(
        &fx,
        "server_rules_sections",
        &[
            semantic(
                "cache.semantic.embed_timeout",
                text("61s"),
                "between 1ms and 1m",
            ),
            semantic(
                "cache.semantic.max_entries_per_namespace",
                1_000_001.into(),
                "between 1 and 1000000",
            ),
            semantic(
                "cache.semantic.max_query_bytes",
                1_048_577.into(),
                "between 1 and 1048576",
            ),
            semantic(
                "cache.semantic.max_payload_bytes",
                16_777_217.into(),
                "between 1 and 16777216",
            ),
            semantic("cache.semantic.candidates", 101.into(), "between 1 and 100"),
            semantic(
                "cache.semantic.flush_scan_count",
                100_001.into(),
                "between 1 and 100000",
            ),
            semantic(
                "cache.semantic.flush_scan_steps",
                10_001.into(),
                "between 1 and 10000",
            ),
            object(
                "cache.object.flush_max_pages",
                1_000_001,
                "between 1 and 1000000",
            ),
            object("cache.object.flush_concurrency", 257, "between 1 and 256"),
            alone("heartbeat.interval", "11m", "between 1s and 10m"),
            alone("heartbeat.ttl", "2h", "at most 1h"),
            alone("catalog.refresh_interval", "31d", "between 1m and 30days"),
            alone("catalog.refresh_interval", "30s", "between 1m and 30days"),
            alone(
                "catalog.beta_headers.poll_interval",
                "25h",
                "between 1s and 1day",
            ),
        ],
    );
}

/// The defaults sit inside every range of ruling 214, and so do the edges themselves.
#[tokio::test(flavor = "multi_thread")]
async fn numeric_keys_at_the_edges_of_their_range_are_accepted() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    let fx = Fixture::new("server_rules_edges");
    let (code, stderr) = check_with(
        &fx,
        "server_rules_edges",
        &[
            edit("server.shutdown_grace", "10m"),
            edit("server.http1.max_buf_size", 1_048_576),
            edit("server.http2.max_header_list_size", 1024),
            edit("postgres.admission_statement_timeout", "1ms"),
            edit("postgres.pools.acquire_timeout", "100ms"),
            edit("secrets.cache_ttl", "1h"),
            edit("billing.backlog.refresh", "100ms"),
            edit("keys.claim_window", "30d"),
            edit("cache.l1_capacity_bytes", 1_048_576),
            edit("mcp.session_idle_timeout", "1m"),
            edit("admin.rate_limit.read_per_min", 100_000),
            edit("request_log.trace_max_spans", 100_000),
        ],
    );
    assert_eq!(code, Some(0), "{stderr}");
}

/// A key's `[[kek]]` list with every entry sourced from the fixture's KEK file.
fn keks(fx: &Fixture, ids: &[&str]) -> toml::Value {
    toml::Value::Array(
        ids.iter()
            .map(|id| {
                let mut entry = toml::Table::new();
                entry.insert("id".to_owned(), text(id));
                entry.insert("source".to_owned(), text(&fx.kek_ref()));
                toml::Value::Table(entry)
            })
            .collect(),
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn section_rules_without_a_refusal_test_before_are_refused_naming_the_key() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    let fx = Fixture::new("server_rules_sections");
    let file_ref = fx.secret_file("rules_sections_value", "rules-sections-value");
    let reference = || text(&file_ref);
    let rds = |role: &str| {
        vec![
            edit("postgres.rds_iam.region", "us-east-1"),
            edit("postgres.rds_iam.role_arn", role),
        ]
    };
    let qdrant = |url: &str, collection: &str| {
        vec![
            edit("cache.semantic.backend", "qdrant"),
            edit("cache.semantic.qdrant.url", url),
            edit("cache.semantic.qdrant.collection", collection),
        ]
    };
    let object = |backend: &str, credential: &str| {
        vec![
            edit("cache.object.backend", backend),
            edit("cache.object.endpoint", "https://objects.example"),
            edit("cache.object.bucket", "bucket"),
            edit(&format!("cache.object.{credential}"), reference()),
        ]
    };
    let rag_zero = |key: &str| refusal(key, vec![edit(key, 0)], "must be between");
    let mut cases = vec![
        refusal("postgres.rds_iam.role_arn", rds(""), "must not be empty"),
        refusal(
            "redis",
            vec![edit("redis.urls", toml::Value::Array(vec![reference()]))],
            "requires `url` and no `urls`",
        ),
        refusal(
            "redis",
            vec![edit("redis.mode", "cluster")],
            "requires a non-empty `urls`",
        ),
        refusal(
            "kek",
            vec![edit("kek", keks(&fx, &[""]))],
            "must not be empty",
        ),
        refusal(
            "kek",
            vec![edit("kek", keks(&fx, &["k1", "k1"]))],
            "is configured twice",
        ),
        refusal(
            "heartbeat",
            vec![edit("heartbeat.ttl", "1s")],
            "ttl must be longer than interval",
        ),
        refusal(
            "catalog",
            vec![edit("catalog.beta_headers.min_retained_permille", 1001)],
            "at most 1000",
        ),
        refusal(
            "server.public_base_url",
            vec![edit(
                "server.public_base_url",
                "https://user:pw@gateway.example",
            )],
            "userinfo or a query",
        ),
        refusal(
            "session.cookie_domain",
            vec![edit("session.cookie_domain", ".example.com")],
            "host name",
        ),
        refusal(
            "console.frame_origins",
            vec![edit(
                "console.frame_origins",
                toml::Value::Array(vec![text("not-an-origin")]),
            )],
            "absolute http(s) origin",
        ),
        refusal(
            "console.console_url",
            vec![edit(
                "console.console_url",
                "https://console.example/#fragment",
            )],
            "without user, query or fragment",
        ),
        refusal(
            "inference.messages_safeguards.classifier_model",
            vec![edit("inference.messages_safeguards.classifier_model", "  ")],
            "must name a model group",
        ),
        refusal(
            "oauth.github_enterprise_hosts",
            vec![edit(
                "oauth.copilot_token_url",
                "https://tokens.example/copilot",
            )],
            "api.github.com",
        ),
        refusal(
            "integrations.event_log_retention",
            vec![edit("integrations.event_log_retention", "9000h")],
            "at most 365 days",
        ),
        refusal(
            "integrations.request_timeout",
            vec![edit("integrations.request_timeout", "11m")],
            "at most 10 minutes",
        ),
        refusal(
            "integrations.deferred_capacity",
            vec![edit("integrations.deferred_capacity", "2TiB")],
            "at most 1TiB",
        ),
        refusal(
            "integrations.allowed_hosts",
            vec![edit(
                "integrations.allowed_hosts.generic_api",
                toml::Value::Array(Vec::new()),
            )],
            "at least one non-empty host",
        ),
        refusal(
            "alerting.sidecar_queue",
            vec![edit("alerting.sidecar_queue", 100_001)],
            "at most 100000",
        ),
        refusal(
            "guardrails.default_timeout",
            vec![edit("guardrails.default_timeout", "6m")],
            "at most 5 minutes",
        ),
        refusal(
            "cache.semantic.qdrant.url",
            qdrant("ftp://qdrant.example", "answers"),
            "http or https URL with a host",
        ),
        refusal(
            "cache.semantic.qdrant.collection",
            qdrant("https://qdrant.example", "not a name!"),
            "letters, digits",
        ),
        refusal(
            "cache.object.session_token",
            [
                object("s3", "session_token"),
                vec![edit("cache.object.region", "us-east-1")],
            ]
            .concat(),
            "needs access_key_id",
        ),
        refusal(
            "cache.object.access_key_id",
            object("gcs", "access_key_id"),
            "gcs",
        ),
        refusal(
            "smart_routing.embeddings_pending_recheck",
            vec![edit("smart_routing.embeddings_pending_recheck", "2h")],
            "must be between",
        ),
        refusal(
            "smart_routing.adaptive_cells_refresh",
            vec![edit("smart_routing.adaptive_cells_refresh", "2h")],
            "must be between",
        ),
        refusal(
            "smart_routing.shadow_eval_concurrency",
            vec![edit("smart_routing.shadow_eval_concurrency", 257)],
            "must be between",
        ),
        refusal(
            "telemetry.metrics.tls_cert_ref",
            vec![edit("telemetry.metrics.tls_key_ref", reference())],
            "required with tls_key_ref",
        ),
        refusal(
            "telemetry.sentry.environment",
            vec![edit("telemetry.sentry.environment", "")],
            "must not be empty",
        ),
        refusal(
            "router.tag_routing_prefix",
            vec![edit("router.tag_routing_prefix", "")],
            "must not be empty",
        ),
        refusal(
            "policy.assist_timeout",
            vec![edit("policy.assist_timeout", "11m")],
            "must be between",
        ),
        refusal(
            "policy.enrich_keepalive",
            vec![edit("policy.enrich_keepalive", "6m")],
            "must be between",
        ),
        refusal(
            "policy.templates_timeout",
            vec![edit("policy.templates_timeout", "3m")],
            "must be between",
        ),
        refusal(
            "bridge.effort_budgets",
            vec![edit(
                "bridge.effort_budgets",
                toml::Value::Array([5, 4, 3, 2, 1].map(toml::Value::Integer).to_vec()),
            )],
            "",
        ),
        refusal(
            "bridge.models",
            vec![edit(
                "bridge.models.gpt-test",
                toml::Value::Array([0, 1, 2, 3, 4].map(toml::Value::Integer).to_vec()),
            )],
            "",
        ),
    ];
    for backend in ["aws", "gcp", "azure"] {
        let key = format!("secrets.{backend}.health_reference");
        let mut edits = vec![edit(&key, reference())];
        if backend == "aws" {
            edits.push(edit("secrets.aws.region", "us-east-1"));
        }
        cases.push(refusal(&key, edits, &format!("a {backend} reference")));
    }
    cases.push(refusal(
        "secrets.cyberark.health_reference",
        vec![
            edit("secrets.cyberark.url", "https://cyberark.example"),
            edit("secrets.cyberark.account", "account"),
            edit("secrets.cyberark.login", "login"),
            edit("secrets.cyberark.api_key", reference()),
            edit("secrets.cyberark.health_reference", reference()),
        ],
        "a cyberark reference",
    ));
    for key in [
        "rag.query_max_top_k",
        "rag.query_default_top_k",
        "rag.query_default_top_n",
        "rag.query_context_max_bytes",
        "rag.query_context_max_chunks",
        "rag.query_rerank_max_bytes",
        "rag.query_rerank_timeout_seconds",
        "rag.pdf_max_pages",
        "rag.pdf_max_chars",
        "rag.pdf_timeout_seconds",
        "rag.ocr_timeout_seconds",
    ] {
        cases.push(rag_zero(key));
    }
    assert_refused(&fx, "server_rules_sections", &cases);
}

#[tokio::test(flavor = "multi_thread")]
async fn well_formed_values_of_the_same_sections_are_accepted() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    let fx = Fixture::new("server_rules_sections_ok");
    let budgets = || toml::Value::Array([1, 2, 3, 4, 5].map(toml::Value::Integer).to_vec());
    let (code, stderr) = check_with(
        &fx,
        "server_rules_sections_ok",
        &[
            edit(
                "system.egress_ips",
                toml::Value::Array(vec![text("198.51.100.7"), text("2001:db8::7")]),
            ),
            edit("session.cookie_domain", "gateway.example"),
            edit("public_catalog.blog_posts_url", ""),
            edit("bridge.effort_budgets", budgets()),
            edit("bridge.models.gpt-test", budgets()),
        ],
    );
    assert_eq!(code, Some(0), "{stderr}");
}

#[tokio::test(flavor = "multi_thread")]
async fn check_config_of_a_missing_file_exits_2_naming_the_file() {
    let missing = litellm_test_suite::dist_dir("server_rules_missing_file")
        .unwrap()
        .join("absent.toml");
    let out =
        litellm_test_suite::server::run(&["check-config", missing.to_str().unwrap()], &[]).unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(2), "{stderr}");
    assert!(
        stderr.contains("cannot read the configuration file") && stderr.contains("absent.toml"),
        "{stderr}"
    );
}
