//! The two adapters the shadow evaluation consumer reads the configuration through (design
//! §8.24.7): the names of router groups from the published snapshot, and the arms a caller without
//! a key may call; and the consumer itself given a usage event it only knows as JSON, for a leg
//! none of whose routers the request can see.

use std::sync::Arc;
use std::time::Duration;

use futures_util::future::BoxFuture;
use litellm_app::admission::JobBudget;
use litellm_app::auth::Principal;
use litellm_app::guardrails::logging::{Billee, LoggedPrincipals};
use litellm_app::integrations::InternalConsumer;
use litellm_app::router::smart::shadow_consumer::{
    ArmAccess, GroupNames, KeyArmAccess, ShadowEvalConsumer, SnapshotGroupNames,
};
use litellm_app::router::smart::shadow_jobs::{ActiveLegs, FunnelCounters};
use litellm_app::router::smart::shadow_runner::{
    RandomSwap, ReplayCalls, ShadowRunner, SwapSource,
};
use litellm_app::router::smart::shadow_stage::{StageUnavailable, StagedTurns};
use litellm_app::subcall::{SubCallError, SubCallOpts, SubCallParent};
use litellm_domain::billing::{
    ChargePolicy, CredentialSource, OperationRole, SettlementBasis, Slot, UsageOrigin,
};
use litellm_domain::cost::version::{OverridesRevision, PriceVersion};
use litellm_domain::ids::{
    CatalogVersionId, DeploymentId, EventId, ModelGroupId, OperationId, OrgId, RequestId, TeamId,
};
use litellm_domain::integrations::{EventBody, EventKind, IntegrationEvent};
use litellm_domain::money::Money;
use litellm_domain::resource::ResourceRef;
use litellm_domain::router::policy::RoutingPolicy;
use litellm_domain::smart_routing::shadow::{Staged, StagedTurn};
use litellm_domain::usage::Usage;
use litellm_domain::usage::detail::UsageDetail;
use litellm_domain::usage::event::{UsageEvent, UsageEventStatus};
use litellm_ports::shadow_evals::LegFunnel;
use litellm_protocol::chat;
use rust_decimal::Decimal;
use serde_json::json;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;
use ulid::Ulid;

use super::support::{Legs, leg_of};
use crate::app::router::fixture::World;
use crate::support::bounded;

#[tokio::test]
async fn group_names_come_from_the_global_groups_and_the_organizations_own() {
    bounded(async {
        let mut world = World::new();
        let global = world.group("shared", RoutingPolicy::default());
        let own = world.private_group(None, "private");
        let org = world.org;
        let names = SnapshotGroupNames(world.publish().await);
        let stranger = OrgId::new(Ulid::new());

        assert_eq!(names.name_of(org, global).as_deref(), Some("shared"));
        assert_eq!(names.name_of(org, own).as_deref(), Some("private"));
        assert_eq!(names.name_of(stranger, global).as_deref(), Some("shared"));
        assert_eq!(
            names.name_of(stranger, own),
            None,
            "another organization's group"
        );
        assert_eq!(names.name_of(org, ModelGroupId::new(Ulid::new())), None);
    })
    .await;
}

#[tokio::test]
async fn a_caller_without_a_key_may_call_every_arm() {
    bounded(async {
        let world = World::new();
        let principal = world.principal();
        assert_eq!(principal.key, None);
        let access = KeyArmAccess {
            repo: Legs(Vec::new()),
            snapshot: world.publish().await,
        };
        let models = ["fast".to_owned(), "strong".to_owned()];

        assert_eq!(access.allowed(&principal, &models).await, vec![true, true]);
    })
    .await;
}

/// Never asked: no case here reaches a replay.
struct NoCalls;

impl ReplayCalls for NoCalls {
    fn complete<'a>(
        &'a self,
        _: &'a SubCallParent,
        _: chat::Request,
        _: SubCallOpts,
        _: JobBudget,
    ) -> BoxFuture<'a, Result<(chat::Response, Option<Money>), SubCallError>> {
        Box::pin(std::future::ready(Err(SubCallError::Internal(
            "no replay is expected",
        ))))
    }
}

/// Every request was staged as a judgeable turn.
struct OneTurn;

impl StagedTurns for OneTurn {
    fn read<'a>(
        &'a self,
        _: OrgId,
        _: TeamId,
        _: RequestId,
    ) -> BoxFuture<'a, Result<Option<Staged>, StageUnavailable>> {
        Box::pin(std::future::ready(Ok(Some(Staged::Turn(Box::new(
            StagedTurn {
                chat: json!({"model": "gpt", "messages": [{"role": "user", "content": "hi"}]}),
                real_reply: "real answer".to_owned(),
                requested_model: "gpt".to_owned(),
                router: None,
                served_model: "gpt-served".to_owned(),
                tier: None,
                classifier_cost: None,
            },
        ))))))
    }
}

