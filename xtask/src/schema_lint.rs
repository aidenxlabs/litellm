//! Static schema lint (ruling 144; re-audit 2026-12-07 C2, C8, D12). It reads
//! `scripts/schema.sql` and the SQL text of every compile-time checked sqlx macro under `crates/`;
//! it never connects to a database.
//!
//! Rules:
//! - [`SchemaRule::UnindexedQuery`]: a query on an allowlisted large table must be served by an
//!   index of that table in `schema.sql`. An index serves a table reference when its partial
//!   predicate (if any) is implied by the query text and either the predicate itself selects the
//!   rows or its leading key terms are constrained by the WHERE/ON predicates of the reference and
//!   that prefix holds a selective term (a column without an enum CHECK and not boolean, or an
//!   expression). A reference with no predicate is served by an index led by its `ORDER BY ...
//!   LIMIT` column. Predicates of an optional filter (`$n IS NULL OR col = $n`, `$n OR ...`) do not
//!   count. The lint is a static approximation: it checks that a usable index prefix exists, not
//!   that the planner picks it, and it does not check each branch of an OR separately.
//! - [`SchemaRule::EnumCheckMissing`] and [`SchemaRule::EnumCheckMismatch`]: every configured enum
//!   column carries a `CHECK (col IN (...))` whose list equals the domain enum's persisted names
//!   (or, for a column holding a subset or a parsed value, whose every value the domain accepts).
//! - [`SchemaRule::EnumColumnUnmapped`] and [`SchemaRule::StaleEnumExemption`]: every enum-checked
//!   column of `schema.sql` is either cross-checked (configured) or listed with a reason in
//!   [`UNMAPPED_ENUM_COLUMNS`]; a listed column that is configured or lost its CHECK is stale.
//! - [`SchemaRule::MoneyUnchecked`]: a `numeric` money column (`*cost*`, `*amount*`, `*price*`,
//!   `*fee*`, `settled`, `reserved`, `adjustments`, `billed`, `captured`) carries
//!   `CHECK (col >= 0)` or `CHECK (col > 0)` unless it is signed by design (allowlisted).
//! - [`SchemaRule::StaleExemption`]: an index exemption that matches no query is removed.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use litellm_domain::admin::settings::ImageKind;
use litellm_domain::admission::models::ModelGroupKind;
use litellm_domain::alerting::types::AlertType;
use litellm_domain::authz::Role;
use litellm_domain::billing::{
    AttachedRole, BillingOpState, ChargePolicy, OperationRole, SettlementBasis, SettlementContract,
    UsageOrigin,
};
use litellm_domain::credential::CredentialKind;
use litellm_domain::guardrails::Mode;
use litellm_domain::guardrails::failure::{GuardrailStatus, OnFail};
use litellm_domain::guardrails::mounts::InstanceStatus;
use litellm_domain::guardrails::stream::StreamPolicy;
use litellm_domain::identity::login::{ClaimStatus, IdentityChannel, UserStatus};
use litellm_domain::identity::mapping::RoleSync;
use litellm_domain::identity::provider::{ProviderKind, ProviderMode};
use litellm_domain::integrations::consent::ConsentTarget;
use litellm_domain::integrations::event::EventKind;
use litellm_domain::limits::{BudgetPeriod, ScopeKind};
use litellm_domain::mcp::auth::ClientAuthMethod;
use litellm_domain::mcp::server::{ApprovalStatus, NetworkExposure, UpstreamTransport};
use litellm_domain::oauth::grant::GrantKind;
use litellm_domain::platform::agent::record::{CardVersion, ExecutionMode, Publicity};
use litellm_domain::platform::policy::state::PolicyStatus;
use litellm_domain::platform::prompt::template::{SourceKind, VersionOrigin};
use litellm_domain::platform::workflow::RunStatus;
use litellm_domain::request_log::client_kind::ClientKind;
use litellm_domain::resource::ResourceKind;
use litellm_domain::responses::ResponseProtocol;
use litellm_domain::router::UpstreamErrorClass;
use litellm_domain::sandbox::instance::InstanceState;
use litellm_domain::sandbox::session::HarnessSessionState;
use litellm_domain::smart_routing::adaptive::request_type::RequestType;
use litellm_domain::smart_routing::profile::RouterKind;
use litellm_domain::state::api_key::ApiKeyStatus;
use litellm_domain::state::async_job::AsyncJobState;
use litellm_domain::state::license::LicenseState;
use litellm_domain::state::managed_resource::{BindingState, ResourceState};
use litellm_domain::state::response::ResponseState;
use litellm_ports::alerting::ChannelKind;
use litellm_ports::health_log::CheckSource;
use litellm_ports::mcp::{SigningKeyState, UserCredentialKind};
use litellm_ports::mcp_catalog::ToolPolicy;
use litellm_ports::mcp_server_ops::{HealthErrorClass, HealthStatus};
use litellm_ports::ops::Role as InstanceRole;
use litellm_ports::secrets::RewrapPhase;
use litellm_ports::settings::AssetKind;
use litellm_ports::shadow_evals::{AttemptOutcome, TargetKind};
use litellm_ports::spend::Granularity;
use litellm_ports::spend_exports::ExportFormat;
use litellm_ports::system_admin::AckKind;
use litellm_ports::tenancy::AuditActorKind;

use crate::XtaskError;
use crate::strict_scan::{line_of, macro_sql, relative, rust_files};

/// What a finding reports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SchemaRule {
    /// A query on a large table that no index of the table serves.
    UnindexedQuery { table: String },
    /// A configured enum column without a `CHECK (col IN (...))`.
    EnumCheckMissing { table: String, column: String },
    /// A configured enum column whose CHECK list differs from the domain: values the domain has
    /// and the CHECK lacks, and values the CHECK has and the domain refuses.
    EnumCheckMismatch {
        table: String,
        column: String,
        missing: Vec<String>,
        extra: Vec<String>,
    },
    /// An enum-checked column that is neither cross-checked nor listed in
    /// [`UNMAPPED_ENUM_COLUMNS`] with a reason.
    EnumColumnUnmapped { table: String, column: String },
    /// An [`UNMAPPED_ENUM_COLUMNS`] entry whose column is cross-checked or has no enum CHECK.
    StaleEnumExemption { table: String, column: String },
    /// A money column that accepts negative values.
    MoneyUnchecked { table: String, column: String },
    /// An index exemption that matched no query.
    StaleExemption { table: String, needle: String },
}

/// One finding: the file and line it points at (for schema rules, `scripts/schema.sql` and the
/// line of the table).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub path: PathBuf,
    pub line: usize,
    pub rule: SchemaRule,
}

/// A query on a large table accepted without an index, with the reason.
#[derive(Debug, Clone, Copy)]
pub struct Exemption {
    /// Workspace-relative path of the file holding the query.
    pub path: &'static str,
    pub table: &'static str,
    /// A substring of the query's SQL text that identifies it.
    pub needle: &'static str,
    pub reason: &'static str,
}

