//! xAI search ([协调方按推荐裁定 2026-12-07：ruling 177]): the Responses API with the `x_search` tool,
//! per the Python reference `litellm/llms/xai/search/transformation.py` (baseline `636344b11e8~1`,
//! read 2026-12-07, not recorded against the vendor). The queries become one `input` (joined by
//! newlines), the tool is required, and each `url_citation` of the answer becomes a result whose
//! snippet is the answer text, at most `max_results` of them.
//!
//! Billing is the gateway's, never the vendor's `cost_in_usd_ticks` (ruling 23): the input and
//! output tokens the answer reports and its `x_search` calls, all priced under the tool's catalog
//! entry (`xai/search`: `input_cost_per_token`, `output_cost_per_token` and `input_cost_per_query`
//! per call). A table missing any of them refuses the search at admission. The call is bounded by
//! what the request sends: one agentic turn (`max_turns`) without parallel tool calls, so one
//! `x_search` call, the answer capped at [`MAX_OUTPUT_TOKENS`], and every model pass reading at
//! most the entry's context window. An answer without usage is unreadable and settles at its
//! reservation; an answer without its `x_search` count bills the bound's calls.

use bytes::Bytes;
use litellm_domain::cost::apply::PricingContext;
use litellm_domain::cost::bound::{BOUND_REQUIRED, BilledUnits, Unboundable, require_prices};
use litellm_domain::cost::catalog::CatalogEntry;
use litellm_domain::money::Quantity;
use litellm_domain::router::UpstreamErrorClass;
use litellm_domain::usage::{ServiceUnit, Usage, UsageSource};
use litellm_ports::provider::UpstreamError;
use litellm_protocol::{Extra, search};
use serde_json::value::RawValue;
use serde_json::{Map, Value, json};

use crate::exchange::{malformed, refused, sent_failure};
use crate::responses_search::{Envelope, WireUsage};
use crate::services::ServiceImpl;
use crate::spec::SpecService;

/// The Grok model that runs the search (the reference's default; the client cannot pick another,
/// whose tokens the tool's price would not cover).
const SEARCH_MODEL: &str = "grok-4.7";
/// The agentic turns one search may take; without parallel tool calls each runs one `x_search`.
const MAX_TURNS: u64 = 1;
/// The output tokens the answer may use; sent as `max_output_tokens`.
const MAX_OUTPUT_TOKENS: u64 = 4096;
/// The `x_search` fields a client may set (reference `XAIXSearchTool` filters); the media
/// understanding flags, which read more of the posts, are not taken.
const X_SEARCH_FIELDS: [&str; 4] = [
    "allowed_x_handles",
    "excluded_x_handles",
    "from_date",
    "to_date",
];
/// The most handles one filter lists (reference: max 10).
const MAX_HANDLES: usize = 10;
const FAILED_STATUSES: [&str; 2] = ["failed", "incomplete"];

pub(super) struct XaiSearch;

fn unsupported() -> UpstreamError {
    refused(UpstreamErrorClass::BadRequest)
}

/// A filter value the reference takes: a list of at most ten non-empty handles, or a
/// `YYYY-MM-DD` date.
fn valid_filter(name: &str, value: &Value) -> bool {
    match name {
        "from_date" | "to_date" => value.as_str().is_some_and(|date| {
            date.len() == 10
                && date.bytes().enumerate().all(|(at, b)| match at {
                    4 | 7 => b == b'-',
                    _ => b.is_ascii_digit(),
                })
        }),
        _ => value.as_array().is_some_and(|handles| {
            handles.len() <= MAX_HANDLES
                && handles
                    .iter()
                    .all(|handle| handle.as_str().is_some_and(|text| !text.trim().is_empty()))
        }),
    }
}

/// The usage an answer bills: its tokens (reasoning the total counts beyond input and output
/// included) and its `x_search` calls, the bound's when the answer does not count them.
fn billed(usage: &WireUsage) -> Usage {
    let cached = usage
        .input_tokens_details
        .as_ref()
        .and_then(|details| details.cached_tokens)
        .unwrap_or(0)
        .min(usage.input_tokens);
    let visible = usage.input_tokens.saturating_add(usage.output_tokens);
    let calls = usage
        .server_side_tool_usage_details
        .as_ref()
        .and_then(|details| details.x_search_calls)
        .unwrap_or(MAX_TURNS);
    let mut billed = Usage {
        input_uncached: usage.input_tokens - cached,
        cache_read: cached,
        output_text: usage.output_tokens,
        output_reasoning: usage
            .total_tokens
            .map_or(0, |total| total.saturating_sub(visible)),
        requests: 1,
        usage_source: UsageSource::Upstream,
        ..Usage::default()
    };
    billed.service.insert(
        ServiceUnit::SearchQueries { tier: None },
        Quantity::from_u64(calls),
    );
    billed
}

