//! The management of shadow evaluation jobs (design §8.24.7) over an in-memory job store: a job
//! starts and stops under the session user, every start rule is answered at its field, a store
//! failure is answered as conflict or storage failure, and the read of a job shows a key target
//! and judged cells without a confidence or a turn.

use std::sync::{Arc, Mutex, PoisonError};

use jiff::Timestamp;
use litellm_app::admin::failure::AdminFailure;
use litellm_app::router::smart::shadow_evals::{JobRead, ShadowEvalAdmin, StartSpec, job_json};
use litellm_app::{SystemClock, UlidGen};
use litellm_domain::authz::{Caller, Role, RoleGrant, RoleScope, Subject};
use litellm_domain::ids::{ApiKeyId, ModelGroupId, OrgId, ShadowEvalJobId, UserId};
use litellm_ports::idempotency::{Guarded, IdempotencyKey};
use litellm_ports::shadow_evals::{
    AttemptCell, JobVisibility, LegFunnel, LegOutcomes, LegRow, NewJob, RouterFacts,
    ShadowEvalAdminRepo, ShadowEvalStoreError, Target, TargetKind,
};
use litellm_ports::tenancy::AuditEntry;
use rust_decimal::Decimal;
use serde_json::{Value, json};
use ulid::Ulid;

use super::support::{actor, member, org_admin, platform_admin};
use crate::support::bounded;

#[derive(Default)]
struct JobsState {
    routers: Vec<RouterFacts>,
    legs: Vec<LegRow>,
    routers_error: Option<ShadowEvalStoreError>,
    start_error: Option<ShadowEvalStoreError>,
    started_by: Vec<Option<UserId>>,
    stopped_by: Vec<Option<UserId>>,
}

/// The routers a start resolves and the legs it writes, in memory.
#[derive(Clone, Default)]
struct Jobs(Arc<Mutex<JobsState>>);

impl Jobs {
    fn state(&self) -> std::sync::MutexGuard<'_, JobsState> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn with_routers(routers: Vec<RouterFacts>) -> Jobs {
        let jobs = Jobs::default();
        jobs.state().routers = routers;
        jobs
    }
}

impl ShadowEvalAdminRepo for Jobs {
    async fn routers(
        &self,
        _: Option<OrgId>,
        names: &[String],
    ) -> Result<Vec<RouterFacts>, ShadowEvalStoreError> {
        let state = self.state();
        if let Some(error) = &state.routers_error {
            return Err(error.clone());
        }
        Ok(state
            .routers
            .iter()
            .filter(|router| names.contains(&router.name))
            .cloned()
            .collect())
    }

    async fn target_orgs(&self, _: Target) -> Result<Vec<OrgId>, ShadowEvalStoreError> {
        Ok(vec![OrgId::new(Ulid::new())])
    }

    async fn start(
        &self,
        _: &AuditEntry,
        job: &NewJob,
        _: Option<&IdempotencyKey>,
    ) -> Result<Guarded<Ulid>, ShadowEvalStoreError> {
        let mut state = self.state();
        if let Some(error) = &state.start_error {
            return Err(error.clone());
        }
        state.started_by.push(job.created_by);
        let legs: Vec<LegRow> = job
            .legs
            .iter()
            .map(|leg| LegRow {
                id: leg.id,
                group_id: job.group_id,
                owner: job.owner,
                target: leg.target,
                routers: job.routers.clone(),
                models: job.models.clone(),
                reverse: job.reverse,
                baseline_model: job.baseline_model.clone(),
                judge_model: job.judge_model.clone(),
                shadow_percentage: job.shadow_percentage,
                max_budget: Some(job.max_budget),
                created_at: Timestamp::now(),
                ends_at: job.ends_at,
                stopped_at: None,
                funnel: LegFunnel::default(),
                outcomes: LegOutcomes::default(),
            })
            .collect();
        state.legs.extend(legs);
        Ok(Guarded::New(job.group_id))
    }

    async fn list(
        &self,
        _: &JobVisibility,
        _: Option<Ulid>,
        _: u32,
    ) -> Result<Vec<LegRow>, ShadowEvalStoreError> {
        Ok(self.state().legs.clone())
    }

    async fn get(&self, group_id: Ulid) -> Result<Vec<LegRow>, ShadowEvalStoreError> {
        Ok(self
            .state()
            .legs
            .iter()
            .filter(|leg| leg.group_id == group_id)
            .cloned()
            .collect())
    }

    async fn judged_cells(&self, _: Ulid) -> Result<Vec<AttemptCell>, ShadowEvalStoreError> {
        Ok(Vec::new())
    }

    async fn last_error(&self, _: Ulid) -> Result<Option<String>, ShadowEvalStoreError> {
        Ok(None)
    }

    async fn target_names(
        &self,
        _: Ulid,
    ) -> Result<Vec<(ShadowEvalJobId, String)>, ShadowEvalStoreError> {
        Ok(Vec::new())
    }

