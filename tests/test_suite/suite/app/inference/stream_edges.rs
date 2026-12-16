//! A streamed array prompt whose client leaves while every part is still open (design §8.7.1,
//! UD-36): each part is settled on the evidence of the text it sent, the root on nothing.

use litellm_app::inference::{CallResponse, CompletionsEndpoint, ResponseBody};
use litellm_domain::admission::models::ModelGroupKind;
use litellm_domain::billing::{BillingEvent, PartialReason, SettlementBasis};
use serde_json::json;

use super::rig::{Rig, STUB, Scripted, closed_base, delta};
use super::stream::{evidence_of, frame, quick, settled_operations, written};
use super::success::PRICED_MODEL;
use crate::app::admission::e2e::Setup;
use crate::support::bounded;

fn stalled_part(text: &str) -> Vec<Scripted> {
    vec![
        delta(json!({"role": "assistant", "content": ""})),
        delta(json!({"content": text})),
        Scripted::Stall,
    ]
}

#[tokio::test]
async fn a_client_leaving_a_fanned_out_stream_settles_each_open_part_on_its_evidence() {
    bounded(async {
        let mut rig = Rig::open("stream_fanout_cut", Setup::default()).await;
        let group = rig.group("cmp", ModelGroupKind::Exact, quick(|_| {})).await;
        rig.deployment(group, STUB, closed_base(), PRICED_MODEL)
            .await;
        rig.publish().await;
        rig.stub
            .scripts
            .lock()
            .unwrap()
            .extend([stalled_part("first part"), stalled_part("second part")]);
        let response: CallResponse<CompletionsEndpoint> = rig
            .pipeline::<CompletionsEndpoint>()
            .run(rig.inbound(
                json!({"model": "cmp", "prompt": ["a", "b"], "max_tokens": 5, "stream": true}),
                &[],
            ))
            .await
            .expect("the call is served");
        let ResponseBody::Stream(mut body) = response.body else {
            panic!("a stream was expected");
        };
        let mut seen = String::new();
        while !seen.contains("first part") {
            let next = frame(&mut body).await.expect("the stream goes on");
            seen.push_str(&next);
        }
        drop(body);
        settled_operations(&rig, 3).await;
        let items = written(&rig);
        assert_eq!(items.len(), 3, "the root and one item per part");
        let partial: Vec<_> = items
            .iter()
            .filter(|item| {
                matches!(
                    item.event,
                    BillingEvent::Settle {
                        basis: SettlementBasis::PartialEvidence
                    }
                )
            })
            .collect();
        assert_eq!(partial.len(), 2, "each open part settles on its evidence");
        for item in &partial {
            assert_eq!(evidence_of(item).reason, PartialReason::ClientCancelled);
        }
        assert!(
            partial
                .iter()
                .any(|item| evidence_of(item).forwarded_output > 0),
            "the part the client read is billed for the text it sent"
        );
        rig.close().await;
    })
    .await;
}