/// The request was logged with this principal.
struct Logged(Arc<Principal>);

impl LoggedPrincipals for Logged {
    fn principal<'a>(&'a self, _: &'a UsageEvent) -> BoxFuture<'a, Option<Billee>> {
        Box::pin(std::future::ready(Some(Billee {
            principal: Arc::clone(&self.0),
            end_user: None,
        })))
    }
}

/// A settled user turn of `principal` on a model group.
fn settled_turn(principal: &Principal) -> UsageEvent {
    let group = ModelGroupId::new(Ulid::new());
    UsageEvent {
        event_id: EventId::new(Ulid::new()),
        operation_id: OperationId::new(Ulid::new()),
        request_id: RequestId::from_ulid(Ulid::new()),
        attempt_index: 0,
        part_index: 0,
        slot: Slot::PRIMARY,
        role: OperationRole::Primary,
        origin: UsageOrigin::User,
        parent_operation_id: None,
        parent_request_id: None,
        org: principal.org,
        team: principal.team,
        project: None,
        key: principal.key,
        user: principal.user,
        end_user: None,
        tags: Vec::new(),
        resource: ResourceRef::ModelGroup(group),
        charge: ChargePolicy::Billable,
        settlement_basis: Some(SettlementBasis::Authoritative),
        price_version: PriceVersion {
            catalog: CatalogVersionId::new(Ulid::new()),
            overrides: OverridesRevision(1),
        },
        cost: Money::new(Decimal::new(12, 2)),
        price_missing: false,
        status: UsageEventStatus::Settled,
        detail: UsageDetail::Llm {
            requested_group: group,
            served_group: group,
            deployment: DeploymentId::new(Ulid::new()),
            provider: "openai".to_owned(),
            captured_model: None,
            usage: Usage::default(),
            cache_hit: false,
        },
        session_id: None,
        credential_source: Some(CredentialSource::Deployment),
        event_at: "2026-11-01T00:00:00Z".parse().unwrap(),
        trace: None,
        timeline: None,
        error: None,
        adjusts_event_id: None,
        controls: None,
        imported: false,
        agent_actor_id: None,
        agent_target_id: None,
        agent_billing_id: None,
    }
}

fn other(usage: &UsageEvent, body: serde_json::Value) -> IntegrationEvent {
    IntegrationEvent {
        schema_version: 1,
        seq: 1,
        event_id: usage.event_id,
        kind: EventKind::Usage,
        org: Some(usage.org),
        team: Some(usage.team),
        key: usage.key,
        body: EventBody::Other(body),
        content: None,
    }
}

#[tokio::test]
async fn a_turn_read_from_json_whose_leg_has_no_router_the_request_can_see_is_withheld() {
    bounded(async {
        let world = World::new();
        let principal = Arc::new(world.principal());
        let leg = leg_of(principal.team);
        let repo = Legs(vec![leg.clone()]);
        let active = Arc::new(ActiveLegs::default());
        active.refresh(&repo, &mut 0).await;
        let funnel = Arc::new(FunnelCounters::default());
        let tracker = TaskTracker::new();
        let runner = Arc::new(ShadowRunner::new(
            (Arc::new(NoCalls), Arc::new(repo), Arc::clone(&funnel)),
            (
                Arc::new(RandomSwap) as Arc<dyn SwapSource>,
                CancellationToken::new(),
                tracker.clone(),
            ),
            (4, Duration::from_secs(5)),
        ));
        let snapshot = world.publish().await;
        let consumer = ShadowEvalConsumer::new(
            (active, Arc::clone(&funnel)),
            (
                Arc::new(OneTurn) as Arc<dyn StagedTurns>,
                Arc::new(Logged(Arc::clone(&principal))) as Arc<dyn LoggedPrincipals>,
                Arc::new(SnapshotGroupNames(snapshot.clone())) as Arc<dyn GroupNames>,
                Arc::new(KeyArmAccess {
                    repo: Legs(Vec::new()),
                    snapshot,
                }) as Arc<dyn ArmAccess>,
            ),
            runner,
        );
        let usage = settled_turn(&principal);

        consumer
            .handle(&[
                other(&usage, serde_json::to_value(&usage).unwrap()),
                other(&usage, json!({"not": "a usage event"})),
            ])
            .await
            .unwrap();
        tracker.close();
        tracker.wait().await;

        assert_eq!(
            funnel.pending_of(leg.id),
            LegFunnel {
                withheld: 1,
                ..LegFunnel::default()
            },
            "the decoded turn is withheld once; the undecodable body is not a turn"
        );
    })
    .await;
}
