//! `RealtimeProvider` for Gemini Live: a WebSocket to the Gemini API's
//! `{base}/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent`, or to
//! Vertex AI's `{base}/ws/google.cloud.aiplatform.v1.LlmBidiService/BidiGenerateContent`
//! ([协调方按推荐裁定 2026-12-07：ruling 178], Python `vertex_ai/realtime/transformation.py`). One
//! session serves both; the endpoint differs in its path, its credential and the model name its
//! `setup` carries. The model of the session is the deployment's: the `setup` frame a client sends
//! is rewritten to name it, so a client cannot pick another model than the group serves.

use bytes::Bytes;
use futures_util::future::BoxFuture;
use litellm_domain::passthrough::headers::UpstreamHeaders;
use litellm_domain::router::UpstreamErrorClass;
use litellm_infra_providers_core::exchange::refused;
use litellm_infra_providers_core::socket::{fault_error, session_of};
use litellm_ports::passthrough::UpstreamScope;
use litellm_ports::provider::{
    DeploymentView, ResolvedCredentials, UpstreamError, upstream_model_of,
};
use litellm_ports::session::{
    ClientFrameBytes, DialRequest, RealtimeProvider, SessionOpen, SocketDialer, UpstreamSession,
};
use litellm_util::secret::SecretValue;
use serde_json::Value;
use url::Url;

use crate::native::GoogleAdapter;

const LIVE_PATH: &str =
    "ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent";
/// The Vertex AI Live path below the deployment's base URL (the regional, multi-region or global
/// `aiplatform` host).
pub(crate) const VERTEX_LIVE_PATH: &str =
    "ws/google.cloud.aiplatform.v1.LlmBidiService/BidiGenerateContent";
const MAX_MESSAGE_BYTES: usize = 16 * 1024 * 1024;
const MODEL_PREFIX: &str = "models/";

/// The Live URL `path` below the deployment's base URL, on the socket scheme of its scheme.
pub(crate) fn live_url(d: &DeploymentView<'_>, path: &str) -> Result<Url, UpstreamError> {
    let scheme = match d.base_url.scheme() {
        "https" => "wss",
        "http" => "ws",
        _ => return Err(refused(UpstreamErrorClass::Server)),
    };
    let mut url = d.base_url.clone();
    url.set_query(None);
    url.set_fragment(None);
    url.path_segments_mut()
        .map_err(|()| refused(UpstreamErrorClass::Server))?
        .pop_if_empty()
        .extend(path.split('/'));
    url.set_scheme(scheme)
        .map_err(|()| refused(UpstreamErrorClass::Server))?;
    Ok(url)
}

/// The Gemini API's credentials: its key as a header or the `key` query parameter.
fn dial_credentials(
    credentials: &ResolvedCredentials,
) -> Result<(UpstreamHeaders, Option<(String, SecretValue)>), UpstreamError> {
    match credentials {
        ResolvedCredentials::Header { name, value } => Ok((
            UpstreamHeaders {
                forwarded: Vec::new(),
                injected: vec![(name.as_str().to_owned(), value.clone())],
            },
            None,
        )),
        ResolvedCredentials::Query { name, value } => Ok((
            UpstreamHeaders::default(),
            Some((name.clone(), value.clone())),
        )),
        ResolvedCredentials::AwsSigV4(_)
        | ResolvedCredentials::OciSignature(_)
        | ResolvedCredentials::GcpToken(_)
        | ResolvedCredentials::AzureAd(_)
        | ResolvedCredentials::None => Err(refused(UpstreamErrorClass::Auth)),
    }
}

/// The frame with `setup.model` set to `model`; any other frame as it is.
fn pin_model(frame: ClientFrameBytes, model: &str) -> ClientFrameBytes {
    let ClientFrameBytes(bytes) = &frame;
    let Ok(mut value) = serde_json::from_slice::<Value>(bytes) else {
        return frame;
    };
    let Some(setup) = value.get_mut("setup").and_then(Value::as_object_mut) else {
        return frame;
    };
    setup.insert("model".to_owned(), Value::String(model.to_owned()));
    match serde_json::to_vec(&value) {
        Ok(rewritten) => ClientFrameBytes(Bytes::from(rewritten)),
        Err(_) => frame,
    }
}

/// Where and how one Live session is dialed: the URL, the credential it carries, and the model
/// name every client `setup` is pinned to.
pub(crate) struct LiveDial {
    pub(crate) url: Url,
    pub(crate) headers: UpstreamHeaders,
    pub(crate) credential_query: Option<(String, SecretValue)>,
    pub(crate) setup_model: String,
}

/// Dials `dial` and pins its model on every `setup`: the one Live session of the Gemini API and of
/// Vertex AI.
pub(crate) async fn connect_live(
    sockets: &dyn SocketDialer,
    d: &DeploymentView<'_>,
    dial: LiveDial,
    open: SessionOpen,
) -> Result<UpstreamSession, UpstreamError> {
    let request = DialRequest {
        url: dial.url,
        headers: dial.headers,
        credential_query: dial.credential_query,
        scope: if d.tenant_target() {
            UpstreamScope::Org
        } else {
            UpstreamScope::Global
        },
        max_message_bytes: MAX_MESSAGE_BYTES,
    };
    let socket = tokio::select! {
        () = open.cancel.cancelled() => return Err(refused(UpstreamErrorClass::Connection)),
        dialed = sockets.dial(request) => dialed.map_err(fault_error)?,
    };
    let model = dial.setup_model;
    Ok(session_of(socket, true, move |frame| {
        pin_model(frame, &model)
    }))
}

impl RealtimeProvider for GoogleAdapter {
    fn connect<'a>(
        &'a self,
        d: &'a DeploymentView<'a>,
        c: &'a ResolvedCredentials,
        open: SessionOpen,
    ) -> BoxFuture<'a, Result<UpstreamSession, UpstreamError>> {
        Box::pin(async move {
            let (headers, credential_query) = dial_credentials(c)?;
            let model = upstream_model_of(d.row, d.captured_model);
            let model = model.strip_prefix(MODEL_PREFIX).unwrap_or(&model);
            let dial = LiveDial {
                url: live_url(d, LIVE_PATH)?,
                headers,
                credential_query,
                setup_model: format!("{MODEL_PREFIX}{model}"),
            };
            connect_live(&*self.deps.sockets, d, dial, open).await
        })
    }
}
