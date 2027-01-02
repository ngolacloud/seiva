//! End-to-end tests driving the generated `widgets_router` with
//! `tower::ServiceExt::oneshot` — no live server, no database.

mod error_format;
mod headers;
mod nested;
mod published;
mod routed;
mod scoped;
mod widgets;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use serde_json::Value;
use tower::ServiceExt;

use seiva::http::{Principal, PROBLEM_JSON};
use widgets::{widgets_router, WidgetService};

/// Reads a response body into a JSON value.
async fn json_body(body: Body) -> Value {
    let bytes = axum::body::to_bytes(body, usize::MAX).await.unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

/// The guarded `create` route denies an anonymous caller with `401`, proving the
/// permission is enforced and read from the descriptor (`widgets.create`).
#[tokio::test]
async fn create_is_refused_without_a_credential() {
    let request = Request::builder()
        .method("POST")
        .uri("/v2/widgets")
        .header("content-type", "application/json")
        .body(Body::from(r#"{"name":"blocked"}"#))
        .unwrap();

    let response = widgets_router(WidgetService)
        .oneshot(request)
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        response.headers()["content-type"],
        PROBLEM_JSON,
        "a denied request is served as application/problem+json"
    );
    let body = json_body(response.into_body()).await;
    assert_eq!(body["status"], 401);
    assert!(
        body["detail"].as_str().unwrap().contains("widgets.create"),
        "the detail names the permission read from the descriptor"
    );
}

/// A caller holding a different permission is still denied — the guard matches
/// the descriptor's permission exactly.
#[tokio::test]
async fn create_is_forbidden_with_wrong_permission() {
    let request = Request::builder()
        .method("POST")
        .uri("/v2/widgets")
        .header("content-type", "application/json")
        .extension(std::sync::Arc::new(Principal::new(
            "user",
            ["widgets.read"],
        )))
        .body(Body::from(r#"{"name":"blocked"}"#))
        .unwrap();

    let response = widgets_router(WidgetService)
        .oneshot(request)
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::FORBIDDEN);
}

/// With the required permission and a valid body the guarded `create` route
/// succeeds with `201`, and the DTO comes back as JSON.
#[tokio::test]
async fn create_succeeds_with_permission() {
    let request = Request::builder()
        .method("POST")
        .uri("/v2/widgets")
        .header("content-type", "application/json")
        .extension(std::sync::Arc::new(Principal::new(
            "user",
            ["widgets.create"],
        )))
        .body(Body::from(r#"{"name":"first"}"#))
        .unwrap();

    let response = widgets_router(WidgetService)
        .oneshot(request)
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::CREATED);
    let body = json_body(response.into_body()).await;
    assert_eq!(body["id"], 1);
    assert_eq!(body["name"], "first");
}

/// The path version comes from the descriptor (`v2`), not a hard-coded `v1`:
/// the `v1` path does not exist, so it is a `404`.
#[tokio::test]
async fn path_version_comes_from_descriptor() {
    // Wrong version: no such route.
    let wrong = Request::builder()
        .method("POST")
        .uri("/v1/widgets")
        .header("content-type", "application/json")
        .extension(std::sync::Arc::new(Principal::new(
            "user",
            ["widgets.create"],
        )))
        .body(Body::from(r#"{"name":"x"}"#))
        .unwrap();
    let response = widgets_router(WidgetService).oneshot(wrong).await.unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);

    // Right version: the route is mounted.
    let right = Request::builder()
        .method("POST")
        .uri("/v2/widgets")
        .header("content-type", "application/json")
        .extension(std::sync::Arc::new(Principal::new(
            "user",
            ["widgets.create"],
        )))
        .body(Body::from(r#"{"name":"x"}"#))
        .unwrap();
    let response = widgets_router(WidgetService).oneshot(right).await.unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);
}

/// The generated write route takes JSON only. `text/plain` is what a browser
/// sends across origins without a CORS preflight.
#[tokio::test]
async fn a_body_not_declared_as_json_is_415_problem() {
    let request = Request::builder()
        .method("POST")
        .uri("/v2/widgets")
        .header("content-type", "text/plain")
        .extension(std::sync::Arc::new(Principal::new(
            "user",
            ["widgets.create"],
        )))
        .body(Body::from(r#"{"name":"gear"}"#))
        .unwrap();

    let response = widgets_router(WidgetService)
        .oneshot(request)
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);
    assert_eq!(response.headers()["content-type"], PROBLEM_JSON);
}

/// A body that parses but fails `Validate` (empty name) is a `422` RFC 9457
/// problem. The permission is supplied so the failure is the body, not the guard.
#[tokio::test]
async fn invalid_body_is_422_problem() {
    let request = Request::builder()
        .method("POST")
        .uri("/v2/widgets")
        .header("content-type", "application/json")
        .extension(std::sync::Arc::new(Principal::new(
            "user",
            ["widgets.create"],
        )))
        .body(Body::from(r#"{"name":"   "}"#))
        .unwrap();

    let response = widgets_router(WidgetService)
        .oneshot(request)
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(response.headers()["content-type"], PROBLEM_JSON);
    let body = json_body(response.into_body()).await;
    assert_eq!(body["status"], 422);
    assert!(body["detail"].as_str().unwrap().contains("name"));
}

/// The `get` convention mounts `GET /v2/widgets/{id}` and extracts the id from
/// the path, calling the facade with it.
#[tokio::test]
async fn get_reads_id_from_path() {
    let request = Request::builder()
        .method("GET")
        .uri("/v2/widgets/42")
        .extension(std::sync::Arc::new(Principal::new(
            "user",
            ["widgets.read"],
        )))
        .body(Body::empty())
        .unwrap();

    let response = widgets_router(WidgetService)
        .oneshot(request)
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    let body = json_body(response.into_body()).await;
    assert_eq!(body["id"], 42);
    assert_eq!(body["name"], "fetched");
}

/// The unguarded `list` route (no `#[requires]`) serves an anonymous caller a
/// `200`, proving an empty `requires` is treated as unguarded. `list` and
/// `create` share the `/v2/widgets` path with different verbs, proving the
/// per-route merge keeps both.
#[tokio::test]
async fn list_is_unguarded() {
    let request = Request::builder()
        .method("GET")
        .uri("/v2/widgets")
        .body(Body::empty())
        .unwrap();

    let response = widgets_router(WidgetService)
        .oneshot(request)
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    let body = json_body(response.into_body()).await;
    assert!(body.is_array());
    assert_eq!(body[0]["id"], 1);
}

/// The path template axum matches is the one OpenAPI publishes, with the parameter's
/// name from the facade, and a `GET` route answers `HEAD` too.
#[tokio::test]
async fn the_route_is_the_one_the_contract_resolves() {
    use axum::extract::MatchedPath;
    use axum::middleware::{from_fn, Next};
    use seiva::contract::Facade;

    let descriptor = widgets::WidgetsFacade::DESCRIPTOR;
    let get = descriptor.route(descriptor.method("get").unwrap());
    assert_eq!(get.path, "/v2/widgets/{widget_id}");

    let app = widgets_router(WidgetService).layer(from_fn(
        |request: axum::extract::Request, next: Next| async move {
            let matched = request.extensions().get::<MatchedPath>().cloned();
            let mut response = next.run(request).await;
            response.extensions_mut().insert(matched);
            response
        },
    ));
    for (verb, uri, path) in [
        ("GET", "/v2/widgets/7", get.path.as_str()),
        ("HEAD", "/v2/widgets", "/v2/widgets"),
    ] {
        let request = Request::builder()
            .method(verb)
            .uri(uri)
            .extension(std::sync::Arc::new(Principal::new(
                "user",
                ["widgets.read"],
            )))
            .body(Body::empty())
            .unwrap();
        let response = app.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK, "{verb} {uri}");
        let matched = response.extensions().get::<Option<MatchedPath>>().unwrap();
        assert_eq!(matched.as_ref().unwrap().as_str(), path);
    }
}
