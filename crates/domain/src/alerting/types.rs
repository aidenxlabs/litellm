//! The 27 designed alert types plus the operational `ops` group, their category and default
//! level (§8.22.2, appendix A.3.8).

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Level {
    Low,
    Medium,
    High,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Category {
    /// Written by the business transaction that changed the state.
    Transactional,
    /// Inferred by a scheduled `alert_detector` task.
    Detector,
    /// Sent in-process because PG itself may be unavailable.
    Sidecar,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum AlertType {
    LlmExceptions,
    LlmTooSlow,
    LlmRequestsHanging,
    BudgetAlerts,
    SpendReports,
    FailedTrackingSpend,
    UserSpendThresholds,
    UserSpendAnomalies,
    DbExceptions,
    DailyReports,
    CooldownDeployment,
    NewModelAdded,
    ModelDeprecationWarnings,
    OutageAlerts,
    RegionOutageAlerts,
    FallbackReports,
    NewVirtualKeyCreated,
    VirtualKeyUpdated,
    VirtualKeyDeleted,
    NewTeamCreated,
    TeamUpdated,
    TeamDeleted,
    NewInternalUserCreated,
    InternalUserUpdated,
    InternalUserDeleted,
    McpToolDescriptionBlocked,
    McpPinnedToolsChanged,
    IntegrationMisconfigured,
    IntegrationStalled,
    GuardrailUnavailable,
    LicenseExpiring,
    LicenseGrace,
    LicenseOverLimit,
    LicenseLapsed,
    LicenseClockRollback,
    LicenseFeatureBlocked,
    LicenseFeatureSkipped,
    LicenseUsageDrift,
    ScimChangeGuardTripped,
    RequestLogWriteFailing,
    BreakGlassUsed,
    JobFailed,
    KekRotationBlocked,
    UncertainBacklog,
    OpsAlertChannelDown,
    /// A rotated key took effect: its successor was claimed (user ruling 61, 2026-12-05).
    KeyRotated,
    /// The attestation of a running appended provider spec is no longer in force; its output cap
    /// is not trusted until it is attested again (design §7.4.6, user ruling 88, 2026-12-06).
    AppendedSpecAttestationBreached,
    /// A stored CEL expression (a `cel_rule` guardrail, a policy condition, an alert route or
    /// silence filter) fails the checks of the running CEL engine and fails closed until it is
    /// saved again (design §8.20.8, ruling 192, 2026-12-07).
    CelExpressionRefused,
    /// A rate-limit reservation or concurrency permit that admission had to give back could not
    /// be returned; the counter recovers only when its window or lease expires (design E-T21-4,
    /// ruling 216, 2026-12-08).
    RateLimitCompensationFailed,
    /// Redis is unavailable and `fail_open` rate limits are judged with this instance's own
    /// counters (design D34; routable since ruling 225, 2026-12-08).
    RatelimitDegraded,
    /// The upstream of an MCP server refuses the server's own credential (platform or
    /// organization); the server reads `unhealthy` (design §8.10.19, ruling 209, 2026-12-08).
    McpServerCredentialRejected,
    /// The sandbox runner of the stdio MCP servers cannot be reached (design §8.10.19, ruling
    /// 209, 2026-12-08).
    SandboxRunnerUnavailable,
    /// A settlement's upstream-reported usage exceeded the operation's contract bound (R8): the
    /// deployment's hard-budget admission is paused for a `Billable` operation and not for a
    /// `MeteredOnly` one (design §8.2, user ruling 261, 2026-12-12).
    ContractOverage,
}

persisted_names!(AlertType, name, {
    LlmExceptions => "llm_exceptions",
    LlmTooSlow => "llm_too_slow",
    LlmRequestsHanging => "llm_requests_hanging",
    BudgetAlerts => "budget_alerts",
    SpendReports => "spend_reports",
    FailedTrackingSpend => "failed_tracking_spend",
    UserSpendThresholds => "user_spend_thresholds",
    UserSpendAnomalies => "user_spend_anomalies",
    DbExceptions => "db_exceptions",
    DailyReports => "daily_reports",
    CooldownDeployment => "cooldown_deployment",
    NewModelAdded => "new_model_added",
    ModelDeprecationWarnings => "model_deprecation_warnings",
    OutageAlerts => "outage_alerts",
    RegionOutageAlerts => "region_outage_alerts",
    FallbackReports => "fallback_reports",
    NewVirtualKeyCreated => "new_virtual_key_created",
    VirtualKeyUpdated => "virtual_key_updated",
    VirtualKeyDeleted => "virtual_key_deleted",
    NewTeamCreated => "new_team_created",
    TeamUpdated => "team_updated",
    TeamDeleted => "team_deleted",
    NewInternalUserCreated => "new_internal_user_created",
    InternalUserUpdated => "internal_user_updated",
    InternalUserDeleted => "internal_user_deleted",
    McpToolDescriptionBlocked => "mcp_tool_description_blocked",
    McpPinnedToolsChanged => "mcp_pinned_tools_changed",
    IntegrationMisconfigured => "integration_misconfigured",
    IntegrationStalled => "integration_stalled",
    GuardrailUnavailable => "guardrail_unavailable",
    LicenseExpiring => "license_expiring",
    LicenseGrace => "license_grace",
    LicenseOverLimit => "license_over_limit",
    LicenseLapsed => "license_lapsed",
    LicenseClockRollback => "license_clock_rollback",
    LicenseFeatureBlocked => "license_feature_blocked",
    LicenseFeatureSkipped => "license_feature_skipped",
    LicenseUsageDrift => "license_usage_drift",
    ScimChangeGuardTripped => "scim_change_guard_tripped",
    RequestLogWriteFailing => "request_log_write_failing",
    BreakGlassUsed => "break_glass_used",
    JobFailed => "job_failed",
    KekRotationBlocked => "kek_rotation_blocked",
    UncertainBacklog => "uncertain_backlog",
    OpsAlertChannelDown => "ops_alert_channel_down",
    KeyRotated => "key_rotated",
    AppendedSpecAttestationBreached => "appended_spec_attestation_breached",
    CelExpressionRefused => "cel_expression_refused",
    RateLimitCompensationFailed => "rate_limit_compensation_failed",
    RatelimitDegraded => "ratelimit_degraded",
    McpServerCredentialRejected => "mcp_server_credential_rejected",
    SandboxRunnerUnavailable => "sandbox_runner_unavailable",
    ContractOverage => "contract_overage",
});

impl AlertType {
    pub const ALL: [AlertType; 53] = [
        AlertType::LlmExceptions,
        AlertType::LlmTooSlow,
        AlertType::LlmRequestsHanging,
        AlertType::BudgetAlerts,
        AlertType::SpendReports,
        AlertType::FailedTrackingSpend,
        AlertType::UserSpendThresholds,
        AlertType::UserSpendAnomalies,
        AlertType::DbExceptions,
        AlertType::DailyReports,
        AlertType::CooldownDeployment,
        AlertType::NewModelAdded,
        AlertType::ModelDeprecationWarnings,
        AlertType::OutageAlerts,
        AlertType::RegionOutageAlerts,
        AlertType::FallbackReports,
        AlertType::NewVirtualKeyCreated,
        AlertType::VirtualKeyUpdated,
        AlertType::VirtualKeyDeleted,
        AlertType::NewTeamCreated,
        AlertType::TeamUpdated,
        AlertType::TeamDeleted,
        AlertType::NewInternalUserCreated,
        AlertType::InternalUserUpdated,
        AlertType::InternalUserDeleted,
        AlertType::McpToolDescriptionBlocked,
        AlertType::McpPinnedToolsChanged,
        AlertType::IntegrationMisconfigured,
        AlertType::IntegrationStalled,
        AlertType::GuardrailUnavailable,
        AlertType::LicenseExpiring,
        AlertType::LicenseGrace,
        AlertType::LicenseOverLimit,
        AlertType::LicenseLapsed,
        AlertType::LicenseClockRollback,
        AlertType::LicenseFeatureBlocked,
        AlertType::ScimChangeGuardTripped,
        AlertType::RequestLogWriteFailing,
        AlertType::BreakGlassUsed,
        AlertType::JobFailed,
        AlertType::KekRotationBlocked,
        AlertType::UncertainBacklog,
        AlertType::OpsAlertChannelDown,
        AlertType::LicenseFeatureSkipped,
        AlertType::LicenseUsageDrift,
        AlertType::KeyRotated,
        AlertType::AppendedSpecAttestationBreached,
        AlertType::CelExpressionRefused,
        AlertType::RateLimitCompensationFailed,
        AlertType::RatelimitDegraded,
        AlertType::McpServerCredentialRejected,
        AlertType::SandboxRunnerUnavailable,
        AlertType::ContractOverage,
    ];

    /// The 27 types of the legacy system; the remainder is the `ops` group.
    pub fn is_ops(self) -> bool {
        matches!(
            self,
            AlertType::IntegrationMisconfigured
                | AlertType::IntegrationStalled
                | AlertType::GuardrailUnavailable
                | AlertType::LicenseExpiring
                | AlertType::LicenseGrace
                | AlertType::LicenseOverLimit
                | AlertType::LicenseLapsed
                | AlertType::LicenseClockRollback
                | AlertType::LicenseFeatureBlocked
                | AlertType::LicenseFeatureSkipped
                | AlertType::LicenseUsageDrift
                | AlertType::ScimChangeGuardTripped
                | AlertType::RequestLogWriteFailing
                | AlertType::BreakGlassUsed
                | AlertType::JobFailed
                | AlertType::KekRotationBlocked
                | AlertType::UncertainBacklog
                | AlertType::OpsAlertChannelDown
                | AlertType::AppendedSpecAttestationBreached
                | AlertType::CelExpressionRefused
                | AlertType::RateLimitCompensationFailed
                | AlertType::RatelimitDegraded
                | AlertType::McpServerCredentialRejected
                | AlertType::SandboxRunnerUnavailable
                | AlertType::ContractOverage
        )
    }

    pub fn category(self) -> Category {
        match self {
            AlertType::DbExceptions | AlertType::RequestLogWriteFailing => Category::Sidecar,
            AlertType::LlmTooSlow
            | AlertType::LlmRequestsHanging
            | AlertType::SpendReports
            | AlertType::FailedTrackingSpend
            | AlertType::UserSpendThresholds
            | AlertType::UserSpendAnomalies
            | AlertType::DailyReports
            | AlertType::ModelDeprecationWarnings
            | AlertType::OutageAlerts
            | AlertType::RegionOutageAlerts
            | AlertType::FallbackReports
            | AlertType::IntegrationStalled
            | AlertType::LicenseExpiring
            | AlertType::LicenseGrace
            | AlertType::LicenseOverLimit
            | AlertType::LicenseLapsed
            | AlertType::UncertainBacklog
            | AlertType::CelExpressionRefused
            | AlertType::McpServerCredentialRejected
            | AlertType::SandboxRunnerUnavailable => Category::Detector,
            AlertType::LlmExceptions
            | AlertType::BudgetAlerts
            | AlertType::CooldownDeployment
            | AlertType::NewModelAdded
            | AlertType::NewVirtualKeyCreated
            | AlertType::VirtualKeyUpdated
            | AlertType::VirtualKeyDeleted
            | AlertType::KeyRotated
            | AlertType::NewTeamCreated
            | AlertType::TeamUpdated
            | AlertType::TeamDeleted
            | AlertType::NewInternalUserCreated
            | AlertType::InternalUserUpdated
            | AlertType::InternalUserDeleted
            | AlertType::McpToolDescriptionBlocked
            | AlertType::McpPinnedToolsChanged
            | AlertType::IntegrationMisconfigured
            | AlertType::GuardrailUnavailable
            | AlertType::LicenseClockRollback
            | AlertType::LicenseFeatureBlocked
            | AlertType::LicenseFeatureSkipped
            | AlertType::LicenseUsageDrift
            | AlertType::ScimChangeGuardTripped
            | AlertType::BreakGlassUsed
            | AlertType::JobFailed
            | AlertType::KekRotationBlocked
            | AlertType::OpsAlertChannelDown
            | AlertType::AppendedSpecAttestationBreached
            | AlertType::RateLimitCompensationFailed
            | AlertType::RatelimitDegraded
            | AlertType::ContractOverage => Category::Transactional,
        }
    }

    /// The `default level` column of §8.22.2. `outage_alerts` and `region_outage_alerts` are
    /// Medium here (minor tier), the major tier is raised by the detector.
    pub fn default_level(self) -> Level {
        match self {
            AlertType::LlmTooSlow
            | AlertType::SpendReports
            | AlertType::DailyReports
            | AlertType::NewModelAdded
            | AlertType::FallbackReports => Level::Low,
            AlertType::LlmRequestsHanging
            | AlertType::UserSpendThresholds
            | AlertType::UserSpendAnomalies
            | AlertType::CooldownDeployment
            | AlertType::ModelDeprecationWarnings
            | AlertType::OutageAlerts
            | AlertType::RegionOutageAlerts
            | AlertType::McpToolDescriptionBlocked
            | AlertType::McpPinnedToolsChanged
            | AlertType::IntegrationMisconfigured
            | AlertType::IntegrationStalled
            | AlertType::LicenseExpiring
            | AlertType::LicenseFeatureBlocked
            | AlertType::LicenseFeatureSkipped
            | AlertType::LicenseUsageDrift
            | AlertType::JobFailed
            | AlertType::OpsAlertChannelDown
            | AlertType::RateLimitCompensationFailed
            | AlertType::McpServerCredentialRejected => Level::Medium,
            AlertType::LlmExceptions
            | AlertType::BudgetAlerts
            | AlertType::FailedTrackingSpend
            | AlertType::DbExceptions
            | AlertType::NewVirtualKeyCreated
            | AlertType::VirtualKeyUpdated
            | AlertType::VirtualKeyDeleted
            | AlertType::KeyRotated
            | AlertType::NewTeamCreated
            | AlertType::TeamUpdated
            | AlertType::TeamDeleted
            | AlertType::NewInternalUserCreated
            | AlertType::InternalUserUpdated
            | AlertType::InternalUserDeleted
            | AlertType::GuardrailUnavailable
            | AlertType::LicenseGrace
            | AlertType::LicenseOverLimit
            | AlertType::LicenseLapsed
            | AlertType::LicenseClockRollback
            | AlertType::ScimChangeGuardTripped
            | AlertType::RequestLogWriteFailing
            | AlertType::BreakGlassUsed
            | AlertType::KekRotationBlocked
            | AlertType::UncertainBacklog
            | AlertType::AppendedSpecAttestationBreached
            | AlertType::CelExpressionRefused
            | AlertType::RatelimitDegraded
            | AlertType::SandboxRunnerUnavailable
            | AlertType::ContractOverage => Level::High,
        }
    }
}