/// How the values of an enum column are checked against the domain.
pub enum Expect {
    /// The CHECK list equals these names.
    Exact(Vec<&'static str>),
    /// Every CHECK value is accepted by the domain parser (subsets and parsed values).
    Accepted(fn(&str) -> bool),
}

pub struct EnumColumn {
    pub table: &'static str,
    pub column: &'static str,
    pub expect: Expect,
}

/// What the lint checks; [`workspace_config`] is the configuration of this repository.
pub struct LintConfig {
    pub large_tables: Vec<&'static str>,
    pub exemptions: Vec<Exemption>,
    pub enum_columns: Vec<EnumColumn>,
    /// `(table, column, reason)` enum-checked columns no domain or ports enum holds.
    pub unmapped_enums: Vec<(&'static str, &'static str, &'static str)>,
    /// `(table, column)` money columns that are signed by design.
    pub signed_money: Vec<(&'static str, &'static str)>,
}

/// The tables whose queries must be index-served: the append-only logs, ledgers and rollups that
/// grow with traffic (re-audit 2026-12-07 D1-D7).
pub const LARGE_TABLES: [&str; 7] = [
    "audit_log",
    "billing_operations",
    "deployment_health_checks",
    "request_log_bodies",
    "request_logs",
    "request_rollups",
    "spend_rollups",
];

/// Queries on a large table that read it whole by design. Each names why no index applies.
pub const EXEMPTIONS: [Exemption; 0] = [];

/// Money columns that may be negative by design (savings against a baseline).
pub const SIGNED_MONEY: [(&str, &str); 5] = [
    ("smart_router_session_rollups", "saved_cost"),
    ("smart_router_session_rollups", "estimated_saved_cost"),
    ("smart_router_daily_rollups", "saved_cost"),
    ("smart_router_daily_rollups", "estimated_saved_cost"),
    ("spend_events", "baseline_cost"),
];

/// Enum-checked columns whose values no domain or ports enum holds, with the reason. Every other
/// `CHECK (col IN (...))` column of `schema.sql` is cross-checked by [`enum_columns`]; a new
/// enum column in neither list is a finding (ruling 144 C2, audit 2026-12-08 F3).
pub const UNMAPPED_ENUM_COLUMNS: [(&str, &str, &str); 49] = [
    (
        "billing_operation_tombstone_accounts",
        "state",
        "the terminal budget_reservations states (settled, released) copied by the archive statement; SQL literals of the ledger like budget_reservations.state, no domain enum (ruling 213)",
    ),
    (
        "deployments",
        "admin_state",
        "enabled/disabled pair written as SQL literals by infra-postgres; the domain deployment admin-state machine was documentation-only and removed (ruling 215)",
    ),
    (
        "service_accounts",
        "status",
        "service account status pair; no domain or ports enum holds it (infra-postgres SQL literals)",
    ),
    (
        "api_keys",
        "kind",
        "key kind is written as SQL literals by the key issuers in infra-postgres; no domain or ports enum",
    ),
    (
        "api_keys",
        "origin",
        "key origin is written as SQL literals by the key issuers in infra-postgres; no domain or ports enum",
    ),
    (
        "verified_subjects",
        "kind",
        "single-value column (human); no domain enum",
    ),
    (
        "verified_subjects",
        "verified_via",
        "single-value column (sso_interactive); no domain enum",
    ),
    (
        "smart_router_session_rollups",
        "principal_kind",
        "written by infra-postgres/src/smart_rollups.rs as SQL literals; no domain or ports enum",
    ),
    (
        "shadow_eval_jobs",
        "direction",
        "direction strings of app router/smart/shadow_evals.rs and infra-postgres/src/shadow_evals.rs; no domain or ports enum",
    ),
    (
        "mcp_servers",
        "discovery_mode",
        "no domain or ports enum holds the discovery modes (infra-postgres SQL literals)",
    ),
    (
        "mcp_servers",
        "dcr_mode",
        "no domain or ports enum holds the DCR modes (infra-postgres SQL literals)",
    ),
    (
        "prompts",
        "managed_by",
        "single-value marker (seed) written by the seed loader; no domain enum",
    ),
    (
        "prompt_sync_runs",
        "outcome",
        "written by infra-postgres/src/prompts.rs as SQL literals; no domain or ports enum",
    ),
    (
        "policies",
        "managed_by",
        "single-value marker (seed) written by the seed loader; no domain enum",
    ),
    (
        "deferred_effects",
        "kind",
        "deferred effect kinds are SQL literals of infra-postgres; no domain or ports enum",
    ),
    (
        "catalog_versions",
        "doc_kind",
        "written by infra-postgres/src/catalog.rs and admin_pricing.rs; no domain or ports enum",
    ),
    (
        "catalog_versions",
        "source",
        "written by infra-postgres/src/catalog.rs and admin_pricing.rs; no domain or ports enum",
    ),
    (
        "billing_resolutions",
        "decision",
        "written by infra-postgres/src/billing/settle.rs from app admin/billing_ops.rs; no domain or ports enum",
    ),
    (
        "budget_reservations",
        "state",
        "reservation state is SQL literals of the ledger statements; no domain enum (design §6.6 gap, reported)",
    ),
    (
        "spend_events",
        "status",
        "written by infra-postgres/src/billing/settle.rs and import.rs; no domain enum (design §6.6 gap, reported)",
    ),
    (
        "spend_events",
        "kind",
        "event kind is SQL literals of the ledger statements; no domain or ports enum",
    ),
    (
        "spend_rollups",
        "scope_type",
        "rollup scope types are SQL literals of infra-postgres/src/billing/settle.rs; no domain or ports enum",
    ),
    (
        "integrations",
        "scope",
        "integration scope strings live in app integrations/admin.rs and infra-postgres; no domain or ports enum",
    ),
    (
        "integrations",
        "status",
        "written by infra-postgres/src/integrations_admin.rs; no domain or ports enum",
    ),
    (
        "integrations",
        "content",
        "written by infra-postgres/src/integrations.rs; no domain or ports enum",
    ),
    (
        "integration_cursors",
        "state",
        "written by infra-postgres/src/integrations_admin.rs; no domain or ports enum",
    ),
    (
        "integration_cursors",
        "breaker_state",
        "written by infra-postgres/src/integrations.rs; no domain or ports enum",
    ),
    (
        "integration_gaps",
        "reason",
        "written by infra-postgres/src/integrations.rs; no domain or ports enum",
    ),
    (
        "export_runs",
        "status",
        "export run status is SQL literals of infra-postgres; no domain or ports enum",
    ),
    (
        "guardrail_mounts",
        "scope_kind",
        "mount scope kinds are not a domain enum (MountSource also holds default_on/enforced)",
    ),
    (
        "guardrail_rollups",
        "subject_kind",
        "single-value column (guardrail) written by infra-postgres/src/guardrail_lists.rs",
    ),
    (
        "content_filter_lists",
        "kind",
        "list kinds live in app guardrails/content_lists.rs; no domain or ports enum",
    ),
    (
        "alert_channels",
        "status",
        "channel status pair; no domain or ports enum holds it (infra-postgres SQL literals)",
    ),
    (
        "alert_routes",
        "scope_type",
        "route scope strings live in app integrations/admin.rs and infra-postgres/src/alerting.rs; no domain or ports enum",
    ),
    (
        "alert_routes",
        "min_level",
        "domain alerting Level has no persisted-name table; infra-postgres/src/alerting.rs maps the strings",
    ),
    (
        "alert_deliveries",
        "result",
        "delivery results are strings of app alerting/channels.rs; no domain or ports enum",
    ),
    (
        "idp_role_mappings",
        "match_kind",
        "written by infra-postgres/src/identity.rs; no domain or ports enum",
    ),
    (
        "scim_external_ids",
        "resource_type",
        "SCIM resource types of app identity/scim.rs and infra-postgres/src/scim.rs; no domain or ports enum",
    ),
    (
        "lost_provider_copies",
        "state",
        "written by infra-postgres/src/resources.rs; no domain or ports enum",
    ),
    (
        "enqueued_token_reservations",
        "scope_kind",
        "enqueued quota scope kinds bound by infra-postgres/src/billing/enqueued.rs; no dedicated domain enum",
    ),
    (
        "passthrough_endpoints",
        "auth",
        "passthrough auth strings; no domain or ports enum with a name table",
    ),
    (
        "key_storage_targets",
        "backend",
        "domain key_storage keeps the backend names in a private constant, not an enum",
    ),
    (
        "mcp_permissions",
        "subject_kind",
        "ports SubjectRef carries ids in its variants; it has no name table the lint can enumerate",
    ),
    (
        "tools",
        "kind",
        "tool kinds are strings of app mcp/bridge.rs; no domain or ports enum",
    ),
    (
        "settings",
        "namespace",
        "setting namespaces live in app admin/settings.rs; no domain or ports enum",
    ),
    (
        "spend_exports",
        "state",
        "export job states are SQL literals of infra-postgres; no domain or ports enum",
    ),
    (
        "user_provider_connections",
        "state",
        "connection states are SQL literals of infra-postgres; no domain or ports enum",
    ),
    (
        "deployment_health_checks",
        "status",
        "health check statuses are SQL literals of infra-postgres; no domain or ports enum",
    ),
    (
        "request_log_erasures",
        "state",
        "erasure states are SQL literals of infra-postgres; no domain or ports enum",
    ),
];

fn names(list: &'static [&'static str]) -> Expect {
    Expect::Exact(list.to_vec())
}

/// The `role` column values of [`OperationRole`]; the exhaustive match fails to compile when a
/// variant is added, so the list cannot fall behind the enum.
fn operation_role_names() -> Vec<&'static str> {
    let all = [
        OperationRole::Primary,
        OperationRole::Attached(AttachedRole::Compaction),
        OperationRole::StorageAccrual,
    ];
    all.iter()
        .map(|role| match role {
            OperationRole::Primary | OperationRole::Attached(_) | OperationRole::StorageAccrual => {
                role.name()
            }
        })
        .collect()
}

/// The names of [`SettlementBasis`] (exhaustive witness, see [`operation_role_names`]).
fn settlement_basis_names() -> Vec<&'static str> {
    let all = [
        SettlementBasis::Authoritative,
        SettlementBasis::ProvenZero,
        SettlementBasis::ContractEstimated,
        SettlementBasis::PartialEvidence,
        SettlementBasis::Unknown,
    ];
    all.iter()
        .map(|basis| match basis {
            SettlementBasis::Authoritative
            | SettlementBasis::ProvenZero
            | SettlementBasis::ContractEstimated
            | SettlementBasis::PartialEvidence
            | SettlementBasis::Unknown => basis.name(),
        })
        .collect()
}

/// The names of [`RunStatus`] (exhaustive witness).
fn run_status_names() -> Vec<&'static str> {
    let all = [
        RunStatus::Pending,
        RunStatus::Running,
        RunStatus::Paused,
        RunStatus::Completed,
        RunStatus::Failed,
    ];
    all.iter()
        .map(|status| match status {
            RunStatus::Pending
            | RunStatus::Running
            | RunStatus::Paused
            | RunStatus::Completed
            | RunStatus::Failed => status.as_str(),
        })
        .collect()
}

