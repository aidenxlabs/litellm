//! The search call family (design §7.2, §8.23.9).

use std::collections::{BTreeMap, BTreeSet};

use litellm_domain::cost::apply::PricingContext;
use litellm_domain::cost::bound::Unboundable;
use litellm_domain::cost::catalog::CatalogEntry;
use litellm_domain::usage::Usage;
use litellm_protocol::search;
use url::Url;

use crate::provider::{Call, Provider, ProviderId, UnaryResult};

pub trait SearchProvider: Provider {
    fn search<'a>(&'a self, call: Call<'a, search::Request>) -> UnaryResult<'a, search::Response>;

    /// The base URL a search tool of this provider uses when it names none; `None` when the
    /// provider has no address of its own.
    fn default_base_url(&self) -> Option<Url> {
        None
    }

    /// The request keys outside `search::Request`'s fields this provider takes (user ruling
    /// 122); the gateway refuses every other one before the call. None by default.
    fn accepted_search_extra(&self) -> BTreeSet<String> {
        BTreeSet::new()
    }

    /// The units one search of `queries` queries can bill at most under `entry`, the catalog
    /// entry its tool is priced with. `None`: its queries, the unit of a search API. A search
    /// served as a model call with a server tool states its own tokens and tool calls, after it
    /// checks that each is priced ([协调方按推荐裁定 2026-12-06：ruling 118],
    /// [协调方按推荐裁定 2026-12-07：ruling 177]); its refusal refuses the search at admission.
    fn bound_units(
        &self,
        _queries: u64,
        _entry: &CatalogEntry,
        _ctx: &PricingContext,
    ) -> Option<Result<Usage, Unboundable>> {
        None
    }

    /// The string parameters of a search tool this provider reads, copied into the deployment's
    /// provider parameters a call is made with ([协调方按推荐裁定 2026-12-08：ruling 220]). Every
    /// other tool parameter stays the gateway's. None by default.
    fn tool_params(&self) -> &'static [&'static str] {
        &[]
    }

    /// The model a search served as a model call runs on, when that model is the tool's to name
    /// and is billed besides the tool's own unit (ruling 220): its provider and name under
    /// `params`, the tool's provider parameters. Its catalog entry supplies the token prices the
    /// search is bounded and settled with; a tool that names no model is refused. `None` by
    /// default: the tool's own entry prices everything.
    fn grounding_model(
        &self,
        _params: &BTreeMap<String, String>,
    ) -> Option<Result<(ProviderId, String), Unboundable>> {
        None
    }
}
