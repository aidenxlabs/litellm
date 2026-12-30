//! The snapshot readers of the price and beta header catalogs (design §8.8, §8.23.19) over a
//! snapshot loaded from real PostgreSQL with the embedded documents: a price version other than
//! the active one prices nothing, and a snapshot that holds no beta header catalog strips every
//! beta (fail closed).

use std::sync::Arc;
use std::time::Duration;

use litellm_app::catalog::{SnapshotBetaPlacements, SnapshotPrices, lookup, model_names};
use litellm_app::config::{ReloadConfig, Reloader, SnapshotHandle};
use litellm_app::platform::beta_headers::summary_of;
use litellm_app::{SystemClock, UlidGen};
use litellm_domain::catalog::beta_headers::{Placed, Placement, parse, place};
use litellm_domain::cost::catalog::{CatalogDocument, parse_document};
use litellm_domain::cost::version::{OverridesRevision, PriceVersion};
use litellm_domain::ids::{CatalogVersionId, DeploymentId, ModelGroupId};
use litellm_domain::router::policy::{DeploymentParams, Endpoint};
use litellm_infra_catalog::embedded::{EMBEDDED_BETA_HEADERS, EMBEDDED_PRICE_CATALOG};
use litellm_infra_postgres::catalog::PgCatalogStore;
use litellm_infra_postgres::pools::{PgPools, PoolsConfig};
use litellm_infra_postgres::snapshot::PgSnapshotSource;
use litellm_ports::admin::CatalogModels;
use litellm_ports::catalog::{CatalogStore, DocKind};
use litellm_ports::config::DeploymentRow;
use litellm_ports::provider::{BetaPlacements, PriceLookup, ProviderId};
use litellm_test_suite::pg::{TestDb, test_pool_sizes};
use litellm_util::secret::SecretValue;
use ulid::Ulid;
use url::Url;

use crate::support::bounded;

const BEDROCK_BETA: &str = "advanced-tool-use-2025-11-20";

struct Loaded {
    _db: TestDb,
    pools: PgPools,
    handle: SnapshotHandle,
}

/// A database whose active catalogs of `kinds` are the embedded ones, and the snapshot an instance
/// loads from it.
async fn loaded(case: &str, kinds: &[DocKind]) -> Loaded {
    let db = TestDb::fresh(case).unwrap();
    let pools = PgPools::connect(&PoolsConfig {
        url: SecretValue::new(db.url()),
        read_replica_url: None,
        sizes: test_pool_sizes(),
        acquire_timeout: Duration::from_secs(5),
        analytics_statement_timeout: Duration::from_secs(30),
        admission_statement_timeout: Duration::from_secs(30),
        application_name: "litellm-test-catalog-edges".to_owned(),
        close_timeout: Duration::from_secs(30),
    })
    .await
    .unwrap();
    let store = PgCatalogStore::new(&pools, Arc::new(UlidGen));
    if kinds.contains(&DocKind::PriceCatalog) {
        let price = parse_document(EMBEDDED_PRICE_CATALOG).unwrap();
        store
            .upsert_embedded(DocKind::PriceCatalog, EMBEDDED_PRICE_CATALOG, &price, &[])
            .await
            .unwrap();
    }
    if kinds.contains(&DocKind::BetaHeaders) {
        let catalog = parse(EMBEDDED_BETA_HEADERS).unwrap();
        store
            .upsert_embedded_raw(
                DocKind::BetaHeaders,
                EMBEDDED_BETA_HEADERS,
                &summary_of(&catalog),
            )
            .await
            .unwrap();
    }
    let (mut reloader, handle) = Reloader::new(
        PgSnapshotSource::new(
            &pools,
            SecretValue::new(db.url()),
            format!("litellm-test-catalog-edges-{}", Ulid::new()),
        ),
        PgCatalogStore::new(&pools, Arc::new(UlidGen)),
        SystemClock,
        ReloadConfig {
            check_interval: Duration::from_secs(3600),
            deadline: Duration::from_secs(120),
        },
    );
    reloader.start().await.unwrap();
    Loaded {
        _db: db,
        pools,
        handle,
    }
}

