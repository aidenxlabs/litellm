//! The world of the complexity router's direct tests: groups published through the router
//! fixture's real reloader, the fixture's caller, the request context a strategy reads, and the
//! vendor boundary of the classifier calls (a scripted classifier model and a breaker store that
//! keeps what it is asked).

use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use futures_util::future::BoxFuture;
use litellm_app::auth::Principal;
use litellm_app::config::Snapshot;
use litellm_app::router::smart::complexity::classifier::{
    ClassifierCaller, ClassifierReply, ClassifierRequest, Classifiers,
};
use litellm_app::router::smart::complexity::facts::RouteEnv;
use litellm_app::router::smart::hook::SmartCtx;
use litellm_app::subcall::{SubCallError, SubCallParent};
use litellm_domain::ids::{RequestId, RouterProfileId};
use litellm_domain::smart_routing::complexity::breaker::Permit;
use litellm_domain::smart_routing::profile::{RouterKind, RouterProfileConfig};
use litellm_infra_tokenizer::{Encoding, TiktokenTokenizer};
use litellm_ports::config::RouterProfileRow;
use litellm_ports::provider::Protocol;
use litellm_ports::smart_state::{BreakerKey, ClassifierBreakers, SmartStateError};
use litellm_ports::tokenizer::Tokenizer;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use ulid::Ulid;

use crate::app::router::fixture::{Fx, World};

/// A complexity profile as stored.
pub(super) fn complexity(config: Value) -> RouterProfileConfig {
    RouterProfileConfig::from_stored(RouterKind::Complexity, config).unwrap()
}

/// A chat request whose only message is the user's `text`.
pub(super) fn chat(text: &str) -> Value {
    json!({ "model": "auto", "messages": [{ "role": "user", "content": text }] })
}

/// The real o200k tokenizer.
pub(super) fn o200k() -> Arc<dyn Tokenizer> {
    Arc::new(TiktokenTokenizer::new(Encoding::O200kBase).unwrap())
}

/// Starts the fixture's router over a fresh Redis prefix for its health view, and the route
/// environment that reads it with `tokenizer`. The fixture lives as long as the returned `Fx`.
pub(super) async fn started(
    world: World,
    case: &str,
    tokenizer: Arc<dyn Tokenizer>,
) -> (RouteEnv, Fx) {
    let fx = world.start(case).await;
    let env = RouteEnv {
        health: Arc::clone(&fx.view),
        tokenizer: Some(tokenizer),
    };
    (env, fx)
}

/// One request to a router profile: the published snapshot and caller of a world, the profile,
/// and the parts of the request a strategy reads.
pub(super) struct Case {
    pub(super) snapshot: Arc<Snapshot>,
    pub(super) principal: Arc<Principal>,
    pub(super) profile: RouterProfileRow,
    pub(super) config: RouterProfileConfig,
    pub(super) body: Value,
    pub(super) protocol: Protocol,
    pub(super) caller_max_tokens: Option<u64>,
    cancel: CancellationToken,
}

impl Case {
    /// A chat request with no output cap to a profile of `config` with `default_target`.
    pub(super) async fn open(
        world: &World,
        config: RouterProfileConfig,
        default_target: Option<&str>,
        body: Value,
    ) -> Case {
        let profile = RouterProfileRow {
            id: RouterProfileId::new(Ulid::new()),
            owner_org: None,
            name: "auto".to_owned(),
            kind: config.kind(),
            config: Some(config.clone()),
            default_target: default_target.map(str::to_owned),
            tags: Vec::new(),
            version: 1,
        };
        Case {
            snapshot: world.publish().await.load(),
            principal: Arc::new(world.principal()),
            profile,
            config,
            body,
            protocol: Protocol::Chat,
            caller_max_tokens: None,
            cancel: CancellationToken::new(),
        }
    }

    pub(super) fn cx(&self) -> SmartCtx<'_> {
        SmartCtx {
            profile: &self.profile,
            config: &self.config,
            snapshot: self.snapshot.as_ref(),
            principal: &self.principal,
            protocol: self.protocol,
            caller_max_tokens: self.caller_max_tokens,
            body: &self.body,
            messages: &[],
            tags: &[],
            session_id: None,
            headers: &[],
            request_id: RequestId::from_ulid(Ulid::new()),
            cancel: &self.cancel,
            deadline: Instant::now() + Duration::from_secs(30),
            dry_run: false,
        }
    }
}

