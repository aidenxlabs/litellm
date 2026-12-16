use std::time::{Duration, Instant, SystemTime};

use litellm_infra_postgres::ids::to_uuid;
use litellm_test_suite::SupportError;
use litellm_test_suite::server::{ServerGroup, ServerProcess, free_port};
use litellm_test_suite::wait;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::{
    Fixture, STARTUP, STARTUP_STEPS, instance_id, is_step, readiness, set, str_field, unset,
};

pub(super) fn startup_steps(server: &ServerProcess) -> Vec<String> {
    server
        .log_lines()
        .iter()
        .filter_map(|line| str_field(line, "startup_step").map(str::to_owned))
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn startup_steps_follow_section_8_12_order() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    let fx = Fixture::new("server_steps");
    let server = fx.spawn("server_steps", &fx.config(), &[]);
    server.wait_ready(STARTUP).await.unwrap();
    server
        .wait_for_log(|line| is_step(line, "ready"), STARTUP)
        .await
        .unwrap();
    assert_eq!(startup_steps(&server), STARTUP_STEPS);

    // Neither the KEK material nor the PostgreSQL password reaches any output.
    let output = server.output_text();
    assert!(
        !output.contains(&fx.kek),
        "KEK material leaked into the output"
    );
    assert!(
        !output.contains(&fx.pg_password),
        "PostgreSQL password leaked into the output"
    );
}

/// Seconds since the epoch of a log line's RFC 3339 `timestamp`.
fn logged_at(line: &serde_json::Value) -> SystemTime {
    let ts: jiff::Timestamp = line["timestamp"].as_str().unwrap().parse().unwrap();
    SystemTime::from(ts)
}

#[tokio::test(flavor = "multi_thread")]
async fn ready_only_after_startup_completes() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    let fx = Fixture::new("server_ready_order");
    let server = fx.spawn("server_ready_order", &fx.config(), &[]);
    let deadline = Instant::now() + STARTUP;
    let first_ok = loop {
        if let Ok((200, _)) = server.get("/health/ready").await {
            break SystemTime::now();
        }
        assert!(Instant::now() < deadline, "{}", server.output_text());
        tokio::time::sleep(Duration::from_millis(10)).await;
    };
    let ready = server
        .wait_for_log(|line| is_step(line, "ready"), STARTUP)
        .await
        .unwrap();
    assert!(
        logged_at(&ready) <= first_ok,
        "/health/ready answered 200 before the ready step"
    );
    assert_eq!(startup_steps(&server), STARTUP_STEPS);
}

#[tokio::test(flavor = "multi_thread")]
async fn schema_mismatch_refuses_to_start() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    let fx = Fixture::new("server_schema_mismatch");
    let pool = fx.db.pool().await.unwrap();
    sqlx::query!("UPDATE schema_meta SET schema_sha256 = repeat('0', 64)")
        .execute(&pool)
        .await
        .unwrap();
    pool.close().await;
    let mut server = fx.spawn("server_schema_mismatch", &fx.config(), &[]);
    let status = server.wait_exit(STARTUP).await.unwrap();
    assert_eq!(status.code(), Some(3), "{}", server.output_text());
    let failed = server
        .wait_for_log(|line| line["message"] == "startup_failed", STARTUP)
        .await
        .unwrap();
    assert_eq!(str_field(&failed, "error_kind"), Some("schema_mismatch"));
    assert_eq!(str_field(&failed, "step"), Some("postgres"));
    assert!(!startup_steps(&server).contains(&"http_listen".to_owned()));
    let connect = tokio::net::TcpStream::connect(("127.0.0.1", server.port())).await;
    assert!(connect.is_err(), "the port was listening");
}

