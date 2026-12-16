//! Plugin failure folding (§6.6, §8.6): a plugin's own failure (an error, a panic, a timeout, or a
//! rejection whose status is outside [`REJECT_STATUSES`]) becomes a verdict by the plugin's
//! `failure_mode`. `app::plugins::PluginChain` applies it to every hook.

use std::ops::RangeInclusive;

/// The statuses a plugin may reject a call with; a rejection with any other status is the
/// plugin's failure.
pub const REJECT_STATUSES: RangeInclusive<u16> = 400..=599;

/// The longest plugin code a client is shown.
const PLUGIN_CODE_MAX: usize = 64;
/// The code a plugin verdict is shown with when its own is blank or one of the gateway's.
const PLUGIN_FALLBACK_CODE: &str = "plugin_rejected";

/// Every code the gateway's error mapping (`litellm_api_http::error::status_and_code`) can
/// return ([协调方按推荐裁定 2026-12-08：ruling 227]). A plugin verdict that uses one of them is
/// shown as `plugin_rejected` ([`plugin_code`]), so a plugin cannot pose as the gateway.
pub const RESERVED_CODES: &[&str] = &[
    "invalid_control",
    "invalid_request",
    "model_not_found",
    "model_unavailable",
    "plugin_aborted",
    "plugin_unavailable",
    "plugin_timeout",
    "plugin_invalid_status",
    "settlement_unavailable",
    "settlement_uncertain",
    "client_closed_request",
    "bridge_unavailable",
    "internal_error",
    "unauthenticated",
    "auth_throttled",
    "forbidden",
    "not_ready",
    "already_initialized",
    "persistence_unavailable",
    "license_required",
    "auth_unavailable",
    "csrf_failed",
    "no_deployment_available",
    "pinned_target_unavailable",
    "no_authorized_deployment",
    "upstream_rate_limited",
    "upstream_auth",
    "upstream_payment_required",
    "upstream_not_found",
    "upstream_timeout",
    "context_window_exceeded",
    "content_policy_violation",
    "upstream_bad_request",
    "upstream_server",
    "upstream_overloaded",
    "upstream_connection",
    "plugin_rejected",
    "plugin_reauthorization_required",
    "unsupported_parameter",
    "n_not_supported",
    "max_tokens_required",
    "malformed_parameter",
    "thinking_budget_above_limit",
    "rate_limited",
    "limit_is_zero",
    "budget_exceeded",
    "cost_unbounded",
    "model_not_allowed",
    "blocked",
    "expired",
    "tag_not_allowed",
    "end_user_capacity_exceeded",
    "end_user_auto_create_disabled",
    "end_user_required",
    "request_exceeds_ptu_share",
    "billing_backlog_exceeded",
    "deployment_contract_paused",
    "concurrency_unavailable",
    "ratelimit_unavailable",
    "lease_lost",
    "payload_too_large",
    "request_timeout",
    "rate_limiter_unavailable",
    "shutting_down",
    "file_use_limited",
    "context_management_unavailable",
    "maintenance",
    "previous_response_not_found",
    "previous_response_not_completed",
    "batch_input_changed",
    "invalid_plan",
    "guardrail_unavailable",
    "guardrail_protocol_unsupported",
    "guardrail_modification_forbidden",
    "guardrail_pipeline_blocked",
    "unknown_guardrail",
    "guardrail_consent_required",
    "guardrail_param_not_overridable",
    "not_found",
    "resource_not_ready",
    "job_not_cancellable",
    "background_requires_store",
    "background_capacity",
    "unsupported_file_type",
    "conversation_not_supported",
    "cache_control_forbidden",
    "pdf_too_large_for_inline_extraction",
    "prompt_render_error",
    "prompt_source_unavailable",
    "policy_unresolvable",
    "smart_route_target_forbidden",
    "session_state_lost",
    "sandbox_unavailable",
    "harness_install_failed",
    "turn_in_progress",
    "sandbox_budget_exceeded",
    "streaming_not_supported",
    "queue_full",
    "no_deployments_with_tag_routing",
    "no_deployments_with_provider_budget_routing",
    "invalid_priority",
];

/// Plugin text is the plugin's own, so it is bounded and stripped of control characters.
pub fn plugin_text(text: &str, max: usize) -> String {
    text.chars().filter(|c| !c.is_control()).take(max).collect()
}

/// The code a plugin verdict reaches the client with, on every wire (the error body and a
/// mid-stream error frame): the plugin's own code as [`plugin_text`], or `plugin_rejected` when
/// that is blank or one of [`RESERVED_CODES`].
pub fn plugin_code(code: &str) -> String {
    let code = plugin_text(code, PLUGIN_CODE_MAX);
    if code.is_empty() || RESERVED_CODES.contains(&code.as_str()) {
        PLUGIN_FALLBACK_CODE.to_owned()
    } else {
        code
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailureMode {
    FailOpen,
    FailClosed,
}

/// How a plugin failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PluginFault {
    /// The hook returned `PluginError`.
    Error,
    Panic,
    Timeout,
    /// The hook rejected with a status outside [`REJECT_STATUSES`].
    InvalidStatus,
}

impl PluginFault {
    pub fn name(self) -> &'static str {
        match self {
            PluginFault::Error => "error",
            PluginFault::Panic => "panic",
            PluginFault::Timeout => "timeout",
            PluginFault::InvalidStatus => "invalid_status",
        }
    }
}

/// The refusal a fail-closed plugin's failure answers the call with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FaultRefusal {
    pub status: u16,
    pub code: &'static str,
    pub message: &'static str,
}

/// What a plugin's failure means for the call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FaultVerdict {
    /// `fail_open`: the call goes on as if the plugin had not run.
    Continue,
    /// `fail_closed`: the call is refused.
    Reject(FaultRefusal),
}

/// `fail_open` continues whatever the fault; `fail_closed` refuses with 503
/// `plugin_unavailable` for an error or a panic, 504 `plugin_timeout` for a timeout and 500
/// `plugin_invalid_status` for a rejection with an invalid status. The three codes are
/// registered in `litellm_api_http::refusal_codes` and reserved against plugins
/// ([`RESERVED_CODES`]).
pub fn fold(fault: PluginFault, mode: FailureMode) -> FaultVerdict {
    match mode {
        FailureMode::FailOpen => FaultVerdict::Continue,
        FailureMode::FailClosed => FaultVerdict::Reject(refusal(fault)),
    }
}

fn refusal(fault: PluginFault) -> FaultRefusal {
    let (status, code, message) = match fault {
        PluginFault::Error | PluginFault::Panic => {
            (503, "plugin_unavailable", "plugin unavailable")
        }
        PluginFault::Timeout => (504, "plugin_timeout", "plugin did not respond in time"),
        PluginFault::InvalidStatus => (
            500,
            "plugin_invalid_status",
            "plugin returned an invalid verdict",
        ),
    };
    FaultRefusal {
        status,
        code,
        message,
    }
}
