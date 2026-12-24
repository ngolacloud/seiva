//! The HTTP half of W3C trace-context propagation (ADR 0027), behind the
//! `trace-context` feature.
//!
//! [`trace_context()`] opens one `http.request` span per request, parents it to the
//! caller's `traceparent`/`tracestate` when it sent one, runs the rest of the stack
//! inside it, and writes the resulting context back on the response. An upstream
//! service's trace therefore continues through this one, and everything the handler
//! does — including an event it publishes, whose envelope `inject_current` stamps
//! (`seiva::events`) — joins the same trace. The event half lives in
//! `seiva::observability::trace_context`; this module reuses its two calls and the
//! single global W3C propagator `seiva::observability::tracing::init` installs.
//!
//! The span carries the method and the matched route **template**, never the
//! concrete path, the query or a header. A malformed or absent `traceparent` leaves
//! the span a fresh root, as the W3C specification asks. Health probes are exempt,
//! as they are from the metrics and the rate limiter (ADR 0012).
//!
//! Without the feature this module is not compiled and the framework stack opens no
//! span, so the default build pays nothing per request.

use crate::observability::trace_context::{self, TraceContext};
use axum::extract::{MatchedPath, Request};
use axum::http::{HeaderMap, HeaderName, HeaderValue};
use axum::middleware::Next;
use axum::response::Response;
use tracing::Instrument;

/// The W3C header naming the parent span: `00-<trace-id>-<span-id>-<flags>`.
pub const TRACEPARENT_HEADER: &str = "traceparent";
/// The W3C header carrying vendor-specific trace state, verbatim.
pub const TRACESTATE_HEADER: &str = "tracestate";

/// The `http.route` value when no route matched: one constant, so a path scanner
/// cannot mint a span name per bogus path.
const UNMATCHED_ROUTE: &str = "<unmatched>";

fn header(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
}

fn echo(response: &mut Response, name: &'static str, value: Option<String>) {
    if let Some(value) = value.and_then(|v| HeaderValue::from_str(&v).ok()) {
        response
            .headers_mut()
            .insert(HeaderName::from_static(name), value);
    }
}

/// Middleware: one span per request, continued from the caller's trace context and
/// echoed on the response. The framework mounts it outermost when the
/// `trace-context` feature is on; mount it with [`axum::middleware::from_fn`] on a
/// router of your own.
pub async fn trace_context(request: Request, next: Next) -> Response {
    if request.uri().path().starts_with("/health") {
        return next.run(request).await;
    }

    let incoming = TraceContext {
        traceparent: header(request.headers(), TRACEPARENT_HEADER),
        tracestate: header(request.headers(), TRACESTATE_HEADER),
    };
    let route = request
        .extensions()
        .get::<MatchedPath>()
        .map_or(UNMATCHED_ROUTE, MatchedPath::as_str)
        .to_owned();
    let span = tracing::info_span!(
        "http.request",
        otel.kind = "server",
        http.request.method = %request.method(),
        http.route = %route,
    );
    trace_context::set_parent(&span, &incoming);

    let mut response = next.run(request).instrument(span.clone()).await;

    // The context of THIS request's span, so a caller can link its own span to it.
    let outgoing = span.in_scope(trace_context::inject_current);
    echo(&mut response, TRACEPARENT_HEADER, outgoing.traceparent);
    echo(&mut response, TRACESTATE_HEADER, outgoing.tracestate);
    response
}
