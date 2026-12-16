#![deny(warnings)]
#![forbid(unsafe_code)]
//! The sandbox runner service (design §8.10.13): stdio MCP servers and sandbox workloads run here,
//! never in the gateway process. It depends on `util`, `domain` and `ports::sandbox` only.

/// The cause of a failure the runner maps to a payload-free error, logged once where it is known
/// (ruling 146 C1). The runner shares only `ports::sandbox` with the gateway (design §5.2), so it
/// logs with the gateway's `event` and field names instead of calling the ports cause module.
pub(crate) mod cause {
    use std::fmt::Display;

    /// The `event` field of every cause line, the same as the gateway's.
    const EVENT: &str = "failure_cause";

    /// `error` after logging `cause` at WARN: a store or network fault that passes.
    pub(crate) fn transient<E>(family: &'static str, cause: &dyn Display, error: E) -> E {
        tracing::warn!(event = EVENT, family, error = %cause, "a store or network call failed");
        error
    }

    /// `error` after logging `cause` at ERROR: a fault a healthy runner does not have.
    pub(crate) fn unexpected<E>(family: &'static str, cause: &dyn Display, error: E) -> E {
        tracing::error!(event = EVENT, family, error = %cause, "a call failed unexpectedly");
        error
    }
}

pub mod api;
pub mod backend;
pub mod bridge;
pub mod code_exec;
pub mod config;
pub mod egress;
pub mod harness;
pub mod lifecycle;
pub mod registry;
pub mod server;
pub mod tls;
pub mod token;
