//! The publication of the autorouter baseline comparisons (design §8.24.7) over real PostgreSQL:
//! the leader job replays a comparison's observations, sets the `baseline_cost` and
//! `saved_spend` of each observed request's settled turn and corrects the rollups that turn was
//! already folded into; a late observation replays the comparison by revision.
//!
//! Every comparison here has one 5-minute cache breakpoint ending a 1000-token prefix of a
//! 1200-token baseline request. Request A starts at T, request B 100 s later: A is the first
//! request, so what the cache held before it is unknown (`history_unavailable`); B reads the
//! prefix A would have written (`cache_prefix_available`). Every turn settles 0.30 (input 0.20,
//! output 0.10) and its classifier cost 0.02; B's baseline usage is 200 input, 1000 cache read
//! and 50 output tokens, which the test pricer prices at 0.55, so B's baseline is
//! 0.30 + 0.55 − 0.30 = 0.55, its actual side 0.32 and its saving 0.23.
//!
//! How one run of the job treats what the store answers (a fenced lease, a failed claim, pending,
//! unchanged and failed projections) runs on a scripted store: D2 exception, the store is a typed
//! stand-in of the `BaselinePublicationStore` port that answers what the test scripts and records
//! what it was asked; the job itself is the real one.

use std::collections::{BTreeSet, VecDeque};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use jiff::{SignedDuration, Timestamp};
use litellm_app::jobs::Job;
use litellm_app::router::smart::baseline_recorder::{
    AutorouterBaselinePublish, PUBLISH_BATCH, PUBLISH_RETRY_AFTER, SETTLED_TURN_GRACE,
};
use litellm_app::router::smart::insight::{benchmark_json, session_json};
use litellm_domain::cache::prefix::{CountedBreakpoint, CountedCachePlan};
use litellm_domain::cost::apply::{CostBreakdown, CostLine};
use litellm_domain::cost::meter::{Meter, OutputUnit, TokenKind};
use litellm_domain::cost::version::{OverridesRevision, PriceVersion};
use litellm_domain::ids::{
    ApiKeyId, CatalogVersionId, DeploymentId, EventId, InstanceId, ModelGroupId, OrgId,
    RouterProfileId, TeamId,
};
use litellm_domain::money::{Money, Quantity, UnitPrice};
use litellm_domain::smart_routing::baseline::{Observation, ObservedUsage, Outcome};
use litellm_domain::smart_routing::decision::{Cause, RoutingDecision};
use litellm_domain::smart_routing::profile::RouterKind;
use litellm_domain::smart_routing::rollup::cache_facts;
use litellm_domain::usage::Usage;
use litellm_domain::usage::detail::UsageDetail;
use litellm_infra_postgres::autorouter_baseline::PgAutorouterBaselineStore;
use litellm_infra_postgres::ids::{to_uuid, ts_to_micros};
use litellm_infra_postgres::pools::{PgPools, PoolsConfig};
use litellm_infra_postgres::smart_insight::PgSmartInsightRepo;
use litellm_infra_postgres::smart_rollups::PgSmartRollupStore;
use litellm_ports::autorouter_baseline::{
    AutorouterBaselineStore, BaselinePricer, BaselinePublicationStore, BaselineStoreError,
    NewObservation, ProjectOutcome,
};
use litellm_ports::clock::Clock;
use litellm_ports::jobs::{JobError, JobName, LeaderEpoch, LeaderLease};
use litellm_ports::smart_insight::{
    BenchmarkWindow, RollupPrincipal, SmartBenchmarkRepo, SmartInsightRepo,
};
use litellm_ports::smart_rollups::{RollupTurn, SmartRollupStore, TurnOutcome};
use litellm_test_suite::pg::{TestDb, test_pool_sizes};
use litellm_test_suite::tenant::{FixtureIds, TenantFixture};
use litellm_util::secret::SecretValue;
use rust_decimal::Decimal;
use serde_json::{Value, json};
use sqlx::PgPool;
use ulid::Ulid;

const JOB: JobName = JobName("autorouter_baseline_publish");
const SCOPE: &str = "autorouter-baseline:v3:publication";
const SESSION: &str = "session-1";
const BASELINE_MODEL: &str = "anthropic/claude-opus";
/// Request A's start, in seconds.
const T: i64 = 1_700_000_000;

