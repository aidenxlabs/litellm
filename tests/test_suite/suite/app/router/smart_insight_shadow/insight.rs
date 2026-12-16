//! The router profile reads beside the profile itself (design §8.24.4, §8.24.7): the adaptive
//! state, the caller's own session summary, the benchmarks of a profile and the capability
//! allowances, over in-memory stores the cases fill by hand.

use std::sync::{Arc, Mutex, PoisonError};

use litellm_app::admin::failure::AdminFailure;
use litellm_app::license::LicenseHandle;
use litellm_app::router::smart::adaptive::AdaptiveAccumulator;
use litellm_app::router::smart::insight::{
    AvailabilityQuery, BenchmarkQuery, GATED_CAPABILITIES, RouterProfileInsight, benchmark_json,
    session_json,
};
use litellm_domain::authz::{AuthMethod, Caller, Role, RoleGrant, RoleScope, Subject};
use litellm_domain::ids::{ApiKeyId, OrgId, RouterProfileId, UserId};
use litellm_domain::smart_routing::adaptive::request_type::RequestType;
use litellm_domain::smart_routing::rollup::bounded_session_id;
use litellm_ports::adaptive::{
    AdaptiveStore, AdaptiveStoreError, CellDelta, FlushReport, SessionTotals, SessionWrite,
    StoredCell,
};
use litellm_ports::router_profiles::{ProfileRow, RouterProfileStoreError};
use litellm_ports::smart_insight::{
    BenchmarkWindow, GroupBenchmark, InsightStoreError, RollupPrincipal, SessionRollup,
    SmartBenchmarkRepo, SmartInsightRepo,
};
use litellm_ports::tenancy::Actor;
use rust_decimal::Decimal;
use serde_json::{Value, json};
use ulid::Ulid;

use super::support::{
    Profiles, actor, adaptive_config, complexity_config, complexity_json, member, org_admin,
    platform_admin, profile_row,
};
use crate::support::bounded;

/// A money or ratio field of an answer as a number, whatever its JSON form.
fn decimal(value: &Value) -> Decimal {
    match value {
        Value::String(text) => text.parse().unwrap(),
        Value::Number(number) => Decimal::try_from(number.as_f64().unwrap()).unwrap(),
        other => panic!("not a number: {other}"),
    }
}

#[derive(Clone, Default)]
struct Adaptive {
    cells: Vec<StoredCell>,
    totals: Vec<SessionTotals>,
    failing: bool,
}

impl AdaptiveStore for Adaptive {
    async fn flush_cells(&self, _: &[CellDelta]) -> Result<FlushReport, AdaptiveStoreError> {
        Ok(FlushReport::default())
    }

    async fn cells(&self, _: RouterProfileId) -> Result<Vec<StoredCell>, AdaptiveStoreError> {
        if self.failing {
            return Err(AdaptiveStoreError::Db("down".to_owned()));
        }
        Ok(self.cells.clone())
    }

    async fn session_totals(
        &self,
        _: RouterProfileId,
    ) -> Result<Vec<SessionTotals>, AdaptiveStoreError> {
        Ok(self.totals.clone())
    }

    async fn record_session(&self, _: &SessionWrite) -> Result<bool, AdaptiveStoreError> {
        Ok(true)
    }
}

#[derive(Default)]
struct RollupState {
    session: Option<SessionRollup>,
    groups: Vec<GroupBenchmark>,
    failing: bool,
    asked: Vec<(RollupPrincipal, String)>,
    windows: Vec<BenchmarkWindow>,
}

#[derive(Clone, Default)]
struct Rollups(Arc<Mutex<RollupState>>);

impl Rollups {
    fn state(&self) -> std::sync::MutexGuard<'_, RollupState> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl SmartInsightRepo for Rollups {
    async fn session(
        &self,
        principal: RollupPrincipal,
        session_hash: &str,
    ) -> Result<Option<SessionRollup>, InsightStoreError> {
        let mut state = self.state();
        state.asked.push((principal, session_hash.to_owned()));
        if state.failing {
            return Err(InsightStoreError::Db("down".to_owned()));
        }
        Ok(state.session.clone())
    }
}