    async fn stop(
        &self,
        _: &AuditEntry,
        group_id: Ulid,
        by: Option<UserId>,
    ) -> Result<u64, ShadowEvalStoreError> {
        let mut state = self.state();
        state.stopped_by.push(by);
        let now = Timestamp::now();
        let mut stopped = 0;
        for leg in state.legs.iter_mut().filter(|leg| leg.group_id == group_id) {
            leg.stopped_at = Some(now);
            stopped += 1;
        }
        Ok(stopped)
    }
}

fn router(name: &str, owner: Option<OrgId>, tier_targets: &[&str]) -> RouterFacts {
    RouterFacts {
        id: ModelGroupId::new(Ulid::new()),
        name: name.to_owned(),
        owner,
        tier_targets: tier_targets
            .iter()
            .map(|target| (*target).to_owned())
            .collect(),
    }
}

fn spec(router_names: &[&str]) -> StartSpec {
    StartSpec {
        org: None,
        key_ids: Vec::new(),
        team_ids: vec![Ulid::new()],
        user_ids: Vec::new(),
        reverse: false,
        router_names: router_names.iter().map(|name| (*name).to_owned()).collect(),
        baseline_model: None,
        judge_model: None,
        shadow_percentage: Decimal::from(10),
        duration_days: None,
        max_budget: None,
        models: Vec::new(),
        max_turns_given: false,
    }
}

type Admin = ShadowEvalAdmin<Jobs, UlidGen, SystemClock>;

fn admin(jobs: &Jobs) -> Admin {
    ShadowEvalAdmin::new(jobs.clone(), UlidGen, SystemClock)
}

fn field_of(answer: Result<Value, AdminFailure>) -> (String, String) {
    match answer {
        Err(AdminFailure::Validation { fields }) => {
            (fields[0].path.clone(), fields[0].reason.clone())
        }
        other => panic!("{other:?}"),
    }
}

fn platform_viewer() -> litellm_ports::tenancy::Actor {
    actor(vec![RoleGrant {
        role: Role::PlatformViewer,
        scope: RoleScope::Platform,
    }])
}

#[test]
fn a_job_read_shows_a_key_target_and_zero_rates_for_cells_without_turns_or_confidences() {
    let key = Ulid::new();
    let leg = ShadowEvalJobId::new(Ulid::new());
    let row = LegRow {
        id: leg,
        group_id: Ulid::new(),
        owner: None,
        target: Target {
            kind: TargetKind::Key,
            id: key,
        },
        routers: Vec::new(),
        models: Vec::new(),
        reverse: false,
        baseline_model: None,
        judge_model: "judge".to_owned(),
        shadow_percentage: Decimal::from(10),
        max_budget: None,
        created_at: Timestamp::UNIX_EPOCH,
        ends_at: Timestamp::UNIX_EPOCH,
        stopped_at: None,
        funnel: LegFunnel::default(),
        outcomes: LegOutcomes::default(),
    };
    let read = JobRead {
        cells: vec![AttemptCell {
            leg,
            tier: None,
            real_model: None,
            router: None,
            turns: 0,
            real_wins: 0,
            shadow_wins: 0,
            ties: 0,
            confidence_sum: 0.0,
            confidences: 0,
            real_spend: Decimal::ZERO,
            shadow_spend: Decimal::ZERO,
            cache_hit_turns: 0,
            unpriced_turns: 0,
        }],
        last_error: None,
        target_names: Vec::new(),
    };

    let shown = job_json(&[row], Some(&read)).unwrap();

    assert_eq!(shown["legs"][0]["target_type"], "key");
    assert_eq!(
        shown["legs"][0]["target_id"],
        ApiKeyId::new(key).to_string()
    );
    assert_eq!(
        shown["legs"][0]["verdicts"],
        Value::Null,
        "no judged turn of its own"
    );
    let slice = &shown["summaries"]["by_tier"][0];
    assert_eq!(slice["group"], "UNCLASSIFIED");
    assert_eq!(slice["avg_judge_confidence"], json!(0.0));
    assert_eq!(slice["real_win_rate_pct"], json!(0.0));
    assert_eq!(shown["summaries"]["by_router"][0]["group"], "unknown");
}

#[tokio::test]
async fn a_job_starts_and_stops_under_the_session_user_and_a_viewer_cannot_stop_it() {
    bounded(async {
        let jobs = Jobs::with_routers(vec![router("auto", None, &["fast"])]);
        let admin = admin(&jobs);
        let root = platform_admin();
        let user = match &root.subject.caller {
            litellm_domain::authz::Caller::Session { user } => *user,
            other => panic!("{other:?}"),
        };

        let started = admin.start(&root, spec(&["auto"]), None).await.unwrap();
        let group = jobs.state().legs[0].group_id;

        assert_eq!(started["active"], true);
        assert_eq!(
            admin.stop(&platform_viewer(), group).await,
            Err(AdminFailure::Forbidden)
        );
        let stopped = admin.stop(&root, group).await.unwrap();
        assert_eq!(stopped["active"], false);
        assert_eq!(jobs.state().started_by, vec![Some(user)]);
        assert_eq!(jobs.state().stopped_by, vec![Some(user)]);
    })
    .await;
}