#[tokio::test(flavor = "multi_thread")]
async fn redis_unreachable_still_becomes_ready_with_degraded_check() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    let fx = Fixture::new("server_redis_down");
    let mut config = fx.config();
    let closed = free_port().unwrap();
    set(
        &mut config,
        "redis.url",
        toml::Value::String(format!("redis://127.0.0.1:{closed}")),
    );
    let server = fx.spawn("server_redis_down", &config, &[]);
    server.wait_ready(STARTUP).await.unwrap();
    let (status, body) = readiness(&server).await;
    assert_eq!(status, 200);
    assert_eq!(body["checks"]["redis"], "degraded");
    assert_eq!(body["checks"]["postgres"], "ok");
    // The MCP session store lives in Redis: the gateway is mounted and starts, and a caller with no
    // credential is refused (by the host policy, the authentication or the store), never answered.
    let (status, body) = server.get("/mcp").await.unwrap();
    assert!(
        matches!(status, 401 | 403 | 503),
        "the MCP route answers a refusal while Redis is down, not {status}: {body}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn sync_replicated_durability_on_single_node_is_never_ready() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    let fx = Fixture::new("server_sync_replicated");
    let mut config = fx.config();
    unset(&mut config, "postgres.durability");
    let server = fx.spawn("server_sync_replicated", &config, &[]);
    server
        .wait_for_log(|line| is_step(line, "ready"), STARTUP)
        .await
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let (status, body) = readiness(&server).await;
        assert_eq!(status, 503, "{body}");
        if body["checks"]["postgres"] == "sync_replication_unavailable" {
            break;
        }
        assert!(Instant::now() < deadline, "{body}");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    // Several probe rounds later it is still not ready.
    let probed = &server;
    wait::holds_for(
        "the single node staying not ready",
        Duration::from_secs(3),
        move || async move {
            let (status, body) = readiness(probed).await;
            status == 503 && body["checks"]["postgres"] == "sync_replication_unavailable"
        },
    )
    .await;
    let (status, body) = readiness(&server).await;
    assert_eq!(status, 503);
    assert_eq!(body["checks"]["postgres"], "sync_replication_unavailable");
}

#[tokio::test(flavor = "multi_thread")]
async fn instance_without_active_kek_refuses_to_start() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    let fx = Fixture::new("server_kek_missing");
    let pool = fx.db.pool().await.unwrap();
    sqlx::query!("INSERT INTO kek_state (id, active_kek_id, phase) VALUES (1, 'k2', 'idle')")
        .execute(&pool)
        .await
        .unwrap();
    pool.close().await;
    let mut server = fx.spawn("server_kek_missing", &fx.config(), &[]);
    let status = server.wait_exit(STARTUP).await.unwrap();
    assert_eq!(status.code(), Some(4), "{}", server.output_text());
    let failed = server
        .wait_for_log(|line| line["message"] == "startup_failed", STARTUP)
        .await
        .unwrap();
    assert_eq!(str_field(&failed, "error_kind"), Some("kek_not_loaded"));
    assert!(!startup_steps(&server).contains(&"http_listen".to_owned()));
}

/// `(leader_instance_id, leader_epoch)` of `job`, once it has a leader.
async fn leader_of(pool: &sqlx::PgPool, job: &str) -> Option<(sqlx::types::Uuid, i64)> {
    sqlx::query!(
        "SELECT leader_instance_id, leader_epoch FROM job_runs WHERE job_name = $1",
        job
    )
    .fetch_optional(pool)
    .await
    .unwrap()
    .and_then(|row| row.leader_instance_id.map(|id| (id, row.leader_epoch)))
}

