//! The unknown-key gate at an attempt on a deployment that drops what it cannot take (user ruling
//! 122, design §7.1): a top-level key its adapter does not accept leaves the request, and the
//! call is served.

use litellm_domain::admission::models::ModelGroupKind;
use litellm_domain::router::policy::{DeploymentParams, UnsupportedPolicy};
use serde_json::json;

use super::rig::{Rig, STUB, closed_base};
use crate::app::admission::e2e::Setup;
use crate::support::bounded;

#[tokio::test]
async fn an_unknown_top_level_key_is_left_out_on_a_dropping_deployment() {
    bounded(async {
        let mut rig = Rig::open("attempt_unknown_key_drop", Setup::default()).await;
        let group = rig
            .group("dropping", ModelGroupKind::Exact, Default::default())
            .await;
        rig.deployment_with(
            group,
            STUB,
            closed_base(),
            "gpt-4o",
            &DeploymentParams {
                unsupported_params: UnsupportedPolicy::Drop,
                ..DeploymentParams::default()
            },
        )
        .await;
        rig.publish().await;
        rig.call(
            json!({
                "model": "dropping",
                "messages": [{"role": "user", "content": "hi"}],
                "vendor_knob": 3
            }),
            &[],
        )
        .await
        .expect("the call is served without the key");
        let sent = {
            let seen = rig.stub.seen.lock().unwrap();
            serde_json::to_value(seen.last().expect("the upstream received a request")).unwrap()
        };
        assert!(sent.get("vendor_knob").is_none(), "{sent}");
        assert_eq!(sent["messages"][0]["content"], "hi");
        rig.close().await;
    })
    .await;
}
