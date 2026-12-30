//! Price catalog use cases (design §8.8).

mod refresh;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use litellm_domain::catalog::beta_headers::{self, Placed, Placement};
use litellm_domain::cost::catalog::{Capabilities, CatalogDocument, CatalogEntry};
use litellm_domain::cost::version::PriceVersion;
use litellm_ports::admin::CatalogModels;
use litellm_ports::config::DeploymentRow;
use litellm_ports::provider::{BetaPlacements, PriceLookup, ProviderId, upstream_model_of};

use crate::config::SnapshotHandle;
use crate::providers::aliases::AliasTable;

pub use refresh::CatalogRefreshJob;

/// The catalog row of `model` served by `provider`, in the reference's order (`litellm/utils.py`
/// `_model_cost_lookup_order`): the name the catalog gives it under its provider
/// (`mistral/mistral-small-latest`), else the model's own name. Only a row of that provider
/// counts (ruling 204, [`Capabilities::serves`](litellm_domain::cost::catalog::Capabilities::serves)):
/// a bare name another provider's row holds leaves the model unpriced.
pub fn lookup<'a>(
    catalog: &'a CatalogDocument,
    provider: &str,
    model: &str,
) -> Option<&'a CatalogEntry> {
    let own = |entry: &&CatalogEntry| entry.capabilities.serves(provider);
    catalog
        .entry(&format!("{provider}/{model}"))
        .filter(own)
        .or_else(|| catalog.entry(model).filter(own))
}

/// The models of `catalog` that can be offered for `provider`, each by the name a deployment of it
/// gives as its upstream model, so that [`lookup`] finds its price; without a provider every model,
/// by the name the catalog has it under. A row that names no provider is a price override, not a
/// model of the catalog. Sorted, each once.
pub fn model_names(catalog: &CatalogDocument, provider: Option<&str>) -> Vec<String> {
    let names: BTreeSet<&str> = catalog
        .models()
        .filter_map(|name| {
            let row = &catalog.entry(name)?.capabilities;
            match provider {
                Some(provider) => name_for(row, name, provider),
                None => row.provider.is_some().then_some(name),
            }
        })
        .collect();
    names.into_iter().map(str::to_owned).collect()
}

/// What `provider` calls the model whose catalog row `row` is under `name`: the name without the
/// prefix of the provider. `None` for a model that is not offered for it, and for a name under the
/// prefix of the other provider the row names (`azure/gpt-4o` for `azure_ai`).
fn name_for<'a>(row: &Capabilities, name: &'a str, provider: &str) -> Option<&'a str> {
    let under = |prefix: &str| name.strip_prefix(prefix)?.strip_prefix('/');
    if !row.offered_by(provider) {
        return None;
    }
    under(provider).or_else(|| {
        let foreign = row.provider.as_deref().and_then(under).is_some();
        (!foreign).then_some(name)
    })
}

/// `document` with every row naming its provider by the id deployments carry: a row of an alias
/// spelling (`cohere_chat`) is a row of the provider the alias stands for (`cohere`), so
/// [`lookup`] finds it for that provider.
pub(crate) fn provider_named(
    document: Arc<CatalogDocument>,
    aliases: &AliasTable,
) -> Arc<CatalogDocument> {
    let ids: BTreeMap<String, String> = aliases
        .providers()
        .into_iter()
        .map(|(name, id)| (name, id.0))
        .collect();
    if ids.is_empty() {
        return document;
    }
    Arc::new(Arc::unwrap_or_clone(document).with_provider_ids(&ids))
}

/// The catalog rows of the snapshot's active catalog version, for the adapters' cost bounds. A
/// version other than the active one is not held, so its models are unpriced (fail closed).
#[derive(Clone)]
pub struct SnapshotPrices {
    snapshot: SnapshotHandle,
}

impl SnapshotPrices {
    pub fn new(snapshot: SnapshotHandle) -> SnapshotPrices {
        SnapshotPrices { snapshot }
    }
}

impl PriceLookup for SnapshotPrices {
    fn model(
        &self,
        version: &PriceVersion,
        provider: &ProviderId,
        model: &str,
    ) -> Option<Arc<CatalogEntry>> {
        let snapshot = self.snapshot.load();
        let active = snapshot.global.active_catalog.as_ref()?;
        if active.id != version.catalog {
            return None;
        }
        snapshot
            .entry_for(None, provider.0.as_str(), model, None)
            .map(Arc::new)
    }

    fn model_at(
        &self,
        version: &PriceVersion,
        provider: &ProviderId,
        model: &str,
        at: jiff::Timestamp,
    ) -> Option<Arc<CatalogEntry>> {
        let snapshot = self.snapshot.load();
        let active = snapshot.global.active_catalog.as_ref()?;
        if active.id != version.catalog {
            return None;
        }
        let markup = snapshot.adjustment_for(provider.0.as_str(), None, at);
        snapshot
            .entry_for(None, provider.0.as_str(), model, markup)
            .map(Arc::new)
    }

    fn model_for(
        &self,
        version: &PriceVersion,
        row: &DeploymentRow,
        provider: &ProviderId,
        model: &str,
        at: jiff::Timestamp,
    ) -> Option<Arc<CatalogEntry>> {
        let snapshot = self.snapshot.load();
        let active = snapshot.global.active_catalog.as_ref()?;
        if active.id != version.catalog {
            return None;
        }
        let markup = snapshot.adjustment_for(&row.provider, Some(row.model_group_id), at);
        snapshot
            .entry_for(row.owner_org, provider.0.as_str(), model, markup)
            .map(Arc::new)
    }
}

impl CatalogModels for SnapshotPrices {
    fn names(&self, provider: Option<&str>) -> Vec<String> {
        self.snapshot
            .load()
            .catalog_for(None)
            .map(|catalog| model_names(catalog, provider))
            .unwrap_or_default()
    }
}

/// The active beta header catalog of the snapshot, read at call time so a new version applies
/// without a restart. No catalog loaded: every beta is stripped (fail closed).
#[derive(Clone)]
pub struct SnapshotBetaPlacements {
    snapshot: SnapshotHandle,
}

impl SnapshotBetaPlacements {
    pub fn new(snapshot: SnapshotHandle) -> SnapshotBetaPlacements {
        SnapshotBetaPlacements { snapshot }
    }
}

impl std::fmt::Debug for SnapshotBetaPlacements {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SnapshotBetaPlacements")
            .finish_non_exhaustive()
    }
}

impl BetaPlacements for SnapshotBetaPlacements {
    fn placement(&self, provider: &str, beta: &str) -> Placement {
        match &self.snapshot.load().beta_headers {
            Some(catalog) => beta_headers::resolve(catalog, provider, beta),
            None => Placement::Strip,
        }
    }

    fn placed(&self, provider: &str, beta: &str) -> Placed {
        match &self.snapshot.load().beta_headers {
            Some(catalog) => beta_headers::place(catalog, provider, beta),
            None => Placed::default(),
        }
    }
}

/// Whether the catalog prices `captured` as served by `deployment`, the one test a wildcard group
/// serves a model by (§8.4.2.2, user ruling 2026-12-06): the request path refuses a model it fails
/// and `/v1/models` lists only models it holds.
pub fn prices_capture(
    catalog: Option<&CatalogDocument>,
    deployment: &DeploymentRow,
    captured: &str,
) -> bool {
    catalog.is_some_and(|catalog| {
        lookup(
            catalog,
            &deployment.provider,
            &upstream_model_of(deployment, Some(captured)),
        )
        .is_some()
    })
}
