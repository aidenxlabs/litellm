//! The authorization server routes of the data plane (design §8.10.12, plan P7 Tasks 25 to 27).
//!
//! No gateway key is needed; every route is limited per client address and answers with
//! `Cache-Control: no-store`. Errors on the token, registration and device endpoints are RFC 6749
//! bodies. The external base is the configured `public_base_url`: a `Host` header never picks an
//! issuer, a redirect or a metadata URL, and without the configuration every route answers 503.
//! A browser step needs a gateway login session; an unsafe one also needs the CSRF header or
//! form field to equal the CSRF cookie. The one exception is the upstream redirect to
//! `/callback` of an aggregate flow, which is cross-site and so is bound to the `SameSite=Lax`
//! flow handle and the user the flow stores. The redirect back of an authorization only a session
//! may continue (a user's own, a bridged one) is sent once through a page of this origin, which the
//! `SameSite=Strict` session cookie follows. Pages are small server rendered HTML with no script, a
//! `default-src 'none'` policy and every dynamic value escaped.

use std::net::IpAddr;
use std::sync::Arc;

use axum::Router;
use axum::extract::rejection::PathRejection;
use axum::extract::{FromRequestParts, Path, Request, State};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use cookie::{Cookie, SameSite};
use http::header::{CACHE_CONTROL, CONTENT_SECURITY_POLICY, CONTENT_TYPE, REFRESH, SET_COOKIE};
use http::request::Parts;
use http::{HeaderValue, StatusCode};
use litellm_app::auth::AuthError;
use litellm_app::identity::sessions::SessionFlows;
use litellm_app::oauth::authorize::{
    AuthorizeFailure, AuthorizeRequest, AuthorizeStep, OwnOutcome, ResourceAuth, SessionFlow,
    UpstreamResult,
};
use litellm_app::oauth::bridge::{BridgedTokens, is_bridge_code, is_bridge_refresh};
use litellm_app::oauth::byok::ByokRequest;
use litellm_app::oauth::exchange::{ClientAuth, JWT_BEARER, TOKEN_EXCHANGE, basic_credentials};
use litellm_app::oauth::grants::IssuedTokens;
use litellm_app::oauth::token::CodeExchange;
use litellm_app::oauth::{OAuthConfig, OAuthError, OAuthFlows};
use litellm_app::ops::edge::{IpGate, IpVerdict};
use litellm_app::platform::acting_user;
use litellm_domain::ids::{McpServerId, TeamId, UserId};
use litellm_domain::mcp::session::RouteScope;
use litellm_domain::oauth::client::RegistrationRequest;
use litellm_util::secret::SecretValue;
use serde::Serialize;
use serde_json::Value;

use crate::admin::extract::AdminAuthority;
use crate::admin::shape;
use crate::session::{CookieConfig, PublicEdge, public_context, read_cookies};
use crate::session::{form_pairs, only};

const FLOW_COOKIE: &str = "litellm_oauth_flow";
/// Marks a callback that already passed through the page of this origin, so it passes only once.
const RESUMED_PARAM: &str = "resumed";
/// The query parameter that tells the console how a user's own authorization ended.
const OWN_OUTCOME_PARAM: &str = "mcp_oauth";
const BODY_LIMIT: usize = 64 * 1024;
/// The path of the BYOK page flow, which is an authorization server of its own.
const BYOK_BASE: &str = "v1/mcp/oauth";
const PAGE_CSP: &str = "default-src 'none'; form-action 'self'; style-src 'unsafe-inline'";

// The shapes below are the documents the routes answer, and the OpenAPI document of the data plane
// describes them: each reply is built from its struct. The form and request structs only describe
// what the handlers read from the request by name (they have no `Serialize`, nothing builds them).

/// An RFC 6749 error body. The description is a fixed sentence, never upstream text; `slow_down`
/// (`429`) carries none.
#[derive(Serialize, utoipa::ToSchema)]
pub struct OAuthErrorBody {
    pub error: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_description: Option<String>,
}

/// The authorization server metadata of the gateway (RFC 8414), or of one relayed server's issuer.
#[derive(Serialize, utoipa::ToSchema)]
pub struct AuthorizationServerMetadata {
    pub issuer: String,
    pub authorization_endpoint: String,
    pub token_endpoint: String,
    pub registration_endpoint: String,
    pub revocation_endpoint: String,
    pub introspection_endpoint: String,
    pub device_authorization_endpoint: String,
    pub jwks_uri: String,
    pub response_types_supported: Vec<String>,
    pub grant_types_supported: Vec<String>,
    pub code_challenge_methods_supported: Vec<String>,
    pub token_endpoint_auth_methods_supported: Vec<String>,
    pub authorization_response_iss_parameter_supported: bool,
    pub client_id_metadata_document_supported: bool,
}

/// What `GET /.well-known/oauth-authorization-server/{rest}` answers: the metadata of the gateway
/// or of one relayed server, or, for `v1/mcp/oauth`, that of the BYOK page flow.
#[derive(Serialize, utoipa::ToSchema)]
#[serde(untagged)]
pub enum AuthorizationServerDocument {
    Gateway(AuthorizationServerMetadata),
    Byok(ByokAuthorizationServerMetadata),
}

/// The authorization server metadata of the BYOK page flow: its own issuer, authorization code
/// with S256 PKCE only.
#[derive(Serialize, utoipa::ToSchema)]
pub struct ByokAuthorizationServerMetadata {
    pub issuer: String,
    pub authorization_endpoint: String,
    pub token_endpoint: String,
    pub response_types_supported: Vec<String>,
    pub grant_types_supported: Vec<String>,
    pub code_challenge_methods_supported: Vec<String>,
    pub token_endpoint_auth_methods_supported: Vec<String>,
    pub authorization_response_iss_parameter_supported: bool,
}

/// Protected resource metadata (RFC 9728). A pass-through server serves the upstream's own
/// document with `resource` set to the gateway's resource URL, so it may carry further members.
#[derive(Serialize, utoipa::ToSchema)]
pub struct ProtectedResourceMetadata {
    pub resource: String,
    pub authorization_servers: Vec<String>,
    pub bearer_methods_supported: Vec<String>,
}

/// The client metadata document the gateway publishes as a client of upstream authorization
/// servers; `client_id` is this document's URL.
#[derive(Serialize, utoipa::ToSchema)]
pub struct ClientMetadataDocument {
    pub client_id: String,
    pub client_name: String,
    pub client_uri: String,
    pub redirect_uris: Vec<String>,
    pub grant_types: Vec<String>,
    pub response_types: Vec<String>,
    pub token_endpoint_auth_method: String,
}

/// What a command line client needs to log in: the endpoints of the gateway's authorization server.
#[derive(Serialize, utoipa::ToSchema)]
pub struct CliAuthContract {
    pub contract_version: u32,
    pub issuer: String,
    pub authorization_endpoint: String,
    pub token_endpoint: String,
    pub device_authorization_endpoint: String,
    pub revocation_endpoint: String,
    pub code_challenge_methods_supported: Vec<String>,
}

/// One public key of the gateway's token signing keys (Ed25519, RFC 8037).
#[derive(Serialize, utoipa::ToSchema)]
pub struct JsonWebKey {
    pub kty: String,
    pub crv: String,
    pub x: String,
    pub kid: String,
    pub alg: String,
    #[serde(rename = "use")]
    pub use_: String,
}

/// The public keys the gateway signs its tokens with (a JWK Set). The authorization service builds
/// the document; this shape names what it holds.
#[derive(Serialize, utoipa::ToSchema)]
pub struct JwksDocument {
    pub keys: Vec<JsonWebKey>,
}

/// One public key a `jwt_signer` MCP server's upstream tokens are signed with (RSA, `RS256`,
/// RFC 7518 section 6.3). Never private material.
#[derive(Serialize, utoipa::ToSchema)]
pub struct RsaJsonWebKey {
    pub kty: String,
    pub n: String,
    pub e: String,
    pub kid: String,
    pub alg: String,
    #[serde(rename = "use")]
    pub use_: String,
}

/// The public keys of one `jwt_signer` MCP server (a JWK Set): its current key, its next key and
/// its retired keys still inside the overlap window. The signing service builds the document;
/// this shape names what it holds.
#[derive(Serialize, utoipa::ToSchema)]
pub struct ServerJwksDocument {
    pub keys: Vec<RsaJsonWebKey>,
}

/// The body of a dynamic client registration (RFC 7591); the handler reads the three members
/// leniently, so a member of another type is ignored.
#[derive(utoipa::ToSchema)]
pub struct ClientRegistrationRequest {
    pub redirect_uris: Vec<String>,
    pub client_name: Option<String>,
    pub software_id: Option<String>,
}