#[tokio::test(flavor = "multi_thread")]
async fn sigterm_flips_health_then_exits_cleanly() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    let fx = Fixture::new("server_sigterm");
    let first = fx.spawn("server_sigterm_a", &fx.config(), &[]);
    let second = fx.spawn("server_sigterm_b", &fx.config(), &[]);
    first.wait_ready(STARTUP).await.unwrap();
    second.wait_ready(STARTUP).await.unwrap();
    let ids = [
        to_uuid(instance_id(&first).await.ulid()),
        to_uuid(instance_id(&second).await.ulid()),
    ];
    let pool = fx.db.pool().await.unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    let (leader, epoch) = loop {
        if let Some(found) = leader_of(&pool, "heartbeat_cleanup").await {
            break found;
        }
        assert!(Instant::now() < deadline, "no leader elected");
        tokio::time::sleep(Duration::from_millis(200)).await;
    };
    let (mut leading, other, other_id) = if leader == ids[0] {
        (first, second, ids[1])
    } else {
        assert_eq!(leader, ids[1]);
        (second, first, ids[0])
    };

    leading.sigterm().unwrap();
    let flip_deadline = Instant::now() + Duration::from_secs(2);
    loop {
        match leading.get("/health/live").await {
            Ok((503, _)) | Err(_) => break,
            Ok((200, _)) => assert!(Instant::now() < flip_deadline, "still live after SIGTERM"),
            Ok((status, body)) => panic!("unexpected /health/live {status}: {body}"),
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    // `shutdown_grace` is 5s; the process exits within it, cleanly.
    let status = leading.wait_exit(Duration::from_secs(6)).await.unwrap();
    assert_eq!(status.code(), Some(0), "{}", leading.output_text());

    // The lock was released: the other instance takes over within a few election rounds.
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if let Some((now_leader, now_epoch)) = leader_of(&pool, "heartbeat_cleanup").await
            && now_leader == other_id
        {
            assert!(now_epoch > epoch);
            break;
        }
        assert!(
            Instant::now() < deadline,
            "lock not taken over: {}",
            other.output_text()
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    pool.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn header_read_timeout_closes_slow_connections() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    let fx = Fixture::new("server_header_timeout");
    let mut config = fx.config();
    set(
        &mut config,
        "server.header_read_timeout",
        toml::Value::String("1s".to_owned()),
    );
    let server = fx.spawn("server_header_timeout", &config, &[]);
    server.wait_ready(STARTUP).await.unwrap();
    let h2_preface_and_settings: &[u8] =
        b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n\x00\x00\x00\x04\x00\x00\x00\x00\x00";
    for (case, sent) in [
        (
            "partial http/1.1 head",
            &b"GET /health/live HTTP/1.1\r\n"[..],
        ),
        ("nothing at all", &b""[..]),
        ("h2c preface and settings only", h2_preface_and_settings),
    ] {
        let elapsed = time_until_closed(server.port(), sent).await;
        // header_read_timeout (1s) plus scheduling slack.
        assert!(
            elapsed < Duration::from_secs(2),
            "{case}: closed only after {elapsed:?}"
        );
    }
    // Once the first request arrived the bound is disarmed: an h2c connection idle for longer
    // than header_read_timeout still serves a second request.
    let stream = tokio::net::TcpStream::connect(("127.0.0.1", server.port()))
        .await
        .unwrap();
    let (mut sender, connection) = hyper::client::conn::http2::handshake(
        hyper_util::rt::TokioExecutor::new(),
        hyper_util::rt::TokioIo::new(stream),
    )
    .await
    .unwrap();
    let driver = tokio::spawn(connection);
    for pause in [Duration::ZERO, Duration::from_millis(1500)] {
        tokio::time::sleep(pause).await; // scenario sleep: the connection idles past header_read_timeout (1 s) before its second request
        let request = http::Request::get(format!("{}/health/live", server.base_url()))
            .body(axum::body::Body::empty())
            .unwrap();
        let response = sender.send_request(request).await.unwrap();
        assert_eq!(response.status(), 200);
    }
    driver.abort();
}

/// Connects, sends `sent`, then waits (up to 5s) until the server closes the connection.
async fn time_until_closed(port: u16, sent: &[u8]) -> Duration {
    let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .unwrap();
    stream.write_all(sent).await.unwrap();
    let started = Instant::now();
    let mut sink = Vec::new();
    let read = tokio::time::timeout(Duration::from_secs(5), stream.read_to_end(&mut sink)).await;
    assert!(read.is_ok(), "connection still open after 5s");
    started.elapsed()
}

#[tokio::test(flavor = "multi_thread")]
async fn http2_prior_knowledge_is_served() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    let fx = Fixture::new("server_h2c");
    let server = fx.spawn("server_h2c", &fx.config(), &[]);
    server.wait_ready(STARTUP).await.unwrap();
    let stream = tokio::net::TcpStream::connect(("127.0.0.1", server.port()))
        .await
        .unwrap();
    let (mut sender, connection) = hyper::client::conn::http2::handshake(
        hyper_util::rt::TokioExecutor::new(),
        hyper_util::rt::TokioIo::new(stream),
    )
    .await
    .unwrap();
    let driver = tokio::spawn(connection);
    let request = http::Request::get(format!("{}/health/live", server.base_url()))
        .body(axum::body::Body::empty())
        .unwrap();
    let response = sender.send_request(request).await.unwrap();
    assert_eq!(response.version(), http::Version::HTTP_2);
    assert_eq!(response.status(), 200);
    driver.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn sigterm_during_startup_stops_the_remaining_steps() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    let fx = Fixture::new("server_sigterm_startup");
    // Accepts TCP (kernel backlog) but never answers: the postgres step hangs.
    let silent = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let dsn = format!(
        "postgres://litellm@127.0.0.1:{}/never",
        silent.local_addr().unwrap().port()
    );
    let mut config = fx.config();
    set(
        &mut config,
        "postgres.url",
        toml::Value::String(dsn.clone()),
    );
    set(&mut config, "postgres.listen_url", toml::Value::String(dsn));
    set(
        &mut config,
        "postgres.pools.acquire_timeout",
        toml::Value::String("60s".to_owned()),
    );
    let mut server = fx.spawn("server_sigterm_startup", &config, &[]);
    server
        .wait_for_log(|line| is_step(line, "secrets_kek"), STARTUP)
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(500)).await; // scenario sleep: SIGTERM arrives while the postgres step hangs on the silent listener, which logs nothing until it ends
    server.sigterm().unwrap();
    let status = server.wait_exit(Duration::from_secs(5)).await.unwrap();
    assert_eq!(status.code(), Some(0), "{}", server.output_text());
    let stopped = server
        .wait_for_log(|line| line["message"] == "shutdown_started", STARTUP)
        .await
        .unwrap();
    assert_eq!(stopped["fields"]["during_startup"], true);
    assert_eq!(str_field(&stopped, "step"), Some("secrets_kek"));
    assert_eq!(startup_steps(&server), ["bootstrap_config", "secrets_kek"]);
    drop(silent);
}