type Answer =
    Box<dyn Fn(&ClassifierRequest) -> Result<ClassifierReply, SubCallError> + Send + Sync>;

/// A classifier model that answers by script and keeps what it was asked. It answers no
/// SystemOne question and no compaction request (the trait's own answers).
pub(super) struct Scripted {
    answer: Answer,
    asked: Mutex<Vec<ClassifierRequest>>,
}

impl Scripted {
    pub(super) fn new(
        answer: impl Fn(&ClassifierRequest) -> Result<ClassifierReply, SubCallError>
        + Send
        + Sync
        + 'static,
    ) -> Arc<Scripted> {
        Arc::new(Scripted {
            answer: Box::new(answer),
            asked: Mutex::new(Vec::new()),
        })
    }

    pub(super) fn answering(text: &'static str) -> Arc<Scripted> {
        Scripted::new(move |_| {
            Ok(ClassifierReply {
                text: text.to_owned(),
                cost: None,
            })
        })
    }

    pub(super) fn asked(&self) -> Vec<ClassifierRequest> {
        self.asked
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

impl ClassifierCaller for Scripted {
    fn call<'a>(
        &'a self,
        _: &'a SubCallParent,
        request: &'a ClassifierRequest,
    ) -> BoxFuture<'a, Result<ClassifierReply, SubCallError>> {
        self.asked
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(request.clone());
        Box::pin(std::future::ready((self.answer)(request)))
    }
}

/// A breaker store that hands out the permit of generation `permit` (or none, or fails), answers
/// every record with `recorded`, and keeps each call as a line (`acquire@<now_ms>`, `success`,
/// `failure`, `release`).
pub(super) struct Breakers {
    permit: Result<Option<u64>, SmartStateError>,
    recorded: Result<(), SmartStateError>,
    seen: Mutex<Vec<String>>,
}

impl Breakers {
    pub(super) fn new(
        permit: Result<Option<u64>, SmartStateError>,
        recorded: Result<(), SmartStateError>,
    ) -> Arc<Breakers> {
        Arc::new(Breakers {
            permit,
            recorded,
            seen: Mutex::new(Vec::new()),
        })
    }

    /// A closed breaker whose records succeed.
    pub(super) fn closed() -> Arc<Breakers> {
        Breakers::new(Ok(Some(1)), Ok(()))
    }

    pub(super) fn seen(&self) -> Vec<String> {
        self.seen
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn keep(&self, line: String) {
        self.seen
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(line);
    }
}

impl ClassifierBreakers for Breakers {
    fn acquire<'a>(
        &'a self,
        _: &'a BreakerKey,
        now_ms: u64,
    ) -> BoxFuture<'a, Result<Option<Permit>, SmartStateError>> {
        self.keep(format!("acquire@{now_ms}"));
        let permit = self
            .permit
            .map(|generation| generation.map(|generation| Permit { generation }));
        Box::pin(std::future::ready(permit))
    }

    fn record_success<'a>(
        &'a self,
        _: &'a BreakerKey,
        _: Permit,
    ) -> BoxFuture<'a, Result<(), SmartStateError>> {
        self.keep("success".to_owned());
        Box::pin(std::future::ready(self.recorded))
    }

    fn record_failure<'a>(
        &'a self,
        _: &'a BreakerKey,
        _: Permit,
        _: bool,
        _: u64,
        _: u64,
    ) -> BoxFuture<'a, Result<(), SmartStateError>> {
        self.keep("failure".to_owned());
        Box::pin(std::future::ready(self.recorded))
    }

    fn release<'a>(
        &'a self,
        _: &'a BreakerKey,
        _: Permit,
    ) -> BoxFuture<'a, Result<(), SmartStateError>> {
        self.keep("release".to_owned());
        Box::pin(std::future::ready(self.recorded))
    }
}

/// The classifier calls of `caller` behind a closed breaker.
pub(super) fn classifiers(caller: Arc<Scripted>) -> Classifiers {
    Classifiers::new(caller, Breakers::closed())
}
