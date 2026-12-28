//! P6 server wiring (plan Task 31; design §8.12, §8.16, §8.21): the `identity` startup step, the
//! `[session]` and `[identity]` sections, the leader-elected P6 job, and the surfaces the identity
//! phase mounts, by role.

use std::time::{Duration, Instant};

use litellm_infra_postgres::ids::to_uuid;
use litellm_test_suite::server::ServerProcess;
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use ulid::Ulid;

use super::config::check_config;
use super::startup::startup_steps;
use super::{Fixture, STARTUP, STARTUP_STEPS, instance_id, is_step, set, str_field};

pub(crate) const MASTER: &str = "p6-wiring-master-key-0000000000001";
pub(crate) const ADMIN_EMAIL: &str = "first-admin@example.test";

pub(crate) fn with_master_key(fx: &Fixture) -> toml::Table {
    let mut config = fx.config();
    set(
        &mut config,
        "auth.master_key",
        toml::Value::String(fx.secret_file("litellm_master_key", MASTER)),
    );
    set(&mut config, "auth.break_glass", toml::Value::Boolean(true));
    config
}

/// One HTTP/1.1 request on a fresh connection: status code and body.
pub(crate) async fn http(
    server: &ServerProcess,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &str,
) -> (u16, String) {
    let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", server.port()))
        .await
        .unwrap();
    let extra: String = headers
        .iter()
        .map(|(name, value)| format!("{name}: {value}\r\n"))
        .collect();
    let request = format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n{extra}Content-Length: {}\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await.unwrap();
    let text = String::from_utf8_lossy(&raw).into_owned();
    let status = text
        .split(' ')
        .nth(1)
        .and_then(|code| code.parse().ok())
        .unwrap_or(0);
    let body = text
        .split_once("\r\n\r\n")
        .map(|(_, body)| body.to_owned())
        .unwrap_or_default();
    (status, body)
}

#[tokio::test(flavor = "multi_thread")]
async fn startup_steps_include_identity_in_order() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    let fx = Fixture::new("server_p6_steps");
    let server = fx.spawn("server_p6_steps", &fx.config(), &[]);
    server.wait_ready(STARTUP).await.unwrap();
    server
        .wait_for_log(|line| is_step(line, "ready"), STARTUP)
        .await
        .unwrap();
    let steps = startup_steps(&server);
    assert_eq!(steps, STARTUP_STEPS);
    let position = |name: &str| steps.iter().position(|step| step == name).unwrap();
    assert_eq!(
        position("identity"),
        position("backlog_drain") + 1,
        "the identity wiring follows the configuration's last step"
    );
    assert_eq!(
        position("scheduler"),
        position("identity") + 1,
        "and precedes the scheduler"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn bad_trusted_proxy_config_exits_2() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    let fx = Fixture::new("server_p6_bad_proxy");
    let mut config = fx.config();
    set(
        &mut config,
        "server.trusted_proxies.xff_hops",
        toml::Value::Integer(9),
    );
    let mut server = fx.spawn("server_p6_bad_proxy", &config, &[]);
    let status = server.wait_exit(STARTUP).await.unwrap();
    assert_eq!(status.code(), Some(2), "{}", server.output_text());
    let failed = server
        .wait_for_log(|line| line["message"] == "startup_failed", STARTUP)
        .await
        .unwrap();
    let error = str_field(&failed, "error").unwrap();
    assert!(error.contains("server.trusted_proxies.xff_hops"), "{error}");
    assert!(!error.contains("cidrs"), "{error}");
}

#[tokio::test(flavor = "multi_thread")]
async fn session_and_identity_sections_are_checked_offline() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    let fx = Fixture::new("server_p6_sections");
    let check = |case: &str, path: &str, value: toml::Value| {
        let mut config = fx.config();
        set(&mut config, path, value);
        check_config(case, &toml::to_string(&config).unwrap())
    };

    let (code, stderr) = check(
        "server_p6_secure_off",
        "session.secure",
        toml::Value::Boolean(false),
    );
    assert_eq!(code, Some(2), "{stderr}");
    assert!(stderr.contains("session.secure"), "{stderr}");

    let mut local = fx.config();
    set(&mut local, "session.secure", toml::Value::Boolean(false));
    set(
        &mut local,
        "server.public_base_url",
        toml::Value::String("http://127.0.0.1:4000".to_owned()),
    );
    let (code, stderr) = check_config(
        "server_p6_secure_off_local",
        &toml::to_string(&local).unwrap(),
    );
    assert_eq!(code, Some(0), "{stderr}");

    set(
        &mut local,
        "server.public_base_url",
        toml::Value::String("https://gw.example.test".to_owned()),
    );
    let (code, stderr) = check_config(
        "server_p6_secure_off_public",
        &toml::to_string(&local).unwrap(),
    );
    assert_eq!(code, Some(2), "{stderr}");

    let (code, stderr) = check(
        "server_p6_cookie_domain",
        "session.cookie_domain",
        toml::Value::String("not a host".to_owned()),
    );
    assert_eq!(code, Some(2), "{stderr}");
    assert!(stderr.contains("session.cookie_domain"), "{stderr}");
    assert!(!stderr.contains("not a host"), "{stderr}");

    let (code, stderr) = check(
        "server_p6_return_default",
        "identity.login_return_default",
        toml::Value::String("//evil.example".to_owned()),
    );
    assert_eq!(code, Some(2), "{stderr}");
    assert!(stderr.contains("identity.login_return_default"), "{stderr}");
}

