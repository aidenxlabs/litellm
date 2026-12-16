//! Redis-backed rate limits and concurrency permits (design §8.2, appendix A.3.3.1; plan Task 17).
//!
//! One admission checks every scope of a request; each scope is one atomic step on the limiter
//! side, and a rejection in any scope rolls back the scopes already admitted. The arithmetic is
//! domain `ratelimit` (D12): an implementation only packages it atomically.

use std::future::Future;
use std::net::IpAddr;
use std::time::Duration;

use litellm_domain::admission::headers::ScopeUsage;
use litellm_domain::ids::{DeploymentId, OrgId};
use litellm_domain::keys::KeyPrefix;
use litellm_domain::limits::{LimitScope, RateLimits};
use litellm_domain::ratelimit::{LimitCheck, RetryAfter, SlidingCounts, WindowSpec, remaining};
use rust_decimal::Decimal;

/// The model-group priority share a scope enforces once the group is saturated (D-P1/D-P2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PriorityCheck {
    /// Class label the request is counted under.
    pub class: String,
    /// The class share of the group capacity (already normalized).
    pub share: Decimal,
    /// Group saturation at or above which the share is enforced.
    pub saturation_threshold: Decimal,
    /// Group rpm capacity; `None` leaves the request dimension unchecked.
    pub capacity_rpm: Option<u64>,
    /// Group tpm capacity; `None` leaves the token dimension unchecked.
    pub capacity_tpm: Option<u64>,
}

/// One scope of an admission.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopeRequest {
    pub scope: LimitScope,
    pub limits: RateLimits,
    /// 0 or 1.
    pub rpm_cost: u64,
    /// Reserved tokens (`ratelimit::reserved_tokens`), counted in both tpm and tpd.
    pub tpm_cost: u64,
    /// Take a concurrency permit when the scope has `max_concurrency`.
    pub take_permit: bool,
    pub priority: Option<PriorityCheck>,
}

/// Every scope of one request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdmitRequest {
    /// ULID of the request; the member of every permit it takes.
    pub request_token: String,
    pub scopes: Vec<ScopeRequest>,
    /// Judge only, write nothing (call-shape step 1a).
    pub precheck_only: bool,
    /// The upstream pressure signal (`RateLimiter::upstream_pressure`, D39) that turns on the
    /// limits of `Enforce::OnUpstreamPressure` scopes.
    pub upstream_pressure: bool,
}

/// What one admitted scope took; settlement and compensation start from it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopeGrant {
    pub scope: LimitScope,
    /// The tpm window the tokens were reserved in.
    pub window_index: u64,
    /// The rpm window the request was counted in.
    pub rpm_window: u64,
    /// The UTC day the tokens were reserved in (`tpd`).
    pub day: jiff::civil::Date,
    /// Requests counted (0 or 1).
    pub rpm_cost: u64,
    pub reserved_tokens: u64,
    /// Whether a concurrency permit was taken (released by `ConcurrencyLimiter::release`).
    pub permit: bool,
    /// The priority class counted; its token counter settles with the scope's.
    pub priority: Option<GrantedClass>,
    pub usage: ScopeUsage,
}

/// The priority class a grant was counted under and the windows its counters were written to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrantedClass {
    pub class: String,
    pub rpm_window: u64,
    pub tpm_window: u64,
}

/// Which limit rejected a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LimitKind {
    Requests,
    Tokens,
    Concurrency,
    DailyTokens,
    PriorityShare,
    IterationCap,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdmitOutcome {
    /// One grant per requested scope, in request order.
    Admitted(Vec<ScopeGrant>),
    /// The first rejecting scope in request order.
    Rejected {
        scope: LimitScope,
        kind: LimitKind,
        retry_after: Option<RetryAfter>,
        /// The limit is configured as 0 (D-Z1, `limit_is_zero`).
        limit_is_zero: bool,
        /// Every scope admitted by this request was rolled back; `false` leaves the leftovers to
        /// window and permit expiry (and should be alerted on).
        compensated: bool,
    },
}

/// Why one scope rejects a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rejection {
    pub kind: LimitKind,
    pub retry_after: Option<RetryAfter>,
    pub limit_is_zero: bool,
}

impl Rejection {
    /// The rejection a domain check stands for; `None` when it admits.
    pub fn from_check(kind: LimitKind, check: LimitCheck) -> Option<Rejection> {
        match check {
            LimitCheck::Admit => None,
            LimitCheck::LimitIsZero => Some(Rejection {
                kind,
                retry_after: None,
                limit_is_zero: true,
            }),
            LimitCheck::Rejected { retry_after_ms } => Some(Rejection {
                kind,
                retry_after: retry_after_ms.map(RetryAfter::from_millis_ceil),
                limit_is_zero: false,
            }),
        }
    }

