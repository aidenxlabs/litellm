//! Router-level context compaction refusing to rewrite a request (design §8.24.3, §8.23.10 (2)):
//! a history with no closed older part, a latest request that alone fills the budget, and a summary
//! that does not bring the request under it. The compactor model is the vendor boundary; the
//! counting is the real o200k tokenizer and the compactor is chosen from the real catalog.

use std::sync::{Arc, Mutex, PoisonError};

use futures_util::future::BoxFuture;
use litellm_app::router::smart::complexity::classifier::{
    ClassifierCaller, ClassifierReply, ClassifierRequest, Classifiers, SummaryReply, SummaryRequest,
};
use litellm_app::router::smart::complexity::compaction::{Placement, compacted_body};
use litellm_app::router::smart::complexity::facts::RouteEnv;
use litellm_app::subcall::{SubCallError, SubCallParent};
use litellm_domain::smart_routing::profile::ContextCompactionCfg;
use litellm_ports::provider::Protocol;
use serde_json::{Value, json};

use super::world::{Breakers, Case, complexity, o200k, started};
use crate::app::router::fixture::{Fx, World};
use crate::support::{bounded, capture_logs, capture_traces};

/// A model the catalog declares able to compact natively.
const CATALOG: &str = r#"{
    "claude-compactor": {"litellm_provider": "anthropic", "mode": "chat",
                         "max_input_tokens": 200000, "max_output_tokens": 8192,
                         "supports_anthropic_compaction": true,
                         "input_cost_per_token": 0.000003, "output_cost_per_token": 0.000015}
}"#;

/// A native compaction provider that answers every summary request with `summary` and keeps what
/// it was asked. It answers no chat completion.
struct Compactor {
    summary: String,
    asked: Mutex<Vec<SummaryRequest>>,
}

impl Compactor {
    fn asked(&self) -> Vec<SummaryRequest> {
        self.asked
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

impl ClassifierCaller for Compactor {
    fn call<'a>(
        &'a self,
        _: &'a SubCallParent,
        _: &'a ClassifierRequest,
    ) -> BoxFuture<'a, Result<ClassifierReply, SubCallError>> {
        Box::pin(std::future::ready(Err(SubCallError::Internal(
            "chat_unsupported",
        ))))
    }

    fn summarize<'a>(
        &'a self,
        _: &'a SubCallParent,
        request: &'a SummaryRequest,
    ) -> BoxFuture<'a, Result<SummaryReply, SubCallError>> {
        self.asked
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(request.clone());
        let response = json!({
            "stop_reason": "compaction",
            "content": [{ "type": "compaction", "signature": "sig", "content": self.summary }]
        });
        Box::pin(std::future::ready(Ok(SummaryReply {
            response,
            cost: None,
        })))
    }
}

/// About 3000 o200k tokens.
fn long_text() -> String {
    "word ".repeat(3000)
}

struct Compacting {
    case: Case,
    env: RouteEnv,
    _fx: Fx,
    compactor: Arc<Compactor>,
    classifiers: Classifiers,
    cfg: ContextCompactionCfg,
}

/// A Messages request with `body` placed on a group of a 2000-token window that may write 100
/// tokens (an input budget of 1700), with `compactor` the only group able to compact natively.
async fn compacting(case_name: &str, body: Value, summary: String) -> Compacting {
    let mut world = World::new();
    world.catalog = Some(CATALOG.as_bytes().to_vec());
    let group = world.group("compactor", Default::default());
    world.deployment_with(group, "anthropic", |row| {
        row.upstream_model = "claude-compactor".to_owned();
    });
    let config = complexity(json!({"tiers": {
        "SIMPLE": "compactor", "MEDIUM": "compactor", "COMPLEX": "compactor",
        "REASONING": "compactor"
    }}));
    let mut case = Case::open(&world, config, None, body).await;
    case.protocol = Protocol::Messages;
    let (env, fx) = started(world, case_name, o200k()).await;
    let compactor = Arc::new(Compactor {
        summary,
        asked: Mutex::new(Vec::new()),
    });
    let classifiers = Classifiers::new(Arc::<Compactor>::clone(&compactor), Breakers::closed());
    Compacting {
        case,
        env,
        _fx: fx,
        compactor,
        classifiers,
        cfg: serde_json::from_value(json!({ "max_tokens": 512 })).unwrap(),
    }
}

