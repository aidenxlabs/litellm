//! Inbound protection (design §4.1): body limit, body read time limits, load shedding and
//! per-plane CORS.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{Context, Poll};
use std::time::Duration;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{DefaultBodyLimit, Request, State};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use http::request::Parts;
use http::{HeaderValue, Method, StatusCode, header};
use http_body::{Frame, SizeHint};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::time::{Instant, Sleep};
use tower::ServiceExt;
use tower_http::cors::{AllowHeaders, AllowMethods, AllowOrigin, CorsLayer};

use crate::ops::{LIVE_PATH, READY_PATH};

/// Which listener a router is mounted on; selects the CORS origin list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Plane {
    DataPlane,
    Admin,
}

/// The requests whose size bound waits for the handler that reads them: multipart uploads (the
/// multipart parser counts the bytes as they arrive and refuses past its route's limit) and
/// passthrough requests (the endpoint carries its own limit). The choice is made before routing
/// and authentication, so it only defers the bound: such a request skips the early
/// `Content-Length` refusal, and its body is bounded at the inbound limit when it is first read,
/// unless its handler lifted the bound first ([`lift_size_limit`]).
#[derive(Clone)]
pub struct BodyLimitExemption(Arc<dyn Fn(&Parts) -> bool + Send + Sync>);

impl BodyLimitExemption {
    /// Only multipart uploads are deferred.
    pub fn uploads() -> BodyLimitExemption {
        BodyLimitExemption::uploads_and(|_| false)
    }

    /// Multipart uploads and the requests `also` accepts are deferred.
    pub fn uploads_and(
        also: impl Fn(&Parts) -> bool + Send + Sync + 'static,
    ) -> BodyLimitExemption {
        BodyLimitExemption(Arc::new(move |parts| {
            is_multipart_upload(parts) || also(parts)
        }))
    }

    /// No request is deferred.
    pub fn none() -> BodyLimitExemption {
        BodyLimitExemption(Arc::new(|_| false))
    }

    fn applies(&self, parts: &Parts) -> bool {
        (self.0)(parts)
    }
}

impl std::fmt::Debug for BodyLimitExemption {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("BodyLimitExemption(..)")
    }
}

fn is_multipart_upload(parts: &Parts) -> bool {
    matches!(parts.method, Method::POST | Method::PUT) && is_multipart(&parts.headers)
}

/// Whether `headers` announce a `multipart/form-data` body.
pub(crate) fn is_multipart(headers: &http::HeaderMap) -> bool {
    headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| {
            value
                .trim_start()
                .get(.."multipart/form-data".len())
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case("multipart/form-data"))
        })
}

/// Inbound limits and CORS origins.
#[derive(Debug, Clone)]
pub struct InboundConfig {
    /// Largest accepted request body (default 33_554_432).
    pub max_body_bytes: usize,
    /// Requests served at once outside the health routes (default 4096).
    pub max_concurrency: usize,
    /// Allowed origins, already parsed by the caller (configuration loading rejects bad strings).
    pub data_plane_cors_origins: Vec<HeaderValue>,
    pub admin_cors_origins: Vec<HeaderValue>,
    /// The requests whose body limit waits for their handler ([`lift_size_limit`]).
    pub body_limit_exemption: BodyLimitExemption,
    /// The time limits every request body is read under, exempt or not.
    pub body_timeouts: BodyTimeouts,
}

/// The time limits of a request body (`[server.inbound]`, `[uploads]`). The total is counted from
/// the moment the request reached the gateway, so the time a handler spends before it reads the
/// body counts too.
#[derive(Debug, Clone, Copy)]
pub struct BodyTimeouts {
    /// Longest a body may stay silent (`body_idle_timeout`, 408).
    pub idle: Duration,
    /// Longest a body may take to arrive in total (`body_read_timeout`, 408).
    pub total: Duration,
    /// The same for a body read before its caller is authenticated (`public_body_timeout`): the
    /// routes marked with [`public_body`].
    pub public_total: Duration,
    /// The silence and total limits of a multipart upload handed to its parser
    /// (`uploads.idle_timeout`, `uploads.total_timeout`), the same the upload parser enforces.
    pub upload_idle: Duration,
    pub upload_total: Duration,
}

