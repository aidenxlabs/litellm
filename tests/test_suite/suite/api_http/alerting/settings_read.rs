//! The alerting settings read (appendix A.2 g41, legacy `GET /alerting/settings`): its served
//! form is the channel and detector lists, scoped to the caller's organization.

use axum::http::StatusCode;

use super::{ORG_A, ORG_B, PLATFORM, Site};
use crate::support::bounded;

#[tokio::test]
async fn alerting_settings_read_is_scoped_to_the_callers_organization() {
    bounded(async {
        let s = Site::open("alerting_settings_read").await;
        let own = s.channel(ORG_A, Some(s.a)).await;
        s.channel(PLATFORM, None).await;

        let (status, channels) = s.get(ORG_A, "/admin/v1/alert-channels").await;
        assert_eq!(status, StatusCode::OK, "{channels}");
        let rows = channels["data"].as_array().unwrap();
        assert_eq!(rows.len(), 1, "only the organization's own channel");
        assert_eq!(rows[0]["id"], own);
        let (status, other) = s.get(ORG_B, "/admin/v1/alert-channels").await;
        assert_eq!(status, StatusCode::OK);
        assert!(other["data"].as_array().unwrap().is_empty());
        let (status, detectors) = s.get(ORG_A, "/admin/v1/alert-detectors").await;
        assert_eq!(status, StatusCode::OK, "{detectors}");
        assert!(detectors["data"].is_array());
        let (status, _) = s.call(None, "GET", "/admin/v1/alert-detectors", None).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        s.close().await;
    })
    .await;
}
