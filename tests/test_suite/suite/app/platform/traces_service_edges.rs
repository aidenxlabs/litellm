//! How the trace service answers the failures of its window, page and store.

use litellm_app::platform::traces::TraceError;
use litellm_domain::platform::traces::WindowError;
use litellm_ports::platform::TraceReadError;

#[test]
fn a_window_error_is_an_invalid_window_with_its_reason() {
    let error = TraceError::from(WindowError::TooWide);
    assert_eq!(error, TraceError::InvalidWindow(WindowError::TooWide));
    assert_eq!(error.to_string(), "the window is at most 31 days");
}

#[test]
fn store_failures_map_to_not_configured_timeout_or_unavailable() {
    assert_eq!(
        TraceError::from(TraceReadError::NotConfigured),
        TraceError::NotConfigured
    );
    assert_eq!(
        TraceError::from(TraceReadError::Timeout),
        TraceError::Timeout
    );
    assert_eq!(
        TraceError::from(TraceReadError::Db("connection reset".to_owned())),
        TraceError::Unavailable
    );
}
