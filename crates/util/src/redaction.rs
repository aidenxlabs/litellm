use fancy_regex::{NoExpand, Regex, RegexBuilder};

pub const REDACTED: &str = "REDACTED";

pub const DEFAULT_MINIMUM_CUSTOM_KEY_LENGTH: usize = 16;

/// How often the secret rules may backtrack over one text of a request body. A text without a
/// secret makes each rule fail once at every character, some 25 times in all, so the engine's own
/// limit ends at some 40 thousand characters; this one is enough for the largest body the request
/// log reads (1 MiB and its margin) and still ends a text made to be slow.
const BODY_BACKTRACK_LIMIT: usize = 40_000_000;

/// Failure to compile or apply a redaction pattern.
#[derive(Debug, thiserror::Error)]
#[error("secret redaction pattern failed")]
pub struct RedactionError(#[from] fancy_regex::Error);

fn secret_patterns(minimum_custom_key_length: usize) -> String {
    let sk_suffix_length = minimum_custom_key_length.saturating_sub("sk-".len());
    [
        r"-----BEGIN[A-Z \-]*PRIVATE KEY-----[\s\S]*?-----END[A-Z \-]*PRIVATE KEY-----",
        r"\bya29\.[A-Za-z0-9_.~+/-]+",
        r#"(?:client_secret|azure_password|azure_username)\s+[^\s,'"})\]{}>]+"#,
        r"(?:AKIA|ASIA)[0-9A-Z]{16}",
        r"Bearer\s+[A-Za-z0-9\-._~+/]{10,}=*",
        r"Basic\s+[A-Za-z0-9+/]{10,}={0,2}",
        &format!(r"sk-[A-Za-z0-9\-_]{{{sk_suffix_length},}}"),
        r#"(?<=[?&])(?:api[_-]?key|\w*(?:token|password|passwd|client_secret|secret_key|_secret))=[^\s&'"]+"#,
        r#"(?:api[_-]?key)['"]?\s*[:=]\s*['"]?[^\s,'"})\]{}>]{8,}"#,
        r#"(?:x-api-key|api-key)['"]?\s*[:=]\s*['"]?[^\s,'"})\]{}>]+"#,
        r"x-ak-[A-Za-z0-9\-_]{20,}",
        r"AIza[0-9A-Za-z\-_]{35}",
        r#"(?<=[?&])key=[^\s&'"]{8,}"#,
        r#"(?:^|(?<=\W))\w*(?:password|passwd|client_secret|secret_key|_secret)['"]?\s*[:=]\s*['"]?[^\s,'"})\]{}>]+"#,
        r#"(?<=://)[^\s'":]{0,4096}:[^\s'"]{1,4096}(?=@)"#,
        r#"(?<=://)[^\s'"/@]{1,4096}(?=@)"#,
        r"dapi[0-9a-f]{32}",
        r#"litellm\.[A-Za-z0-9_]*_key['"]?\s*[:=]\s*['"]?[^\s,'"})\]{}>]+"#,
        r#"private_key['"]?\s*[:=]\s*['"]?(?:-----BEGIN[A-Z \-]*PRIVATE KEY-----[\s\S]*?-----END[A-Z \-]*PRIVATE KEY-----|[^\s,'"})\]{}>]+)"#,
        concat!(
            r"(?:master_key|xai_key|database_url|db_url|connection_string|",
            r"aws_secret_access_key|aws_session_token|aws_access_key_id|s3_secret_access_key|s3_access_key_id|",
            r"signing_key|encryption_key|",
            r"auth_token|access_token|refresh_token|",
            r"slack_webhook_url|webhook_url|",
            r"database_connection_string|",
            r"huggingface_token|jwt_secret)",
            r#"['"]?\s*[:=]\s*['"]?[^\s,'"})\]{}>]+"#,
        ),
        r"\beyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]+\.[A-Za-z0-9_-]*",
        r"(?<=[?&])sig=[A-Za-z0-9%+/=]+",
        r#"\{[^{}]*"type"\s*:\s*"service_account"[^{}]*(?:\{[^{}]*\}[^{}]*)*\}"#,
    ]
    .join("|")
}

/// Key names whose values are secrets regardless of their content, matched against the key
/// lowercased with `_` folded to `-`: names containing a credential word, names that are or end
/// in a credential noun, and any `*-key`. Plural `*-tokens` count fields are exempt (see
/// `is_token_count`). `(?s)` lets `.` cross line breaks, so a key with an embedded newline
/// cannot slip past the anchors.
const SENSITIVE_KEY_PATTERN: &str = concat!(
    r"(?s)^(?:.*(?:api-?key|secret|password|passwd|credential|private-key|access-token|",
    r"refresh-token|id-token|auth-token|bearer).*|",
    r"(?:.*-)?(?:token|authorization|cookie|dsn|connection-string|database-url|db-url|",
    r"webhook-url|master-key|azure-username|aws-access-key-id|s3-access-key-id)|",
    r".*-key)$",
);

/// Words of usage-count and rate-limit field names (`cache_read_input_tokens`,
/// `x-ratelimit-remaining-tokens`). A plural `*-tokens` name is a count only when every word
/// before `tokens` is one of these.
const TOKEN_COUNT_WORDS: [&str; 32] = [
    "prompt",
    "completion",
    "total",
    "max",
    "min",
    "num",
    "cached",
    "cache",
    "read",
    "write",
    "creation",
    "input",
    "output",
    "reasoning",
    "thinking",
    "thoughts",
    "audio",
    "image",
    "text",
    "video",
    "accepted",
    "rejected",
    "prediction",
    "candidates",
    "tool",
    "use",
    "context",
    "billed",
    "x",
    "ratelimit",
    "remaining",
    "limit",
];

/// `tokens` or `*-tokens` made only of usage-count words (`prompt-tokens`). Every other
/// plural is matched in its singular form, where `*-token` is sensitive, so it fails closed
/// (`session-tokens`, `api-tokens`, `github-tokens`). The singular rule alone cannot tell
/// counts apart, since `prompt-token` matches it as well as `session-token`.
fn is_token_count(normalized: &str) -> bool {
    match normalized.strip_suffix("tokens") {
        Some("") => true,
        Some(prefix) => prefix.strip_suffix('-').is_some_and(|words| {
            words
                .split('-')
                .all(|word| TOKEN_COUNT_WORDS.contains(&word))
        }),
        None => false,
    }
}

/// The redactor with [`DEFAULT_MINIMUM_CUSTOM_KEY_LENGTH`], built once per process for the
/// writers that have no injected one (the audit seam, the kill-switch reply). `None` only when
/// the constant patterns fail to compile; callers then keep no free text (fail closed).
pub fn default_redactor() -> Option<&'static SecretRedactor> {
    static SHARED: std::sync::LazyLock<Option<SecretRedactor>> =
        std::sync::LazyLock::new(|| SecretRedactor::new(DEFAULT_MINIMUM_CUSTOM_KEY_LENGTH).ok());
    SHARED.as_ref()
}

