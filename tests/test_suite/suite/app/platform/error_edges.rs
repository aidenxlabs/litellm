//! The wait a platform error asks a client to observe.

use std::time::Duration;

use litellm_app::platform::error::{PlatformError, RenderReason};

#[test]
fn only_a_full_queue_or_exhausted_provider_budgets_carry_a_retry_after() {
    let wait = Duration::from_secs(7);
    assert_eq!(
        PlatformError::QueueFull { retry_after: wait }.retry_after(),
        Some(wait)
    );
    assert_eq!(
        PlatformError::NoDeploymentsWithProviderBudgetRouting {
            retry_after: Some(wait)
        }
        .retry_after(),
        Some(wait)
    );
    assert_eq!(
        PlatformError::NoDeploymentsWithProviderBudgetRouting { retry_after: None }.retry_after(),
        None
    );
    for error in [
        PlatformError::PromptRender {
            reason: RenderReason::MissingVariable,
        },
        PlatformError::PromptSourceUnavailable,
        PlatformError::PolicyUnresolvable,
        PlatformError::SmartRouteTargetForbidden,
        PlatformError::SessionStateLost,
        PlatformError::SandboxUnavailable,
        PlatformError::HarnessInstallFailed,
        PlatformError::TurnInProgress,
        PlatformError::SandboxBudgetExceeded,
        PlatformError::StreamingNotSupported,
        PlatformError::PdfTooLargeForInlineExtraction,
        PlatformError::NoDeploymentsWithTagRouting,
        PlatformError::AgentBackendUnavailable,
        PlatformError::AgentBackendNotServed,
    ] {
        assert_eq!(error.retry_after(), None, "{}", error.code());
    }
}
