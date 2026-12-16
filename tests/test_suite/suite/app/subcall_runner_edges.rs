//! The embedding the gateway makes without booking an operation of its own (the attached
//! operation of the request pays for it): what it answers, and the deadline it refuses.
//!
//! D2 exception: the upstream is the typed `StubEmbeddings` of the rig, which embeds a number as
//! itself; it checks this repository's routing and reply handling.

use std::time::{Duration, Instant};

use litellm_app::subcall::{SubCallError, SubCallRunner, UnbookedEmbed, UnbookedFailure};
use litellm_domain::admission::models::ModelGroupKind;
use litellm_domain::billing::CallEnd;
use litellm_test_suite::tenant::GroupPolicy;
use tokio_util::sync::CancellationToken;

use crate::app::admission::e2e::Setup;
use crate::app::inference::rig::{Rig, STUB_EMBED, closed_base};
use crate::support::bounded;

const EMBED_MODEL: &str = "text-embedding-3-small";

#[tokio::test]
async fn an_unbooked_embedding_answers_the_vectors_in_input_order_and_names_its_deployment() {
    bounded(async {
        let mut rig = Rig::open("subcall_embed_unbooked", Setup::default()).await;
        let group = rig
            .group("embed", ModelGroupKind::Exact, GroupPolicy::default())
            .await;
        let deployment = rig
            .deployment(group, STUB_EMBED, closed_base(), EMBED_MODEL)
            .await;
        rig.publish().await;
        let principal = rig.principal().await;
        let runner = SubCallRunner::new(rig.services());
        let answer = runner
            .embed_unbooked(UnbookedEmbed {
                principal: &principal,
                group,
                texts: vec!["4".to_owned(), "9".to_owned()],
                deadline: Instant::now() + Duration::from_secs(30),
                cancel: CancellationToken::new(),
            })
            .await
            .unwrap();
        assert_eq!(answer.reply.vectors, vec![vec![4.0_f32], vec![9.0]]);
        assert!(answer.reply.tokens_in > 0);
        assert_eq!(answer.deployment, deployment);
        assert_eq!(answer.provider, STUB_EMBED);
        assert_eq!(answer.model, EMBED_MODEL);
        let expired = runner
            .embed_unbooked(UnbookedEmbed {
                principal: &principal,
                group,
                texts: vec!["4".to_owned()],
                deadline: Instant::now(),
                cancel: CancellationToken::new(),
            })
            .await;
        assert!(
            matches!(
                expired,
                Err(UnbookedFailure {
                    error: SubCallError::Timeout,
                    end: CallEnd::NotInvoked,
                    served: None,
                })
            ),
            "a deadline already reached routes nothing, so nothing is billed"
        );
        rig.close().await;
    })
    .await;
}
