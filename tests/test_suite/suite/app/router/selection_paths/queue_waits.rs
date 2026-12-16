//! How a wait in the priority queue ends when the queue store or the group does not let it go on
//! (design §8.24.8): a store that refuses the place or loses it ends the wait at once with the
//! original 429, a waiter that never reaches the head leaves at its budget and gives its place
//! back, a head the budget filter now refuses fails with that refusal, and a head whose group has
//! no deployment open to others keeps its place until its budget ends.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use litellm_app::SystemClock;
use litellm_app::router::budget_window::BudgetWindows;
use litellm_app::router::queue::QueueRuntime;
use litellm_app::router::{RouteDecision, RouteRequest, RouterError};
use litellm_domain::ids::ModelGroupId;
use litellm_domain::router::priority_queue::QueueLimits;
use rust_decimal::Decimal;
use tokio_util::task::TaskTracker;

use super::stubs::{
    AT_HEAD, BEHIND, Budgets, Counters, LOST, ScriptedQueue, UNREADABLE, deployment_key, own_budget,
};
use crate::app::router::fixture::{Fx, World, ask, within};
use crate::support::{bounded, capture_logs};

fn limits() -> QueueLimits {
    QueueLimits {
        max_len: 10,
        max_per_principal: 10,
        member_ttl: Duration::from_secs(30),
        poll: Duration::from_millis(20),
        default_priority: 5,
    }
}

fn runtime(queue: &Arc<ScriptedQueue>) -> QueueRuntime {
    QueueRuntime::new(queue.clone(), limits(), "test".to_owned())
}

async fn queued(
    fx: &Fx,
    group: ModelGroupId,
    budget_ms: u64,
    tags: Vec<String>,
) -> Result<RouteDecision, RouterError> {
    let request = ask(group);
    fx.router
        .route_queued(
            &RouteRequest {
                principal: &fx.principal,
                group: request.group.clone(),
                protocol: request.protocol,
                controls: &request.controls,
                continuity: None,
                origin: None,
                affinity: None,
                estimated_tokens: 1,
                budget: within(budget_ms),
                tags,
                user_agent: None,
                region: None,
                lar1: None,
                excluded: &request.excluded,
                resources: &request.resources,
            },
            None,
            None,
            false,
        )
        .await
}

fn is_rate_limited(outcome: &Result<RouteDecision, RouterError>) -> bool {
    matches!(outcome, Err(RouterError::Unavailable(refusal)) if refusal.status == 429)
}

#[tokio::test]
async fn a_queue_store_that_refuses_or_loses_the_place_ends_the_wait_at_once_with_the_429() {
    bounded(async {
        let mut w = World::new();
        let g = w.group("gpt", Default::default());
        let only = w.deployment(g, "openai");
        let mut fx = w.start("router_queue_store_failures").await;
        let queue = Arc::new(ScriptedQueue::default());
        fx.router = fx.router.with_priority_queue(runtime(&queue));
        fx.cool(only, 60_000).await;
        let (logs, _guard) = capture_logs();
        let started = Instant::now();

        queue.fail_enqueue.store(true, Ordering::SeqCst);
        let unqueued = queued(&fx, g, 5_000, Vec::new()).await;
        assert!(is_rate_limited(&unqueued), "{unqueued:?}");
        assert_eq!(queue.enqueued.load(Ordering::SeqCst), 1);

        queue.fail_enqueue.store(false, Ordering::SeqCst);
        queue.rank.store(LOST, Ordering::SeqCst);
        let lost = queued(&fx, g, 5_000, Vec::new()).await;
        assert!(is_rate_limited(&lost), "{lost:?}");

        queue.rank.store(UNREADABLE, Ordering::SeqCst);
        let unreadable = queued(&fx, g, 5_000, Vec::new()).await;
        assert!(is_rate_limited(&unreadable), "{unreadable:?}");

        assert!(
            started.elapsed() < Duration::from_secs(3),
            "no wait ran to its budget: {:?}",
            started.elapsed()
        );
        let text = logs.text();
        assert!(
            text.contains("priority queue unavailable, the request is not queued"),
            "{text}"
        );
        assert!(text.contains("queue place lost, the wait ends"), "{text}");
        assert!(
            text.contains("priority queue unreadable, the wait ends"),
            "{text}"
        );
    })
    .await;
}