/// The names of [`ChannelKind`] (exhaustive witness).
fn channel_kind_names() -> Vec<&'static str> {
    let all = [
        ChannelKind::Slack,
        ChannelKind::Teams,
        ChannelKind::Webhook,
        ChannelKind::Smtp,
        ChannelKind::SendGrid,
        ChannelKind::Resend,
        ChannelKind::PagerDuty,
    ];
    all.iter()
        .map(|kind| match kind {
            ChannelKind::Slack
            | ChannelKind::Teams
            | ChannelKind::Webhook
            | ChannelKind::Smtp
            | ChannelKind::SendGrid
            | ChannelKind::Resend
            | ChannelKind::PagerDuty => kind.name(),
        })
        .collect()
}

fn alert_route_types() -> Vec<&'static str> {
    std::iter::once("*")
        .chain(AlertType::NAMES.iter().copied())
        .collect()
}

/// The persisted names of a unit-variant enum without `NAMES`, read through its name method. The
/// exhaustive match fails to compile when a variant is added, so the list cannot fall behind the
/// enum (the witness of [`operation_role_names`] in one form).
macro_rules! variant_names {
    ($ty:ident, $method:ident, [$($variant:ident),+ $(,)?]) => {{
        let all = [$($ty::$variant),+];
        all.iter()
            .map(|value| match value {
                $($ty::$variant)|+ => value.$method(),
            })
            .collect::<Vec<&'static str>>()
    }};
}

fn response_state_names() -> Vec<&'static str> {
    variant_names!(
        ResponseState,
        name,
        [
            Queued, InProgress, Completed, Failed, Incomplete, Cancelled, Deleted, Expired
        ]
    )
}

fn billing_op_state_names() -> Vec<&'static str> {
    variant_names!(
        BillingOpState,
        name,
        [
            Reserved,
            Dispatched,
            AsyncPending,
            Uncertain,
            Settled,
            Cancelled
        ]
    )
}

fn is_role(value: &str) -> bool {
    value.parse::<Role>().is_ok()
}

fn is_scope_kind(value: &str) -> bool {
    value.parse::<ScopeKind>().is_ok()
}

/// A stored Response status: `deleted` and `expired` are derived from `deleted_at` and
/// `expires_at` when read, so the column holds a subset of [`ResponseState`].
fn is_response_state(value: &str) -> bool {
    response_state_names().contains(&value)
}

/// A final state of an archived billing operation (a subset of [`BillingOpState`]).
fn is_billing_op_state(value: &str) -> bool {
    billing_op_state_names().contains(&value)
}

fn is_client_auth_method(value: &str) -> bool {
    ClientAuthMethod::named(value).is_some()
}

/// A stream policy name `StreamPolicy::from_config` accepts (a holdback length is given, as an
/// instance that names a holdback policy must give one).
fn is_stream_policy(value: &str) -> bool {
    let params = serde_json::json!({ "stream_holdback_chars": 8 });
    StreamPolicy::from_config(Some(value), &params).is_ok()
}

fn enum_columns() -> Vec<EnumColumn> {
    let col = |table, column, expect| EnumColumn {
        table,
        column,
        expect,
    };
    let mut out = Vec::new();
    for table in ["billing_operations", "spend_events"] {
        out.push(col(table, "role", Expect::Exact(operation_role_names())));
        out.push(col(table, "attached_role", names(AttachedRole::NAMES)));
        out.push(col(table, "origin", names(UsageOrigin::NAMES)));
        out.push(col(table, "charge_policy", names(ChargePolicy::NAMES)));
        out.push(col(
            table,
            "settlement_basis",
            Expect::Exact(settlement_basis_names()),
        ));
        out.push(col(table, "resource_kind", names(ResourceKind::NAMES)));
    }
    for (table, column) in [
        ("billing_operations", "parent_resource_kind"),
        ("budget_accounts", "resource_kind"),
        ("spend_rollups", "resource_kind"),
    ] {
        out.push(col(table, column, names(ResourceKind::NAMES)));
    }
    for table in ["event_outbox", "event_log"] {
        out.push(col(table, "kind", names(EventKind::NAMES)));
    }
    out.push(col(
        "alert_channels",
        "kind",
        Expect::Exact(channel_kind_names()),
    ));
    out.push(col(
        "alert_routes",
        "alert_type",
        Expect::Exact(alert_route_types()),
    ));
    out.push(col("guardrail_results", "mode", names(Mode::NAMES)));
    out.push(col(
        "guardrail_results",
        "status",
        names(GuardrailStatus::NAMES),
    ));
    out.push(col(
        "guardrail_rollups",
        "decision",
        names(GuardrailStatus::NAMES),
    ));
    out.push(col(
        "guardrail_configs",
        "on_unreachable",
        names(OnFail::NAMES),
    ));
    out.push(col("guardrail_configs", "on_error", names(OnFail::NAMES)));
    out.push(col(
        "guardrail_configs",
        "stream_policy",
        Expect::Accepted(is_stream_policy),
    ));
    out.push(col(
        "deployment_health_checks",
        "error_class",
        names(UpstreamErrorClass::NAMES),
    ));
    out.push(col(
        "adaptive_router_cells",
        "request_type",
        names(RequestType::NAMES),
    ));
    out.push(col(
        "adaptive_router_sessions",
        "classified_type",
        names(RequestType::NAMES),
    ));
    out.push(col("router_profiles", "kind", names(RouterKind::NAMES)));
    out.push(col(
        "smart_router_session_rollups",
        "router_type",
        names(RouterKind::NAMES),
    ));
    out.push(col(
        "smart_router_daily_rollups",
        "router_type",
        names(RouterKind::NAMES),
    ));
    out.push(col(
        "workflow_runs",
        "status",
        Expect::Exact(run_status_names()),
    ));
    out.push(col("api_keys", "bound_role", Expect::Accepted(is_role)));
    out.push(col("service_accounts", "role", Expect::Accepted(is_role)));
    out.extend(identity_enum_columns());
    out.extend(state_enum_columns());
    out.extend(platform_enum_columns());
    out
}

/// Identity, membership and role columns (design §8.21).
fn identity_enum_columns() -> Vec<EnumColumn> {
    let col = |table, column, expect| EnumColumn {
        table,
        column,
        expect,
    };
    let mut out = Vec::new();
    for (table, column) in [
        ("users", "platform_role"),
        ("memberships", "role"),
        ("identity_providers", "max_role"),
        ("idp_role_mappings", "target_platform_role"),
        ("idp_role_mappings", "target_role"),
        ("invitations", "role"),
    ] {
        out.push(col(table, column, Expect::Accepted(is_role)));
    }
    out.push(col(
        "identity_providers",
        "created_by_role",
        names(Role::NAMES),
    ));
    out.push(col("users", "status", names(UserStatus::NAMES)));
    out.push(col(
        "identity_providers",
        "kind",
        names(ProviderKind::NAMES),
    ));
    out.push(col(
        "identity_providers",
        "mode",
        names(ProviderMode::NAMES),
    ));
    out.push(col(
        "identity_providers",
        "role_sync",
        names(RoleSync::NAMES),
    ));
    out.push(col(
        "user_identities",
        "channel",
        names(IdentityChannel::NAMES),
    ));
    out.push(col(
        "org_email_domains",
        "status",
        names(ClaimStatus::NAMES),
    ));
    out.push(col("oauth_grants", "kind", names(GrantKind::NAMES)));
    out.push(col(
        "audit_log",
        "actor_kind",
        Expect::Exact(variant_names!(
            AuditActorKind,
            name,
            [User, Key, MasterKey, System]
        )),
    ));
    out.push(col(
        "credentials",
        "credential_kind",
        Expect::Exact(variant_names!(
            CredentialKind,
            name,
            [
                ApiKey,
                Aws,
                GcpServiceAccount,
                AzureClientSecret,
                AzureApiKey,
                OauthDevice,
                OauthClientCredentials,
                IbmIam,
                OciApiKey,
                GdchServiceAccount,
                WorkloadIdentity,
                IntegrationSecret,
                TlsClient,
                DatabricksOauth,
                IdentitySecret,
                SamlSpKeypair,
                OauthPrivateKey,
                WebhookUrl,
            ]
        )),
    ));
    out.push(col(
        "mcp_oauth_clients",
        "token_endpoint_auth_method",
        Expect::Accepted(is_client_auth_method),
    ));
    out
}

