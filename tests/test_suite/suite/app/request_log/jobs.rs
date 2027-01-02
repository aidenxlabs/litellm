//! The request log jobs over real PostgreSQL (plan P10 Task 32; design §8.16, §8.26.4, §8.26.5).

// The partition checks read the catalog and create partitions by name: DDL, not checked queries.
#![allow(clippy::disallowed_methods)]

use std::time::Duration;

use jiff::{SignedDuration, Timestamp};
use litellm_app::UlidGen;
use litellm_app::jobs::Job;
use litellm_app::request_log::jobs::{
    DELETE_BATCH_ROWS, MAX_BATCHES_PER_RUN, RequestLogErasure, RequestLogPartitions,
    RequestLogRetention, RequestLogRetentionJob, RequestLogShortRetention,
};
use litellm_domain::ids::{InstanceId, OrgId, TeamId, UserId};
use litellm_infra_postgres::ids::to_uuid;
use litellm_infra_postgres::jobs::PgJobLock;
use litellm_infra_postgres::partitions::PgPartitionMaintenance;
use litellm_infra_postgres::pools::{PgPools, PoolsConfig};
use litellm_infra_postgres::request_log::{PgRequestLogMaintenance, PgRequestLogPolicyRepo};
use litellm_ports::clock::Clock;
use litellm_ports::jobs::{JobError, JobLock, LeaderLease};
use litellm_ports::request_log::{BodyOwner, PolicyRows, RequestLogError, RequestLogPolicyRepo};
use litellm_test_suite::pg::{TestDb, test_pool_sizes};
use litellm_util::secret::SecretValue;
use sqlx::PgPool;
use ulid::Ulid;

struct Now;
impl Clock for Now {
    fn now(&self) -> Timestamp {
        Timestamp::now()
    }
}

struct Rig {
    _db: TestDb,
    pool: PgPool,
    pools: PgPools,
    lock: PgJobLock,
}

async fn rig(case: &str) -> Rig {
    let db = TestDb::fresh(case).unwrap();
    let pool = db.pool().await.unwrap();
    let pools = PgPools::connect(&PoolsConfig {
        url: SecretValue::new(db.url()),
        read_replica_url: None,
        sizes: test_pool_sizes(),
        acquire_timeout: Duration::from_secs(5),
        analytics_statement_timeout: Duration::from_secs(30),
        admission_statement_timeout: Duration::from_secs(30),
        application_name: "litellm-test-request-log-jobs".to_owned(),
        close_timeout: Duration::from_secs(30),
    })
    .await
    .unwrap();
    let lock = PgJobLock::connect(
        &SecretValue::new(db.url()),
        InstanceId::new(Ulid::new()),
        &pools,
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    Rig {
        _db: db,
        pool,
        pools,
        lock,
    }
}

async fn lease(rig: &Rig, job: &impl Job) -> LeaderLease {
    rig.lock.try_acquire(Job::name(job)).await.unwrap().unwrap()
}

async fn log_row(
    pool: &PgPool,
    org: Option<OrgId>,
    user: Option<UserId>,
    days_ago: i64,
    body: bool,
) -> String {
    log_row_for(
        pool,
        org,
        user,
        days_ago,
        body.then(|| TeamId::new(Ulid::new())),
    )
    .await
}

/// A request log row `days_ago`, with a stored body sealed for `body_team` when one is given.
async fn log_row_for(
    pool: &PgPool,
    org: Option<OrgId>,
    user: Option<UserId>,
    days_ago: i64,
    body_team: Option<TeamId>,
) -> String {
    let body = body_team.is_some();
    let id = format!("req_{}", Ulid::new());
    let at = Timestamp::now()
        .checked_sub(SignedDuration::from_hours(24 * days_ago))
        .unwrap()
        .as_microsecond();
    sqlx::query!(
        r#"INSERT INTO request_logs (request_id, started_at, surface, route_family, outcome, org_id, user_id,
                                     client_ip, user_agent, body_stored, session_id, trace_id, tags,
                                     error_message)
           VALUES ($1, timestamptz 'epoch' + $2::bigint * interval '1 microsecond', 'inference', 'chat', 'success',
                   $3, $4, '10.0.0.9'::inet, 'ua', $5,
                   'session-1', 'trace-1', ARRAY['tag'], 'error text')"#,
        id,
        at,
        org.map(|o| to_uuid(o.ulid())),
        user.map(|u| to_uuid(u.ulid())),
        body
    )
    .execute(pool)
    .await
    .unwrap();
    if let Some(team) = body_team {
        sqlx::query!(
            r#"INSERT INTO request_log_bodies (started_at, request_id, team_id, dek_id, truncated)
               VALUES (timestamptz 'epoch' + $2::bigint * interval '1 microsecond', $1, $3, 'team', false)"#,
            id,
            at,
            to_uuid(team.ulid())
        )
        .execute(pool)
        .await
        .unwrap();
    }
    id
}