/// Starts the server with an empty environment and waits for it to give up: exit code, the
/// `startup_failed` line and the whole output.
async fn failed_startup(
    case: &str,
    config: &toml::Table,
) -> (Option<i32>, serde_json::Value, String) {
    let mut server =
        ServerProcess::spawn(case, &toml::to_string(config).unwrap(), &[], &[]).unwrap();
    let status = server.wait_exit(STARTUP).await.unwrap();
    let failed = server
        .wait_for_log(|line| line["message"] == "startup_failed", STARTUP)
        .await
        .unwrap();
    (status.code(), failed, server.output_text())
}

#[tokio::test(flavor = "multi_thread")]
async fn startup_failures_map_to_exit_codes() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    let fx = Fixture::new("server_exit_codes");
    let closed = format!(
        "postgres://litellm@127.0.0.1:{}/closed",
        free_port().unwrap()
    );
    let mut unreachable = fx.config();
    set(
        &mut unreachable,
        "postgres.url",
        toml::Value::String(closed.clone()),
    );
    set(
        &mut unreachable,
        "postgres.listen_url",
        toml::Value::String(closed),
    );
    set(
        &mut unreachable,
        "postgres.pools.acquire_timeout",
        toml::Value::String("2s".to_owned()),
    );
    let mut unknown_key = fx.config();
    set(
        &mut unknown_key,
        "server.no_such_key",
        toml::Value::Boolean(true),
    );
    let mut partial_azure = fx.config();
    set(
        &mut partial_azure,
        "secrets.azure.tenant_id",
        toml::Value::String("tenant".to_owned()),
    );
    // The env backend is the subject here: a reference whose variable is unset.
    let mut missing_var = fx.config();
    set(
        &mut missing_var,
        "postgres.url",
        toml::Value::String("secret://env/LITELLM_NO_SUCH_URL".to_owned()),
    );
    // Valid base64, but 16 bytes instead of 32, in a KEK file of its own.
    let mut short_kek = fx.config();
    let mut kek = toml::Table::new();
    kek.insert("id".to_owned(), "k1".into());
    kek.insert(
        "source".to_owned(),
        fx.secret_file("kek_short", "AAAAAAAAAAAAAAAAAAAAAA==")
            .into(),
    );
    set(
        &mut short_kek,
        "kek",
        toml::Value::Array(vec![toml::Value::Table(kek)]),
    );
    // (case, config, exit code, step, error_kind)
    let cases: [(&str, &toml::Table, i32, &str, &str); 5] = [
        (
            "config",
            &unknown_key,
            2,
            "bootstrap_config",
            "config_invalid",
        ),
        (
            "secrets_config",
            &partial_azure,
            2,
            "secrets_kek",
            "secrets_config_invalid",
        ),
        (
            "pg_unreachable",
            &unreachable,
            4,
            "postgres",
            "postgres_unreachable",
        ),
        (
            "missing_var",
            &missing_var,
            4,
            "secrets_kek",
            "secret_resolve_failed",
        ),
        (
            "kek_length",
            &short_kek,
            4,
            "secrets_kek",
            "kek_load_failed",
        ),
    ];
    for (name, config, code, step, kind) in cases {
        let (status, failed, output) = failed_startup(&format!("server_exit_{name}"), config).await;
        assert_eq!(status, Some(code), "{name}: {output}");
        assert_eq!(str_field(&failed, "step"), Some(step), "{name}: {failed}");
        assert_eq!(
            str_field(&failed, "error_kind"),
            Some(kind),
            "{name}: {failed}"
        );
        assert!(!output.contains(&fx.kek), "{name}: KEK material leaked");
        assert!(!output.contains(&fx.pg_password), "{name}: password leaked");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn malformed_resolved_connection_urls_exit_2() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    let fx = Fixture::new("server_resolved_urls");
    let bad_pg = fx.secret_file(
        "pg_url_malformed",
        &format!("pg-host:5432/litellm?password={}", fx.pg_password),
    );
    let bad_redis = fx.secret_file(
        "redis_url_malformed",
        &format!("cache:6379?password={}", fx.pg_password),
    );
    let mut pg_by_ref = fx.config();
    for key in ["postgres.url", "postgres.listen_url"] {
        set(&mut pg_by_ref, key, toml::Value::String(bad_pg.clone()));
    }
    let mut redis_by_ref = fx.config();
    set(
        &mut redis_by_ref,
        "redis.url",
        toml::Value::String(bad_redis),
    );
    let cases = [
        ("postgres", pg_by_ref, "postgres.url"),
        ("redis", redis_by_ref, "redis.url"),
    ];
    for (name, config, key) in cases {
        let (status, failed, output) =
            failed_startup(&format!("server_resolved_url_{name}"), &config).await;
        assert_eq!(status, Some(2), "{name}: {output}");
        assert_eq!(str_field(&failed, "step"), Some("secrets_kek"), "{failed}");
        assert_eq!(
            str_field(&failed, "error_kind"),
            Some("secret_url_invalid"),
            "{failed}"
        );
        assert!(
            str_field(&failed, "error").unwrap().contains(key),
            "{failed}"
        );
        assert!(
            !output.contains(&fx.pg_password),
            "{name}: value leaked: {output}"
        );
    }
}