impl SmartBenchmarkRepo for Rollups {
    async fn benchmarks(
        &self,
        _: RouterProfileId,
        window: &BenchmarkWindow,
    ) -> Result<Vec<GroupBenchmark>, InsightStoreError> {
        let mut state = self.state();
        state.windows.push(*window);
        if state.failing {
            return Err(InsightStoreError::Corrupt("bad row".to_owned()));
        }
        Ok(state.groups.clone())
    }
}

type Insight = RouterProfileInsight<Profiles, Adaptive, Rollups>;

fn insight(profiles: &Profiles, adaptive: Adaptive, rollups: &Rollups) -> Insight {
    RouterProfileInsight::new(
        profiles.clone(),
        adaptive,
        rollups.clone(),
        Arc::new(AdaptiveAccumulator::default()),
        LicenseHandle::new().0,
    )
}

fn rollup(turns: u64, estimated_turns: u64, cost: i64, saved: i64) -> SessionRollup {
    SessionRollup {
        router: "auto".to_owned(),
        router_type: "complexity".to_owned(),
        turns,
        last_model: "fast".to_owned(),
        cost: Decimal::new(cost, 2),
        saved_cost: Decimal::new(saved, 2),
        estimated_turns,
        estimated_actual_cost: Decimal::new(cost, 2),
        estimated_saved_cost: Decimal::new(saved, 2),
        baseline_models: json!({"strong": 1}),
    }
}

fn group(turns: u64, cost: i64, saved: i64) -> GroupBenchmark {
    GroupBenchmark {
        router: "auto".to_owned(),
        router_type: "complexity".to_owned(),
        turns,
        total_tokens: 900,
        token_recorded_turns: 3,
        cost: Decimal::new(cost, 2),
        saved_cost: Decimal::new(saved, 2),
        estimated_turns: 0,
        estimated_actual_cost: Decimal::ZERO,
        estimated_saved_cost: Decimal::ZERO,
        classifier_cost: Decimal::new(1, 2),
        classifier_cost_recorded_turns: 2,
        sessions: 2,
        session_turns: 5,
        session_seconds: 30.0,
        session_tokens: 1000,
        unordered_turns: 0,
        covered_turns: 4,
        cache_hits: 1,
        same_turns: 0,
        same_hits: 0,
        first_visit_turns: 2,
        first_visit_hits: 1,
        return_turns: 2,
        return_hits: 0,
        return_expired_misses: 1,
        return_within_ttl_misses: 1,
        ttl_5m_turns: 3,
        ttl_1h_turns: 1,
        tier_turns: json!({"SIMPLE": 3}),
    }
}

fn key_caller(key: ApiKeyId) -> Actor {
    Actor {
        subject: Subject {
            caller: Caller::Key {
                key,
                owner_user: None,
                scopes: Default::default(),
                jwt_subject: None,
            },
            grants: Vec::new(),
        },
        audit_id: key.to_string(),
    }
}

fn external_caller(user: Option<UserId>) -> Actor {
    Actor {
        subject: Subject {
            caller: Caller::External {
                user,
                method: AuthMethod::VirtualKey,
                scopes: Default::default(),
            },
            grants: Vec::new(),
        },
        audit_id: "external".to_owned(),
    }
}

fn master_caller() -> Actor {
    Actor {
        subject: Subject {
            caller: Caller::MasterKey,
            grants: Vec::new(),
        },
        audit_id: "master".to_owned(),
    }
}

