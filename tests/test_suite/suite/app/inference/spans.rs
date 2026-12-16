//! The span tree of a call (plan Task 28; design §8.9): `request` holds `admission` and one
//! `router.attempt` per attempt, and each attempt holds its `provider.call` with the GenAI
//! semantic-convention attributes.
//!
//! D2 exception (plan E-T21-1 ruling): the upstream is the typed `StubChat` of `rig`.

use std::sync::Arc;

use litellm_app::inference::InternalCall;
use litellm_domain::authz::{Caller, JwtSubject};
use litellm_domain::billing::UsageOrigin;
use litellm_domain::ids::IdentityProviderId;
use litellm_test_suite::spans::SpanCapture;
use ulid::Ulid;

use super::rig::{Rig, STUB, chat};
use super::stream::{all_frames, body_of, streamed, stubbed};
use crate::app::admission::e2e::Setup;
use crate::support::bounded;

fn parents(cap: &SpanCapture, name: &str) -> Vec<String> {
    cap.parents_of(name).into_iter().flatten().collect()
}

#[tokio::test]
async fn request_admission_attempt_provider_nesting() {
    bounded(async {
        let mut rig = Rig::open("span_tree", Setup::default()).await;
        stubbed(&mut rig, "traced").await;
        let cap = SpanCapture::install();
        rig.call(chat("traced"), &[]).await.unwrap();
        assert_eq!(cap.parents_of("request"), vec![None]);
        assert_eq!(parents(&cap, "admission"), vec!["request"]);
        assert_eq!(parents(&cap, "router.attempt"), vec!["request"]);
        assert_eq!(parents(&cap, "provider.call"), vec!["router.attempt"]);
        assert_eq!(cap.closed("router.attempt")[0]["attempt_index"], "0");
        let call = &cap.closed("provider.call")[0];
        assert_eq!(call["gen_ai.operation.name"], "chat");
        assert_eq!(call["gen_ai.provider.name"], STUB);
        assert_eq!(call["gen_ai.request.model"], "traced");
        let usage = rig.stub.usage.clone();
        assert_eq!(
            call["gen_ai.usage.input_tokens"],
            (usage.input_uncached + usage.cache_read).to_string()
        );
        assert_eq!(
            call["gen_ai.usage.output_tokens"],
            (usage.output_text + usage.output_reasoning).to_string()
        );
        rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn a_stream_keeps_its_attempt_under_the_request() {
    bounded(async {
        let mut rig = Rig::open("span_stream", Setup::default()).await;
        stubbed(&mut rig, "traced").await;
        let cap = SpanCapture::install();
        let response = rig.call(streamed("traced"), &[]).await.unwrap();
        all_frames(body_of(response)).await;
        assert_eq!(parents(&cap, "router.attempt"), vec!["request"]);
        assert_eq!(parents(&cap, "provider.call"), vec!["router.attempt"]);
        rig.close().await;
    })
    .await;
}

/// Ruling 170 (§8.21.8): a call made through a key that a JWT mapping selected names the JWT
/// subject and its provider on the `request` span; a key presented itself names none.
#[tokio::test]
async fn a_call_through_a_jwt_mapped_key_names_the_jwt_subject_on_its_request_span() {
    bounded(async {
        let mut rig = Rig::open("span_jwt_subject", Setup::default()).await;
        stubbed(&mut rig, "traced").await;
        let provider = IdentityProviderId::new(Ulid::new());
        let mut mapped = (*rig.principal().await).clone();
        let Caller::Key { jwt_subject, .. } = &mut mapped.subject.caller else {
            panic!("the rig authenticates with a key");
        };
        *jwt_subject = Some(JwtSubject {
            provider,
            subject: "alice".to_owned(),
        });
        let cap = SpanCapture::install();
        let call = InternalCall {
            parent: None,
            origin: UsageOrigin::User,
            single_attempt: false,
            part_index: 0,
            guarded: false,
            run_gateway_plugins: false,
            job_budget: None,
            deadline: None,
        };
        rig.pipe
            .run_internal(
                Arc::new(mapped),
                rig.inbound(chat("traced"), &[]),
                serde_json::from_value(chat("traced")).unwrap(),
                call,
            )
            .await
            .unwrap();
        rig.call(chat("traced"), &[]).await.unwrap();
        let named: Vec<_> = cap
            .closed("request")
            .into_iter()
            .filter(|fields| fields.contains_key("jwt_subject"))
            .collect();
        assert_eq!(named.len(), 1, "only the mapped call names a JWT subject");
        assert_eq!(named[0]["jwt_subject"], "alice");
        assert_eq!(named[0]["jwt_provider"], provider.to_string());
        rig.close().await;
    })
    .await;
}