/// The registered client (RFC 7591): a public client that uses the authorization code and refresh
/// token grants.
#[derive(Serialize, utoipa::ToSchema)]
pub struct ClientRegistrationReply {
    pub client_id: String,
    pub redirect_uris: Vec<String>,
    pub client_name: Option<String>,
    pub token_endpoint_auth_method: String,
    pub grant_types: Vec<String>,
    pub response_types: Vec<String>,
}

/// The form of `POST /token`: `grant_type` picks the members that are read. `authorization_code`
/// takes `code`, `code_verifier`, `redirect_uri`; `refresh_token` takes `refresh_token`;
/// `urn:ietf:params:oauth:grant-type:device_code` takes `device_code`;
/// `urn:ietf:params:oauth:grant-type:jwt-bearer` takes `assertion`;
/// `urn:ietf:params:oauth:grant-type:token-exchange` takes `subject_token` and
/// `subject_token_type`. The two assertion grants authenticate the client with HTTP Basic or with
/// `client_id` and `client_secret`.
#[derive(utoipa::ToSchema)]
pub struct TokenRequestForm {
    pub grant_type: String,
    pub client_id: Option<String>,
    #[schema(format = Password)]
    pub client_secret: Option<String>,
    #[schema(format = Password)]
    pub code: Option<String>,
    #[schema(format = Password)]
    pub code_verifier: Option<String>,
    pub redirect_uri: Option<String>,
    #[schema(format = Password)]
    pub refresh_token: Option<String>,
    #[schema(format = Password)]
    pub device_code: Option<String>,
    #[schema(format = Password)]
    pub assertion: Option<String>,
    #[schema(format = Password)]
    pub subject_token: Option<String>,
    pub subject_token_type: Option<String>,
    pub scope: Option<String>,
}

/// A token response (RFC 6749 section 5.1). A bridged authorization omits `refresh_token` when the
/// upstream issued none and `scope` when it is empty; only a token exchange carries
/// `issued_token_type` (RFC 8693).
#[derive(Serialize, utoipa::ToSchema)]
pub struct TokenReply {
    #[schema(format = Password)]
    pub access_token: String,
    pub token_type: String,
    pub expires_in: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(format = Password)]
    pub refresh_token: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub issued_token_type: Option<String>,
}

/// The form of `POST /oauth/device_authorization` (RFC 8628).
#[derive(utoipa::ToSchema)]
pub struct DeviceAuthorizationForm {
    pub client_id: String,
    pub scope: Option<String>,
}

/// The device authorization response (RFC 8628 section 3.2).
#[derive(Serialize, utoipa::ToSchema)]
pub struct DeviceAuthorizationReply {
    #[schema(format = Password)]
    pub device_code: String,
    pub user_code: String,
    pub verification_uri: String,
    /// Only when `oauth.device_verification_uri_complete` is on; omitted otherwise.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub verification_uri_complete: Option<String>,
    pub expires_in: u64,
    pub interval: u64,
}

/// The form of `POST /revoke` (RFC 7009).
#[derive(utoipa::ToSchema)]
pub struct TokenRevocationForm {
    #[schema(format = Password)]
    pub token: String,
}

/// The form of `POST /introspect` (RFC 7662).
#[derive(utoipa::ToSchema)]
pub struct TokenIntrospectionForm {
    #[schema(format = Password)]
    pub token: String,
}

/// The introspection of an active token.
#[derive(Serialize, utoipa::ToSchema)]
pub struct ActiveIntrospection {
    pub active: bool,
    pub token_type: String,
    pub sub: Option<String>,
    pub client_id: Option<String>,
    pub scope: Option<String>,
    pub exp: Option<i64>,
}

/// The introspection of a token that is not active, unknown or not the caller's to see.
#[derive(Serialize, utoipa::ToSchema)]
pub struct InactiveIntrospection {
    pub active: bool,
}

/// The introspection answer (RFC 7662): an active token with its claims, or `{"active": false}`.
#[derive(Serialize, utoipa::ToSchema)]
#[serde(untagged)]
pub enum IntrospectionReply {
    Active(ActiveIntrospection),
    Inactive(InactiveIntrospection),
}

/// The form of the connection step of the authorization page flow: the server to connect.
#[derive(utoipa::ToSchema)]
pub struct AuthorizeConnectForm {
    pub csrf: String,
    pub server: String,
}

/// The form that completes the authorization page flow; `team` picks the team when the user has
/// several.
#[derive(utoipa::ToSchema)]
pub struct AuthorizeCompleteForm {
    pub csrf: String,
    pub team: Option<String>,
}

/// The form of the device verification page: `decision` is `approve` or `deny`.
#[derive(utoipa::ToSchema)]
pub struct DeviceDecisionForm {
    pub csrf: String,
    pub user_code: String,
    pub team: Option<String>,
    pub decision: String,
}

/// The form of the BYOK key page: the key the user types and the authorization request it belongs
/// to (the request parameters of `GET /v1/mcp/oauth/authorize`).
#[derive(utoipa::ToSchema)]
pub struct ByokAuthorizeForm {
    pub csrf: String,
    pub server_id: String,
    pub client_id: String,
    pub redirect_uri: String,
    pub code_challenge: String,
    pub code_challenge_method: String,
    pub state: Option<String>,
    #[schema(format = Password)]
    pub api_key: String,
}

fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| (*item).to_owned()).collect()
}

/// The per-address throttles of the authorization server routes, kept in the shared limiter
/// (an IPv6 address counted with its /64).
#[derive(Clone)]
pub struct OAuthGates {
    /// Every route but dynamic client registration.
    pub routes: Arc<dyn IpGate>,
    /// Dynamic client registration (`/register`, `/{server}/register`), a budget of its own.
    pub register: Arc<dyn IpGate>,
}

struct OAuthState<S, A> {
    service: Arc<S>,
    sessions: Arc<A>,
    gates: OAuthGates,
    edge: PublicEdge,
}

impl<S, A> Clone for OAuthState<S, A> {
    fn clone(&self) -> Self {
        OAuthState {
            service: Arc::clone(&self.service),
            sessions: Arc::clone(&self.sessions),
            gates: self.gates.clone(),
            edge: self.edge.clone(),
        }
    }
}

pub fn router<S: OAuthFlows, A: SessionFlows>(
    service: Arc<S>,
    sessions: Arc<A>,
    gates: OAuthGates,
    edge: PublicEdge,
) -> Router {
    let state = OAuthState {
        service,
        sessions,
        gates,
        edge,
    };
    Router::new()
        .route(
            "/.well-known/oauth-authorization-server",
            get(authorization_server::<S, A>),
        )
        .route(
            "/.well-known/oauth-authorization-server/{*rest}",
            get(authorization_server::<S, A>),
        )
        .route(
            "/.well-known/openid-configuration",
            get(authorization_server::<S, A>),
        )
        .route(
            "/.well-known/oauth-protected-resource",
            get(protected_resource::<S, A>),
        )
        .route(
            "/.well-known/oauth-protected-resource/{*rest}",
            get(protected_resource::<S, A>),
        )
        .route("/.well-known/jwks.json", get(jwks::<S, A>))
        .route(
            "/.well-known/mcp-servers/{server_id}/jwks.json",
            get(server_jwks::<S, A>),
        )
        .route("/oauth/client-metadata.json", get(client_metadata::<S, A>))
        .route("/.well-known/litellm-cli-auth", get(cli_contract::<S, A>))
        .route("/register", post(register::<S, A>))
        .route("/authorize", get(authorize::<S, A>))
        .route("/authorize/mcp-session", get(authorize::<S, A>))
        .route("/authorize/flow", get(flow_page::<S, A>))
        .route("/authorize/connect", post(connect::<S, A>))
        .route("/authorize/complete", post(complete::<S, A>))
        .route("/callback", get(callback::<S, A>))
        .route("/token", post(token::<S, A>))
        .route("/revoke", post(revoke::<S, A>))
        .route("/oauth/device_authorization", post(device_start::<S, A>))
        .route(
            "/authorize/device",
            get(device_page::<S, A>).post(device_decide::<S, A>),
        )
        .route(
            "/v1/mcp/oauth/authorize",
            get(byok_page::<S, A>).post(byok_submit::<S, A>),
        )
        .route("/v1/mcp/oauth/token", post(byok_token::<S, A>))
        .route(
            "/v1/mcp/oauth/protected-resource",
            get(byok_resource::<S, A>),
        )
        .route("/{server}/authorize", get(authorize::<S, A>))
        .route("/{server}/token", post(token::<S, A>))
        .route("/{server}/register", post(register::<S, A>))
        .route_layer(axum::middleware::from_fn(crate::inbound::public_body))
        .with_state(state)
}

