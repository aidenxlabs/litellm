//! The sealed staging of a shadowed request's replay body (design §8.24.7) when something around
//! it fails: staging switched off, a retention, sealer or store that fails, a body sealed past its
//! bound, and a staged body that cannot be read back or opens to something that is not a turn.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use futures_util::future::BoxFuture;
use litellm_app::auth::Principal;
use litellm_app::router::smart::shadow_jobs::ActiveLegs;
use litellm_app::router::smart::shadow_stage::{
    MAX_STAGED_BYTES, NoShadowStaging, SealedStaging, ShadowStaging, ShadowTurn, StageUnavailable,
    StagedTurns,
};
use litellm_domain::cache::RetentionLimits;
use litellm_domain::ids::{OrgId, RequestId, TeamId};
use litellm_domain::smart_routing::shadow::Staged;
use litellm_domain::usage::event::EventControls;
use litellm_ports::blob::{ChunkSealer, SealFailure};
use litellm_ports::cache::{RetentionError, RetentionSource};
use litellm_ports::smart_state::{ShadowStage, SmartStateError};
use ulid::Ulid;

use super::support::{Legs, leg_of};
use crate::app::router::fixture::World;
use crate::support::bounded;

/// The staged bodies by request; either side can be made to fail.
#[derive(Default)]
struct Stage {
    bodies: Mutex<BTreeMap<String, Vec<u8>>>,
    get_fails: bool,
    set_fails: bool,
}

impl Stage {
    fn bodies(&self) -> BTreeMap<String, Vec<u8>> {
        self.bodies
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

impl ShadowStage for Stage {
    fn get<'a>(
        &'a self,
        _: OrgId,
        request: RequestId,
    ) -> BoxFuture<'a, Result<Option<Vec<u8>>, SmartStateError>> {
        Box::pin(async move {
            if self.get_fails {
                return Err(SmartStateError::Unavailable);
            }
            Ok(self.bodies().get(&request.to_string()).cloned())
        })
    }

    fn set<'a>(
        &'a self,
        _: OrgId,
        request: RequestId,
        sealed: &'a [u8],
        _: Duration,
    ) -> BoxFuture<'a, Result<(), SmartStateError>> {
        Box::pin(async move {
            if self.set_fails {
                return Err(SmartStateError::Unavailable);
            }
            self.bodies
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(request.to_string(), sealed.to_vec());
            Ok(())
        })
    }
}

/// How the sealer behaves.
#[derive(Clone, Copy)]
enum Sealing {
    /// Prefixes the team on seal and strips it on open.
    Faithful,
    /// Seals to more than a staged body may weigh.
    Oversized,
    /// Cannot seal.
    Failing,
}

struct Sealer(Sealing);

impl ChunkSealer for Sealer {
    fn seal<'a>(
        &'a self,
        team: TeamId,
        _: &'a [u8],
        plain: &'a [u8],
    ) -> BoxFuture<'a, Result<Vec<u8>, SealFailure>> {
        Box::pin(async move {
            match self.0 {
                Sealing::Failing => Err(SealFailure::Failed),
                Sealing::Oversized => Ok(vec![0; MAX_STAGED_BYTES + 1]),
                Sealing::Faithful => {
                    let mut sealed = format!("sealed|{team}|").into_bytes();
                    sealed.extend_from_slice(plain);
                    Ok(sealed)
                }
            }
        })
    }

    fn open<'a>(
        &'a self,
        team: TeamId,
        _: &'a [u8],
        sealed: &'a [u8],
    ) -> BoxFuture<'a, Result<Vec<u8>, SealFailure>> {
        Box::pin(async move {
            sealed
                .strip_prefix(format!("sealed|{team}|").as_bytes())
                .map(<[u8]>::to_vec)
                .ok_or(SealFailure::Failed)
        })
    }
}

struct Retention(Option<RetentionLimits>);

impl RetentionSource for Retention {
    fn limits<'a>(
        &'a self,
        _: OrgId,
        _: TeamId,
    ) -> BoxFuture<'a, Result<RetentionLimits, RetentionError>> {
        Box::pin(async move { self.0.ok_or(RetentionError::Unavailable) })
    }
}