/// A configuration written for an older gateway is refused at the key it still carries, before
/// anything starts.
#[test]
fn the_license_section_is_refused_by_name() {
    let fx = Fixture::new("server_p6_license_section");
    let mut config = fx.config();
    set(
        &mut config,
        "license.import_file",
        toml::Value::String("/x/license.json".to_owned()),
    );
    let (code, stderr) = check_config(
        "server_p6_license_section",
        &toml::to_string(&config).unwrap(),
    );
    assert_eq!(code, Some(2), "{stderr}");
    assert!(stderr.contains("license"), "{stderr}");
}

/// The leader of `job`, once it has one.
async fn leader(pool: &sqlx::PgPool, job: &str) -> Option<sqlx::types::Uuid> {
    sqlx::query_scalar!(
        "SELECT leader_instance_id FROM job_runs WHERE job_name = $1",
        job
    )
    .fetch_optional(pool)
    .await
    .unwrap()
    .flatten()
}

async fn wait_for_leader(pool: &sqlx::PgPool, job: &str) -> sqlx::types::Uuid {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if let Some(found) = leader(pool, job).await {
            return found;
        }
        assert!(Instant::now() < deadline, "{job} was never elected");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_domain_claim_job_is_elected_on_a_data_plane_instance() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    let fx = Fixture::new("server_p6_jobs");
    let data_plane = fx.spawn(
        "server_p6_jobs_data",
        &fx.config(),
        &["--role", "data-plane"],
    );
    data_plane.wait_ready(STARTUP).await.unwrap();
    let data_plane_id = to_uuid(instance_id(&data_plane).await.ulid());
    let pool = fx.db.pool().await.unwrap();
    assert_eq!(
        wait_for_leader(&pool, "domain_claim_verify").await,
        data_plane_id
    );
    pool.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn admin_surfaces_absent_on_data_plane() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    let fx = Fixture::new("server_p6_surfaces");
    let data_plane = fx.spawn(
        "server_p6_surfaces_data",
        &fx.config(),
        &["--role", "data-plane"],
    );
    let admin = fx.spawn(
        "server_p6_surfaces_admin",
        &fx.config(),
        &["--role", "admin"],
    );
    data_plane.wait_ready(STARTUP).await.unwrap();
    admin.wait_ready(STARTUP).await.unwrap();

    for path in [
        "/auth/v1/providers",
        "/admin/v1/keys",
        "/scim/v2/ServiceProviderConfig",
    ] {
        let (status, _) = data_plane.get(path).await.unwrap();
        assert_eq!(
            status, 404,
            "{path} must not exist on a data-plane instance"
        );
    }
    let (status, body) = admin.get("/auth/v1/providers").await.unwrap();
    assert_eq!(status, 200, "{body}");
    let (status, _) = admin.get("/admin/v1/keys").await.unwrap();
    assert_eq!(
        status, 401,
        "the management API is there and asks for credentials"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn invitation_creation_is_mounted_now_that_a_mail_channel_delivers() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    let fx = Fixture::new("server_p6_invitations");
    let server = fx.spawn("server_p6_invitations", &with_master_key(&fx), &[]);
    server.wait_ready(STARTUP).await.unwrap();
    let auth = format!("Bearer {MASTER}");

    let (status, body) = http(
        &server,
        "POST",
        "/admin/v1/invitations",
        &[
            ("Authorization", auth.as_str()),
            ("Content-Type", "application/json"),
        ],
        &json!({"org_id": Ulid::new().to_string(), "email": "nobody@example.test", "role": "member"})
            .to_string(),
    )
    .await;
    assert_ne!(
        status, 405,
        "the invitation create route is mounted once the platform mail channel delivers: {body}"
    );
    let (status, _) = http(
        &server,
        "GET",
        &format!("/admin/v1/invitations?org_id={}", Ulid::new()),
        &[("Authorization", auth.as_str())],
        "",
    )
    .await;
    assert_ne!(status, 405, "listing and revoking stay mounted");
}
