//! `GET /v1/models` and `GET /v1/models/{id}` (design §8.4.2.4, §8.11): the model groups a
//! principal may use, wildcard groups expanded into the models they serve, each entry carrying
//! the `x_litellm` facts of the price catalog. A group the principal may not use does not exist
//! for it: it is neither listed nor distinguishable from an unknown name.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use futures_util::future::BoxFuture;
use litellm_domain::admission::models::{Discover, ModelGroupKind, Resolution, WildcardPolicy};
use litellm_domain::cost::catalog::{CatalogDocument, CatalogEntry};
use litellm_domain::cost::meter::{InputUnit, Meter, OutputUnit, TokenKind};
use litellm_domain::cost::price::{Price, When};
use litellm_domain::ids::DeploymentId;
use litellm_domain::router::health::HealthState;
use litellm_domain::router::policy::CAPTURE_PLACEHOLDER;
use litellm_ports::clock::Clock;
use litellm_ports::config::{DeploymentRow, ModelGroupRow};
use litellm_ports::health::HealthKey;
use litellm_ports::models::DiscoveryRepo;
use litellm_ports::provider::upstream_model_of;
use rust_decimal::Decimal;
use serde::Serialize;

use crate::admission::AdmissionFailure;
use crate::auth::{Principal, resolve_requested_model};
use crate::catalog::{lookup, prices_capture};
use crate::config::{Snapshot, SnapshotHandle};
use crate::error::AppError;
use crate::router::health::HealthView;
use crate::router::{group_deployments, group_row};

const TOKENS_PER_MTOK: Decimal = Decimal::from_parts(1_000_000, 0, 0, false, 0);
const OWNED_BY: &str = "litellm";

/// The catalog facts of a model (§8.27.2). A fact the catalog does not state is absent.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct XLitellm {
    pub mode: Option<String>,
    /// The endpoint paths the catalog lists for the model; empty when it lists none.
    pub supported_endpoints: Vec<String>,
    pub max_input_tokens: Option<u64>,
    pub max_output_tokens: Option<u64>,
    #[serde(serialize_with = "price_number")]
    pub input_cost_per_mtok: Option<Decimal>,
    #[serde(serialize_with = "price_number")]
    pub output_cost_per_mtok: Option<Decimal>,
    pub capabilities: Vec<String>,
    /// The capabilities the catalog states the model does not have; one the catalog does not mention
    /// is in neither list.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub unsupported_capabilities: Vec<String>,
}

/// A price as a JSON number, exact to its last digit: the `x_litellm` prices are numbers on the
/// wire (`litellm_protocol::models::LitellmModelInfo`, §8.27.2), and `Decimal` serializes as a string.
fn price_number<S: serde::Serializer>(price: &Option<Decimal>, out: S) -> Result<S::Ok, S::Error> {
    match price {
        Some(price) => price
            .normalize()
            .to_string()
            .parse::<serde_json::Number>()
            .map_err(serde::ser::Error::custom)?
            .serialize(out),
        None => out.serialize_none(),
    }
}

/// One base-tier online rate of the catalog entry.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PriceRow {
    pub meter: Meter,
    pub per_unit: Decimal,
}

/// The full model information of `?expand=model_info` (appendix A.4.1).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ModelInfo {
    pub provider: Option<String>,
    pub mode: Option<String>,
    pub max_input_tokens: Option<u64>,
    pub max_output_tokens: Option<u64>,
    pub capabilities: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub unsupported_capabilities: Vec<String>,
    pub prices: Vec<PriceRow>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Model {
    pub id: String,
    pub object: &'static str,
    pub created: i64,
    pub owned_by: &'static str,
    pub x_litellm: XLitellm,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model_info: Option<ModelInfo>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ModelList {
    pub object: &'static str,
    pub data: Vec<Model>,
}

/// The model listing as the HTTP edge uses it (`Models`' methods).
pub trait ModelListing: Send + Sync {
    fn list<'a>(
        &'a self,
        p: &'a Principal,
        expand: bool,
    ) -> BoxFuture<'a, Result<ModelList, AppError>>;

    fn get<'a>(
        &'a self,
        p: &'a Principal,
        id: &'a str,
        expand: bool,
    ) -> BoxFuture<'a, Result<Model, AppError>>;
}

