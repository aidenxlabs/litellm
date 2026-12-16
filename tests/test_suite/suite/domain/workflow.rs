//! Workflow run statuses set by run events (design §8.23.14).

use litellm_domain::platform::workflow::{RunStatus, event_status};

#[test]
fn step_and_hook_events_set_the_run_status_and_other_events_set_none() {
    for (event, expected) in [
        ("step.started", Some(RunStatus::Running)),
        ("hook.received", Some(RunStatus::Running)),
        ("step.failed", Some(RunStatus::Failed)),
        ("hook.waiting", Some(RunStatus::Paused)),
        ("step.completed", None),
        ("run.completed", None),
        ("", None),
    ] {
        assert_eq!(event_status(event), expected, "{event:?}");
    }
}
