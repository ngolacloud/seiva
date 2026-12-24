//! A request that takes longer than `HttpSecurity::request_timeout` answers `408`; the
//! time a response already streaming takes is its own.

use std::time::Duration;

use axum::body::{to_bytes, Body};
use axum::http::{Request, StatusCode};
use axum::routing::get;
use axum::Router;
use seiva::http::{router_with_modules, AuthConfig, Health, HttpSecurity};
use tower::ServiceExt;

async fn answer(limit: u64, path: &str) -> (StatusCode, usize) {
    let slow = || tokio::time::sleep(Duration::from_secs(60));
    let modules = Router::new()
        .route("/slow", get(move || async move { slow().await }))
        .route(
            "/stream",
            get(move || async move {
                Body::from_stream(futures_util::stream::once(async move {
                    slow().await;
                    Ok::<_, std::io::Error>("late")
                }))
            }),
        );
    let security = HttpSecurity {
        request_timeout: Duration::from_secs(limit),
        ..HttpSecurity::default()
    };
    let app = router_with_modules(
        Health::starting(),
        &security,
        AuthConfig::default(),
        modules,
    );
    let request = Request::get(path).body(Body::empty()).expect("request");
    let response = app.oneshot(request).await.expect("infallible");
    let status = response.status();
    let body = to_bytes(response.into_body(), 100).await.expect("body");
    (status, body.len())
}

#[tokio::test(start_paused = true)]
async fn the_limit_is_the_configured_one_and_does_not_cut_a_stream() {
    assert_eq!(answer(59, "/slow").await.0, StatusCode::REQUEST_TIMEOUT);
    assert_eq!(answer(61, "/slow").await.0, StatusCode::OK);
    assert_eq!(answer(5, "/stream").await, (StatusCode::OK, 4));
}