/// Query parameter names that carry a credential although the sensitive-key rule does not name
/// them on their own (`?key=`, `?sig=`, `?code=` of signed and keyed URLs).
const CREDENTIAL_QUERY_NAMES: [&str; 6] = ["key", "sig", "signature", "auth", "code", "jwt"];

/// Whether a URL query parameter name carries a credential: a sensitive key name of the
/// redactor (`api_key`, `access_token`, `client_secret`, `*-key`, …) or one of the bare names of
/// keyed and signed URLs. Without a redactor every name counts (fail closed). Used to refuse a
/// credential in a stored URL's query at write time; the secret belongs in a credential.
pub fn is_credential_query_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    CREDENTIAL_QUERY_NAMES.contains(&lower.as_str())
        || default_redactor()
            .is_none_or(|redactor| redactor.is_sensitive_key(&lower).unwrap_or(true))
}

/// Whether [`SecretRedactor::redact_json`] also replaces values by their key name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JsonKeys {
    Redact,
    Keep,
}

#[derive(Clone, Debug)]
pub struct SecretRedactor {
    pattern: Regex,
    sensitive_key: Regex,
    internal_pattern: Regex,
}

impl SecretRedactor {
    pub fn new(minimum_custom_key_length: usize) -> Result<Self, RedactionError> {
        Self::built(minimum_custom_key_length, None)
    }

    /// The redactor of the request log, which judges whole bodies: the same rules, with a limit
    /// that a long text without a secret stays under. Such a text takes it up to seconds, so it is
    /// not for a thread that others wait for.
    pub fn for_bodies(minimum_custom_key_length: usize) -> Result<Self, RedactionError> {
        Self::built(minimum_custom_key_length, Some(BODY_BACKTRACK_LIMIT))
    }