    pub fn into_outcome(self, scope: LimitScope, compensated: bool) -> AdmitOutcome {
        AdmitOutcome::Rejected {
            scope,
            kind: self.kind,
            retry_after: self.retry_after,
            limit_is_zero: self.limit_is_zero,
            compensated,
        }
    }
}

/// A scope's usage headers (appendix A.3.3.1 D-H1) from its minute-window counts after admission;
/// `reset_ms` is the rest of the current window.
pub fn window_usage(
    scope: LimitScope,
    rpm: Option<u64>,
    rpm_counts: SlidingCounts,
    tpm: Option<u64>,
    tpm_counts: SlidingCounts,
) -> ScopeUsage {
    let spec = WindowSpec::MINUTE;
    ScopeUsage {
        limit_requests: rpm,
        remaining_requests: rpm.map(|limit| remaining(limit, spec, rpm_counts)),
        limit_tokens: tpm,
        remaining_tokens: tpm.map(|limit| remaining(limit, spec, tpm_counts)),
        reset_ms: (rpm.is_some() || tpm.is_some()).then(|| {
            spec.length_ms
                .saturating_sub(rpm_counts.elapsed_in_current_ms)
        }),
        scope,
    }
}

/// Failure of the limiter store; messages never carry connection details.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LimiterError {
    #[error("rate limiter unavailable")]
    Unavailable,
    #[error("rate limiter timed out")]
    Timeout,
    #[error("rate limiter command failed: {0}")]
    Command(String),
    /// The request itself is out of range (nothing was sent or written).
    #[error("invalid rate limit request: {0}")]
    InvalidRequest(String),
    /// The admission failed with the inner error after at least one scope was admitted, and the
    /// rollback of what it wrote failed too: counts or permits stay until their windows or TTL
    /// end (ruling 225).
    #[error("rate limiter rollback failed after: {0}")]
    Uncompensated(Box<LimiterError>),
}

/// The cost class of a management API call; each class has its own per-principal counter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AdminCallClass {
    Read,
    Write,
    /// Bulk, export, erasure and manual-check routes.
    Expensive,
    /// Invitation creation: each one sends an e-mail, so it has a counter of its own.
    Invitation,
}

impl AdminCallClass {
    pub fn name(self) -> &'static str {
        match self {
            AdminCallClass::Read => "read",
            AdminCallClass::Write => "write",
            AdminCallClass::Expensive => "expensive",
            AdminCallClass::Invitation => "invitation",
        }
    }
}

/// Bits of an IPv6 source address that pick its per-IP counter: one /64 is one subscriber, so the
/// addresses inside it share a counter ([协调方按推荐裁定 2026-12-07：ruling 147] C4-02).
pub const IPV6_BUCKET_PREFIX: u32 = 64;

/// The source address a per-IP counter is kept for: an IPv4 address (an IPv4-mapped IPv6 address
/// counts as its IPv4 address), or the /[`IPV6_BUCKET_PREFIX`] network of an IPv6 address. The only
/// constructor is [`IpBucket::of`], so every per-IP counter groups addresses the same way.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct IpBucket(IpAddr);

impl IpBucket {
    pub fn of(ip: IpAddr) -> IpBucket {
        match ip.to_canonical() {
            IpAddr::V4(v4) => IpBucket(IpAddr::V4(v4)),
            IpAddr::V6(v6) => {
                let mask = u128::MAX << (128 - IPV6_BUCKET_PREFIX);
                IpBucket(IpAddr::V6(std::net::Ipv6Addr::from(u128::from(v6) & mask)))
            }
        }
    }
}

impl std::fmt::Display for IpBucket {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.0 {
            IpAddr::V4(v4) => write!(f, "{v4}"),
            IpAddr::V6(v6) => write!(f, "{v6}/{IPV6_BUCKET_PREFIX}"),
        }
    }
}

