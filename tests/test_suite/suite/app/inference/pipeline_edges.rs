//! The `drop` control in the call pipeline (design §8.4.1, A.3.13): the named parameters leave
//! the request before it is sent, and only those the request carried are reported.

use litellm_domain::admission::models::ModelGroupKind;
use serde_json::json;

use super::rig::{Rig, STUB, closed_base};
use crate::app::admission::e2e::Setup;
use crate::support::bounded;

#[tokio::test]
async fn dropped_parameters_leave_the_request_and_only_present_ones_are_reported() {
    bounded(async {
        let mut rig = Rig::open("pipe_drop_control", Setup::default()).await;
        let group = rig
            .group("stubbed", ModelGroupKind::Exact, Default::default())
            .await;
        rig.deployment(group, STUB, closed_base(), "gpt-4o").await;
        rig.publish().await;
        let response = rig
            .call(
                json!({
                    "model": "stubbed",
                    "messages": [{"role": "user", "content": "hi"}],
                    "temperature": 0.3,
                    "litellm": {"drop": ["temperature", "logit_bias"]}
                }),
                &[],
            )
            .await
            .unwrap();
        let dropped = &response.headers.dropped_params;
        assert!(
            dropped.iter().any(|name| name == "temperature"),
            "{dropped:?}"
        );
        assert!(
            !dropped.iter().any(|name| name == "logit_bias"),
            "a parameter the request did not carry is not reported: {dropped:?}"
        );
        let sent = {
            let seen = rig.stub.seen.lock().unwrap();
            serde_json::to_value(seen.last().expect("the upstream received a request")).unwrap()
        };
        assert!(sent.get("temperature").is_none(), "{sent}");
        assert_eq!(sent["messages"][0]["content"], "hi");
        rig.close().await;
    })
    .await;
}