/// The canonical answer of `wire` with at most `max_results` results, and its usage. A body that
/// is not a Responses answer, reports a failure, or carries no usage is refused as sent.
fn answer(
    wire: &[u8],
    max_results: Option<u32>,
) -> Result<(search::Response, Usage), UpstreamError> {
    let envelope = Envelope::parse(wire)?;
    let failed = envelope
        .status
        .as_deref()
        .is_some_and(|status| FAILED_STATUSES.contains(&status));
    if failed
        || envelope
            .error
            .as_ref()
            .is_some_and(|error| !error.is_null())
    {
        tracing::warn!(event = "xai_search_answer_failed");
        return Err(sent_failure(UpstreamErrorClass::Server));
    }
    let usage = envelope.usage.as_ref().map(billed).ok_or_else(malformed)?;
    let snippet = envelope
        .text_parts()
        .map(|part| part.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    let limit = max_results.map_or(usize::MAX, |n| usize::try_from(n).unwrap_or(usize::MAX));
    let results: Vec<Value> = envelope
        .citations()
        .map(|(_, annotation, url)| {
            json!({
                "title": annotation.title.as_deref().unwrap_or(url),
                "url": url,
                "snippet": snippet,
            })
        })
        .take(limit)
        .collect();
    let results = serde_json::to_string(&results)
        .ok()
        .and_then(|text| RawValue::from_string(text).ok())
        .ok_or_else(malformed)?;
    Ok((
        search::Response {
            id: None,
            results,
            extra: Extra::new(),
        },
        usage,
    ))
}

impl ServiceImpl for XaiSearch {
    fn service(&self) -> SpecService {
        SpecService::Search
    }

    fn accepted_extra(&self) -> &'static [&'static str] {
        &X_SEARCH_FIELDS
    }

    fn request(&self, request: Value) -> Result<Value, UpstreamError> {
        let request: search::Request =
            serde_json::from_value(request).map_err(|_| unsupported())?;
        let unsupported_field = request.max_tokens.is_some()
            || request.max_tokens_per_page.is_some()
            || request.country.is_some()
            || request.search_domain_filter.is_some()
            || request.search_recency_filter.is_some()
            || request.extra.iter().any(|(name, value)| {
                !X_SEARCH_FIELDS.contains(&name.as_str()) || !valid_filter(name, value)
            });
        if unsupported_field {
            return Err(unsupported());
        }
        let input = match request.query {
            search::Query::One(query) => query,
            search::Query::Many(queries) => queries.join("\n"),
        };
        let mut tool = Map::from_iter([("type".to_owned(), Value::String("x_search".to_owned()))]);
        for name in X_SEARCH_FIELDS {
            if let Some(value) = request.extra.get(name) {
                tool.insert(name.to_owned(), value.clone());
            }
        }
        Ok(json!({
            "model": SEARCH_MODEL,
            "input": input,
            "tools": [Value::Object(tool)],
            "tool_choice": "required",
            "parallel_tool_calls": false,
            "max_turns": MAX_TURNS,
            "max_output_tokens": MAX_OUTPUT_TOKENS,
            "store": false,
        }))
    }

    fn response(&self, wire: Bytes) -> Result<Bytes, UpstreamError> {
        let (response, _) = answer(&wire, None)?;
        serde_json::to_vec(&response)
            .map(Bytes::from)
            .map_err(|_| malformed())
    }

    fn search_bound(
        &self,
        _queries: u64,
        entry: &CatalogEntry,
        ctx: &PricingContext,
    ) -> Option<Result<Usage, Unboundable>> {
        Some(bound(entry, ctx))
    }

    fn search_answer(
        &self,
        request: &search::Request,
        wire: Bytes,
    ) -> Result<(search::Response, Usage), UpstreamError> {
        answer(&wire, request.max_results)
    }
}

/// The most one search bills under `entry`: every model pass (the turn and the answer after it)
/// reading the whole context window and writing the capped answer, and one `x_search` call a turn.
/// Each unit's price is checked first (ruling 118); a context window the entry does not state
/// cannot bound the input and is refused at admission.
fn bound(entry: &CatalogEntry, ctx: &PricingContext) -> Result<Usage, Unboundable> {
    let calls = ServiceUnit::SearchQueries { tier: None };
    require_prices(
        &entry.lowered.prices,
        &entry.lowered.adjustments,
        &BilledUnits::of(&Usage::estimated())
            .input_tokens()
            .output_tokens()
            .service(calls.clone()),
        ctx,
    )?;
    let overflow = Unboundable {
        unit: "input_uncached",
        reason: BOUND_REQUIRED,
    };
    let context = entry.capabilities.max_input_tokens.ok_or(overflow)?;
    let passes = MAX_TURNS + 1;
    let mut usage = Usage {
        input_uncached: context.checked_mul(passes).ok_or(overflow)?,
        output_text: MAX_OUTPUT_TOKENS * passes,
        requests: 1,
        ..Usage::estimated()
    };
    usage.service.insert(calls, Quantity::from_u64(MAX_TURNS));
    Ok(usage)
}
