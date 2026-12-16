//! `RealtimeProvider` on the OpenAI wire: the session is a WebSocket to `{base}/realtime`, the
//! helpers are the HTTP calls below `{base}/realtime`. The model of the upstream session is the
//! deployment's, never the client's. [`WireRealtime`] is the same session for a compat provider
//! whose realtime API is this wire at its own base URL (xai).

use std::collections::BTreeSet;
use std::sync::Arc;

use bytes::Bytes;
use futures_util::future::BoxFuture;
use http::HeaderValue;
use litellm_domain::cost::bound::{Unboundable, UpperBound};
use litellm_domain::cost::version::PriceVersion;
use litellm_domain::passthrough::headers::UpstreamHeaders;
use litellm_domain::router::UpstreamErrorClass;
use litellm_infra_providers_core::exchange::refused;
use litellm_infra_providers_core::socket::{fault_error, session_of};
use litellm_ports::config::DeploymentRow;
use litellm_ports::passthrough::UpstreamScope;
use litellm_ports::provider::{
    Capabilities, CostBoundProvider, DeploymentView, FamilyPorts, FrozenRequest, Provider,
    ProviderId, ProviderPorts, ResolvedCredentials, TokenSourceError, UpstreamError,
    upstream_model_of,
};
use litellm_ports::session::{
    ClientFrameBytes, DialRequest, HelperReply, HelperRequest, RealtimeHelper, RealtimeProvider,
    SessionOpen, SocketDialer, UpstreamSession,
};
use litellm_util::secret::SecretValue;
use serde_json::Value;
use url::Url;

use crate::families::{Ctx, OpenAiFamilies, Spec, api_root};

const REALTIME: &str = "realtime";
const AUTHORIZATION: &str = "authorization";
const SESSION_QUERY: [&str; 1] = ["intent"];
const MAX_MESSAGE_BYTES: usize = 16 * 1024 * 1024;
const OCTET_STREAM: &str = "application/octet-stream";

/// The compat providers whose realtime session is the OpenAI wire at their own base URL
/// ([协调方按推荐裁定 2026-12-07：ruling 176], Python `xai/realtime/handler.py`: `{base}/realtime`,
/// the key as `Authorization: Bearer`, no `OpenAI-Beta` header).
pub const WIRE_REALTIME_PROVIDERS: [&str; 1] = ["xai"];

fn socket_scheme(base: &Url) -> Option<&'static str> {
    match base.scheme() {
        "https" => Some("wss"),
        "http" => Some("ws"),
        _ => None,
    }
}

/// The session URL below the API `root` of deployment `d`: `{root}/realtime` on the socket scheme
/// of its base URL, with the deployment's model and the session query a client may set.
fn session_url(
    mut url: Url,
    d: &DeploymentView<'_>,
    open: &SessionOpen,
) -> Result<Url, UpstreamError> {
    let scheme = socket_scheme(d.base_url).ok_or_else(|| refused(UpstreamErrorClass::Server))?;
    url.path_segments_mut()
        .map_err(|()| refused(UpstreamErrorClass::Server))?
        .push(REALTIME);
    url.set_scheme(scheme)
        .map_err(|()| refused(UpstreamErrorClass::Server))?;
    let model = upstream_model_of(d.row, d.captured_model);
    {
        let mut query = url.query_pairs_mut();
        query.append_pair("model", &model);
        for (name, value) in &open.query {
            if SESSION_QUERY.contains(&name.as_str()) {
                query.append_pair(name, value);
            }
        }
    }
    Ok(url)
}

/// Dials the session at `url` with the credentials `c` and pins the deployment's model on every
/// `session.update` the client sends: the one OpenAI-wire session of every adapter that speaks it.
async fn dial(
    sockets: &dyn SocketDialer,
    d: &DeploymentView<'_>,
    c: &ResolvedCredentials,
    url: Url,
    open: SessionOpen,
) -> Result<UpstreamSession, UpstreamError> {
    let (headers, credential_query) = dial_headers(c)?;
    let request = DialRequest {
        url,
        headers,
        credential_query,
        scope: scope_of(d),
        max_message_bytes: MAX_MESSAGE_BYTES,
    };
    let socket = tokio::select! {
        () = open.cancel.cancelled() => return Err(refused(UpstreamErrorClass::Connection)),
        dialed = sockets.dial(request) => dialed.map_err(fault_error)?,
    };
    let model = upstream_model_of(d.row, d.captured_model).into_owned();
    Ok(session_of(socket, false, move |frame| {
        pin_session_model(frame, &model)
    }))
}