impl<D: DiscoveryRepo + 'static> ModelListing for Models<D> {
    fn list<'a>(
        &'a self,
        p: &'a Principal,
        expand: bool,
    ) -> BoxFuture<'a, Result<ModelList, AppError>> {
        Box::pin(Models::list(self, p, expand))
    }

    fn get<'a>(
        &'a self,
        p: &'a Principal,
        id: &'a str,
        expand: bool,
    ) -> BoxFuture<'a, Result<Model, AppError>> {
        Box::pin(Models::get(self, p, id, expand))
    }
}

pub struct Models<D: DiscoveryRepo> {
    snapshot: SnapshotHandle,
    discovery: Arc<D>,
    clock: Arc<dyn Clock>,
    /// Set by `[router] model_list_healthy_only`: the listings hide a model every deployment of
    /// which is cooling down.
    healthy_only: Option<Arc<HealthView>>,
}

impl<D: DiscoveryRepo> Models<D> {
    pub fn new(snapshot: SnapshotHandle, discovery: Arc<D>, clock: Arc<dyn Clock>) -> Models<D> {
        Models {
            snapshot,
            discovery,
            clock,
            healthy_only: None,
        }
    }

    /// Hides from the listings a model every deployment of which `health` reports cooling down
    /// for the caller's organization (legacy `general_settings.model_list_healthy_only`). The
    /// filter is presentation only: a hidden model is still served when asked for.
    pub fn with_healthy_only(mut self, health: Arc<HealthView>) -> Models<D> {
        self.healthy_only = Some(health);
        self
    }

    /// Whether the healthy-only filter is on and every one of `deployments` is cooling down for
    /// `p`'s organization (for the `captured` model of a wildcard). It fails open: no deployment,
    /// a probing deployment, or a health store that cannot answer (the view keeps the last known
    /// state, healthy when there is none) hides nothing.
    async fn all_cooling_down(
        &self,
        p: &Principal,
        deployments: &[DeploymentRow],
        captured: Option<&str>,
    ) -> bool {
        let Some(health) = &self.healthy_only else {
            return false;
        };
        if deployments.is_empty() {
            return false;
        }
        for deployment in deployments {
            let key = HealthKey {
                deployment: deployment.id,
                captured: captured.map(str::to_owned),
                org: Some(p.org),
            };
            if !matches!(health.state(&key).await, HealthState::CoolingDown { .. }) {
                return false;
            }
        }
        true
    }

    /// The models `p` may use: its organization's private groups and the granted global groups
    /// that every `allowed_models` layer of its chain admits, and its team's model aliases (see
    /// [`Models::team_aliases`]). A group whose settings do not load is left out; a wildcard group
    /// is replaced by the models it serves.
    pub async fn list(&self, p: &Principal, expand: bool) -> Result<ModelList, AppError> {
        let snapshot = self.snapshot.load();
        let groups = accessible_groups(&snapshot, p);
        let discovered = self.discovered(&snapshot, p, &groups).await?;
        let created = self.clock.now().as_second();
        let view = View {
            snapshot: &snapshot,
            created,
            expand,
        };
        let (exact, wildcard): (Vec<_>, Vec<_>) = groups
            .iter()
            .filter_map(|group| Some((*group, group.settings.as_ref()?)))
            .partition(|(group, _)| group.kind != ModelGroupKind::Wildcard);
        let mut models = Vec::with_capacity(exact.len());
        for (group, _) in &exact {
            let deployments = group_deployments(&snapshot, p, group.id);
            if self.all_cooling_down(p, &deployments, None).await {
                continue;
            }
            models.push(view.model(&group.name, deployments.first(), None));
        }
        for (group, settings) in &wildcard {
            let policy = settings.wildcard.clone().unwrap_or_default();
            let prefix = group.name.strip_suffix('*').unwrap_or(&group.name);
            for deployment in group_deployments(&snapshot, p, group.id) {
                let one = std::slice::from_ref(&deployment);
                for model in expand_wildcard(&view, &group.name, &policy, one, &discovered) {
                    let captured = model.id.strip_prefix(prefix);
                    if self.all_cooling_down(p, one, captured).await {
                        continue;
                    }
                    models.push(model);
                }
            }
        }
        let mut data: BTreeMap<String, Model> =
            models
                .into_iter()
                .fold(BTreeMap::new(), |mut models, model| {
                    models.entry(model.id.clone()).or_insert(model);
                    models
                });
        for model in self.team_aliases(&snapshot, p, &view).await {
            data.insert(model.id.clone(), model);
        }
        Ok(ModelList {
            object: "list",
            data: data.into_values().collect(),
        })
    }

