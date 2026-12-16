//! The semantic stores against real servers (design §8.5, plan P9 Task 36 and Task 56 Step 3): a
//! real Qdrant (collection creation with the first vector's dimension, the namespace and expiry
//! filters, `score_threshold` on cosine, the API key header) and a real Valkey (the namespace
//! scripts, `TIME` inside a script, eviction at the per-namespace cap). Without the variables a
//! case is skipped and recorded in `skipped.tsv`; each is a debt in
//! `docs/parity/live_debts.toml` until it runs.

use std::sync::Arc;
use std::time::{Duration, Instant};

use litellm_app::SystemClock;
use litellm_infra_cache_semantic::{
    FlushScan, QdrantConfig, QdrantSemanticStore, RedisSemanticStore,
};
use litellm_infra_redis::{KeySpace, RedisClient, RedisConfig, RedisMode, RedisStatus};
use litellm_ports::semantic_cache::{EntryId, SemanticStore};
use litellm_test_suite::fake_s3::egress_to;
use litellm_test_suite::live;
use litellm_util::secret::SecretValue;
use ulid::Ulid;
use url::Url;

use super::{entry, namespace, team};

/// The collection the live Qdrant case writes; every point it writes is removed by the team flush
/// at the end, so the collection stays with dimension 3 and no points.
const QDRANT_COLLECTION: &str = "litellm_live_semantic";
/// The per-namespace cap of the live Valkey case: the third entry evicts one.
const VALKEY_CAP: usize = 2;

/// Ranking, namespace isolation, delete and team flush on `store`, with a fresh team so that
/// nothing another run left behind is counted.
async fn ranks_isolates_and_flushes(store: &impl SemanticStore) {
    let (mine, theirs) = (team(), team());
    let ns = namespace(mine, 1);
    store
        .put(&ns, entry(1, &[1.0, 0.0, 0.0], b"exact", 300))
        .await
        .unwrap();
    store
        .put(&ns, entry(2, &[0.0, 1.0, 0.0], b"far", 300))
        .await
        .unwrap();
    let hits = store.search(&ns, &[1.0, 0.0, 0.0], 10, 0.5).await.unwrap();
    let payloads: Vec<&[u8]> = hits.iter().map(|hit| hit.payload.as_ref()).collect();
    assert_eq!(
        payloads,
        [b"exact".as_ref()],
        "only the entry above the threshold"
    );
    assert_eq!(hits[0].id, EntryId([1; 16]));
    assert!(
        (hits[0].score - 1.0).abs() < 1e-4,
        "cosine of equal vectors"
    );
    for other in [namespace(theirs, 1), namespace(mine, 2)] {
        assert!(
            store
                .search(&other, &[1.0, 0.0, 0.0], 10, -1.0)
                .await
                .unwrap()
                .is_empty(),
            "another namespace sees nothing"
        );
    }
    store.delete(&ns, EntryId([1; 16])).await.unwrap();
    let left = store.search(&ns, &[1.0, 0.0, 0.0], 10, -1.0).await.unwrap();
    assert_eq!(left.len(), 1, "delete removed one entry");
    assert_eq!(store.flush_team(mine).await, Ok(1));
    assert!(
        store
            .search(&ns, &[1.0, 0.0, 0.0], 10, -1.0)
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn qdrant_store_ranks_isolates_and_flushes_on_a_real_server() {
    let case = litellm_test_suite::test_id!();
    let Some(env) = live::require(&case, &["LITELLM_TEST_QDRANT_URL"]).unwrap() else {
        return;
    };
    let endpoint = Url::parse(&env["LITELLM_TEST_QDRANT_URL"]).unwrap();
    let store = QdrantSemanticStore::new(
        QdrantConfig {
            endpoint: endpoint.clone(),
            collection: QDRANT_COLLECTION.to_owned(),
            api_key: live::optional("LITELLM_TEST_QDRANT_API_KEY")
                .unwrap()
                .map(SecretValue::new),
        },
        egress_to(&endpoint).unwrap(),
        Arc::new(SystemClock),
    );
    ranks_isolates_and_flushes(&store).await;
}

#[tokio::test]
async fn valkey_store_ranks_isolates_evicts_and_flushes_on_a_real_server() {
    let case = litellm_test_suite::test_id!();
    let Some(env) = live::require(&case, &["LITELLM_TEST_VALKEY_URL"]).unwrap() else {
        return;
    };
    let prefix = format!("live:{}:", Ulid::new().to_string().to_lowercase());
    let mut config = RedisConfig::new(RedisMode::Single {
        url: SecretValue::new(env["LITELLM_TEST_VALKEY_URL"].clone()),
    });
    config.key_prefix = prefix.clone();
    let client = RedisClient::connect_lazy(config);
    let deadline = Instant::now() + Duration::from_secs(10);
    while client.status() != RedisStatus::Up {
        assert!(Instant::now() < deadline, "the Valkey client never came up");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let store = RedisSemanticStore::new(
        client,
        KeySpace::new(&prefix),
        VALKEY_CAP,
        FlushScan {
            count: 100,
            steps_per_call: 10,
        },
    );
    ranks_isolates_and_flushes(&store).await;

    let mine = team();
    let ns = namespace(mine, 3);
    for (id, vector) in [(1u8, [1.0f32, 0.0]), (2, [0.9, 0.436]), (3, [0.0, 1.0])] {
        store
            .put(&ns, entry(id, &vector, b"capped", 300))
            .await
            .unwrap();
    }
    let kept = store.search(&ns, &[1.0, 0.0], 10, -1.0).await.unwrap();
    assert_eq!(
        kept.len(),
        VALKEY_CAP,
        "the namespace keeps at most its cap"
    );
    assert_eq!(
        store.flush_team(mine).await,
        Ok(u64::try_from(VALKEY_CAP).unwrap())
    );
}
