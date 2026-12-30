//! An error body of the product's own (ADR 0067).

use std::sync::Arc;

use axum::body::Body;
use axum::http::Request;
use axum::Router;
use seiva::http::{
    router_with_modules, AuthConfig, ErrorFormat, Health, HttpSecurity, Principal, RateLimit,
    TokenAuthenticator,
};
use serde_json::{json, Value};
use tower::ServiceExt;

use crate::nested::{disks_router, Service};

#[derive(serde::Serialize, seiva::WireSchema)]
struct ApiFailure {
    error: String,
    code: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    request_id: Option<String>,
    at: Option<String>,
}

fn format() -> ErrorFormat {
    ErrorFormat::json(|problem| ApiFailure {
        error: problem.detail.as_deref().unwrap_or("").to_owned(),
        code: problem.type_uri.trim_start_matches("urn:seiva:").to_owned(),
        request_id: problem.request_id.as_deref().map(str::to_owned),
        at: problem.instance.as_deref().map(str::to_owned),
    })
}

fn app(security: &HttpSecurity) -> Router {
    let ana = Principal::new("ana", ["disks.create", "disks.read"]);
    let tokens = TokenAuthenticator::new().with_token("t", ana);
    let auth = AuthConfig::bearer(Arc::new(tokens));
    let modules = disks_router(Service);
    format().apply(router_with_modules(
        Health::starting(),
        security,
        auth,
        modules,
    ))
}

struct Answer {
    status: u16,
    headers: axum::http::HeaderMap,
    body: Value,
}

async fn send(app: &Router, verb: &str, uri: &str, token: &str, body: &str) -> Answer {
    let request = Request::builder()
        .method(verb)
        .uri(uri)
        .header("content-type", "application/json")
        .header("x-request-id", "r-1");
    let request = match token {
        "" => request,
        token => request.header("authorization", format!("Bearer {token}")),
    };
    let request = request.body(Body::from(body.to_owned())).unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    let (parts, body) = response.into_parts();
    let bytes = axum::body::to_bytes(body, usize::MAX).await.unwrap();
    Answer {
        status: parts.status.as_u16(),
        headers: parts.headers,
        body: serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    }
}

#[tokio::test]
async fn guard_authentication_and_arguments_answer_in_the_product_s_shape() {
    let app = app(&HttpSecurity::default());
    let disk = "/v2/projects/acme/disks/7";
    let disks = "/v2/projects/acme/disks";
    for (verb, uri, token, body, status, code) in [
        ("GET", disk, "", "", 401, "authentication-required"),
        ("GET", disk, "bad", "", 401, "credential-rejected"),
        ("DELETE", disk, "t", "", 403, "permission-required"),
        ("POST", disks, "t", "{", 422, "malformed-json"),
    ] {
        let answer = send(&app, verb, uri, token, body).await;
        assert_eq!(answer.status, status, "{verb} {uri}");
        assert_eq!(answer.body["code"], code, "{}", answer.body);
        assert_eq!(answer.body["request_id"], "r-1");
        assert_eq!(answer.body["at"], uri);
        assert_eq!(answer.headers["content-type"], "application/json");
        assert_eq!(answer.headers["x-request-id"], "r-1");
        assert_eq!(
            answer.headers.contains_key("www-authenticate"),
            status == 401
        );
        // The security headers are still there.
        assert!(answer.headers.contains_key("x-content-type-options"));
    }
    let good = send(&app, "GET", disk, "t", "").await;
    assert_eq!((good.status, good.body), (200, json!("get 7 in acme")));
}

#[tokio::test]
async fn a_rate_limit_keeps_retry_after() {
    let security = HttpSecurity {
        rate_limit: Some(RateLimit {
            max_requests: 1,
            window: RateLimit::DEFAULT_WINDOW,
        }),
        ..HttpSecurity::default()
    };
    let app = app(&security);
    let disk = "/v2/projects/acme/disks/7";
    assert_eq!(send(&app, "GET", disk, "t", "").await.status, 200);
    let refused = send(&app, "GET", disk, "t", "").await;
    assert_eq!(refused.status, 429);
    assert!(refused.headers.contains_key("retry-after"));
    assert_eq!(refused.body["code"], "rate-limit-exceeded");
}

#[tokio::test]
async fn the_served_document_describes_the_same_shape() {
    let security = HttpSecurity::default();
    let served = send(&app(&security), "GET", "/openapi.json", "", "")
        .await
        .body;
    let text = served.to_string();
    assert!(!text.contains("application/problem+json"));
    let failure = &served["components"]["schemas"]["Problem"];
    assert_eq!(failure["required"], json!(["error", "code"]));
    let get = &served["paths"]["/v2/projects/{project}/disks/{disk}"]["get"];
    let schema = &get["responses"]["403"]["content"]["application/json"]["schema"];
    assert_eq!(schema["$ref"], "#/components/schemas/Problem");

    // Without a format, the document is the one of always.
    let plain = router_with_modules(
        Health::starting(),
        &security,
        AuthConfig::none(),
        Router::new(),
    );
    let plain = send(&plain, "GET", "/openapi.json", "", "").await.body;
    assert!(plain.to_string().contains("application/problem+json"));
}