/// The design §6.6 state machines and the billing ledger columns.
fn state_enum_columns() -> Vec<EnumColumn> {
    let col = |table, column, expect| EnumColumn {
        table,
        column,
        expect,
    };
    vec![
        col(
            "api_keys",
            "state",
            Expect::Exact(variant_names!(
                ApiKeyStatus,
                name,
                [PendingClaim, Active, Rotating, Blocked, Expired, Revoked]
            )),
        ),
        col(
            "billing_operations",
            "state",
            Expect::Exact(billing_op_state_names()),
        ),
        col(
            "billing_operations",
            "settlement_contract",
            Expect::Exact(variant_names!(
                SettlementContract,
                name,
                [Metered, PriceContract]
            )),
        ),
        col(
            "billing_operations_archive",
            "final_state",
            Expect::Accepted(is_billing_op_state),
        ),
        col(
            "billing_operation_tombstones",
            "final_state",
            Expect::Accepted(is_billing_op_state),
        ),
        col(
            "async_jobs",
            "state",
            Expect::Exact(variant_names!(
                AsyncJobState,
                name,
                [
                    Submitting,
                    Running,
                    AwaitingInput,
                    Cancelling,
                    Finalizing,
                    Finished,
                    FailedToSubmit,
                    TimedOut,
                    Lost,
                ]
            )),
        ),
        col(
            "managed_resources",
            "state",
            Expect::Exact(variant_names!(
                ResourceState,
                name,
                [Creating, Active, Deleting, Deleted, Orphaned]
            )),
        ),
        col(
            "managed_resource_bindings",
            "state",
            Expect::Exact(variant_names!(
                BindingState,
                name,
                [Creating, Active, Deleting, Deleted, Failed]
            )),
        ),
        col("responses", "status", Expect::Accepted(is_response_state)),
        col("responses", "protocol", names(ResponseProtocol::NAMES)),
        col(
            "license_state",
            "state",
            Expect::Exact(variant_names!(
                LicenseState,
                name,
                [
                    Community,
                    Pending,
                    Valid,
                    Expiring,
                    Grace,
                    OverLimitGrace,
                    Lapsed,
                ]
            )),
        ),
        col(
            "harness_sessions",
            "status",
            Expect::Exact(variant_names!(
                HarnessSessionState,
                name,
                [Creating, Ready, Running, Idle, Terminated, Lost, Expired]
            )),
        ),
        col(
            "sandbox.instances",
            "state",
            Expect::Exact(variant_names!(
                InstanceState,
                name,
                [Starting, Running, Failed, Recycling, Gone]
            )),
        ),
        col(
            "kek_state",
            "phase",
            Expect::Exact(variant_names!(
                RewrapPhase,
                name,
                [Idle, WaitingForInstances, Rewrapping]
            )),
        ),
        col(
            "mcp_signing_keys",
            "state",
            Expect::Exact(variant_names!(SigningKeyState, name, [Next, Retired])),
        ),
        col(
            "budget_accounts",
            "scope_kind",
            Expect::Accepted(is_scope_kind),
        ),
        col(
            "alert_recipients",
            "scope_kind",
            Expect::Accepted(is_scope_kind),
        ),
        col("budget_accounts", "period_type", names(BudgetPeriod::NAMES)),
        col(
            "spend_rollups",
            "period_type",
            Expect::Exact(variant_names!(Granularity, as_str, [Day, Month])),
        ),
        col(
            "spend_exports",
            "format",
            Expect::Exact(variant_names!(ExportFormat, as_str, [Csv, Parquet])),
        ),
    ]
}

/// Model, MCP, guardrail, prompt, agent and operations columns.
fn platform_enum_columns() -> Vec<EnumColumn> {
    let col = |table, column, expect| EnumColumn {
        table,
        column,
        expect,
    };
    vec![
        col("model_groups", "kind", names(ModelGroupKind::NAMES)),
        col("mcp_servers", "transport", names(UpstreamTransport::NAMES)),
        col(
            "mcp_servers",
            "visibility",
            names(litellm_domain::mcp::server::Visibility::NAMES),
        ),
        col(
            "mcp_servers",
            "network_exposure",
            names(NetworkExposure::NAMES),
        ),
        col(
            "mcp_servers",
            "approval_status",
            names(ApprovalStatus::NAMES),
        ),
        col(
            "mcp_server_health",
            "status",
            Expect::Exact(variant_names!(
                HealthStatus,
                name,
                [Healthy, Reachable, Unhealthy, Unknown]
            )),
        ),
        col(
            "mcp_server_health",
            "error_class",
            Expect::Exact(variant_names!(
                HealthErrorClass,
                name,
                [Timeout, Unreachable, UpstreamError, AuthRequired, Internal]
            )),
        ),
        col(
            "mcp_user_credentials",
            "kind",
            Expect::Exact(variant_names!(UserCredentialKind, name, [ApiKey, OAuth])),
        ),
        col(
            "tool_policies",
            "policy",
            Expect::Exact(variant_names!(
                ToolPolicy,
                name,
                [Allow, Deny, RequireApproval]
            )),
        ),
        col(
            "tool_policy_overrides",
            "policy",
            Expect::Exact(variant_names!(
                ToolPolicy,
                name,
                [Allow, Deny, RequireApproval]
            )),
        ),
        col("guardrail_configs", "status", names(InstanceStatus::NAMES)),
        col(
            "plugin_consents",
            "target_kind",
            names(ConsentTarget::NAMES),
        ),
        col("prompts", "source_kind", names(SourceKind::NAMES)),
        col("prompt_versions", "origin", names(VersionOrigin::NAMES)),
        col("policies", "status", names(PolicyStatus::NAMES)),
        col("agents", "card_version", names(CardVersion::NAMES)),
        col("agents", "execution_mode", names(ExecutionMode::NAMES)),
        col("agents", "visibility", names(Publicity::NAMES)),
        col("skills", "visibility", names(Publicity::NAMES)),
        col(
            "shadow_eval_jobs",
            "target_type",
            Expect::Exact(variant_names!(TargetKind, name, [Key, Team, User])),
        ),
        col(
            "shadow_eval_attempts",
            "outcome",
            Expect::Exact(variant_names!(
                AttemptOutcome,
                name,
                [Real, Shadow, Tie, Error]
            )),
        ),
        col(
            "request_logs",
            "surface",
            names(litellm_domain::request_log::record::Surface::NAMES),
        ),
        col(
            "request_logs",
            "outcome",
            names(litellm_domain::request_log::outcome::Outcome::NAMES),
        ),
        col("request_rollups", "client_kind", names(ClientKind::NAMES)),
        col(
            "deployment_health_checks",
            "source",
            Expect::Exact(variant_names!(CheckSource, name, [Probe, Manual, Circuit])),
        ),
        col(
            "instance_heartbeats",
            "role",
            Expect::Exact(variant_names!(InstanceRole, name, [All, DataPlane, Admin])),
        ),
        col(
            "ui_assets",
            "kind",
            Expect::Exact(variant_names!(AssetKind, name, [Logo, Favicon])),
        ),
        col(
            "ui_assets",
            "content_type",
            Expect::Exact(variant_names!(
                ImageKind,
                content_type,
                [Png, Jpeg, Webp, Ico]
            )),
        ),
        col(
            "system_warning_acks",
            "kind",
            Expect::Exact(variant_names!(AckKind, name, [Ignore, Snooze])),
        ),
    ]
}

/// The configuration of this repository.
pub fn workspace_config() -> LintConfig {
    LintConfig {
        large_tables: LARGE_TABLES.to_vec(),
        exemptions: EXEMPTIONS.to_vec(),
        enum_columns: enum_columns(),
        unmapped_enums: UNMAPPED_ENUM_COLUMNS.to_vec(),
        signed_money: SIGNED_MONEY.to_vec(),
    }
}

/// Runs every rule over the workspace at `root`.
pub fn lint(root: &Path) -> Result<Vec<Finding>, XtaskError> {
    let schema_path = root.join("scripts/schema.sql");
    let schema = std::fs::read_to_string(&schema_path)?;
    let mut files = Vec::new();
    let crates = root.join("crates");
    if crates.is_dir() {
        rust_files(&crates, &mut files)?;
    }
    let mut sources = Vec::with_capacity(files.len());
    for file in files {
        let text = std::fs::read_to_string(&file)?;
        sources.push((relative(root, &file), text));
    }
    Ok(lint_sources(
        &schema_path,
        &schema,
        &sources,
        &workspace_config(),
    ))
}

/// Runs every rule over `schema` (read from `schema_path`) and `sources` (workspace-relative path,
/// file text).
pub fn lint_sources(
    schema_path: &Path,
    schema: &str,
    sources: &[(String, String)],
    config: &LintConfig,
) -> Vec<Finding> {
    let model = parse_schema(schema);
    let mut findings = schema_findings(schema_path, schema, &model, config);
    let large: BTreeSet<String> = config
        .large_tables
        .iter()
        .map(|t| t.to_ascii_uppercase())
        .collect();
    let mut used = vec![false; config.exemptions.len()];
    for (rel, text) in sources {
        for (start, sql) in macro_sql(text) {
            for unserved in unserved_refs(&model, &large, sql) {
                let exempt = config.exemptions.iter().position(|e| {
                    e.path == rel.as_str()
                        && e.table.eq_ignore_ascii_case(&unserved.table)
                        && sql.contains(e.needle)
                });
                match exempt {
                    Some(at) => {
                        if let Some(flag) = used.get_mut(at) {
                            *flag = true;
                        }
                    }
                    None => findings.push(Finding {
                        path: PathBuf::from(rel),
                        line: line_of(text, start + unserved.offset),
                        rule: SchemaRule::UnindexedQuery {
                            table: unserved.table.to_ascii_lowercase(),
                        },
                    }),
                }
            }
        }
    }
    for (exemption, used) in config.exemptions.iter().zip(used) {
        if !used {
            findings.push(Finding {
                path: PathBuf::from(exemption.path),
                line: 0,
                rule: SchemaRule::StaleExemption {
                    table: exemption.table.to_owned(),
                    needle: exemption.needle.to_owned(),
                },
            });
        }
    }
    findings
}

