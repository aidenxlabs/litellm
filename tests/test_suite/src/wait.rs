//! Condition waits for tests. A test that needs time to pass waits on the condition it is
//! about to assert, never on a fixed sleep: `until` polls until the condition holds and fails
//! when its deadline passes first; `holds_for` checks an absence for a whole window, so the
//! assertion runs at every poll instead of once after a sleep.
//!
//! Both read `tokio::time::Instant`, so a test with paused time advances through the deadline
//! the same way it advances through any other timer.

use std::future::Future;
use std::time::Duration;

use tokio::time::Instant;

/// Interval between two polls of a condition.
pub const POLL_EVERY: Duration = Duration::from_millis(20);

/// Polls `condition` every [`POLL_EVERY`] until it returns `true`; panics naming `what` when
/// `within` elapses first. A synchronous condition is passed as
/// `|| std::future::ready(check())`.
pub async fn until<F, Fut>(what: &str, within: Duration, mut condition: F)
where
    F: FnMut() -> Fut,
    Fut: Future<Output = bool>,
{
    let deadline = Instant::now() + within;
    while !condition().await {
        assert!(
            Instant::now() < deadline,
            "timed out after {within:?} waiting for {what}"
        );
        tokio::time::sleep(POLL_EVERY).await;
    }
}

/// Polls `condition` every [`POLL_EVERY`] for the whole of `window` and panics naming `what`
/// the first time it returns `false`. Used for absence checks ("nothing was sent", "the key
/// was not renewed"), which no positive condition can end early.
pub async fn holds_for<F, Fut>(what: &str, window: Duration, mut condition: F)
where
    F: FnMut() -> Fut,
    Fut: Future<Output = bool>,
{
    let deadline = Instant::now() + window;
    loop {
        assert!(
            condition().await,
            "{what} stopped holding within {window:?}"
        );
        if Instant::now() >= deadline {
            return;
        }
        tokio::time::sleep(POLL_EVERY).await;
    }
}
