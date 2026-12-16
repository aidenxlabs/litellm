//! The client of the sandbox runner (design §8.10.13): mutual TLS against a private CA, a bearer
//! token per call, no redirects. The runner is an operator-deployed internal endpoint, so the
//! tenant `UrlPolicy` does not apply; the CA pin and the client certificate are the trust anchors.

use std::time::Duration;

use bytes::{Bytes, BytesMut};
use litellm_util::secret::SecretValue;
use reqwest::Method;
use url::Url;

use crate::client::ClientIdentity;
use crate::error::{HttpError, chain_message, from_reqwest};

const SESSION_HEADER: &str = "mcp-session-id";

#[derive(Debug, Clone)]
pub struct MtlsClient {
    inner: reqwest::Client,
    /// The largest answer body read whole; a longer one is refused (`BodyTooLarge`).
    max_body_bytes: usize,
}

#[derive(Debug, Clone)]
pub struct MtlsResponse {
    pub status: u16,
    pub retry_after_secs: Option<u64>,
    pub session: Option<String>,
    pub body: Bytes,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MtlsMethod {
    Get,
    Post,
    Delete,
}

impl MtlsClient {
    pub fn new(
        ca_pem: &[u8],
        identity: &ClientIdentity,
        timeout: Duration,
        max_body_bytes: usize,
    ) -> Result<MtlsClient, HttpError> {
        let ca = reqwest::Certificate::from_pem(ca_pem)
            .map_err(|e| HttpError::Tls(chain_message(&e.without_url())))?;
        // `no_proxy`: an `HTTP(S)_PROXY` environment variable must not reroute runner traffic.
        let inner = reqwest::Client::builder()
            .no_proxy()
            .use_rustls_tls()
            .tls_built_in_root_certs(false)
            .add_root_certificate(ca)
            .identity(identity.reqwest_identity())
            .timeout(timeout)
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|e| HttpError::Build(chain_message(&e.without_url())))?;
        Ok(MtlsClient {
            inner,
            max_body_bytes,
        })
    }

    pub async fn send(
        &self,
        method: MtlsMethod,
        url: &Url,
        bearer: &SecretValue,
        body: Option<Vec<u8>>,
    ) -> Result<MtlsResponse, HttpError> {
        self.send_in_session(method, url, bearer, body, None).await
    }

    pub async fn send_in_session(
        &self,
        method: MtlsMethod,
        url: &Url,
        bearer: &SecretValue,
        body: Option<Vec<u8>>,
        session: Option<&str>,
    ) -> Result<MtlsResponse, HttpError> {
        let method = match method {
            MtlsMethod::Get => Method::GET,
            MtlsMethod::Post => Method::POST,
            MtlsMethod::Delete => Method::DELETE,
        };
        let mut request = self
            .inner
            .request(method, url.as_str())
            .bearer_auth(bearer.expose());
        if let Some(session) = session {
            request = request.header(SESSION_HEADER, session);
        }
        if let Some(body) = body {
            request = request
                .header(reqwest::header::CONTENT_TYPE, "application/json")
                .body(body);
        }
        let mut response = request.send().await.map_err(from_reqwest)?;
        let status = response.status().as_u16();
        let retry_after_secs = response
            .headers()
            .get(reqwest::header::RETRY_AFTER)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse().ok());
        let session = response
            .headers()
            .get(SESSION_HEADER)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        let body = read_capped(&mut response, self.max_body_bytes).await?;
        Ok(MtlsResponse {
            status,
            retry_after_secs,
            session,
            body,
        })
    }
}

/// A runner answer whose body is read chunk by chunk, so a long turn streams instead of
/// buffering. Dropping it closes the connection.
pub struct MtlsStream {
    pub status: u16,
    pub retry_after_secs: Option<u64>,
    response: reqwest::Response,
}

impl MtlsStream {
    pub async fn chunk(&mut self) -> Result<Option<Bytes>, HttpError> {
        self.response.chunk().await.map_err(from_reqwest)
    }

    /// The whole remaining body; one past `max` bytes is refused (`BodyTooLarge`), never cut.
    pub async fn into_body(mut self, max: usize) -> Result<Bytes, HttpError> {
        read_capped(&mut self.response, max).await
    }
}

/// Reads the rest of `response`, refusing a declared or arriving length past `max`.
async fn read_capped(response: &mut reqwest::Response, max: usize) -> Result<Bytes, HttpError> {
    let too_large = HttpError::BodyTooLarge { max };
    if response
        .content_length()
        .is_some_and(|len| u64::try_from(max).is_ok_and(|max| len > max))
    {
        return Err(too_large);
    }
    let mut out = BytesMut::new();
    while let Some(chunk) = response.chunk().await.map_err(from_reqwest)? {
        if out.len().saturating_add(chunk.len()) > max {
            return Err(too_large);
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out.freeze())
}

impl MtlsClient {
    /// Sends a request whose answer is read as a stream, under its own overall deadline.
    pub async fn open_stream(
        &self,
        method: MtlsMethod,
        url: &Url,
        bearer: &SecretValue,
        body: Option<Vec<u8>>,
        timeout: Duration,
    ) -> Result<MtlsStream, HttpError> {
        let method = match method {
            MtlsMethod::Get => Method::GET,
            MtlsMethod::Post => Method::POST,
            MtlsMethod::Delete => Method::DELETE,
        };
        let mut request = self
            .inner
            .request(method, url.as_str())
            .bearer_auth(bearer.expose())
            .timeout(timeout);
        if let Some(body) = body {
            request = request
                .header(reqwest::header::CONTENT_TYPE, "application/json")
                .body(body);
        }
        let response = request.send().await.map_err(from_reqwest)?;
        let retry_after_secs = response
            .headers()
            .get(reqwest::header::RETRY_AFTER)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse().ok());
        Ok(MtlsStream {
            status: response.status().as_u16(),
            retry_after_secs,
            response,
        })
    }
}