    /// The names of `p`'s team model aliases (legacy `use_team_public_model_name`, design §6.3,
    /// A.3.14), listed beside the group names because both stay requestable: each alias that
    /// resolves for `p` to a group it may use, with the facts of that group, as [`Models::get`]
    /// answers the alias. Resolution takes an alias before a group of the same name, so the alias
    /// entry replaces that group's. A stale or foreign alias, or one whose group is hidden by the
    /// healthy-only filter, is not listed.
    async fn team_aliases(
        &self,
        snapshot: &Snapshot,
        p: &Principal,
        view: &View<'_>,
    ) -> Vec<Model> {
        let aliases: Vec<String> = snapshot
            .orgs
            .get(&p.org)
            .and_then(|org| org.teams.iter().find(|team| team.id == p.team))
            .map(|team| team.model_aliases.keys().cloned().collect())
            .unwrap_or_default();
        let mut models = Vec::with_capacity(aliases.len());
        for alias in aliases {
            let Some(group) = resolve_requested_model(snapshot, p, &alias)
                .group()
                .and_then(|group| group_row(snapshot, p, group))
            else {
                continue;
            };
            if group.settings.is_none() || group.kind == ModelGroupKind::Wildcard {
                continue;
            }
            let deployments = group_deployments(snapshot, p, group.id);
            if self.all_cooling_down(p, &deployments, None).await {
                continue;
            }
            models.push(view.model(&alias, deployments.first(), None));
        }
        models
    }

    /// The model `id` names for `p`. A name `p` may not use and a name that does not exist both
    /// are `ModelNotFound`.
    pub async fn get(&self, p: &Principal, id: &str, expand: bool) -> Result<Model, AppError> {
        let snapshot = self.snapshot.load();
        let resolution = resolve_requested_model(&snapshot, p, id);
        let group = resolution
            .group()
            .and_then(|group| group_row(&snapshot, p, group))
            .ok_or(AppError::ModelNotFound)?;
        if group.settings.is_none() {
            return Err(AppError::ModelNotFound);
        }
        let captured = match resolution {
            Resolution::Resolved(resolved) => resolved.captured,
            Resolution::Unavailable(_) | Resolution::NotFound => None,
        };
        let deployments = group_deployments(&snapshot, p, group.id);
        if let Some(model) = &captured
            && !servable(&snapshot, &deployments, model)
        {
            return Err(AppError::ModelNotFound);
        }
        if self
            .all_cooling_down(p, &deployments, captured.as_deref())
            .await
        {
            return Err(AppError::ModelNotFound);
        }
        let view = View {
            snapshot: &snapshot,
            created: self.clock.now().as_second(),
            expand,
        };
        Ok(view.model(id, deployments.first(), captured.as_deref()))
    }