async fn org(pool: &PgPool, name: &str, retention_days: Option<i32>) -> OrgId {
    let id = OrgId::new(Ulid::new());
    sqlx::query!(
        "INSERT INTO organizations (id, name, request_log_retention_days) VALUES ($1, $2, $3)",
        to_uuid(id.ulid()),
        name,
        retention_days
    )
    .execute(pool)
    .await
    .unwrap();
    id
}

async fn count(pool: &PgPool, org: OrgId) -> i64 {
    sqlx::query_scalar!(
        r#"SELECT count(*) AS "n!" FROM request_logs WHERE org_id = $1"#,
        to_uuid(org.ulid())
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn partitions_ensure_creates_7_days_and_3_months_idempotently() {
    let r = rig("rl_jobs_partitions").await;
    let job = RequestLogPartitions {
        repo: PgPartitionMaintenance::new(
            &r.pools,
            Duration::from_millis(500),
            std::sync::Arc::new(UlidGen),
        ),
    };
    let lease = lease(&r, &job).await;
    job.run_once(&lease).await.unwrap();
    job.run_once(&lease).await.unwrap();
    let named = |table: &str, digits: usize| {
        let table = table.to_owned();
        let pool = r.pool.clone();
        async move {
            sqlx::query_scalar::<_, i64>(
                "SELECT count(*) FROM pg_inherits i JOIN pg_class c ON c.oid = i.inhrelid \
                  WHERE i.inhparent = $1::text::regclass AND c.relname ~ ('^' || $1 || '_p[0-9]{' || $2 || '}$')",
            )
            .bind(table)
            .bind(digits as i32)
            .fetch_one(&pool)
            .await
            .unwrap()
        }
    };
    assert_eq!(named("request_logs", 8).await, 8, "today and 7 days ahead");
    assert_eq!(named("request_log_bodies", 8).await, 8);
    for t in [
        "request_rollups",
        "tool_call_rollups",
        "deployment_health_checks",
    ] {
        assert_eq!(named(t, 6).await, 4, "this month and 3 ahead: {t}");
    }
}

#[tokio::test]
async fn retention_drops_only_partitions_older_than_the_policy_and_never_the_default_partition() {
    let r = rig("rl_jobs_retention").await;
    let old = Timestamp::now()
        .checked_sub(SignedDuration::from_hours(24 * 40))
        .unwrap();
    let recent = Timestamp::now()
        .checked_sub(SignedDuration::from_hours(24 * 5))
        .unwrap();
    for at in [old, recent] {
        let day = at.to_zoned(jiff::tz::TimeZone::UTC).date();
        let start = day.to_zoned(jiff::tz::TimeZone::UTC).unwrap().timestamp();
        let end = start.checked_add(SignedDuration::from_hours(24)).unwrap();
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "CREATE TABLE request_logs_p{} PARTITION OF request_logs FOR VALUES FROM ('{}') TO ('{}')",
            day.strftime("%Y%m%d"),
            start,
            end
        )))
        .execute(&r.pool)
        .await
        .unwrap();
    }
    let job = RequestLogRetentionJob {
        repo: PgPartitionMaintenance::new(
            &r.pools,
            Duration::from_millis(500),
            std::sync::Arc::new(UlidGen),
        ),
        clock: Now,
        retention: RequestLogRetention::default(),
    };
    let lease = lease(&r, &job).await;
    job.run_once(&lease).await.unwrap();
    let names = sqlx::query_scalar::<_, String>(
        "SELECT c.relname::text FROM pg_inherits i JOIN pg_class c ON c.oid = i.inhrelid \
          WHERE i.inhparent = 'request_logs'::regclass ORDER BY 1",
    )
    .fetch_all(&r.pool)
    .await
    .unwrap();
    assert_eq!(names.len(), 2, "{names:?}");
    assert!(names.contains(&"request_logs_default".to_owned()));
    assert!(names.contains(&format!(
        "request_logs_p{}",
        recent.to_zoned(jiff::tz::TimeZone::UTC).date().strftime("%Y%m%d")
    )));
}

