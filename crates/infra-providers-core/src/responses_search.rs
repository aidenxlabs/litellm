//! The Responses API answer of a search served as a model call with a server search tool (xai
//! search, ruling 177; Grounding with Bing Search, [协调方按推荐裁定 2026-12-08：ruling 220]), as the
//! Python reference `litellm/llms/base_llm/search/responses.py` reads it: `output` is required, so a
//! body without it is not a search answer; `status`, `error` and `usage` are read when present.
//! Each adapter maps the citations to results and the usage to its meters itself.

use litellm_ports::provider::UpstreamError;
use serde::Deserialize;
use serde_json::Value;

use crate::exchange::malformed;

const MESSAGE: &str = "message";
const OUTPUT_TEXT: &str = "output_text";
const URL_CITATION: &str = "url_citation";

#[derive(Deserialize)]
pub struct Envelope {
    pub output: Vec<Output>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub error: Option<Value>,
    #[serde(default)]
    pub usage: Option<WireUsage>,
}

#[derive(Deserialize)]
pub struct Output {
    #[serde(rename = "type", default)]
    pub kind: String,
    #[serde(default)]
    pub content: Vec<Content>,
}

#[derive(Deserialize)]
pub struct Content {
    #[serde(rename = "type", default)]
    pub kind: String,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub annotations: Vec<Annotation>,
}

#[derive(Deserialize)]
pub struct Annotation {
    #[serde(rename = "type", default)]
    pub kind: String,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub start_index: Option<i64>,
}

#[derive(Deserialize)]
pub struct WireUsage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    #[serde(default)]
    pub total_tokens: Option<u64>,
    #[serde(default)]
    pub input_tokens_details: Option<InputDetails>,
    #[serde(default)]
    pub output_tokens_details: Option<OutputDetails>,
    #[serde(default)]
    pub server_side_tool_usage_details: Option<ToolDetails>,
}

#[derive(Deserialize)]
pub struct InputDetails {
    #[serde(default)]
    pub cached_tokens: Option<u64>,
}

#[derive(Deserialize)]
pub struct OutputDetails {
    #[serde(default)]
    pub reasoning_tokens: Option<u64>,
}

#[derive(Deserialize)]
pub struct ToolDetails {
    #[serde(default)]
    pub x_search_calls: Option<u64>,
}

impl Envelope {
    /// The answer `wire` carries; a body that is not a Responses answer is malformed.
    pub fn parse(wire: &[u8]) -> Result<Envelope, UpstreamError> {
        serde_json::from_slice(wire).map_err(|_| malformed())
    }

    /// The `output_text` parts of the answer's messages, in answer order (the reference's
    /// `responses_search_text_parts`).
    pub fn text_parts(&self) -> impl Iterator<Item = &Content> {
        self.output
            .iter()
            .filter(|output| output.kind == MESSAGE)
            .flat_map(|output| &output.content)
            .filter(|part| part.kind == OUTPUT_TEXT)
    }

    /// Each `url_citation` with a non-empty url, with the part it annotates, in answer order (the
    /// reference's `responses_search_citations`).
    pub fn citations(&self) -> impl Iterator<Item = (&Content, &Annotation, &str)> {
        self.text_parts().flat_map(|part| {
            part.annotations.iter().filter_map(move |annotation| {
                let url = annotation.url.as_deref().filter(|url| !url.is_empty())?;
                (annotation.kind == URL_CITATION).then_some((part, annotation, url))
            })
        })
    }
}
