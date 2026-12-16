//! Request controls judged without a call (design A.3.13.2, A.3.13.6): the failure each injected
//! fault kind stands for, and the cache lifetimes a request asks for in seconds.

use std::num::NonZeroU32;
use std::time::Duration;

use litellm_app::inference::controls::{cache_controls, injected_fault};
use litellm_domain::controls::{CacheControls, FaultInjection, FaultKind, RequestControls};
use litellm_domain::router::UpstreamErrorClass;

fn faulted(kind: FaultKind, attempts: u32) -> RequestControls {
    RequestControls {
        fault_injection: Some(FaultInjection {
            kind,
            attempts: NonZeroU32::new(attempts).unwrap(),
        }),
        ..RequestControls::default()
    }
}

#[test]
fn each_fault_kind_fails_with_its_class_and_status_and_nothing_is_sent() {
    for (kind, class, status) in [
        (
            FaultKind::ContextWindow,
            UpstreamErrorClass::ContextWindow,
            400,
        ),
        (
            FaultKind::ContentPolicy,
            UpstreamErrorClass::ContentPolicy,
            400,
        ),
        (FaultKind::ServerError, UpstreamErrorClass::Server, 500),
    ] {
        let failure = injected_fault(&faulted(kind, 2), 1).expect("the second attempt still fails");
        assert_eq!(failure.class, class, "{kind:?}");
        assert_eq!(failure.status, Some(status), "{kind:?}");
        assert!(!failure.sent, "an injected fault reaches no upstream");
        assert!(
            injected_fault(&faulted(kind, 2), 2).is_none(),
            "the attempt after the injected ones goes through"
        );
    }
}

#[test]
fn cache_lifetimes_are_whole_seconds_and_a_huge_one_saturates() {
    let controls = RequestControls {
        cache: CacheControls {
            ttl: Some(Duration::from_secs(90)),
            max_age: Some(Duration::from_secs(u64::from(u32::MAX) + 10)),
            ..CacheControls::default()
        },
        ..RequestControls::default()
    };
    let cache = cache_controls(&controls);
    assert_eq!(cache.ttl, NonZeroU32::new(90));
    assert_eq!(cache.max_age, NonZeroU32::new(u32::MAX));
    assert!(!cache.no_cache);
    assert!(!cache.no_store);
    let sub_second = RequestControls {
        cache: CacheControls {
            ttl: Some(Duration::from_millis(500)),
            ..CacheControls::default()
        },
        ..RequestControls::default()
    };
    assert_eq!(
        cache_controls(&sub_second).ttl,
        None,
        "a lifetime under a second keeps nothing"
    );
}
