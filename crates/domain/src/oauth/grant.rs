//! Grant families: refresh token rotation and reuse detection (design §8.10.12).

use std::time::Duration;

use jiff::Timestamp;
use subtle::ConstantTimeEq;

pub const AUTH_CODE_TTL: Duration = Duration::from_secs(120);
pub const MANUAL_CODE_TTL: Duration = Duration::from_secs(300);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GrantKind {
    Mcp,
    Cli,
    /// A native client's grant for the proxy API (the gateway's own base URL as the RFC 8707
    /// resource, ruling 262): its access credential is an `oauth_session` key, never a token.
    ProxyApi,
}

persisted_names!(GrantKind, name, { Mcp => "mcp", Cli => "cli", ProxyApi => "proxy_api" });

pub fn access_ttl(kind: GrantKind) -> Duration {
    match kind {
        GrantKind::Mcp => Duration::from_secs(3_600),
        // A proxy API grant signs no access token; its key lives `[keys] cli_login_ttl`.
        GrantKind::Cli | GrantKind::ProxyApi => Duration::from_secs(15 * 60),
    }
}

pub fn refresh_ttl(kind: GrantKind) -> Duration {
    match kind {
        GrantKind::Mcp => Duration::from_secs(14 * 86_400),
        GrantKind::Cli | GrantKind::ProxyApi => Duration::from_secs(30 * 86_400),
    }
}

/// What the store keeps of one grant family: SHA-256 of the current refresh token and of the
/// retired ones, never a token itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrantRow {
    pub current_refresh_hash: [u8; 32],
    pub retired_refresh_hashes: Vec<[u8; 32]>,
    pub revoked: bool,
    pub refresh_expires_at: Timestamp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefreshOutcome {
    Rotated,
    /// A retired (or unknown) token of the family was presented: the whole family is revoked.
    ReuseDetected,
    Expired,
}

fn same(a: &[u8; 32], b: &[u8; 32]) -> bool {
    a.ct_eq(b).into()
}

pub fn classify_refresh(
    presented_hash: &[u8; 32],
    stored: &GrantRow,
    now: Timestamp,
) -> RefreshOutcome {
    if stored.revoked {
        return RefreshOutcome::ReuseDetected;
    }
    if !same(presented_hash, &stored.current_refresh_hash) {
        return RefreshOutcome::ReuseDetected;
    }
    if now >= stored.refresh_expires_at {
        return RefreshOutcome::Expired;
    }
    RefreshOutcome::Rotated
}