fn dec(text: &str) -> Decimal {
    text.parse().unwrap()
}

/// A money figure of a view, whatever scale it is written at.
fn shown_decimal(value: &Value) -> Decimal {
    match value {
        Value::String(text) => dec(text),
        Value::Number(number) => dec(&number.to_string()),
        other => panic!("not a money figure: {other}"),
    }
}

struct FixedClock(Timestamp);

impl Clock for FixedClock {
    fn now(&self) -> Timestamp {
        self.0
    }
}

/// Prices baseline usage per token: input 0.001, cache read 0.0001, cache writes 0.00125, output
/// 0.005.
struct PerTokenPricer;

impl BaselinePricer for PerTokenPricer {
    fn baseline_token_cost(
        &self,
        _org: OrgId,
        _at: Timestamp,
        _decision: &RoutingDecision,
        usage: &Usage,
    ) -> Option<Decimal> {
        Some(
            Decimal::from(usage.input_uncached) * dec("0.001")
                + Decimal::from(usage.cache_read) * dec("0.0001")
                + Decimal::from(usage.cache_write_5m + usage.cache_write_1h) * dec("0.00125")
                + Decimal::from(usage.output_text) * dec("0.005"),
        )
    }
}

struct Harness {
    _db: TestDb,
    pool: PgPool,
    pools: PgPools,
    ids: FixtureIds,
    profile: RouterProfileId,
    router: ModelGroupId,
    served: ModelGroupId,
    baseline: DeploymentId,
}

async fn harness(case: &str) -> Harness {
    let db = TestDb::fresh(case).unwrap();
    let pool = db.pool().await.unwrap();
    let pools = PgPools::connect(&PoolsConfig {
        url: SecretValue::new(db.url()),
        read_replica_url: None,
        sizes: test_pool_sizes(),
        acquire_timeout: Duration::from_secs(5),
        analytics_statement_timeout: Duration::from_secs(30),
        admission_statement_timeout: Duration::from_secs(30),
        application_name: "litellm-test-baseline-publish".to_owned(),
        close_timeout: Duration::from_secs(30),
    })
    .await
    .unwrap();
    let ids = TenantFixture::insert_org_team_key(&pool).await.unwrap();
    let profile = RouterProfileId::new(Ulid::new());
    sqlx::query!(
        "INSERT INTO router_profiles (id, owner_org, name, kind, config)
         VALUES ($1, NULL, 'auto', 'complexity', '{}'::jsonb)",
        to_uuid(profile.ulid()),
    )
    .execute(&pool)
    .await
    .unwrap();
    let served = ModelGroupId::new(Ulid::new());
    sqlx::query!(
        "INSERT INTO model_groups (id, owner_org, name) VALUES ($1, NULL, $2)",
        to_uuid(served.ulid()),
        "fast",
    )
    .execute(&pool)
    .await
    .unwrap();
    let router = ModelGroupId::new(Ulid::new());
    sqlx::query!(
        "INSERT INTO model_groups (id, owner_org, name, kind, router_profile_id)
         VALUES ($1, NULL, 'auto', 'smart_router', $2)",
        to_uuid(router.ulid()),
        to_uuid(profile.ulid()),
    )
    .execute(&pool)
    .await
    .unwrap();
    Harness {
        _db: db,
        pool,
        pools,
        ids,
        profile,
        router,
        served,
        baseline: DeploymentId::new(Ulid::new()),
    }
}

fn at(second: i64) -> Timestamp {
    Timestamp::from_second(second).unwrap()
}

fn line(meter: Meter, tokens: u64, per_token: &str) -> CostLine {
    let quantity = Quantity::from_u64(tokens);
    let unit_price = UnitPrice::new(dec(per_token)).unwrap();
    CostLine {
        meter,
        quantity,
        unit_price,
        amount: unit_price.times(quantity).unwrap(),
    }
}

/// What every turn settles: 200 input tokens at 0.001 and 50 output tokens at 0.002.
fn settled_cost() -> CostBreakdown {
    CostBreakdown {
        total: Money::new(dec("0.30")),
        lines: vec![
            line(Meter::TEXT_INPUT, 200, "0.001"),
            line(
                Meter::Output(OutputUnit::Token(TokenKind::Text)),
                50,
                "0.002",
            ),
        ],
        price_missing: BTreeSet::new(),
        price_tier_fallback: BTreeSet::new(),
        price_version: PriceVersion {
            catalog: CatalogVersionId::new(Ulid::new()),
            overrides: OverridesRevision(0),
        },
    }
}