/// Wraps `router` with the concurrency limit, merges `health` (exempt from it), then applies the
/// body limit, the body time limits and CORS to all routes (except the probe routes' OPTIONS, see
/// [`probe_options`]). An empty origin list adds no CORS layer at all. A request holds its
/// concurrency slot until its response body has ended or been dropped; a body that stalls past its
/// time limit ends the read, so the handler answers and the slot is released.
pub fn apply(router: Router, health: Router, cfg: &InboundConfig, plane: Plane) -> Router {
    let slots = Arc::new(Semaphore::new(cfg.max_concurrency));
    let limit = Arc::new(BodyLimit {
        max_bytes: cfg.max_body_bytes,
        exemption: cfg.body_limit_exemption.clone(),
        timeouts: cfg.body_timeouts,
    });
    // `health` goes first: merging two routers that both have the default fallback keeps the
    // second one, and the fallback of `router` carries the passthrough interception.
    let app = health
        .clone()
        .merge(router.layer(middleware::from_fn_with_state(slots, shed)))
        // The tower-http layer is the one authoritative body limit, not axum's 2 MiB default.
        .layer(DefaultBodyLimit::disable())
        .layer(middleware::from_fn_with_state(limit, limit_body));
    let origins = match plane {
        Plane::DataPlane => &cfg.data_plane_cors_origins,
        Plane::Admin => &cfg.admin_cors_origins,
    };
    let app = if origins.is_empty() {
        app
    } else {
        app.layer(
            CorsLayer::new()
                .allow_origin(AllowOrigin::list(origins.iter().cloned()))
                .allow_methods(AllowMethods::mirror_request())
                .allow_headers(AllowHeaders::mirror_request()),
        )
    };
    app.layer(middleware::from_fn_with_state(health, probe_options))
}

struct BodyLimit {
    max_bytes: usize,
    exemption: BodyLimitExemption,
    timeouts: BodyTimeouts,
}

/// Bounds the body at `max_bytes`, refusing a declared length over it at once and the bytes that
/// arrive past it. A deferred request (see [`BodyLimitExemption`]) is bounded at its first read
/// instead, unless its handler lifted the bound. Every body, deferred or not, is read under its
/// time limits; a request whose body ran out of time is answered 408 whatever its handler made of
/// the failed read.
async fn limit_body(State(limit): State<Arc<BodyLimit>>, req: Request, next: Next) -> Response {
    let (mut parts, body) = req.into_parts();
    let timeouts = &limit.timeouts;
    let clock = Arc::new(BodyClock {
        arrival: Instant::now(),
        public_total: timeouts.public_total,
        public: AtomicBool::new(false),
        lifted: AtomicBool::new(false),
        timed_out: AtomicBool::new(false),
    });
    parts.extensions.insert(BodyDeadline(Arc::clone(&clock)));
    let (body, deferred_bytes) = if limit.exemption.applies(&parts) {
        (body, Some(limit.max_bytes))
    } else {
        let declared = parts
            .headers
            .get(header::CONTENT_LENGTH)
            .and_then(|value| value.to_str().ok()?.parse::<usize>().ok());
        let bound = match declared {
            Some(length) if length > limit.max_bytes => return payload_too_large(),
            Some(length) => limit.max_bytes.min(length),
            None => limit.max_bytes,
        };
        (Body::new(http_body_util::Limited::new(body, bound)), None)
    };
    let bounds = ReadBounds {
        idle: timeouts.idle,
        total: timeouts.total,
        upload: is_multipart_upload(&parts)
            .then_some((timeouts.upload_idle, timeouts.upload_total)),
        deferred_bytes,
    };
    let timed = Body::new(TimedBody::new(body, Arc::clone(&clock), bounds));
    let response = next.run(Request::from_parts(parts, timed)).await;
    if clock.timed_out.load(Ordering::Acquire) && response.status() != StatusCode::REQUEST_TIMEOUT {
        return request_timeout();
    }
    response
}

/// Hands the body of `parts` to a reader that bounds it itself: an upload parser under its
/// route's limit, a passthrough endpoint under its own. Called by that handler after it
/// authenticated the caller and before the body is read. A deferred request then keeps no inbound
/// size limit, and a multipart one is read under the upload time limits; a deferred request no
/// such handler serves (a passthrough miss, a multipart body sent to any other route) is bounded
/// at the inbound limit when its body is first read.
pub fn lift_size_limit(parts: &Parts) {
    if let Some(BodyDeadline(clock)) = parts.extensions.get::<BodyDeadline>() {
        clock.lifted.store(true, Ordering::Release);
    }
}

