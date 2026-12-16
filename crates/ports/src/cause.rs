//! The cause of a store, network, crypto or task failure that a caller maps to an error without a
//! payload (ruling 146 C1). The cause-carrying constructor of each error family (`from_cause`)
//! calls [`report`] once, where the cause is still known, and the error that travels on stays
//! cause-free: its wire text never names a backend, a row or a secret.
//!
//! `cause` is rendered with `Display`. Callers pass port and adapter errors, whose `Display` is a
//! fixed kind text without values, and HTTP client errors without their URL. A request body, a
//! credential, a token or a stored payload is never a cause.

use std::fmt::Display;

/// How loud a cause is logged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    /// A store or network fault that passes (WARN): the caller answers 503 or retries.
    Transient,
    /// A fault a healthy deployment does not have (ERROR): a task that panicked or was cancelled,
    /// a seal, an open or a signature that failed, a stored value that does not decode.
    Unexpected,
}

/// The `event` field of every cause line, for log queries and tests.
pub const EVENT: &str = "failure_cause";

/// `error` after logging `cause` at WARN: the constructor of an adapter-local family whose
/// payload-free variant is the mapped error (`.map_err(|e| transient("idp", &e, X::Unavailable))`).
pub fn transient<E>(family: &'static str, cause: &dyn Display, error: E) -> E {
    report(family, Severity::Transient, cause);
    error
}

/// `error` after logging `cause` at ERROR; see [`transient`].
pub fn unexpected<E>(family: &'static str, cause: &dyn Display, error: E) -> E {
    report(family, Severity::Unexpected, cause);
    error
}

/// Logs `cause` once under `family` (the error type it is mapped to) at the level of `severity`.
pub fn report(family: &'static str, severity: Severity, cause: &dyn Display) {
    match severity {
        Severity::Transient => tracing::warn!(
            event = EVENT,
            family,
            error = %cause,
            "a store or network call failed"
        ),
        Severity::Unexpected => tracing::error!(
            event = EVENT,
            family,
            error = %cause,
            "a call failed unexpectedly"
        ),
    }
}