// ---------------------------------------------------------------------------------------------
// Tokens

/// A token of SQL text with its byte offset: upper-cased words (identifiers, keywords, numbers),
/// string literals and quoted identifiers verbatim with their quotes, `$` for a bind parameter
/// (its number follows as a word), and punctuation (`<=`, `>=`, `<>`, `!=`, `::` as one token).
/// Comments and dollar-quoted bodies are skipped.
fn tokens(sql: &str) -> Vec<(usize, String)> {
    let bytes = sql.as_bytes();
    let mut out = Vec::new();
    let mut at = 0usize;
    while let Some(&byte) = bytes.get(at) {
        let next = bytes.get(at + 1).copied();
        if byte.is_ascii_whitespace() {
            at += 1;
        } else if byte == b'-' && next == Some(b'-') {
            at = sql
                .get(at..)
                .and_then(|rest| rest.find('\n'))
                .map_or(bytes.len(), |end| at + end);
        } else if byte == b'/' && next == Some(b'*') {
            at = sql
                .get(at..)
                .and_then(|rest| rest.find("*/"))
                .map_or(bytes.len(), |end| at + end + 2);
        } else if byte == b'$' && next == Some(b'$') {
            at = sql
                .get(at + 2..)
                .and_then(|rest| rest.find("$$"))
                .map_or(bytes.len(), |end| at + 2 + end + 2);
        } else if byte == b'\'' || byte == b'"' {
            let end = quoted_end(bytes, at, byte);
            out.push((at, sql.get(at..end).unwrap_or_default().to_owned()));
            at = end;
        } else if byte.is_ascii_alphanumeric() || byte == b'_' {
            let len = bytes.get(at..).map_or(0, |rest| {
                rest.iter()
                    .take_while(|b| b.is_ascii_alphanumeric() || **b == b'_')
                    .count()
            });
            let word = sql.get(at..at + len).unwrap_or_default();
            out.push((at, word.to_ascii_uppercase()));
            at += len;
        } else {
            let pair = sql.get(at..at + 2).unwrap_or_default();
            if ["<=", ">=", "<>", "!=", "::"].contains(&pair) {
                out.push((at, pair.to_owned()));
                at += 2;
            } else {
                out.push((at, char::from(byte).to_string()));
                at += 1;
            }
        }
    }
    out
}

/// The end (exclusive) of the quoted run starting at `at`; a doubled quote is an escaped quote.
fn quoted_end(bytes: &[u8], at: usize, quote: u8) -> usize {
    let mut index = at + 1;
    while let Some(&byte) = bytes.get(index) {
        if byte == quote {
            if bytes.get(index + 1) == Some(&quote) {
                index += 2;
                continue;
            }
            return index + 1;
        }
        index += 1;
    }
    bytes.len()
}

fn is_word(token: &str) -> bool {
    token
        .bytes()
        .next()
        .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
}

fn is_literal(token: &str) -> bool {
    token.starts_with('\'')
}

/// For each `(` its matching `)` (and the reverse); unbalanced parentheses map to the end.
fn paren_pairs(toks: &[String]) -> Vec<usize> {
    let mut out = vec![toks.len(); toks.len()];
    let mut stack = Vec::new();
    for (at, token) in toks.iter().enumerate() {
        match token.as_str() {
            "(" => stack.push(at),
            ")" => {
                if let Some(open) = stack.pop() {
                    if let Some(slot) = out.get_mut(open) {
                        *slot = at;
                    }
                    if let Some(slot) = out.get_mut(at) {
                        *slot = open;
                    }
                }
            }
            _ => {}
        }
    }
    out
}

/// The comma-separated items of the run `toks[lo..hi]` at its own nesting level.
fn split_top(toks: &[String], lo: usize, hi: usize, pairs: &[usize]) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut start = lo;
    let mut at = lo;
    while at < hi {
        match toks.get(at).map(String::as_str) {
            Some("(") => at = pairs.get(at).copied().unwrap_or(hi) + 1,
            Some(",") => {
                out.push((start, at));
                start = at + 1;
                at += 1;
            }
            _ => at += 1,
        }
    }
    if start < hi {
        out.push((start, hi));
    }
    out
}

/// The positions in `toks[lo..hi]` of `word` at that run's own nesting level.
fn top_level(toks: &[String], lo: usize, hi: usize, pairs: &[usize], word: &str) -> Vec<usize> {
    let mut out = Vec::new();
    let mut at = lo;
    while at < hi {
        match toks.get(at).map(String::as_str) {
            Some("(") => at = pairs.get(at).copied().unwrap_or(hi) + 1,
            Some(token) if token == word => {
                out.push(at);
                at += 1;
            }
            _ => at += 1,
        }
    }
    out
}

// ---------------------------------------------------------------------------------------------
// Schema model

#[derive(Debug, Default)]
struct Column {
    ty: String,
    enum_values: Option<BTreeSet<String>>,
    non_negative: bool,
}

#[derive(Debug, Default)]
struct Table {
    /// Byte offset of the `CREATE TABLE` statement.
    offset: usize,
    columns: BTreeMap<String, Column>,
}

#[derive(Debug)]
struct Index {
    table: String,
    /// Each key term as tokens: a column is one word, an expression is its tokens.
    terms: Vec<Vec<String>>,
    /// The partial index predicate (empty for a full index).
    predicate: Vec<String>,
}

#[derive(Debug, Default)]
struct Schema {
    tables: BTreeMap<String, Table>,
    indexes: Vec<Index>,
}

impl Schema {
    fn low_cardinality(&self, table: &str, column: &str) -> bool {
        self.tables
            .get(table)
            .and_then(|t| t.columns.get(column))
            .is_some_and(|c| c.enum_values.is_some() || c.ty == "BOOLEAN")
    }
}

/// A qualified or plain name at `at`: `(NAME, index after it)`.
fn name_at(toks: &[String], at: usize) -> Option<(String, usize)> {
    let first = toks.get(at).filter(|t| is_word(t))?;
    if toks.get(at + 1).map(String::as_str) == Some(".")
        && let Some(second) = toks.get(at + 2).filter(|t| is_word(t))
    {
        return Some((format!("{first}.{second}"), at + 3));
    }
    Some((first.clone(), at + 1))
}

fn parse_schema(sql: &str) -> Schema {
    let located = tokens(sql);
    let toks: Vec<String> = located.iter().map(|(_, t)| t.clone()).collect();
    let pairs = paren_pairs(&toks);
    let mut schema = Schema::default();
    let mut start = 0usize;
    for (at, token) in toks.iter().enumerate() {
        if token == ";" {
            let offset = located.get(start).map_or(0, |(o, _)| *o);
            parse_statement(&toks, &pairs, start, at, offset, &mut schema);
            start = at + 1;
        }
    }
    schema
}

fn parse_statement(
    toks: &[String],
    pairs: &[usize],
    lo: usize,
    hi: usize,
    offset: usize,
    schema: &mut Schema,
) {
    let word = |at: usize| toks.get(at).map(String::as_str);
    match (word(lo), word(lo + 1), word(lo + 2)) {
        (Some("CREATE"), Some("TABLE"), _) => parse_table(toks, pairs, lo + 2, hi, offset, schema),
        (Some("CREATE"), Some("INDEX"), _) => parse_index(toks, pairs, lo + 2, hi, schema),
        (Some("CREATE"), Some("UNIQUE"), Some("INDEX")) => {
            parse_index(toks, pairs, lo + 3, hi, schema);
        }
        _ => {}
    }
}

fn parse_table(
    toks: &[String],
    pairs: &[usize],
    at: usize,
    hi: usize,
    offset: usize,
    schema: &mut Schema,
) {
    let Some((name, open)) = name_at(toks, at) else {
        return;
    };
    if toks.get(open).map(String::as_str) != Some("(") {
        return;
    }
    let close = pairs.get(open).copied().unwrap_or(hi).min(hi);
    let mut table = Table {
        offset,
        columns: BTreeMap::new(),
    };
    let mut checks = Vec::new();
    for (lo, end) in split_top(toks, open + 1, close, pairs) {
        let mut lo = lo;
        if toks.get(lo).map(String::as_str) == Some("CONSTRAINT") {
            lo += 2;
        }
        match toks.get(lo).map(String::as_str) {
            Some("PRIMARY") | Some("UNIQUE") => {
                if let Some(terms) = key_columns(toks, pairs, lo, end) {
                    schema.indexes.push(Index {
                        table: name.clone(),
                        terms,
                        predicate: Vec::new(),
                    });
                }
            }
            Some("FOREIGN") | Some("EXCLUDE") | None => {}
            Some("CHECK") => checks.extend(check_bodies(toks, pairs, lo, end)),
            Some(column) => {
                let column = column.to_owned();
                let ty = toks.get(lo + 1).cloned().unwrap_or_default();
                let inline = top_level(toks, lo + 2, end, pairs, "PRIMARY")
                    .into_iter()
                    .chain(top_level(toks, lo + 2, end, pairs, "UNIQUE"))
                    .count();
                if inline > 0 {
                    schema.indexes.push(Index {
                        table: name.clone(),
                        terms: vec![vec![column.clone()]],
                        predicate: Vec::new(),
                    });
                }
                checks.extend(check_bodies(toks, pairs, lo + 2, end));
                table.columns.insert(
                    column,
                    Column {
                        ty,
                        ..Column::default()
                    },
                );
            }
        }
    }
    for (lo, hi) in checks {
        apply_check(toks, lo, hi, &mut table);
    }
    schema.tables.insert(name, table);
}