impl Harness {
    async fn close(self) {
        self.pool.close().await;
        self.pools.close().await.unwrap();
    }

    async fn elect(&self) -> LeaderLease {
        sqlx::query!(
            "INSERT INTO job_runs (job_name, leader_epoch) VALUES ($1, $2)
             ON CONFLICT (job_name) DO UPDATE SET leader_epoch = EXCLUDED.leader_epoch",
            JOB.0,
            1_i64
        )
        .execute(&self.pool)
        .await
        .unwrap();
        LeaderLease {
            job: JOB,
            epoch: LeaderEpoch(1),
            instance: InstanceId::new(Ulid::new()),
            last_started: None,
        }
    }

    fn decision(&self) -> RoutingDecision {
        RoutingDecision {
            router_group_id: self.router,
            router_type: RouterKind::Complexity,
            profile_version: 1,
            cause: Cause::HeuristicScorer,
            tier: Some("COMPLEX".to_owned()),
            classifier_model: None,
            classifier_cost: Some(Money::new(dec("0.02"))),
            savings_baseline_model: Some(BASELINE_MODEL.to_owned()),
            savings_baseline_deployment_id: Some(self.baseline),
            classifier_failure: None,
        }
    }

    /// Settles the user turn of `request` at `second` with the savings columns `savings`
    /// (`(baseline_cost, saved_spend)`), and folds it into the rollups.
    async fn settle_and_fold(
        &self,
        request: Ulid,
        second: i64,
        savings: Option<(&str, &str)>,
    ) -> EventId {
        let event = EventId::new(Ulid::new());
        let usage = Usage {
            input_uncached: 200,
            output_text: 50,
            ..Usage::default()
        };
        let detail = UsageDetail::Llm {
            requested_group: self.router,
            served_group: self.served,
            deployment: DeploymentId::new(Ulid::new()),
            provider: "anthropic".to_owned(),
            captured_model: None,
            usage,
            cache_hit: false,
        };
        sqlx::query!(
            "INSERT INTO spend_events
               (event_at, event_id, operation_id, request_id, attempt_index, part_index, slot, role,
                origin, org_id, team_id, key_id, resource_kind, resource_id, charge_policy, status,
                catalog_version_id, overrides_revision, cost, price_missing, detail,
                cost_breakdown, routing_decision, baseline_cost, saved_spend)
             VALUES (timestamptz 'epoch' + $1::bigint * interval '1 microsecond', $2,
                     gen_random_uuid(), $3, 0, 0, 0, 'primary', 'user', $4, $5, $6, 'model_group',
                     gen_random_uuid(), 'billable', 'settled', gen_random_uuid(), 0, $7, false, $8,
                     $9, $10, $11, $12)",
            ts_to_micros(at(second)),
            to_uuid(event.ulid()),
            to_uuid(request),
            to_uuid(self.ids.org),
            to_uuid(self.ids.team),
            to_uuid(self.ids.key),
            dec("0.30"),
            serde_json::to_value(&detail).unwrap(),
            serde_json::to_value(settled_cost()).unwrap(),
            serde_json::to_value(self.decision()).unwrap(),
            savings.map(|(baseline, _)| dec(baseline)),
            savings.map(|(_, saved)| dec(saved)),
        )
        .execute(&self.pool)
        .await
        .unwrap();
        let turn = RollupTurn {
            event_id: event,
            event_at: at(second),
            org: OrgId::new(self.ids.org),
            key: Some(ApiKeyId::new(self.ids.key)),
            user: None,
            session: Some(SESSION.to_owned()),
            served_group: self.served,
            cache: cache_facts(true, 0, 0, 0, 0),
            total_tokens: 250,
            cost: dec("0.30"),
        };
        assert_eq!(
            PgSmartRollupStore::new(&self.pools)
                .apply_turn(&turn)
                .await
                .unwrap(),
            TurnOutcome::Applied
        );
        event
    }