#[tokio::test]
async fn a_job_started_and_stopped_by_the_master_key_records_no_user() {
    bounded(async {
        let jobs = Jobs::with_routers(vec![router("auto", None, &["fast"])]);
        let admin = admin(&jobs);
        let master = litellm_ports::tenancy::Actor {
            subject: Subject {
                caller: Caller::MasterKey,
                grants: vec![RoleGrant {
                    role: Role::PlatformAdmin,
                    scope: RoleScope::Platform,
                }],
            },
            audit_id: "master_key".to_owned(),
        };

        let started = admin.start(&master, spec(&["auto"]), None).await.unwrap();
        let group = jobs.state().legs[0].group_id;
        let stopped = admin.stop(&master, group).await.unwrap();

        assert_eq!(started["active"], true);
        assert_eq!(stopped["active"], false);
        assert_eq!(jobs.state().started_by, vec![None]);
        assert_eq!(jobs.state().stopped_by, vec![None]);
    })
    .await;
}

#[tokio::test]
async fn every_start_rule_is_answered_at_its_field() {
    bounded(async {
        let routers: Vec<RouterFacts> = ["a", "b", "c", "d", "e"]
            .into_iter()
            .map(|name| router(name, None, &["fast"]))
            .collect();
        let admin = admin(&Jobs::with_routers(routers));
        let root = platform_admin();
        let edit = |change: &dyn Fn(&mut StartSpec)| {
            let mut spec = spec(&["a"]);
            change(&mut spec);
            spec
        };
        let cases: Vec<(StartSpec, &str, &str)> = vec![
            (
                edit(&|spec| spec.team_ids = Vec::new()),
                "targets",
                "key, team and user targets together must be 1 to 100",
            ),
            (
                edit(&|spec| spec.shadow_percentage = Decimal::new(10_125, 3)),
                "shadow_percentage",
                "may have at most 2 decimals",
            ),
            (
                spec(&["a", "b", "c", "d", "e"]),
                "router_names",
                "a forward job names 1 to 4 routers, a reverse job exactly one",
            ),
            (
                edit(&|spec| spec.baseline_model = Some("base".to_owned())),
                "baseline_model",
                "a reverse job needs a baseline model, a forward job none",
            ),
            (
                edit(&|spec| spec.judge_model = Some("fast".to_owned())),
                "judge_model",
                "must not be a target of a candidate router",
            ),
            (
                edit(&|spec| spec.duration_days = Some(31)),
                "duration_days",
                "must be 1 to 30",
            ),
            (
                edit(&|spec| spec.max_budget = Some(Decimal::from(10_001))),
                "max_budget",
                "must be 0.01 to 10000",
            ),
            (
                edit(&|spec| {
                    spec.reverse = true;
                    spec.baseline_model = Some("base".to_owned());
                    spec.models = vec!["gpt".to_owned()];
                }),
                "models",
                "only a forward job may limit the models",
            ),
            (spec(&[]), "router_names", "names no router group"),
        ];

        for (spec, path, reason) in cases {
            assert_eq!(
                field_of(admin.start(&root, spec, None).await),
                (path.to_owned(), reason.to_owned())
            );
        }
    })
    .await;
}

#[tokio::test]
async fn routers_of_different_owners_or_of_an_owner_out_of_reach_cannot_start_a_job() {
    bounded(async {
        let mine = OrgId::new(Ulid::new());
        let theirs = OrgId::new(Ulid::new());
        let admin = admin(&Jobs::with_routers(vec![
            router("global", None, &[]),
            router("own", Some(mine), &[]),
            router("foreign", Some(theirs), &[]),
        ]));
        let mut mixed = spec(&["global", "own"]);
        mixed.org = Some(mine);
        let mut foreign = spec(&["foreign"]);
        foreign.org = Some(mine);

        assert_eq!(
            field_of(admin.start(&platform_admin(), mixed, None).await),
            (
                "router_names".to_owned(),
                "routers of different owners cannot share a job".to_owned()
            )
        );
        assert_eq!(
            admin.start(&org_admin(mine), foreign, None).await,
            Err(AdminFailure::Forbidden)
        );
    })
    .await;
}

#[tokio::test]
async fn a_blank_idempotency_key_and_failing_stores_refuse_the_start() {
    bounded(async {
        let jobs = Jobs::with_routers(vec![router("auto", None, &[])]);
        let admin = admin(&jobs);
        let root = platform_admin();

        assert!(matches!(
            admin.start(&root, spec(&["auto"]), Some("")).await,
            Err(AdminFailure::InvalidRequest { .. })
        ));
        jobs.state().start_error = Some(ShadowEvalStoreError::ActiveLeg);
        assert_eq!(
            admin.start(&root, spec(&["auto"]), None).await,
            Err(AdminFailure::Conflict)
        );
        jobs.state().routers_error = Some(ShadowEvalStoreError::Db("down".to_owned()));
        assert_eq!(
            admin.start(&root, spec(&["auto"]), None).await,
            Err(AdminFailure::Persistence)
        );
        assert_eq!(
            admin.list(&member(), None, 10).await,
            Err(AdminFailure::Forbidden)
        );
    })
    .await;
}