/// Design A.3.10 #3 (`cleanup_old_spend_logs`): the health-check records are cleaned by their
/// retention (`RequestLogRetention::health_days`, 90 by default). A month partition of
/// `deployment_health_checks` that ended before the cutoff is dropped with its rows; the month
/// that holds today's checks, and the DEFAULT partition, stay with theirs.
#[tokio::test]
async fn health_check_partitions_past_their_retention_are_dropped_and_the_current_month_keeps_its_records()
 {
    let r = rig("rl_jobs_health_retention").await;
    let utc = jiff::tz::TimeZone::UTC;
    let this_month = Timestamp::now()
        .to_zoned(utc.clone())
        .date()
        .first_of_month();
    let old_month = this_month.checked_sub(jiff::Span::new().months(5)).unwrap();
    for month in [old_month, this_month] {
        let start = month.to_zoned(utc.clone()).unwrap().timestamp();
        let end = month
            .checked_add(jiff::Span::new().months(1))
            .unwrap()
            .to_zoned(utc.clone())
            .unwrap()
            .timestamp();
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "CREATE TABLE deployment_health_checks_p{} PARTITION OF deployment_health_checks \
             FOR VALUES FROM ('{start}') TO ('{end}')",
            month.strftime("%Y%m"),
        )))
        .execute(&r.pool)
        .await
        .unwrap();
        // One check recorded inside the month (its 2nd day, so it is inside the range).
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "INSERT INTO deployment_health_checks (check_id, deployment_id, checked_at, source, status) \
             VALUES ('{}', '{}', '{}'::timestamptz + interval '1 day', 'probe', 'healthy')",
            to_uuid(Ulid::new()),
            to_uuid(Ulid::new()),
            start
        )))
        .execute(&r.pool)
        .await
        .unwrap();
    }
    let job = RequestLogRetentionJob {
        repo: PgPartitionMaintenance::new(
            &r.pools,
            Duration::from_millis(500),
            std::sync::Arc::new(UlidGen),
        ),
        clock: Now,
        retention: RequestLogRetention::default(),
    };
    let lease = lease(&r, &job).await;
    job.run_once(&lease).await.unwrap();
    let names = sqlx::query_scalar::<_, String>(
        "SELECT c.relname::text FROM pg_inherits i JOIN pg_class c ON c.oid = i.inhrelid \
          WHERE i.inhparent = 'deployment_health_checks'::regclass ORDER BY 1",
    )
    .fetch_all(&r.pool)
    .await
    .unwrap();
    assert_eq!(
        names,
        vec![
            "deployment_health_checks_default".to_owned(),
            format!("deployment_health_checks_p{}", this_month.strftime("%Y%m")),
        ],
        "the month five months back is past the 90-day retention"
    );
    let left = sqlx::query_scalar::<_, i64>("SELECT count(*) FROM deployment_health_checks")
        .fetch_one(&r.pool)
        .await
        .unwrap();
    assert_eq!(left, 1, "only the current month's health check is kept");
}

