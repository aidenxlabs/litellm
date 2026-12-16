//! The semantic tool filter beyond `semantic_filter` (design §8.10.11, §8.18.8): each fail-open
//! path of one run (settings that cannot be read, an embedding group that does not resolve, an
//! embedding or index failure), the delegation of every other operation to the inner runtime, the
//! late-bound collaborators, the production embedder over the provider adapters of the pipeline
//! and the tool source over the real authorizer.
//!
//! D2 exception (same ruling as `semantic_filter`): the settings, tool source, test embedders and
//! index are typed drivers whose answers the test supplies, and the vectors are fixed by the test.
//! They imitate no provider; the embedding group, its deployment, the caller and the snapshot are
//! the real rig's, and the production embedder runs on the rig's typed embeddings stub.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, PoisonError};
use std::time::{Duration, Instant};

use futures_util::future::BoxFuture;
use http::HeaderName;
use litellm_app::auth::Principal;
use litellm_app::config::Snapshot;
use litellm_app::error::AppError;
use litellm_app::guardrails::binder::BoundGuardrails;
use litellm_app::inference::{
    AttachedCall, AttachedItem, AttachedPlan, AttachedRun, AttachedRuntime, NoAttached, Phase,
    PricedAs, RequestEdge,
};
use litellm_app::mcp::authz::{ManagementMode, McpAuthorizer, McpAuthzConfig};
use litellm_app::mcp::semantic_filter::{
    CatalogToolSource, EmbedFailure, Embedded, FilterSettings, Late, LogAlerts, McpToolSource,
    SemanticFilterAttached, ToolCandidate, ToolEmbedder, UnbookedEmbedder, last_user_query,
};
use litellm_app::mcp::settings::SettingsError;
use litellm_app::plugins::SettlementLog;
use litellm_domain::admission::models::ModelGroupKind;
use litellm_domain::billing::{AttachedRole, CallEnd, ChargePolicy, PartialReason, Slot};
use litellm_domain::controls::RequestControls;
use litellm_domain::cost::bound::UpperBound;
use litellm_domain::cost::version::{OverridesRevision, PriceVersion};
use litellm_domain::ids::{
    CatalogVersionId, DeploymentId, GuardrailId, McpServerId, ModelGroupId, OrgId,
};
use litellm_domain::mcp::exposure::ClientAllowlist;
use litellm_domain::mcp::permission::McpPermissionSet;
use litellm_domain::mcp::semantic::SemanticFilterSettings;
use litellm_domain::money::Money;
use litellm_domain::resource::ResourceRef;
use litellm_domain::router::UpstreamErrorClass;
use litellm_domain::usage::detail::UsageDetail;
use litellm_ports::mcp::{
    EmbeddingIndex, EmbeddingIndexError, McpPermissionRepo, PermissionRepoError, PermissionSubject,
};
use litellm_ports::provider::UpstreamError;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use ulid::Ulid;

use super::features_edges::{Catalog, authorizer, catalog_tool};
use super::semantic_filter::{
    EMBED_MODEL, Embedder, FixedSettings, LIMITS, MemoryIndex, PrefixedTools, SharedIndex,
    five_mcp_tools, settings, vector_of,
};
use crate::app::admission::e2e::Setup;
use crate::app::inference::rig::{Rig, STUB_EMBED, TOKENS_PER_INPUT, closed_base};
use crate::support::bounded;

/// The rig with a granted embedding group served by the embeddings stub, and its caller.
struct World {
    rig: Rig,
    group: ModelGroupId,
    deployment: DeploymentId,
    principal: Arc<Principal>,
}

async fn world(case: &str) -> World {
    let mut rig = Rig::open(case, Setup::default()).await;
    let group = rig
        .group("embedder", ModelGroupKind::Exact, Default::default())
        .await;
    let deployment = rig
        .deployment(group, STUB_EMBED, closed_base(), EMBED_MODEL)
        .await;
    rig.publish().await;
    let principal = rig.principal().await;
    World {
        rig,
        group,
        deployment,
        principal,
    }
}

/// What an attached call borrows, owned by the test.
struct Parts {
    principal: Arc<Principal>,
    group: ModelGroupId,
    request: Value,
    guardrails: BoundGuardrails,
    controls: RequestControls,
    edge: Option<RequestEdge>,
    cancel: CancellationToken,
    snapshot: Arc<Snapshot>,
}

