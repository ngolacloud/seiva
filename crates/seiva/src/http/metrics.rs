//! Per-request metrics, recorded against the [`metrics`] facade (ADR 0027).
//!
//! [`track_metrics`] is an axum middleware that records, for every request that
//! reaches a route: a request **counter**, a latency **histogram** and an
//! in-flight **gauge**. The series are **low-cardinality by construction** — the
//! labels are the matched **route template** (never the concrete path, so an id
//! or a 404-scanner cannot explode the series space), the HTTP **method**
//! (standard verbs, else `OTHER`) and the response **status class**
//! (`2xx`/`4xx`/`5xx`). The tenant is deliberately **not** a label (it belongs on
//! a span, not in the Prometheus series space).
//!
//! The recording is a no-op until a recorder is installed at the root
//! (`seiva::observability`'s `install_recorder`), so this module links no exporter.
//! The per-request label work is kept minimal — `method` and `status` are
//! `&'static`, `route` is borrowed on a 404, and [`MetricsLayer`] shares one
//! `Arc<str>` per route instead of copying the template on every request — but
//! note the `metrics` 0.24 macros build the metric `Key` *before* consulting the
//! recorder, and the crate exposes no way to ask whether one is installed, so the
//! key cost is paid whether or not an exporter is wired.
//!
//! Health probes are **exempt** (ADR 0012): `/health/*` carries no metric noise,
//! exactly as it is exempt from the rate limiter.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, OnceLock};
use std::task::{ready, Context, Poll};
use std::time::Instant;

use axum::extract::{MatchedPath, Request};
use axum::http::Method;
use axum::middleware::Next;
use axum::response::Response;
use metrics::SharedString;
use pin_project_lite::pin_project;
use tower_layer::Layer;
use tower_service::Service;

/// The request counter: total requests, by `method`, `route` and `status` class.
pub const REQUESTS_TOTAL: &str = "seiva_http_requests_total";
/// The request-latency histogram (seconds), by `method`, `route` and `status`.
pub const REQUEST_DURATION_SECONDS: &str = "seiva_http_request_duration_seconds";
/// The in-flight gauge: requests currently being handled (unlabelled).
pub const REQUESTS_IN_FLIGHT: &str = "seiva_http_requests_in_flight";
/// The refusals the framework's controls answer with (ADR 0027), by `method`,
/// `route` and the exact `status`: `401` (a refused or missing credential), `403`
/// (the permission guard), `429` (the rate
/// limiter), `503`/`504` (load shedding and the route deadline). The request
/// counter only sees `4xx`/`5xx`; this one tells a throttled caller from a denied
/// one. The status set is fixed, so the label stays bounded.
pub const REQUESTS_REJECTED_TOTAL: &str = "seiva_http_requests_rejected_total";

/// The route label used when no route matched (a 404). A single constant keeps a
/// path-scanner from minting one series per bogus path — cardinality stays bounded.
const UNMATCHED_ROUTE: &str = "<unmatched>";

/// Collapses a status code into its class, so the `status` label has at most five
/// values instead of one per code.
fn status_class(status: u16) -> &'static str {
    match status {
        100..=199 => "1xx",
        200..=299 => "2xx",
        300..=399 => "3xx",
        400..=499 => "4xx",
        _ => "5xx",
    }
}

/// Maps an HTTP method to a `&'static str` label. The standard verbs never
/// allocate; an extension/custom method collapses to `OTHER`, keeping the
/// `method` label's cardinality bounded — a caller cannot mint one series per
/// invented verb, the same guarantee the route template gives for paths.
fn method_label(method: &Method) -> &'static str {
    match *method {
        Method::GET => "GET",
        Method::POST => "POST",
        Method::PUT => "PUT",
        Method::DELETE => "DELETE",
        Method::PATCH => "PATCH",
        Method::HEAD => "HEAD",
        Method::OPTIONS => "OPTIONS",
        Method::CONNECT => "CONNECT",
        Method::TRACE => "TRACE",
        _ => "OTHER",
    }
}