/// The frame with the `session.model` it names set to `model`, the deployment's model on the
/// upgrade URL (user ruling 2026-12-06, ruling 123): a client cannot move the session to another
/// model. Any other frame goes as it is.
fn pin_session_model(frame: ClientFrameBytes, model: &str) -> ClientFrameBytes {
    let ClientFrameBytes(bytes) = &frame;
    let Ok(mut value) = serde_json::from_slice::<Value>(bytes) else {
        return frame;
    };
    let Some(slot) = value.pointer_mut("/session/model") else {
        return frame;
    };
    *slot = Value::String(model.to_owned());
    match serde_json::to_vec(&value) {
        Ok(rewritten) => ClientFrameBytes(Bytes::from(rewritten)),
        Err(_) => frame,
    }
}

pub(crate) fn dial_headers(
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
        ResolvedCredentials::AzureAd(token) => Ok((
            UpstreamHeaders {
                forwarded: Vec::new(),
                injected: vec![(
                    AUTHORIZATION.to_owned(),
                    SecretValue::new(format!("Bearer {}", token.expose())),
                )],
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
        | ResolvedCredentials::None => Err(refused(UpstreamErrorClass::Auth)),
    }
}

pub(crate) fn scope_of(d: &DeploymentView<'_>) -> UpstreamScope {
    match d.row.owner_org {
        Some(_) => UpstreamScope::Org,
        None => UpstreamScope::Global,
    }
}

impl RealtimeProvider for OpenAiFamilies {
    fn connect<'a>(
        &'a self,
        d: &'a DeploymentView<'a>,
        c: &'a ResolvedCredentials,
        open: SessionOpen,
    ) -> BoxFuture<'a, Result<UpstreamSession, UpstreamError>> {
        Box::pin(async move {
            let url = session_url(self.root(d)?, d, &open)?;
            if matches!(c, ResolvedCredentials::AzureAd(_))
                && !crate::azure::ad_host_allowed(d.base_url)
            {
                tracing::error!(deployment = %d.row.id, "azure_ad_token_host_refused");
                return Err(refused(UpstreamErrorClass::Server));
            }
            dial(&*self.deps.sockets, d, c, url, open).await
        })
    }

    fn helper<'a>(
        &'a self,
        d: &'a DeploymentView<'a>,
        c: &'a ResolvedCredentials,
        request: HelperRequest,
    ) -> BoxFuture<'a, Result<HelperReply, UpstreamError>> {
        Box::pin(async move {
            let ctx = Ctx::bare(d, c);
            let path: &[&str] = match request.helper {
                RealtimeHelper::ClientSecret => &[REALTIME, "client_secrets"],
                RealtimeHelper::TranscriptionSession => &[REALTIME, "transcription_sessions"],
                RealtimeHelper::Call => &[REALTIME, "calls"],
            };
            let content_type = HeaderValue::from_str(&request.content_type)
                .map_err(|_| refused(UpstreamErrorClass::BadRequest))?;
            let mut spec = Spec::post(path)
                .form(content_type, request.body)
                .any_content();
            if request.helper == RealtimeHelper::Call {
                spec = spec.query(
                    "model",
                    upstream_model_of(d.row, d.captured_model).into_owned(),
                );
            }
            let (headers, body) = self.bytes(&ctx, spec).await?;
            let content_type = headers
                .get(http::header::CONTENT_TYPE)
                .and_then(|value| value.to_str().ok())
                .unwrap_or(OCTET_STREAM)
                .to_owned();
            Ok(HelperReply {
                status: 200,
                content_type,
                body,
            })
        })
    }
}

