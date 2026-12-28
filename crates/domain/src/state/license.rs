//! The states the `license_state` table accepts.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LicenseState {
    Community,
    Pending,
    Valid,
    Expiring,
    Grace,
    OverLimitGrace,
    Lapsed,
}

impl LicenseState {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Community => "community",
            Self::Pending => "pending",
            Self::Valid => "valid",
            Self::Expiring => "expiring",
            Self::Grace => "grace",
            Self::OverLimitGrace => "over_limit_grace",
            Self::Lapsed => "lapsed",
        }
    }
}
