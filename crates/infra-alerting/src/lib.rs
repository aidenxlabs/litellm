#![deny(warnings)]
#![forbid(unsafe_code)]
//! The alert channels that need no license (design §8.22.3): Slack, MS Teams, the signed webhook
//! and SMTP. A channel builds its request and classifies the answer; the egress it sends through
//! is bound to the channel's URL policy by the framework.

use bytes::Bytes;
use http::header::CONTENT_TYPE;
use http::{HeaderName, HeaderValue, Method, Request};
use litellm_domain::credential::webhook_url;
use litellm_domain::integrations::DeliveryError;
pub use litellm_domain::integrations::binding::WEBHOOK_URL_SECRET;
use litellm_domain::integrations::binding::endpoint_of;
use litellm_infra_integrations_core::classify;
use litellm_ports::alerting::ChannelCx;
use litellm_ports::egress::EgressError;

pub mod openai_costs;
pub mod pagerduty;
pub mod resend;
pub mod sendgrid;
pub mod slack;
pub mod smtp;
pub mod teams;
pub mod templates;
pub mod webhook;

pub use openai_costs::OpenAiCosts;
pub use pagerduty::PagerDutyChannel;
pub use resend::ResendChannel;
pub use sendgrid::SendGridChannel;
pub use slack::SlackChannel;
pub use smtp::{SmtpChannel, SmtpSender, SmtpSettings, TlsMode};
pub use teams::TeamsChannel;
pub use webhook::WebhookChannel;

pub(crate) fn permanent(reason: &'static str) -> DeliveryError {
    DeliveryError::PermanentBatch { reason }
}

pub(crate) async fn post_json(
    cx: &ChannelCx<'_>,
    body: Vec<u8>,
    headers: Vec<(HeaderName, HeaderValue)>,
) -> Result<(), DeliveryError> {
    let endpoint = endpoint_of(cx.config).ok_or(permanent("endpoint_invalid"))?;
    post_json_to(cx, &endpoint, body, headers).await
}

/// Posts to the incoming webhook URL of the channel's `webhook_url` credential (Slack, Teams;
/// ruling 147, C1-1). The egress was bound to that URL's origin when the channel was opened.
pub(crate) async fn post_to_webhook_url(
    cx: &ChannelCx<'_>,
    body: Vec<u8>,
) -> Result<(), DeliveryError> {
    let url = cx
        .secrets
        .get(WEBHOOK_URL_SECRET)
        .and_then(|url| webhook_url(url.expose()).ok())
        .ok_or(permanent("missing_secret"))?;
    post_json_to(cx, &url, body, Vec::new()).await
}

async fn post_json_to(
    cx: &ChannelCx<'_>,
    endpoint: &url::Url,
    body: Vec<u8>,
    headers: Vec<(HeaderName, HeaderValue)>,
) -> Result<(), DeliveryError> {
    let mut builder = Request::builder()
        .method(Method::POST)
        .uri(endpoint.as_str())
        .header(CONTENT_TYPE, "application/json");
    for (name, value) in headers {
        builder = builder.header(name, value);
    }
    let request = builder
        .body(Bytes::from(body))
        .map_err(|_| permanent("request_invalid"))?;
    let answer = cx
        .egress
        .send(request)
        .await
        .map_err(EgressError::delivery_error)?;
    classify::outcome(&answer, cx.now)
}

pub(crate) async fn post_authorized(
    cx: &ChannelCx<'_>,
    body: Vec<u8>,
    bearer: &litellm_util::secret::SecretValue,
) -> Result<(), DeliveryError> {
    let mut value = HeaderValue::from_str(&format!("Bearer {}", bearer.expose()))
        .map_err(|_| permanent("credential_invalid"))?;
    value.set_sensitive(true);
    post_json(cx, body, vec![(http::header::AUTHORIZATION, value)]).await
}
