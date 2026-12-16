//! The background settlement submitter before it serves an admission (design §4.2 step 8,
//! ruling 148): its debug form shows what it runs and never the tickets.

use litellm_app::inference::SettlementSubmitter;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

#[test]
fn a_submitter_that_serves_no_admission_says_so_in_its_debug_form() {
    let submitter = SettlementSubmitter::new(TaskTracker::new(), CancellationToken::new());
    let shown = format!("{submitter:?}");
    assert!(shown.starts_with("SettlementSubmitter"), "{shown}");
    assert!(shown.contains("tasks: 0"), "{shown}");
    assert!(shown.contains("serving: false"), "{shown}");
}
