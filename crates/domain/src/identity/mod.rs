//! Identity providers, role mapping and login decisions (§8.21.2–§8.21.6), all pure.

pub mod jwt;
pub mod login;
pub mod mapping;
pub mod network;
pub mod password;
pub mod provider;
pub mod scim;
pub mod session;
pub mod throttle;
pub mod webhook;

use std::net::IpAddr;

use ipnet::{AddrParseError, IpNet};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

use self::{
    network::{CidrLayers, allowed, allowlist_entry_valid, route_pattern_valid},
    password::{PasswordPolicy, validate_policy},
    provider::{ConfigError, decode},
    session::{SessionPolicy, validate_session_policy},
    throttle::{ThrottleParams, validate_throttle},
};

/// A platform authentication setting outside its allowed range.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, thiserror::Error)]
pub enum PolicyError {
    #[error("`{field}` is out of range")]
    OutOfRange { field: &'static str },
}

fn within(ok: bool, field: &'static str) -> Result<(), PolicyError> {
    if ok {
        Ok(())
    } else {
        Err(PolicyError::OutOfRange { field })
    }
}

/// An allowlist entry as it is written: a network, or one address, which is the network of that
/// address alone (`/32`, `/128`).
#[derive(Deserialize)]
#[serde(try_from = "String")]
struct AllowlistEntry(IpNet);

impl TryFrom<String> for AllowlistEntry {
    type Error = AddrParseError;

    fn try_from(written: String) -> Result<AllowlistEntry, AddrParseError> {
        match written.parse::<IpAddr>() {
            Ok(address) => Ok(AllowlistEntry(IpNet::from(address))),
            Err(_) => written.parse().map(AllowlistEntry),
        }
    }
}

fn allowlist<'de, D: Deserializer<'de>>(written: D) -> Result<Option<Vec<IpNet>>, D::Error> {
    let entries = Option::<Vec<AllowlistEntry>>::deserialize(written)?;
    Ok(entries.map(|list| list.into_iter().map(|AllowlistEntry(net)| net).collect()))
}

/// The authentication part of `platform_settings` (§8.21.3, §8.21.9, §8.21.10); the column default
/// `{}` is the default policy with no allowlist.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AuthSettings {
    #[serde(deserialize_with = "allowlist")]
    pub ip_allowlist: Option<Vec<IpNet>>,
    #[serde(deserialize_with = "allowlist")]
    pub login_ip_allowlist: Option<Vec<IpNet>>,
    pub password_policy: PasswordPolicy,
    pub login_throttle: ThrottleParams,
    pub session: SessionPolicy,
    pub admin_only_routes: Vec<String>,
}

impl AuthSettings {
    /// Whether a login may come from `ip`: every configured one of the platform allowlist and the
    /// login allowlist must contain it.
    pub fn login_permitted(&self, ip: IpAddr) -> bool {
        [&self.ip_allowlist, &self.login_ip_allowlist]
            .into_iter()
            .all(|list| {
                let layers = CidrLayers {
                    platform: list.clone(),
                    ..CidrLayers::default()
                };
                allowed(ip, &layers).is_ok()
            })
    }
}

/// Decodes and checks the `platform_settings.auth` JSON: unknown keys are refused, every limit
/// stays in its range, allowlist entries can match a client and route patterns name routes.
pub fn validate_auth_settings(json: &Value) -> Result<AuthSettings, ConfigError> {
    let settings: AuthSettings = decode(json)?;
    validate_policy(&settings.password_policy).map_err(out_of_range)?;
    validate_throttle(&settings.login_throttle).map_err(out_of_range)?;
    validate_session_policy(&settings.session).map_err(out_of_range)?;
    for (field, list) in [
        ("ip_allowlist", &settings.ip_allowlist),
        ("login_ip_allowlist", &settings.login_ip_allowlist),
    ] {
        let valid = list.iter().flatten().all(allowlist_entry_valid);
        if !valid {
            return Err(ConfigError::Invalid {
                field,
                reason: "unmatchable_network",
            });
        }
    }
    if !settings
        .admin_only_routes
        .iter()
        .all(|route| route_pattern_valid(route))
    {
        return Err(ConfigError::Invalid {
            field: "admin_only_routes",
            reason: "invalid_route_pattern",
        });
    }
    Ok(settings)
}

fn out_of_range(e: PolicyError) -> ConfigError {
    match e {
        PolicyError::OutOfRange { field } => ConfigError::Invalid {
            field,
            reason: "out_of_range",
        },
    }
}
