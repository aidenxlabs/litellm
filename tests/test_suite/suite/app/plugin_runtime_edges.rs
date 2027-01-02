//! What the built-in plugins ask of the call they run in, at the edges: the execution scope and
//! the scoring embedder of the hook that is running and refusals outside it, the web search of the
//! running caller and how each search error reads to the plugin, and the late bound collaborators
//! before and after they are bound.
//!
//! D2 exception: the embedder, the rerun model, the searcher, the search calls and the skill source
//! are typed stand-ins that record what they are asked.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use futures_util::future::BoxFuture;
use litellm_app::admission::{AdmissionFailure, RateLimitRejection};
use litellm_app::auth::Principal;
use litellm_app::error::AppError;
use litellm_app::inference::CallScope;
use litellm_app::inference::search::{SearchCalls, SearchReply, SearchRequest, ToolListing};
use litellm_app::platform::compression::{EmbedFailure, ScoreEmbedder};
use litellm_app::platform::skills::{SkillBundle, SkillSource, SkillSourceError};
use litellm_app::plugins::rerun::{RerunFailure, RerunModel};
use litellm_app::plugins::runtime::{Late, ScopedEmbedder, ScopedExecutionScopes, ScopedWebSearch};
use litellm_app::router::smart::Embedder;
use litellm_app::sandbox::code_exec::{ExecutionScopes, MeterFailure};
use litellm_app::sandbox::interception::{WebSearchCall, WebSearchFailure, WebSearcher};
use litellm_app::subcall::{EmbedReply, SubCallError, SubCallParent};
use litellm_domain::admission::headers::RateLimitHeaders;
use litellm_domain::billing::{Slot, UsageOrigin};
use litellm_domain::cost::bound::Unboundable;
use litellm_domain::ids::{ApiKeyId, RequestId, SandboxProfileId};
use litellm_domain::limits::{LimitScope, ScopeKind};
use litellm_domain::mcp::permission::TriState;
use litellm_domain::router::UpstreamErrorClass;
use litellm_ports::limits::LimitKind;
use litellm_ports::plugin::{CallContextView, PrincipalSummary};
use litellm_ports::provider::{Protocol, UpstreamError};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use ulid::Ulid;

use crate::app::mcp::features::mcp_principal;

fn principal() -> Arc<Principal> {
    mcp_principal(TriState::On).principal
}

fn view_of(principal: &Principal) -> CallContextView {
    CallContextView {
        protocol: Protocol::Messages,
        providers: Vec::new(),
        principal: PrincipalSummary {
            key_id: principal.key.unwrap_or_else(|| ApiKeyId::new(Ulid::nil())),
            team_id: Some(principal.team),
            org_id: Some(principal.org),
        },
        group: "claude".to_owned(),
        model: "claude".to_owned(),
        tags: Vec::new(),
        request: json!({}),
    }
}

fn scope_for(principal: &Arc<Principal>) -> (CallScope, RequestId) {
    let request = RequestId::from_ulid(Ulid::new());
    (
        CallScope::new(Arc::clone(principal), request, CancellationToken::new()),
        request,
    )
}

/// What one embedding call was asked: the origin, the parent request, the model and the texts.
type Asked = (UsageOrigin, Option<RequestId>, String, Vec<String>);

#[derive(Default)]
struct Embed(Mutex<Vec<Asked>>);

impl Embedder for Embed {
    fn embed<'a>(
        &'a self,
        parent: &'a SubCallParent,
        model: &'a str,
        texts: Vec<String>,
        _: Duration,
    ) -> BoxFuture<'a, Result<EmbedReply, SubCallError>> {
        Box::pin(async move {
            let vectors = texts.iter().map(|text| vec![text.len() as f32]).collect();
            self.0.lock().unwrap_or_else(PoisonError::into_inner).push((
                parent.origin,
                parent.request_id,
                model.to_owned(),
                texts,
            ));
            Ok(EmbedReply {
                vectors,
                tokens_in: 1,
            })
        })
    }
}

