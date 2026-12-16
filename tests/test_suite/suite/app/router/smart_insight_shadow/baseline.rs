//! The recorder of the autorouter baseline comparison (design §8.24.7) where the neighbouring
//! cases of `inference::smart_baseline` leave it: the provider's own `count_tokens` behind the
//! counter, a baseline the comparison cannot count or project, a store that refuses the
//! observation, and thinking blocks on a model the catalog vouches for.

use std::sync::{Arc, PoisonError};

use futures_util::future::BoxFuture;
use jiff::Timestamp;
use litellm_app::error::AppError;
use litellm_app::inference::CredentialResolver;
use litellm_app::router::smart::baseline_recorder::{
    AutorouterBaselineRecorder, BaselineCounter, CountFailure, ProviderCounter,
};
use litellm_app::router::smart::hook::{SmartFeedback, SmartTurn};
use litellm_domain::admission::models::ModelGroupKind;
use litellm_domain::ids::{DeploymentId, RequestId};
use litellm_domain::router::UpstreamErrorClass;
use litellm_domain::smart_routing::baseline::capture_parameters;
use litellm_domain::smart_routing::decision::{Cause, RoutingDecision};
use litellm_domain::smart_routing::profile::RouterKind;
use litellm_infra_postgres::autorouter_baseline::PgAutorouterBaselineStore;
use litellm_infra_postgres::ids::to_uuid;
use litellm_ports::autorouter_baseline::{
    AutorouterBaselineStore, BaselineStoreError, NewObservation, Observation, Purged, RecordOutcome,
};
use litellm_ports::config::{DeploymentRow, ModelGroupRow};
use litellm_ports::jobs::LeaderLease;
use litellm_ports::provider::{Protocol, ResolvedCredentials, UpstreamError};
use litellm_protocol::messages::CountTokensRequest;
use litellm_test_suite::tenant::GroupPolicy;
use litellm_util::secret::SecretValue;
use serde_json::{Value, json};
use ulid::Ulid;
use zeroize::Zeroizing;

use crate::app::admission::e2e::Setup;
use crate::app::inference::rig::{ANTHROPIC_STUB, COUNTED, Rig, STUB, STUB_COUNT, closed_base};
use crate::app::inference::success::PRICED_MODEL;
use crate::support::bounded;

/// A catalog model whose entry keeps thinking blocks in its prompt cache.
const THINKING_MODEL: &str = "claude-sonnet-5";

/// Answers every count with one fixed answer.
struct Fixed(Result<u64, CountFailure>);

impl BaselineCounter for Fixed {
    fn input_tokens<'a>(
        &'a self,
        _: &'a DeploymentRow,
        _: CountTokensRequest,
    ) -> BoxFuture<'a, Result<u64, CountFailure>> {
        Box::pin(std::future::ready(self.0))
    }
}

/// Counts a request by its size, so a prefix counts fewer tokens than the whole.
struct BySize;

impl BaselineCounter for BySize {
    fn input_tokens<'a>(
        &'a self,
        _: &'a DeploymentRow,
        request: CountTokensRequest,
    ) -> BoxFuture<'a, Result<u64, CountFailure>> {
        let size = serde_json::to_string(&request).map_or(0, |text| text.len() as u64);
        Box::pin(std::future::ready(Ok(size)))
    }
}

/// A store that refuses every observation.
struct Refusing;

impl AutorouterBaselineStore for Refusing {
    async fn record_observation(
        &self,
        _: &NewObservation,
    ) -> Result<RecordOutcome, BaselineStoreError> {
        Err(BaselineStoreError::Db("down".to_owned()))
    }

    async fn observations(&self, _: &str, _: u32) -> Result<Vec<Observation>, BaselineStoreError> {
        Ok(Vec::new())
    }

    async fn purge_before(
        &self,
        _: &LeaderLease,
        _: Timestamp,
    ) -> Result<Purged, BaselineStoreError> {
        Ok(Purged::default())
    }
}

/// A credential store that cannot resolve any credential.
struct NoCredentials;

impl CredentialResolver for NoCredentials {
    fn resolve<'a>(
        &'a self,
        _: &'a DeploymentRow,
        _: Option<&'a SecretValue>,
    ) -> BoxFuture<'a, Result<ResolvedCredentials, AppError>> {
        Box::pin(std::future::ready(Err(AppError::Internal("no credential"))))
    }
}