#[test]
fn a_session_with_routed_turns_and_no_saving_or_estimate_shows_its_savings_as_unknown() {
    let mut row = rollup(3, 0, 120, 0);
    row.baseline_models = json!({"strong": 2, "deep": 1});

    let shown = session_json("s-1", &row);

    assert_eq!(shown["session_id"], "s-1");
    assert_eq!(shown["turns"], 3);
    assert_eq!(decimal(&shown["spend"]), Decimal::new(120, 2));
    assert_eq!(shown["saved_spend"], Value::Null, "{shown}");
    assert_eq!(shown["baseline_spend"], Value::Null, "{shown}");
    assert_eq!(shown["savings_estimated_baseline_spend"], Value::Null);
    assert_eq!(
        shown["baseline_model"],
        Value::Null,
        "two baselines name no single model"
    );
    assert_eq!(shown["baseline_models"], json!({"strong": 2, "deep": 1}));
}

#[test]
fn a_session_with_a_saving_shows_the_baseline_as_spend_plus_saving_and_its_one_baseline_model() {
    let shown = session_json("s-2", &rollup(2, 1, 100, 50));

    assert_eq!(decimal(&shown["saved_spend"]), Decimal::new(50, 2));
    assert_eq!(decimal(&shown["baseline_spend"]), Decimal::new(150, 2));
    assert_eq!(
        decimal(&shown["savings_estimated_baseline_spend"]),
        Decimal::new(150, 2)
    );
    assert_eq!(shown["baseline_model"], "strong");
    assert_eq!(shown["savings_estimated_turns"], 1);
}

#[test]
fn a_benchmark_shows_percentages_and_averages_and_unknown_where_there_is_nothing_to_divide() {
    let shown = benchmark_json(&group(4, 300, 100));

    assert_eq!(decimal(&shown["saved_percent"]), Decimal::from(25));
    assert_eq!(decimal(&shown["baseline_spend"]), Decimal::from(4));
    assert_eq!(
        shown["classifier_spend_complete"], false,
        "2 of 4 turns priced"
    );
    assert_eq!(decimal(&shown["avg_tokens_per_turn"]), Decimal::from(300));
    assert_eq!(
        decimal(&shown["avg_turns_per_session"]),
        Decimal::new(25, 1)
    );
    assert_eq!(decimal(&shown["avg_session_seconds"]), Decimal::from(15));
    assert_eq!(decimal(&shown["cache"]["hit_percent"]), Decimal::from(25));
    assert_eq!(shown["cache"]["same_model_hit_percent"], Value::Null);
    assert_eq!(
        decimal(&shown["cache"]["first_visit_hit_percent"]),
        Decimal::from(50)
    );
    assert_eq!(
        decimal(&shown["cache"]["return_hit_percent"]),
        Decimal::ZERO
    );
    assert_eq!(shown["tier_turns"], json!({"SIMPLE": 3}));

    let mut idle = group(0, 0, 0);
    idle.token_recorded_turns = 0;
    idle.sessions = 0;
    let idle = benchmark_json(&idle);
    assert_eq!(
        idle["saved_percent"],
        Value::Null,
        "a zero baseline has no share"
    );
    assert_eq!(decimal(&idle["baseline_spend"]), Decimal::ZERO);
    assert_eq!(idle["classifier_spend_complete"], true);
    assert_eq!(idle["avg_tokens_per_turn"], Value::Null);
    assert_eq!(idle["avg_turns_per_session"], Value::Null);
    assert_eq!(idle["avg_session_seconds"], Value::Null);
}