#[tokio::test]
async fn an_execution_scope_is_the_running_call_and_nothing_outside_it() {
    let mine = principal();
    let profile = SandboxProfileId::new(Ulid::new());
    let scopes = ScopedExecutionScopes::new(profile);
    let own = view_of(&mine);
    assert_eq!(
        scopes.scope(&own).await.err(),
        Some(MeterFailure::Unavailable),
        "outside a hook there is no call to bill"
    );
    let foreign = view_of(&principal());
    let (scope, request) = scope_for(&mine);
    scope
        .run(async {
            let found = scopes.scope(&own).await.unwrap();
            assert_eq!(found.request, request);
            assert_eq!(found.profile, profile);
            assert!(found.scope.budgets.is_empty(), "no policy, no budget");
            assert_eq!(
                scopes.scope(&foreign).await.err(),
                Some(MeterFailure::Unavailable),
                "another caller's context is not this call"
            );
        })
        .await;
}

#[tokio::test]
async fn an_execution_scope_of_a_blocked_principal_is_unavailable() {
    let mut blocked = (*principal()).clone();
    blocked.facts.team.blocked = true;
    let blocked = Arc::new(blocked);
    let scopes = ScopedExecutionScopes::new(SandboxProfileId::new(Ulid::new()));
    let own = view_of(&blocked);
    let (scope, _) = scope_for(&blocked);
    let outcome = scope.run(scopes.scope(&own)).await;
    assert_eq!(outcome.err(), Some(MeterFailure::Unavailable));
}

#[tokio::test]
async fn the_scoring_embedder_books_a_compaction_call_under_the_running_request() {
    let mine = principal();
    let embedder = Arc::new(Embed::default());
    let scorer = ScopedEmbedder::new(
        Arc::clone(&embedder),
        "embed-small".to_owned(),
        Duration::from_secs(5),
    );
    let own = view_of(&mine);
    assert_eq!(
        scorer.embed(&own, vec!["outside".to_owned()]).await,
        Err(EmbedFailure::Failed)
    );
    let (scope, request) = scope_for(&mine);
    let vectors = scope
        .run(scorer.embed(&own, vec!["ab".to_owned(), "abcd".to_owned()]))
        .await
        .unwrap();
    assert_eq!(vectors, vec![vec![2.0], vec![4.0]]);
    let asked = embedder.0.lock().unwrap().clone();
    assert_eq!(
        asked,
        vec![(
            UsageOrigin::Compaction,
            Some(request),
            "embed-small".to_owned(),
            vec!["ab".to_owned(), "abcd".to_owned()],
        )],
        "the call outside the hook never reached the embedder"
    );
}

struct Failing;

impl Embedder for Failing {
    fn embed<'a>(
        &'a self,
        _: &'a SubCallParent,
        _: &'a str,
        _: Vec<String>,
        _: Duration,
    ) -> BoxFuture<'a, Result<EmbedReply, SubCallError>> {
        Box::pin(async { Err(SubCallError::Timeout) })
    }
}

#[tokio::test]
async fn a_failed_scoring_embedding_is_a_failure_of_the_scorer() {
    let mine = principal();
    let scorer = ScopedEmbedder::new(
        Arc::new(Failing),
        "embed".to_owned(),
        Duration::from_secs(1),
    );
    let own = view_of(&mine);
    let (scope, _) = scope_for(&mine);
    let outcome = scope.run(scorer.embed(&own, vec!["x".to_owned()])).await;
    assert_eq!(outcome, Err(EmbedFailure::Failed));
}

struct Answer(Value);

impl RerunModel for Answer {
    fn rerun<'a>(
        &'a self,
        _ctx: &'a CallContextView,
        request: Value,
        part_index: u32,
    ) -> BoxFuture<'a, Result<Value, RerunFailure>> {
        let answer = json!({ "answer": self.0, "part": part_index, "asked": request });
        Box::pin(async move { Ok(answer) })
    }
}

