//! The lightweight gate (§4.2 step 1a) and the limiter step shared with admission: Redis, or the
//! degraded per-instance counters while it is unavailable (§8.2 Redis failure rules, D34).

use std::sync::Arc;
use std::time::Instant;

use litellm_domain::authz::Action;
use litellm_domain::ids::InstanceId;
use litellm_domain::limits::RateLimits;
use litellm_ports::billing::{AdmissionAlert, BillingRepo, CompensationStep};
use litellm_ports::clock::{Clock, IdGen};
use litellm_ports::end_users::EndUserRepo;
use litellm_ports::limits::{
    AdmitOutcome, AdmitRequest, ConcurrencyLimiter, LimiterError, RateLimiter, ScopeRequest,
};
use litellm_ports::telemetry::ServiceMetrics;

use super::degrade::AlertPacer;
use super::{AdmissionFailure, AdmissionService, AdmissionShape, Limited, Via};
use crate::auth::Principal;

impl<B, L, E, C, G> AdmissionService<B, L, E, C, G>
where
    B: BillingRepo + Clone + 'static,
    L: RateLimiter + ConcurrencyLimiter + 'static,
    E: EndUserRepo,
    C: Clock,
    G: IdGen,
{
    /// Step 1a: the key's and the team's rpm and concurrency in their precheck form (judged,
    /// nothing written), so a caller already over its limits is refused before the expensive
    /// steps. Snapshot freshness and `authorize(Inference)` are checked first.
    pub async fn gate(&self, p: &Principal, shape: AdmissionShape) -> Result<(), AdmissionFailure> {
        self.judge(p, shape, true).await
    }

    /// The request-rate count of a call that names no model group: the key's and the team's rpm
    /// are judged and the request is written into their windows. For shapes that take no permit.
    pub async fn count_request(
        &self,
        p: &Principal,
        shape: AdmissionShape,
    ) -> Result<(), AdmissionFailure> {
        self.judge(p, shape, false).await
    }

    async fn judge(
        &self,
        p: &Principal,
        shape: AdmissionShape,
        precheck_only: bool,
    ) -> Result<(), AdmissionFailure> {
        self.ready(p, &Action::Inference)?;
        let scopes: Vec<ScopeRequest> = p
            .facts
            .key
            .iter()
            .chain(std::iter::once(&p.facts.team))
            .filter_map(|entity| {
                let rate = entity.policy.as_ref()?.rate?;
                let take_permit = shape.counts_concurrency && rate.max_concurrency.is_some();
                let limits = RateLimits {
                    rpm: rate.rpm.filter(|_| shape.counts_rpm),
                    max_concurrency: rate.max_concurrency.filter(|_| take_permit),
                    enforce: rate.enforce,
                    ..RateLimits::default()
                };
                (limits.rpm.is_some() || take_permit).then(|| ScopeRequest {
                    scope: entity.scope.clone(),
                    limits,
                    rpm_cost: u64::from(shape.counts_rpm),
                    tpm_cost: 0,
                    take_permit,
                    priority: None,
                })
            })
            .collect();
        let request = AdmitRequest {
            request_token: self.ids.ulid().to_string(),
            scopes,
            precheck_only,
            upstream_pressure: false,
        };
        self.limit(&request)
            .await
            .map(drop)
            .inspect_err(|failure| self.count_refusal(shape, failure))
    }

    /// Step 3: every scope of `r` on Redis. Redis unavailable: a permit is refused
    /// (`ConcurrencyUnavailable`, always fail-closed); otherwise `fail_open` judges with this
    /// instance's counters and raises the degraded alert, `fail_closed` refuses.
    pub(super) async fn limit(&self, r: &AdmitRequest) -> Result<Limited, AdmissionFailure> {
        if r.scopes.is_empty() {
            return Ok(Limited::nowhere());
        }
        match self.limiter.admit(r).await {
            Ok(AdmitOutcome::Admitted(grants)) => Ok(Limited {
                via: Via::Redis,
                grants,
            }),
            Ok(AdmitOutcome::Rejected {
                scope,
                kind,
                retry_after,
                limit_is_zero,
                compensated,
            }) => {
                if !compensated {
                    tracing::warn!(event = "ratelimit_compensation_incomplete", %scope);
                    self.compensation.raise(CompensationStep::Compensate);
                }
                Err(self.rate_limited(r, scope, kind, retry_after, limit_is_zero))
            }
            Err(error) => self.limiter_failure(r, error),
        }
    }

    /// A failed limiter call: Redis unavailable degrades, anything else refuses. Scopes the
    /// failed call admitted and could not roll back raise `rate_limit_compensation_failed` first
    /// (ruling 225).
    fn limiter_failure(
        &self,
        r: &AdmitRequest,
        error: LimiterError,
    ) -> Result<Limited, AdmissionFailure> {
        match error {
            LimiterError::Unavailable | LimiterError::Timeout => self.degraded(r),
            LimiterError::Command(error) => {
                tracing::error!(event = "ratelimit_command_failed", %error);
                Err(AdmissionFailure::RateLimiterUnavailable)
            }
            LimiterError::InvalidRequest(reason) => Err(AdmissionFailure::InvalidPlan(reason)),
            LimiterError::Uncompensated(cause) => {
                tracing::error!(event = "ratelimit_compensation_incomplete", %cause);
                self.compensation.raise(CompensationStep::Compensate);
                self.limiter_failure(r, *cause)
            }
        }
    }

    fn degraded(&self, r: &AdmitRequest) -> Result<Limited, AdmissionFailure> {
        if r.scopes
            .iter()
            .any(|s| s.take_permit && s.limits.max_concurrency.is_some())
        {
            tracing::warn!(
                event = "concurrency_unavailable",
                "redis is unavailable; a permit is refused"
            );
            return Err(AdmissionFailure::ConcurrencyUnavailable);
        }
        if !self.cfg.fail_open {
            tracing::warn!(
                event = "ratelimit_unavailable",
                "redis is unavailable; rate limits fail closed"
            );
            return Err(AdmissionFailure::RateLimiterUnavailable);
        }
        self.raise_degraded_alarm();
        match self.local.admit(r, self.clock.now()) {
            AdmitOutcome::Admitted(grants) => Ok(Limited {
                via: Via::Local,
                grants,
            }),
            AdmitOutcome::Rejected {
                scope,
                kind,
                retry_after,
                limit_is_zero,
                ..
            } => Err(self.rate_limited(r, scope, kind, retry_after, limit_is_zero)),
        }
    }

    /// D34: WARN `ratelimit_degraded` and one `ops` outbox event (written off the request path),
    /// paced by the alarm.
    fn raise_degraded_alarm(&self) {
        let now_ms = u64::try_from(self.clock.now().as_millisecond()).unwrap_or(0);
        if !self.alarm.due(now_ms) {
            return;
        }
        tracing::warn!(
            event = "ratelimit_degraded",
            instance = %self.instance,
            "redis is unavailable; fail_open rate limits use this instance's counters"
        );
        let repo = self.repo.clone();
        let alert = AdmissionAlert::RateLimitDegraded {
            instance: self.instance,
        };
        tokio::spawn(async move {
            if let Err(error) = repo.alert(alert).await {
                tracing::warn!(event = "ops_alert_failed", %error);
            }
        });
    }
}