#[tokio::test]
async fn the_adaptive_state_lists_cells_session_counters_and_the_instance_counters() {
    bounded(async {
        let row = profile_row(None, "adaptive", adaptive_config());
        let id = row.id;
        let profiles = Profiles::with(vec![row]);
        let adaptive = Adaptive {
            cells: vec![StoredCell {
                request_type: RequestType::CodeGeneration,
                model: "strong".to_owned(),
                alpha_delta: 2.0,
                beta_delta: 1.0,
                total_samples: 3,
            }],
            totals: vec![SessionTotals {
                model: "strong".to_owned(),
                sessions: 4,
                misalignment: 1,
                stagnation: 2,
                disengagement: 3,
                satisfaction: 5,
                failure: 6,
                loops: 7,
                exhaustion: 8,
            }],
            failing: false,
        };
        let insight = insight(&profiles, adaptive, &Rollups::default());

        let state = insight.adaptive_state(&platform_admin(), id).await.unwrap();

        assert_eq!(state["profile_id"], json!(id));
        assert_eq!(state["name"], "adaptive");
        assert_eq!(state["cells"][0]["request_type"], "code_generation");
        assert_eq!(state["cells"][0]["total_samples"], 3);
        let session = &state["sessions"][0];
        assert_eq!(session["model"], "strong");
        for (field, count) in [
            ("sessions", 4),
            ("misalignment", 1),
            ("stagnation", 2),
            ("disengagement", 3),
            ("satisfaction", 5),
            ("failure", 6),
            ("loops", 7),
            ("exhaustion", 8),
        ] {
            assert_eq!(session[field], count, "{field}");
        }
        assert_eq!(state["instance"]["pending_updates"], 0);
        assert_eq!(state["instance"]["dropped_pending_full"], 0);
    })
    .await;
}

#[tokio::test]
async fn a_profile_of_another_kind_or_out_of_sight_or_unreadable_has_no_adaptive_state() {
    bounded(async {
        let org = OrgId::new(Ulid::new());
        let complexity = profile_row(None, "complexity", complexity_config(json!({})));
        let private = profile_row(Some(org), "private", adaptive_config());
        let ids = (complexity.id, private.id);
        let profiles = Profiles::with(vec![complexity, private]);
        let broken = Adaptive {
            failing: true,
            ..Adaptive::default()
        };
        let insight = insight(&profiles, broken, &Rollups::default());

        assert_eq!(
            insight.adaptive_state(&platform_admin(), ids.0).await,
            Err(AdminFailure::NotFound)
        );
        let stranger = org_admin(OrgId::new(Ulid::new()));
        assert_eq!(
            insight.adaptive_state(&stranger, ids.1).await,
            Err(AdminFailure::NotFound)
        );
        assert_eq!(
            insight.adaptive_state(&platform_admin(), ids.1).await,
            Err(AdminFailure::Persistence),
            "a failing adaptive store is a storage failure"
        );
        profiles.fail("get", RouterProfileStoreError::Db("down".to_owned()));
        assert_eq!(
            insight.adaptive_state(&platform_admin(), ids.1).await,
            Err(AdminFailure::Persistence)
        );
    })
    .await;
}

#[tokio::test]
async fn the_adaptive_states_scan_past_a_full_page_of_other_kinds_and_stop_at_the_limit() {
    bounded(async {
        // The 200 profiles of another kind fill the first page: their ids sort before the others.
        let with_id = |time: u64, n: u128, mut row: ProfileRow| {
            row.id = RouterProfileId::new(Ulid::from_parts(time, n));
            row
        };
        let mut rows: Vec<ProfileRow> = (0..200u128)
            .map(|n| {
                let config = complexity_config(json!({}));
                with_id(1, n, profile_row(None, &format!("complexity-{n}"), config))
            })
            .collect();
        let adaptive: Vec<ProfileRow> = (0..3u128)
            .map(|n| {
                with_id(
                    2,
                    n,
                    profile_row(None, &format!("adaptive-{n}"), adaptive_config()),
                )
            })
            .collect();
        let wanted: Vec<RouterProfileId> = adaptive.iter().map(|row| row.id).collect();
        rows.extend(adaptive);
        let profiles = Profiles::with(rows);
        let insight = insight(&profiles, Adaptive::default(), &Rollups::default());

        let states = insight
            .adaptive_states(&platform_admin(), None, 2)
            .await
            .unwrap();

        let ids: Vec<RouterProfileId> = states.iter().map(|(id, _)| *id).collect();
        assert_eq!(ids, wanted[..2].to_vec());
        assert_eq!(
            profiles.list_calls(),
            2,
            "a full page is followed by the next one"
        );
    })
    .await;
}