#[tokio::test]
async fn a_late_rerun_model_refuses_until_bound_and_keeps_its_first_binding() {
    let late: Late<dyn RerunModel> = Late::default();
    let ctx = view_of(&principal());
    assert_eq!(
        late.rerun(&ctx, json!({}), 1).await,
        Err(RerunFailure::Failed)
    );
    let shared = late.clone();
    late.bind(Arc::new(Answer(json!("first"))));
    shared.bind(Arc::new(Answer(json!("second"))));
    assert_eq!(
        shared.rerun(&ctx, json!({ "q": 1 }), 2).await,
        Ok(json!({ "answer": "first", "part": 2, "asked": { "q": 1 } })),
        "a clone shares the binding and a second binding is ignored"
    );
}

#[tokio::test]
async fn a_late_embedder_is_not_ready_until_bound() {
    let late: Late<dyn Embedder> = Late::default();
    let parent = SubCallParent {
        principal: principal(),
        request_id: None,
        origin: UsageOrigin::User,
        cancel: CancellationToken::new(),
        deadline: Instant::now() + Duration::from_secs(5),
    };
    let unbound = late
        .embed(
            &parent,
            "embed",
            vec!["x".to_owned()],
            Duration::from_secs(1),
        )
        .await;
    assert!(matches!(unbound, Err(SubCallError::Internal("not_ready"))));
    let embedder = Arc::new(Embed::default());
    late.bind(embedder.clone());
    let reply = late
        .embed(
            &parent,
            "embed",
            vec!["abc".to_owned()],
            Duration::from_secs(1),
        )
        .await
        .unwrap();
    assert_eq!(reply.vectors, vec![vec![3.0]]);
    assert_eq!(embedder.0.lock().unwrap().len(), 1);
}

struct OneSkill;

impl SkillSource for OneSkill {
    fn load<'a>(
        &'a self,
        _who: &'a PrincipalSummary,
        id: &'a str,
    ) -> BoxFuture<'a, Result<Option<SkillBundle>, SkillSourceError>> {
        Box::pin(async move {
            Ok(Some(SkillBundle {
                id: id.to_owned(),
                title: "Plotter".to_owned(),
                description: None,
                content: None,
                files: Vec::new(),
            }))
        })
    }
}

#[tokio::test]
async fn a_late_skill_source_is_unavailable_until_bound() {
    let late: Late<dyn SkillSource> = Late::default();
    let who = view_of(&principal()).principal;
    assert_eq!(
        late.load(&who, "litellm_skill_x").await,
        Err(SkillSourceError::Unavailable)
    );
    late.bind(Arc::new(OneSkill));
    let loaded = late.load(&who, "litellm_skill_x").await.unwrap().unwrap();
    assert_eq!(loaded.id, "litellm_skill_x");
}

/// What one search was asked: the tool, the request, the part and the slot.
type SearchAsked = (Option<String>, RequestId, u32, u16);

/// Fails each search with the next scripted error, then answers one result; records every search.
#[derive(Default)]
struct Calls {
    errors: Mutex<VecDeque<AppError>>,
    asked: Mutex<Vec<SearchAsked>>,
}

impl SearchCalls for Calls {
    async fn search(&self, _: &Principal, request: SearchRequest) -> Result<SearchReply, AppError> {
        self.asked
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((
                request.name,
                request.request_id,
                request.part_index,
                request.slot.0,
            ));
        if let Some(error) = self
            .errors
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pop_front()
        {
            return Err(error);
        }
        Ok(SearchReply {
            ratelimit: None,
            response: serde_json::from_str(
                r#"{"id": "s-1", "results": [{"title": "LiteLLM", "url": "https://litellm.ai"}]}"#,
            )
            .unwrap(),
        })
    }

    async fn tools(&self, _: &Principal) -> Result<Vec<ToolListing>, AppError> {
        Ok(Vec::new())
    }
}

fn web_search(slot: u16) -> WebSearchCall<'static> {
    WebSearchCall {
        tool: "web",
        query: "what is litellm",
        part: 1,
        slot: Slot(slot),
    }
}

