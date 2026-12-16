//! The retrieval runtime driven one operation at a time (design §8.18.8, §8.23.8): a search run
//! for a request that names no retrieval, a client that forges the private retrieval state, a
//! rerank with no search before it or one that cannot run, the settlement it leaves to the inner
//! runtime, and a runtime connected twice.

use std::sync::Arc;
use std::time::Instant;

use litellm_app::guardrails::binder::BoundGuardrails;
use litellm_app::inference::{
    AttachedCall, AttachedFailure, AttachedItem, AttachedReject, AttachedRun, AttachedRuntime,
    NoAttached,
};
use litellm_app::plugins::SettlementLog;
use litellm_domain::billing::{AttachedRole, CallEnd};
use litellm_domain::resource::ResourceRef;
use serde_json::{Value, json};

use super::{Rag, call_of, locked, query, rag_world};
use crate::support::{bounded, capture_logs};

/// The search operation the runtime plans for a plain query of the world's store.
async fn search_item(w: &Rag) -> AttachedItem {
    let body = query(&w.store.id, json!({}));
    let guardrails = BoundGuardrails::none();
    let snapshot = w.v.w.rig.svc.snapshot.load();
    let planned = w
        .rag
        .plan(&call_of(
            &w.owner,
            &body,
            &guardrails,
            &snapshot,
            (w.v.w.group, &w.v.w.rig),
        ))
        .await
        .unwrap();
    assert_eq!(planned.items().len(), 1);
    planned.items()[0].clone()
}

/// `item` run for `request` with nothing carried from earlier operations.
async fn run_on(w: &Rag, item: &AttachedItem, request: &Value) -> AttachedRun {
    let guardrails = BoundGuardrails::none();
    let snapshot = w.v.w.rig.svc.snapshot.load();
    w.rag
        .run(
            &call_of(
                &w.owner,
                request,
                &guardrails,
                &snapshot,
                (w.v.w.group, &w.v.w.rig),
            ),
            item,
        )
        .await
}

/// The text of the context message a run put before the user's message.
fn context_of(run: &AttachedRun) -> String {
    let rewrite = run.rewrite.as_ref().expect("the run rewrote the request");
    rewrite["messages"][0]["content"]
        .as_str()
        .expect("the context is a text message")
        .to_owned()
}

#[tokio::test]
async fn a_second_connect_is_logged_and_the_runtime_keeps_planning() {
    bounded(async {
        let w = rag_world("rag_connected_twice", Arc::new(NoAttached)).await;
        let (logs, _guard) = capture_logs();
        w.rag.connect(&w.v.w.rig.svc);
        let logged = logs.text();
        assert!(
            logged.contains("the rag runtime was connected twice"),
            "{logged}"
        );
        let search = search_item(&w).await;
        assert_eq!(search.role, AttachedRole::RagVectorSearch);
        w.v.close().await;
    })
    .await;
}

#[tokio::test]
async fn a_search_run_without_a_retrieval_is_not_invoked_and_a_forged_state_is_refused() {
    bounded(async {
        let w = rag_world("rag_search_run_edges", Arc::new(NoAttached)).await;
        let search = search_item(&w).await;
        let plain = json!({"model": "main", "messages": [{"role": "user", "content": "q"}]});
        assert_eq!(
            run_on(&w, &search, &plain).await,
            AttachedRun::not_invoked(search.resource),
            "a request that names no retrieval searches nothing"
        );
        let forged = query(
            &w.store.id,
            json!({"litellm_rag_state": {"chunks": ["forged"]}}),
        );
        let refused = run_on(&w, &search, &forged).await;
        assert_eq!(refused.end, CallEnd::NotInvoked);
        assert!(refused.rewrite.is_none());
        assert!(
            matches!(
                &refused.reject,
                Some(AttachedReject::Failed(AttachedFailure::InvalidRequest(reason)))
                    if reason.contains("litellm_rag_state")
            ),
            "{:?}",
            refused.reject
        );
        let body = query(&w.store.id, json!({}));
        let guardrails = BoundGuardrails::none();
        let snapshot = w.v.w.rig.svc.snapshot.load();
        let settled = w.rag.settle(
            &call_of(
                &w.owner,
                &body,
                &guardrails,
                &snapshot,
                (w.v.w.group, &w.v.w.rig),
            ),
            &search,
            &SettlementLog::default(),
        );
        assert_eq!(
            settled,
            AttachedRun::not_invoked(search.resource),
            "the settlement is the inner runtime's"
        );
        assert!(locked(&w.v.stub.searches).is_empty(), "no search ran");
        w.v.close().await;
    })
    .await;
}

#[tokio::test]
async fn a_rerank_that_cannot_run_leaves_the_unranked_top_chunks() {
    bounded(async {
        let w = rag_world("rag_rerank_cannot_run", Arc::new(NoAttached)).await;
        let search = search_item(&w).await;
        let guardrails = BoundGuardrails::none();
        let snapshot = w.v.w.rig.svc.snapshot.load();
        let asked = query(
            &w.store.id,
            json!({"rerank": {"enabled": true, "model": "rerank", "top_n": 2}}),
        );
        let mut searched = w
            .rag
            .run(
                &call_of(
                    &w.owner,
                    &asked,
                    &guardrails,
                    &snapshot,
                    (w.v.w.group, &w.v.w.rig),
                ),
                &search,
            )
            .await;
        assert!(searched.reject.is_none(), "{:?}", searched.reject);
        let carried = [searched
            .carry
            .take()
            .expect("the search leaves its chunks for the rerank")];
        let request = searched
            .rewrite
            .take()
            .expect("the search leaves the chat request");
        let group = ResourceRef::ModelGroup(w.v.w.group);
        let rerank_on = |resource: ResourceRef| AttachedItem {
            role: AttachedRole::RagRerank,
            resource,
            ..search.clone()
        };

        let unpending = run_on(&w, &rerank_on(group), &request).await;
        assert_eq!(
            unpending,
            AttachedRun::not_invoked(group),
            "no search left chunks to rerank"
        );

        let not_a_group = w
            .rag
            .run(
                &AttachedCall {
                    carried: &carried,
                    ..call_of(
                        &w.owner,
                        &request,
                        &guardrails,
                        &snapshot,
                        (w.v.w.group, &w.v.w.rig),
                    )
                },
                &rerank_on(search.resource),
            )
            .await;
        assert_eq!(not_a_group.end, CallEnd::NotInvoked);
        assert!(not_a_group.reject.is_none());

        let late = w
            .rag
            .run(
                &AttachedCall {
                    carried: &carried,
                    deadline: Instant::now(),
                    ..call_of(
                        &w.owner,
                        &request,
                        &guardrails,
                        &snapshot,
                        (w.v.w.group, &w.v.w.rig),
                    )
                },
                &rerank_on(group),
            )
            .await;
        assert!(
            matches!(late.end, CallEnd::NotInvoked | CallEnd::NoEvidence),
            "{:?}",
            late.end
        );
        assert!(
            late.reject.is_none(),
            "a rerank that fails never fails the query"
        );
        for run in [&not_a_group, &late] {
            let context = context_of(run);
            assert!(
                context.contains("fact one") && context.contains("fact two"),
                "{context}"
            );
            assert!(
                !context.contains("fact three"),
                "the unranked top 2 of the 3 chunks: {context}"
            );
        }
        assert_eq!(
            w.v.w.rig.stub_media.calls(),
            0,
            "no rerank reached a provider"
        );
        w.v.close().await;
    })
    .await;
}
