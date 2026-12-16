//! The sealed originals vault when its sealer or store fails.
//!
//! D2 exception: the failing sealer and store are typed stand-ins; the working sealer and store are
//! those of `app::platform::compression`.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use futures_util::future::BoxFuture;
use litellm_app::platform::compression::OriginalsVault;
use litellm_domain::ids::{ApiKeyId, OrgId, TeamId};
use litellm_ports::blob::{ChunkSealer, SealFailure};
use litellm_ports::compression::{OriginalsError, OriginalsStore};
use litellm_ports::plugin::PrincipalSummary;
use ulid::Ulid;

use super::compression::{Sealer, Store};

struct StaleSealer;

impl ChunkSealer for StaleSealer {
    fn seal<'a>(
        &'a self,
        _team: TeamId,
        _aad: &'a [u8],
        _plain: &'a [u8],
    ) -> BoxFuture<'a, Result<Vec<u8>, SealFailure>> {
        Box::pin(async { Err(SealFailure::StaleKek) })
    }

    fn open<'a>(
        &'a self,
        _team: TeamId,
        _aad: &'a [u8],
        _sealed: &'a [u8],
    ) -> BoxFuture<'a, Result<Vec<u8>, SealFailure>> {
        Box::pin(async { Err(SealFailure::Failed) })
    }
}

struct DownStore;

impl OriginalsStore for DownStore {
    fn put<'a>(
        &'a self,
        _team: TeamId,
        _call: &'a str,
        _sealed: &'a [u8],
        _ttl: Duration,
    ) -> BoxFuture<'a, Result<(), OriginalsError>> {
        Box::pin(async { Err(OriginalsError::Unavailable) })
    }

    fn get<'a>(
        &'a self,
        _team: TeamId,
        _call: &'a str,
    ) -> BoxFuture<'a, Result<Option<Vec<u8>>, OriginalsError>> {
        Box::pin(async { Err(OriginalsError::Unavailable) })
    }
}

fn who(team: TeamId) -> PrincipalSummary {
    PrincipalSummary {
        key_id: ApiKeyId::new(Ulid::new()),
        team_id: Some(team),
        org_id: Some(OrgId::new(Ulid::new())),
    }
}

fn originals() -> BTreeMap<String, String> {
    BTreeMap::from([("message_0".to_owned(), "the original".to_owned())])
}

#[tokio::test]
async fn originals_that_cannot_be_sealed_are_not_stored() {
    let store = Arc::new(Store::default());
    let vault = OriginalsVault::new(store.clone(), Arc::new(StaleSealer), "cmp");
    let team = TeamId::new(Ulid::new());
    let stored = vault
        .put(
            &who(team),
            team,
            "call1",
            &originals(),
            Duration::from_secs(60),
        )
        .await;
    assert!(!stored);
    assert!(store.is_empty());
}

#[tokio::test]
async fn a_store_that_cannot_be_read_makes_the_originals_unreadable() {
    let vault = OriginalsVault::new(Arc::new(DownStore), Arc::new(Sealer), "cmp");
    let team = TeamId::new(Ulid::new());
    let caller = who(team);
    assert!(
        !vault
            .put(
                &caller,
                team,
                "call1",
                &originals(),
                Duration::from_secs(60)
            )
            .await
    );
    let read = vault.get(&caller, team, "call1").await;
    assert!(
        matches!(read, Err(ref error) if error.to_string() == "the originals of the call cannot be read")
    );
}

#[tokio::test]
async fn originals_round_trip_for_their_caller_and_are_gone_for_another_key() {
    let vault = OriginalsVault::new(Arc::new(Store::default()), Arc::new(Sealer), "cmp");
    let team = TeamId::new(Ulid::new());
    let caller = who(team);
    assert!(
        vault
            .put(
                &caller,
                team,
                "call1",
                &originals(),
                Duration::from_secs(60)
            )
            .await
    );
    assert_eq!(
        vault.get(&caller, team, "call1").await.unwrap(),
        Some(originals())
    );
    assert_eq!(vault.get(&who(team), team, "call1").await.unwrap(), None);
    assert_eq!(vault.get(&caller, team, "call2").await.unwrap(), None);
}
