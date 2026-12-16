//! Request tags taken from the W3C `baggage` header (legacy `general_settings.request_tag_mappings`,
//! `litellm/proxy/common_utils/request_tag_mappings.py`). A rule maps one baggage key: an exact
//! rule maps one value to a fixed tag, an any-value rule maps every value to `tag_prefix` + value.
//! The mapped tags join the request's requested tags, so the tag rules of admission (§6.1 tag
//! trust: the key's or team's `allowed_tags`, a registered tag of the organization) judge them as
//! any tag the client sends; a mapping can never give a request a tag its key may not use.

use serde::Deserialize;

use super::tags::validate_tag_name;
use crate::controls::MAX_ID_BYTES;

/// The longest `baggage` header read (W3C Baggage); a longer one carries no values, as the legacy
/// propagator drops it whole.
pub const BAGGAGE_MAX_BYTES: usize = 8192;
/// The most list members of a `baggage` header read; a header with more carries no values.
pub const BAGGAGE_MAX_MEMBERS: usize = 180;
/// The most mapping rules a gateway may configure.
pub const MAX_TAG_MAPPING_RULES: usize = 256;

/// One mapping rule as configured (`[inference] request_tag_mappings`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TagMappingRule {
    /// The baggage key, an RFC 7230 token.
    pub key: String,
    /// The value an exact rule maps; absent for an any-value rule.
    #[serde(default)]
    pub value: Option<String>,
    /// The tag of an exact rule.
    #[serde(default)]
    pub tag: Option<String>,
    /// The prefix of an any-value rule; the tag is the prefix followed by the value.
    #[serde(default)]
    pub tag_prefix: Option<String>,
    /// A request whose baggage has no usable, mapped value for the key is refused (400).
    #[serde(default)]
    pub required: bool,
    /// The mapped tag must be a registered tag of the caller's organization with a limit policy.
    #[serde(default)]
    pub require_budgeted_tag: bool,
}

/// Why a configured rule is refused at startup.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum TagMappingRuleError {
    #[error("`key` must be a non-empty token")]
    BadKey,
    #[error("an exact `value` mapping requires `tag` and cannot set `tag_prefix`")]
    ExactNeedsTag,
    #[error("an any-value mapping requires `tag_prefix` and cannot set `tag`")]
    AnyValueNeedsPrefix,
    #[error("`value` must not be empty")]
    EmptyValue,
    #[error(
        "`tag` and `tag_prefix` must be 1 to 256 bytes of printable text without `|` and must not start with `!` or `&`"
    )]
    BadTag,
    #[error("at most 256 mapping rules")]
    TooMany,
}

/// A tag a rule mapped, with whether it must carry a tag budget.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MappedTag {
    pub tag: String,
    pub require_budget: bool,
}

/// A request refused because a required key had no usable, mapped value.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("missing, invalid or unmapped baggage value for `{key}`")]
pub struct TagMappingRefusal {
    pub key: String,
}

/// The validated rules; empty when the gateway maps nothing.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RequestTagMappings {
    rules: Vec<TagMappingRule>,
}

fn token_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || "!#$%&'*+-.^_`|~".contains(c)
}

fn printable(text: &str) -> bool {
    text.chars()
        .all(|c| !c.is_control() && (c == ' ' || !c.is_whitespace()))
}

/// A tag (or the prefix of one) a mapping may produce: a valid tag name, within the id cap,
/// printable, and not one of the `!tag` / `&tag` request forms.
fn valid_tag(tag: &str) -> bool {
    validate_tag_name(tag).is_ok()
        && tag.len() <= MAX_ID_BYTES
        && printable(tag)
        && !tag.starts_with(['!', '&'])
}

fn check_rule(rule: &TagMappingRule) -> Result<(), TagMappingRuleError> {
    if rule.key.is_empty() || !rule.key.chars().all(token_char) {
        return Err(TagMappingRuleError::BadKey);
    }
    let produced = match (&rule.value, &rule.tag, &rule.tag_prefix) {
        (Some(value), Some(tag), None) => {
            if value.is_empty() {
                return Err(TagMappingRuleError::EmptyValue);
            }
            tag
        }
        (Some(_), _, _) => return Err(TagMappingRuleError::ExactNeedsTag),
        (None, None, Some(prefix)) => prefix,
        (None, _, _) => return Err(TagMappingRuleError::AnyValueNeedsPrefix),
    };
    if valid_tag(produced) {
        Ok(())
    } else {
        Err(TagMappingRuleError::BadTag)
    }
}