struct World {
    rig: Rig,
    served: DeploymentId,
    baseline: DeploymentId,
    chat_only: DeploymentId,
    thinking: DeploymentId,
    counted: DeploymentId,
}

/// A new group `group` served by one deployment of `provider` and `model`.
async fn deployment(rig: &Rig, group: &str, provider: &str, model: &str) -> DeploymentId {
    let id = rig
        .group(group, ModelGroupKind::Exact, GroupPolicy::default())
        .await;
    rig.deployment(id, provider, closed_base(), model).await
}

async fn open(case: &str) -> World {
    let mut rig = Rig::open(case, Setup::default()).await;
    let served = deployment(&rig, "cheap", ANTHROPIC_STUB, PRICED_MODEL).await;
    let baseline = deployment(&rig, "hard", ANTHROPIC_STUB, PRICED_MODEL).await;
    let chat_only = deployment(&rig, "chatty", STUB, PRICED_MODEL).await;
    let thinking = deployment(&rig, "deep", ANTHROPIC_STUB, THINKING_MODEL).await;
    let counted = deployment(&rig, "counted", STUB_COUNT, PRICED_MODEL).await;
    rig.smart_router_group_of(
        "auto",
        "complexity",
        json!({"tiers": {
            "SIMPLE": "cheap", "MEDIUM": "cheap", "COMPLEX": "hard", "REASONING": "deep"
        }}),
    )
    .await;
    rig.publish().await;
    World {
        rig,
        served,
        baseline,
        chat_only,
        thinking,
        counted,
    }
}

fn row(world: &World, id: DeploymentId) -> DeploymentRow {
    world
        .rig
        .services()
        .snapshot
        .load()
        .global
        .deployments
        .iter()
        .find(|row| row.id == id)
        .cloned()
        .unwrap()
}

fn recorder<S: AutorouterBaselineStore>(
    world: &World,
    store: S,
    count: Result<u64, CountFailure>,
) -> AutorouterBaselineRecorder<S> {
    AutorouterBaselineRecorder::new(
        store,
        world.rig.services().snapshot.clone(),
        Arc::new(Fixed(count)) as Arc<dyn BaselineCounter>,
        Some(Zeroizing::new([7u8; 32])),
    )
}

fn pg(world: &World) -> PgAutorouterBaselineStore {
    PgAutorouterBaselineStore::new(world.rig.pools())
}

async fn turn(world: &World, text: &str, baseline: DeploymentId) -> SmartTurn {
    let principal = world.rig.principal().await;
    let router: ModelGroupRow = world
        .rig
        .services()
        .snapshot
        .load()
        .global
        .model_groups
        .iter()
        .find(|row| row.name == "auto")
        .cloned()
        .unwrap();
    let body = json!({
        "model": "auto", "max_tokens": 64,
        "messages": [{"role": "user", "content": text}],
    });
    SmartTurn {
        principal,
        decision: RoutingDecision {
            router_group_id: router.id,
            router_type: RouterKind::Complexity,
            profile_version: 1,
            cause: Cause::HeuristicScorer,
            tier: Some("SIMPLE".to_owned()),
            classifier_model: None,
            classifier_cost: None,
            classifier_failure: None,
            savings_baseline_model: None,
            savings_baseline_deployment_id: Some(baseline),
        },
        router,
        served_group: "cheap".to_owned(),
        session_id: Some("baseline-session".to_owned()),
        caller_parameters: capture_parameters(body.as_object().unwrap(), true),
        body,
        response: Some(json!({
            "id": "msg_1", "type": "message", "role": "assistant",
            "content": [{"type": "text", "text": "hello"}],
            "usage": {"input_tokens": 11, "output_tokens": 5}
        })),
        status: 200,
        request_id: RequestId::from_ulid(Ulid::new()),
        protocol: Protocol::Messages,
        started_at: Timestamp::now(),
        served_deployment: Some(world.served),
    }
}

async fn stored(world: &World, request: RequestId) -> Option<Value> {
    sqlx::query!(
        "SELECT scope, data FROM autorouter_baseline_observations WHERE request_id = $1",
        to_uuid(request.ulid())
    )
    .fetch_optional(world.rig.pg())
    .await
    .unwrap()
    .map(|row| serde_json::from_str(&row.data).unwrap())
}

fn count_request() -> CountTokensRequest {
    serde_json::from_value(json!({
        "model": PRICED_MODEL,
        "messages": [{"role": "user", "content": "hi"}]
    }))
    .unwrap()
}