#[tokio::test]
async fn org_short_retention_deletes_in_batches_without_touching_other_orgs() {
    let r = rig("rl_jobs_short").await;
    let short = org(&r.pool, "short", Some(1)).await;
    let normal = org(&r.pool, "normal", None).await;
    for _ in 0..3 {
        log_row(&r.pool, Some(short), None, 3, true).await;
        log_row(&r.pool, Some(normal), None, 3, true).await;
    }
    let fresh = log_row(&r.pool, Some(short), None, 0, false).await;
    let job = short_retention(&r, RequestLogRetention::default());
    let lease = lease(&r, &job).await;
    job.run_once(&lease).await.unwrap();
    assert_eq!(
        count(&r.pool, short).await,
        1,
        "only the row inside its day is left: {fresh}"
    );
    assert_eq!(count(&r.pool, normal).await, 3);
    let bodies = sqlx::query_scalar!(r#"SELECT count(*) AS "n!" FROM request_log_bodies"#)
        .fetch_one(&r.pool)
        .await
        .unwrap();
    assert_eq!(
        bodies, 3,
        "the short organization's bodies went with its rows"
    );
}

async fn team(pool: &PgPool, org: OrgId, name: &str, body_retention_days: Option<i32>) -> TeamId {
    let id = TeamId::new(Ulid::new());
    sqlx::query!(
        "INSERT INTO teams (id, org_id, name) VALUES ($1, $2, $3)",
        to_uuid(id.ulid()),
        to_uuid(org.ulid()),
        name
    )
    .execute(pool)
    .await
    .unwrap();
    if let Some(days) = body_retention_days {
        sqlx::query!(
            "UPDATE teams SET body_retention_days = $2 WHERE id = $1",
            to_uuid(id.ulid()),
            days
        )
        .execute(pool)
        .await
        .unwrap();
    }
    id
}

/// A team's `body_retention_days` removes only that team's bodies past the period: the request
/// log rows stay, a fresh body of the team stays, and another team's old body stays.
#[tokio::test]
async fn team_body_retention_deletes_bodies_only() {
    let r = rig("rl_jobs_team_bodies").await;
    let o = org(&r.pool, "bodies", None).await;
    let short = team(&r.pool, o, "short-bodies", Some(1)).await;
    let other = team(&r.pool, o, "default-bodies", None).await;
    for _ in 0..2 {
        log_row_for(&r.pool, Some(o), None, 3, Some(short)).await;
    }
    log_row_for(&r.pool, Some(o), None, 0, Some(short)).await;
    log_row_for(&r.pool, Some(o), None, 3, Some(other)).await;
    let job = short_retention(&r, RequestLogRetention::default());
    let lease = lease(&r, &job).await;
    job.run_once(&lease).await.unwrap();
    assert_eq!(
        count(&r.pool, o).await,
        4,
        "the team's retention removes bodies, never request log rows"
    );
    let bodies = sqlx::query_scalar!(r#"SELECT count(*) AS "n!" FROM request_log_bodies"#)
        .fetch_one(&r.pool)
        .await
        .unwrap();
    assert_eq!(
        bodies, 2,
        "the fresh body of the short team and the other team's old body are kept"
    );
}

/// The job as the server runs it, with `retention` as the configured one.
fn short_retention(
    r: &Rig,
    retention: RequestLogRetention,
) -> RequestLogShortRetention<PgRequestLogMaintenance, PgRequestLogPolicyRepo, Now> {
    RequestLogShortRetention {
        repo: PgRequestLogMaintenance::new(&r.pools),
        policies: PgRequestLogPolicyRepo::new(&r.pools),
        clock: Now,
        retention,
    }
}

/// Stores a `request-logging` row that keeps bodies for `days`, of the platform without an owner.
async fn keep_bodies_for(
    pool: &PgPool,
    org: Option<OrgId>,
    team: Option<TeamId>,
    days: serde_json::Value,
) {
    sqlx::query!(
        "INSERT INTO settings (namespace, owner_org, owner_team, value) \
         VALUES ('request-logging', $1, $2, $3)",
        org.map(|o| to_uuid(o.ulid())),
        team.map(|t| to_uuid(t.ulid())),
        serde_json::json!({ "body_mode": "all", "body_retention_days": days })
    )
    .execute(pool)
    .await
    .unwrap();
}

/// One logged request with a body of `team` for each of these ages, in days.
const AGES: [i64; 5] = [1, 3, 5, 8, 12];

async fn bodies_of_all_ages(pool: &PgPool, org: OrgId, team: TeamId) {
    for age in AGES {
        log_row_for(pool, Some(org), None, age, Some(team)).await;
    }
}

/// The ages, in days, of the bodies `team` still has, the youngest first.
async fn ages_left(pool: &PgPool, team: TeamId) -> Vec<i64> {
    sqlx::query_scalar!(
        r#"SELECT floor(extract(epoch FROM now() - b.started_at) / 86400)::bigint AS "age!"
             FROM request_log_bodies b
             JOIN request_logs r ON r.started_at = b.started_at AND r.request_id = b.request_id
            WHERE b.team_id = $1 AND r.body_stored ORDER BY 1"#,
        to_uuid(team.ulid())
    )
    .fetch_all(pool)
    .await
    .unwrap()
}

/// Design §8.26.4: an organization and a team can only shorten what the platform keeps.
#[tokio::test]
async fn bodies_are_deleted_by_the_shortest_of_the_settings_above_them() {
    let r = rig("rl_jobs_body_days").await;
    let open = org(&r.pool, "open", None).await;
    let strict = org(&r.pool, "strict", None).await;
    keep_bodies_for(&r.pool, None, None, 10.into()).await;
    keep_bodies_for(&r.pool, Some(strict), None, 6.into()).await;
    let plain = team(&r.pool, open, "plain", None).await;
    let shorter = team(&r.pool, open, "shorter", None).await;
    keep_bodies_for(&r.pool, Some(open), Some(shorter), 4.into()).await;
    let column = team(&r.pool, open, "column", Some(2)).await;
    let gone = team(&r.pool, open, "gone", None).await;
    let under_strict = team(&r.pool, strict, "under-strict", None).await;
    let looser = team(&r.pool, strict, "looser", None).await;
    keep_bodies_for(&r.pool, Some(strict), Some(looser), 9.into()).await;
    for team in [plain, shorter, column, gone] {
        bodies_of_all_ages(&r.pool, open, team).await;
    }
    for team in [under_strict, looser] {
        bodies_of_all_ages(&r.pool, strict, team).await;
    }
    sqlx::query!(
        "UPDATE teams SET deleted_at = now() WHERE id = $1",
        to_uuid(gone.ulid())
    )
    .execute(&r.pool)
    .await
    .unwrap();
    let job = short_retention(&r, RequestLogRetention::default());
    let lease = lease(&r, &job).await;
    job.run_once(&lease).await.unwrap();
    for (team, left) in [
        (plain, vec![1, 3, 5, 8]),
        (shorter, vec![1, 3]),
        (column, vec![1]),
        (gone, vec![1, 3, 5, 8]),
        (under_strict, vec![1, 3, 5]),
        (looser, vec![1, 3, 5]),
    ] {
        assert_eq!(ages_left(&r.pool, team).await, left);
    }
    assert_eq!(count(&r.pool, open).await, 20, "no request log row is gone");
    assert_eq!(count(&r.pool, strict).await, 10);
}

#[tokio::test]
async fn without_a_setting_bodies_are_kept_for_seven_days_and_never_beyond_the_ceiling() {
    let r = rig("rl_jobs_body_default").await;
    let o = org(&r.pool, "default", None).await;
    let plain = team(&r.pool, o, "plain", None).await;
    bodies_of_all_ages(&r.pool, o, plain).await;
    let job = short_retention(&r, RequestLogRetention::default());
    let held = lease(&r, &job).await;
    job.run_once(&held).await.unwrap();
    assert_eq!(ages_left(&r.pool, plain).await, [1, 3, 5]);
    let ceiling = RequestLogRetention {
        bodies_days: 2,
        ..RequestLogRetention::default()
    };
    short_retention(&r, ceiling).run_once(&held).await.unwrap();
    assert_eq!(ages_left(&r.pool, plain).await, [1]);
}

#[tokio::test]
async fn settings_that_cannot_be_read_delete_no_body() {
    let r = rig("rl_jobs_body_unreadable").await;
    let o = org(&r.pool, "unreadable", None).await;
    let plain = team(&r.pool, o, "plain", Some(2)).await;
    bodies_of_all_ages(&r.pool, o, plain).await;
    keep_bodies_for(&r.pool, None, None, "soon".into()).await;
    let job = short_retention(&r, RequestLogRetention::default());
    let lease = lease(&r, &job).await;
    let error = job.run_once(&lease).await.unwrap_err();
    assert!(matches!(error, JobError::Job(_)), "{error:?}");
    assert_eq!(ages_left(&r.pool, plain).await, AGES);
}

#[tokio::test]
async fn erasure_nulls_identifiers_deletes_bodies_resumes_and_never_touches_another_org() {
    let r = rig("rl_jobs_erasure").await;
    let (a, b) = (org(&r.pool, "a", None).await, org(&r.pool, "b", None).await);
    let user = UserId::new(Ulid::new());
    sqlx::query!(
        "INSERT INTO users (id, email) VALUES ($1, 'e@example.test')",
        to_uuid(user.ulid())
    )
    .execute(&r.pool)
    .await
    .unwrap();
    for _ in 0..3 {
        log_row(&r.pool, Some(a), Some(user), 0, true).await;
    }
    let other = log_row(&r.pool, Some(b), Some(user), 0, true).await;
    for (rollup_org, rows) in [(a, 5_i64), (b, 7_i64)] {
        for (rollup_user, n) in [(Some(user), rows), (None, 1_i64)] {
            sqlx::query!(
                r#"INSERT INTO request_rollups (day, org_id, user_id, route_family, http_status, requests)
                   VALUES (current_date, $1, $2, 'chat', 200, $3)"#,
                to_uuid(rollup_org.ulid()),
                rollup_user.map(|u| to_uuid(u.ulid())),
                n
            )
            .execute(&r.pool)
            .await
            .unwrap();
        }
    }
    let request = Ulid::new();
    sqlx::query!(
        "INSERT INTO request_log_erasures (id, requested_by, org_id, user_id, state) VALUES ($1, 'tester', $2, $3, 'pending')",
        to_uuid(request),
        to_uuid(a.ulid()),
        to_uuid(user.ulid())
    )
    .execute(&r.pool)
    .await
    .unwrap();
    let job = RequestLogErasure {
        repo: PgRequestLogMaintenance::new(&r.pools),
        ids: UlidGen,
    };
    let lease = lease(&r, &job).await;
    job.run_once(&lease).await.unwrap();
    job.run_once(&lease).await.unwrap();
    let left = sqlx::query!(
        r#"SELECT count(*) FILTER (WHERE user_id IS NOT NULL) AS "named!",
                  count(*) FILTER (WHERE client_ip IS NOT NULL OR user_agent IS NOT NULL) AS "traced!"
             FROM request_logs WHERE org_id = $1"#,
        to_uuid(a.ulid())
    )
    .fetch_one(&r.pool)
    .await
    .unwrap();
    assert_eq!((left.named, left.traced), (0, 0));
    let fields = sqlx::query_scalar!(
        r#"SELECT count(*) AS "n!" FROM request_logs
            WHERE org_id = $1 AND (session_id IS NOT NULL OR trace_id IS NOT NULL OR tags IS NOT NULL
                                   OR error_message IS NOT NULL OR key_id IS NOT NULL)"#,
        to_uuid(a.ulid())
    )
    .fetch_one(&r.pool)
    .await
    .unwrap();
    assert_eq!(fields, 0, "no identifying text field survives the erasure");
    let rollup = |org: OrgId, named: bool| {
        let pool = r.pool.clone();
        async move {
            sqlx::query_scalar!(
                r#"SELECT COALESCE(sum(requests), 0)::bigint AS "n!" FROM request_rollups
                    WHERE org_id = $1 AND (user_id IS NOT NULL) = $2"#,
                to_uuid(org.ulid()),
                named
            )
            .fetch_one(&pool)
            .await
            .unwrap()
        }
    };
    assert_eq!(
        rollup(a, true).await,
        0,
        "the user is gone from the rollups of its organization"
    );
    assert_eq!(
        rollup(a, false).await,
        6,
        "the counts are kept, merged into the row without a user"
    );
    assert_eq!(
        (rollup(b, true).await, rollup(b, false).await),
        (7, 1),
        "another organization is untouched"
    );
    let state = sqlx::query!(
        "SELECT state, rows_done FROM request_log_erasures WHERE id = $1",
        to_uuid(request)
    )
    .fetch_one(&r.pool)
    .await
    .unwrap();
    assert_eq!((state.state.as_str(), state.rows_done), ("done", 3));
    let untouched = sqlx::query_scalar!(
        r#"SELECT user_id IS NOT NULL AS "named!" FROM request_logs WHERE request_id = $1"#,
        other
    )
    .fetch_one(&r.pool)
    .await
    .unwrap();
    assert!(untouched, "another organization's row keeps its user");
    let audited = sqlx::query_scalar!(
        r#"SELECT count(*) AS "n!" FROM audit_log WHERE action = 'request_logs.erasure_done'"#
    )
    .fetch_one(&r.pool)
    .await
    .unwrap();
    assert_eq!(audited, 1);
}

#[tokio::test]
async fn jobs_are_fenced_by_leader_epoch() {
    let r = rig("rl_jobs_fence").await;
    let job = short_retention(&r, RequestLogRetention::default());
    let stale = lease(&r, &job).await;
    // A newer election bumps the epoch; the stale lease must not delete anything.
    r.lock.release(&stale).await.unwrap();
    let _current = lease(&r, &job).await;
    let short = org(&r.pool, "short-fenced", Some(0)).await;
    log_row(&r.pool, Some(short), None, 3, false).await;
    let error = job.run_once(&stale).await.unwrap_err();
    assert!(
        matches!(error, litellm_ports::jobs::JobError::Fenced { .. }),
        "{error:?}"
    );
    assert_eq!(count(&r.pool, short).await, 1);
}

#[tokio::test]
async fn erasure_nulls_the_key_of_a_key_the_subject_owns_and_keeps_other_keys() {
    let r = rig("rl_jobs_erasure_keys").await;
    let a = org(&r.pool, "a", None).await;
    let team = Ulid::new();
    sqlx::query!(
        "INSERT INTO teams (id, org_id, name) VALUES ($1, $2, 't')",
        to_uuid(team),
        to_uuid(a.ulid())
    )
    .execute(&r.pool)
    .await
    .unwrap();
    let (subject, colleague) = (UserId::new(Ulid::new()), UserId::new(Ulid::new()));
    for (user, mail) in [(subject, "s@example.test"), (colleague, "c@example.test")] {
        sqlx::query!(
            "INSERT INTO users (id, email) VALUES ($1, $2)",
            to_uuid(user.ulid()),
            mail
        )
        .execute(&r.pool)
        .await
        .unwrap();
    }
    let key_of = |owner: UserId, prefix: &'static str| {
        let pool = r.pool.clone();
        async move {
            let id = Ulid::new();
            sqlx::query!(
                "INSERT INTO api_keys (id, lineage_root_id, org_id, team_id, state, owner_user_id, scopes, name, key_hash, key_prefix, issued_at) \
                 VALUES ($1::uuid, $1::uuid, $2, $3, 'active', $4, '{inference}', 'k', sha256(convert_to($1::uuid::text, 'UTF8')), $5, now())",
                uuid::Uuid::from_u128(id.0),
                to_uuid(a.ulid()),
                to_uuid(team),
                to_uuid(owner.ulid()),
                prefix
            )
            .execute(&pool)
            .await
            .unwrap();
            id
        }
    };
    let (own_key, other_key) = (
        key_of(subject, "ownkey00").await,
        key_of(colleague, "othkey00").await,
    );
    // One row names the subject only through the key it owns (a service call under that key),
    // one belongs to the colleague and the colleague's key.
    let through_key = log_row(&r.pool, Some(a), None, 0, false).await;
    let colleague_row = log_row(&r.pool, Some(a), Some(colleague), 0, false).await;
    for (id, key) in [(&through_key, own_key), (&colleague_row, other_key)] {
        sqlx::query!(
            "UPDATE request_logs SET key_id = $2 WHERE request_id = $1",
            id,
            uuid::Uuid::from_u128(key.0)
        )
        .execute(&r.pool)
        .await
        .unwrap();
    }
    let request = Ulid::new();
    sqlx::query!(
        "INSERT INTO request_log_erasures (id, requested_by, org_id, user_id, state) VALUES ($1, 'tester', $2, $3, 'pending')",
        to_uuid(request),
        to_uuid(a.ulid()),
        to_uuid(subject.ulid())
    )
    .execute(&r.pool)
    .await
    .unwrap();
    let job = RequestLogErasure {
        repo: PgRequestLogMaintenance::new(&r.pools),
        ids: UlidGen,
    };
    let lease = lease(&r, &job).await;
    job.run_once(&lease).await.unwrap();
    job.run_once(&lease).await.unwrap();
    let key_of_row = |id: String| {
        let pool = r.pool.clone();
        async move {
            sqlx::query_scalar!(
                r#"SELECT key_id FROM request_logs WHERE request_id = $1"#,
                id
            )
            .fetch_one(&pool)
            .await
            .unwrap()
        }
    };
    assert_eq!(
        key_of_row(through_key).await,
        None,
        "the subject's own key is gone from the row"
    );
    assert_eq!(
        key_of_row(colleague_row).await,
        Some(uuid::Uuid::from_u128(other_key.0)),
        "another user's key is untouched"
    );
}

/// A maintenance repository whose backlog never runs out: every delete and erasure batch comes back
/// full. It counts the batches it is asked for, so the per-run bound of the jobs is the only thing
/// that ends a run (design A.3.14 `maximum_spend_logs_cleanup_max_batches` and
/// `maximum_spend_logs_cleanup_run_budget`: a work bound instead of a wall-clock budget).
#[derive(Default)]
struct EndlessBacklog {
    org_batches: std::sync::atomic::AtomicU32,
    team_batches: std::sync::atomic::AtomicU32,
    erasure_batches: std::sync::atomic::AtomicU32,
    finished: std::sync::atomic::AtomicU32,
    batch_rows: std::sync::Mutex<std::collections::BTreeSet<u32>>,
}

impl EndlessBacklog {
    /// Counts one batch of `batch` rows on `counter` and answers it as full.
    fn full(&self, counter: &std::sync::atomic::AtomicU32, batch: u32) -> u64 {
        counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.batch_rows.lock().unwrap().insert(batch);
        u64::from(batch)
    }
}

fn batches(counter: &std::sync::atomic::AtomicU32) -> u32 {
    counter.load(std::sync::atomic::Ordering::SeqCst)
}

/// No `request-logging` row is stored.
struct NoSettings;

impl RequestLogPolicyRepo for NoSettings {
    async fn load(&self) -> Result<PolicyRows, RequestLogError> {
        Ok(PolicyRows::default())
    }
}

impl litellm_ports::request_log::RequestLogMaintenance for EndlessBacklog {
    async fn short_retention_orgs(
        &self,
        _platform_default_days: u32,
    ) -> Result<Vec<(OrgId, u32)>, litellm_ports::jobs::JobError> {
        Ok(vec![(OrgId::new(Ulid::new()), 1)])
    }

    async fn delete_org_details(
        &self,
        _lease: &LeaderLease,
        _org: OrgId,
        _cutoff: Timestamp,
        batch: u32,
    ) -> Result<u64, litellm_ports::jobs::JobError> {
        Ok(self.full(&self.org_batches, batch))
    }

    async fn body_owners(&self) -> Result<Vec<BodyOwner>, JobError> {
        Ok(vec![BodyOwner {
            team: TeamId::new(Ulid::new()),
            org: OrgId::new(Ulid::new()),
            days: None,
        }])
    }

    async fn delete_team_bodies(
        &self,
        _lease: &LeaderLease,
        _team: litellm_domain::ids::TeamId,
        _cutoff: Timestamp,
        batch: u32,
    ) -> Result<u64, litellm_ports::jobs::JobError> {
        Ok(self.full(&self.team_batches, batch))
    }

    async fn open_erasures(
        &self,
    ) -> Result<Vec<litellm_ports::request_log::ErasureWork>, litellm_ports::jobs::JobError> {
        Ok(vec![litellm_ports::request_log::ErasureWork {
            id: Ulid::new(),
            requested_by: "platform_admin".to_owned(),
            org: None,
            subject: litellm_ports::request_log::ErasureSubject::User(Ulid::new()),
        }])
    }

    async fn erase_batch(
        &self,
        _lease: &LeaderLease,
        _work: &litellm_ports::request_log::ErasureWork,
        batch: u32,
    ) -> Result<litellm_ports::request_log::ErasureStep, litellm_ports::jobs::JobError> {
        Ok(litellm_ports::request_log::ErasureStep {
            rows: self.full(&self.erasure_batches, batch),
            bodies: 0,
        })
    }

    async fn finish_erasure(
        &self,
        _lease: &LeaderLease,
        _work: &litellm_ports::request_log::ErasureWork,
        _audit: &litellm_ports::tenancy::AuditEntry,
    ) -> Result<(), litellm_ports::jobs::JobError> {
        self.finished
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(())
    }
}

fn leader_of(job: &impl Job) -> LeaderLease {
    LeaderLease {
        job: Job::name(job),
        epoch: litellm_ports::jobs::LeaderEpoch(1),
        instance: InstanceId::new(Ulid::new()),
        last_started: None,
    }
}

#[tokio::test]
async fn one_short_retention_run_deletes_at_most_the_batch_bound_per_org_and_team_and_the_next_run_continues()
 {
    let job = RequestLogShortRetention {
        repo: EndlessBacklog::default(),
        policies: NoSettings,
        clock: Now,
        retention: RequestLogRetention::default(),
    };
    let lease = leader_of(&job);
    assert_eq!((MAX_BATCHES_PER_RUN, DELETE_BATCH_ROWS), (200, 5_000));

    job.run_once(&lease).await.unwrap();

    assert_eq!(batches(&job.repo.org_batches), MAX_BATCHES_PER_RUN);
    assert_eq!(batches(&job.repo.team_batches), MAX_BATCHES_PER_RUN);
    assert_eq!(
        *job.repo.batch_rows.lock().unwrap(),
        std::collections::BTreeSet::from([DELETE_BATCH_ROWS]),
        "every batch asks for the same row count"
    );

    job.run_once(&lease).await.unwrap();

    assert_eq!(
        batches(&job.repo.org_batches),
        2 * MAX_BATCHES_PER_RUN,
        "the next run continues where this one stopped"
    );
    assert_eq!(batches(&job.repo.team_batches), 2 * MAX_BATCHES_PER_RUN);
}

#[tokio::test]
async fn one_erasure_run_stops_at_the_batch_bound_and_leaves_the_request_running() {
    let job = RequestLogErasure {
        repo: EndlessBacklog::default(),
        ids: UlidGen,
    };
    let lease = leader_of(&job);

    job.run_once(&lease).await.unwrap();

    assert_eq!(batches(&job.repo.erasure_batches), MAX_BATCHES_PER_RUN);
    assert_eq!(
        batches(&job.repo.finished),
        0,
        "the request is not finished; the next run continues it"
    );
}