    /// Records the complete observation of `request`, started at `second`.
    async fn observe(&self, request: Ulid, second: i64) {
        let started = ts_to_micros(at(second));
        let observation = Observation {
            version: Observation::VERSION,
            outcome: Outcome::Complete,
            baseline_equivalent: false,
            reason: None,
            started_at_micros: started,
            available_at_micros: started + 2_000_000,
            selected_digest: Some("selected".to_owned()),
            baseline_digest: Some("baseline".to_owned()),
            usage: Some(ObservedUsage {
                input: 200,
                cache_read: 0,
                cache_write: 0,
                output: 50,
                cache_write_5m: None,
                cache_write_1h: None,
            }),
            baseline_input_tokens: Some(1200),
            cache_plan: Some(CountedCachePlan {
                total_tokens: 1200,
                breakpoints: vec![CountedBreakpoint {
                    fingerprint: "fp-system".to_owned(),
                    ttl_seconds: 300,
                    prefix_tokens: 1000,
                    lookback_fingerprints: vec!["fp-system".to_owned()],
                    content_fingerprint: "content-system".to_owned(),
                    lookback_content_fingerprints: vec!["content-system".to_owned()],
                }],
            }),
        };
        PgAutorouterBaselineStore::new(&self.pools)
            .record_observation(&NewObservation {
                request_id: request,
                scope: SCOPE.to_owned(),
                team: TeamId::new(self.ids.team),
                key: Some(ApiKeyId::new(self.ids.key)),
                router_group: self.router,
                session_hash: SESSION.to_owned(),
                initial_equivalent: false,
                started_at: at(second),
                data: observation.data(),
            })
            .await
            .unwrap();
    }

    fn job(
        &self,
        now: Timestamp,
    ) -> AutorouterBaselinePublish<PgAutorouterBaselineStore, PerTokenPricer, FixedClock> {
        AutorouterBaselinePublish {
            store: PgAutorouterBaselineStore::new(&self.pools),
            pricer: PerTokenPricer,
            clock: FixedClock(now),
        }
    }

    /// Runs the job once, an hour after the requests: every settled turn is there.
    async fn publish(&self) {
        let lease = self.elect().await;
        self.job(at(T + 3_600)).run_once(&lease).await.unwrap();
    }

    async fn savings_of(&self, event: EventId) -> (Option<Decimal>, Option<Decimal>) {
        let row = sqlx::query!(
            "SELECT baseline_cost, saved_spend FROM spend_events WHERE event_id = $1",
            to_uuid(event.ulid()),
        )
        .fetch_one(&self.pool)
        .await
        .unwrap();
        (row.baseline_cost, row.saved_spend)
    }

    /// The key's session row: saved, estimated turns, estimated actual, estimated saved and the
    /// estimated baseline models.
    async fn session_row(&self) -> (Decimal, i32, Decimal, Decimal, Value) {
        let row = sqlx::query!(
            "SELECT saved_cost, estimated_turns, estimated_actual_cost, estimated_saved_cost,
                    estimated_baseline_models
             FROM smart_router_session_rollups WHERE principal_kind = 'api_key'",
        )
        .fetch_one(&self.pool)
        .await
        .unwrap();
        (
            row.saved_cost,
            row.estimated_turns,
            row.estimated_actual_cost,
            row.estimated_saved_cost,
            row.estimated_baseline_models,
        )
    }

    /// The key's daily row: saved, estimated turns, estimated actual and estimated saved.
    async fn daily_row(&self) -> (Decimal, i32, Decimal, Decimal) {
        let row = sqlx::query!(
            "SELECT saved_cost, estimated_turns, estimated_actual_cost, estimated_saved_cost
             FROM smart_router_daily_rollups",
        )
        .fetch_one(&self.pool)
        .await
        .unwrap();
        (
            row.saved_cost,
            row.estimated_turns,
            row.estimated_actual_cost,
            row.estimated_saved_cost,
        )
    }

    /// The comparison's revision, its published revision and whether no claim is pending.
    async fn comparison(&self) -> (i64, i64, bool) {
        let row = sqlx::query!(
            r#"SELECT revision, published_revision, attempted_at IS NULL AS "idle!"
               FROM autorouter_baseline_comparisons WHERE scope = $1"#,
            SCOPE,
        )
        .fetch_one(&self.pool)
        .await
        .unwrap();
        (row.revision, row.published_revision, row.idle)
    }