/// `application/x-www-form-urlencoded` decoding (`+` is a space, `%XX` a byte); `None` when an
/// escape is malformed or the bytes are not UTF-8.
fn unquote_plus(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while let Some(&byte) = bytes.get(i) {
        match byte {
            b'+' => out.push(b' '),
            b'%' => {
                let hex = bytes.get(i + 1..i + 3)?;
                let hex = std::str::from_utf8(hex).ok()?;
                out.push(u8::from_str_radix(hex, 16).ok()?);
                i += 2;
            }
            other => out.push(other),
        }
        i += 1;
    }
    String::from_utf8(out).ok()
}

/// One list member as sent: its decoded key and, when it has one, its decoded value. Properties
/// after `;` are dropped.
struct Member {
    key: Option<String>,
    value: Option<String>,
}

fn members(header: &str) -> Vec<Member> {
    let listed: Vec<&str> = header.split(',').collect();
    if header.len() > BAGGAGE_MAX_BYTES || listed.len() > BAGGAGE_MAX_MEMBERS {
        return Vec::new();
    }
    listed
        .into_iter()
        .map(|member| {
            let pair = member.split(';').next().unwrap_or_default();
            let (key, value) = match pair.split_once('=') {
                Some((key, value)) => (key, Some(value)),
                None => (pair, None),
            };
            Member {
                key: unquote_plus(key.trim()).map(|key| key.trim().to_owned()),
                value: value.and_then(|value| unquote_plus(value.trim())),
            }
        })
        .collect()
}

impl RequestTagMappings {
    /// The rules, each checked; the first bad one is the error with its index.
    pub fn new(
        rules: Vec<TagMappingRule>,
    ) -> Result<RequestTagMappings, (usize, TagMappingRuleError)> {
        if rules.len() > MAX_TAG_MAPPING_RULES {
            return Err((MAX_TAG_MAPPING_RULES, TagMappingRuleError::TooMany));
        }
        for (index, rule) in rules.iter().enumerate() {
            check_rule(rule).map_err(|error| (index, error))?;
        }
        Ok(RequestTagMappings { rules })
    }

    pub fn is_empty(&self) -> bool {
        self.rules.is_empty()
    }

    /// The tags the `baggage` header values map to, one per configured key at most. For each key
    /// the value counts only when exactly one member sends the key and the value is non-empty,
    /// printable text; an exact rule for that value wins over the key's any-value rule. A key
    /// with no usable or mapped value is skipped, or refuses the request when one of its rules is
    /// `required`. A prefixed value that would not be a valid tag counts as unusable.
    pub fn resolve<'a>(
        &self,
        baggage: impl IntoIterator<Item = &'a str>,
    ) -> Result<Vec<MappedTag>, TagMappingRefusal> {
        if self.rules.is_empty() {
            return Ok(Vec::new());
        }
        let header = baggage.into_iter().collect::<Vec<_>>().join(",");
        let members = members(&header);
        let mut keys: Vec<&str> = Vec::new();
        for rule in &self.rules {
            if !keys.contains(&rule.key.as_str()) {
                keys.push(&rule.key);
            }
        }
        let mut mapped = Vec::new();
        for key in keys {
            let rules: Vec<&TagMappingRule> =
                self.rules.iter().filter(|rule| rule.key == key).collect();
            let spelled = unquote_plus(key);
            let sent: Vec<&Member> = members
                .iter()
                .filter(|member| {
                    member
                        .key
                        .as_deref()
                        .is_some_and(|k| k == key || spelled.as_deref() == Some(k))
                })
                .collect();
            let value = match sent.as_slice() {
                [only] => only
                    .value
                    .as_deref()
                    .filter(|value| !value.is_empty() && printable(value)),
                _ => None,
            };
            let found = value.and_then(|value| {
                let selected = rules
                    .iter()
                    .find(|rule| rule.value.as_deref() == Some(value))
                    .or_else(|| rules.iter().find(|rule| rule.value.is_none()))?;
                let tag = match (&selected.tag, &selected.tag_prefix) {
                    (Some(tag), _) => tag.clone(),
                    (None, Some(prefix)) => format!("{prefix}{value}"),
                    (None, None) => return None,
                };
                valid_tag(&tag).then_some(MappedTag {
                    tag,
                    require_budget: selected.require_budgeted_tag,
                })
            });
            match found {
                Some(tag) => mapped.push(tag),
                None if rules.iter().any(|rule| rule.required) => {
                    return Err(TagMappingRefusal {
                        key: key.to_owned(),
                    });
                }
                None => {}
            }
        }
        Ok(mapped)
    }
}