    /// The upstream models of the accessible wildcard deployments that discover them from the
    /// provider (§8.4.2.4); the request path never lists upstream, this reads what the discovery
    /// job stored.
    async fn discovered(
        &self,
        snapshot: &Snapshot,
        p: &Principal,
        groups: &[&ModelGroupRow],
    ) -> Result<BTreeMap<DeploymentId, Vec<String>>, AppError> {
        let wanted: Vec<DeploymentId> = groups
            .iter()
            .filter(|group| group.kind == ModelGroupKind::Wildcard)
            .filter(|group| {
                group
                    .settings
                    .as_ref()
                    .and_then(|settings| settings.wildcard.as_ref())
                    .is_some_and(|policy| policy.discover != Discover::Catalog)
            })
            .flat_map(|group| group_deployments(snapshot, p, group.id))
            .map(|deployment| deployment.id)
            .collect();
        if wanted.is_empty() {
            return Ok(BTreeMap::new());
        }
        let rows = self.discovery.discovered(&wanted).await.map_err(|error| {
            tracing::error!(%error, "reading the discovered models failed");
            AppError::Admission(AdmissionFailure::PersistenceUnavailable)
        })?;
        Ok(rows
            .into_iter()
            .fold(BTreeMap::new(), |mut by_deployment, row| {
                by_deployment
                    .entry(row.deployment)
                    .or_insert_with(Vec::new)
                    .push(row.model_id);
                by_deployment
            }))
    }
}

fn accessible_groups<'a>(snapshot: &'a Snapshot, p: &Principal) -> Vec<&'a ModelGroupRow> {
    let private = snapshot
        .orgs
        .get(&p.org)
        .into_iter()
        .flat_map(|org| org.model_groups.iter());
    snapshot
        .global
        .model_groups
        .iter()
        .chain(private)
        .filter(|group| group_row(snapshot, p, group.id).is_some())
        .collect()
}

struct View<'a> {
    snapshot: &'a Snapshot,
    created: i64,
    expand: bool,
}

impl View<'_> {
    fn model(&self, id: &str, deployment: Option<&DeploymentRow>, captured: Option<&str>) -> Model {
        let entry =
            deployment.and_then(|deployment| catalog_entry(self.snapshot, deployment, captured));
        Model {
            id: id.to_owned(),
            object: "model",
            created: self.created,
            owned_by: OWNED_BY,
            x_litellm: entry.map_or_else(unpriced, x_litellm),
            model_info: entry.filter(|_| self.expand).map(model_info),
        }
    }
}

fn unpriced() -> XLitellm {
    XLitellm {
        mode: None,
        supported_endpoints: Vec::new(),
        max_input_tokens: None,
        max_output_tokens: None,
        input_cost_per_mtok: None,
        output_cost_per_mtok: None,
        capabilities: Vec::new(),
        unsupported_capabilities: Vec::new(),
    }
}

/// What the price catalog says of the model of `deployment`; `None` when it does not have it.
pub(crate) fn catalog_entry<'a>(
    snapshot: &'a Snapshot,
    deployment: &DeploymentRow,
    captured: Option<&str>,
) -> Option<&'a CatalogEntry> {
    snapshot
        .catalog_for(deployment.owner_org)
        .and_then(|catalog| {
            lookup(
                catalog,
                &deployment.provider,
                &upstream_model_of(deployment, captured),
            )
        })
}

fn per_mtok(entry: &CatalogEntry, meter: Meter) -> Option<Decimal> {
    entry
        .lowered
        .prices
        .get(&Price::online(meter, When::default()))
        .and_then(|price| price.per_unit().checked_mul(TOKENS_PER_MTOK))
        .map(|rate| rate.normalize())
}

fn x_litellm(entry: &CatalogEntry) -> XLitellm {
    let facts = &entry.capabilities;
    XLitellm {
        mode: facts.mode.clone(),
        supported_endpoints: facts.supported_endpoints.clone(),
        max_input_tokens: facts.max_input_tokens,
        max_output_tokens: facts.max_output_tokens,
        input_cost_per_mtok: per_mtok(entry, Meter::Input(InputUnit::Token(TokenKind::Text))),
        output_cost_per_mtok: per_mtok(entry, Meter::Output(OutputUnit::Token(TokenKind::Text))),
        capabilities: facts.supports.iter().cloned().collect(),
        unsupported_capabilities: facts.unsupported.iter().cloned().collect(),
    }
}

