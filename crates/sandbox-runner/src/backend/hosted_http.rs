//! The runner's own HTTP client for hosted sandbox services and the gateway callback. It is a
//! plain hyper HTTP/1.1 exchange over TCP, with TLS from the system roots, no redirects, one
//! overall deadline and a cap on the bytes it reads. Plain HTTP is refused unless the operator
//! allowed it, and no error text carries a header value or a URL.

use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::{Method, Request};
use hyper_util::rt::TokioIo;
use litellm_domain::net::is_never_reachable;
use rustls::RootCertStore;
use rustls::pki_types::ServerName;
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use url::{Host, Url};

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum HostedHttpError {
    #[error("the request timed out")]
    Timeout,
    #[error("the connection failed")]
    Connect,
    #[error("the TLS handshake failed")]
    Tls,
    #[error("the HTTP exchange failed")]
    Protocol,
    #[error("the URL scheme is not allowed")]
    Scheme,
    #[error("the URL is not usable")]
    BadUrl,
    #[error("the address is never reachable")]
    Refused,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpReply {
    pub status: u16,
    pub body: Vec<u8>,
    pub truncated: bool,
}

pub struct HostedHttp {
    timeout: Duration,
    allow_plain: bool,
    tls: OnceLock<Option<TlsConnector>>,
}

impl std::fmt::Debug for HostedHttp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HostedHttp")
            .field("timeout", &self.timeout)
            .field("allow_plain", &self.allow_plain)
            .finish()
    }
}

fn build_connector() -> Option<TlsConnector> {
    let loaded = rustls_native_certs::load_native_certs();
    let mut roots = RootCertStore::empty();
    let (added, _) = roots.add_parsable_certificates(loaded.certs);
    if added == 0 {
        return None;
    }
    let mut config = rustls::ClientConfig::builder()
        .with_root_certificates(roots)
        .with_no_client_auth();
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Some(TlsConnector::from(Arc::new(config)))
}

impl HostedHttp {
    pub fn new(timeout: Duration, allow_plain: bool) -> HostedHttp {
        HostedHttp {
            timeout,
            allow_plain,
            tls: OnceLock::new(),
        }
    }

    pub async fn request(
        &self,
        method: Method,
        url: &Url,
        headers: &[(&str, &str)],
        body: Option<Vec<u8>>,
        max_body: usize,
    ) -> Result<HttpReply, HostedHttpError> {
        tokio::time::timeout(
            self.timeout,
            self.exchange_with(method, url, headers, body, max_body),
        )
        .await
        .map_err(|_| HostedHttpError::Timeout)?
    }

    async fn exchange_with(
        &self,
        method: Method,
        url: &Url,
        headers: &[(&str, &str)],
        body: Option<Vec<u8>>,
        max_body: usize,
    ) -> Result<HttpReply, HostedHttpError> {
        let https = match url.scheme() {
            "https" => true,
            "http" if self.allow_plain => false,
            _ => return Err(HostedHttpError::Scheme),
        };
        let host = url.host_str().ok_or(HostedHttpError::BadUrl)?;
        let port = url.port_or_known_default().ok_or(HostedHttpError::BadUrl)?;
        let addresses = addresses_of(url, port).await?;
        let tcp = TcpStream::connect(addresses.as_slice())
            .await
            .map_err(|e| crate::cause::transient("hosted_http", &e, HostedHttpError::Connect))?;
        let target = match url.query() {
            Some(query) => format!("{}?{query}", url.path()),
            None => url.path().to_owned(),
        };
        let authority = match url.port() {
            Some(port) => format!("{host}:{port}"),
            None => host.to_owned(),
        };
        let mut builder = Request::builder()
            .method(method)
            .uri(target)
            .header(hyper::header::HOST, authority);
        for (name, value) in headers {
            builder = builder.header(*name, *value);
        }
        let request = builder
            .body(Full::new(Bytes::from(body.unwrap_or_default())))
            .map_err(|_| HostedHttpError::Protocol)?;
        if https {
            let connector = self
                .tls
                .get_or_init(build_connector)
                .clone()
                .ok_or(HostedHttpError::Tls)?;
            let name =
                ServerName::try_from(host.to_owned()).map_err(|_| HostedHttpError::BadUrl)?;
            let stream = connector
                .connect(name, tcp)
                .await
                .map_err(|e| crate::cause::transient("hosted_http", &e, HostedHttpError::Tls))?;
            send(TokioIo::new(stream), request, max_body).await
        } else {
            send(TokioIo::new(tcp), request, max_body).await
        }
    }
}

/// Every address of `url`'s host, refused whole when one is never reachable (cloud metadata,
/// link-local, unspecified, multicast; loopback stays usable for a local service), so a URL that
/// a hosted service's reply shaped cannot reach them (design §8.14). The socket connects only to
/// these checked addresses.
async fn addresses_of(url: &Url, port: u16) -> Result<Vec<SocketAddr>, HostedHttpError> {
    let addresses: Vec<SocketAddr> = match url.host() {
        Some(Host::Ipv4(ip)) => vec![SocketAddr::new(IpAddr::V4(ip), port)],
        Some(Host::Ipv6(ip)) => vec![SocketAddr::new(IpAddr::V6(ip), port)],
        Some(Host::Domain(name)) => tokio::net::lookup_host((name, port))
            .await
            .map_err(|e| crate::cause::transient("hosted_http", &e, HostedHttpError::Connect))?
            .collect(),
        None => return Err(HostedHttpError::BadUrl),
    };
    if addresses.is_empty() {
        return Err(HostedHttpError::Connect);
    }
    let never = |address: &SocketAddr| {
        let ip = address.ip().to_canonical();
        is_never_reachable(ip) && !ip.is_loopback()
    };
    if addresses.iter().any(never) {
        return Err(HostedHttpError::Refused);
    }
    Ok(addresses)
}

async fn send<I>(
    io: I,
    request: Request<Full<Bytes>>,
    max_body: usize,
) -> Result<HttpReply, HostedHttpError>
where
    I: hyper::rt::Read + hyper::rt::Write + Unpin + Send + 'static,
{
    let (mut sender, connection) = hyper::client::conn::http1::handshake(io)
        .await
        .map_err(|e| crate::cause::transient("hosted_http", &e, HostedHttpError::Protocol))?;
    tokio::spawn(async move {
        if connection.await.is_err() {
            tracing::debug!("a hosted HTTP connection ended with an error");
        }
    });
    let response = sender
        .send_request(request)
        .await
        .map_err(|e| crate::cause::transient("hosted_http", &e, HostedHttpError::Protocol))?;
    let status = response.status().as_u16();
    let mut body = response.into_body();
    let mut out: Vec<u8> = Vec::new();
    let mut truncated = false;
    while let Some(frame) = body.frame().await {
        let frame = frame.map_err(|_| HostedHttpError::Protocol)?;
        if let Ok(data) = frame.into_data() {
            out.extend_from_slice(&data);
            if out.len() > max_body {
                out.truncate(max_body);
                truncated = true;
                break;
            }
        }
    }
    Ok(HttpReply {
        status,
        body: out,
        truncated,
    })
}
