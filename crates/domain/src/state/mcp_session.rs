//! MCP session states (§6.6, §8.10.5). A terminated session stays as a tombstone until idle
//! timeout. The stores set the state directly: an administrator's termination is the only
//! change, so there is no transition function (§6.6, ruling 215).

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum McpSessionState {
    Active,
    Terminated,
}

impl McpSessionState {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Terminated => "terminated",
        }
    }
}
