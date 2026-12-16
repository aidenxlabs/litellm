//! Numeric license limits and their enforcement points (§8.17.9); `None` means unlimited.

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Limits {
    pub max_users: Option<u64>,
    pub max_orgs: Option<u64>,
    pub max_teams: Option<u64>,
    pub max_idp_users: Option<u64>,
}

impl Limits {
    pub const MAX_USERS: &str = "max_users";
    pub const MAX_ORGS: &str = "max_orgs";
    pub const MAX_TEAMS: &str = "max_teams";
    pub const MAX_IDP_USERS: &str = "max_idp_users";
    pub const NAMES: [&str; 4] = [
        Self::MAX_USERS,
        Self::MAX_ORGS,
        Self::MAX_TEAMS,
        Self::MAX_IDP_USERS,
    ];
}

/// A `license_usage` row.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum LimitCounter {
    Users,
    Orgs,
    Teams,
    IdpUsers,
    AutoRouter(String),
}

impl LimitCounter {
    pub fn name(&self) -> String {
        match self {
            Self::Users => "users".to_owned(),
            Self::Orgs => "orgs".to_owned(),
            Self::Teams => "teams".to_owned(),
            Self::IdpUsers => "idp_users".to_owned(),
            Self::AutoRouter(capability) => format!("auto_router:{capability}"),
        }
    }
}

/// The write transactions that bump a usage counter (§8.17.9 table).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum LimitPoint {
    ScimProvision,
    ScimReactivate,
    ScimBulk,
    ControlledJit,
    JwtUpsert,
    NewControlledLink,
    AdminCreateUser,
    InviteUser,
    PlatformOidcJit,
    CreateOrg,
    CreateTeamAdmin,
    CreateTeamScim,
}

impl LimitPoint {
    /// Controlled channels refuse to cross a limit; core channels cross it and enter `over_limit`.
    fn hard(&self) -> bool {
        match self {
            Self::ScimProvision
            | Self::ScimReactivate
            | Self::ScimBulk
            | Self::ControlledJit
            | Self::JwtUpsert
            | Self::NewControlledLink
            | Self::InviteUser
            | Self::CreateTeamScim => true,
            Self::AdminCreateUser
            | Self::PlatformOidcJit
            | Self::CreateOrg
            | Self::CreateTeamAdmin => false,
        }
    }
}

pub fn counters_for(point: &LimitPoint) -> Vec<LimitCounter> {
    match point {
        LimitPoint::ScimProvision
        | LimitPoint::ScimReactivate
        | LimitPoint::ScimBulk
        | LimitPoint::ControlledJit
        | LimitPoint::JwtUpsert => vec![LimitCounter::Users, LimitCounter::IdpUsers],
        LimitPoint::NewControlledLink => vec![LimitCounter::IdpUsers],
        LimitPoint::AdminCreateUser | LimitPoint::InviteUser | LimitPoint::PlatformOidcJit => {
            vec![LimitCounter::Users]
        }
        LimitPoint::CreateOrg => vec![LimitCounter::Orgs],
        LimitPoint::CreateTeamAdmin | LimitPoint::CreateTeamScim => vec![LimitCounter::Teams],
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LimitOutcome {
    Allow,
    AllowOverLimit { counter: LimitCounter },
    Reject { counter: LimitCounter },
}

/// Router profiles an `auto_router:<capability>` counter allows without the `auto_router`
/// entitlement: none, since an unlicensed profile may not use a gated capability at all (user
/// ruling 2026-12-02, ruling 175a; the write gate refuses it with `license_required`).
const UNLICENSED_AUTO_ROUTER_CAP: u64 = 0;

/// The core counter values after the write's increment; the four core rows always exist in
/// `license_usage`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageAfter {
    pub users: u64,
    pub orgs: u64,
    pub teams: u64,
    pub idp_users: u64,
}

impl UsageAfter {
    /// `None` for an auto router capability counter, which no limit point judges.
    fn value(&self, counter: &LimitCounter) -> Option<u64> {
        match counter {
            LimitCounter::Users => Some(self.users),
            LimitCounter::Orgs => Some(self.orgs),
            LimitCounter::Teams => Some(self.teams),
            LimitCounter::IdpUsers => Some(self.idp_users),
            LimitCounter::AutoRouter(_) => None,
        }
    }
}

/// The most a counter may reach at a limit point under `limits`; `None` is unlimited. An auto
/// router capability counter is only counted, never judged at a write (ruling 175a), so it has
/// none here.
pub fn core_cap(counter: &LimitCounter, limits: Option<&Limits>) -> Option<u64> {
    match counter {
        LimitCounter::Users => limits.and_then(|l| l.max_users),
        LimitCounter::Orgs => limits.and_then(|l| l.max_orgs),
        LimitCounter::Teams => limits.and_then(|l| l.max_teams),
        LimitCounter::IdpUsers => limits.and_then(|l| l.max_idp_users),
        LimitCounter::AutoRouter(_) => None,
    }
}

/// The most `counter` may reach as reported (metrics, router availability); `None` is
/// unlimited. An auto router capability allows no profile without the `auto_router`
/// entitlement and any number with it.
pub fn counter_cap(
    counter: &LimitCounter,
    limits: Option<&Limits>,
    auto_router_entitled: bool,
) -> Option<u64> {
    match counter {
        LimitCounter::AutoRouter(_) => {
            (!auto_router_entitled).then_some(UNLICENSED_AUTO_ROUTER_CAP)
        }
        core => core_cap(core, limits),
    }
}

/// `limits = None` is community: no limits apply.
pub fn limit_outcome(
    point: &LimitPoint,
    after: &UsageAfter,
    limits: Option<&Limits>,
) -> LimitOutcome {
    let exceeded = counters_for(point)
        .into_iter()
        .find(|c| core_cap(c, limits).is_some_and(|cap| after.value(c).is_none_or(|v| v > cap)));
    match exceeded {
        None => LimitOutcome::Allow,
        Some(counter) if point.hard() => LimitOutcome::Reject { counter },
        Some(counter) => LimitOutcome::AllowOverLimit { counter },
    }
}

/// Whether any core counter (`users`, `orgs`, `teams`) is above its limit (`over_limit_since`).
pub fn over_limit(after: &UsageAfter, limits: &Limits) -> bool {
    [
        (after.users, limits.max_users),
        (after.orgs, limits.max_orgs),
        (after.teams, limits.max_teams),
    ]
    .into_iter()
    .any(|(value, cap)| cap.is_some_and(|cap| value > cap))
}
