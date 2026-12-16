//! How a tool call failure shows on each downstream surface (design §8.10.8): the HTTP status, the
//! JSON-RPC code and the error kind of the failures `call` does not already reach.

use litellm_app::admission::AdmissionFailure;
use litellm_app::mcp::call::{ErrorMapping, McpCallError};
use litellm_domain::limits::{LimitScope, ScopeKind};
use litellm_domain::mcp::outcome::ServerOutcome;

const RPC_INVALID_PARAMS: i64 = -32602;
const RPC_INTERNAL: i64 = -32603;
const RPC_REFUSED: i64 = -32000;

fn mapping(http_status: u16, rpc_code: i64, kind: &'static str) -> ErrorMapping {
    ErrorMapping {
        http_status,
        rpc_code,
        kind,
    }
}

#[test]
fn pipeline_failures_map_to_their_status_code_and_kind() {
    assert_eq!(
        McpCallError::Ambiguous.mapping(),
        mapping(400, RPC_INVALID_PARAMS, "ambiguous_tool")
    );
    assert_eq!(
        McpCallError::ServerUnavailable(ServerOutcome::Unreachable).mapping(),
        mapping(503, RPC_INTERNAL, "server_unavailable")
    );
    assert_eq!(
        McpCallError::Internal.mapping(),
        mapping(500, RPC_INTERNAL, "internal")
    );
}

#[test]
fn admission_failures_keep_their_own_code_under_the_status_of_their_class() {
    let refused = AdmissionFailure::EndUserAutoCreateDisabled;
    assert_eq!(
        McpCallError::Admission(refused.clone()).mapping(),
        mapping(403, RPC_REFUSED, refused.code())
    );
    let expired = AdmissionFailure::Expired(LimitScope::owner(ScopeKind::Team, "team"));
    assert_eq!(
        McpCallError::Admission(expired.clone()).mapping(),
        mapping(403, RPC_REFUSED, expired.code())
    );
    // A plan the pipeline itself got wrong is a server fault, not a refusal of the caller.
    let defect = AdmissionFailure::InvalidPlan("two dispatches for one operation".to_owned());
    assert_eq!(
        McpCallError::Admission(defect.clone()).mapping(),
        mapping(500, RPC_INTERNAL, defect.code())
    );
}