/// Decrements the in-flight gauge on drop, so a cancelled or panicking request
/// (client disconnect, timeout, handler panic) still leaves the gauge balanced.
#[derive(Debug)]
struct InFlightGuard;

impl InFlightGuard {
    fn enter() -> Self {
        metrics::gauge!(REQUESTS_IN_FLIGHT).increment(1.0);
        Self
    }
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        metrics::gauge!(REQUESTS_IN_FLIGHT).decrement(1.0);
    }
}

/// The exact status label for a refusal the framework's controls answer with, or
/// `None` for any other status (which only the class-labelled counter records).
fn rejection(status: u16) -> Option<&'static str> {
    match status {
        401 => Some("401"),
        403 => Some("403"),
        429 => Some("429"),
        503 => Some("503"),
        504 => Some("504"),
        _ => None,
    }
}

/// Emits the counter and the histogram for one finished request. `method` and
/// `status` are `&'static`; `route` is cloned once, a reference-count bump when
/// it is shared or borrowed.
fn record(method: &'static str, route: SharedString, status: u16, elapsed: f64) {
    if let Some(code) = rejection(status) {
        metrics::counter!(
            REQUESTS_REJECTED_TOTAL,
            "method" => method,
            "route" => route.clone(),
            "status" => code,
        )
        .increment(1);
    }
    let status = status_class(status);
    metrics::counter!(
        REQUESTS_TOTAL,
        "method" => method,
        "route" => route.clone(),
        "status" => status,
    )
    .increment(1);
    metrics::histogram!(
        REQUEST_DURATION_SECONDS,
        "method" => method,
        "route" => route,
        "status" => status,
    )
    .record(elapsed);
}

/// Health probes are exempt from instrumentation noise (ADR 0012), like the rate
/// limiter. Checked on the raw path, before any recording.
fn is_health_probe(path: &str) -> bool {
    path.starts_with("/health")
}

/// Middleware recording the request counter, latency histogram and in-flight gauge
/// against the [`metrics`] facade. See the module docs for the cardinality
/// guarantees. Health probes are skipped.
///
/// Mount it with [`axum::middleware::from_fn`]; the framework mounts the
/// allocation-lighter [`MetricsLayer`], which records the same series.
pub async fn track_metrics(request: Request, next: Next) -> Response {
    if is_health_probe(request.uri().path()) {
        return next.run(request).await;
    }

    // The matched route TEMPLATE (e.g. `/v1/projects/{id}`), never the concrete
    // path: this is the single most important cardinality control. Absent on a
    // 404 — collapsed to one `<unmatched>` series, borrowed so a path-scanner's
    // request allocates nothing for the label.
    let route: SharedString = request
        .extensions()
        .get::<MatchedPath>()
        .map(|p| SharedString::from(p.as_str().to_owned()))
        .unwrap_or(SharedString::const_str(UNMATCHED_ROUTE));
    let method = method_label(request.method());

    let guard = InFlightGuard::enter();
    let started = Instant::now();
    let response = next.run(request).await;
    let elapsed = started.elapsed().as_secs_f64();
    drop(guard);

    record(method, route, response.status().as_u16(), elapsed);
    response
}

/// A tower [`Layer`] recording what [`track_metrics`] records, without the boxed
/// future and per-request service clone of `from_fn`, and without copying the
/// route template per request: each wrapped route keeps its template in one
/// shared `Arc<str>`.
#[derive(Debug, Clone, Copy, Default)]
pub struct MetricsLayer;

impl<S> Layer<S> for MetricsLayer {
    type Service = MetricsService<S>;

    fn layer(&self, inner: S) -> Self::Service {
        MetricsService {
            inner,
            route: Arc::new(OnceLock::new()),
        }
    }
}

/// The service [`MetricsLayer`] wraps around a route. `Router::layer` wraps each
/// route separately, so the first matched template is cached for the clones
/// that serve that route's later requests.
#[derive(Debug, Clone)]
pub struct MetricsService<S> {
    inner: S,
    route: Arc<OnceLock<Arc<str>>>,
}