impl Compacting {
    async fn compacted(&self) -> Option<Value> {
        let candidates = ["nobody".to_owned(), "compactor".to_owned()];
        let placement = Placement {
            window: Some(2000),
            output: Some(100),
            candidates: &candidates,
        };
        compacted_body(
            &self.case.cx(),
            Some(&self.env),
            &self.classifiers,
            &self.cfg,
            &placement,
        )
        .await
    }
}

#[tokio::test]
async fn a_history_without_a_closed_older_part_is_refused_and_logged() {
    bounded(async {
        let (logs, _guard) = capture_logs();
        let body = json!({ "model": "auto", "max_tokens": 100,
                           "messages": [{ "role": "user", "content": long_text() }] });
        let world = compacting("complexity_compaction_refused", body, "gist".to_owned()).await;

        assert_eq!(world.compacted().await, None);
        assert!(world.compactor.asked().is_empty());
        let text = logs.text();
        assert!(text.contains("compaction_refused"), "{text}");
    })
    .await;
}

#[tokio::test]
async fn a_latest_request_that_alone_fills_the_budget_leaves_no_room_to_compact() {
    bounded(async {
        let (logs, _guard) = capture_logs();
        let body = json!({ "model": "auto", "max_tokens": 100, "messages": [
            { "role": "user", "content": "an earlier question" },
            { "role": "assistant", "content": "an earlier answer" },
            { "role": "user", "content": long_text() }
        ] });
        let world = compacting("complexity_compaction_no_room", body, "gist".to_owned()).await;

        assert_eq!(world.compacted().await, None);
        assert!(world.compactor.asked().is_empty());
        let text = logs.text();
        assert!(text.contains("compaction_no_room"), "{text}");
    })
    .await;
}

#[tokio::test]
async fn a_summary_that_leaves_the_request_over_budget_is_not_used() {
    bounded(async {
        let (logs, _guard) = capture_logs();
        let body = json!({ "model": "auto", "max_tokens": 100,
            "system": "answer briefly",
            "tools": [{ "name": "read_file", "input_schema": { "type": "object" } }],
            "messages": [
                { "role": "user", "content": long_text() },
                { "role": "assistant", "content": "noted" },
                { "role": "user", "content": "and now?" }
            ] });
        let world = compacting(
            "complexity_compaction_over_budget",
            body,
            "word ".repeat(4000),
        )
        .await;

        assert_eq!(world.compacted().await, None);
        let asked = world.compactor.asked();
        assert_eq!(asked.len(), 1);
        assert_eq!(
            asked[0].group, "compactor",
            "a candidate the caller cannot use is passed over"
        );
        assert_eq!(asked[0].body["system"], "answer briefly");
        assert_eq!(asked[0].body["tools"][0]["name"], "read_file");
        let text = logs.text();
        assert!(text.contains("compaction_still_over_budget"), "{text}");
    })
    .await;
}

/// Design §8.24.3: the summary is conversation content, so neither a compaction that is used nor
/// one that is discarded ever writes its text to a log line or a span field.
#[tokio::test]
async fn summary_text_is_never_logged() {
    bounded(async {
        const MARKER: &str = "zq7-summary-text-marker";
        let (logs, _guard) = capture_traces();
        let history = || {
            json!({ "model": "auto", "max_tokens": 100, "messages": [
                { "role": "user", "content": long_text() },
                { "role": "assistant", "content": "noted" },
                { "role": "user", "content": "and now?" }
            ] })
        };

        let used = compacting(
            "complexity_compaction_summary_used",
            history(),
            format!("{MARKER} the user pasted a long text"),
        )
        .await;
        let body = used.compacted().await.expect("the history is compacted");
        assert!(
            body["messages"].to_string().contains(MARKER),
            "the summary replaces the older history: {body}"
        );

        let discarded = compacting(
            "complexity_compaction_summary_discarded",
            history(),
            format!("{MARKER} {}", "word ".repeat(4000)),
        )
        .await;
        assert_eq!(discarded.compacted().await, None);
        assert_eq!(discarded.compactor.asked().len(), 1);

        let text = logs.text();
        assert!(
            text.contains("compaction_still_over_budget"),
            "the discarded summary was logged about: {text}"
        );
        assert!(
            !text.contains(MARKER),
            "the summary text was logged: {text}"
        );
    })
    .await;
}