/// Admits the request of the resolved client address against the routes' budget or answers
/// `429` (`503` while the shared counter cannot be read).
struct Admitted(litellm_app::auth::RequestContext);

impl<S: Send + Sync + 'static, A: Send + Sync + 'static> FromRequestParts<OAuthState<S, A>>
    for Admitted
{
    type Rejection = Response;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &OAuthState<S, A>,
    ) -> Result<Admitted, Response> {
        let ctx = public_context(parts, &state.edge, parts.uri.path()).map_err(|early| *early)?;
        admit_address(state.gates.routes.as_ref(), ctx.client_ip)
            .await
            .map_err(|refused| *refused)?;
        Ok(Admitted(ctx))
    }
}

/// As [`Admitted`], against the budget of dynamic client registration.
struct RegisterAdmitted;

impl<S: Send + Sync + 'static, A: Send + Sync + 'static> FromRequestParts<OAuthState<S, A>>
    for RegisterAdmitted
{
    type Rejection = Response;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &OAuthState<S, A>,
    ) -> Result<RegisterAdmitted, Response> {
        let ctx = public_context(parts, &state.edge, parts.uri.path()).map_err(|early| *early)?;
        admit_address(state.gates.register.as_ref(), ctx.client_ip)
            .await
            .map_err(|refused| *refused)?;
        Ok(RegisterAdmitted)
    }
}

/// Counts the request of `ip` in `gate`: the `429` when the address is over its budget, the `503`
/// when the counter cannot be read (fail closed).
async fn admit_address(gate: &dyn IpGate, ip: IpAddr) -> Result<(), Box<Response>> {
    match gate.check(ip).await {
        IpVerdict::Admit => Ok(()),
        IpVerdict::Limited { retry_after } => {
            let mut response = oauth_refusal(StatusCode::TOO_MANY_REQUESTS, "slow_down");
            let wait = retry_after.map_or(60, |wait| wait.as_secs().max(1));
            response
                .headers_mut()
                .insert(http::header::RETRY_AFTER, HeaderValue::from(wait));
            Err(Box::new(response))
        }
        IpVerdict::Unavailable => Err(Box::new(oauth_refusal(
            StatusCode::SERVICE_UNAVAILABLE,
            "temporarily_unavailable",
        ))),
    }
}

/// An RFC 6749 error body with `code` and no description.
fn oauth_refusal(status: StatusCode, code: &str) -> Response {
    no_store(
        (
            status,
            [(CONTENT_TYPE, "application/json")],
            shape(&OAuthErrorBody {
                error: code.to_owned(),
                error_description: None,
            })
            .to_string(),
        )
            .into_response(),
    )
}

fn no_store(mut response: Response) -> Response {
    response
        .headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

fn json_ok(body: &Value) -> Response {
    no_store(
        (
            StatusCode::OK,
            [(CONTENT_TYPE, "application/json")],
            body.to_string(),
        )
            .into_response(),
    )
}

/// An RFC 6749 error body. The description is a fixed sentence, never upstream text.
fn error_body(error: &OAuthError) -> Response {
    let mut response = no_store(
        (
            error.kind.status(),
            [(CONTENT_TYPE, "application/json")],
            shape(&OAuthErrorBody {
                error: error.kind.code().to_owned(),
                error_description: Some(error.description.to_owned()),
            })
            .to_string(),
        )
            .into_response(),
    );
    if error.kind.status() == StatusCode::UNAUTHORIZED {
        response.headers_mut().insert(
            "www-authenticate",
            HeaderValue::from_static("Basic realm=\"oauth\""),
        );
    }
    response
}

fn escape(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for c in raw.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            other => out.push(other),
        }
    }
    out
}

fn page(status: StatusCode, title: &str, body: &str) -> Response {
    let html = format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><title>{}</title></head><body><h1>{}</h1>{}</body></html>",
        escape(title),
        escape(title),
        body
    );
    let mut response =
        no_store((status, [(CONTENT_TYPE, "text/html; charset=utf-8")], html).into_response());
    response
        .headers_mut()
        .insert(CONTENT_SECURITY_POLICY, HeaderValue::from_static(PAGE_CSP));
    response
}

fn error_page(error: &OAuthError) -> Response {
    page(
        error.kind.status(),
        "Authorization error",
        &format!("<p>{}</p>", escape(error.description)),
    )
}

fn redirect(to: &str) -> Response {
    crate::session::redirect(StatusCode::SEE_OTHER, to)
}

/// Every route needs the configured external base; without it the answer is 503.
// The error is the reply itself, built once on the way out of the request.
#[allow(clippy::result_large_err)]
fn configured<S: OAuthFlows>(service: &S) -> Result<(), Response> {
    if service.config().public_base.host_str().is_some() {
        Ok(())
    } else {
        Err(no_store(StatusCode::SERVICE_UNAVAILABLE.into_response()))
    }
}

/// The authorization server metadata of the gateway, or of one server's relay when the path names
/// a server whose authorization is relayed (`/.well-known/oauth-authorization-server/{server}`).
async fn authorization_server<S: OAuthFlows, A: SessionFlows>(
    State(st): State<OAuthState<S, A>>,
    _admitted: Admitted,
    path: Option<Path<String>>,
) -> Response {
    if let Err(response) = configured(st.service.as_ref()) {
        return response;
    }
    let cfg = st.service.config();
    let rest = path.map(|Path(rest)| rest).unwrap_or_default();
    // The path-appended forms of a resource URL (`mcp/{name}`, `{name}/mcp`) name the same server
    // as the bare name does, as they do for the protected resource document.
    let trimmed = rest.trim_matches('/');
    // Behind a root path the BYOK document is also published under that root, which is the path
    // of `public_base_url` only, never anything the request carries; any other root falls through
    // to the server lookup and answers as an unknown name does.
    if under_base_root(cfg, trimmed) == Some(BYOK_BASE) {
        return json_ok(&byok_metadata(cfg));
    }
    let named = trimmed
        .strip_prefix("mcp/")
        .or_else(|| trimmed.strip_suffix("/mcp"))
        .unwrap_or(trimmed);
    let prefix = match named {
        BYOK_BASE => return json_ok(&byok_metadata(cfg)),
        "" | "mcp" => String::new(),
        name => {
            let scope = RouteScope::Server(name.to_owned());
            if st.service.resource_public(&scope)
                && st.service.resource_auth(&scope) == ResourceAuth::Relay
            {
                format!("{name}/")
            } else {
                return no_store(StatusCode::NOT_FOUND.into_response());
            }
        }
    };
    let url = |tail: &str| cfg.url(&format!("{prefix}{tail}"));
    let issuer = if prefix.is_empty() {
        cfg.issuer()
    } else {
        url("").trim_end_matches('/').to_owned()
    };
    json_ok(&shape(&AuthorizationServerMetadata {
        issuer,
        authorization_endpoint: url("authorize"),
        token_endpoint: url("token"),
        registration_endpoint: url("register"),
        revocation_endpoint: cfg.url("revoke"),
        introspection_endpoint: cfg.url("introspect"),
        device_authorization_endpoint: cfg.url("oauth/device_authorization"),
        jwks_uri: cfg.url(".well-known/jwks.json"),
        response_types_supported: strings(&["code"]),
        grant_types_supported: strings(&[
            "authorization_code",
            "refresh_token",
            "urn:ietf:params:oauth:grant-type:device_code",
        ]),
        code_challenge_methods_supported: strings(&["S256"]),
        token_endpoint_auth_methods_supported: strings(&["none"]),
        authorization_response_iss_parameter_supported: true,
        client_id_metadata_document_supported: true,
    }))
}

/// The resource a protected resource metadata request names: the aggregate (`""`, `mcp`), one
/// server by the legacy `mcp/{server}` form, or an exact resource path such as `{server}/mcp`.
fn resource_of_well_known(
    rest: &str,
    cfg: &litellm_app::oauth::OAuthConfig,
) -> Result<(RouteScope, String), OAuthError> {
    let rest = rest.trim_matches('/');
    let path = match rest.split('/').collect::<Vec<_>>().as_slice() {
        [""] | ["mcp"] => "mcp".to_owned(),
        ["mcp", server] => format!("{server}/mcp"),
        _ => rest.to_owned(),
    };
    let resource = cfg.url(&path);
    litellm_app::oauth::authorize::resource_route(&resource, cfg).map(|scope| (scope, resource))
}