/// Raises `rate_limit_compensation_failed` (E-T21-4, ruling 216) when a limiter write admission
/// had to undo stays in place: off the request path, paced per step by a monotonic clock (the
/// alert paces database writes, it judges no business time); the outbox further keeps one row
/// per instance, step and UTC hour.
pub(super) struct CompensationAlarm<B> {
    repo: B,
    instance: InstanceId,
    /// Counts every failure, paced or not, in `litellm_ratelimit_compensation_failures_total`
    /// (ruling 225).
    metrics: Option<Arc<dyn ServiceMetrics>>,
    started: Instant,
    compensate: AlertPacer,
    release: AlertPacer,
}

impl<B: BillingRepo + Clone + 'static> CompensationAlarm<B> {
    pub(super) fn new(
        repo: B,
        instance: InstanceId,
        metrics: Option<Arc<dyn ServiceMetrics>>,
    ) -> CompensationAlarm<B> {
        CompensationAlarm {
            repo,
            instance,
            metrics,
            started: Instant::now(),
            compensate: AlertPacer::default(),
            release: AlertPacer::default(),
        }
    }

    pub(super) fn raise(&self, step: CompensationStep) {
        if let Some(metrics) = &self.metrics {
            metrics.ratelimit_compensation_failed(step.name());
        }
        let pacer = match step {
            CompensationStep::Compensate => &self.compensate,
            CompensationStep::Release => &self.release,
        };
        let now_ms = u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX);
        if !pacer.due(now_ms) {
            return;
        }
        let repo = self.repo.clone();
        let alert = AdmissionAlert::RateLimitCompensationFailed {
            instance: self.instance,
            step,
        };
        tokio::spawn(async move {
            if let Err(error) = repo.alert(alert).await {
                tracing::warn!(event = "ops_alert_failed", %error);
            }
        });
    }
}