impl Parts {
    fn call(&self) -> AttachedCall<'_> {
        AttachedCall {
            principal: self.principal.as_ref(),
            group: self.group,
            request: &self.request,
            guardrails: &self.guardrails,
            controls: &self.controls,
            edge: self.edge.as_ref(),
            cancel: &self.cancel,
            deadline: Instant::now() + Duration::from_secs(60),
            snapshot: self.snapshot.as_ref(),
            price: price(),
            priced_at: jiff::Timestamp::now(),
            max_output: 0,
            choices: 1,
            carried: &[],
        }
    }
}

impl World {
    fn parts(&self, request: Value, edge: Option<RequestEdge>) -> Parts {
        Parts {
            principal: Arc::clone(&self.principal),
            group: ModelGroupId::new(Ulid::new()),
            request,
            guardrails: BoundGuardrails::none(),
            controls: RequestControls::default(),
            edge,
            cancel: CancellationToken::new(),
            snapshot: self.rig.services().snapshot.load(),
        }
    }

    /// The tool filter operation of the plan, billed to the embedding group.
    fn item(&self) -> AttachedItem {
        item(
            AttachedRole::ToolFilterEmbedding,
            ResourceRef::ModelGroup(self.group),
        )
    }
}

fn price() -> PriceVersion {
    PriceVersion {
        catalog: CatalogVersionId::new(Ulid::nil()),
        overrides: OverridesRevision(0),
    }
}

fn item(role: AttachedRole, resource: ResourceRef) -> AttachedItem {
    AttachedItem {
        role,
        slot: Slot(1),
        resource,
        bound: UpperBound {
            amount: Money::ZERO,
            units: BTreeMap::new(),
            price_version: price(),
        },
        charge: ChargePolicy::Billable,
        phase: Phase::Pre,
    }
}

fn asking(tools: Vec<Value>, query: &str) -> Value {
    json!({ "model": "main", "messages": [{ "role": "user", "content": query }], "tools": tools })
}

fn embedder(w: &World, overflow: bool) -> Arc<Embedder> {
    Arc::new(Embedder {
        deployment: w.deployment,
        model: EMBED_MODEL,
        overflow,
        calls: Default::default(),
    })
}

/// The filter over the test's settings, the `mcp_*` tool source, `embedder` and `index`, with
/// the production alerts and nothing attached behind it.
fn mounted<I: EmbeddingIndex>(
    setting: Arc<dyn FilterSettings>,
    embedder: Arc<dyn ToolEmbedder>,
    index: I,
) -> SemanticFilterAttached<I> {
    SemanticFilterAttached::new(
        (
            Arc::new(NoAttached),
            setting,
            Arc::new(PrefixedTools),
            embedder,
            Arc::new(LogAlerts),
        ),
        index,
        LIMITS,
    )
}

fn fixed(setting: SemanticFilterSettings) -> Arc<dyn FilterSettings> {
    Arc::new(FixedSettings(setting))
}

fn memory() -> SharedIndex {
    SharedIndex(Arc::new(MemoryIndex::default()))
}

fn usage_requests(run: &AttachedRun) -> Option<u64> {
    match &run.detail {
        UsageDetail::Llm { usage, .. } => Some(usage.requests),
        _ => None,
    }
}

/// What a run sent on: its rewrite, how many response headers it added and how many embedding
/// calls it billed.
fn unfiltered(run: &AttachedRun) -> (Option<&Value>, usize, Option<u64>) {
    (
        run.rewrite.as_ref(),
        run.response_headers.len(),
        usage_requests(run),
    )
}

/// Settings that cannot be read.
struct UnreadableSettings;

impl FilterSettings for UnreadableSettings {
    fn effective(&self, _: OrgId) -> BoxFuture<'_, Result<SemanticFilterSettings, SettingsError>> {
        Box::pin(std::future::ready(Err(SettingsError::Unreadable)))
    }
}

/// Answers one vector per text, until the call numbered `short_from` (0-based), from which it
/// answers one vector too few.
struct ShortEmbedder {
    deployment: DeploymentId,
    short_from: usize,
    calls: AtomicUsize,
}