/// What a dropped `ServerProcess` does to its child (`ServerProcess::stop`): `SIGTERM`, the
/// shutdown steps, a clean exit; a second stop answers the same exit at once.
#[tokio::test(flavor = "multi_thread")]
async fn a_stopped_server_runs_its_shutdown_steps_and_exits_cleanly() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    let fx = Fixture::new("server_stop_graceful");
    let mut server = fx.spawn("server_stop_graceful", &fx.config(), &[]);
    server.wait_ready(STARTUP).await.unwrap();
    let status = server.stop(STARTUP).unwrap();
    assert_eq!(status.code(), Some(0), "{}", server.output_text());
    server
        .wait_for_log(|line| line["message"] == "shutdown_complete", STARTUP)
        .await
        .unwrap();
    assert_eq!(server.stop(STARTUP).unwrap().code(), Some(0));
}

/// A provider spec as an operator appends it (`providers.spec_dirs`, design §7.4.6).
const APPENDED_SPEC: &str = r#"
schema_version = 1
id = "acme_ai"
family = "compat_config"
trust = "unverified"

[endpoint]
base_url = "https://api.acme.test/v1"

[auth]
kind = "header"
header = "Authorization"
format = "Bearer {key}"

[protocols.chat]
stream = true
stream_usage = "stream_options"