/// The protected resource metadata of one route (RFC 9728): the aggregate and gateway
/// authenticated servers point at the gateway's authorization server, a relayed server at its
/// per-server issuer, a passthrough server serves the upstream's own document under the
/// gateway's resource URL.
async fn protected_resource<S: OAuthFlows, A: SessionFlows>(
    State(st): State<OAuthState<S, A>>,
    _admitted: Admitted,
    path: Option<Path<String>>,
) -> Response {
    if let Err(response) = configured(st.service.as_ref()) {
        return response;
    }
    let cfg = st.service.config();
    let rest = path.map(|Path(rest)| rest).unwrap_or_default();
    let (scope, resource) = match resource_of_well_known(&rest, cfg) {
        Ok(found) => found,
        Err(error) => return error_body(&error),
    };
    if !st.service.resource_public(&scope) {
        return error_body(&OAuthError::new(
            litellm_app::oauth::OAuthErrorKind::InvalidTarget,
            "the resource is not served here",
        ));
    }
    let relay_issuer = |scope: &RouteScope| match scope {
        RouteScope::Server(name) => cfg.url(name),
        RouteScope::Aggregate | RouteScope::Proxy | RouteScope::Toolset(_) => cfg.issuer(),
    };
    let describe = |resource: String, issuer: String| {
        json_ok(&shape(&ProtectedResourceMetadata {
            resource,
            authorization_servers: vec![issuer],
            bearer_methods_supported: strings(&["header"]),
        }))
    };
    match st.service.resource_auth(&scope) {
        ResourceAuth::Gateway => describe(resource, cfg.issuer()),
        ResourceAuth::Relay => describe(resource, relay_issuer(&scope)),
        ResourceAuth::Passthrough { metadata, org } => {
            match st.service.passthrough_document(&metadata, org).await {
                Ok(Value::Object(mut document)) => {
                    document.insert("resource".to_owned(), Value::String(resource));
                    json_ok(&Value::Object(document))
                }
                Ok(_) => error_body(&OAuthError::unavailable()),
                Err(error) => error_body(&error),
            }
        }
    }
}

/// The client metadata document the gateway publishes as a client of upstream authorization
/// servers (`client_id` is this document's URL), which needs an HTTPS external base.
async fn client_metadata<S: OAuthFlows, A: SessionFlows>(
    State(st): State<OAuthState<S, A>>,
    _admitted: Admitted,
) -> Response {
    if let Err(response) = configured(st.service.as_ref()) {
        return response;
    }
    let cfg = st.service.config();
    if cfg.public_base.scheme() != "https" {
        return no_store(StatusCode::SERVICE_UNAVAILABLE.into_response());
    }
    json_ok(&shape(&ClientMetadataDocument {
        client_id: cfg.url("oauth/client-metadata.json"),
        client_name: "LiteLLM Gateway".to_owned(),
        client_uri: cfg.issuer(),
        redirect_uris: vec![cfg.callback_url()],
        grant_types: strings(&["authorization_code", "refresh_token"]),
        response_types: strings(&["code"]),
        token_endpoint_auth_method: "none".to_owned(),
    }))
}

async fn jwks<S: OAuthFlows, A: SessionFlows>(
    State(st): State<OAuthState<S, A>>,
    _admitted: Admitted,
) -> Response {
    json_ok(&st.service.jwks().await)
}

/// The JWK Set of one MCP server's upstream signing keys (design §8.10.9 E-JWT-3, user ruling
/// 2026-12-05): public, no principal. Only an active `jwt_signer` server has one. A malformed id,
/// an unknown id and every other server get the same empty `404`, and none of them reaches the key
/// store, so the reply does not tell which it was.
async fn server_jwks<S: OAuthFlows, A: SessionFlows>(
    State(st): State<OAuthState<S, A>>,
    _admitted: Admitted,
    path: Result<Path<String>, PathRejection>,
) -> Response {
    let server = path
        .ok()
        .and_then(|Path(raw)| raw.parse::<McpServerId>().ok());
    let document = match server {
        Some(server) => st.service.server_jwks(server).await,
        None => None,
    };
    match document {
        Some(document) => json_ok(&document),
        None => no_store(StatusCode::NOT_FOUND.into_response()),
    }
}

async fn cli_contract<S: OAuthFlows, A: SessionFlows>(
    State(st): State<OAuthState<S, A>>,
    _admitted: Admitted,
) -> Response {
    if let Err(response) = configured(st.service.as_ref()) {
        return response;
    }
    let cfg = st.service.config();
    json_ok(&shape(&CliAuthContract {
        contract_version: 1,
        issuer: cfg.issuer(),
        authorization_endpoint: cfg.url("authorize"),
        token_endpoint: cfg.url("token"),
        device_authorization_endpoint: cfg.url("oauth/device_authorization"),
        revocation_endpoint: cfg.url("revoke"),
        code_challenge_methods_supported: strings(&["S256"]),
    }))
}