/// Marks the routes that read their body before the caller is authenticated (sign-in, SAML ACS,
/// OAuth registration and token, onboarding claim): their body must arrive within
/// `public_body_timeout` of the request reaching the gateway. Applied with
/// `route_layer(middleware::from_fn(inbound::public_body))`.
pub async fn public_body(req: Request, next: Next) -> Response {
    if let Some(BodyDeadline(clock)) = req.extensions().get::<BodyDeadline>() {
        clock.public.store(true, Ordering::Release);
    }
    next.run(req).await
}

fn payload_too_large() -> Response {
    (
        StatusCode::PAYLOAD_TOO_LARGE,
        [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
        "length limit exceeded",
    )
        .into_response()
}

fn request_timeout() -> Response {
    (
        StatusCode::REQUEST_TIMEOUT,
        [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
        "request body timeout",
    )
        .into_response()
}

/// The error a request body yields when it stayed silent or took too long to arrive.
#[derive(Debug, Clone, Copy)]
pub struct BodyTimeout;

impl std::fmt::Display for BodyTimeout {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the request body did not arrive in time")
    }
}

impl std::error::Error for BodyTimeout {}

/// Whether `error` (or one of its sources) is a [`BodyTimeout`].
pub fn is_body_timeout(error: &(dyn std::error::Error + 'static)) -> bool {
    let mut source = Some(error);
    while let Some(current) = source {
        if current.is::<BodyTimeout>() {
            return true;
        }
        source = current.source();
    }
    false
}

/// The time state of one request body, shared by the body and the routes that tighten it.
struct BodyClock {
    arrival: Instant,
    public_total: Duration,
    /// Set by [`public_body`]: the total is `public_total` instead.
    public: AtomicBool,
    /// Set by [`lift_size_limit`]: the handler reads the body under its own bound.
    lifted: AtomicBool,
    timed_out: AtomicBool,
}

#[derive(Clone)]
struct BodyDeadline(Arc<BodyClock>);

enum TimedState {
    Reading,
    Ended,
    TimedOut,
}

/// What a request body is read under.
struct ReadBounds {
    /// The silence and total limits of the body.
    idle: Duration,
    total: Duration,
    /// The upload silence and total limits of a multipart body, used once its handler lifted the
    /// size bound.
    upload: Option<(Duration, Duration)>,
    /// The inbound size limit of a deferred body, applied at its first read unless lifted.
    deferred_bytes: Option<usize>,
}

/// A request body that fails with [`BodyTimeout`] once it has been silent for `idle` or its total
/// deadline has passed. The timers only matter while the body is read; once it has ended they are
/// never consulted again.
struct TimedBody {
    inner: Body,
    clock: Arc<BodyClock>,
    idle: Duration,
    idle_timer: Pin<Box<Sleep>>,
    deadline: Pin<Box<Sleep>>,
    upload: Option<(Duration, Duration)>,
    deferred_bytes: Option<usize>,
    settled: bool,
    public_applied: bool,
    state: TimedState,
}

impl TimedBody {
    fn new(inner: Body, clock: Arc<BodyClock>, bounds: ReadBounds) -> TimedBody {
        let deadline = clock.arrival + bounds.total;
        TimedBody {
            inner,
            clock,
            idle: bounds.idle,
            idle_timer: Box::pin(tokio::time::sleep(bounds.idle)),
            deadline: Box::pin(tokio::time::sleep_until(deadline)),
            upload: bounds.upload,
            deferred_bytes: bounds.deferred_bytes,
            settled: false,
            public_applied: false,
            state: TimedState::Reading,
        }
    }

    /// Applies at the first read what the handler decided before it: a multipart body handed to
    /// an upload parser is read under the upload time limits, and a deferred body no handler
    /// lifted is bounded at the inbound size limit.
    fn settle(&mut self) {
        if self.settled {
            return;
        }
        self.settled = true;
        let lifted = self.clock.lifted.load(Ordering::Acquire);
        if let (Some((idle, total)), true) = (self.upload, lifted) {
            let started = self.idle_timer.deadline() - self.idle;
            self.idle = idle;
            self.idle_timer.as_mut().reset(started + idle);
            self.deadline.as_mut().reset(self.clock.arrival + total);
        }
        if let (Some(max_bytes), false) = (self.deferred_bytes, lifted) {
            let inner = std::mem::replace(&mut self.inner, Body::empty());
            self.inner = Body::new(http_body_util::Limited::new(inner, max_bytes));
        }
    }

    /// Moves the total deadline to the public one once a route marked the request public.
    fn tighten(&mut self) {
        if self.public_applied || !self.clock.public.load(Ordering::Acquire) {
            return;
        }
        self.public_applied = true;
        let public = self.clock.arrival + self.clock.public_total;
        if public < self.deadline.deadline() {
            self.deadline.as_mut().reset(public);
        }
    }
}

impl http_body::Body for TimedBody {
    type Data = Bytes;
    type Error = axum::Error;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
        let this = self.get_mut();
        match this.state {
            TimedState::Ended => return Pin::new(&mut this.inner).poll_frame(cx),
            TimedState::TimedOut => return Poll::Ready(None),
            TimedState::Reading => {}
        }
        this.settle();
        match Pin::new(&mut this.inner).poll_frame(cx) {
            Poll::Ready(Some(Ok(frame))) => {
                let next_silence = Instant::now() + this.idle;
                this.idle_timer.as_mut().reset(next_silence);
                return Poll::Ready(Some(Ok(frame)));
            }
            Poll::Ready(other) => {
                this.state = TimedState::Ended;
                return Poll::Ready(other);
            }
            Poll::Pending => {}
        }
        this.tighten();
        let silent = this.idle_timer.as_mut().poll(cx).is_ready();
        let late = this.deadline.as_mut().poll(cx).is_ready();
        if silent || late {
            this.state = TimedState::TimedOut;
            this.clock.timed_out.store(true, Ordering::Release);
            return Poll::Ready(Some(Err(axum::Error::new(BodyTimeout))));
        }
        Poll::Pending
    }

    fn is_end_stream(&self) -> bool {
        match self.state {
            TimedState::TimedOut => true,
            TimedState::Reading | TimedState::Ended => self.inner.is_end_stream(),
        }
    }

    fn size_hint(&self) -> SizeHint {
        self.inner.size_hint()
    }
}

/// The CORS layer answers every OPTIONS itself; the probe routes' OPTIONS must keep their own
/// fixed response, so they are served by `health` before any other layer sees them.
async fn probe_options(State(health): State<Router>, req: Request, next: Next) -> Response {
    if req.method() == Method::OPTIONS && [LIVE_PATH, READY_PATH].contains(&req.uri().path()) {
        match health.oneshot(req).await {
            Ok(resp) => resp,
            Err(never) => match never {},
        }
    } else {
        next.run(req).await
    }
}

/// Admits a request only while a slot is free; otherwise answers 503 at once.
async fn shed(State(slots): State<Arc<Semaphore>>, req: Request, next: Next) -> Response {
    let Ok(permit) = slots.try_acquire_owned() else {
        return overloaded();
    };
    let (parts, body) = next.run(req).await.into_parts();
    Response::from_parts(
        parts,
        Body::new(SlotBody {
            inner: body,
            permit: Some(permit),
        }),
    )
}

fn overloaded() -> Response {
    (
        StatusCode::SERVICE_UNAVAILABLE,
        [
            (header::RETRY_AFTER, "1"),
            (header::CONTENT_TYPE, "application/json"),
        ],
        r#"{"error":"overloaded"}"#,
    )
        .into_response()
}

/// A response body that keeps its concurrency slot until it ends, fails or is dropped.
struct SlotBody {
    inner: Body,
    permit: Option<OwnedSemaphorePermit>,
}

impl http_body::Body for SlotBody {
    type Data = <Body as http_body::Body>::Data;
    type Error = <Body as http_body::Body>::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
        let polled = Pin::new(&mut self.inner).poll_frame(cx);
        if matches!(polled, Poll::Ready(None | Some(Err(_)))) {
            self.permit = None;
        }
        polled
    }

    fn is_end_stream(&self) -> bool {
        self.inner.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        self.inner.size_hint()
    }
}
