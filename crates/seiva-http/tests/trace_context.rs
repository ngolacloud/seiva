//! Proof of the HTTP-boundary trace-context propagation (ADR 0027): a request that
//! carries a W3C `traceparent` continues the caller's trace through the framework
//! stack, the handler runs inside that trace (so an event it publishes joins it),
//! and the response says which span handled it.
//!
//! Gated on the `trace-context` feature; run it with
//! `cargo test -p seiva-http --features trace-context`. Each test installs a real
//! tracer with an in-memory exporter and the single W3C propagator the facade reads,
//! as `seiva_observability::tracing::init` does at a real root.
#![cfg(feature = "trace-context")]

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::routing::get;
use axum::Router;
use opentelemetry::global;
use opentelemetry::trace::{SpanId, TraceId, TracerProvider as _};
use opentelemetry_sdk::propagation::TraceContextPropagator;
use opentelemetry_sdk::trace::{InMemorySpanExporter, SdkTracerProvider, SpanData};
use seiva_http::{router_with_modules, AuthConfig, Health, HttpSecurity};
use tower::ServiceExt; // for `oneshot`
use tracing_subscriber::prelude::*;

const TRACE_ID: &str = "4bf92f3577b34da6a3ce929b0e0e4736";
const PARENT_SPAN_ID: &str = "00f067aa0ba902b7";

/// What the handler saw as its own trace context: the `traceparent` an event it
/// published would carry on its envelope.
async fn whoami() -> String {
    seiva_observability::trace_context::inject_current()
        .traceparent
        .unwrap_or_default()
}

fn app() -> Router {
    router_with_modules(
        Health::starting(),
        &HttpSecurity::default(),
        AuthConfig::none(),
        Router::new().route("/v1/things/{id}", get(whoami)),
    )
}

struct Traced {
    exporter: InMemorySpanExporter,
    _provider: SdkTracerProvider,
    _guard: tracing::subscriber::DefaultGuard,
}

/// A tracer exporting synchronously on span close, bridged from `tracing`. The
/// subscriber is the thread's default, and `#[tokio::test]` runs on one thread, so
/// it is active across every `.await` of the request.
fn traced() -> Traced {
    let exporter = InMemorySpanExporter::default();
    let provider = SdkTracerProvider::builder()
        .with_simple_exporter(exporter.clone())
        .build();
    let tracer = provider.tracer("seiva-http-trace-test");
    global::set_text_map_propagator(TraceContextPropagator::new());
    let subscriber =
        tracing_subscriber::registry().with(tracing_opentelemetry::layer().with_tracer(tracer));
    Traced {
        exporter,
        _provider: provider,
        _guard: tracing::subscriber::set_default(subscriber),
    }
}

async fn send(uri: &str, traceparent: Option<&str>) -> (StatusCode, Option<String>, String) {
    let mut request = Request::builder().uri(uri);
    if let Some(tp) = traceparent {
        request = request.header("traceparent", tp);
    }
    let response = app()
        .oneshot(request.body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let echoed = response
        .headers()
        .get("traceparent")
        .map(|v| v.to_str().unwrap().to_owned());
    let body = axum::body::to_bytes(response.into_body(), 1 << 16)
        .await
        .unwrap();
    (status, echoed, String::from_utf8(body.to_vec()).unwrap())
}

fn request_spans(exporter: &InMemorySpanExporter) -> Vec<SpanData> {
    exporter
        .get_finished_spans()
        .unwrap()
        .into_iter()
        .filter(|span| span.name == "http.request")
        .collect()
}

fn attribute(span: &SpanData, key: &str) -> Option<String> {
    span.attributes
        .iter()
        .find(|kv| kv.key.as_str() == key)
        .map(|kv| kv.value.to_string())
}

#[tokio::test]
async fn an_inbound_traceparent_is_continued_through_the_handler_and_echoed() {
    let t = traced();
    let inbound = format!("00-{TRACE_ID}-{PARENT_SPAN_ID}-01");

    let (status, echoed, seen_by_handler) = send("/v1/things/42", Some(&inbound)).await;
    assert_eq!(status, StatusCode::OK);

    // The response names the span that handled the request: same trace, new span.
    let echoed = echoed.expect("the response carries the handling span's traceparent");
    assert!(
        echoed.starts_with(&format!("00-{TRACE_ID}-")),
        "the caller's trace continues: {echoed}"
    );
    assert!(
        !echoed.contains(PARENT_SPAN_ID),
        "the echoed span is this service's, not the caller's: {echoed}"
    );
    // The handler ran inside that trace: an event it published would carry it.
    assert!(
        seen_by_handler.starts_with(&format!("00-{TRACE_ID}-")),
        "the handler runs inside the caller's trace: {seen_by_handler:?}"
    );

    let spans = request_spans(&t.exporter);
    assert_eq!(spans.len(), 1, "one span per request");
    let span = &spans[0];
    assert_eq!(
        span.span_context.trace_id(),
        TraceId::from_hex(TRACE_ID).unwrap()
    );
    assert_eq!(
        span.parent_span_id,
        SpanId::from_hex(PARENT_SPAN_ID).unwrap(),
        "the caller's span is the parent"
    );
    assert!(echoed.contains(&span.span_context.span_id().to_string()));
    // The route TEMPLATE, never the concrete path.
    assert_eq!(
        attribute(span, "http.route").as_deref(),
        Some("/v1/things/{id}")
    );
    assert!(
        !span
            .attributes
            .iter()
            .any(|kv| kv.value.to_string().contains("/v1/things/42")),
        "the concrete path never reaches the span"
    );
}

#[tokio::test]
async fn without_a_traceparent_or_with_a_malformed_one_the_span_is_a_fresh_root() {
    let t = traced();

    for inbound in [None, Some("00-not-a-trace-01"), Some("garbage")] {
        let (status, echoed, _) = send("/v1/things/7", inbound).await;
        assert_eq!(status, StatusCode::OK);
        let echoed = echoed.expect("a fresh trace is still echoed");
        assert!(
            !echoed.contains(TRACE_ID),
            "{inbound:?} starts its own trace"
        );
    }

    let spans = request_spans(&t.exporter);
    assert_eq!(spans.len(), 3);
    for span in &spans {
        assert_eq!(span.parent_span_id, SpanId::INVALID, "a root span");
    }
}

#[tokio::test]
async fn health_probes_are_not_traced_and_unmatched_paths_share_one_route() {
    let t = traced();
    let inbound = format!("00-{TRACE_ID}-{PARENT_SPAN_ID}-01");

    let (status, echoed, _) = send("/health/live", Some(&inbound)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(echoed, None, "a health probe opens no span");

    let (status, _, _) = send("/no/such/path", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let spans = request_spans(&t.exporter);
    assert_eq!(spans.len(), 1, "only the unmatched request was traced");
    assert_eq!(
        attribute(&spans[0], "http.route").as_deref(),
        Some("<unmatched>")
    );
}
