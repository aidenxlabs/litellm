//! Management use cases (design §8.11).

/// Declares the trait the HTTP layer takes for a use case and implements it by forwarding every
/// method to the inherent method of the same name, so the signatures are written once.
macro_rules! flows {
    (
        $(#[$meta:meta])*
        $trait:ident for $ty:ty, impl [$($gen:tt)*] where [$($wh:tt)*] {
            $( fn $name:ident(&self $(, $arg:ident: $argty:ty)* $(,)?) -> $ret:ty; )*
        }
    ) => {
        $(#[$meta])*
        pub trait $trait: Send + Sync + 'static {
            $( fn $name(&self $(, $arg: $argty)*) -> impl std::future::Future<Output = $ret> + Send; )*
        }

        impl<$($gen)*> $trait for $ty where $($wh)* {
            $( async fn $name(&self $(, $arg: $argty)*) -> $ret { <$ty>::$name(self $(, $arg)*).await } )*
        }
    };
}

pub mod analytics;
pub mod audit;
pub mod billing_import;
pub mod billing_ops;
pub mod budgets;
pub mod cache;
pub mod cascade;
pub mod catalog;
pub mod credentials;
pub mod end_user_admin;
pub mod exports;
pub mod external_logs;
pub mod failure;
pub mod grants;
pub mod health;
pub mod idempotent;
pub mod key_storage;
pub mod key_views;
pub mod keys;
pub mod limits;
pub mod lockout;
pub mod me;
pub mod model_hub;
pub mod models;
pub mod passthrough;
pub mod plugins;
pub mod pricing;
pub mod provider_budgets;
pub mod provider_connections;
pub mod provider_specs;
pub mod public_catalog;
pub mod release_check;
pub mod request_logs;
pub mod routing;
pub mod scope;
pub mod settings;
pub mod spend;
pub mod system;
pub mod tenancy;
pub mod throttle;
pub mod users;

pub use litellm_ports::tenancy::Actor;

/// One keyset page of a list whose visibility is judged row by row after the query (design §8.11
/// 列表键集分页, ruling 144 C1). `fetch(after, want)` reads at most `want` rows in key order after
/// `after`; `visible` keeps the ones the actor may see, with the rule the use case already applies.
/// Batches are read until `want` rows are kept or a batch comes back short, so every query is
/// bounded and every visible row appears on exactly one page. A caller asks for one row beyond its
/// page to learn whether a next page exists.
pub async fn visible_keyset<T, U, K, E, F, FF, V, VF>(
    mut after: Option<K>,
    want: u32,
    key: impl Fn(&T) -> K,
    mut fetch: F,
    mut visible: V,
) -> Result<Vec<U>, E>
where
    K: Clone,
    F: FnMut(Option<K>, u32) -> FF,
    FF: std::future::Future<Output = Result<Vec<T>, E>>,
    V: FnMut(Vec<T>) -> VF,
    VF: std::future::Future<Output = Result<Vec<U>, E>>,
{
    let wanted = usize::try_from(want).unwrap_or(usize::MAX);
    let mut kept = Vec::new();
    loop {
        let batch = fetch(after.clone(), want).await?;
        let short = batch.len() < wanted;
        let Some(last) = batch.last().map(&key) else {
            return Ok(kept);
        };
        after = Some(last);
        kept.extend(visible(batch).await?);
        if short || kept.len() >= wanted {
            kept.truncate(wanted);
            return Ok(kept);
        }
    }
}

/// The port types the management routes build their requests from and read their replies as, so
/// the HTTP layer names them through the use cases and not through the ports.
pub mod types {
    pub use litellm_ports::config::Grantee;
    pub use litellm_ports::tenancy::{
        AccessGroupMember, AccessGroupRow, BulkFailure, CascadeEffects, CascadeMode,
        EndUserAdminRow, GrantFilter, GrantRow, LimitSource, LimitTarget, MemberRow, MemberSet,
        NewGrant, NewMembership, NewServiceAccount, NewTag, NewTeam, NewUser, OrgPatch, OrgRow,
        ProjectPatch, ProjectRow, ServiceAccountPatch, ServiceAccountRow, TagCleanup, TagRow,
        TeamDetail, TeamPatch, TeamRow, TemplateRow, TenancyError, UserFilter, UserPatch, UserRow,
    };
}