/// Authentication-failure counters (D35); separate from limit scopes and accounts. The
/// unauthenticated routes count their requests per source address in counters of their own, so
/// that their traffic never uses up the failure budget of that address.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AuthFailureScope {
    Ip(IpBucket),
    KeyPrefix(KeyPrefix),
    EventLoggingIp(IpBucket),
    /// The requests of the unauthenticated passthrough endpoints (`auth = none`), per source IP.
    PassthroughIp(IpBucket),
    /// The requests of the unauthenticated skill discovery routes, per source IP.
    SkillsIp(IpBucket),
    /// The requests of the OAuth authorization server routes (metadata, authorize, token,
    /// introspect), per source IP.
    OAuthIp(IpBucket),
    /// Dynamic client registrations (`/register`), per source IP, a budget of their own.
    OAuthRegisterIp(IpBucket),
    /// The management API calls of one principal in one class (`principal` is the first 16 bytes of
    /// the sha256 of its audit identity).
    AdminPrincipal {
        principal: [u8; 16],
        class: AdminCallClass,
    },
}

/// A count kept in fixed windows aligned to the Unix epoch, so a day window ends at 00:00 UTC
/// (`[uploads] max_batch_file_uploads_per_day` and `max_file_downloads_per_minute`, old keys of the
/// same names; design §8.18.3 C files, ruling 182). `caller` names whose count it is: the key, else
/// the user, else the service account, else the team of the caller.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum FixedWindowScope {
    /// The `purpose=batch` file uploads of one caller in a UTC day.
    BatchFileUploads { caller: String },
    /// The content downloads of one file by one caller in a minute.
    FileDownloads { caller: String, file: String },
}

impl FixedWindowScope {
    /// The window the count is kept in.
    pub fn window(&self) -> WindowSpec {
        match self {
            FixedWindowScope::BatchFileUploads { .. } => WindowSpec::DAY,
            FixedWindowScope::FileDownloads { .. } => WindowSpec::MINUTE,
        }
    }
}

pub trait RateLimiter: Send + Sync {
    /// Admits every scope of `r` or none of them.
    fn admit(
        &self,
        r: &AdmitRequest,
    ) -> impl Future<Output = Result<AdmitOutcome, LimiterError>> + Send;

    /// Replaces each grant's reserved tokens by `actual_tokens` (domain `settle_delta`,
    /// `settle_daily`).
    fn settle(
        &self,
        grants: &[ScopeGrant],
        actual_tokens: u64,
    ) -> impl Future<Output = Result<(), LimiterError>> + Send;

    /// Rolls back admitted grants exactly (appendix A.3.3.1 D-C2: a request rejected later counts
    /// nowhere): their costs leave the windows and day they were counted in, and the permits
    /// `token` took are removed. Every grant is attempted; the first failure is returned.
    fn compensate(
        &self,
        grants: &[ScopeGrant],
        token: &str,
    ) -> impl Future<Output = Result<(), LimiterError>> + Send;

    /// Counts one authentication failure in a one-minute sliding window against `limit`.
    fn hit_counter(
        &self,
        scope: &AuthFailureScope,
        limit: u64,
    ) -> impl Future<Output = Result<LimitCheck, LimiterError>> + Send;

    /// Counts one agent iteration of `session` within `org` against `max`.
    fn incr_iterations(
        &self,
        org: OrgId,
        session: &str,
        max: u64,
    ) -> impl Future<Output = Result<LimitCheck, LimiterError>> + Send;

    /// Whether `deployment` saw at least one upstream failure per minute (D39).
    fn upstream_pressure(
        &self,
        deployment: DeploymentId,
    ) -> impl Future<Output = Result<bool, LimiterError>> + Send;

    /// Counts one use of `scope` in the fixed window of [`FixedWindowScope::window`] that holds
    /// the limiter's own clock, against `limit` (domain `check_fixed_window`); a rejection carries
    /// the time left in that window, and a rejected use is not counted.
    fn hit_fixed_window(
        &self,
        scope: &FixedWindowScope,
        limit: u64,
    ) -> impl Future<Output = Result<LimitCheck, LimiterError>> + Send;
}

/// Renewal and release of the permits a request holds; both touch only the member `token`.
pub trait ConcurrencyLimiter: Send + Sync {
    /// The lifetime of a permit this limiter grants: the one source of the holder's renewal
    /// period and of the TTL each renewal extends to (E-FR-1 ⑦).
    fn permit_ttl(&self) -> Duration;

    /// Extends `token`'s live permits to `ttl` from now; returns how many were renewed.
    fn renew(
        &self,
        scopes: &[LimitScope],
        token: &str,
        ttl: Duration,
    ) -> impl Future<Output = Result<u32, LimiterError>> + Send;

    fn release(
        &self,
        scopes: &[LimitScope],
        token: &str,
    ) -> impl Future<Output = Result<(), LimiterError>> + Send;
}
