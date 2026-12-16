//! The utterance embeddings job when a profile cannot be embedded or stored (design §8.24.2): an
//! answer that does not match the utterances is never stored and fails the run, a store that
//! refuses the vectors fails the run, and a profile of another kind is not embedded at all.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use futures_util::future::BoxFuture;
use litellm_app::router::smart::Embedder;
use litellm_app::router::smart::embeddings_job::RouterEmbeddingsJob;
use litellm_app::subcall::{EmbedReply, SubCallError, SubCallParent};
use litellm_domain::ids::{InstanceId, RouterProfileId};
use litellm_domain::smart_routing::profile::{SemanticCfg, SemanticRoute};
use litellm_ports::jobs::{JobError, JobName, LeaderEpoch, LeaderLease};
use litellm_ports::router_embeddings::{RouterEmbeddingError, RouterEmbeddingStore, StoredVector};
use serde_json::json;
use ulid::Ulid;

use crate::app::admission::e2e::Setup;
use crate::app::router::smart_semantic::insert_profile;
use crate::app::subcall::stocked;
use crate::support::bounded;

/// Answers one vector per text, and one more while `extra` is set; counts the texts it was
/// asked to embed.
#[derive(Default)]
struct Answering {
    extra: AtomicBool,
    texts: AtomicUsize,
}

impl Embedder for Answering {
    fn embed<'a>(
        &'a self,
        _parent: &'a SubCallParent,
        _model: &'a str,
        texts: Vec<String>,
        _timeout: Duration,
    ) -> BoxFuture<'a, Result<EmbedReply, SubCallError>> {
        self.texts.fetch_add(texts.len(), Ordering::SeqCst);
        let count = texts.len() + usize::from(self.extra.load(Ordering::SeqCst));
        Box::pin(async move {
            Ok(EmbedReply {
                vectors: vec![vec![1.0, 0.0]; count],
                tokens_in: 1,
            })
        })
    }
}

/// Holds no vectors and refuses to store any.
#[derive(Default)]
struct Unwritable {
    replaces: AtomicUsize,
}

impl RouterEmbeddingStore for Unwritable {
    async fn load(
        &self,
        _: RouterProfileId,
        _: u64,
    ) -> Result<Vec<StoredVector>, RouterEmbeddingError> {
        Ok(Vec::new())
    }

    async fn ready_versions(
        &self,
        _: &[RouterProfileId],
    ) -> Result<Vec<(RouterProfileId, u64)>, RouterEmbeddingError> {
        Ok(Vec::new())
    }

    async fn replace(
        &self,
        _: &LeaderLease,
        _: RouterProfileId,
        _: u64,
        _: &[StoredVector],
    ) -> Result<(), RouterEmbeddingError> {
        self.replaces.fetch_add(1, Ordering::SeqCst);
        Err(RouterEmbeddingError::Db("disk full".to_owned()))
    }
}

fn semantic_cfg() -> SemanticCfg {
    SemanticCfg {
        routes: vec![SemanticRoute {
            name: "chat".to_owned(),
            description: None,
            utterances: vec!["hello".to_owned(), "how are you".to_owned()],
            score_threshold: None,
        }],
        embedding_model: "embed".to_owned(),
        max_input_chars: 2000,
    }
}

#[tokio::test]
async fn a_mismatched_embedding_answer_and_an_unwritable_store_fail_the_run() {
    bounded(async {
        let mut rig = stocked("selection_paths_embeddings_failures", Setup::default()).await;
        rig.smart_router_group_in(
            None,
            "quality-router",
            "quality",
            json!({"available_models": ["chat"]}),
            false,
        )
        .await;
        rig.set_default_target("quality-router", "chat").await;
        let org = rig.org();
        insert_profile(&rig, Some(org), &semantic_cfg()).await;
        rig.bump_org(org).await;
        rig.publish().await;
        let job = RouterEmbeddingsJob {
            snapshot: rig.services().snapshot.clone(),
            store: Unwritable::default(),
            embedder: Answering::default(),
        };
        let lease = LeaderLease {
            job: JobName("router_embeddings"),
            epoch: LeaderEpoch(1),
            instance: InstanceId::new(Ulid::new()),
            last_started: None,
        };

        job.embedder.extra.store(true, Ordering::SeqCst);
        let mismatched = litellm_app::jobs::Job::run_once(&job, &lease).await;
        assert!(
            matches!(mismatched, Err(JobError::Job(_))),
            "{mismatched:?}"
        );
        assert_eq!(
            job.embedder.texts.load(Ordering::SeqCst),
            2,
            "only the semantic profile's utterances are embedded"
        );
        assert_eq!(
            job.store.replaces.load(Ordering::SeqCst),
            0,
            "an answer that does not match the utterances is never stored"
        );

        job.embedder.extra.store(false, Ordering::SeqCst);
        let unwritable = litellm_app::jobs::Job::run_once(&job, &lease).await;
        assert!(
            matches!(unwritable, Err(JobError::Job(_))),
            "{unwritable:?}"
        );
        assert_eq!(job.store.replaces.load(Ordering::SeqCst), 1);
        rig.close().await;
    })
    .await;
}