/// User ruling 262: a search refused for who the caller is fails the call as not allowed, one its
/// budget or the catalog cannot hold as budget denied or unpriced, and the failures the model is
/// told (rate limit, refused query, provider failure) and a cancellation keep their own reading;
/// anything else is unavailable. A reply is the provider's results.
#[tokio::test]
async fn every_search_error_reads_as_its_web_search_failure_and_a_reply_as_its_results() {
    let mine = principal();
    let own = view_of(&mine);
    let key = LimitScope::owner(ScopeKind::Key, "key-1");
    let cases = [
        (AppError::NotFound, WebSearchFailure::NotAllowed),
        (
            AppError::Admission(AdmissionFailure::Blocked(key.clone())),
            WebSearchFailure::NotAllowed,
        ),
        (
            AppError::Admission(AdmissionFailure::Expired(key.clone())),
            WebSearchFailure::NotAllowed,
        ),
        (
            AppError::Admission(AdmissionFailure::Forbidden),
            WebSearchFailure::NotAllowed,
        ),
        (
            AppError::Admission(AdmissionFailure::BudgetExceeded { scope: key.clone() }),
            WebSearchFailure::BudgetDenied,
        ),
        (
            AppError::Admission(AdmissionFailure::Unboundable(Unboundable {
                unit: "search_queries",
                reason: "price_missing",
            })),
            WebSearchFailure::Unpriced,
        ),
        (
            AppError::Admission(AdmissionFailure::RateLimited(Box::new(
                RateLimitRejection {
                    scope: key.clone(),
                    kind: LimitKind::Requests,
                    retry_after: None,
                    reset_at: None,
                    limit_is_zero: false,
                    headers: RateLimitHeaders::default(),
                    message: "rate limited".to_owned(),
                },
            ))),
            WebSearchFailure::RateLimited,
        ),
        (
            AppError::InvalidRequest {
                reason: "the query is empty".to_owned(),
            },
            WebSearchFailure::Invalid,
        ),
        (
            AppError::Upstream(UpstreamError {
                class: UpstreamErrorClass::Server,
                status: Some(502),
                provider_code: None,
                retry_after: None,
                sent: true,
            }),
            WebSearchFailure::Upstream,
        ),
        (AppError::Cancelled, WebSearchFailure::Cancelled),
        (
            AppError::Internal("search is unavailable"),
            WebSearchFailure::Unavailable,
        ),
    ];
    let calls = Arc::new(Calls::default());
    let mut expected = Vec::new();
    for (error, failure) in cases {
        calls
            .errors
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push_back(error);
        expected.push(Err(failure));
    }
    expected.push(Ok(
        json!([{"title": "LiteLLM", "url": "https://litellm.ai"}]),
    ));
    let searcher = ScopedWebSearch::new(Arc::clone(&calls));
    let (scope, request) = scope_for(&mine);
    let slots: Vec<u16> = (2..).take(expected.len()).collect();
    let outcomes = scope
        .run(async {
            let mut outcomes = Vec::new();
            for slot in &slots {
                outcomes.push(searcher.search(&own, web_search(*slot)).await);
            }
            outcomes
        })
        .await;
    assert_eq!(outcomes, expected);
    let asked = calls
        .asked
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    assert_eq!(
        asked,
        slots
            .iter()
            .map(|slot| (Some("web".to_owned()), request, 1, *slot))
            .collect::<Vec<_>>(),
        "every search is the configured tool's, under the running request, as the part and slot given"
    );
}

/// Answers a search with the query it was asked.
struct Echo;

impl WebSearcher for Echo {
    fn search<'a>(
        &'a self,
        _ctx: &'a CallContextView,
        call: WebSearchCall<'a>,
    ) -> BoxFuture<'a, Result<Value, WebSearchFailure>> {
        let answer = json!([{ "query": call.query, "slot": call.slot.0 }]);
        Box::pin(std::future::ready(Ok(answer)))
    }
}

#[tokio::test]
async fn a_late_searcher_is_unavailable_until_bound() {
    let late: Late<dyn WebSearcher> = Late::default();
    let ctx = view_of(&principal());
    assert_eq!(
        late.search(&ctx, web_search(2)).await,
        Err(WebSearchFailure::Unavailable),
        "a search before the services exist is never run unbilled"
    );
    late.bind(Arc::new(Echo));
    assert_eq!(
        late.search(&ctx, web_search(3)).await,
        Ok(json!([{ "query": "what is litellm", "slot": 3 }]))
    );
}