/// The column list of a `PRIMARY KEY (...)` or `UNIQUE [NULLS NOT DISTINCT] (...)` item.
fn key_columns(toks: &[String], pairs: &[usize], lo: usize, hi: usize) -> Option<Vec<Vec<String>>> {
    let open = (lo..hi).find(|at| toks.get(*at).map(String::as_str) == Some("("))?;
    let close = pairs.get(open).copied()?;
    Some(
        split_top(toks, open + 1, close, pairs)
            .into_iter()
            .map(|(a, b)| toks.get(a..b).unwrap_or_default().to_vec())
            .collect(),
    )
}

/// The `(lo, hi)` token ranges of the bodies of the `CHECK (...)` clauses in `toks[lo..hi]`.
fn check_bodies(toks: &[String], pairs: &[usize], lo: usize, hi: usize) -> Vec<(usize, usize)> {
    top_level(toks, lo, hi, pairs, "CHECK")
        .into_iter()
        .filter(|at| toks.get(at + 1).map(String::as_str) == Some("("))
        .filter_map(|at| pairs.get(at + 1).map(|close| (at + 2, *close)))
        .collect()
}

/// Records an enum list (`col IN ('a', ...)`, the whole body) or a lower bound (`col >= 0` or
/// `col > 0`, possibly followed by `AND ...`) on the column it names.
fn apply_check(toks: &[String], lo: usize, hi: usize, table: &mut Table) {
    let body = toks.get(lo..hi).unwrap_or_default();
    let Some(column) = body.first().filter(|t| is_word(t)) else {
        return;
    };
    let Some(entry) = table.columns.get_mut(column) else {
        return;
    };
    match body.get(1).map(String::as_str) {
        Some("IN")
            if body.get(2).map(String::as_str) == Some("(")
                && body.last().map(String::as_str) == Some(")") =>
        {
            let inner = body.get(3..body.len() - 1).unwrap_or_default();
            let values: Option<BTreeSet<String>> = inner
                .iter()
                .enumerate()
                .map(|(i, t)| {
                    if i % 2 == 0 {
                        is_literal(t).then(|| unquote(t))
                    } else {
                        (t == ",").then(String::new)
                    }
                })
                .collect::<Option<Vec<String>>>()
                .map(|all| all.into_iter().step_by(2).collect());
            if let Some(values) = values {
                entry.enum_values = Some(values);
            }
        }
        Some(">=") | Some(">") => {
            let bound = body.get(2).map(String::as_str).unwrap_or_default();
            let rest = body.get(3).map(String::as_str);
            if bound.bytes().next().is_some_and(|b| b.is_ascii_digit())
                && matches!(rest, None | Some("AND") | Some("."))
            {
                entry.non_negative = true;
            }
        }
        _ => {}
    }
}

fn unquote(literal: &str) -> String {
    literal
        .strip_prefix('\'')
        .and_then(|s| s.strip_suffix('\''))
        .unwrap_or(literal)
        .replace("''", "'")
}

/// `INDEX name ON [ONLY] table [USING m] (terms) [INCLUDE (...)] [NULLS NOT DISTINCT] [WHERE p]`
/// from `at` (the index name).
fn parse_index(toks: &[String], pairs: &[usize], at: usize, hi: usize, schema: &mut Schema) {
    let Some(on) = (at..hi).find(|i| toks.get(*i).map(String::as_str) == Some("ON")) else {
        return;
    };
    let mut table_at = on + 1;
    if toks.get(table_at).map(String::as_str) == Some("ONLY") {
        table_at += 1;
    }
    let Some((table, mut next)) = name_at(toks, table_at) else {
        return;
    };
    if toks.get(next).map(String::as_str) == Some("USING") {
        next += 2;
    }
    if toks.get(next).map(String::as_str) != Some("(") {
        return;
    }
    let close = pairs.get(next).copied().unwrap_or(hi);
    let terms = split_top(toks, next + 1, close, pairs)
        .into_iter()
        .map(|(a, b)| index_term(toks.get(a..b).unwrap_or_default()))
        .collect();
    let predicate = (close..hi)
        .find(|i| toks.get(*i).map(String::as_str) == Some("WHERE"))
        .map(|w| toks.get(w + 1..hi).unwrap_or_default().to_vec())
        .unwrap_or_default();
    schema.indexes.push(Index {
        table,
        terms,
        predicate,
    });
}

/// An index key term without its ordering, null ordering and operator class; an expression in
/// its own parentheses loses them.
fn index_term(term: &[String]) -> Vec<String> {
    let mut out = term.to_vec();
    loop {
        let last = out.last().map(String::as_str);
        if matches!(last, Some("DESC" | "ASC")) || last.is_some_and(|t| t.ends_with("_OPS")) {
            out.pop();
        } else if matches!(last, Some("FIRST" | "LAST"))
            && out.len() >= 2
            && out.get(out.len() - 2).map(String::as_str) == Some("NULLS")
        {
            out.truncate(out.len() - 2);
        } else {
            break;
        }
    }
    if out.first().map(String::as_str) == Some("(")
        && out.last().map(String::as_str) == Some(")")
        && out.len() > 2
    {
        out = out.get(1..out.len() - 1).unwrap_or_default().to_vec();
    }
    out
}

// ---------------------------------------------------------------------------------------------
// Schema rules

fn schema_findings(
    schema_path: &Path,
    schema: &str,
    model: &Schema,
    config: &LintConfig,
) -> Vec<Finding> {
    let mut out = Vec::new();
    let at = |table: &Table| line_of(schema, table.offset);
    let finding = |line, rule| Finding {
        path: schema_path.to_path_buf(),
        line,
        rule,
    };
    for spec in &config.enum_columns {
        let (table_key, column_key) = (
            spec.table.to_ascii_uppercase(),
            spec.column.to_ascii_uppercase(),
        );
        let table = model.tables.get(&table_key);
        let values = table
            .and_then(|t| t.columns.get(&column_key))
            .and_then(|c| c.enum_values.as_ref());
        let line = table.map_or(0, at);
        let Some(values) = values else {
            out.push(finding(
                line,
                SchemaRule::EnumCheckMissing {
                    table: spec.table.to_owned(),
                    column: spec.column.to_owned(),
                },
            ));
            continue;
        };
        let (missing, extra): (Vec<String>, Vec<String>) = match &spec.expect {
            Expect::Exact(names) => {
                let domain: BTreeSet<String> = names.iter().map(|n| (*n).to_owned()).collect();
                (
                    domain.difference(values).cloned().collect(),
                    values.difference(&domain).cloned().collect(),
                )
            }
            Expect::Accepted(accepts) => (
                Vec::new(),
                values.iter().filter(|v| !accepts(v)).cloned().collect(),
            ),
        };
        if !missing.is_empty() || !extra.is_empty() {
            out.push(finding(
                line,
                SchemaRule::EnumCheckMismatch {
                    table: spec.table.to_owned(),
                    column: spec.column.to_owned(),
                    missing,
                    extra,
                },
            ));
        }
    }
    out.extend(
        enum_coverage_findings(model, config, |table| model.tables.get(table).map_or(0, at))
            .into_iter()
            .map(|(line, rule)| finding(line, rule)),
    );
    let signed: BTreeSet<(String, String)> = config
        .signed_money
        .iter()
        .map(|(t, c)| (t.to_ascii_uppercase(), c.to_ascii_uppercase()))
        .collect();
    for (name, table) in &model.tables {
        for (column, spec) in &table.columns {
            if spec.ty == "NUMERIC"
                && is_money(column)
                && !spec.non_negative
                && !signed.contains(&(name.clone(), column.clone()))
            {
                out.push(finding(
                    at(table),
                    SchemaRule::MoneyUnchecked {
                        table: name.to_ascii_lowercase(),
                        column: column.to_ascii_lowercase(),
                    },
                ));
            }
        }
    }
    out
}

/// Enum-checked columns that are neither configured nor listed as unmapped, and unmapped entries
/// that are configured or have no enum CHECK; `line` gives the line of a table.
fn enum_coverage_findings(
    model: &Schema,
    config: &LintConfig,
    line: impl Fn(&str) -> usize,
) -> Vec<(usize, SchemaRule)> {
    let key = |table: &str, column: &str| (table.to_ascii_uppercase(), column.to_ascii_uppercase());
    let configured: BTreeSet<(String, String)> = config
        .enum_columns
        .iter()
        .map(|spec| key(spec.table, spec.column))
        .collect();
    let unmapped: BTreeSet<(String, String)> = config
        .unmapped_enums
        .iter()
        .map(|(table, column, _)| key(table, column))
        .collect();
    let mut out = Vec::new();
    for (name, table) in &model.tables {
        for (column, spec) in &table.columns {
            let pair = (name.clone(), column.clone());
            if spec.enum_values.is_some()
                && !configured.contains(&pair)
                && !unmapped.contains(&pair)
            {
                out.push((
                    line(name),
                    SchemaRule::EnumColumnUnmapped {
                        table: name.to_ascii_lowercase(),
                        column: column.to_ascii_lowercase(),
                    },
                ));
            }
        }
    }
    for (table, column, _) in &config.unmapped_enums {
        let pair = key(table, column);
        let checked = model
            .tables
            .get(&pair.0)
            .and_then(|t| t.columns.get(&pair.1))
            .is_some_and(|c| c.enum_values.is_some());
        if !checked || configured.contains(&pair) {
            out.push((
                line(&pair.0),
                SchemaRule::StaleEnumExemption {
                    table: (*table).to_owned(),
                    column: (*column).to_owned(),
                },
            ));
        }
    }
    out
}