impl ToolEmbedder for ShortEmbedder {
    fn embed<'a>(
        &'a self,
        _: &'a AttachedCall<'a>,
        _: ModelGroupId,
        texts: Vec<String>,
    ) -> BoxFuture<'a, Result<Embedded, EmbedFailure>> {
        let call = self.calls.fetch_add(1, Ordering::SeqCst);
        let answered = if call >= self.short_from {
            texts.len().saturating_sub(1)
        } else {
            texts.len()
        };
        Box::pin(std::future::ready(Ok(Embedded {
            vectors: texts
                .iter()
                .take(answered)
                .map(|text| vector_of(text))
                .collect(),
            tokens: 3,
            deployment: self.deployment,
            priced_as: PricedAs {
                provider: STUB_EMBED.to_owned(),
                model: EMBED_MODEL.to_owned(),
                unit_prices: Default::default(),
            },
        })))
    }
}

/// An index whose reads, or whose writes, fail; a read that succeeds finds nothing.
struct BrokenIndex {
    reads_fail: bool,
}

impl EmbeddingIndex for BrokenIndex {
    async fn upsert(&self, _: &str, _: &[f32]) -> Result<(), EmbeddingIndexError> {
        if self.reads_fail {
            Ok(())
        } else {
            Err(EmbeddingIndexError::Unavailable)
        }
    }

    async fn top_k(
        &self,
        _: &[f32],
        _: usize,
        _: &str,
    ) -> Result<Vec<(String, f32)>, EmbeddingIndexError> {
        if self.reads_fail {
            Err(EmbeddingIndexError::Unavailable)
        } else {
            Ok(Vec::new())
        }
    }
}

/// A tool source that never finds a tool.
struct NoTools;

impl McpToolSource for NoTools {
    fn candidates<'a>(
        &'a self,
        _: &'a AttachedCall<'a>,
        _: &'a [Value],
    ) -> BoxFuture<'a, Vec<ToolCandidate>> {
        Box::pin(std::future::ready(Vec::new()))
    }
}

/// The runtime the filter is mounted in front of: it marks what it ran and settled.
struct Inner;

fn marked(resource: ResourceRef, mark: &str) -> AttachedRun {
    AttachedRun {
        response_headers: vec![("x-inner".to_owned(), mark.to_owned())],
        ..AttachedRun::not_invoked(resource)
    }
}

impl AttachedRuntime for Inner {
    fn plan<'a>(
        &'a self,
        _: &'a AttachedCall<'a>,
    ) -> BoxFuture<'a, Result<AttachedPlan, AppError>> {
        Box::pin(std::future::ready(Ok(AttachedPlan::default())))
    }

    fn run<'a>(
        &'a self,
        _: &'a AttachedCall<'a>,
        item: &'a AttachedItem,
    ) -> BoxFuture<'a, AttachedRun> {
        Box::pin(std::future::ready(marked(item.resource, "run")))
    }

    fn settle(&self, _: &AttachedCall<'_>, item: &AttachedItem, _: &SettlementLog) -> AttachedRun {
        marked(item.resource, "settle")
    }
}

/// A permission store that cannot be read.
struct UnreadablePermissions;

impl McpPermissionRepo for UnreadablePermissions {
    async fn subject_permissions(
        &self,
        _: &[PermissionSubject],
    ) -> Result<BTreeMap<PermissionSubject, McpPermissionSet>, PermissionRepoError> {
        Err(PermissionRepoError::Db(
            "the permission store is down".to_owned(),
        ))
    }
}

fn bare(name: &str) -> Value {
    json!({ "type": "function", "function": { "name": name, "parameters": { "type": "object" } } })
}

#[test]
fn last_user_query_is_none_for_a_body_or_content_of_another_shape() {
    assert_eq!(last_user_query(&json!({ "messages": 5 })), None);
    assert_eq!(
        last_user_query(&json!({ "input": { "role": "user" } })),
        None
    );
    assert_eq!(
        last_user_query(&json!({ "messages": [{ "role": "user", "content": 7 }] })),
        None,
        "a content that is neither text nor parts holds no query"
    );
    assert_eq!(
        last_user_query(&json!({ "messages": [
            { "role": "user", "content": "earlier" },
            { "role": "user", "content": { "text": "not a part list" } },
        ]}))
        .as_deref(),
        Some("earlier"),
        "the latest user message with a readable text is the query"
    );
}

