//! The per-address throttle of the unauthenticated routes: which shared counter each route family
//! counts in, and the verdicts it gives for every answer of the limiter.
//!
//! D2 exception: the limiter is a typed stand-in that records the counter it is asked about and
//! answers a fixed verdict (the Redis counters themselves are covered by `infra_redis::limiter`).

use std::net::IpAddr;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use litellm_app::ops::edge::{IpCounter, IpGate, IpThrottle, IpVerdict};
use litellm_domain::ids::{DeploymentId, OrgId};
use litellm_domain::ratelimit::LimitCheck;
use litellm_ports::limits::{
    AdmitOutcome, AdmitRequest, AuthFailureScope, FixedWindowScope, IpBucket, LimiterError,
    RateLimiter, ScopeGrant,
};
use litellm_test_suite::spans::LogCapture;

/// Answers every counter hit with `answer` and records the scope and limit it was asked.
struct Fixed {
    answer: Result<LimitCheck, LimiterError>,
    asked: Mutex<Vec<(AuthFailureScope, u64)>>,
}

fn fixed(answer: Result<LimitCheck, LimiterError>) -> Arc<Fixed> {
    Arc::new(Fixed {
        answer,
        asked: Mutex::new(Vec::new()),
    })
}

impl RateLimiter for Fixed {
    async fn admit(&self, _: &AdmitRequest) -> Result<AdmitOutcome, LimiterError> {
        Err(LimiterError::InvalidRequest("unused".to_owned()))
    }

    async fn settle(&self, _: &[ScopeGrant], _: u64) -> Result<(), LimiterError> {
        Err(LimiterError::InvalidRequest("unused".to_owned()))
    }

    async fn compensate(&self, _: &[ScopeGrant], _: &str) -> Result<(), LimiterError> {
        Err(LimiterError::InvalidRequest("unused".to_owned()))
    }

    async fn hit_counter(
        &self,
        scope: &AuthFailureScope,
        limit: u64,
    ) -> Result<LimitCheck, LimiterError> {
        self.asked
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((*scope, limit));
        self.answer.clone()
    }

    async fn incr_iterations(&self, _: OrgId, _: &str, _: u64) -> Result<LimitCheck, LimiterError> {
        Err(LimiterError::InvalidRequest("unused".to_owned()))
    }

    async fn upstream_pressure(&self, _: DeploymentId) -> Result<bool, LimiterError> {
        Err(LimiterError::InvalidRequest("unused".to_owned()))
    }

    async fn hit_fixed_window(
        &self,
        _: &FixedWindowScope,
        _: u64,
    ) -> Result<LimitCheck, LimiterError> {
        Err(LimiterError::InvalidRequest("unused".to_owned()))
    }
}

const COUNTERS: [IpCounter; 5] = [
    IpCounter::EventLogging,
    IpCounter::Passthrough,
    IpCounter::Skills,
    IpCounter::OAuth,
    IpCounter::OAuthRegister,
];

fn address() -> IpAddr {
    "203.0.113.9".parse().unwrap()
}

#[tokio::test]
async fn each_route_family_counts_the_address_in_a_counter_of_its_own() {
    let bucket = IpBucket::of(address());
    let expected = [
        AuthFailureScope::EventLoggingIp(bucket),
        AuthFailureScope::PassthroughIp(bucket),
        AuthFailureScope::SkillsIp(bucket),
        AuthFailureScope::OAuthIp(bucket),
        AuthFailureScope::OAuthRegisterIp(bucket),
    ];
    for (counter, scope) in COUNTERS.into_iter().zip(expected) {
        let limiter = fixed(Ok(LimitCheck::Admit));
        let gate = IpThrottle::new(Arc::clone(&limiter), counter, 30);
        assert_eq!(gate.check(address()).await, IpVerdict::Admit, "{counter:?}");
        assert_eq!(*limiter.asked.lock().unwrap(), [(scope, 30)], "{counter:?}");
    }
}

#[tokio::test]
async fn a_rejected_or_zero_limit_is_limited_with_the_wait_the_limiter_knows() {
    let rejected = IpThrottle::new(
        fixed(Ok(LimitCheck::Rejected {
            retry_after_ms: Some(1_500),
        })),
        IpCounter::Skills,
        1,
    );
    assert_eq!(
        rejected.check(address()).await,
        IpVerdict::Limited {
            retry_after: Some(Duration::from_millis(1_500))
        }
    );
    let unknown_wait = IpThrottle::new(
        fixed(Ok(LimitCheck::Rejected {
            retry_after_ms: None,
        })),
        IpCounter::Skills,
        1,
    );
    assert_eq!(
        unknown_wait.check(address()).await,
        IpVerdict::Limited { retry_after: None }
    );
    let zero = IpThrottle::new(fixed(Ok(LimitCheck::LimitIsZero)), IpCounter::OAuth, 0);
    assert_eq!(
        zero.check(address()).await,
        IpVerdict::Limited { retry_after: None }
    );
}

#[tokio::test]
async fn an_unreadable_counter_refuses_the_request_on_every_route_family() {
    for counter in COUNTERS {
        let gate = IpThrottle::new(fixed(Err(LimiterError::Unavailable)), counter, 30);
        assert_eq!(
            gate.check(address()).await,
            IpVerdict::Unavailable,
            "{counter:?}"
        );
    }
}

#[tokio::test]
async fn an_unreadable_counter_is_logged_with_the_name_of_its_route_family() {
    let logs = LogCapture::install();
    let names = [
        "event_logging",
        "passthrough",
        "skills",
        "oauth",
        "oauth_register",
    ];
    for (counter, name) in COUNTERS.into_iter().zip(names) {
        let gate = IpThrottle::new(fixed(Err(LimiterError::Unavailable)), counter, 30);
        assert_eq!(gate.check(address()).await, IpVerdict::Unavailable);
        let logged = logs.text();
        assert!(logged.contains(name), "{counter:?}: {logged}");
    }
    let logged = logs.text();
    assert_eq!(
        logged
            .matches("a per-address throttle is unavailable, refusing")
            .count(),
        COUNTERS.len(),
        "{logged}"
    );
}