#[tokio::test]
async fn the_adaptive_states_refuse_a_caller_without_a_role_and_report_a_failing_store() {
    bounded(async {
        let profiles = Profiles::with(vec![profile_row(None, "a", adaptive_config())]);
        let insight = insight(&profiles, Adaptive::default(), &Rollups::default());

        assert_eq!(
            insight.adaptive_states(&member(), None, 10).await,
            Err(AdminFailure::Forbidden)
        );
        let org = OrgId::new(Ulid::new());
        assert_eq!(
            insight.adaptive_states(&org_admin(org), None, 10).await,
            Ok(Vec::new()),
            "the store lists no profile of the organization"
        );
        profiles.fail("list", RouterProfileStoreError::Corrupt("bad".to_owned()));
        assert_eq!(
            insight.adaptive_states(&platform_admin(), None, 10).await,
            Err(AdminFailure::Persistence)
        );
    })
    .await;
}

#[tokio::test]
async fn a_session_is_read_under_the_callers_key_or_user_and_never_without_an_identity() {
    bounded(async {
        let rollups = Rollups::default();
        rollups.state().session = Some(rollup(2, 1, 100, 50));
        let insight = insight(&Profiles::default(), Adaptive::default(), &rollups);
        let key = ApiKeyId::new(Ulid::new());
        let user = UserId::new(Ulid::new());
        let long = "s".repeat(300);

        let by_key = insight.session(&key_caller(key), &long).await.unwrap();
        let by_user = insight
            .session(&external_caller(Some(user)), "s-user")
            .await
            .unwrap();

        assert_eq!(by_key["session_id"], json!(long));
        assert_eq!(by_user["turns"], 2);
        assert_eq!(
            rollups.state().asked.clone(),
            vec![
                (RollupPrincipal::Key(key), bounded_session_id(&long)),
                (RollupPrincipal::User(user), "s-user".to_owned()),
            ]
        );
        assert_eq!(
            insight.session(&master_caller(), "s").await,
            Err(AdminFailure::NotFound)
        );
        assert_eq!(
            insight.session(&external_caller(None), "s").await,
            Err(AdminFailure::NotFound)
        );
        assert_eq!(rollups.state().asked.len(), 2, "no identity, no read");
    })
    .await;
}

