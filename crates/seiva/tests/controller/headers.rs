//! Headers that a method declares with `#[header(..)]` (ADR 0065).

use axum::body::Body;
use axum::http::{HeaderValue, Request};
use seiva::contract::Facade;
use seiva::http::Ctx;
use seiva::openapi::{openapi_document, ApiInfo};
use serde_json::{json, Value};
use tower::ServiceExt;

use crate::routed::Never;

#[seiva::facade(version = "v1")]
pub trait Papers {
    #[public]
    #[route(PUT, "{id}")]
    #[header("If-Match", required)]
    #[header("Idempotency-Key")]
    async fn replace(&self, ctx: &Ctx, id: u64) -> Result<String, Never>;
}

#[derive(Clone)]
pub struct Service;

#[seiva::controller]
impl Papers for Service {
    async fn replace(&self, ctx: &Ctx, id: u64) -> Result<String, Never> {
        let key = ctx.idempotency_key().map(|key| key.as_str());
        let version = ctx.header("if-match");
        Ok(format!(
            "{id} {version:?} {key:?} {:?}",
            ctx.header("x-other")
        ))
    }
}

async fn send(headers: &[(&str, &[u8])]) -> (u16, Value) {
    let mut request = Request::put("/v1/papers/7").header("x-other", "seen by nobody");
    for (name, value) in headers {
        request = request.header(*name, HeaderValue::from_bytes(value).unwrap());
    }
    let request = request.body(Body::empty()).unwrap();
    let response = papers_router(Service).oneshot(request).await.unwrap();
    let status = response.status().as_u16();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX);
    (
        status,
        serde_json::from_slice(&bytes.await.unwrap()).unwrap(),
    )
}

#[tokio::test]
async fn the_method_reads_what_it_declares_and_nothing_else() {
    let (status, body) = send(&[("if-match", b"\"a\""), ("If-Match", b"\"b\"")]).await;
    let seen = r#"7 Some("\"a\", \"b\"") None None"#;
    assert_eq!((status, body), (200, json!(seen)));
    let (_, body) = send(&[("if-match", b"*"), ("idempotency-key", b"k-1")]).await;
    assert_eq!(body, json!(r#"7 Some("*") Some("k-1") None"#));
}

#[tokio::test]
async fn a_missing_or_unreadable_header_is_refused_by_name() {
    for (headers, name) in [
        (&[] as &[(&str, &[u8])], "If-Match"),
        (&[("if-match", b"\xff")], "If-Match"),
        // Without this the call would go ahead as if no key had been sent.
        (
            &[("if-match", b"*"), ("idempotency-key", b"has space")],
            "Idempotency-Key",
        ),
    ] {
        let (status, body) = send(headers).await;
        assert_eq!(status, 400, "{headers:?}");
        assert!(body["detail"].as_str().unwrap().contains(name), "{body}");
    }
}

#[test]
fn the_document_has_them_as_parameters() {
    let info = ApiInfo {
        title: "papers".into(),
        version: "1".into(),
    };
    let doc = openapi_document(info, &[PapersFacade::DESCRIPTOR]);
    let put = &doc["paths"]["/v1/papers/{id}"]["put"];
    let text = json!({ "type": "string" });
    assert_eq!(
        put["parameters"].as_array().unwrap()[1..],
        [
            json!({ "name": "If-Match", "in": "header", "required": true, "schema": text }),
            json!({ "name": "Idempotency-Key", "in": "header", "required": false, "schema": text }),
        ]
    );
    assert!(put["responses"].get("400").is_some());
}