#[test]
fn a_count_that_failed_on_a_cause_is_unavailable() {
    assert_eq!(
        CountFailure::from_cause(&"the provider is down"),
        CountFailure::Unavailable
    );
}

#[tokio::test]
async fn the_provider_counter_asks_the_deployments_own_count_tokens_port() {
    bounded(async {
        let world = open("baseline_provider_counter").await;
        let services = world.rig.services();
        let counter = ProviderCounter::new(
            Arc::clone(&services.providers),
            Arc::clone(&services.credentials),
        );
        let uncredentialed = ProviderCounter::new(
            Arc::clone(&services.providers),
            Arc::new(NoCredentials) as Arc<dyn CredentialResolver>,
        );
        let counted = row(&world, world.counted);

        assert_eq!(
            counter.input_tokens(&counted, count_request()).await,
            Ok(COUNTED)
        );
        assert_eq!(
            counter
                .input_tokens(&row(&world, world.chat_only), count_request())
                .await,
            Err(CountFailure::Unsupported),
            "the chat stub has no count_tokens port"
        );
        assert_eq!(
            uncredentialed.input_tokens(&counted, count_request()).await,
            Err(CountFailure::Unavailable)
        );
        *world
            .rig
            .stub_count
            .fail
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(UpstreamError {
            class: UpstreamErrorClass::Overloaded,
            status: Some(529),
            provider_code: None,
            retry_after: None,
            sent: true,
        });
        assert_eq!(
            counter.input_tokens(&counted, count_request()).await,
            Err(CountFailure::Unavailable)
        );
        world.rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn a_baseline_that_cannot_be_counted_or_projected_is_recorded_uncertain() {
    bounded(async {
        let world = open("baseline_uncertain_reasons").await;
        let counts = recorder(&world, pg(&world), Ok(9));
        let unsupported = recorder(&world, pg(&world), Err(CountFailure::Unsupported));
        let other_provider = turn(&world, "one", world.chat_only).await;
        let mut unparameterised = turn(&world, "two", world.baseline).await;
        unparameterised.caller_parameters = None;
        let uncountable = turn(&world, "three", world.baseline).await;
        let ids = [
            other_provider.request_id,
            unparameterised.request_id,
            uncountable.request_id,
        ];

        counts.learn(other_provider).await;
        counts.learn(unparameterised).await;
        unsupported.learn(uncountable).await;

        let reasons: Vec<Value> = {
            let mut reasons = Vec::new();
            for id in ids {
                let data = stored(&world, id).await.unwrap();
                assert_eq!(data["outcome"], "uncertain", "{data}");
                reasons.push(data["reason"].clone());
            }
            reasons
        };
        assert_eq!(
            reasons,
            vec![
                json!("unsupported_provider"),
                json!("unsupported_baseline_settings"),
                json!("unsupported_provider"),
            ]
        );
        world.rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn an_observation_the_store_refuses_is_dropped_without_failing_the_call() {
    bounded(async {
        let world = open("baseline_store_refuses").await;
        let call = turn(&world, "hello", world.baseline).await;
        let request = call.request_id;

        recorder(&world, Refusing, Ok(9)).learn(call).await;

        assert_eq!(stored(&world, request).await, None);
        world.rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn thinking_blocks_on_a_model_the_catalog_vouches_for_are_counted() {
    bounded(async {
        let world = open("baseline_thinking_vouched").await;
        let mut call = turn(&world, "x", world.thinking).await;
        call.body["messages"] = json!([
            {"role": "user", "content": [
                {"type": "text", "text": "question", "cache_control": {"type": "ephemeral"}}
            ]},
            {"role": "assistant", "content": [
                {"type": "text", "text": "answer"},
                {"type": "thinking", "thinking": "hm", "signature": "sig"}
            ]},
        ]);
        let request = call.request_id;

        AutorouterBaselineRecorder::new(
            pg(&world),
            world.rig.services().snapshot.clone(),
            Arc::new(BySize) as Arc<dyn BaselineCounter>,
            Some(Zeroizing::new([7u8; 32])),
        )
        .learn(call)
        .await;

        let data = stored(&world, request).await.unwrap();
        assert_eq!(data["outcome"], "complete", "{data}");
        assert!(
            data["baseline_input_tokens"]
                .as_u64()
                .is_some_and(|n| n > 0),
            "{data}"
        );
        world.rig.close().await;
    })
    .await;
}
