//! Perplexity Search (reference `litellm/llms/perplexity/search/transformation.py`, git
//! a713ed6bab; [协调方按推荐裁定 2026-12-07：ruling 142]): `POST {server root}/search` with the
//! gateway's search request as it is, since the gateway's search request is the Perplexity one,
//! answered with `results` and `id`. A base ending in `/v1` is read as the server root, as the
//! decisions route of the same spec does. One query is one flat billed unit: several queries in
//! one call and a result count above the documented 20 are refused, never clamped.

use bytes::Bytes;
use litellm_domain::router::UpstreamErrorClass;
use litellm_ports::provider::UpstreamError;
use litellm_protocol::{Extra, search};
use serde_json::Value;

use crate::exchange::{malformed, refused};
use crate::services::ServiceImpl;
use crate::spec::SpecService;

/// The documented range of `max_results` and the most domains `search_domain_filter` takes.
const MAX_RESULTS: u32 = 20;
const MAX_DOMAINS: usize = 20;
const SEARCH_PATH: &str = "/search";
const API_VERSION_SEGMENT: &str = "/v1";

pub(super) struct PerplexitySearch;

fn unsupported() -> UpstreamError {
    refused(UpstreamErrorClass::BadRequest)
}

impl ServiceImpl for PerplexitySearch {
    fn service(&self) -> SpecService {
        SpecService::Search
    }

    fn request(&self, request: Value) -> Result<Value, UpstreamError> {
        let request: search::Request =
            serde_json::from_value(request).map_err(|_| unsupported())?;
        let unsupported_field = matches!(request.query, search::Query::Many(_))
            || request.max_results.is_some_and(|count| count > MAX_RESULTS)
            || request
                .search_domain_filter
                .as_ref()
                .is_some_and(|domains| domains.len() > MAX_DOMAINS)
            || !request.extra.is_empty();
        if unsupported_field {
            return Err(unsupported());
        }
        serde_json::to_value(&request).map_err(|_| unsupported())
    }

    fn response(&self, wire: Bytes) -> Result<Bytes, UpstreamError> {
        let wire: Value = serde_json::from_slice(&wire).map_err(|_| malformed())?;
        let results = wire.get("results").ok_or_else(malformed)?;
        let canonical = search::Response {
            id: wire.get("id").and_then(Value::as_str).map(str::to_owned),
            results: serde_json::value::to_raw_value(results).map_err(|_| malformed())?,
            extra: Extra::new(),
        };
        serde_json::to_vec(&canonical)
            .map(Bytes::from)
            .map_err(|_| malformed())
    }

    fn absolute_path(&self, base_path: &str, _model: &str) -> Option<String> {
        let path = base_path.trim_end_matches('/');
        let root = path.strip_suffix(API_VERSION_SEGMENT).unwrap_or(path);
        Some(format!("{root}{SEARCH_PATH}"))
    }
}