[params.chat]
output_cap = "max_tokens"
supported = ["max_tokens", "stream", "stream_options"]

[usage]
source = "upstream"
mapping = "openai_chat"

[settlement]
proven_zero = [400]

[cost_bound]
input = "context_window"
output_cap_enforced = true
default_output_cap = "catalog"
image_input = "unbounded"
tool_schema_overhead = "context_window"
"#;

#[tokio::test(flavor = "multi_thread")]
async fn a_spec_appended_while_running_is_read_at_the_next_reload_and_reported() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    let fx = Fixture::new("server_spec_dirs_reload");
    let dir = std::fs::canonicalize(
        litellm_test_suite::dist_dir("server_spec_dirs_reload_specs").unwrap(),
    )
    .unwrap();
    let mut config = fx.config();
    set(
        &mut config,
        "providers.spec_dirs",
        toml::Value::Array(vec![dir.to_str().unwrap().into()]),
    );
    let server = fx.spawn("server_spec_dirs_reload", &config, &[]);
    server.wait_ready(STARTUP).await.unwrap();
    let changed = |line: &serde_json::Value| {
        str_field(line, "event") == Some("appended_provider_specs_changed")
    };
    assert!(
        !server.log_lines().iter().any(changed),
        "an empty directory reports nothing"
    );

    std::fs::write(dir.join("acme.toml"), APPENDED_SPEC).unwrap();
    // The directories are read every 10 s.
    let line = server
        .wait_for_log(changed, Duration::from_secs(60))
        .await
        .unwrap();
    assert_eq!(line["level"], "WARN", "{line}");
    let loaded = str_field(&line, "loaded").unwrap();
    assert!(loaded.contains("acme_ai"), "{line}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_beta_header_refresh_source_registers_its_leader_job() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    let fx = Fixture::new("server_beta_headers_job");
    let mut config = fx.config();
    set(
        &mut config,
        "catalog.beta_headers.refresh_url",
        "https://beta-headers.example.com/beta.json".into(),
    );
    set(
        &mut config,
        "catalog.beta_headers.poll_interval",
        "1s".into(),
    );
    let server = fx.spawn("server_beta_headers_job", &config, &[]);
    server.wait_ready(STARTUP).await.unwrap();
    let pool = fx.db.pool().await.unwrap();
    // Without a schedule the job looks at its row and fetches nothing, but it runs.
    wait::until(
        "the beta header refresh job to run",
        Duration::from_secs(60),
        || {
            let pool = pool.clone();
            async move {
                let jobs: Vec<String> = sqlx::query_scalar!("SELECT job_name FROM job_runs")
                    .fetch_all(&pool)
                    .await
                    .unwrap();
                jobs.iter().any(|job| job == "beta_headers_refresh")
            }
        },
    )
    .await;
    pool.close().await;
}

/// A readiness wait reports a child that has exited at its next poll, far within `STARTUP`.
const EXIT_REPORTED_WITHIN: Duration = Duration::from_secs(30);