struct Staging {
    staging: SealedStaging,
    stage: Arc<Stage>,
    principal: Arc<Principal>,
}

async fn staging(stage: Stage, sealing: Sealing, limits: Option<RetentionLimits>) -> Staging {
    let principal = Arc::new(World::new().principal());
    let legs = Arc::new(ActiveLegs::default());
    legs.refresh(&Legs(vec![leg_of(principal.team)]), &mut 0)
        .await;
    let stage = Arc::new(stage);
    let staging = SealedStaging::new(
        legs,
        Arc::clone(&stage) as Arc<dyn ShadowStage>,
        Arc::new(Sealer(sealing)),
        Arc::new(Retention(limits)),
    );
    Staging {
        staging,
        stage,
        principal,
    }
}

fn no_limits() -> Option<RetentionLimits> {
    Some(RetentionLimits::default())
}

fn turn(principal: &Arc<Principal>) -> ShadowTurn {
    ShadowTurn {
        principal: Arc::clone(principal),
        request_id: RequestId::from_ulid(Ulid::new()),
        controls: EventControls::default(),
        staged: Staged::Unjudgeable,
    }
}

#[tokio::test]
async fn staging_switched_off_wants_no_caller_and_stages_nothing() {
    bounded(async {
        let principal = World::new().principal();

        assert!(!NoShadowStaging.wants(&principal));
        NoShadowStaging.stage(turn(&Arc::new(principal))).await;
    })
    .await;
}

#[tokio::test]
async fn a_sampled_turn_is_staged_and_read_back_under_its_team() {
    bounded(async {
        let staged = staging(Stage::default(), Sealing::Faithful, no_limits()).await;
        let turn = turn(&staged.principal);
        let request = turn.request_id;

        assert!(staged.staging.wants(&staged.principal));
        staged.staging.stage(turn).await;

        let read = staged
            .staging
            .read(staged.principal.org, staged.principal.team, request)
            .await;
        assert_eq!(read, Ok(Some(Staged::Unjudgeable)));
    })
    .await;
}

#[tokio::test]
async fn a_request_that_was_never_staged_reads_back_as_nothing() {
    bounded(async {
        let staged = staging(Stage::default(), Sealing::Faithful, no_limits()).await;

        let read = staged
            .staging
            .read(
                staged.principal.org,
                staged.principal.team,
                RequestId::from_ulid(Ulid::new()),
            )
            .await;

        assert_eq!(read, Ok(None));
        assert!(staged.stage.bodies().is_empty());
    })
    .await;
}

#[tokio::test]
async fn nothing_is_staged_when_retention_sealing_or_the_stage_fails_or_the_body_is_too_large() {
    bounded(async {
        let cases = [
            staging(Stage::default(), Sealing::Faithful, None).await,
            staging(Stage::default(), Sealing::Failing, no_limits()).await,
            staging(Stage::default(), Sealing::Oversized, no_limits()).await,
            staging(
                Stage {
                    set_fails: true,
                    ..Stage::default()
                },
                Sealing::Faithful,
                no_limits(),
            )
            .await,
        ];

        for case in cases {
            case.staging.stage(turn(&case.principal)).await;
            assert!(case.stage.bodies().is_empty());
        }
    })
    .await;
}

#[tokio::test]
async fn a_stage_that_cannot_be_read_is_unavailable_and_a_body_that_is_no_turn_is_nothing() {
    bounded(async {
        let failing = staging(
            Stage {
                get_fails: true,
                ..Stage::default()
            },
            Sealing::Faithful,
            no_limits(),
        )
        .await;
        let garbled = staging(Stage::default(), Sealing::Faithful, no_limits()).await;
        let request = RequestId::from_ulid(Ulid::new());
        let team = garbled.principal.team;
        garbled
            .stage
            .bodies
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(
                request.to_string(),
                format!("sealed|{team}|not json").into_bytes(),
            );

        let unavailable = failing
            .staging
            .read(failing.principal.org, failing.principal.team, request)
            .await;
        let unreadable = garbled
            .staging
            .read(garbled.principal.org, team, request)
            .await;

        assert_eq!(unavailable, Err(StageUnavailable));
        assert_eq!(unreadable, Ok(None));
    })
    .await;
}