    /// The stored publication of `request`.
    async fn publication(&self, request: Ulid) -> Value {
        let stored = PgAutorouterBaselineStore::new(&self.pools)
            .observations(SCOPE, 10)
            .await
            .unwrap();
        let text = stored
            .iter()
            .find(|observation| observation.request_id == request)
            .and_then(|observation| observation.publication.clone())
            .unwrap();
        serde_json::from_str(&text).unwrap()
    }
}

#[tokio::test]
async fn late_baseline_corrects_rollups_by_revision_in_one_transaction() {
    let h = harness("baseline_publish_late").await;
    let (a, b) = (Ulid::new(), Ulid::new());
    // A settled with the estimate settlement makes for an uncached turn; B with none (it read the
    // cache, so without its baseline usage it is not estimated).
    let event_a = h.settle_and_fold(a, T, Some(("0.50", "0.18"))).await;
    let event_b = h.settle_and_fold(b, T + 100, None).await;
    assert_eq!(
        h.session_row().await,
        (
            dec("0.18"),
            1,
            dec("0.32"),
            dec("0.18"),
            json!({BASELINE_MODEL: 1})
        )
    );

    // B's observation is first: nothing is known of the cache before it.
    h.observe(b, T + 100).await;
    h.publish().await;
    assert_eq!(h.comparison().await, (1, 1, true));
    assert_eq!(h.publication(b).await["reason"], "history_unavailable");
    assert_eq!(h.savings_of(event_b).await, (None, None));
    assert_eq!(
        h.savings_of(event_a).await,
        (Some(dec("0.50")), Some(dec("0.18")))
    );

    // A's observation arrives late: it started before what was published, so the comparison is
    // replayed from the start under revision 2.
    h.observe(a, T).await;
    assert_eq!(h.comparison().await, (2, 1, true));
    h.publish().await;
    assert_eq!(h.comparison().await, (2, 2, true));
    assert_eq!(h.publication(a).await["reason"], "history_unavailable");
    assert_eq!(h.publication(b).await["reason"], "cache_prefix_available");
    assert_eq!(h.publication(b).await["status"], "estimated");
    // A is not estimated any more, B is: both turns and both rollups move by the difference.
    assert_eq!(h.savings_of(event_a).await, (None, None));
    assert_eq!(
        h.savings_of(event_b).await,
        (Some(dec("0.55")), Some(dec("0.23")))
    );
    assert_eq!(
        h.session_row().await,
        (
            dec("0.23"),
            1,
            dec("0.32"),
            dec("0.23"),
            json!({BASELINE_MODEL: 1})
        )
    );
    assert_eq!(
        h.daily_row().await,
        (dec("0.23"), 1, dec("0.32"), dec("0.23"))
    );
    h.close().await;
}

#[tokio::test]
async fn an_on_time_baseline_publishes_the_estimate_into_the_turn_and_its_rollups() {
    let h = harness("baseline_publish_on_time").await;
    let (a, b) = (Ulid::new(), Ulid::new());
    let event_a = h.settle_and_fold(a, T, None).await;
    let event_b = h.settle_and_fold(b, T + 100, None).await;
    h.observe(a, T).await;
    h.observe(b, T + 100).await;
    h.publish().await;
    assert_eq!(h.comparison().await, (2, 2, true));
    assert_eq!(h.savings_of(event_a).await, (None, None));
    assert_eq!(
        h.savings_of(event_b).await,
        (Some(dec("0.55")), Some(dec("0.23")))
    );
    let b_publication = h.publication(b).await;
    assert_eq!(b_publication["provenance"], "modeled");
    assert_eq!(
        b_publication["usage"],
        json!({"input": 200, "cache_read": 1000, "cache_write_5m": 0, "cache_write_1h": 0, "output": 50})
    );
    assert_eq!(
        h.session_row().await,
        (
            dec("0.23"),
            1,
            dec("0.32"),
            dec("0.23"),
            json!({BASELINE_MODEL: 1})
        )
    );
    assert_eq!(
        h.daily_row().await,
        (dec("0.23"), 1, dec("0.32"), dec("0.23"))
    );
    h.close().await;
}