#[tokio::test]
async fn a_waiter_that_never_reaches_the_head_leaves_at_its_budget_and_gives_its_place_back() {
    bounded(async {
        let mut w = World::new();
        let g = w.group("gpt", Default::default());
        let only = w.deployment(g, "openai");
        let mut fx = w.start("router_queue_behind_timeout").await;
        let queue = Arc::new(ScriptedQueue::default());
        queue.rank.store(BEHIND, Ordering::SeqCst);
        queue.fail_remove.store(true, Ordering::SeqCst);
        fx.router = fx.router.with_priority_queue(runtime(&queue));
        fx.cool(only, 60_000).await;
        let (logs, _guard) = capture_logs();
        let started = Instant::now();

        let outcome = queued(&fx, g, 300, Vec::new()).await;

        assert!(is_rate_limited(&outcome), "{outcome:?}");
        assert!(
            started.elapsed() >= Duration::from_millis(250),
            "the wait ran to the request budget: {:?}",
            started.elapsed()
        );
        litellm_test_suite::wait::until(
            "the place to be given back",
            Duration::from_secs(5),
            || std::future::ready(queue.removes.load(Ordering::SeqCst) >= 1),
        )
        .await;
        crate::support::logged_times(&logs, "queue place not removed", 1).await;
    })
    .await;
}

#[tokio::test]
async fn a_head_the_budget_filter_refuses_once_it_is_served_fails_with_that_refusal() {
    bounded(async {
        let mut w = World::new();
        let g = w.group("gpt", Default::default());
        let only = w.deployment_with(g, "openai", |row| row.params = own_budget(1));
        let handle = w.publish().await;
        let mut fx = w.start("router_queue_head_over_budget").await;
        let counters = Arc::new(Counters::default());
        let windows = BudgetWindows::new(
            counters.clone(),
            handle,
            Arc::new(SystemClock),
            TaskTracker::new(),
        );
        let queue = Arc::new(ScriptedQueue::default());
        queue.rank.store(BEHIND, Ordering::SeqCst);
        fx.router = fx
            .router
            .with_budget_windows(windows.clone())
            .with_priority_queue(runtime(&queue));
        fx.cool(only, 60_000).await;

        // While the request waits, the deployment's window spend reaches its budget, and then
        // the request comes to the head.
        let turn_to_head = async {
            litellm_test_suite::wait::until(
                "the request to enter the queue",
                Duration::from_secs(10),
                || std::future::ready(queue.enqueued.load(Ordering::SeqCst) >= 1),
            )
            .await;
            counters.spend(deployment_key(only), Decimal::new(5, 0));
            assert!(windows.refresh(&Budgets(Some(Vec::new()))).await);
            queue.rank.store(AT_HEAD, Ordering::SeqCst);
        };
        let (outcome, ()) = tokio::join!(queued(&fx, g, 5_000, Vec::new()), turn_to_head);

        assert!(
            matches!(
                outcome,
                Err(RouterError::NoDeploymentsWithProviderBudgetRouting)
            ),
            "{outcome:?}"
        );
    })
    .await;
}

#[tokio::test]
async fn a_head_whose_group_has_no_deployment_open_to_others_waits_out_its_budget() {
    bounded(async {
        let mut w = World::new();
        let g = w.group("gpt", Default::default());
        let gold = w.deployment_with(g, "openai", |row| {
            row.tags = vec!["gold".to_owned()];
            row.params.tag_routing.enable_tag_filtering = true;
        });
        // What a request without tags is served by: over its routing budget.
        let fallback = w.deployment_with(g, "openai", |row| {
            row.tags = vec!["default".to_owned()];
            row.params = own_budget(1);
        });
        let handle = w.publish().await;
        let mut fx = w.start("router_queue_head_none_open").await;
        let counters = Arc::new(Counters::default());
        let windows = BudgetWindows::new(
            counters.clone(),
            handle,
            Arc::new(SystemClock),
            TaskTracker::new(),
        );
        counters.spend(deployment_key(fallback), Decimal::new(5, 0));
        assert!(windows.refresh(&Budgets(Some(Vec::new()))).await);
        let queue = Arc::new(ScriptedQueue::default());
        queue.rank.store(AT_HEAD, Ordering::SeqCst);
        fx.router = fx
            .router
            .with_budget_windows(windows)
            .with_priority_queue(runtime(&queue));
        fx.cool(gold, 60_000).await;
        let started = Instant::now();

        let outcome = queued(&fx, g, 400, vec!["gold".to_owned()]).await;

        assert!(is_rate_limited(&outcome), "{outcome:?}");
        assert!(
            started.elapsed() >= Duration::from_millis(350),
            "the head kept its place to the end of its budget: {:?}",
            started.elapsed()
        );
        assert_eq!(queue.enqueued.load(Ordering::SeqCst), 1);
    })
    .await;
}
