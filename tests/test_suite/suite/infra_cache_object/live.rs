//! The object store L2 cache against real stores (design §8.5, plan P9 Task 37 and Task 56 Step
//! 3): path-style S3 with SigV4 from the host credential chain, the GCS XML API under a service
//! account or ADC, and Azure Blob under a service principal or the default chain. Each case writes
//! one entry of a fresh team, reads it back, checks another team cannot read it, flushes the team
//! and finds the entry gone. Without the variables a case is skipped and recorded in
//! `skipped.tsv`; each is a debt in `docs/parity/live_debts.toml` until it runs.

use std::num::NonZeroU32;
use std::sync::Arc;

use bytes::Bytes;
use litellm_app::SystemClock;
use litellm_infra_cache_object::azure_blob::AzureStorageToken;
use litellm_infra_cache_object::gcs::GCS_SCOPE;
use litellm_infra_cache_object::{
    AzureBlobCacheStore, AzureBlobConfig, GcsCacheStore, GcsConfig, S3CacheStore, S3Config,
};
use litellm_infra_cloud_auth::aws::{AwsAuth, AwsAuthConfig};
use litellm_infra_cloud_auth::azure::{AzureAuth, AzureCloud};
use litellm_infra_cloud_auth::gcp::GcpAuth;
use litellm_ports::cache::{CacheEntry, CacheKey, CacheStore};
use litellm_ports::cache_admin::TeamFlush;
use litellm_test_suite::fake_s3::egress_to;
use litellm_test_suite::live;
use litellm_util::secret::SecretValue;
use url::Url;

use super::{key, limits, team};

const GCS_ENDPOINT: &str = "https://storage.googleapis.com";

/// An entry stored now with a five minute lifetime, so the read is not an expiry.
fn fresh(payload: &[u8]) -> CacheEntry {
    CacheEntry {
        payload: Bytes::copy_from_slice(payload),
        stored_at_ms: u64::try_from(jiff::Timestamp::now().as_millisecond()).unwrap(),
        ttl_s: NonZeroU32::new(300).unwrap(),
    }
}

/// Put, read back, another team's miss, team flush and the miss after it.
async fn round_trip<S: CacheStore + TeamFlush>(store: &S) {
    let mine = team();
    let k = key(mine, 0x5a);
    let stored = fresh(&(0..=255u8).collect::<Vec<u8>>());
    store.put(&k, stored.clone()).await.unwrap();
    let got = store.get(&k).await.unwrap().unwrap();
    assert_eq!(got.payload, stored.payload);
    assert_eq!(got.stored_at_ms, stored.stored_at_ms);
    assert!(got.ttl_s <= stored.ttl_s);
    let other = CacheKey {
        team: team(),
        digest: k.digest,
    };
    assert_eq!(
        store.get(&other).await,
        Ok(None),
        "another team reads nothing"
    );
    assert_eq!(store.flush_team(mine).await, Ok(1));
    assert_eq!(store.get(&k).await, Ok(None));
}

#[tokio::test]
async fn s3_store_round_trips_and_flushes_one_team_on_a_real_bucket() {
    let case = litellm_test_suite::test_id!();
    let Some(env) = live::require(
        &case,
        &[
            "LITELLM_TEST_S3_ENDPOINT",
            "LITELLM_TEST_S3_REGION",
            "LITELLM_TEST_S3_BUCKET",
        ],
    )
    .unwrap() else {
        return;
    };
    let endpoint = Url::parse(&env["LITELLM_TEST_S3_ENDPOINT"]).unwrap();
    let region = env["LITELLM_TEST_S3_REGION"].clone();
    let auth = AwsAuth::new(AwsAuthConfig {
        region: region.clone(),
        static_keys: None,
        role_arn: live::optional("LITELLM_TEST_S3_ROLE_ARN").unwrap(),
        external_id: None,
    })
    .unwrap();
    let store = S3CacheStore::new(
        S3Config {
            endpoint: endpoint.clone(),
            region,
            bucket: env["LITELLM_TEST_S3_BUCKET"].clone(),
        },
        Arc::new(auth),
        egress_to(&endpoint).unwrap(),
        Arc::new(SystemClock),
        limits(1 << 20),
    );
    round_trip(&store).await;
}

#[tokio::test]
async fn gcs_store_round_trips_and_flushes_one_team_on_a_real_bucket() {
    let case = litellm_test_suite::test_id!();
    let Some(env) = live::require(&case, &["LITELLM_TEST_GCS_BUCKET"]).unwrap() else {
        return;
    };
    let endpoint = Url::parse(GCS_ENDPOINT).unwrap();
    let scopes = [GCS_SCOPE];
    let auth = match live::optional("LITELLM_TEST_GCS_SERVICE_ACCOUNT_JSON").unwrap() {
        Some(json) => GcpAuth::from_service_account_json(&SecretValue::new(json), &scopes),
        None => GcpAuth::application_default(&scopes),
    }
    .unwrap();
    let store = GcsCacheStore::new(
        GcsConfig {
            endpoint: endpoint.clone(),
            bucket: env["LITELLM_TEST_GCS_BUCKET"].clone(),
        },
        Arc::new(auth),
        egress_to(&endpoint).unwrap(),
        Arc::new(SystemClock),
        limits(1 << 20),
    );
    round_trip(&store).await;
}

#[tokio::test]
async fn azure_blob_store_round_trips_and_flushes_one_team_on_a_real_container() {
    let case = litellm_test_suite::test_id!();
    let Some(env) = live::require(
        &case,
        &[
            "LITELLM_TEST_AZURE_BLOB_ENDPOINT",
            "LITELLM_TEST_AZURE_BLOB_CONTAINER",
        ],
    )
    .unwrap() else {
        return;
    };
    let endpoint = Url::parse(&env["LITELLM_TEST_AZURE_BLOB_ENDPOINT"]).unwrap();
    let auth = match (
        live::optional("LITELLM_TEST_AZURE_TENANT_ID").unwrap(),
        live::optional("LITELLM_TEST_AZURE_CLIENT_ID").unwrap(),
        live::optional("LITELLM_TEST_AZURE_CLIENT_SECRET").unwrap(),
    ) {
        (Some(tenant), Some(client), Some(secret)) => AzureAuth::client_secret(
            &tenant,
            &client,
            &SecretValue::new(secret),
            AzureCloud::Public,
        ),
        _ => AzureAuth::default_chain(),
    }
    .unwrap();
    let store = AzureBlobCacheStore::new(
        AzureBlobConfig {
            endpoint: endpoint.clone(),
            container: env["LITELLM_TEST_AZURE_BLOB_CONTAINER"].clone(),
        },
        Arc::new(AzureStorageToken(Arc::new(auth))),
        egress_to(&endpoint).unwrap(),
        Arc::new(SystemClock),
        limits(1 << 20),
    );
    round_trip(&store).await;
}