fn is_money(column: &str) -> bool {
    ["COST", "AMOUNT", "PRICE", "FEE"]
        .iter()
        .any(|part| column.contains(part))
        || ["SETTLED", "RESERVED", "ADJUSTMENTS", "BILLED", "CAPTURED"].contains(&column)
}

// ---------------------------------------------------------------------------------------------
// Query references

/// A table reference no index serves; `offset` is the byte offset of its name in the SQL text.
struct Unserved {
    table: String,
    offset: usize,
}

const NOT_ALIAS: [&str; 26] = [
    "WHERE",
    "JOIN",
    "LEFT",
    "RIGHT",
    "INNER",
    "OUTER",
    "FULL",
    "CROSS",
    "ON",
    "USING",
    "SET",
    "GROUP",
    "ORDER",
    "LIMIT",
    "FOR",
    "RETURNING",
    "UNION",
    "WINDOW",
    "HAVING",
    "OFFSET",
    "NATURAL",
    "LATERAL",
    "AND",
    "OR",
    "EXCEPT",
    "INTERSECT",
];

/// Clause keywords that end a WHERE or ON run at its nesting level.
const CLAUSE_END: [&str; 18] = [
    "GROUP",
    "ORDER",
    "LIMIT",
    "RETURNING",
    "HAVING",
    "UNION",
    "OFFSET",
    "FOR",
    "WINDOW",
    "JOIN",
    "LEFT",
    "RIGHT",
    "INNER",
    "CROSS",
    "FULL",
    "WHERE",
    "EXCEPT",
    "INTERSECT",
];

const OPERATORS: [&str; 8] = ["=", "<", ">", "<=", ">=", "IN", "BETWEEN", "LIKE"];

struct Query {
    toks: Vec<String>,
    offsets: Vec<usize>,
    pairs: Vec<usize>,
    optional: Vec<bool>,
}

impl Query {
    fn new(sql: &str) -> Query {
        let located = tokens(sql);
        let (offsets, toks): (Vec<usize>, Vec<String>) = located.into_iter().unzip();
        let pairs = paren_pairs(&toks);
        let mut query = Query {
            optional: vec![false; toks.len()],
            toks,
            offsets,
            pairs,
        };
        query.mark_optional();
        query
    }

    fn tok(&self, at: usize) -> &str {
        self.toks.get(at).map_or("", String::as_str)
    }

    fn close_of(&self, open: usize) -> usize {
        self.pairs.get(open).copied().unwrap_or(self.toks.len())
    }

    fn is_subquery(&self, open: usize) -> bool {
        self.tok(open) == "(" && matches!(self.tok(open + 1), "SELECT" | "WITH" | "VALUES")
    }

    /// The `(` enclosing `at`, if any.
    fn enclosing(&self, at: usize) -> Option<usize> {
        let mut depth = 0usize;
        for index in (0..at).rev() {
            match self.tok(index) {
                ")" => depth += 1,
                "(" if depth == 0 => return Some(index),
                "(" => depth -= 1,
                _ => {}
            }
        }
        None
    }

    /// A run `[lo, hi)` (at its own level) that has an OR-disjunct made only of a bind parameter
    /// (`$n`, `$n::type`, `$n IS NULL`) is an optional filter: its predicates do not count.
    fn mark_optional(&mut self) {
        let mut runs = Vec::new();
        for (at, token) in self.toks.iter().enumerate() {
            if token == "(" && !self.is_subquery(at) {
                runs.push((at + 1, self.close_of(at)));
            }
            if token == "WHERE" || token == "ON" {
                runs.push((at + 1, self.run_end(at + 1)));
            }
        }
        for (lo, hi) in runs {
            let ors = top_level(&self.toks, lo, hi, &self.pairs, "OR");
            if ors.is_empty() {
                continue;
            }
            let mut bounds = vec![lo];
            bounds.extend(ors.iter().map(|o| o + 1));
            let mut ends: Vec<usize> = ors.clone();
            ends.push(hi);
            let param_only = bounds
                .iter()
                .zip(ends.iter())
                .any(|(a, b)| self.param_only(*a, *b));
            if param_only {
                for flag in self.optional.get_mut(lo..hi).into_iter().flatten() {
                    *flag = true;
                }
            }
        }
    }

    fn param_only(&self, lo: usize, hi: usize) -> bool {
        let mut at = lo;
        if self.tok(at) == "NOT" {
            at += 1;
        }
        if self.tok(at) != "$" || !self.tok(at + 1).bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
        at += 2;
        if self.tok(at) == "::" {
            at += 2;
            if self.tok(at) == "[" && self.tok(at + 1) == "]" {
                at += 2;
            }
        }
        if self.tok(at) == "IS" && self.tok(at + 1) == "NULL" {
            at += 2;
        }
        at == hi
    }

    /// The end of the WHERE/ON run starting at `lo`: the next clause keyword at that level, or
    /// the end of the level.
    fn run_end(&self, lo: usize) -> usize {
        let level_end = self
            .enclosing(lo)
            .map_or(self.toks.len(), |open| self.close_of(open));
        let mut at = lo;
        while at < level_end {
            match self.tok(at) {
                "(" => at = self.close_of(at) + 1,
                token if CLAUSE_END.contains(&token) => return at,
                _ => at += 1,
            }
        }
        level_end
    }
}

/// The references to large tables in `sql` that no index serves.
fn unserved_refs(model: &Schema, large: &BTreeSet<String>, sql: &str) -> Vec<Unserved> {
    let query = Query::new(sql);
    let mut out = Vec::new();
    for (at, token) in query.toks.iter().enumerate() {
        if !matches!(token.as_str(), "FROM" | "JOIN" | "UPDATE" | "USING") {
            continue;
        }
        let mut name_pos = at + 1;
        if query.tok(name_pos) == "ONLY" {
            name_pos += 1;
        }
        let Some((table, after)) = name_at(&query.toks, name_pos) else {
            continue;
        };
        if !large.contains(&table) || query.tok(after) == "(" {
            continue;
        }
        let alias = alias_at(&query, after).unwrap_or_else(|| table.clone());
        let reference = Reference {
            table: &table,
            alias: &alias,
            at,
        };
        if !served(model, &query, &reference) {
            out.push(Unserved {
                table: table.clone(),
                offset: query.offsets.get(name_pos).copied().unwrap_or(0),
            });
        }
    }
    out
}

fn alias_at(query: &Query, at: usize) -> Option<String> {
    let at = if query.tok(at) == "AS" { at + 1 } else { at };
    let token = query.tok(at);
    (is_word(token) && !NOT_ALIAS.contains(&token)).then(|| token.to_owned())
}

struct Reference<'a> {
    table: &'a str,
    alias: &'a str,
    at: usize,
}

/// What a reference constrains: predicate columns, the alias-stripped tokens of its WHERE/ON
/// runs, and its top-N order column.
struct Facts {
    columns: BTreeSet<String>,
    stripped: Vec<String>,
    order: Option<String>,
    /// The column of a `min(col)` or `max(col)` of this reference at its level.
    extreme: Option<String>,
}

fn facts(query: &Query, reference: &Reference<'_>) -> Facts {
    let level_open = query.enclosing(reference.at);
    let level_end = level_open.map_or(query.toks.len(), |open| query.close_of(open));
    let extreme = extreme_column(
        query,
        reference,
        level_open.map_or(0, |open| open + 1),
        reference.at,
    );
    let mut columns = BTreeSet::new();
    let mut stripped = Vec::new();
    let mut order = None;
    let mut limit = false;
    let mut at = reference.at;
    while at < level_end {
        match query.tok(at) {
            "(" if query.is_subquery(at) => at = query.close_of(at) + 1,
            "WHERE" | "ON" => {
                let end = query.run_end(at + 1);
                collect_run(query, reference, at + 1, end, &mut columns, &mut stripped);
                stripped.push(";".to_owned());
                at = end;
            }
            "ORDER" if query.tok(at + 1) == "BY" => {
                order = order_column(query, reference, at + 2);
                at += 2;
            }
            "LIMIT" => {
                limit = true;
                at += 1;
            }
            _ => at += 1,
        }
    }
    Facts {
        columns,
        stripped,
        order: order.filter(|_| limit),
        extreme,
    }
}