impl<S> MetricsService<S> {
    /// The route label: the cached template when it is the one this request
    /// matched (always, for a service `Router::layer` built), an owned copy
    /// otherwise, and the `<unmatched>` constant on a 404.
    fn route_label(&self, matched: Option<&MatchedPath>) -> SharedString {
        let Some(matched) = matched else {
            return SharedString::const_str(UNMATCHED_ROUTE);
        };
        let cached = self.route.get_or_init(|| Arc::from(matched.as_str()));
        if **cached == *matched.as_str() {
            SharedString::from(Arc::clone(cached))
        } else {
            SharedString::from(matched.as_str().to_owned())
        }
    }
}

impl<S, B, R> Service<axum::http::Request<B>> for MetricsService<S>
where
    S: Service<axum::http::Request<B>, Response = axum::http::Response<R>>,
{
    type Response = axum::http::Response<R>;
    type Error = S::Error;
    type Future = MetricsFuture<S::Future>;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.inner.poll_ready(cx)
    }

    fn call(&mut self, request: axum::http::Request<B>) -> Self::Future {
        let recording = (!is_health_probe(request.uri().path())).then(|| {
            let route = self.route_label(request.extensions().get::<MatchedPath>());
            let method = method_label(request.method());
            let guard = InFlightGuard::enter();
            Recording {
                route,
                method,
                started: Instant::now(),
                guard,
            }
        });
        MetricsFuture {
            inner: self.inner.call(request),
            recording,
        }
    }
}

/// What a request in flight carries until it finishes. Dropping it unfinished (a
/// cancelled request) still decrements the in-flight gauge through the guard.
#[derive(Debug)]
struct Recording {
    route: SharedString,
    method: &'static str,
    started: Instant,
    guard: InFlightGuard,
}

pin_project! {
    /// The response future of [`MetricsService`].
    #[derive(Debug)]
    pub struct MetricsFuture<F> {
        #[pin]
        inner: F,
        recording: Option<Recording>,
    }
}

impl<F, R, E> Future for MetricsFuture<F>
where
    F: Future<Output = Result<axum::http::Response<R>, E>>,
{
    type Output = F::Output;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.project();
        let result = ready!(this.inner.poll(cx));
        if let Some(recording) = this.recording.take() {
            let elapsed = recording.started.elapsed().as_secs_f64();
            drop(recording.guard);
            if let Ok(response) = &result {
                record(
                    recording.method,
                    recording.route,
                    response.status().as_u16(),
                    elapsed,
                );
            }
        }
        Poll::Ready(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_controls_refusals_get_an_exact_status() {
        for (code, label) in [
            (401, "401"),
            (403, "403"),
            (429, "429"),
            (503, "503"),
            (504, "504"),
        ] {
            assert_eq!(rejection(code), Some(label));
        }
        for code in [200, 201, 400, 404, 408, 409, 422, 500, 502] {
            assert_eq!(rejection(code), None, "{code} is not a control's refusal");
        }
    }

    #[test]
    fn status_classes_collapse_to_five_buckets() {
        assert_eq!(status_class(100), "1xx");
        assert_eq!(status_class(200), "2xx");
        assert_eq!(status_class(204), "2xx");
        assert_eq!(status_class(301), "3xx");
        assert_eq!(status_class(404), "4xx");
        assert_eq!(status_class(503), "5xx");
        assert_eq!(status_class(599), "5xx");
    }

    #[test]
    fn standard_methods_are_static_and_custom_collapses_to_other() {
        assert_eq!(method_label(&Method::GET), "GET");
        assert_eq!(method_label(&Method::DELETE), "DELETE");
        assert_eq!(method_label(&Method::PATCH), "PATCH");
        let custom = Method::from_bytes(b"PURGE").unwrap();
        assert_eq!(method_label(&custom), "OTHER");
    }
}