/// The realtime port of a compat provider whose session is the OpenAI wire at its own base URL
/// ([`WIRE_REALTIME_PROVIDERS`]): the session is OpenAI's ([`dial`]) below the deployment's base
/// URL, and every other port of the provider stays the compat adapter's, which also describes,
/// credits and bounds it. The window billing of the session is the session engine's (xai voice is
/// gateway metered, ruling 176).
pub struct WireRealtime {
    sockets: Arc<dyn SocketDialer>,
    compat: Arc<dyn CostBoundProvider>,
}

/// The compat ports with the OpenAI-wire realtime port joined to each provider of
/// [`WIRE_REALTIME_PROVIDERS`]; every other port of `ports` is returned as it is.
pub fn joined(ports: Vec<ProviderPorts>, sockets: &Arc<dyn SocketDialer>) -> Vec<ProviderPorts> {
    ports
        .into_iter()
        .map(|port| {
            if WIRE_REALTIME_PROVIDERS.contains(&port.provider().id().0.as_str()) {
                join(port, Arc::clone(sockets))
            } else {
                port
            }
        })
        .collect()
}

/// `compat` joined with the realtime port: the compat adapter stays the base, the realtime port is
/// the one family it adds.
fn join(compat: ProviderPorts, sockets: Arc<dyn SocketDialer>) -> ProviderPorts {
    let realtime = Arc::new(WireRealtime {
        sockets,
        compat: Arc::clone(&compat.bound),
    });
    let families = ProviderPorts {
        chat: None,
        messages: None,
        responses: None,
        completions: None,
        embeddings: None,
        count_tokens: None,
        models: None,
        families: FamilyPorts {
            realtime: Some(Arc::clone(&realtime) as Arc<dyn RealtimeProvider>),
            ..FamilyPorts::default()
        },
        bound: realtime,
    };
    compat.join(families)
}

impl Provider for WireRealtime {
    fn id(&self) -> ProviderId {
        self.compat.id()
    }

    fn capabilities(&self, d: &DeploymentView<'_>) -> Capabilities {
        self.compat.capabilities(d)
    }

    fn credentials_for(&self, key: &SecretValue) -> Option<ResolvedCredentials> {
        self.compat.credentials_for(key)
    }

    fn takes_stored_api_key(&self) -> bool {
        self.compat.takes_stored_api_key()
    }

    fn host_credentials<'a>(
        &'a self,
        d: &'a DeploymentRow,
    ) -> Option<BoxFuture<'a, Result<ResolvedCredentials, TokenSourceError>>> {
        self.compat.host_credentials(d)
    }

    fn proven_zero_statuses(&self, d: &DeploymentView<'_>) -> BTreeSet<u16> {
        self.compat.proven_zero_statuses(d)
    }
}

impl CostBoundProvider for WireRealtime {
    /// A session is bounded per window by the session engine; every request that reaches a cost
    /// bound is the compat adapter's.
    fn bound(
        &self,
        d: &DeploymentView<'_>,
        req: &FrozenRequest,
        price: &PriceVersion,
    ) -> Result<UpperBound, Unboundable> {
        self.compat.bound(d, req, price)
    }
}

impl RealtimeProvider for WireRealtime {
    /// The session at `{base}/realtime`. Only the provider's own header key goes upstream (the
    /// reference sends `Authorization: Bearer` and nothing else); any other credential kind is
    /// refused before anything is dialed.
    fn connect<'a>(
        &'a self,
        d: &'a DeploymentView<'a>,
        c: &'a ResolvedCredentials,
        open: SessionOpen,
    ) -> BoxFuture<'a, Result<UpstreamSession, UpstreamError>> {
        Box::pin(async move {
            if !matches!(c, ResolvedCredentials::Header { .. }) {
                tracing::error!(deployment = %d.row.id, "wire_realtime_credential_kind_refused");
                return Err(refused(UpstreamErrorClass::Auth));
            }
            let url = session_url(api_root(d.base_url, &[])?, d, &open)?;
            dial(&*self.sockets, d, c, url, open).await
        })
    }
}