#[tokio::test(flavor = "multi_thread")]
async fn wait_ready_fails_at_once_with_the_exit_status_and_output_of_a_server_that_exited() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    let fx = Fixture::new("server_exit_before_ready");
    let mut config = fx.config();
    set(
        &mut config,
        "server.no_such_key",
        toml::Value::Boolean(true),
    );
    let server = fx.spawn("server_exit_before_ready", &config, &[]);
    let started = Instant::now();
    let error = server.wait_ready(STARTUP).await.unwrap_err();
    assert!(started.elapsed() < EXIT_REPORTED_WITHIN, "{error}");
    let SupportError::Command(message) = error else {
        panic!("not the error of an exited server: {error}");
    };
    assert!(message.contains("exited with exit status: 2"), "{message}");
    assert!(
        message.contains(r#""error_kind":"config_invalid""#),
        "{message}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn wait_all_ready_fails_at_once_when_a_member_cannot_bind_its_port() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    let fx = Fixture::new("server_group_bind_failed");
    let taken = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = taken.local_addr().unwrap().port();
    let mut config = fx.config();
    set(
        &mut config,
        "server.listen",
        toml::Value::String(format!("127.0.0.1:{port}")),
    );
    let group = ServerGroup::start(
        "server_group_bind_failed",
        2,
        &toml::to_string(&config).unwrap(),
        &[],
        &[],
    )
    .unwrap();
    let started = Instant::now();
    let error = group.wait_all_ready(STARTUP).await.unwrap_err();
    assert!(started.elapsed() < EXIT_REPORTED_WITHIN, "{error}");
    let SupportError::Command(message) = error else {
        panic!("not the error of an exited server: {error}");
    };
    assert!(message.contains("exited with exit status: 1"), "{message}");
    assert!(
        message.contains(r#""error_kind":"bind_failed","step":"http_listen""#),
        "{message}"
    );
    drop(taken);
}

#[tokio::test(flavor = "multi_thread")]
async fn port_0_listeners_get_kernel_picked_ports_that_the_log_and_the_default_base_url_report() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    let fx = Fixture::new("server_port_zero");
    let server = fx.spawn("server_port_zero", &fx.config(), &[]);
    server.wait_ready(STARTUP).await.unwrap();
    let written: toml::Table =
        toml::from_str(&std::fs::read_to_string(server.config_path()).unwrap()).unwrap();
    assert_eq!(written["server"]["listen"].as_str(), Some("127.0.0.1:0"));
    assert_eq!(
        written["telemetry"]["metrics"]["listen"].as_str(),
        Some("127.0.0.1:0")
    );
    let (port, metrics_port) = (server.port(), server.metrics_port());
    assert!(
        port != 0 && metrics_port != 0 && port != metrics_port,
        "{port} {metrics_port}"
    );
    let bound = format!("127.0.0.1:{port}");
    let http = server
        .wait_for_log(|line| line["message"] == "http_listening", STARTUP)
        .await
        .unwrap();
    assert_eq!(str_field(&http, "addr"), Some(bound.as_str()), "{http}");
    // Without server.public_base_url, callbacks and links use the bound port, never port 0.
    let unset = server
        .wait_for_log(
            |line| {
                line["message"]
                    .as_str()
                    .is_some_and(|message| message.starts_with("public_base_url_unset"))
            },
            STARTUP,
        )
        .await
        .unwrap();
    assert_eq!(str_field(&unset, "listen"), Some(bound.as_str()), "{unset}");
    let metrics = server
        .wait_for_log(|line| line["message"] == "metrics_listening", STARTUP)
        .await
        .unwrap();
    assert_eq!(
        str_field(&metrics, "addr"),
        Some(format!("127.0.0.1:{metrics_port}").as_str()),
        "{metrics}"
    );
    assert_eq!(server.get("/health/live").await.unwrap().0, 200);
    assert_eq!(
        server.get_metrics("/health/live", &[]).await.unwrap().0,
        200
    );
}