fn openai_row() -> DeploymentRow {
    DeploymentRow {
        id: DeploymentId::new(Ulid::new()),
        model_group_id: ModelGroupId::new(Ulid::new()),
        owner_org: None,
        provider: "openai".to_owned(),
        endpoint: Endpoint::Url {
            base_url: Url::parse("https://upstream.example/v1").unwrap(),
        },
        upstream_model: "gpt-4o".to_owned(),
        protocol: None,
        weight: 1,
        region: None,
        tags: Vec::new(),
        params: DeploymentParams::default(),
        credential_id: None,
        enabled: true,
        version: 1,
        rpm: None,
        tpm: None,
        ptu_count: None,
        cost_per_ptu_per_hour: None,
        subscription_account: None,
        lar1_type: None,
    }
}

#[tokio::test]
async fn snapshot_prices_price_a_model_only_under_the_active_catalog_version() {
    bounded(async {
        let l = loaded("catalog_edges_prices", &[DocKind::PriceCatalog]).await;
        let snapshot = l.handle.load();
        let active = snapshot
            .global
            .active_catalog
            .as_ref()
            .expect("the embedded catalog is the active version")
            .id;
        let version = PriceVersion {
            catalog: active,
            overrides: OverridesRevision(snapshot.global.overrides_revision),
        };
        let other = PriceVersion {
            catalog: CatalogVersionId::new(Ulid::new()),
            ..version
        };
        let prices = SnapshotPrices::new(l.handle.clone());
        let openai = ProviderId("openai".to_owned());
        let at = jiff::Timestamp::now();

        let found = prices.model(&version, &openai, "gpt-4o");
        assert_eq!(
            found.as_deref(),
            snapshot.entry_for(None, "openai", "gpt-4o", None).as_ref(),
            "the active version prices the model with the catalog row of its provider"
        );
        assert!(found.is_some());
        assert_eq!(
            prices.model(&version, &openai, "no-such-model-in-any-catalog"),
            None,
            "a model the catalog does not hold is unpriced"
        );
        assert_eq!(
            prices.model(&other, &openai, "gpt-4o"),
            None,
            "another catalog version is not held, so its models are unpriced"
        );
        assert_eq!(prices.model_at(&other, &openai, "gpt-4o", at), None);
        assert_eq!(
            prices.model_for(&other, &openai_row(), &openai, "gpt-4o", at),
            None
        );
        l.pools.close().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn beta_placements_strip_every_beta_when_the_snapshot_holds_no_beta_catalog() {
    bounded(async {
        let l = loaded("catalog_edges_no_beta", &[DocKind::PriceCatalog]).await;
        assert!(
            l.handle.load().beta_headers.is_none(),
            "no beta header catalog version is active"
        );
        let placements = SnapshotBetaPlacements::new(l.handle.clone());
        assert_eq!(
            placements.placement("bedrock", BEDROCK_BETA),
            Placement::Strip
        );
        assert_eq!(
            placements.placed("bedrock", BEDROCK_BETA),
            Placed::default(),
            "with no catalog the beta travels neither in a header nor in the body"
        );
        assert_eq!(
            format!("{placements:?}"),
            "SnapshotBetaPlacements { .. }",
            "the debug form names no snapshot content"
        );
        l.pools.close().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn beta_placements_place_a_beta_as_the_active_beta_catalog_says() {
    bounded(async {
        let l = loaded(
            "catalog_edges_beta",
            &[DocKind::PriceCatalog, DocKind::BetaHeaders],
        )
        .await;
        let snapshot = l.handle.load();
        let catalog = snapshot
            .beta_headers
            .as_ref()
            .expect("the embedded beta header catalog is the active version");
        let placements = SnapshotBetaPlacements::new(l.handle.clone());
        let placed = placements.placed("bedrock", BEDROCK_BETA);
        assert_eq!(placed, place(catalog, "bedrock", BEDROCK_BETA));
        assert_ne!(
            placed,
            Placed::default(),
            "the embedded catalog maps this beta for Bedrock"
        );
        l.pools.close().await.unwrap();
    })
    .await;
}

fn catalog_of(rows: &[(&str, Option<&str>)]) -> CatalogDocument {
    let rows: serde_json::Map<String, serde_json::Value> = rows
        .iter()
        .map(|(name, provider)| {
            let mut row = serde_json::json!({"input_cost_per_token": 1e-6});
            if let Some(provider) = provider {
                row["litellm_provider"] = serde_json::json!(provider);
            }
            ((*name).to_owned(), row)
        })
        .collect();
    parse_document(serde_json::Value::Object(rows).to_string().as_bytes()).unwrap()
}

#[test]
fn a_provider_is_offered_its_own_models_by_the_name_it_calls_them() {
    let catalog = catalog_of(&[
        ("mistral/mistral-small", Some("mistral")),
        ("mistral-small", Some("mistral")),
        ("mistral-large", Some("mistral")),
        ("vertex_ai/meta/llama", Some("vertex_ai-llama_models")),
        ("gemini-pro", Some("vertex_ai-language-models")),
        ("azure/gpt-4o", Some("azure")),
        ("azure_ai/grok", Some("azure_ai")),
        ("gpt-4o", Some("openai")),
        ("github/phi", Some("github")),
        ("only-an-override", None),
    ]);
    let names = |provider| model_names(&catalog, provider);
    assert_eq!(
        names(Some("mistral")),
        ["mistral-large", "mistral-small"],
        "sorted, and once when the catalog holds it with and without the prefix"
    );
    assert_eq!(names(Some("vertex_ai")), ["gemini-pro", "meta/llama"]);
    assert_eq!(
        names(Some("azure_ai")),
        ["gpt-4o", "grok"],
        "a name under the prefix of another provider is not one azure_ai knows"
    );
    // These three take the price of any row, which does not make every model one of theirs.
    assert_eq!(names(Some("github")), ["phi"]);
    assert_eq!(names(Some("nadir")), [""; 0]);
    assert_eq!(names(Some("litellm_proxy")), [""; 0]);
    assert_eq!(names(Some("cohere")), [""; 0]);
    assert_eq!(
        names(None),
        [
            "azure/gpt-4o",
            "azure_ai/grok",
            "gemini-pro",
            "github/phi",
            "gpt-4o",
            "mistral-large",
            "mistral-small",
            "mistral/mistral-small",
            "vertex_ai/meta/llama",
        ],
        "the keys as the catalog has them, without a row that names no provider"
    );
}

#[test]
fn every_model_offered_for_a_provider_of_the_real_catalog_is_priced_for_it() {
    let catalog = parse_document(EMBEDDED_PRICE_CATALOG).unwrap();
    let mut providers: std::collections::BTreeSet<&str> = catalog
        .models()
        .filter_map(|name| catalog.entry(name)?.capabilities.provider.as_deref())
        .collect();
    providers.extend(["vertex_ai", "litellm_proxy", "github", "nadir"]);
    let mut offered = 0;
    for provider in providers {
        for name in model_names(&catalog, Some(provider)) {
            assert!(
                lookup(&catalog, provider, &name).is_some(),
                "{provider} is offered {name}, which it is not priced for"
            );
            offered += 1;
        }
    }
    assert!(offered > 1000, "only {offered} models are offered");
    assert!(model_names(&catalog, Some("mistral")).contains(&"mistral-small-latest".to_owned()));
}

#[tokio::test]
async fn the_models_offered_are_those_of_the_active_catalog() {
    bounded(async {
        let l = loaded("catalog_edges_models", &[DocKind::PriceCatalog]).await;
        let models = SnapshotPrices::new(l.handle.clone());
        let embedded = parse_document(EMBEDDED_PRICE_CATALOG).unwrap();
        assert_eq!(
            models.names(Some("openai")),
            model_names(&embedded, Some("openai"))
        );
        assert_eq!(models.names(None), model_names(&embedded, None));
        assert!(!models.names(None).is_empty());
        l.pools.close().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn no_model_is_offered_without_an_active_catalog() {
    bounded(async {
        let l = loaded("catalog_edges_no_catalog", &[]).await;
        assert!(l.handle.load().global.active_catalog.is_none());
        let models = SnapshotPrices::new(l.handle.clone());
        assert_eq!(models.names(Some("openai")), [""; 0]);
        assert_eq!(models.names(None), [""; 0]);
        l.pools.close().await.unwrap();
    })
    .await;
}