    fn built(
        minimum_custom_key_length: usize,
        backtrack_limit: Option<usize>,
    ) -> Result<Self, RedactionError> {
        let mut rules = RegexBuilder::new(&format!(
            "(?i){}",
            secret_patterns(minimum_custom_key_length)
        ));
        if let Some(limit) = backtrack_limit {
            rules.backtrack_limit(limit);
        }
        let pattern = rules.build()?;
        let internal_pattern = Regex::new(concat!(
            r#"(?i)/(?:etc|var|opt|usr|home|root|private|Users|tmp|mnt|srv)/[^\s'"\)\]}>,]+|"#,
            r#"[A-Za-z]:\\[^\s'"\)\]}>,]+|"#,
            r"\b(?:10(?:\.\d{1,3}){3}|172\.(?:1[6-9]|2\d|3[01])(?:\.\d{1,3}){2}|",
            r"192\.168(?:\.\d{1,3}){2}|127(?:\.\d{1,3}){3})\b|",
            r"\b[A-Za-z0-9-]+(?:\.[A-Za-z0-9-]+)*\.(?:internal|local|corp|lan|intra|private)\b",
        ))?;
        let sensitive_key = Regex::new(SENSITIVE_KEY_PATTERN)?;
        Ok(Self {
            pattern,
            sensitive_key,
            internal_pattern,
        })
    }

    /// Redacts known secret shapes in `value`. Fails closed: when the pattern engine errors
    /// (for example by exceeding its backtrack limit) the whole value becomes `REDACTED`
    /// rather than passing through unredacted. Use `try_redact` to observe the error.
    pub fn redact(&self, value: &str) -> String {
        self.try_redact(value)
            .unwrap_or_else(|_| REDACTED.to_owned())
    }

    pub fn try_redact(&self, value: &str) -> Result<String, RedactionError> {
        Ok(self
            .pattern
            .try_replacen(value, 0, NoExpand(REDACTED))?
            .into_owned())
    }

    /// `value` with every string passed through [`Self::redact`] (fail closed per string), at any
    /// depth; object keys and the other scalars are kept as they are. With
    /// [`JsonKeys::Redact`] the whole value under a sensitive key name is replaced as well (an
    /// engine failure counts as sensitive); [`JsonKeys::Keep`] judges by shape only, for records
    /// whose field names (`credential_id`) are identifiers, not secrets.
    pub fn redact_json(&self, value: &serde_json::Value, keys: JsonKeys) -> serde_json::Value {
        self.redact_json_under(None, value, keys)
    }

    fn redact_json_under(
        &self,
        key: Option<&str>,
        value: &serde_json::Value,
        keys: JsonKeys,
    ) -> serde_json::Value {
        use serde_json::Value;
        if keys == JsonKeys::Redact
            && key.is_some_and(|key| self.is_sensitive_key(key).unwrap_or(true))
        {
            return Value::String(REDACTED.to_owned());
        }
        match value {
            Value::String(text) => Value::String(self.redact(text)),
            Value::Array(items) => Value::Array(
                items
                    .iter()
                    .map(|item| self.redact_json_under(key, item, keys))
                    .collect(),
            ),
            Value::Object(map) => Value::Object(
                map.iter()
                    .map(|(name, item)| {
                        (name.clone(), self.redact_json_under(Some(name), item, keys))
                    })
                    .collect(),
            ),
            other => other.clone(),
        }
    }

    pub fn try_redact_structured(
        &self,
        key: Option<&str>,
        value: &str,
    ) -> Result<String, RedactionError> {
        if let Some(key) = key
            && self.is_sensitive_key(key)?
        {
            return Ok(REDACTED.to_owned());
        }
        self.try_redact(value)
    }

    fn is_sensitive_key(&self, key: &str) -> Result<bool, RedactionError> {
        let normalized = key.to_ascii_lowercase().replace('_', "-");
        if is_token_count(&normalized) {
            return Ok(false);
        }
        // Any other plural is judged by its singular: `session-tokens` as `session-token`.
        let singular = match normalized.strip_suffix("tokens") {
            Some(prefix) => format!("{prefix}token"),
            None => normalized,
        };
        Ok(self.sensitive_key.is_match(&singular)?)
    }

    pub fn try_redact_internal(&self, value: &str) -> Result<String, RedactionError> {
        Ok(self
            .internal_pattern
            .try_replacen(&self.try_redact(value)?, 0, NoExpand(REDACTED))?
            .into_owned())
    }
}