#[tokio::test]
async fn a_repeated_publication_of_the_same_revision_changes_nothing() {
    let h = harness("baseline_publish_repeat").await;
    let (a, b) = (Ulid::new(), Ulid::new());
    h.settle_and_fold(a, T, None).await;
    let event_b = h.settle_and_fold(b, T + 100, None).await;
    h.observe(a, T).await;
    h.observe(b, T + 100).await;
    h.publish().await;
    let session = h.session_row().await;
    let daily = h.daily_row().await;
    // The same revision published again (as after a lost commit acknowledgement): the replay finds
    // every turn already at its estimate and moves nothing.
    sqlx::query!(
        "UPDATE autorouter_baseline_comparisons SET published_revision = 0, history = NULL
         WHERE scope = $1",
        SCOPE,
    )
    .execute(&h.pool)
    .await
    .unwrap();
    let lease = h.elect().await;
    let store = PgAutorouterBaselineStore::new(&h.pools);
    assert_eq!(
        store
            .project(
                &lease,
                SCOPE,
                &PerTokenPricer,
                at(T + 3_600),
                SETTLED_TURN_GRACE
            )
            .await
            .unwrap(),
        ProjectOutcome::Published { changed: 0 }
    );
    assert_eq!(
        store
            .project(
                &lease,
                SCOPE,
                &PerTokenPricer,
                at(T + 3_600),
                SETTLED_TURN_GRACE
            )
            .await
            .unwrap(),
        ProjectOutcome::Unchanged,
        "a published revision is not projected again"
    );
    assert_eq!(h.session_row().await, session);
    assert_eq!(h.daily_row().await, daily);
    assert_eq!(
        h.savings_of(event_b).await,
        (Some(dec("0.55")), Some(dec("0.23")))
    );
    h.close().await;
}

#[tokio::test]
async fn a_turn_without_a_baseline_estimate_keeps_saved_spend_null_not_zero() {
    let h = harness("baseline_publish_unknown").await;
    let b = Ulid::new();
    let event_b = h.settle_and_fold(b, T + 100, None).await;
    h.observe(b, T + 100).await;
    h.publish().await;
    assert_eq!(h.publication(b).await["status"], "unknown");
    assert_eq!(h.savings_of(event_b).await, (None, None));
    assert_eq!(
        h.session_row().await,
        (Decimal::ZERO, 0, Decimal::ZERO, Decimal::ZERO, json!({}))
    );
    let session = PgSmartInsightRepo::new(&h.pools)
        .session(RollupPrincipal::Key(ApiKeyId::new(h.ids.key)), SESSION)
        .await
        .unwrap()
        .unwrap();
    let shown = session_json(SESSION, &session);
    assert_eq!(shown["saved_spend"], Value::Null, "{shown}");
    assert_eq!(shown["savings_estimated_turns"], 0);
    h.close().await;
}

#[tokio::test]
async fn a_published_estimate_reaches_the_session_and_benchmark_views() {
    let h = harness("baseline_publish_views").await;
    let (a, b) = (Ulid::new(), Ulid::new());
    h.settle_and_fold(a, T, None).await;
    h.settle_and_fold(b, T + 100, None).await;
    h.observe(a, T).await;
    h.observe(b, T + 100).await;
    h.publish().await;
    let repo = PgSmartInsightRepo::new(&h.pools);
    let session = repo
        .session(RollupPrincipal::Key(ApiKeyId::new(h.ids.key)), SESSION)
        .await
        .unwrap()
        .unwrap();
    let shown = session_json(SESSION, &session);
    assert_eq!(shown["savings_estimated_turns"], 1, "{shown}");
    assert_eq!(shown_decimal(&shown["saved_spend"]), dec("0.23"), "{shown}");
    let day = at(T).to_zoned(jiff::tz::TimeZone::UTC).date();
    let groups = repo
        .benchmarks(
            h.profile,
            &BenchmarkWindow {
                start: day,
                end: day,
                key: None,
                user: None,
            },
        )
        .await
        .unwrap();
    let shown = benchmark_json(&groups[0]);
    assert_eq!(shown["savings_estimated_turns"], 1, "{shown}");
    assert_eq!(shown_decimal(&shown["saved_spend"]), dec("0.23"), "{shown}");
    assert_eq!(
        shown_decimal(&shown["savings_estimated_saved_spend"]),
        dec("0.23"),
        "{shown}"
    );
    h.close().await;
}

