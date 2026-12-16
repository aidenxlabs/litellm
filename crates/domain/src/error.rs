//! Domain-rule errors of admission (spec §6.5): `AdmissionFailure::to_domain` classifies an
//! admission refusal as one of them; the api layer maps `AppError` to protocol-specific
//! responses (`api_http::error::status_and_code`).

use crate::{limits::LimitScope, ratelimit::RetryAfter};

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum DomainError {
    #[error("forbidden")]
    Forbidden,
    #[error("budget exceeded for {scope}")]
    BudgetExceeded { scope: LimitScope },
    #[error("rate limited for {scope}, retry after {} s", retry_after.secs)]
    RateLimited {
        scope: LimitScope,
        retry_after: RetryAfter,
    },
    #[error("model not allowed")]
    ModelNotAllowed,
    #[error("invalid request: {reason}")]
    InvalidRequest { reason: String },
    #[error("end-user capacity exceeded")]
    EndUserCapacityExceeded,
    #[error("previous response is not completed")]
    PreviousResponseNotCompleted,
    #[error("cost cannot be bounded")]
    Unboundable,
}
