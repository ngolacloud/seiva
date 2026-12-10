//! Integration proof for ADR 0027 metrics: the framework app records a
//! low-cardinality HTTP series against the `metrics` facade, and the Prometheus
//! recorder (installed by `seiva-observability`) exposes it.
//!
//! Gated on the `metrics` feature, so plain `cargo test --workspace` (default
//! features) skips it; run it with `cargo test -p seiva-server --features metrics`.
//! Driven through the router with `oneshot` — no live port, deterministic.
#![cfg(feature = "metrics")]

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use seiva::worker::{run_worker, WorkerConfig};
use seiva_http::{Health, HttpSecurity, RateLimit};
use tower::ServiceExt; // for `oneshot`

async fn get(app: &axum::Router, uri: &str) -> StatusCode {
    app.clone()
        .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
        .await
        .unwrap()
        .status()
}

#[tokio::test]
async fn metrics_records_low_cardinality_http_series() {
    // The Prometheus recorder is process-global and install-once; this test owns
    // it (it is the only test in this binary that installs one).
    let handle =
        seiva_observability::metrics::install_recorder().expect("the recorder installs once");

    // The framework app (health, `/openapi.json`, `/docs`) carries the metrics
    // middleware through `apply_framework_layers`.
    let app = seiva_http::router(Health::starting());

    // A matched route (2xx)...
    assert_eq!(get(&app, "/openapi.json").await, StatusCode::OK);
    // ...a health probe, which must be EXEMPT from metrics (ADR 0012)...
    assert_eq!(get(&app, "/health/live").await, StatusCode::OK);
    // ...and an unmatched path (4xx), which collapses to a single `<unmatched>`
    // series so a 404 scanner cannot explode the cardinality.
    assert_eq!(get(&app, "/no-such-route").await, StatusCode::NOT_FOUND);

    // A rate-limited caller: the second request in the window is refused with a
    // `429`, which the refusal counter records by its exact status.
    let limited = seiva_http::router_with_security(
        Health::starting(),
        &HttpSecurity {
            rate_limit: Some(RateLimit {
                max_requests: 1,
                window: Duration::from_secs(60),
            }),
            ..HttpSecurity::default()
        },
    );
    assert_eq!(get(&limited, "/openapi.json").await, StatusCode::OK);
    assert_eq!(
        get(&limited, "/openapi.json").await,
        StatusCode::TOO_MANY_REQUESTS
    );

    // A worker with one failing pass among three: its counters are published while
    // it runs, not only logged at shutdown.
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    let tx = Mutex::new(Some(tx));
    let calls = AtomicU64::new(0);
    let report = run_worker(
        WorkerConfig::new("metrics-proof", Duration::ZERO),
        async {
            let _ = rx.await;
        },
        || {
            let n = calls.fetch_add(1, Ordering::SeqCst) + 1;
            if n == 3 {
                if let Some(tx) = tx.lock().unwrap().take() {
                    let _ = tx.send(());
                }
            }
            async move {
                if n == 2 {
                    Err("transient".into())
                } else {
                    Ok(4)
                }
            }
        },
    )
    .await;
    assert_eq!((report.passes, report.processed, report.errors), (3, 8, 1));

    let rendered = handle.render();

    // The counter exists, keyed by the route TEMPLATE and the status CLASS.
    assert!(
        rendered.contains("seiva_http_requests_total"),
        "the request counter must be exposed:\n{rendered}"
    );
    assert!(
        rendered.contains(r#"route="/openapi.json""#) && rendered.contains(r#"status="2xx""#),
        "a matched route is labelled by its template and status class:\n{rendered}"
    );
    assert!(
        rendered.contains(r#"route="<unmatched>""#) && rendered.contains(r#"status="4xx""#),
        "an unmatched path collapses to one bounded series:\n{rendered}"
    );

    // Cardinality guarantees: health probes are exempt and the tenant is never a
    // metric label (it belongs on a span, not in the Prometheus series space).
    assert!(
        !rendered.contains("/health"),
        "health probes must be exempt from metrics:\n{rendered}"
    );
    assert!(
        !rendered.contains("tenant"),
        "tenant must never be a metric label:\n{rendered}"
    );

    // The refusal counter names the exact status, and only for a control's refusal:
    // the 404 above is not one.
    assert!(
        rendered.contains(r#"seiva_http_requests_rejected_total{method="GET",route="/openapi.json",status="429"} 1"#),
        "a 429 is counted as a refusal by its exact status:\n{rendered}"
    );
    assert!(
        !rendered.contains(r#"status="404""#),
        "a 404 is not a control's refusal:\n{rendered}"
    );

    // The worker's counters, by worker name.
    for line in [
        r#"seiva_worker_passes_total{worker="metrics-proof"} 3"#,
        r#"seiva_worker_processed_total{worker="metrics-proof"} 8"#,
        r#"seiva_worker_errors_total{worker="metrics-proof"} 1"#,
    ] {
        assert!(rendered.contains(line), "missing `{line}`:\n{rendered}");
    }

    // The in-flight gauge and the latency histogram are published too.
    assert!(
        rendered.contains("seiva_http_requests_in_flight"),
        "the in-flight gauge must be exposed:\n{rendered}"
    );
    assert!(
        rendered.contains("seiva_http_request_duration_seconds"),
        "the latency histogram must be exposed:\n{rendered}"
    );
}