async fn register<S: OAuthFlows, A: SessionFlows>(
    State(st): State<OAuthState<S, A>>,
    _admitted: RegisterAdmitted,
    path: Option<Path<String>>,
    request: Request,
) -> Response {
    if let Err(response) = configured(st.service.as_ref()) {
        return response;
    }
    if let Some(Path(server)) = path
        && let Err(error) = st
            .service
            .registration_allowed(&RouteScope::Server(server))
            .await
    {
        return error_body(&error);
    }
    let (parts, body) = request.into_parts();
    let parsed: Result<Value, _> = match crate::session::read_body(body, BODY_LIMIT).await {
        Ok(bytes) if crate::session::is_json(&parts.headers) => serde_json::from_slice(&bytes),
        Ok(_) => {
            return error_body(&OAuthError::invalid_request("a JSON body is required"));
        }
        Err(early) => return *early,
    };
    let Ok(doc) = parsed else {
        return error_body(&OAuthError::invalid_request("the body is not JSON"));
    };
    let text = |name: &str| doc.get(name).and_then(Value::as_str).map(str::to_owned);
    let redirect_uris = doc
        .get("redirect_uris")
        .and_then(Value::as_array)
        .map(|uris| {
            uris.iter()
                .filter_map(|uri| uri.as_str().map(str::to_owned))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    match st
        .service
        .register(RegistrationRequest {
            redirect_uris,
            client_name: text("client_name"),
            software_id: text("software_id"),
        })
        .await
    {
        Ok(client) => {
            let mut response = json_ok(&shape(&ClientRegistrationReply {
                client_id: client.client_id.to_string(),
                redirect_uris: client.redirect_uris,
                client_name: client.client_name,
                token_endpoint_auth_method: "none".to_owned(),
                grant_types: strings(&["authorization_code", "refresh_token"]),
                response_types: strings(&["code"]),
            }));
            *response.status_mut() = StatusCode::CREATED;
            response
        }
        Err(error) => error_body(&error),
    }
}

/// The user of the login session behind the cookies, `None` for a caller without a usable session.
/// A session store that cannot answer is the `temporarily_unavailable` page, never an anonymous
/// caller (reaudit S15): the cause is logged once by [`OAuthError::from_cause`].
async fn session_user<S: OAuthFlows, A: SessionFlows>(
    st: &OAuthState<S, A>,
    parts: &Parts,
    ctx: &litellm_app::auth::RequestContext,
    unsafe_method: bool,
    csrf_field: Option<&str>,
) -> Result<Option<UserId>, Box<Response>> {
    let cookies = read_cookies(&parts.headers, &st.edge.cookies);
    let Some(session) = cookies.session.as_ref() else {
        return Ok(None);
    };
    let header = parts
        .headers
        .get(crate::session::CSRF_HEADER)
        .and_then(|v| v.to_str().ok())
        .or(csrf_field)
        .map(SecretValue::new);
    match st
        .sessions
        .authenticate(
            session,
            header.as_ref(),
            cookies.csrf.as_ref(),
            unsafe_method,
            ctx,
        )
        .await
    {
        Ok(actor) => Ok(acting_user(&actor)),
        Err(error @ (AuthError::NotReady | AuthError::Unavailable | AuthError::Persistence(_))) => {
            Err(Box::new(error_page(&OAuthError::from_cause(&error))))
        }
        Err(_) => Ok(None),
    }
}

fn flow_cookie(handle: &SecretValue, cfg: &CookieConfig, ttl_secs: i64) -> String {
    let mut cookie = Cookie::build((FLOW_COOKIE, handle.expose().to_owned()))
        .http_only(true)
        .secure(cfg.secure)
        .same_site(SameSite::Lax)
        .path("/")
        .build();
    cookie.set_max_age(cookie::time::Duration::seconds(ttl_secs));
    cookie.to_string()
}

fn flow_handle(parts: &Parts) -> Option<SecretValue> {
    crate::session::single_cookie(&parts.headers, FLOW_COOKIE)
}

fn route_of_path(path: &str) -> RouteScope {
    match path
        .trim_matches('/')
        .split('/')
        .collect::<Vec<_>>()
        .as_slice()
    {
        [server, "authorize" | "token"] if *server != "authorize" => {
            RouteScope::Server((*server).to_owned())
        }
        _ => RouteScope::Aggregate,
    }
}

async fn authorize<S: OAuthFlows, A: SessionFlows>(
    State(st): State<OAuthState<S, A>>,
    Admitted(ctx): Admitted,
    parts: Parts,
) -> Response {
    if let Err(response) = configured(st.service.as_ref()) {
        return response;
    }
    let pairs = form_pairs(parts.uri.query().unwrap_or_default().as_bytes());
    let get = |name: &str| only(&pairs, name).map(str::to_owned);
    let request = AuthorizeRequest {
        response_type: get("response_type"),
        client_id: get("client_id"),
        redirect_uri: get("redirect_uri"),
        state: get("state"),
        code_challenge: get("code_challenge"),
        code_challenge_method: get("code_challenge_method"),
        scope: get("scope"),
        resource: get("resource"),
        route: route_of_path(parts.uri.path()),
        team: get("team"),
    };
    let user = match session_user(&st, &parts, &ctx, false, None).await {
        Ok(user) => user,
        Err(page) => return *page,
    };
    match st.service.authorize_start(request, user).await {
        Ok(AuthorizeStep::NeedsLogin) => {
            let back = parts
                .uri
                .path_and_query()
                .map_or("/authorize", |pq| pq.as_str());
            let login = format!("/login?return_to={}", urlencode(back));
            redirect(&login)
        }
        Ok(AuthorizeStep::Flow { handle }) => {
            let ttl = i64::try_from(st.service.config().flow_ttl.as_secs()).unwrap_or(600);
            let mut response = redirect("/authorize/flow");
            if let Ok(value) = HeaderValue::try_from(flow_cookie(&handle, &st.edge.cookies, ttl)) {
                response.headers_mut().append(SET_COOKIE, value);
            }
            response
        }
        Ok(AuthorizeStep::Upstream { to }) => redirect(to.as_str()),
        Err(AuthorizeFailure::Redirect(to)) => redirect(&to),
        Err(AuthorizeFailure::Page(error)) => error_page(&error),
    }
}

fn urlencode(raw: &str) -> String {
    url::form_urlencoded::byte_serialize(raw.as_bytes()).collect()
}

async fn flow_page<S: OAuthFlows, A: SessionFlows>(
    State(st): State<OAuthState<S, A>>,
    Admitted(ctx): Admitted,
    parts: Parts,
) -> Response {
    // With a console configured the console serves the page (plan OD-1): the one redirect target
    // is the configured console, never a value of the request.
    if let Some(console) = st.service.config().console_flow_url() {
        return no_store(crate::session::redirect(
            StatusCode::FOUND,
            console.as_str(),
        ));
    }
    let user = match session_user(&st, &parts, &ctx, false, None).await {
        Ok(user) => user,
        Err(page) => return *page,
    };
    let (Some(user), Some(handle)) = (user, flow_handle(&parts)) else {
        return error_page(&OAuthError::access_denied("sign in again"));
    };
    let view = match st.service.flow_page(&handle, user).await {
        Ok(view) => view,
        Err(error) => return error_page(&error),
    };
    let csrf = read_cookies(&parts.headers, &st.edge.cookies)
        .csrf
        .map(|c| c.expose().to_owned())
        .unwrap_or_default();
    let mut body = format!(
        "<p>{} asks to connect with scopes: {}</p>",
        escape(&view.client_name),
        escape(&view.scopes.join(" "))
    );
    for server in &view.servers {
        let state = if server.connected {
            "connected"
        } else {
            "needs authorization"
        };
        body.push_str(&format!(
            "<form method=\"post\" action=\"/authorize/connect\"><input type=\"hidden\" name=\"csrf\" value=\"{}\"><input type=\"hidden\" name=\"server\" value=\"{}\"><span>{} ({})</span> <button>Connect</button></form>",
            escape(&csrf),
            server.id,
            escape(&server.name),
            state
        ));
    }
    body.push_str(&format!(
        "<form method=\"post\" action=\"/authorize/complete\"><input type=\"hidden\" name=\"csrf\" value=\"{}\">",
        escape(&csrf)
    ));
    if view.teams.len() > 1 {
        body.push_str("<select name=\"team\">");
        for team in &view.teams {
            body.push_str(&format!(
                "<option value=\"{}\">{}</option>",
                team.id,
                escape(&team.name)
            ));
        }
        body.push_str("</select>");
    }
    body.push_str("<button>Authorize</button></form>");
    page(StatusCode::OK, "Authorize", &body)
}

// The error is the reply itself, built once on the way out of the request.
#[allow(clippy::result_large_err)]
async fn form_of(request: Request) -> Result<(Parts, Vec<(String, String)>), Response> {
    let (parts, body) = request.into_parts();
    let bytes = crate::session::read_body(body, BODY_LIMIT)
        .await
        .map_err(|early| *early)?;
    Ok((parts, form_pairs(&bytes)))
}

async fn connect<S: OAuthFlows, A: SessionFlows>(
    State(st): State<OAuthState<S, A>>,
    Admitted(ctx): Admitted,
    request: Request,
) -> Response {
    let (parts, form) = match form_of(request).await {
        Ok(ok) => ok,
        Err(response) => return response,
    };
    let user = match session_user(&st, &parts, &ctx, true, only(&form, "csrf")).await {
        Ok(user) => user,
        Err(page) => return *page,
    };
    let (Some(user), Some(handle)) = (user, flow_handle(&parts)) else {
        return error_page(&OAuthError::access_denied("sign in again"));
    };
    let Some(server) = only(&form, "server").and_then(|raw| raw.parse::<McpServerId>().ok()) else {
        return error_page(&OAuthError::invalid_request("a server is required"));
    };
    match st.service.connect(&handle, user, server).await {
        Ok(url) => redirect(url.as_str()),
        Err(error) => error_page(&error),
    }
}

async fn callback<S: OAuthFlows, A: SessionFlows>(
    State(st): State<OAuthState<S, A>>,
    Admitted(ctx): Admitted,
    parts: Parts,
) -> Response {
    let pairs = form_pairs(parts.uri.query().unwrap_or_default().as_bytes());
    let Some(state) = only(&pairs, "state") else {
        return error_page(&OAuthError::access_denied("sign in again"));
    };
    // The upstream's redirect here is cross-site, so the `SameSite=Strict` session cookie is
    // usually absent (ruling 147, D-C3b): the aggregate flow is bound to its `SameSite=Lax` flow
    // handle and the user stored in the flow, and a session the callback does carry must be that
    // user's. A session store that cannot answer is still the unavailable page, never an
    // anonymous callback (reaudit S15).
    let session = match session_user(&st, &parts, &ctx, false, None).await {
        Ok(user) => user,
        Err(page) => return *page,
    };
    let result = match (only(&pairs, "code"), only(&pairs, "error")) {
        (Some(code), None) => UpstreamResult::Code {
            code,
            state,
            issuer: only(&pairs, "iss"),
        },
        _ => UpstreamResult::Denied { state },
    };
    // A state a server draft parked belongs to that draft's creator, whichever flow cookies the
    // browser holds.
    if let Some(user) = session {
        match st.service.draft_callback(user, result).await {
            Ok(Some(to)) => return redirect(&to),
            Ok(None) => {}
            Err(error) => return error_page(&error),
        }
    }
    // Who parked the state decides, not the cookies: a browser may still hold the handle of a
    // connection flow it left.
    let flow = match st.service.session_flow(state).await {
        Ok(flow) => flow,
        Err(error) => return error_page(&error),
    };
    if let Some(flow) = flow {
        return match session {
            Some(user) => session_callback(st.service.as_ref(), flow, user, result).await,
            None => resume_callback(st.service.config(), &pairs),
        };
    }
    match (flow_handle(&parts), session) {
        (Some(handle), session) => {
            match st.service.upstream_callback(&handle, session, result).await {
                Ok(()) => continue_to_flow(),
                Err(error) => error_page(&error),
            }
        }
        (None, Some(_)) => error_page(&OAuthError::access_denied(
            "the authorization flow has ended",
        )),
        (None, None) => error_page(&OAuthError::access_denied("sign in again")),
    }
}

/// Continues an authorization that only the session of its user may continue.
async fn session_callback<S: OAuthFlows>(
    service: &S,
    flow: SessionFlow,
    user: UserId,
    result: UpstreamResult<'_>,
) -> Response {
    match flow {
        SessionFlow::Own => match service.own_callback(user, result).await {
            Ok(outcome) => own_outcome(service.config(), outcome),
            Err(error) => error_page(&error),
        },
        SessionFlow::Bridged => match service.bridge_callback(user, result).await {
            Ok(to) => redirect(&to),
            Err(error) => error_page(&error),
        },
    }
}

/// The same callback once more, from a page of this origin: the upstream's redirect is cross-site
/// and comes without the `SameSite=Strict` session cookie, a navigation this page starts is not.
/// Nothing was read or spent. One that comes back without a session has none.
fn resume_callback(config: &OAuthConfig, pairs: &[(String, String)]) -> Response {
    if only(pairs, RESUMED_PARAM).is_some() {
        return error_page(&OAuthError::access_denied("sign in again"));
    }
    let answer: String = ["state", "code", "iss", "error"]
        .into_iter()
        .filter_map(|name| only(pairs, name).map(|value| format!("{name}={}&", urlencode(value))))
        .collect();
    let to = format!("{}?{answer}{RESUMED_PARAM}=1", config.callback_url());
    let Ok(refresh) = HeaderValue::from_str(&format!("0; url={to}")) else {
        return error_page(&OAuthError::server_error());
    };
    let mut response = page(
        StatusCode::OK,
        "Authorization received",
        &format!("<p><a href=\"{}\">Continue</a></p>", escape(&to)),
    );
    response.headers_mut().insert(REFRESH, refresh);
    response
}

/// The way back after a user's own authorization: the console's page of the user's servers, told
/// how it ended, or a built-in page where there is no console.
fn own_outcome(config: &OAuthConfig, outcome: OwnOutcome) -> Response {
    if let Some(mut to) = config.console_connect_url() {
        to.query_pairs_mut()
            .append_pair(OWN_OUTCOME_PARAM, outcome.name());
        return redirect(to.as_str());
    }
    let said = match outcome {
        OwnOutcome::Connected => "<p>The server is connected.</p>",
        OwnOutcome::Denied => "<p>The authorization was refused.</p>",
        OwnOutcome::Failed => "<p>The authorization failed.</p>",
    };
    page(StatusCode::OK, "Authorization received", said)
}

/// The way back to the connection page after an upstream callback. A redirect would keep the
/// navigation cross-site, so the `SameSite=Strict` session and CSRF cookies the page needs would
/// still be withheld; a page of this origin that navigates on is a same-site navigation.
fn continue_to_flow() -> Response {
    let mut response = page(
        StatusCode::OK,
        "Authorization received",
        "<p>The server is connected. <a href=\"/authorize/flow\">Continue</a></p>",
    );
    response
        .headers_mut()
        .insert(REFRESH, HeaderValue::from_static("0; url=/authorize/flow"));
    response
}

async fn complete<S: OAuthFlows, A: SessionFlows>(
    State(st): State<OAuthState<S, A>>,
    Admitted(ctx): Admitted,
    request: Request,
) -> Response {
    let (parts, form) = match form_of(request).await {
        Ok(ok) => ok,
        Err(response) => return response,
    };
    let user = match session_user(&st, &parts, &ctx, true, only(&form, "csrf")).await {
        Ok(user) => user,
        Err(page) => return *page,
    };
    let (Some(user), Some(handle)) = (user, flow_handle(&parts)) else {
        return error_page(&OAuthError::access_denied("sign in again"));
    };
    let team = only(&form, "team").and_then(|raw| raw.parse::<TeamId>().ok());
    match st.service.complete(&handle, user, team).await {
        Ok(to) => redirect(&to),
        Err(error) => error_page(&error),
    }
}

fn token_value(tokens: &IssuedTokens) -> TokenReply {
    TokenReply {
        access_token: tokens.access_token.expose().to_owned(),
        token_type: "Bearer".to_owned(),
        expires_in: tokens.expires_in.as_secs(),
        refresh_token: Some(tokens.refresh_token.expose().to_owned()),
        scope: Some(tokens.scope.clone()),
        issued_token_type: None,
    }
}

fn token_json(tokens: &IssuedTokens) -> Response {
    json_ok(&shape(&token_value(tokens)))
}

/// The envelopes of a bridged authorization: the refresh envelope is there only when the upstream
/// issued a refresh token.
fn bridged_json(result: Result<BridgedTokens, OAuthError>) -> Response {
    match result {
        Ok(tokens) => json_ok(&shape(&TokenReply {
            access_token: tokens.access_token.expose().to_owned(),
            token_type: "Bearer".to_owned(),
            expires_in: tokens.expires_in.as_secs(),
            refresh_token: tokens
                .refresh_token
                .as_ref()
                .map(|refresh| refresh.expose().to_owned()),
            scope: (!tokens.scope.is_empty()).then(|| tokens.scope.clone()),
            issued_token_type: None,
        })),
        Err(error) => error_body(&error),
    }
}

/// The ID-JAG and token exchange grants (RFC 7523, RFC 8693): the client authenticates with HTTP
/// Basic or form fields and presents an identity provider's assertion or subject token.
async fn assertion_grant<S: OAuthFlows, A: SessionFlows>(
    st: &OAuthState<S, A>,
    parts: &Parts,
    form: &[(String, String)],
    kind: &str,
) -> Response {
    let basic = parts
        .headers
        .get(http::header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(basic_credentials);
    let (client_id, secret) = match basic {
        Some((id, secret)) => (id, Some(secret)),
        None => match only(form, "client_id") {
            Some(id) => (
                id.to_owned(),
                only(form, "client_secret").map(SecretValue::new),
            ),
            None => {
                return error_body(&OAuthError::invalid_client(
                    "client credentials are required",
                ));
            }
        },
    };
    let auth = ClientAuth {
        client_id: &client_id,
        secret: secret.as_ref(),
    };
    let scope = only(form, "scope");
    if kind == JWT_BEARER {
        let Some(assertion) = only(form, "assertion").map(SecretValue::new) else {
            return error_body(&OAuthError::invalid_request("assertion is required"));
        };
        return match st.service.jwt_bearer(auth, &assertion, scope).await {
            Ok(tokens) => token_json(&tokens),
            Err(error) => error_body(&error),
        };
    }
    let Some(subject) = only(form, "subject_token").map(SecretValue::new) else {
        return error_body(&OAuthError::invalid_request("subject_token is required"));
    };
    match st
        .service
        .token_exchange(auth, &subject, only(form, "subject_token_type"), scope)
        .await
    {
        Ok(tokens) => {
            let mut body = token_value(&tokens);
            body.issued_token_type =
                Some("urn:ietf:params:oauth:token-type:access_token".to_owned());
            json_ok(&shape(&body))
        }
        Err(error) => error_body(&error),
    }
}

async fn token<S: OAuthFlows, A: SessionFlows>(
    State(st): State<OAuthState<S, A>>,
    _admitted: Admitted,
    request: Request,
) -> Response {
    if let Err(response) = configured(st.service.as_ref()) {
        return response;
    }
    let (parts, form) = match form_of(request).await {
        Ok(ok) => ok,
        Err(response) => return response,
    };
    let secret = |name: &str| only(&form, name).map(SecretValue::new);
    if let Some(kind @ (JWT_BEARER | TOKEN_EXCHANGE)) = only(&form, "grant_type") {
        return assertion_grant(&st, &parts, &form, kind).await;
    }
    let Some(client_id) = only(&form, "client_id") else {
        return error_body(&OAuthError::invalid_client("client_id is required"));
    };
    let result = match only(&form, "grant_type") {
        Some("authorization_code") => {
            let Some(code) = secret("code") else {
                return error_body(&OAuthError::invalid_request("code is required"));
            };
            let verifier = secret("code_verifier");
            let exchange = CodeExchange {
                client_id,
                code: &code,
                redirect_uri: only(&form, "redirect_uri"),
                code_verifier: verifier.as_ref(),
            };
            if is_bridge_code(code.expose()) {
                return bridged_json(st.service.bridge_code(exchange).await);
            }
            st.service.authorization_code(exchange).await
        }
        Some("refresh_token") => {
            let Some(refresh) = secret("refresh_token") else {
                return error_body(&OAuthError::invalid_request("refresh_token is required"));
            };
            if is_bridge_refresh(refresh.expose()) {
                return bridged_json(st.service.bridge_refresh(client_id, &refresh).await);
            }
            st.service.refresh_token(client_id, &refresh).await
        }
        Some("urn:ietf:params:oauth:grant-type:device_code") => {
            let Some(device) = secret("device_code") else {
                return error_body(&OAuthError::invalid_request("device_code is required"));
            };
            st.service.device_poll(client_id, &device).await
        }
        _ => Err(OAuthError::new(
            litellm_app::oauth::OAuthErrorKind::UnsupportedGrantType,
            "the grant type is not supported",
        )),
    };
    match result {
        Ok(tokens) => token_json(&tokens),
        Err(error) => error_body(&error),
    }
}

async fn revoke<S: OAuthFlows, A: SessionFlows>(
    State(st): State<OAuthState<S, A>>,
    _admitted: Admitted,
    request: Request,
) -> Response {
    let (_, form) = match form_of(request).await {
        Ok(ok) => ok,
        Err(response) => return response,
    };
    let Some(token) = only(&form, "token").map(SecretValue::new) else {
        return error_body(&OAuthError::invalid_request("token is required"));
    };
    match st.service.revoke(&token).await {
        Ok(()) => no_store(StatusCode::OK.into_response()),
        Err(error) => error_body(&error),
    }
}

async fn device_start<S: OAuthFlows, A: SessionFlows>(
    State(st): State<OAuthState<S, A>>,
    _admitted: Admitted,
    request: Request,
) -> Response {
    if let Err(response) = configured(st.service.as_ref()) {
        return response;
    }
    let (_, form) = match form_of(request).await {
        Ok(ok) => ok,
        Err(response) => return response,
    };
    let Some(client_id) = only(&form, "client_id") else {
        return error_body(&OAuthError::invalid_client("client_id is required"));
    };
    match st
        .service
        .device_start(client_id, only(&form, "scope"))
        .await
    {
        Ok(start) => json_ok(&shape(&DeviceAuthorizationReply {
            device_code: start.device_code.expose().to_owned(),
            user_code: start.user_code,
            verification_uri: start.verification_uri,
            verification_uri_complete: start.verification_uri_complete,
            expires_in: start.expires_in.as_secs(),
            interval: start.interval.as_secs(),
        })),
        Err(error) => error_body(&error),
    }
}

async fn device_page<S: OAuthFlows, A: SessionFlows>(
    State(st): State<OAuthState<S, A>>,
    Admitted(ctx): Admitted,
    parts: Parts,
) -> Response {
    let user = match session_user(&st, &parts, &ctx, false, None).await {
        Ok(user) => user,
        Err(page) => return *page,
    };
    let Some(user) = user else {
        let back = parts
            .uri
            .path_and_query()
            .map_or("/authorize/device", |pq| pq.as_str());
        return redirect(&format!("/login?return_to={}", urlencode(back)));
    };
    let pairs = form_pairs(parts.uri.query().unwrap_or_default().as_bytes());
    let Some(typed) = only(&pairs, "user_code") else {
        return page(
            StatusCode::OK,
            "Enter the code",
            "<form method=\"get\" action=\"/authorize/device\"><input name=\"user_code\" autocomplete=\"off\"><button>Continue</button></form>",
        );
    };
    let prompt = match st.service.device_prompt(user, typed).await {
        Ok(prompt) => prompt,
        Err(error) => return error_page(&error),
    };
    let csrf = read_cookies(&parts.headers, &st.edge.cookies)
        .csrf
        .map(|c| c.expose().to_owned())
        .unwrap_or_default();
    let mut body = format!(
        "<p>{} asks for: {}</p><form method=\"post\" action=\"/authorize/device\"><input type=\"hidden\" name=\"csrf\" value=\"{}\"><input type=\"hidden\" name=\"user_code\" value=\"{}\">",
        escape(&prompt.client_name),
        escape(&prompt.scopes.join(" ")),
        escape(&csrf),
        escape(typed)
    );
    if prompt.teams.len() > 1 {
        body.push_str("<select name=\"team\">");
        for team in &prompt.teams {
            body.push_str(&format!(
                "<option value=\"{}\">{}</option>",
                team.id,
                escape(&team.name)
            ));
        }
        body.push_str("</select>");
    }
    body.push_str("<button name=\"decision\" value=\"approve\">Approve</button><button name=\"decision\" value=\"deny\">Deny</button></form>");
    page(StatusCode::OK, "Authorize a device", &body)
}

async fn device_decide<S: OAuthFlows, A: SessionFlows>(
    State(st): State<OAuthState<S, A>>,
    Admitted(ctx): Admitted,
    request: Request,
) -> Response {
    let (parts, form) = match form_of(request).await {
        Ok(ok) => ok,
        Err(response) => return response,
    };
    let user = match session_user(&st, &parts, &ctx, true, only(&form, "csrf")).await {
        Ok(user) => user,
        Err(page) => return *page,
    };
    let Some(user) = user else {
        return error_page(&OAuthError::access_denied("sign in again"));
    };
    let Some(typed) = only(&form, "user_code") else {
        return error_page(&OAuthError::invalid_request("a code is required"));
    };
    let team = only(&form, "team").and_then(|raw| raw.parse::<TeamId>().ok());
    let approve = only(&form, "decision") == Some("approve");
    match st.service.device_decide(user, typed, team, approve).await {
        Ok(()) => page(
            StatusCode::OK,
            "Done",
            "<p>You can return to your terminal.</p>",
        ),
        Err(error) => error_page(&error),
    }
}

struct IntrospectState<S, Au> {
    service: Arc<S>,
    auth: Au,
    gate: Arc<dyn IpGate>,
    edge: PublicEdge,
}

impl<S, Au: Clone> Clone for IntrospectState<S, Au> {
    fn clone(&self) -> Self {
        IntrospectState {
            service: Arc::clone(&self.service),
            auth: self.auth.clone(),
            gate: Arc::clone(&self.gate),
            edge: self.edge.clone(),
        }
    }
}

/// `POST /introspect` (RFC 7662). The caller presents a gateway credential, a key or a login
/// session, and sees its own tokens; a caller that reads every user's MCP credentials sees any
/// token. Anything else about a token, including whether it exists, stays hidden.
pub fn introspect_router<S: OAuthFlows, Au: AdminAuthority>(
    service: Arc<S>,
    auth: Au,
    gate: Arc<dyn IpGate>,
    edge: PublicEdge,
) -> Router {
    Router::new()
        .route("/introspect", post(introspect::<S, Au>))
        .with_state(IntrospectState {
            service,
            auth,
            gate,
            edge,
        })
}

async fn introspect<S: OAuthFlows, Au: AdminAuthority>(
    State(st): State<IntrospectState<S, Au>>,
    request: Request,
) -> Response {
    if let Err(response) = configured(st.service.as_ref()) {
        return response;
    }
    let (parts, body) = request.into_parts();
    let ctx = match public_context(&parts, &st.edge, parts.uri.path()) {
        Ok(ctx) => ctx,
        Err(early) => return *early,
    };
    if let Err(refused) = admit_address(st.gate.as_ref(), ctx.client_ip).await {
        return *refused;
    }
    let Ok(caller) = st.auth.authenticate(&parts).await else {
        return error_body(&OAuthError::invalid_client(
            "a gateway credential is required",
        ));
    };
    let bytes = match crate::session::read_body(body, BODY_LIMIT).await {
        Ok(bytes) => bytes,
        Err(early) => return *early,
    };
    let form = form_pairs(&bytes);
    let Some(token) = only(&form, "token").map(SecretValue::new) else {
        return error_body(&OAuthError::invalid_request("token is required"));
    };
    let answer = st
        .service
        .introspect(
            &token,
            acting_user(&caller.actor),
            litellm_app::oauth::reads_all_grants(&caller.actor),
        )
        .await;
    match answer {
        Ok(found) if found.active => {
            json_ok(&shape(&IntrospectionReply::Active(ActiveIntrospection {
                active: true,
                token_type: "Bearer".to_owned(),
                sub: found.sub.map(|user| user.to_string()),
                client_id: found.client_id,
                scope: found.scope,
                exp: found.exp.map(|exp| exp.as_second()),
            })))
        }
        Ok(_) => json_ok(&shape(&IntrospectionReply::Inactive(
            InactiveIntrospection { active: false },
        ))),
        Err(error) => error_body(&error),
    }
}

/// `rest` without the path of the configured external base (`/litellm` of
/// `https://gw.example/litellm`) and the `/` after it; `None` when the base has no path or `rest`
/// does not start with exactly that path segment by segment.
fn under_base_root<'r>(cfg: &litellm_app::oauth::OAuthConfig, rest: &'r str) -> Option<&'r str> {
    let root = cfg.public_base.path().trim_matches('/');
    if root.is_empty() {
        return None;
    }
    rest.strip_prefix(root)?.strip_prefix('/')
}

/// The authorization server metadata of the BYOK page flow: its own issuer, authorization code
/// with S256 PKCE only.
fn byok_metadata(cfg: &litellm_app::oauth::OAuthConfig) -> Value {
    let url = |tail: &str| cfg.url(&format!("{BYOK_BASE}/{tail}"));
    shape(&ByokAuthorizationServerMetadata {
        issuer: cfg.url(BYOK_BASE),
        authorization_endpoint: url("authorize"),
        token_endpoint: url("token"),
        response_types_supported: strings(&["code"]),
        grant_types_supported: strings(&["authorization_code"]),
        code_challenge_methods_supported: strings(&["S256"]),
        token_endpoint_auth_methods_supported: strings(&["none"]),
        authorization_response_iss_parameter_supported: true,
    })
}

async fn byok_resource<S: OAuthFlows, A: SessionFlows>(
    State(st): State<OAuthState<S, A>>,
    _admitted: Admitted,
) -> Response {
    if let Err(response) = configured(st.service.as_ref()) {
        return response;
    }
    let cfg = st.service.config();
    json_ok(&shape(&ProtectedResourceMetadata {
        resource: cfg.url(BYOK_BASE),
        authorization_servers: vec![cfg.url(BYOK_BASE)],
        bearer_methods_supported: strings(&["header"]),
    }))
}

/// The page's parameters from a query string or a form.
fn byok_request(pairs: &[(String, String)]) -> Result<ByokRequest, OAuthError> {
    let text = |name: &str| only(pairs, name).map(str::to_owned);
    let missing = || OAuthError::invalid_request("a required parameter is missing");
    Ok(ByokRequest {
        server: only(pairs, "server_id")
            .and_then(|raw| raw.parse::<McpServerId>().ok())
            .ok_or_else(missing)?,
        client_id: text("client_id").ok_or_else(missing)?,
        redirect_uri: text("redirect_uri").ok_or_else(missing)?,
        code_challenge: text("code_challenge").ok_or_else(missing)?,
        code_challenge_method: text("code_challenge_method").ok_or_else(missing)?,
        state: text("state"),
    })
}

/// `GET /v1/mcp/oauth/authorize`: the page where a logged in user types their own upstream key.
async fn byok_page<S: OAuthFlows, A: SessionFlows>(
    State(st): State<OAuthState<S, A>>,
    Admitted(ctx): Admitted,
    parts: Parts,
) -> Response {
    if let Err(response) = configured(st.service.as_ref()) {
        return response;
    }
    let user = match session_user(&st, &parts, &ctx, false, None).await {
        Ok(user) => user,
        Err(page) => return *page,
    };
    let Some(user) = user else {
        let back = parts
            .uri
            .path_and_query()
            .map_or("/v1/mcp/oauth/authorize", |pq| pq.as_str());
        return redirect(&format!("/login?return_to={}", urlencode(back)));
    };
    let pairs = form_pairs(parts.uri.query().unwrap_or_default().as_bytes());
    let request = match byok_request(&pairs) {
        Ok(request) => request,
        Err(error) => return error_page(&error),
    };
    let target = match st.service.byok_check(user, &request).await {
        Ok(target) => target,
        Err(error) => return error_page(&error),
    };
    let csrf = read_cookies(&parts.headers, &st.edge.cookies)
        .csrf
        .map(|c| c.expose().to_owned())
        .unwrap_or_default();
    let hidden = |name: &str, value: &str| {
        format!(
            "<input type=\"hidden\" name=\"{name}\" value=\"{}\">",
            escape(value)
        )
    };
    let mut body = format!(
        "<p>Enter your own key for {}.</p><form method=\"post\" action=\"/v1/mcp/oauth/authorize\">",
        escape(&target.name)
    );
    body.push_str(&hidden("csrf", &csrf));
    body.push_str(&hidden("server_id", &request.server.to_string()));
    body.push_str(&hidden("client_id", &request.client_id));
    body.push_str(&hidden("redirect_uri", &request.redirect_uri));
    body.push_str(&hidden("code_challenge", &request.code_challenge));
    body.push_str(&hidden(
        "code_challenge_method",
        &request.code_challenge_method,
    ));
    if let Some(state) = &request.state {
        body.push_str(&hidden("state", state));
    }
    body.push_str(
        "<input type=\"password\" name=\"api_key\" autocomplete=\"off\"><button>Save</button></form>",
    );
    page(StatusCode::OK, "Provide your key", &body)
}

/// `POST /v1/mcp/oauth/authorize`: needs the login session and the CSRF token, parks the key for
/// five minutes and sends the browser back to the client with a one time code.
async fn byok_submit<S: OAuthFlows, A: SessionFlows>(
    State(st): State<OAuthState<S, A>>,
    Admitted(ctx): Admitted,
    request: Request,
) -> Response {
    if let Err(response) = configured(st.service.as_ref()) {
        return response;
    }
    let (parts, form) = match form_of(request).await {
        Ok(ok) => ok,
        Err(response) => return response,
    };
    let user = match session_user(&st, &parts, &ctx, true, only(&form, "csrf")).await {
        Ok(user) => user,
        Err(page) => return *page,
    };
    let Some(user) = user else {
        return error_page(&OAuthError::access_denied("sign in again"));
    };
    let byok = match byok_request(&form) {
        Ok(byok) => byok,
        Err(error) => return error_page(&error),
    };
    let Some(api_key) = only(&form, "api_key").map(SecretValue::new) else {
        return error_page(&OAuthError::invalid_request("the key is empty"));
    };
    match st.service.byok_submit(user, &byok, api_key).await {
        Ok(to) => redirect(&to),
        Err(error) => error_page(&error),
    }
}

/// `POST /v1/mcp/oauth/token`: the authorization code grant of the BYOK flow.
async fn byok_token<S: OAuthFlows, A: SessionFlows>(
    State(st): State<OAuthState<S, A>>,
    _admitted: Admitted,
    request: Request,
) -> Response {
    if let Err(response) = configured(st.service.as_ref()) {
        return response;
    }
    let (_, form) = match form_of(request).await {
        Ok(ok) => ok,
        Err(response) => return response,
    };
    if only(&form, "grant_type") != Some("authorization_code") {
        return error_body(&OAuthError::new(
            litellm_app::oauth::OAuthErrorKind::UnsupportedGrantType,
            "the grant type is not supported",
        ));
    }
    let (Some(client_id), Some(code)) = (
        only(&form, "client_id"),
        only(&form, "code").map(SecretValue::new),
    ) else {
        return error_body(&OAuthError::invalid_request(
            "client_id and code are required",
        ));
    };
    let verifier = only(&form, "code_verifier").map(SecretValue::new);
    match st
        .service
        .byok_token(
            client_id,
            &code,
            only(&form, "redirect_uri"),
            verifier.as_ref(),
        )
        .await
    {
        Ok(tokens) => token_json(&tokens),
        Err(error) => error_body(&error),
    }
}

/// The routes of a deployment without an authorization server (no `public_base_url` or no signing
/// key): every one answers 503, so a client learns that it is not configured rather than that the
/// route does not exist. The management route among them says so in the management API's own words.
pub fn unconfigured_router() -> Router {
    async fn unavailable() -> Response {
        no_store(StatusCode::SERVICE_UNAVAILABLE.into_response())
    }
    [
        "/.well-known/oauth-authorization-server",
        "/.well-known/oauth-authorization-server/{*rest}",
        "/.well-known/openid-configuration",
        "/.well-known/oauth-protected-resource",
        "/.well-known/oauth-protected-resource/{*rest}",
        "/.well-known/jwks.json",
        "/.well-known/mcp-servers/{server_id}/jwks.json",
        "/.well-known/litellm-cli-auth",
        "/oauth/client-metadata.json",
        "/oauth/device_authorization",
        "/register",
        "/authorize",
        "/authorize/mcp-session",
        "/authorize/flow",
        "/authorize/connect",
        "/authorize/complete",
        "/authorize/device",
        "/callback",
        "/token",
        "/revoke",
        "/introspect",
        "/v1/mcp/oauth/authorize",
        "/v1/mcp/oauth/token",
        "/v1/mcp/oauth/protected-resource",
    ]
    .into_iter()
    .fold(Router::new(), |router, path| {
        router.route(path, axum::routing::any(unavailable))
    })
    .merge(crate::admin::mcp_me::unconfigured_authorize_router())
}
