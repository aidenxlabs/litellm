//! The session state of a complexity profile (design §8.24.3, `lgw:cxs`): a retention source or a
//! sealer that fails stores nothing and says so; with both working the state is stored and read
//! back. The store and the sealer here are the boundary only: the real Redis store and team sealer
//! are covered by `inference::smart_session_state`.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use futures_util::future::BoxFuture;
use litellm_app::router::smart::complexity::session::{SessionScope, SessionState, SessionStates};
use litellm_domain::cache::RetentionLimits;
use litellm_domain::ids::{OrgId, RouterProfileId, TeamId};
use litellm_ports::blob::{ChunkSealer, SealFailure};
use litellm_ports::cache::{RetentionError, RetentionSource};
use litellm_ports::smart_state::{SmartSession, SmartStateError};
use ulid::Ulid;

use crate::support::{bounded, capture_logs};

/// A session store that keeps every sealed value it is given, by session.
#[derive(Default)]
struct Kept(Mutex<Vec<(String, Vec<u8>)>>);

impl Kept {
    fn values(&self) -> Vec<(String, Vec<u8>)> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

impl SmartSession for Kept {
    fn get<'a>(
        &'a self,
        _: RouterProfileId,
        _: OrgId,
        session: &'a str,
    ) -> BoxFuture<'a, Result<Option<Vec<u8>>, SmartStateError>> {
        let found = self
            .values()
            .into_iter()
            .rev()
            .find(|(kept, _)| kept == session)
            .map(|(_, sealed)| sealed);
        Box::pin(std::future::ready(Ok(found)))
    }

    fn put<'a>(
        &'a self,
        _: RouterProfileId,
        _: OrgId,
        session: &'a str,
        sealed: &'a [u8],
        _: Duration,
    ) -> BoxFuture<'a, Result<(), SmartStateError>> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((session.to_owned(), sealed.to_vec()));
        Box::pin(std::future::ready(Ok(())))
    }
}

/// A retention source that answers `limits` every time.
struct Retention(Result<RetentionLimits, RetentionError>);

impl RetentionSource for Retention {
    fn limits<'a>(
        &'a self,
        _: OrgId,
        _: TeamId,
    ) -> BoxFuture<'a, Result<RetentionLimits, RetentionError>> {
        Box::pin(std::future::ready(self.0.clone()))
    }
}

/// A sealer that reverses the bytes (so a stored value is never the plain state), or fails.
struct Sealer {
    fails: bool,
}

impl ChunkSealer for Sealer {
    fn seal<'a>(
        &'a self,
        _: TeamId,
        _: &'a [u8],
        plain: &'a [u8],
    ) -> BoxFuture<'a, Result<Vec<u8>, SealFailure>> {
        let sealed = if self.fails {
            Err(SealFailure::Failed)
        } else {
            Ok(plain.iter().rev().copied().collect())
        };
        Box::pin(std::future::ready(sealed))
    }

    fn open<'a>(
        &'a self,
        _: TeamId,
        _: &'a [u8],
        sealed: &'a [u8],
    ) -> BoxFuture<'a, Result<Vec<u8>, SealFailure>> {
        Box::pin(std::future::ready(Ok(sealed
            .iter()
            .rev()
            .copied()
            .collect())))
    }
}

fn scope() -> SessionScope<'static> {
    SessionScope {
        profile: RouterProfileId::new(Ulid::new()),
        org: OrgId::new(Ulid::new()),
        team: TeamId::new(Ulid::new()),
        session: "session-1",
    }
}

fn states(
    store: &Arc<Kept>,
    retention: Result<RetentionLimits, RetentionError>,
    fails: bool,
) -> SessionStates {
    SessionStates::new(
        Arc::clone(store) as Arc<dyn SmartSession>,
        Arc::new(Sealer { fails }),
        Arc::new(Retention(retention)),
    )
}

const TTL: Duration = Duration::from_secs(600);

#[tokio::test]
async fn a_state_is_stored_sealed_and_read_back_when_retention_and_sealer_work() {
    bounded(async {
        let store = Arc::new(Kept::default());
        let states = states(&store, Ok(RetentionLimits::default()), false);
        let scope = scope();
        let state = SessionState {
            tier: "COMPLEX".to_owned(),
        };

        states.save(scope, &state, TTL).await;

        let kept = store.values();
        assert_eq!(kept.len(), 1);
        assert_ne!(
            kept[0].1,
            serde_json::to_vec(&state).unwrap(),
            "stored sealed"
        );
        assert_eq!(states.load(scope).await, Some(state));
    })
    .await;
}

#[tokio::test]
async fn a_retention_source_that_fails_stores_no_session_state_and_is_logged() {
    bounded(async {
        let (logs, _guard) = capture_logs();
        let store = Arc::new(Kept::default());
        let states = states(&store, Err(RetentionError::Unavailable), false);

        states
            .save(
                scope(),
                &SessionState {
                    tier: "COMPLEX".to_owned(),
                },
                TTL,
            )
            .await;

        assert!(store.values().is_empty());
        let text = logs.text();
        assert!(
            text.contains("complexity_session_retention_unreadable"),
            "{text}"
        );
    })
    .await;
}

#[tokio::test]
async fn a_sealer_that_fails_stores_no_session_state_and_is_logged() {
    bounded(async {
        let (logs, _guard) = capture_logs();
        let store = Arc::new(Kept::default());
        let states = states(&store, Ok(RetentionLimits::default()), true);

        states
            .save(
                scope(),
                &SessionState {
                    tier: "COMPLEX".to_owned(),
                },
                TTL,
            )
            .await;

        assert!(store.values().is_empty());
        let text = logs.text();
        assert!(text.contains("complexity_session_seal_failed"), "{text}");
    })
    .await;
}