#[tokio::test]
async fn an_unsettled_request_keeps_the_comparison_pending_until_the_grace_passes() {
    let h = harness("baseline_publish_pending").await;
    let b = Ulid::new();
    h.observe(b, T + 100).await;
    let lease = h.elect().await;
    let store = PgAutorouterBaselineStore::new(&h.pools);
    let soon = at(T + 160);
    assert_eq!(
        store
            .project(&lease, SCOPE, &PerTokenPricer, soon, SETTLED_TURN_GRACE)
            .await
            .unwrap(),
        ProjectOutcome::Pending
    );
    assert_eq!(
        h.comparison().await.1,
        0,
        "nothing is published while waiting"
    );
    let late = soon
        .checked_add(SignedDuration::try_from(SETTLED_TURN_GRACE).unwrap())
        .unwrap();
    assert_eq!(
        store
            .project(&lease, SCOPE, &PerTokenPricer, late, SETTLED_TURN_GRACE)
            .await
            .unwrap(),
        ProjectOutcome::Published { changed: 0 }
    );
    assert_eq!(h.publication(b).await["reason"], "no_settled_turn");
    h.close().await;
}

#[tokio::test]
async fn claiming_takes_a_dirty_comparison_once_per_retry_window() {
    let h = harness("baseline_publish_claim").await;
    h.observe(Ulid::new(), T).await;
    let lease = h.elect().await;
    let store = PgAutorouterBaselineStore::new(&h.pools);
    let retry = Duration::from_secs(30);
    assert_eq!(
        store.claim_dirty(&lease, 32, retry).await.unwrap(),
        vec![SCOPE.to_owned()]
    );
    assert!(
        store
            .claim_dirty(&lease, 32, retry)
            .await
            .unwrap()
            .is_empty(),
        "a claimed comparison waits for the retry window"
    );
    assert_eq!(
        store.claim_dirty(&lease, 32, Duration::ZERO).await.unwrap(),
        vec![SCOPE.to_owned()],
        "past the window it is claimed again"
    );
    h.close().await;
}

/// A publication store that answers the claim and then each projection as the test scripts, and
/// records what the job asked: the claim's limit and retry window, and each projection's scope,
/// instant and grace.
struct ScriptedStore {
    claim: Mutex<Option<Result<Vec<String>, BaselineStoreError>>>,
    projections: Mutex<VecDeque<Result<ProjectOutcome, BaselineStoreError>>>,
    claimed_with: Mutex<Vec<(u32, Duration)>>,
    projected: Mutex<Vec<(String, Timestamp, Duration)>>,
}

impl ScriptedStore {
    fn new(
        claim: Result<Vec<String>, BaselineStoreError>,
        projections: Vec<Result<ProjectOutcome, BaselineStoreError>>,
    ) -> ScriptedStore {
        ScriptedStore {
            claim: Mutex::new(Some(claim)),
            projections: Mutex::new(projections.into()),
            claimed_with: Mutex::new(Vec::new()),
            projected: Mutex::new(Vec::new()),
        }
    }
}

impl BaselinePublicationStore for ScriptedStore {
    async fn claim_dirty(
        &self,
        _lease: &LeaderLease,
        limit: u32,
        retry_after: Duration,
    ) -> Result<Vec<String>, BaselineStoreError> {
        self.claimed_with
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((limit, retry_after));
        self.claim
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
            .expect("the job claims once per run")
    }

    async fn project(
        &self,
        _lease: &LeaderLease,
        scope: &str,
        _pricer: &dyn BaselinePricer,
        now: Timestamp,
        pending_grace: Duration,
    ) -> Result<ProjectOutcome, BaselineStoreError> {
        self.projected
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((scope.to_owned(), now, pending_grace));
        self.projections
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pop_front()
            .expect("a projection is scripted for every claimed scope")
    }
}

impl ScriptedStore {
    fn projected_scopes(&self) -> Vec<String> {
        self.projected
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .map(|(scope, _, _)| scope.clone())
            .collect()
    }
}

fn scripted_lease() -> LeaderLease {
    LeaderLease {
        job: JOB,
        epoch: LeaderEpoch(1),
        instance: InstanceId::new(Ulid::new()),
        last_started: None,
    }
}

/// One run of the job over `store` at the instant `T`.
async fn run_scripted(store: ScriptedStore) -> (Result<(), JobError>, ScriptedStore) {
    let job = AutorouterBaselinePublish {
        store,
        pricer: PerTokenPricer,
        clock: FixedClock(at(T)),
    };
    let outcome = job.run_once(&scripted_lease()).await;
    (outcome, job.store)
}

