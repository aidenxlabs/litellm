//! Streaming check policies (§8.20.2).

use serde_json::Value;

pub const DEFAULT_SAMPLING_EVERY: u32 = 5;

/// The aggregate events of a Responses stream that can repeat output per output token: an output
/// item's `added` and `done`, and a content part's `added`, text `done` and `done`. Every item and
/// every part carries at least one token, so a response of `n` tokens repeats its output in at most
/// `5n` events, plus the one `response.completed` (or `incomplete`, `failed`) that ends it.
pub const AGGREGATE_CHECKS_PER_TOKEN: u64 = 5;

/// What bounds the checks of one guardrail over one stream (design §8.18.8, ruling 262).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StreamChecks {
    /// The output tokens the whole response can carry, every choice included.
    pub output_tokens: u64,
    /// The text lanes (choices, candidates, content blocks or output items) the stream can carry.
    pub lanes: u64,
    /// The finish events that end every lane: one per choice where each choice finishes on its own,
    /// one where the whole response ends at once. A lane is checked at the end at most once per
    /// finish event, and only when it got text since its last check.
    pub finishes: u64,
    /// The text of one lane can pass the stream buffer, after which a sampled window is checked
    /// on every chunk.
    pub window_overflows: bool,
    /// The request offers tools, so each held tool call is checked once when it is released.
    pub offers_tools: bool,
    /// The protocol repeats the output in aggregate events (Responses), each checked again.
    pub repeats_output: bool,
}

/// The most checks one guardrail runs over one stream (design §8.18.8, ruling 262), by what one
/// check reads at most.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MaxChecks {
    /// Checks the policy runs on the text of one lane, each reading at most that lane's text.
    pub lane: u64,
    /// Checks of what the whole output carries (the held tool calls, a repeated aggregate event),
    /// each reading at most the whole output.
    pub output: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamPolicy {
    Sampled { every: u32 },
    BufferUntilModerated,
    Holdback { chars: u32 },
    EndOfStreamOnly,
    IncrementalDiff,
    Reversible { holdback_chars: u32 },
}

impl Default for StreamPolicy {
    fn default() -> StreamPolicy {
        StreamPolicy::Sampled {
            every: DEFAULT_SAMPLING_EVERY,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum StreamPolicyError {
    #[error("sampling interval must be at least 1 chunk")]
    ZeroSampling,
    #[error("holdback must cover at least 1 character")]
    ZeroHoldback,
}

/// An instance's `stream_policy` column and parameters that name no policy or give it a wrong
/// number.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum StreamPolicyParseError {
    #[error("unknown stream policy")]
    Unknown,
    #[error("stream policy parameter `{0}` is missing or invalid")]
    Param(&'static str),
    #[error(transparent)]
    Invalid(#[from] StreamPolicyError),
}

fn count(params: &Value, key: &'static str) -> Result<Option<u32>, StreamPolicyParseError> {
    match params.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => value
            .as_u64()
            .and_then(|count| u32::try_from(count).ok())
            .map(Some)
            .ok_or(StreamPolicyParseError::Param(key)),
    }
}

impl StreamPolicy {
    /// The policy an instance runs on a stream: its `stream_policy` column, with `sampling_rate`
    /// and `stream_holdback_chars` from its parameters. A holdback has no default length.
    pub fn from_config(
        name: Option<&str>,
        params: &Value,
    ) -> Result<StreamPolicy, StreamPolicyParseError> {
        let holdback = || {
            count(params, "stream_holdback_chars")?
                .ok_or(StreamPolicyParseError::Param("stream_holdback_chars"))
        };
        let policy = match name {
            None => StreamPolicy::default(),
            Some("sampled") => StreamPolicy::Sampled {
                every: count(params, "sampling_rate")?.unwrap_or(DEFAULT_SAMPLING_EVERY),
            },
            Some("buffer_until_moderated") => StreamPolicy::BufferUntilModerated,
            Some("holdback") => StreamPolicy::Holdback { chars: holdback()? },
            Some("end_of_stream_only") => StreamPolicy::EndOfStreamOnly,
            Some("incremental_diff") => StreamPolicy::IncrementalDiff,
            Some("reversible") => StreamPolicy::Reversible {
                holdback_chars: holdback()?,
            },
            Some(_) => return Err(StreamPolicyParseError::Unknown),
        };
        Ok(policy.validate()?)
    }

    /// The most checks one guardrail runs over one stream under this policy (design §8.18.8,
    /// ruling 262). Derived from the stream guard: a text chunk, a held tool call or a repeated
    /// aggregate event triggers at most one check, and every chunk that carries output carries at
    /// least one output token, so `output_tokens` bounds the chunks of the whole response.
    pub fn max_checks(self, stream: &StreamChecks) -> MaxChecks {
        let tokens = stream.output_tokens;
        let ends = tokens.min(stream.lanes.saturating_mul(stream.finishes.max(1)));
        let own = match self {
            StreamPolicy::EndOfStreamOnly => ends,
            StreamPolicy::Sampled { .. } if stream.window_overflows => tokens.saturating_add(ends),
            StreamPolicy::Sampled { every } => {
                (tokens / u64::from(every.max(1))).saturating_add(ends)
            }
            StreamPolicy::BufferUntilModerated
            | StreamPolicy::Holdback { .. }
            | StreamPolicy::IncrementalDiff => tokens,
            StreamPolicy::Reversible { .. } => 0,
        };
        let tools = if stream.offers_tools { tokens } else { 0 };
        let aggregates = if stream.repeats_output {
            tokens
                .saturating_mul(AGGREGATE_CHECKS_PER_TOKEN)
                .saturating_add(1)
        } else {
            0
        };
        MaxChecks {
            lane: own,
            output: tools.saturating_add(aggregates),
        }
    }

    pub fn validate(self) -> Result<StreamPolicy, StreamPolicyError> {
        match self {
            StreamPolicy::Sampled { every: 0 } => Err(StreamPolicyError::ZeroSampling),
            StreamPolicy::Holdback { chars: 0 }
            | StreamPolicy::Reversible { holdback_chars: 0 } => {
                Err(StreamPolicyError::ZeroHoldback)
            }
            valid => Ok(valid),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamScope {
    Streaming,
    NonStreaming,
    Both,
}

impl StreamScope {
    pub fn applies(self, streaming: bool) -> bool {
        match self {
            StreamScope::Both => true,
            StreamScope::Streaming => streaming,
            StreamScope::NonStreaming => !streaming,
        }
    }
}
