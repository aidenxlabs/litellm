//! The worker-gone rule (§8.7, ruling 211) under a lease TTL too long to compare with a clock
//! difference: such a worker is never judged gone, even when no live heartbeat names its owner.

use std::collections::BTreeSet;
use std::time::Duration;

use litellm_app::billing::worker_is_gone;
use litellm_domain::ids::InstanceId;
use litellm_ports::billing_ops::WorkerFacts;
use ulid::Ulid;

#[test]
fn a_lease_ttl_beyond_the_signed_range_never_judges_a_worker_gone() {
    let facts = WorkerFacts {
        owner: Some(InstanceId::new(Ulid::new())),
        taken_over_at: None,
        last_stale_write_at: None,
    };
    let nobody_live = BTreeSet::new();
    let now = jiff::Timestamp::now();
    assert!(
        worker_is_gone(&facts, &nobody_live, now, Duration::from_secs(600)),
        "an owner without a live heartbeat is gone under a comparable TTL"
    );
    assert!(!worker_is_gone(&facts, &nobody_live, now, Duration::MAX));
}
