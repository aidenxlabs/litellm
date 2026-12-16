//! Request parameters a team requires on every inference request (old `enforced_params`,
//! `P/litellm_pre_call_utils.py:3915`; ruling 152). An entry is `name` (a top-level field must be
//! present) or `name.field` (the top-level field must be an object holding `field`).

use serde_json::Value;

/// Entries one team may list.
pub const MAX_ENFORCED_PARAMS: usize = 32;
const MAX_SEGMENT_CHARS: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum EnforcedParamsInvalid {
    #[error("`enforced_params` holds more than {MAX_ENFORCED_PARAMS} entries")]
    TooMany,
    #[error("`{0}` is not `name` or `name.field`")]
    Malformed(String),
}

fn segment_valid(segment: &str) -> bool {
    !segment.is_empty()
        && segment.chars().count() <= MAX_SEGMENT_CHARS
        && segment
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// Checks a list before it is stored: at most [`MAX_ENFORCED_PARAMS`] entries, each one or two
/// dot-separated segments of ASCII letters, digits, `_` and `-`.
pub fn validate_enforced_params(params: &[String]) -> Result<(), EnforcedParamsInvalid> {
    if params.len() > MAX_ENFORCED_PARAMS {
        return Err(EnforcedParamsInvalid::TooMany);
    }
    for param in params {
        let segments: Vec<&str> = param.split('.').collect();
        if segments.len() > 2 || !segments.iter().all(|segment| segment_valid(segment)) {
            return Err(EnforcedParamsInvalid::Malformed(param.clone()));
        }
    }
    Ok(())
}

/// The first entry `body` does not carry. A nested entry whose parent is not an object is missing
/// (fail closed).
pub fn first_missing<'a>(params: &'a [String], body: &Value) -> Option<&'a str> {
    params
        .iter()
        .find(|param| {
            let mut segments = param.splitn(2, '.');
            let top = segments.next().and_then(|name| body.get(name));
            match (top, segments.next()) {
                (None, _) => true,
                (Some(parent), Some(field)) => parent.get(field).is_none(),
                (Some(_), None) => false,
            }
        })
        .map(String::as_str)
}
