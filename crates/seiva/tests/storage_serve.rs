//! `serve_object`: what a video player sees over HTTP.

#![cfg(feature = "storage-http")]

use std::io::Cursor;

use axum::http::{HeaderMap, HeaderValue, Method, StatusCode};
use seiva::storage::{byte_reader, serve_object, LocalFsObjectStore, ObjectMeta, ObjectStore};
use seiva_core::ports::Scope;

async fn ask(method: Method, headers: &[(&'static str, &str)]) -> (StatusCode, HeaderMap, String) {
    let root = std::env::temp_dir().join(format!(
        "seiva-serve-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    let store = LocalFsObjectStore::new(root).await.unwrap();
    let scope = Scope::tenant("acme").unwrap();
    let body = byte_reader(Cursor::new(b"0123456789".to_vec()));
    let meta = ObjectMeta::new("video/mp4", 10);
    store.put(Some(&scope), "v.mp4", body, meta).await.unwrap();
    let headers = headers
        .iter()
        .map(|(name, value)| {
            let value = HeaderValue::from_str(value).unwrap();
            (axum::http::HeaderName::from_static(name), value)
        })
        .collect();
    let response = serve_object(&store, Some(&scope), "v.mp4", &method, &headers)
        .await
        .unwrap();
    let (parts, body) = response.into_parts();
    let bytes = axum::body::to_bytes(body, 1024).await.unwrap();
    let text = String::from_utf8(bytes.to_vec()).unwrap();
    (parts.status, parts.headers, text)
}

#[tokio::test]
async fn the_whole_object_says_it_accepts_ranges() {
    let (status, headers, body) = ask(Method::GET, &[]).await;
    assert_eq!((status, body.as_str()), (StatusCode::OK, "0123456789"));
    assert_eq!(headers["accept-ranges"], "bytes");
    assert_eq!(headers["content-length"], "10");
    assert_eq!(headers["content-type"], "video/mp4");
    assert_eq!(headers["x-content-type-options"], "nosniff");
}

#[tokio::test]
async fn a_range_is_a_206_with_only_those_bytes() {
    let (status, headers, body) = ask(Method::GET, &[("range", "bytes=2-4")]).await;
    assert_eq!(
        (status, body.as_str()),
        (StatusCode::PARTIAL_CONTENT, "234")
    );
    assert_eq!(headers["content-range"], "bytes 2-4/10");
    assert_eq!(headers["content-length"], "3");
}

#[tokio::test]
async fn a_range_outside_the_object_is_a_416_with_its_size() {
    let (status, headers, body) = ask(Method::GET, &[("range", "bytes=50-")]).await;
    assert_eq!(status, StatusCode::RANGE_NOT_SATISFIABLE);
    assert_eq!(headers["content-range"], "bytes */10");
    assert!(body.is_empty());
}

#[tokio::test]
async fn head_and_unsupported_ranges_describe_the_whole_object() {
    let (status, headers, body) = ask(Method::HEAD, &[("range", "bytes=2-4")]).await;
    assert_eq!((status, body.as_str()), (StatusCode::OK, ""));
    assert_eq!(headers["content-length"], "10");
    for ask_for in [
        &[("range", "bytes=0-1,4-5")][..],
        &[("range", "bytes=0-1"), ("if-range", "\"v1\"")][..],
    ] {
        let (status, _, body) = ask(Method::GET, ask_for).await;
        assert_eq!((status, body.len()), (StatusCode::OK, 10));
    }
}