fn model_info(entry: &CatalogEntry) -> ModelInfo {
    let facts = &entry.capabilities;
    ModelInfo {
        provider: facts.provider.clone(),
        mode: facts.mode.clone(),
        max_input_tokens: facts.max_input_tokens,
        max_output_tokens: facts.max_output_tokens,
        capabilities: facts.supports.iter().cloned().collect(),
        unsupported_capabilities: facts.unsupported.iter().cloned().collect(),
        prices: entry
            .lowered
            .prices
            .online_base_rates()
            .map(|(meter, rate)| PriceRow {
                meter: meter.clone(),
                per_unit: rate.per_unit(),
            })
            .collect(),
    }
}

/// Whether a request for `model` through a wildcard group would be served: only when the catalog
/// prices it on one of the group's deployments (§8.4.2.2, user ruling 2026-12-06).
fn servable(snapshot: &Snapshot, deployments: &[DeploymentRow], model: &str) -> bool {
    deployments.iter().any(|deployment| {
        prices_capture(
            snapshot.catalog_for(deployment.owner_org),
            deployment,
            model,
        )
    })
}

/// The `{capture}` of `template` that yields `upstream`; `None` when it does not fit or the
/// template has no placeholder.
fn captured_in(template: &str, upstream: &str) -> Option<String> {
    let (head, tail) = template.split_once(CAPTURE_PLACEHOLDER)?;
    upstream
        .strip_prefix(head)?
        .strip_suffix(tail)
        .filter(|captured| !captured.is_empty())
        .map(str::to_owned)
}

/// The models of the provider the catalog lists, as captures of the deployment's template. The
/// catalog spells a model bare or behind its provider (`mistral/mistral-small-latest`); both
/// spellings are tried.
fn catalog_captures(catalog: &CatalogDocument, deployment: &DeploymentRow) -> BTreeSet<String> {
    let prefix = format!("{}/", deployment.provider);
    catalog
        .models()
        .filter(|name| {
            catalog
                .entry(name)
                .and_then(|entry| entry.capabilities.provider.as_deref())
                == Some(deployment.provider.as_str())
        })
        .flat_map(|name| [Some(name), name.strip_prefix(prefix.as_str())])
        .flatten()
        .filter_map(|upstream| captured_in(&deployment.upstream_model, upstream))
        .collect()
}

/// The ids a wildcard group serves (§8.4.2.4): `discover` picks the catalog, the provider's own
/// list, or both; `allow`/`deny` filter them, and so does the catalog: a model it does not price
/// is never listed (user ruling 2026-12-06).
fn expand_wildcard(
    view: &View<'_>,
    pattern: &str,
    policy: &WildcardPolicy,
    deployments: &[DeploymentRow],
    discovered: &BTreeMap<DeploymentId, Vec<String>>,
) -> Vec<Model> {
    let prefix = pattern.strip_suffix('*').unwrap_or(pattern);
    let from_catalog = policy.discover != Discover::ProviderApi;
    let from_provider = policy.discover != Discover::Catalog;
    deployments
        .iter()
        .flat_map(|deployment| {
            let listed = view
                .snapshot
                .catalog_for(deployment.owner_org)
                .filter(|_| from_catalog)
                .map(|catalog| catalog_captures(catalog, deployment))
                .unwrap_or_default();
            let offered = discovered
                .get(&deployment.id)
                .filter(|_| from_provider)
                .into_iter()
                .flatten()
                .filter(|model| {
                    prices_capture(
                        view.snapshot.catalog_for(deployment.owner_org),
                        deployment,
                        model,
                    )
                })
                .cloned();
            listed
                .into_iter()
                .chain(offered)
                .filter(|captured| policy.admits(captured))
                .map(|captured| {
                    view.model(
                        &format!("{prefix}{captured}"),
                        Some(deployment),
                        Some(&captured),
                    )
                })
                .collect::<Vec<_>>()
        })
        .collect()
}