#[tokio::test]
async fn a_tool_without_a_description_is_embedded_and_kept_by_its_name() {
    bounded(async {
        let w = world("sf_edges_bare_names").await;
        let recorder = embedder(&w, false);
        let filter = mounted(
            fixed(settings(true)),
            Arc::clone(&recorder) as Arc<dyn ToolEmbedder>,
            memory(),
        );
        let tools = vec![
            bare("mcp_weather_a"),
            bare("mcp_weather_b"),
            bare("mcp_calendar_a"),
            bare("mcp_mail_a"),
        ];
        let parts = w.parts(asking(tools, "weather today"), None);
        let run = filter.run(&parts.call(), &w.item()).await;
        assert_eq!(
            recorder.calls(),
            vec![
                vec!["weather today".to_owned()],
                vec![
                    "mcp_weather_a".to_owned(),
                    "mcp_weather_b".to_owned(),
                    "mcp_calendar_a".to_owned(),
                    "mcp_mail_a".to_owned(),
                ],
            ],
            "a tool with no description is embedded as its bare name"
        );
        assert_eq!(run.end, CallEnd::CompletedWithUsage);
        assert_eq!(
            run.response_headers,
            vec![
                ("x-litellm-semantic-filter".to_owned(), "4->2".to_owned()),
                (
                    "x-litellm-semantic-filter-tools".to_owned(),
                    "mcp_weather_a,mcp_weather_b".to_owned()
                ),
            ]
        );
        let sent: Vec<&str> = run
            .rewrite
            .as_ref()
            .and_then(|body| body["tools"].as_array())
            .map(|tools| {
                tools
                    .iter()
                    .filter_map(|tool| tool.pointer("/function/name").and_then(Value::as_str))
                    .collect()
            })
            .unwrap_or_default();
        assert_eq!(sent, vec!["mcp_weather_a", "mcp_weather_b"]);
        w.rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn a_run_that_keeps_every_mcp_tool_leaves_the_request_unchanged() {
    bounded(async {
        let w = world("sf_edges_keep_all").await;
        let wide = SemanticFilterSettings {
            top_k: 10,
            similarity_threshold: 0.0,
            ..settings(true)
        };
        let filter = mounted(fixed(wide), embedder(&w, false), memory());
        let parts = w.parts(asking(five_mcp_tools(), "weather today"), None);
        let run = filter.run(&parts.call(), &w.item()).await;
        assert_eq!(run.end, CallEnd::CompletedWithUsage);
        assert_eq!(
            run.rewrite, None,
            "nothing was left out, so nothing is rewritten"
        );
        assert_eq!(
            run.response_headers.first(),
            Some(&("x-litellm-semantic-filter".to_owned(), "5->5".to_owned()))
        );
        w.rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn a_run_whose_settings_or_resource_do_not_apply_is_not_invoked() {
    bounded(async {
        let w = world("sf_edges_not_invoked").await;
        let request = asking(five_mcp_tools(), "weather today");

        let recorder = embedder(&w, false);
        let unreadable = mounted(
            Arc::new(UnreadableSettings),
            Arc::clone(&recorder) as Arc<dyn ToolEmbedder>,
            memory(),
        );
        let parts = w.parts(request.clone(), None);
        assert_eq!(
            unreadable.run(&parts.call(), &w.item()).await,
            AttachedRun::not_invoked(ResourceRef::ModelGroup(w.group)),
            "settings that cannot be read leave the request unfiltered"
        );

        let elsewhere = SemanticFilterSettings {
            embedding_model_group: Some("no-such-embedding-group".to_owned()),
            ..settings(true)
        };
        let unresolved = mounted(
            fixed(elsewhere),
            Arc::clone(&recorder) as Arc<dyn ToolEmbedder>,
            memory(),
        );
        assert_eq!(
            unresolved.run(&parts.call(), &w.item()).await,
            AttachedRun::not_invoked(ResourceRef::ModelGroup(w.group)),
            "an embedding group that does not resolve leaves the request unfiltered"
        );

        let filter = mounted(
            fixed(settings(true)),
            Arc::clone(&recorder) as Arc<dyn ToolEmbedder>,
            memory(),
        );
        let guardrail = ResourceRef::Guardrail(GuardrailId::new(Ulid::new()));
        assert_eq!(
            filter
                .run(
                    &parts.call(),
                    &item(AttachedRole::ToolFilterEmbedding, guardrail)
                )
                .await,
            AttachedRun::not_invoked(guardrail),
            "an operation that is not billed to a model group is not the filter's"
        );
        assert!(recorder.calls().is_empty(), "nothing was embedded");
        w.rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn an_embedding_or_index_failure_sends_every_tool_and_bills_what_was_embedded() {
    bounded(async {
        let w = world("sf_edges_failures").await;
        let request = asking(five_mcp_tools(), "weather today");
        let parts = w.parts(request, None);
        let short = |short_from| {
            Arc::new(ShortEmbedder {
                deployment: w.deployment,
                short_from,
                calls: AtomicUsize::new(0),
            }) as Arc<dyn ToolEmbedder>
        };

        let query_short = mounted(fixed(settings(true)), short(0), memory());
        let run = query_short.run(&parts.call(), &w.item()).await;
        assert_eq!(run.end, CallEnd::CompletedWithUsage);
        assert_eq!(
            unfiltered(&run),
            (None, 0, Some(1)),
            "a query embedding without its vector is billed and the request is not narrowed"
        );

        let tools_short = mounted(fixed(settings(true)), short(1), memory());
        let run = tools_short.run(&parts.call(), &w.item()).await;
        assert_eq!(run.end, CallEnd::CompletedWithUsage);
        assert_eq!(
            unfiltered(&run),
            (None, 0, Some(2)),
            "a description embedding with a vector missing is billed, both calls of it"
        );

        let unreadable_index = mounted(
            fixed(settings(true)),
            embedder(&w, false),
            BrokenIndex { reads_fail: true },
        );
        let run = unreadable_index.run(&parts.call(), &w.item()).await;
        assert_eq!(run.end, CallEnd::CompletedWithUsage);
        assert_eq!(
            unfiltered(&run),
            (None, 0, Some(1)),
            "an index that cannot be read leaves the request unfiltered after the query"
        );

        let unwritable_index = mounted(
            fixed(settings(true)),
            embedder(&w, false),
            BrokenIndex { reads_fail: false },
        );
        let run = unwritable_index.run(&parts.call(), &w.item()).await;
        assert_eq!(
            run.response_headers,
            vec![
                ("x-litellm-semantic-filter".to_owned(), "5->2".to_owned()),
                (
                    "x-litellm-semantic-filter-tools".to_owned(),
                    "mcp_weather_a,mcp_weather_b".to_owned()
                ),
            ],
            "an index that cannot be written still ranks the vectors just embedded"
        );
        assert_eq!(usage_requests(&run), Some(2));

        let unset = mounted(
            fixed(settings(true)),
            Arc::new(Late::<dyn ToolEmbedder>::default()),
            memory(),
        );
        let run = unset.run(&parts.call(), &w.item()).await;
        assert_eq!(
            run.end,
            CallEnd::NoEvidence,
            "no embedding call answered, so there is no usage to bill and no proof of zero"
        );
        assert_eq!(run.rewrite, None);

        let overflowing = mounted(fixed(settings(true)), embedder(&w, true), memory());
        let run = overflowing.run(&parts.call(), &w.item()).await;
        assert_eq!(
            run.end,
            CallEnd::ErrorBeforeCommit {
                no_charge_declared: true
            },
            "an input over the embedding context is refused unbilled, with the logged alert"
        );
        assert_eq!(run.rewrite, None);
        w.rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn the_filter_hands_every_other_operation_and_every_settlement_to_the_inner_runtime() {
    bounded(async {
        let w = world("sf_edges_inner").await;
        let filter = SemanticFilterAttached::new(
            (
                Arc::new(Inner),
                fixed(settings(true)),
                Arc::new(PrefixedTools),
                embedder(&w, false) as Arc<dyn ToolEmbedder>,
                Arc::new(LogAlerts),
            ),
            memory(),
            LIMITS,
        );
        let parts = w.parts(asking(five_mcp_tools(), "weather today"), None);
        let call = parts.call();
        let guardrail = ResourceRef::Guardrail(GuardrailId::new(Ulid::new()));
        let pre = item(AttachedRole::GuardrailPre, guardrail);
        assert_eq!(filter.run(&call, &pre).await, marked(guardrail, "run"));
        let log = SettlementLog::default();
        assert_eq!(
            filter.settle(&call, &pre, &log),
            marked(guardrail, "settle")
        );
        assert_eq!(
            filter.settle(&call, &w.item(), &log),
            AttachedRun::not_invoked(ResourceRef::ModelGroup(w.group)),
            "the filter runs before the call and has nothing to settle after it"
        );
        w.rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn late_collaborators_answer_nothing_until_set_and_keep_the_first_value() {
    bounded(async {
        let w = world("sf_edges_late").await;
        let tools = five_mcp_tools();
        let parts = w.parts(asking(tools.clone(), "weather today"), None);
        let call = parts.call();

        let source = Late::<dyn McpToolSource>::default();
        assert!(
            source.candidates(&call, &tools).await.is_empty(),
            "an unset source finds no MCP tool"
        );
        source.set(Arc::new(PrefixedTools));
        source.set(Arc::new(NoTools));
        let names: Vec<String> = source
            .candidates(&call, &tools)
            .await
            .into_iter()
            .map(|candidate| candidate.name)
            .collect();
        assert_eq!(
            names,
            vec![
                "mcp_weather_a",
                "mcp_weather_b",
                "mcp_weather_c",
                "mcp_calendar_a",
                "mcp_mail_a"
            ],
            "the first value set stays, a second set is refused"
        );

        let late = Late::<dyn ToolEmbedder>::default();
        assert_eq!(
            late.embed(&call, w.group, vec!["weather".to_owned()]).await,
            Err(EmbedFailure::Unavailable)
        );
        late.set(embedder(&w, false));
        let embedded = late.embed(&call, w.group, vec!["weather".to_owned()]).await;
        assert_eq!(
            embedded.map(|answer| answer.vectors),
            Ok(vec![vector_of("weather")])
        );
        w.rig.close().await;
    })
    .await;
}

fn failure(class: UpstreamErrorClass, status: u16) -> UpstreamError {
    UpstreamError {
        class,
        status: Some(status),
        provider_code: None,
        retry_after: None,
        sent: true,
    }
}

#[tokio::test]
async fn the_unbooked_embedder_embeds_on_the_routed_deployment_and_reads_an_overflow() {
    bounded(async {
        let w = world("sf_edges_unbooked").await;
        let production = UnbookedEmbedder::new(w.rig.services());
        let parts = w.parts(asking(Vec::new(), "q"), None);
        let call = parts.call();
        assert_eq!(
            production
                .embed(&call, w.group, vec!["1".to_owned(), "2".to_owned()])
                .await,
            Ok(Embedded {
                vectors: vec![vec![1.0], vec![2.0]],
                tokens: 2 * TOKENS_PER_INPUT,
                deployment: w.deployment,
                priced_as: PricedAs {
                    provider: STUB_EMBED.to_owned(),
                    model: EMBED_MODEL.to_owned(),
                    unit_prices: Default::default(),
                },
            }),
            "the vectors, the tokens and the deployment that served them"
        );

        *w.rig
            .stub_embed
            .fail_on
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some((
            "overflowing".to_owned(),
            failure(UpstreamErrorClass::ContextWindow, 400),
        ));
        assert_eq!(
            production
                .embed(&call, w.group, vec!["overflowing".to_owned()])
                .await,
            Err(EmbedFailure::ContextOverflow),
            "an upstream context window error is an overflow"
        );

        *w.rig
            .stub_embed
            .fail_on
            .lock()
            .unwrap_or_else(PoisonError::into_inner) =
            Some(("down".to_owned(), failure(UpstreamErrorClass::Server, 500)));
        assert_eq!(
            production
                .embed(&call, w.group, vec!["down".to_owned()])
                .await,
            Err(EmbedFailure::Unanswered {
                deployment: w.deployment,
                priced_as: PricedAs {
                    provider: STUB_EMBED.to_owned(),
                    model: EMBED_MODEL.to_owned(),
                    unit_prices: Default::default(),
                },
                tokens: 4,
            }),
            "a 5xx before any answer is billed on the bytes sent (user ruling 254)"
        );

        *w.rig
            .stub_embed
            .fail_on
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some((
            "unreadable".to_owned(),
            UpstreamError {
                status: None,
                ..failure(UpstreamErrorClass::Server, 500)
            },
        ));
        assert_eq!(
            production
                .embed(&call, w.group, vec!["unreadable".to_owned()])
                .await,
            Err(EmbedFailure::Unavailable),
            "any other failure makes the embedding unavailable"
        );
        w.rig.close().await;
    })
    .await;
}

/// User ruling 254: a filter whose query embedding failed with a 5xx before any answer sends
/// every tool and settles partial on the bytes it sent, priced as the deployment it went to;
/// a filter whose query was answered and whose later call failed bills what was answered as
/// before.
#[tokio::test]
async fn a_query_embedding_that_failed_before_answering_settles_on_the_bytes_sent() {
    bounded(async {
        let w = world("sf_edges_unanswered").await;
        let query = "weather today";
        let parts = w.parts(asking(five_mcp_tools(), query), None);
        let filter = mounted(
            fixed(settings(true)),
            Arc::new(UnbookedEmbedder::new(w.rig.services())),
            memory(),
        );
        *w.rig
            .stub_embed
            .fail_on
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some((
            query.to_owned(),
            failure(UpstreamErrorClass::Overloaded, 503),
        ));
        let run = filter.run(&parts.call(), &w.item()).await;
        assert_eq!(
            run.end,
            CallEnd::Partial {
                reason: PartialReason::UpstreamFailedBeforeAnswer
            }
        );
        assert_eq!(run.rewrite, None, "every tool is sent");
        match &run.detail {
            UsageDetail::Llm {
                deployment, usage, ..
            } => {
                assert_eq!(*deployment, w.deployment);
                assert_eq!(usage.input_uncached, query.len() as u64);
                assert_eq!(usage.requests, 1);
            }
            other => panic!("not a model call: {other:?}"),
        }
        assert_eq!(
            run.priced_as.as_ref().map(|priced| priced.model.as_str()),
            Some(EMBED_MODEL)
        );

        let answered_first = mounted(
            fixed(settings(true)),
            Arc::new(ShortEmbedder {
                deployment: w.deployment,
                short_from: 1,
                calls: AtomicUsize::new(0),
            }),
            memory(),
        );
        let run = answered_first.run(&parts.call(), &w.item()).await;
        assert_eq!(run.end, CallEnd::CompletedWithUsage);
        w.rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn the_catalog_tool_source_needs_the_request_edge_the_callers_access_and_the_catalog() {
    bounded(async {
        let w = world("sf_edges_catalog_source").await;
        let handle = w.rig.services().snapshot.clone();
        let server = McpServerId::new(Ulid::new());
        let catalog = Arc::new(Catalog {
            tools: vec![catalog_tool(server, "lookup", "find a record")],
            down: AtomicBool::new(false),
        });
        let source = CatalogToolSource::new(Arc::clone(&catalog), authorizer(handle.clone()));
        let tools = vec![bare("native_clock"), bare("lookup")];
        let edge = RequestEdge {
            ctx: litellm_app::auth::RequestContext {
                peer: [203, 0, 113, 9].into(),
                client_ip: [203, 0, 113, 9].into(),
                method: "POST".to_owned(),
                route: "/v1/chat/completions".to_owned(),
                trusted_peer: false,
                identity_headers: BTreeMap::new(),
                webhook_headers: BTreeMap::new(),
            },
            headers: vec![
                ("x-request-tag".to_owned(), "edge".to_owned()),
                ("not a header name".to_owned(), "dropped".to_owned()),
                ("x-bad-value".to_owned(), "line\nbreak".to_owned()),
            ],
        };

        let without_edge = w.parts(asking(tools.clone(), "find it"), None);
        assert!(
            source
                .candidates(&without_edge.call(), &tools)
                .await
                .is_empty(),
            "a call with no client behind it has no MCP tools"
        );

        let with_edge = w.parts(asking(tools.clone(), "find it"), Some(edge.clone()));
        assert_eq!(
            source.candidates(&with_edge.call(), &tools).await,
            vec![ToolCandidate {
                index: 1,
                name: "lookup".to_owned(),
                description: "find a record".to_owned(),
            }],
            "headers that are not valid are left out, the request is still read"
        );

        catalog.down.store(true, Ordering::SeqCst);
        assert!(
            source
                .candidates(&with_edge.call(), &tools)
                .await
                .is_empty(),
            "a catalog that cannot list its tools finds none"
        );
        catalog.down.store(false, Ordering::SeqCst);

        let denied = CatalogToolSource::new(
            Arc::clone(&catalog),
            Arc::new(McpAuthorizer::new(
                handle,
                UnreadablePermissions,
                McpAuthzConfig {
                    internal_cidrs: Vec::new(),
                    allowlist: ClientAllowlist::default(),
                    client_header: HeaderName::from_static("x-mcp-client-id"),
                    management_mode: ManagementMode::Restricted,
                },
            )),
        );
        assert!(
            denied
                .candidates(&with_edge.call(), &tools)
                .await
                .is_empty(),
            "an access that cannot be computed reaches no tool"
        );
        w.rig.close().await;
    })
    .await;
}
