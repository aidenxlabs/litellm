//! Who may address a managed resource (design §8.18.7.4): the rule of stored Responses (§8.15)
//! applied to resources, with every refusal one `NotFound`.

use std::collections::BTreeSet;

use super::ManagedId;
use crate::responses::{Access, Owner, Viewer, owns_or_administers};
use crate::state::managed_resource::ResourceState;

/// The vector store grants of one caller on top of ownership (design §8.18.7.4, ruling 157): the
/// lists of its key, its team and its user (`None` is the column NULL, unrestricted; an empty list
/// reaches none) and whether its organization denies by default.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VectorStoreGrants {
    pub key: Option<BTreeSet<ManagedId>>,
    pub team: Option<BTreeSet<ManagedId>>,
    pub user: Option<BTreeSet<ManagedId>>,
    pub default_deny: bool,
}

impl VectorStoreGrants {
    fn restricted(&self) -> impl Iterator<Item = &BTreeSet<ManagedId>> {
        [&self.key, &self.team, &self.user].into_iter().flatten()
    }

    /// Every layer that lists stores must list `store`; when no layer lists any, the store is
    /// reachable unless the organization denies by default.
    pub fn allows(&self, store: &ManagedId) -> bool {
        let mut restricted = self.restricted().peekable();
        if restricted.peek().is_none() {
            return !self.default_deny;
        }
        restricted.all(|listed| listed.contains(store))
    }

    /// Whether a store no layer lists yet (one about to be created) would be reachable.
    pub fn admits_unlisted(&self) -> bool {
        !self.default_deny && self.restricted().next().is_none()
    }
}

/// Whether `viewer` may address a resource owned by `owner`. A deleted, orphaned or expired
/// resource does not exist for anyone. A resource that is `deleting` is still addressable here,
/// so that a reference to it can say it is not ready; what a client sees of it is
/// [`client_visible`].
pub fn visible(viewer: &Viewer, owner: &Owner, state: ResourceState, expired: bool) -> Access {
    if expired || matches!(state, ResourceState::Deleted | ResourceState::Orphaned) {
        return Access::NotFound;
    }
    owns_or_administers(viewer, owner)
}

/// Whether a resource in `state` shows in a client's GET and list: deleting resources are hidden
/// the moment the delete is accepted.
pub fn client_visible(state: ResourceState) -> bool {
    matches!(state, ResourceState::Creating | ResourceState::Active)
}

/// What a reference to an addressable resource finds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reach {
    Usable,
    /// `creating` or `deleting`: the request is answered 409 `resource_not_ready`.
    NotReady,
    Gone,
}

pub fn reference_reach(state: ResourceState) -> Reach {
    match state {
        ResourceState::Active => Reach::Usable,
        ResourceState::Creating | ResourceState::Deleting => Reach::NotReady,
        ResourceState::Deleted | ResourceState::Orphaned => Reach::Gone,
    }
}
