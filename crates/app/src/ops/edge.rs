//! The operational services behind the unauthenticated and health routes of the inference
//! surface (plan Task 25): the per-address throttle of every unauthenticated route (the
//! `event_logging` route, design §8.23.13, the anonymous passthrough endpoints, the skill discovery
//! routes and the OAuth authorization server) and the shared-status report of
//! `/health/shared-status` (D34).

use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use futures_util::future::{BoxFuture, join_all};
use litellm_domain::ratelimit::LimitCheck;
use litellm_domain::router::health::HealthState;
use litellm_ports::health::HealthKey;
use litellm_ports::limits::{AuthFailureScope, IpBucket, RateLimiter};

use crate::config::SnapshotHandle;
use crate::ops::ReadinessHandle;
use crate::router::health::HealthView;

const REDIS_CHECK: &str = "redis";
const REDIS_UP: &str = "ok";

/// The answer of a per-address throttle of an unauthenticated route for one request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IpVerdict {
    Admit,
    /// Over the limit; `retry_after` is when the window frees a slot, when it is known.
    Limited {
        retry_after: Option<Duration>,
    },
    /// The counter could not be read; the request is refused (fail closed).
    Unavailable,
}

/// The per-address request throttle of an unauthenticated route.
pub trait IpGate: Send + Sync {
    fn check(&self, ip: IpAddr) -> BoxFuture<'_, IpVerdict>;
}

/// Which shared counter a [`IpThrottle`] counts in. Each unauthenticated route family has its
/// own, apart from the authentication failures of the address, so that one route's traffic never
/// uses up another's budget.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IpCounter {
    /// `/api/event_logging/batch` (design §8.23.13).
    EventLogging,
    /// The passthrough endpoints that need no key (§8.18.9).
    Passthrough,
    /// The skill discovery routes.
    Skills,
    /// The OAuth authorization server routes (§8.10.12).
    OAuth,
    /// Dynamic client registration, a budget of its own (design l.2675).
    OAuthRegister,
}

impl IpCounter {
    fn scope(self, bucket: IpBucket) -> AuthFailureScope {
        match self {
            IpCounter::EventLogging => AuthFailureScope::EventLoggingIp(bucket),
            IpCounter::Passthrough => AuthFailureScope::PassthroughIp(bucket),
            IpCounter::Skills => AuthFailureScope::SkillsIp(bucket),
            IpCounter::OAuth => AuthFailureScope::OAuthIp(bucket),
            IpCounter::OAuthRegister => AuthFailureScope::OAuthRegisterIp(bucket),
        }
    }

    fn name(self) -> &'static str {
        match self {
            IpCounter::EventLogging => "event_logging",
            IpCounter::Passthrough => "passthrough",
            IpCounter::Skills => "skills",
            IpCounter::OAuth => "oauth",
            IpCounter::OAuthRegister => "oauth_register",
        }
    }
}

/// [`IpGate`] over the shared limiter's windowed counters (Redis): at most `per_minute` requests
/// per source address in a sliding minute, an IPv6 address counted with its /64
/// ([`IpBucket`]). An unreadable counter refuses the request (fail closed). The one
/// implementation of every per-address throttle of an unauthenticated route.
pub struct IpThrottle<L: RateLimiter> {
    limiter: Arc<L>,
    counter: IpCounter,
    per_minute: u64,
}

impl<L: RateLimiter> IpThrottle<L> {
    pub fn new(limiter: Arc<L>, counter: IpCounter, per_minute: u64) -> IpThrottle<L> {
        IpThrottle {
            limiter,
            counter,
            per_minute,
        }
    }
}

impl<L: RateLimiter + 'static> IpGate for IpThrottle<L> {
    fn check(&self, ip: IpAddr) -> BoxFuture<'_, IpVerdict> {
        Box::pin(async move {
            let scope = self.counter.scope(IpBucket::of(ip));
            match self.limiter.hit_counter(&scope, self.per_minute).await {
                Ok(LimitCheck::Admit) => IpVerdict::Admit,
                Ok(LimitCheck::LimitIsZero) => IpVerdict::Limited { retry_after: None },
                Ok(LimitCheck::Rejected { retry_after_ms }) => IpVerdict::Limited {
                    retry_after: retry_after_ms.map(Duration::from_millis),
                },
                Err(error) => {
                    tracing::warn!(
                        %error,
                        throttle = self.counter.name(),
                        "a per-address throttle is unavailable, refusing"
                    );
                    IpVerdict::Unavailable
                }
            }
        })
    }
}

/// What `/health/shared-status` reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SharedStatusReport {
    pub shared_health_enabled: bool,
    pub redis_available: bool,
    pub cooling_deployments: usize,
}

/// The shared health picture of this instance: whether the breaker state is shared through
/// Redis, whether Redis answers, and how many deployments are cooling down (deployment-wide
/// scope, as the shared store holds them).
pub struct SharedStatus {
    snapshot: SnapshotHandle,
    health: Arc<HealthView>,
    readiness: ReadinessHandle,
    shared_health_enabled: bool,
}

impl SharedStatus {
    pub fn new(
        snapshot: SnapshotHandle,
        health: Arc<HealthView>,
        readiness: ReadinessHandle,
        shared_health_enabled: bool,
    ) -> SharedStatus {
        SharedStatus {
            snapshot,
            health,
            readiness,
            shared_health_enabled,
        }
    }

    pub async fn report(&self) -> SharedStatusReport {
        let snapshot = self.snapshot.load();
        let org_deployments = snapshot
            .orgs
            .values()
            .flat_map(|org| org.deployments.iter());
        let keys: Vec<HealthKey> = snapshot
            .global
            .deployments
            .iter()
            .chain(org_deployments)
            .filter(|deployment| deployment.enabled)
            .map(|deployment| HealthKey {
                deployment: deployment.id,
                captured: None,
                org: None,
            })
            .collect();
        let states = join_all(keys.iter().map(|key| self.health.state(key))).await;
        SharedStatusReport {
            shared_health_enabled: self.shared_health_enabled,
            redis_available: self.readiness.report().checks.get(REDIS_CHECK).copied()
                == Some(REDIS_UP),
            cooling_deployments: states
                .iter()
                .filter(|state| matches!(state, HealthState::CoolingDown { .. }))
                .count(),
        }
    }
}
