//! End-to-end tests driving the router with `tower::ServiceExt::oneshot` — no
//! live server, no database, no broker, no example module.
//!
//! The framework router (`router`) is demo-free, so these tests cover it on its
//! own (health, `/docs`, `/openapi.json`) and exercise the guard + `Valid`
//! primitives through a small inline route built from the public API — the same
//! shape a generated controller produces, without depending on an example crate.

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use axum::middleware::{from_fn, from_fn_with_state};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};
use tower::ServiceExt;

use std::sync::Arc;

use seiva::http::{
    authn, permission_guard, request_id, router, router_with_modules, ApiKeyAuthenticator,
    AuthConfig, Authenticator, Authn, Health, HttpSecurity, Principal, RequiredPermission,
    TokenAuthenticator, Valid, Validate, ValidationError, PROBLEM_JSON, REQUEST_ID_HEADER,
};

/// Reads a response body into a JSON value.
async fn json_body(body: Body) -> Value {
    let bytes = axum::body::to_bytes(body, usize::MAX).await.unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

// --- An inline guarded + validated route, built from the public primitives ---

#[derive(Debug, Deserialize)]
struct DemoBody {
    title: String,
}

impl Validate for DemoBody {
    fn validate(&self) -> Result<(), ValidationError> {
        if self.title.trim().is_empty() {
            return Err(ValidationError::new("title must not be empty"));
        }
        Ok(())
    }
}

async fn demo_create(Valid(body): Valid<DemoBody>) -> Response {
    (
        StatusCode::CREATED,
        Json(json!({ "id": 1, "title": body.title })),
    )
        .into_response()
}

/// A route guarded by `demo.create` and validated by `Valid<DemoBody>`, wrapped
/// in the request-id middleware so a problem response carries a correlation id —
/// the exact composition a generated controller uses.
fn guarded_app() -> Router {
    Router::new()
        .route("/demo", post(demo_create))
        .layer(from_fn_with_state(
            RequiredPermission("demo.create"),
            permission_guard,
        ))
        .layer(from_fn(request_id))
}

#[tokio::test]
async fn guarded_route_happy_path_is_201_with_a_request_id() {
    let request = Request::builder()
        .method("POST")
        .uri("/demo")
        .header("content-type", "application/json")
        .extension(Arc::new(Principal::new("user-1", ["demo.create"])))
        .body(Body::from(r#"{"title":"first"}"#))
        .unwrap();

    let response = guarded_app().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);
    assert!(response.headers().contains_key(REQUEST_ID_HEADER));
    let body = json_body(response.into_body()).await;
    assert_eq!(body["title"], "first");
    assert_eq!(body["id"], 1);
}

#[tokio::test]
async fn guarded_route_without_permission_is_a_403_problem() {
    let request = Request::builder()
        .method("POST")
        .uri("/demo")
        .header("content-type", "application/json")
        .extension(Arc::new(Principal::new("user-2", ["demo.read"])))
        .body(Body::from(r#"{"title":"blocked"}"#))
        .unwrap();

    let response = guarded_app().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert_eq!(response.headers()["content-type"], PROBLEM_JSON);
    let body = json_body(response.into_body()).await;
    assert_eq!(body["status"], 403);
    assert_eq!(body["title"], "Forbidden");
    // The key a client translates. Asserted on the wire and not on the struct,
    // because a type that does not survive serialisation is no key at all.
    assert_eq!(body["type"], "urn:seiva:permission-required");
    assert!(body["detail"].as_str().unwrap().contains("demo.create"));
    assert!(body["request_id"].is_string());
}

#[tokio::test]
async fn guarded_route_anonymous_is_denied() {
    let request = Request::builder()
        .method("POST")
        .uri("/demo")
        .header("content-type", "application/json")
        .body(Body::from(r#"{"title":"anon"}"#))
        .unwrap();
    let response = guarded_app().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    // RFC 9110: a `401` says how to authenticate, even with no authn layer.
    assert_eq!(response.headers()["www-authenticate"], "Bearer");
    let body = json_body(response.into_body()).await;
    assert_eq!(body["type"], "urn:seiva:authentication-required");
}

#[tokio::test]
async fn a_body_not_declared_as_json_is_a_415_problem() {
    for content_type in [Some("text/plain"), None] {
        let mut request = Request::builder()
            .method("POST")
            .uri("/demo")
            .extension(Arc::new(Principal::new("user-1", ["demo.create"])));
        if let Some(content_type) = content_type {
            request = request.header("content-type", content_type);
        }
        let request = request.body(Body::from(r#"{"title":"first"}"#)).unwrap();

        let response = guarded_app().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);
        assert_eq!(response.headers()["content-type"], PROBLEM_JSON);
        let body = json_body(response.into_body()).await;
        assert_eq!(body["type"], "urn:seiva:unsupported-media-type");
        assert_eq!(body["instance"], "/demo");
        assert!(body["request_id"].is_string());
    }
}

#[tokio::test]
async fn invalid_body_is_a_422_problem() {
    let request = Request::builder()
        .method("POST")
        .uri("/demo")
        .header("content-type", "application/json")
        .extension(Arc::new(Principal::new("user-1", ["demo.create"])))
        .body(Body::from(r#"{"title":"   "}"#))
        .unwrap();

    let response = guarded_app().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(response.headers()["content-type"], PROBLEM_JSON);
    let body = json_body(response.into_body()).await;
    assert_eq!(body["status"], 422);
    assert_eq!(body["type"], "urn:seiva:validation-failed");
    assert!(body["detail"].as_str().unwrap().contains("title"));
}

#[tokio::test]
async fn malformed_json_is_a_422() {
    let request = Request::builder()
        .method("POST")
        .uri("/demo")
        .header("content-type", "application/json")
        .extension(Arc::new(Principal::new("user-1", ["demo.create"])))
        .body(Body::from("not json"))
        .unwrap();
    let response = guarded_app().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
}

// --- The framework router, demo-free ----------------------------------------

/// `/health/live` is `200` in every state; `/health/ready` tracks the lifecycle.
#[tokio::test]
async fn health_endpoints_track_lifecycle() {
    let health = Health::starting();

    let live = router(health.clone())
        .oneshot(
            Request::builder()
                .uri("/health/live")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(live.status(), StatusCode::OK);

    let ready = router(health.clone())
        .oneshot(
            Request::builder()
                .uri("/health/ready")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ready.status(), StatusCode::SERVICE_UNAVAILABLE);

    health.set_ready();
    let ready = router(health.clone())
        .oneshot(
            Request::builder()
                .uri("/health/ready")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ready.status(), StatusCode::OK);
    let body = json_body(ready.into_body()).await;
    assert_eq!(body["state"], "ready");

    health.set_draining();
    let ready = router(health.clone())
        .oneshot(
            Request::builder()
                .uri("/health/ready")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ready.status(), StatusCode::SERVICE_UNAVAILABLE);
}

/// `/docs` serves the interactive reference over the service's own spec.
#[tokio::test]
async fn docs_page_is_served() {
    let response = router(Health::starting())
        .oneshot(Request::builder().uri("/docs").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert!(response.headers()["content-type"]
        .to_str()
        .unwrap()
        .starts_with("text/html"));
}

/// The base framework serves **no** admin console: `/admin` is a `404`. The
/// console is an optional extension (`seiva::console_admin`, ADR 0008) a
/// composition root mounts explicitly; a plain backend carries none of it.
#[tokio::test]
async fn admin_is_not_part_of_the_base() {
    let response = router(Health::starting())
        .oneshot(
            Request::builder()
                .uri("/admin")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

/// `/openapi.json` is a valid 3.1 document carrying the framework version. The
/// demo-free `seiva::http` links no facade, so `paths` is an empty object here;
/// the full runtime that mounts modules documents their operations.
#[tokio::test]
async fn openapi_document_is_served() {
    let response = router(Health::starting())
        .oneshot(
            Request::builder()
                .uri("/openapi.json")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = json_body(response.into_body()).await;
    assert_eq!(body["openapi"], "3.1.0");
    assert!(body["info"]["version"].is_string());
    assert!(body["paths"].is_object());
}

#[tokio::test]
async fn openapi_response_is_cacheable_with_a_strong_etag() {
    let response = router(Health::starting())
        .oneshot(
            Request::builder()
                .uri("/openapi.json")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let headers = response.headers();
    assert_eq!(
        headers.get(header::CONTENT_TYPE).unwrap(),
        "application/json"
    );
    let etag = headers
        .get(header::ETAG)
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();
    assert!(
        etag.starts_with('"') && etag.ends_with('"'),
        "a strong ETag is a quoted validator: {etag}"
    );
    assert!(
        headers.get(header::CACHE_CONTROL).is_some(),
        "the document is cacheable"
    );
    // The cached bytes are exactly what the generator produces: the wire JSON is
    // unchanged by caching.
    let body = json_body(response.into_body()).await;
    assert_eq!(body, seiva::http::openapi_document());
}

#[tokio::test]
async fn openapi_matching_if_none_match_is_304_not_modified() {
    // One request to learn the current ETag.
    let first = router(Health::starting())
        .oneshot(
            Request::builder()
                .uri("/openapi.json")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let etag = first
        .headers()
        .get(header::ETAG)
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();

    // A conditional request carrying the matching validator is a 304 with no body.
    let second = router(Health::starting())
        .oneshot(
            Request::builder()
                .uri("/openapi.json")
                .header(header::IF_NONE_MATCH, &etag)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(second.status(), StatusCode::NOT_MODIFIED);
    let bytes = axum::body::to_bytes(second.into_body(), usize::MAX)
        .await
        .unwrap();
    assert!(bytes.is_empty(), "a 304 carries no body");
}

// --- The authn middleware (ADR 0006): deny-by-default, ahead of the guard ------

/// The guarded `/demo` route with the authentication middleware mounted *ahead*
/// of the permission guard, exactly as `router_with_auth` arranges them: authn
/// runs first and inserts the `Principal`, then the guard reads it.
fn authed_app(auth: TokenAuthenticator) -> Router {
    Router::new()
        .route("/demo", post(demo_create))
        .layer(from_fn_with_state(
            RequiredPermission("demo.create"),
            permission_guard,
        ))
        .layer(from_fn_with_state(
            Authn::bearer_only(Arc::new(auth) as Arc<dyn Authenticator>),
            authn,
        ))
        .layer(from_fn(request_id))
}

fn demo_authenticator() -> TokenAuthenticator {
    TokenAuthenticator::new().with_token(
        "good-token",
        Principal::in_tenant("user-1", "acme", ["demo.create"]),
    )
}

#[tokio::test]
async fn no_token_is_anonymous_and_a_guarded_route_is_401() {
    // Deny by default: a missing bearer is the anonymous principal, which holds
    // no permission, so the guard answers 401 — not the layer, which lets it
    // through (public routes must still serve).
    let request = Request::builder()
        .method("POST")
        .uri("/demo")
        .header("content-type", "application/json")
        .body(Body::from(r#"{"title":"x"}"#))
        .unwrap();
    let response = authed_app(demo_authenticator())
        .oneshot(request)
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        response.headers()[axum::http::header::CONTENT_TYPE],
        PROBLEM_JSON
    );
}

#[tokio::test]
async fn an_invalid_bearer_is_401_with_www_authenticate() {
    let request = Request::builder()
        .method("POST")
        .uri("/demo")
        .header("authorization", "Bearer not-a-real-token")
        .header("content-type", "application/json")
        .body(Body::from(r#"{"title":"x"}"#))
        .unwrap();
    let response = authed_app(demo_authenticator())
        .oneshot(request)
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(response.headers()["www-authenticate"], "Bearer");
    // Even a short-circuited 401 carries a correlation id.
    assert!(response.headers().contains_key(REQUEST_ID_HEADER));
}

#[tokio::test]
async fn a_valid_bearer_authenticates_and_the_guard_passes() {
    // The token maps to a Principal holding `demo.create`, so authn inserts it and
    // the guard admits the request: the identity flows end to end.
    let request = Request::builder()
        .method("POST")
        .uri("/demo")
        .header("authorization", "Bearer good-token")
        .header("content-type", "application/json")
        .body(Body::from(r#"{"title":"authed"}"#))
        .unwrap();
    let response = authed_app(demo_authenticator())
        .oneshot(request)
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);
    let body = json_body(response.into_body()).await;
    assert_eq!(body["title"], "authed");
}

#[tokio::test]
async fn a_valid_token_without_the_permission_is_403() {
    // Authentication succeeds, authorization does not: a read-only caller is
    // admitted by authn but refused by the guard. AuthN and AuthZ are distinct.
    let auth = TokenAuthenticator::new().with_token(
        "reader",
        Principal::in_tenant("user-2", "acme", ["demo.read"]),
    );
    let request = Request::builder()
        .method("POST")
        .uri("/demo")
        .header("authorization", "Bearer reader")
        .header("content-type", "application/json")
        .body(Body::from(r#"{"title":"x"}"#))
        .unwrap();
    let response = authed_app(auth).oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
}

// --- The opaque `X-API-Key` path (A1): alongside the bearer path ---------------

/// The guarded `/demo` route with the authn middleware mounted via
/// [`Authn::with_api_key`]: an `X-API-Key` authenticator runs alongside the bearer
/// one, exactly the two-source arrangement the middleware documents.
fn api_key_authed_app(bearer: TokenAuthenticator, api_key: ApiKeyAuthenticator) -> Router {
    let state = Authn::with_api_key(
        Arc::new(bearer) as Arc<dyn Authenticator>,
        Arc::new(api_key) as Arc<dyn Authenticator>,
    );
    Router::new()
        .route("/demo", post(demo_create))
        .layer(from_fn_with_state(
            RequiredPermission("demo.create"),
            permission_guard,
        ))
        .layer(from_fn_with_state(state, authn))
        .layer(from_fn(request_id))
}

fn demo_api_keys() -> ApiKeyAuthenticator {
    ApiKeyAuthenticator::new().with_key(
        "sk_live_good",
        Principal::in_tenant("svc-1", "acme", ["demo.create"]),
    )
}

#[tokio::test]
async fn a_valid_api_key_authenticates_and_the_guard_passes() {
    // `X-API-Key` maps to a Principal holding `demo.create`: authn inserts it and
    // the guard admits the request — the key's scopes flow end to end.
    let request = Request::builder()
        .method("POST")
        .uri("/demo")
        .header("x-api-key", "sk_live_good")
        .header("content-type", "application/json")
        .body(Body::from(r#"{"title":"via-key"}"#))
        .unwrap();
    let response = api_key_authed_app(demo_authenticator(), demo_api_keys())
        .oneshot(request)
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);
    let body = json_body(response.into_body()).await;
    assert_eq!(body["title"], "via-key");
}

#[tokio::test]
async fn an_unknown_api_key_is_401_with_www_authenticate_apikey() {
    let request = Request::builder()
        .method("POST")
        .uri("/demo")
        .header("x-api-key", "sk_live_nope")
        .header("content-type", "application/json")
        .body(Body::from(r#"{"title":"x"}"#))
        .unwrap();
    let response = api_key_authed_app(demo_authenticator(), demo_api_keys())
        .oneshot(request)
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(response.headers()["www-authenticate"], "ApiKey");
    assert!(response.headers().contains_key(REQUEST_ID_HEADER));
}

#[tokio::test]
async fn an_api_key_only_service_asks_for_an_api_key_and_not_a_bearer() {
    let modules = Router::new().route(
        "/guarded",
        axum::routing::get(|| async { "ok" }).layer(axum::middleware::from_fn_with_state(
            RequiredPermission("demo.read"),
            permission_guard,
        )),
    );
    let auth = seiva::http::AuthConfig::none()
        .with_api_key(Arc::new(demo_api_keys()) as Arc<dyn Authenticator>);
    let app = router_with_modules(
        Health::starting(),
        &seiva::http::HttpSecurity::default(),
        auth,
        modules,
    );
    let request = Request::builder()
        .uri("/guarded")
        .body(Body::empty())
        .unwrap();
    let response = app.oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(response.headers()["www-authenticate"], "ApiKey");
}

#[tokio::test]
async fn a_revoked_api_key_is_401() {
    // A key that once authenticated is refused after revocation — no stale access.
    let mut keys = demo_api_keys();
    assert!(keys.revoke("sk_live_good"));
    let request = Request::builder()
        .method("POST")
        .uri("/demo")
        .header("x-api-key", "sk_live_good")
        .header("content-type", "application/json")
        .body(Body::from(r#"{"title":"x"}"#))
        .unwrap();
    let response = api_key_authed_app(demo_authenticator(), keys)
        .oneshot(request)
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(response.headers()["www-authenticate"], "ApiKey");
}

#[tokio::test]
async fn the_bearer_path_still_works_alongside_the_api_key_path() {
    // With both sources configured, a request carrying only a bearer still
    // authenticates through the bearer authenticator — the paths are independent.
    let request = Request::builder()
        .method("POST")
        .uri("/demo")
        .header("authorization", "Bearer good-token")
        .header("content-type", "application/json")
        .body(Body::from(r#"{"title":"via-bearer"}"#))
        .unwrap();
    let response = api_key_authed_app(demo_authenticator(), demo_api_keys())
        .oneshot(request)
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);
    let body = json_body(response.into_body()).await;
    assert_eq!(body["title"], "via-bearer");
}

#[tokio::test]
async fn module_routes_merged_via_router_with_modules_get_the_authn_layer() {
    // The composition a real apps/<name>-api performs: a guarded module route,
    // merged THROUGH the framework layers (not after them). The authn layer must
    // apply to it — a bad bearer is a 401, proving the middleware is not bypassed.
    let module = Router::new()
        .route("/demo", post(demo_create))
        .layer(from_fn_with_state(
            RequiredPermission("demo.create"),
            permission_guard,
        ));
    let app = router_with_modules(
        Health::starting(),
        &HttpSecurity::default(),
        Some(Arc::new(demo_authenticator()) as Arc<dyn Authenticator>),
        module,
    );

    // Bad bearer → 401 from the authn layer (it reached the module route).
    let bad = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/demo")
                .header("authorization", "Bearer nope")
                .header("content-type", "application/json")
                .body(Body::from(r#"{"title":"x"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad.status(), StatusCode::UNAUTHORIZED);
    // And it carries the framework's security headers (the module route is inside them).
    assert_eq!(bad.headers()["x-content-type-options"], "nosniff");

    // Valid bearer → the Principal flows to the guard and the route runs.
    let ok = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/demo")
                .header("authorization", "Bearer good-token")
                .header("content-type", "application/json")
                .body(Body::from(r#"{"title":"authed"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ok.status(), StatusCode::CREATED);
}

#[tokio::test]
async fn router_with_modules_mounts_the_api_key_path_at_app_level() {
    // A1 fatia 2: the `X-API-Key` path must be reachable through the app-level
    // builder, not only via `Authn::with_api_key` on a hand-rolled layer. A real
    // `apps/<name>-api` hands `router_with_modules` an `AuthConfig::with_api_key`,
    // and a guarded module route then admits a valid key and refuses an unknown one.
    let module = Router::new()
        .route("/demo", post(demo_create))
        .layer(from_fn_with_state(
            RequiredPermission("demo.create"),
            permission_guard,
        ));
    let auth = AuthConfig::bearer(Arc::new(demo_authenticator()) as Arc<dyn Authenticator>)
        .with_api_key(Arc::new(demo_api_keys()) as Arc<dyn Authenticator>);
    let app = router_with_modules(Health::starting(), &HttpSecurity::default(), auth, module);

    // A valid `X-API-Key` authenticates and the guard passes → 201, through the
    // whole framework stack (the module route is inside the authn layer).
    let created = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/demo")
                .header("x-api-key", "sk_live_good")
                .header("content-type", "application/json")
                .body(Body::from(r#"{"title":"via-app-key"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(created.status(), StatusCode::CREATED);
    // And it carries the framework's security headers (the module route is inside them).
    assert_eq!(created.headers()["x-content-type-options"], "nosniff");
    let body = json_body(created.into_body()).await;
    assert_eq!(body["title"], "via-app-key");

    // An unknown key is refused by the authn layer before the route runs → 401.
    let denied = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/demo")
                .header("x-api-key", "sk_live_nope")
                .header("content-type", "application/json")
                .body(Body::from(r#"{"title":"x"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(denied.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(denied.headers()["www-authenticate"], "ApiKey");
}

#[tokio::test]
async fn a_problems_extension_members_reach_the_client() {
    // RFC 9457 section 3.2: the members a client acts on, beside the standard ones.
    let app = Router::new().route(
        "/full",
        post(|| async {
            seiva::http::ProblemResponse(
                seiva::http::Problem::conflict("an organisation has at most 3 domains")
                    .with_type("urn:example:limit-exceeded")
                    .with_extension("code", "LIMIT_EXCEEDED")
                    .with_extension("limit_key", "org.domains.max")
                    .with_extension("effective_value", 3)
                    .with_extension("current_value", 3),
            )
        }),
    );
    let request = Request::builder()
        .method("POST")
        .uri("/full")
        .body(Body::empty())
        .unwrap();
    let response = app.oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::CONFLICT);
    assert_eq!(response.headers()["content-type"], PROBLEM_JSON);
    let body = json_body(response.into_body()).await;
    assert_eq!(body["type"], "urn:example:limit-exceeded");
    assert_eq!(body["code"], "LIMIT_EXCEEDED");
    assert_eq!(body["limit_key"], "org.domains.max");
    assert_eq!(body["effective_value"], 3);
    assert_eq!(body["current_value"], 3);
}