fn scopes(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| (*name).to_owned()).collect()
}

fn fenced() -> BaselineStoreError {
    BaselineStoreError::Fenced {
        mine: LeaderEpoch(1),
        current: LeaderEpoch(2),
    }
}

#[tokio::test]
async fn a_fenced_claim_ends_the_run_as_fenced_and_projects_nothing() {
    let (outcome, store) = run_scripted(ScriptedStore::new(Err(fenced()), Vec::new())).await;
    assert_eq!(
        outcome,
        Err(JobError::Fenced {
            mine: LeaderEpoch(1),
            current: LeaderEpoch(2)
        }),
        "a deposed leader gives the lease up, it is not a job failure"
    );
    assert_eq!(
        *store.claimed_with.lock().unwrap(),
        [(PUBLISH_BATCH, PUBLISH_RETRY_AFTER)],
        "the claim takes one batch and leaves a claimed comparison alone for the retry window"
    );
    assert!(store.projected_scopes().is_empty());
}

#[tokio::test]
async fn a_failed_claim_is_a_publish_failure_of_the_run() {
    let (outcome, store) = run_scripted(ScriptedStore::new(
        Err(BaselineStoreError::Db("connection reset".to_owned())),
        Vec::new(),
    ))
    .await;
    assert_eq!(
        outcome,
        Err(JobError::Job(
            "autorouter_baseline_publish_failed: autorouter baseline storage failed: connection reset"
                .to_owned()
        ))
    );
    assert!(store.projected_scopes().is_empty());
}

#[tokio::test]
async fn pending_unchanged_and_published_scopes_end_the_run_ok_at_the_clocks_instant() {
    let (outcome, store) = run_scripted(ScriptedStore::new(
        Ok(scopes(&["waiting", "done-before", "fresh"])),
        vec![
            Ok(ProjectOutcome::Pending),
            Ok(ProjectOutcome::Unchanged),
            Ok(ProjectOutcome::Published { changed: 2 }),
        ],
    ))
    .await;
    assert_eq!(
        outcome,
        Ok(()),
        "a comparison still waiting is not a failure"
    );
    let projected = store.projected.lock().unwrap().clone();
    assert_eq!(
        projected,
        [
            ("waiting".to_owned(), at(T), SETTLED_TURN_GRACE),
            ("done-before".to_owned(), at(T), SETTLED_TURN_GRACE),
            ("fresh".to_owned(), at(T), SETTLED_TURN_GRACE),
        ],
        "every claimed scope is projected at the clock's instant with the settled-turn grace"
    );
}

#[tokio::test]
async fn a_fenced_projection_stops_the_run_before_the_next_scope() {
    let (outcome, store) = run_scripted(ScriptedStore::new(
        Ok(scopes(&["first", "second", "third"])),
        vec![Ok(ProjectOutcome::Unchanged), Err(fenced())],
    ))
    .await;
    assert_eq!(
        outcome,
        Err(JobError::Fenced {
            mine: LeaderEpoch(1),
            current: LeaderEpoch(2)
        })
    );
    assert_eq!(
        store.projected_scopes(),
        scopes(&["first", "second"]),
        "nothing is projected under a lease a newer leader holds"
    );
}

#[tokio::test]
async fn a_failed_projection_does_not_stop_the_others_and_the_run_names_every_failed_scope() {
    let (outcome, store) = run_scripted(ScriptedStore::new(
        Ok(scopes(&["broken", "fine", "unreadable"])),
        vec![
            Err(BaselineStoreError::Db("deadlock".to_owned())),
            Ok(ProjectOutcome::Published { changed: 1 }),
            Err(BaselineStoreError::Corrupt("history".to_owned())),
        ],
    ))
    .await;
    assert_eq!(
        store.projected_scopes(),
        scopes(&["broken", "fine", "unreadable"]),
        "every claimed comparison is tried even when an earlier one fails"
    );
    assert_eq!(
        outcome,
        Err(JobError::Job(
            "autorouter_baseline_publish_failed: broken: autorouter baseline storage failed: deadlock; \
             unreadable: stored autorouter baseline data is unreadable: history"
                .to_owned()
        ))
    );
}