#[tokio::test]
async fn a_blank_unflushed_or_unreadable_session_is_refused() {
    bounded(async {
        let rollups = Rollups::default();
        let insight = insight(&Profiles::default(), Adaptive::default(), &rollups);
        let caller = key_caller(ApiKeyId::new(Ulid::new()));

        match insight.session(&caller, "  ").await {
            Err(AdminFailure::Validation { fields }) => {
                assert_eq!(fields[0].path, "session_id");
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(
            insight.session(&caller, "s").await,
            Err(AdminFailure::NotFound)
        );
        rollups.state().failing = true;
        assert_eq!(
            insight.session(&caller, "s").await,
            Err(AdminFailure::Persistence)
        );
    })
    .await;
}

#[tokio::test]
async fn benchmarks_cover_the_last_thirty_days_by_default_and_reject_a_reversed_window() {
    bounded(async {
        let row = profile_row(None, "auto", complexity_config(json!({})));
        let id = row.id;
        let profiles = Profiles::with(vec![row]);
        let rollups = Rollups::default();
        rollups.state().groups = vec![group(4, 300, 100)];
        let insight = insight(&profiles, Adaptive::default(), &rollups);
        let all = BenchmarkQuery {
            start: None,
            end: None,
            key: None,
            user: None,
        };

        let shown = insight
            .benchmarks(&platform_admin(), id, all)
            .await
            .unwrap();

        let window = rollups.state().windows[0];
        assert_eq!(
            window.start,
            window.end.checked_sub(jiff::Span::new().days(29)).unwrap()
        );
        assert_eq!(shown["start_date"], window.start.to_string());
        assert_eq!(shown["end_date"], window.end.to_string());
        assert_eq!(shown["routers"][0]["router"], "auto");

        let reversed = BenchmarkQuery {
            start: Some(jiff::civil::date(2026, 3, 2)),
            end: Some(jiff::civil::date(2026, 3, 1)),
            ..all
        };
        match insight.benchmarks(&platform_admin(), id, reversed).await {
            Err(AdminFailure::Validation { fields }) => {
                assert_eq!(fields[0].path, "end_date");
                assert_eq!(fields[0].reason, "must not be before start_date");
            }
            other => panic!("{other:?}"),
        }
        let unbounded = BenchmarkQuery {
            end: Some(jiff::civil::Date::MIN),
            ..all
        };
        match insight.benchmarks(&platform_admin(), id, unbounded).await {
            Err(AdminFailure::Validation { fields }) => {
                assert_eq!(fields[0].reason, "out of range");
            }
            other => panic!("{other:?}"),
        }
    })
    .await;
}

#[tokio::test]
async fn benchmarks_of_a_profile_out_of_sight_are_not_found_and_a_failing_store_is_persistence() {
    bounded(async {
        let org = OrgId::new(Ulid::new());
        let row = profile_row(Some(org), "auto", complexity_config(json!({})));
        let id = row.id;
        let rollups = Rollups::default();
        let insight = insight(&Profiles::with(vec![row]), Adaptive::default(), &rollups);
        let all = BenchmarkQuery {
            start: None,
            end: None,
            key: None,
            user: None,
        };

        assert_eq!(
            insight
                .benchmarks(&org_admin(OrgId::new(Ulid::new())), id, all)
                .await,
            Err(AdminFailure::NotFound)
        );
        rollups.state().failing = true;
        assert_eq!(
            insight.benchmarks(&org_admin(org), id, all).await,
            Err(AdminFailure::Persistence)
        );
    })
    .await;
}

/// Design §8.24.7: benchmarks fold the sessions of every key and user of the router; only a caller
/// who may read the profile (platform viewer, or the organization's viewer and above) sees them. A
/// caller without such a role (a member of the organization, a key, an external user) learns
/// nothing, not even that the profile exists, and the rollups are never read for it; the reader
/// who may sees router-level figures, never a session or the principal it belongs to.
#[tokio::test]
async fn benchmarks_do_not_expose_other_principals_sessions_to_a_non_admin() {
    bounded(async {
        let org = OrgId::new(Ulid::new());
        let row = profile_row(Some(org), "auto", complexity_config(json!({})));
        let id = row.id;
        let rollups = Rollups::default();
        rollups.state().groups = vec![group(4, 300, 100)];
        let insight = insight(&Profiles::with(vec![row]), Adaptive::default(), &rollups);
        let all = BenchmarkQuery {
            start: None,
            end: None,
            key: None,
            user: None,
        };
        let org_member = actor(vec![RoleGrant {
            role: Role::Member,
            scope: RoleScope::Org(org),
        }]);
        let non_admins = [
            ("member of the organization", org_member),
            ("caller without a role", member()),
            ("key", key_caller(ApiKeyId::new(Ulid::new()))),
            (
                "external user",
                external_caller(Some(UserId::new(Ulid::new()))),
            ),
        ];

        for (who, caller) in &non_admins {
            assert_eq!(
                insight.benchmarks(caller, id, all).await,
                Err(AdminFailure::NotFound),
                "{who}"
            );
            let own_key = BenchmarkQuery {
                key: Some(ApiKeyId::new(Ulid::new())),
                ..all
            };
            assert_eq!(
                insight.benchmarks(caller, id, own_key).await,
                Err(AdminFailure::NotFound),
                "{who}: a key filter does not open the benchmarks"
            );
        }
        assert!(
            rollups.state().windows.is_empty(),
            "no rollup was read for a non-admin"
        );

        let shown = insight.benchmarks(&org_admin(org), id, all).await.unwrap();
        let router = shown["routers"][0].as_object().unwrap();
        assert_eq!(router["sessions"], 2, "sessions are a count");
        for field in [
            "session_id",
            "session_hash",
            "api_key_id",
            "user_id",
            "principal_id",
        ] {
            assert!(!router.contains_key(field), "{field} in {router:?}");
        }
        assert_eq!(rollups.state().windows.len(), 1);
    })
    .await;
}

#[tokio::test]
async fn availability_counts_the_saved_profiles_capabilities_as_held_by_it() {
    bounded(async {
        let org = OrgId::new(Ulid::new());
        let row = profile_row(
            Some(org),
            "auto",
            complexity_config(json!({"classifier_type": "heuristic_v2"})),
        );
        let id = row.id;
        let profiles = Profiles::with(vec![row]);
        profiles.set_usage("heuristic_v2", 1);
        let insight = insight(&profiles, Adaptive::default(), &Rollups::default());

        let shown = insight
            .availability(
                &org_admin(org),
                AvailabilityQuery {
                    org: None,
                    profile: Some(id),
                    config: Some(complexity_json(json!({"classifier_type": "heuristic_v2"}))),
                },
            )
            .await
            .unwrap();

        let allowances = shown["allowances"].as_array().unwrap();
        assert_eq!(allowances.len(), GATED_CAPABILITIES.len());
        assert_eq!(allowances[0]["key"], "heuristic_v2");
        assert_eq!(allowances[0]["used_by_this_router"], true);
        assert_eq!(allowances[0]["available"], true);
        assert_eq!(
            allowances[0]["remaining"], 0,
            "unlicensed: no allowance is left"
        );
        assert_eq!(shown["error"], Value::Null);
    })
    .await;
}

#[tokio::test]
async fn availability_names_the_first_capability_a_new_configuration_cannot_have() {
    bounded(async {
        let org = OrgId::new(Ulid::new());
        let insight = insight(
            &Profiles::default(),
            Adaptive::default(),
            &Rollups::default(),
        );

        let shown = insight
            .availability(
                &org_admin(org),
                AvailabilityQuery {
                    org: Some(org),
                    profile: None,
                    config: Some(complexity_json(json!({"classifier_type": "heuristic_v2"}))),
                },
            )
            .await
            .unwrap();

        assert_eq!(shown["allowances"][0]["available"], false);
        assert_eq!(shown["allowances"][0]["used_by_this_router"], false);
        let error = shown["error"].as_str().unwrap();
        assert!(
            error.starts_with("heuristic_v2 has no available allowance"),
            "{error}"
        );
    })
    .await;
}

#[tokio::test]
async fn availability_refuses_a_non_writer_a_missing_profile_and_a_malformed_configuration() {
    bounded(async {
        let org = OrgId::new(Ulid::new());
        let profiles = Profiles::default();
        let insight = insight(&profiles, Adaptive::default(), &Rollups::default());
        let query = |profile, config| AvailabilityQuery {
            org: Some(org),
            profile,
            config,
        };

        assert_eq!(
            insight.availability(&member(), query(None, None)).await,
            Err(AdminFailure::Forbidden)
        );
        assert_eq!(
            insight
                .availability(
                    &org_admin(org),
                    query(Some(RouterProfileId::new(Ulid::new())), None)
                )
                .await,
            Err(AdminFailure::NotFound)
        );
        assert!(matches!(
            insight
                .availability(&org_admin(org), query(None, Some(json!({"tiers": 5}))))
                .await,
            Err(AdminFailure::Validation { .. })
        ));
        profiles.fail(
            "capability_usage",
            RouterProfileStoreError::Db("down".to_owned()),
        );
        assert_eq!(
            insight
                .availability(&org_admin(org), query(None, None))
                .await,
            Err(AdminFailure::Persistence)
        );
    })
    .await;
}