/// The column of the first `min(col)` or `max(col)` of the reference in `[lo, hi)` (its select list).
fn extreme_column(
    query: &Query,
    reference: &Reference<'_>,
    lo: usize,
    hi: usize,
) -> Option<String> {
    (lo..hi).find_map(|at| {
        if !matches!(query.tok(at), "MIN" | "MAX") || query.tok(at + 1) != "(" {
            return None;
        }
        let (qualifier, column, close) = if query.tok(at + 3) == "." {
            (Some(query.tok(at + 2)), query.tok(at + 4), at + 5)
        } else {
            (None, query.tok(at + 2), at + 3)
        };
        let own = qualifier.is_none_or(|q| own_alias(reference, q));
        (own && is_word(column) && query.tok(close) == ")").then(|| column.to_owned())
    })
}

fn own_alias(reference: &Reference<'_>, qualifier: &str) -> bool {
    qualifier == reference.alias
        || qualifier == reference.table
        || reference
            .table
            .rsplit('.')
            .next()
            .is_some_and(|last| last == qualifier)
}

/// The predicate columns of the run `[lo, hi)` (subqueries and optional filters skipped) and its
/// alias-stripped tokens (other aliases' columns are dropped with their qualifier kept out).
fn collect_run(
    query: &Query,
    reference: &Reference<'_>,
    lo: usize,
    hi: usize,
    columns: &mut BTreeSet<String>,
    stripped: &mut Vec<String>,
) {
    let mut at = lo;
    while at < hi {
        let token = query.tok(at);
        if token == "(" && query.is_subquery(at) {
            at = query.close_of(at) + 1;
            stripped.push("?".to_owned());
            continue;
        }
        if token == "(" && !query.optional.get(at).copied().unwrap_or(false) {
            row_columns(query, reference, at, columns);
        }
        let qualified = query.tok(at + 1) == "." && is_word(token) && is_word(query.tok(at + 2));
        let (column, next) = if qualified {
            if !own_alias(reference, token) {
                stripped.push("?".to_owned());
                at += 3;
                continue;
            }
            (query.tok(at + 2), at + 3)
        } else {
            (token, at + 1)
        };
        let optional = query.optional.get(at).copied().unwrap_or(false);
        if !optional && is_word(column) && query.tok(next) != "(" {
            let reversed = at.checked_sub(1).is_some_and(|b| query.tok(b) == "=");
            let negated = query.tok(next) == "NOT"
                && matches!(query.tok(next + 1), "IN" | "LIKE" | "BETWEEN");
            if OPERATORS.contains(&query.tok(next)) || negated || reversed {
                columns.insert(column.to_owned());
            }
        }
        stripped.push(column.to_owned());
        at = next;
    }
}

/// The columns of a row value `(a, b, ...)` opened at `open` and compared with an operator on
/// either side (`(a, b) = (...)`, `(...) = (a, b)`, `(a, b) IN (...)`).
fn row_columns(
    query: &Query,
    reference: &Reference<'_>,
    open: usize,
    columns: &mut BTreeSet<String>,
) {
    let before = open.checked_sub(1).map_or("", |b| query.tok(b));
    if is_word(before) && !matches!(before, "AND" | "OR" | "NOT" | "WHERE" | "ON") {
        return;
    }
    let close = query.close_of(open);
    let compared = OPERATORS.contains(&query.tok(close + 1))
        || open.checked_sub(1).is_some_and(|b| query.tok(b) == "=");
    if !compared {
        return;
    }
    for (lo, hi) in split_top(&query.toks, open + 1, close, &query.pairs) {
        let column = match (hi - lo, query.tok(lo)) {
            (1, column) => Some(column),
            (3, qualifier) if query.tok(lo + 1) == "." && own_alias(reference, qualifier) => {
                Some(query.tok(lo + 2))
            }
            _ => None,
        };
        if let Some(column) = column.filter(|c| is_word(c)) {
            columns.insert(column.to_owned());
        }
    }
}

fn order_column(query: &Query, reference: &Reference<'_>, at: usize) -> Option<String> {
    let token = query.tok(at);
    if query.tok(at + 1) == "." {
        let column = query.tok(at + 2);
        return (own_alias(reference, token) && is_word(column) && query.tok(at + 3) != "(")
            .then(|| column.to_owned());
    }
    (is_word(token) && query.tok(at + 1) != "(").then(|| token.to_owned())
}

fn served(model: &Schema, query: &Query, reference: &Reference<'_>) -> bool {
    let facts = facts(query, reference);
    model
        .indexes
        .iter()
        .filter(|index| index.table == reference.table)
        .any(|index| serves(model, index, &facts))
}

fn serves(model: &Schema, index: &Index, facts: &Facts) -> bool {
    if !predicate_implied(&index.predicate, facts) {
        return false;
    }
    let partial = !index.predicate.is_empty();
    if facts.columns.is_empty() {
        let lead = index
            .terms
            .first()
            .filter(|t| t.len() == 1)
            .and_then(|t| t.first())
            .map(String::as_str);
        return !partial
            && lead.is_some()
            && (facts.order.as_deref() == lead || facts.extreme.as_deref() == lead);
    }
    if partial {
        return true;
    }
    let mut selective = false;
    for term in &index.terms {
        let constrained = match term.as_slice() {
            [column] => {
                let hit = facts.columns.contains(column);
                if hit && !model.low_cardinality(&index.table, column) {
                    selective = true;
                }
                hit
            }
            expression => {
                let hit = expression_constrained(expression, &facts.stripped);
                selective |= hit;
                hit
            }
        };
        if !constrained {
            break;
        }
    }
    selective
}

/// The expression appears in the stripped WHERE/ON tokens followed by an operator.
fn expression_constrained(expression: &[String], stripped: &[String]) -> bool {
    stripped.windows(expression.len() + 1).any(|w| {
        w.get(..expression.len()) == Some(expression)
            && w.last().is_some_and(|op| OPERATORS.contains(&op.as_str()))
    })
}

/// Every AND-conjunct of a partial index predicate follows from the query: it appears in the
/// stripped WHERE/ON tokens, or `X IS NOT NULL` with X a predicate column, or `X IN (...)` /
/// `X NOT IN (...)` / `X <> v` implied by the query's `X = v` or `X IN (...)` facts.
fn predicate_implied(predicate: &[String], facts: &Facts) -> bool {
    if predicate.is_empty() {
        return true;
    }
    let pairs = paren_pairs(predicate);
    let ands = top_level(predicate, 0, predicate.len(), &pairs, "AND");
    let mut bounds = vec![0usize];
    bounds.extend(ands.iter().map(|a| a + 1));
    let mut ends = ands.clone();
    ends.push(predicate.len());
    bounds
        .iter()
        .zip(ends.iter())
        .all(|(lo, hi)| conjunct_implied(predicate.get(*lo..*hi).unwrap_or_default(), facts))
}

fn conjunct_implied(conjunct: &[String], facts: &Facts) -> bool {
    if facts
        .stripped
        .windows(conjunct.len().max(1))
        .any(|w| w == conjunct)
    {
        return true;
    }
    match conjunct {
        [column, is, not, null] if is == "IS" && not == "NOT" && null == "NULL" => {
            facts.columns.contains(column)
        }
        [column, ne, value] if ne == "<>" && is_literal(value) => query_values(facts, column)
            .iter()
            .any(|values| !values.contains(value)),
        [column, rest @ ..] => {
            let (negated, list) = match rest {
                [not, in_, list @ ..] if not == "NOT" && in_ == "IN" => (true, list),
                [in_, list @ ..] if in_ == "IN" => (false, list),
                _ => return false,
            };
            let Some(allowed) = literal_list(list) else {
                return false;
            };
            query_values(facts, column).iter().any(|values| {
                if negated {
                    values.is_disjoint(&allowed)
                } else {
                    values.is_subset(&allowed)
                }
            })
        }
        [] => true,
    }
}

/// `( 'a' , 'b' )` as a set of literal tokens.
fn literal_list(list: &[String]) -> Option<BTreeSet<String>> {
    let inner = list
        .strip_prefix(&["(".to_owned()])?
        .strip_suffix(&[")".to_owned()])?;
    let mut out = BTreeSet::new();
    for (i, token) in inner.iter().enumerate() {
        if i % 2 == 0 {
            if !is_literal(token) {
                return None;
            }
            out.insert(token.clone());
        } else if token != "," {
            return None;
        }
    }
    Some(out)
}

/// The literal value sets the query pins `column` to: `column = 'v'` and `column IN ('a', ...)`.
fn query_values(facts: &Facts, column: &str) -> Vec<BTreeSet<String>> {
    let mut out = Vec::new();
    for (at, token) in facts.stripped.iter().enumerate() {
        if token != column {
            continue;
        }
        match facts.stripped.get(at + 1).map(String::as_str) {
            Some("=") => {
                if let Some(value) = facts.stripped.get(at + 2).filter(|v| is_literal(v)) {
                    out.push(BTreeSet::from([value.clone()]));
                }
            }
            Some("IN") => {
                let rest = facts.stripped.get(at + 2..).unwrap_or_default();
                if let Some(close) = rest.iter().position(|t| t == ")")
                    && let Some(values) = literal_list(rest.get(..=close).unwrap_or_default())
                {
                    out.push(values);
                }
            }
            _ => {}
        }
    }
    out
}
