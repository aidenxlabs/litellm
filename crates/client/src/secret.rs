use std::fmt;

use serde::{Deserialize, Serialize};

/// A field the gateway documents as a secret (`format: password` in its OpenAPI documents): a
/// password, an issued key or token, a credential payload. The generated management API types
/// hold such fields as `Secret` (user ruling 155), so a `{:?}` of a body or an answer never shows
/// the value.
///
/// On the wire it is the inner value unchanged: a string for `Secret` (the default), a JSON object
/// for `Secret<serde_json::Map<..>>`. It implements no comparison, so a secret is never compared
/// in variable time.
#[derive(Clone, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Secret<T = String>(T);

impl<T> Secret<T> {
    pub fn new(value: T) -> Self {
        Self(value)
    }

    /// The value, for the one place that must use it.
    pub fn expose(&self) -> &T {
        &self.0
    }

    pub fn into_inner(self) -> T {
        self.0
    }
}

impl<T> fmt::Debug for Secret<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[REDACTED]")
    }
}
