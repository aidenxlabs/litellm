//! The poison search of a refused batch (design §8.19.3, "毒事件") against a scripted destination:
//! a refusal that names the bad event, a named single event, and a failure that says nothing about
//! the events stopping the search with what it resolved.

use std::collections::VecDeque;
use std::time::Duration;

use futures_util::future::BoxFuture;
use litellm_app::integrations::{BisectOutcome, Probe, bisect};
use litellm_domain::ids::EventId;
use litellm_domain::integrations::{DeliveryError, EventBody, EventKind, IntegrationEvent};
use serde_json::json;
use ulid::Ulid;

/// Answers each send from `answers` (delivered once they run out) and records the seqs sent.
#[derive(Default)]
struct Scripted {
    answers: VecDeque<Result<(), DeliveryError>>,
    sent: Vec<Vec<u64>>,
}

impl Scripted {
    fn new(answers: Vec<Result<(), DeliveryError>>) -> Scripted {
        Scripted {
            answers: answers.into(),
            sent: Vec::new(),
        }
    }
}

impl Probe for Scripted {
    fn send<'a>(
        &'a mut self,
        events: &'a [IntegrationEvent],
    ) -> BoxFuture<'a, Result<(), DeliveryError>> {
        Box::pin(async move {
            self.sent
                .push(events.iter().map(|event| event.seq).collect());
            self.answers.pop_front().unwrap_or(Ok(()))
        })
    }
}

fn events(seqs: std::ops::RangeInclusive<u64>) -> Vec<IntegrationEvent> {
    seqs.map(|seq| IntegrationEvent {
        schema_version: 1,
        seq,
        event_id: EventId::new(Ulid::new()),
        kind: EventKind::Ops,
        org: None,
        team: None,
        key: None,
        body: EventBody::Other(json!({ "n": seq })),
        content: None,
    })
    .collect()
}

#[tokio::test]
async fn a_refusal_naming_the_bad_event_parks_it_and_resends_the_rest_without_it() {
    let batch = events(1..=4);
    let mut probe = Scripted::new(vec![Err(DeliveryError::PermanentEvent { index: Some(1) })]);
    let outcome = bisect(&batch, &mut probe).await;
    assert_eq!(
        outcome,
        BisectOutcome {
            delivered: vec![1, 3, 4],
            poisoned: vec![2],
            ..BisectOutcome::default()
        }
    );
    assert!(!outcome.stopped());
    assert_eq!(probe.sent, [vec![1, 2], vec![1], vec![3, 4]]);
}

#[tokio::test]
async fn a_named_single_event_leaves_nothing_to_resend_and_its_sibling_is_delivered() {
    let batch = events(1..=2);
    let mut probe = Scripted::new(vec![Err(DeliveryError::PermanentEvent { index: Some(0) })]);
    let outcome = bisect(&batch, &mut probe).await;
    assert_eq!(outcome.poisoned, [1]);
    assert_eq!(outcome.delivered, [2]);
    assert_eq!(probe.sent, [vec![1], vec![2]]);
}

#[tokio::test]
async fn a_retryable_failure_of_a_resend_stops_the_search_with_its_retry_hint() {
    let batch = events(1..=4);
    let mut probe = Scripted::new(vec![
        Err(DeliveryError::PermanentEvent { index: Some(0) }),
        Err(DeliveryError::Retryable {
            retry_after: Some(Duration::from_secs(5)),
        }),
    ]);
    let outcome = bisect(&batch, &mut probe).await;
    assert_eq!(outcome.poisoned, [1]);
    assert!(outcome.delivered.is_empty());
    assert!(outcome.retryable && outcome.stopped());
    assert_eq!(outcome.retry_after, Some(Duration::from_secs(5)));
    assert_eq!(
        probe.sent,
        [vec![1, 2], vec![2]],
        "the set-aside half is not sent once the search stopped"
    );
}

#[tokio::test]
async fn a_batch_refusal_during_the_search_stops_it_with_the_reason() {
    let batch = events(1..=2);
    let mut probe = Scripted::new(vec![Err(DeliveryError::PermanentBatch {
        reason: "unauthorized",
    })]);
    let outcome = bisect(&batch, &mut probe).await;
    assert_eq!(outcome.refused, Some("unauthorized"));
    assert!(outcome.stopped() && !outcome.retryable);
    assert!(outcome.delivered.is_empty() && outcome.poisoned.is_empty());
    assert_eq!(probe.sent, [vec![1]]);
}
