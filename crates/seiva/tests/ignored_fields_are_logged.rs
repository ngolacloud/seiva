//! A facade with `unknown_fields = "ignore"` says which fields it ignores (ADR 0068). In a file
//! of its own: another test that reaches the same log line first can turn it off.

#![cfg(feature = "http")]

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use axum::body::Body;
use axum::http::Request;
use seiva::http::{Problem, Validate, ValidationError};
use serde_json::json;
use tower::ServiceExt;

#[derive(serde::Deserialize)]
pub struct Channel {
    slug: String,
    #[serde(default)]
    contacts: BTreeMap<String, Contact>,
}

#[derive(serde::Deserialize)]
pub struct Contact {}

impl Validate for Channel {
    fn validate(&self) -> Result<(), ValidationError> {
        Ok(())
    }
}

#[seiva::facade(version = "v1", unknown_fields = "ignore")]
pub trait Channels {
    #[public]
    async fn create(&self, cmd: Channel) -> Result<String, Problem>;
}

#[derive(Clone)]
pub struct Service;

#[seiva::controller]
impl Channels for Service {
    async fn create(&self, cmd: Channel) -> Result<String, Problem> {
        Ok(format!("{} {}", cmd.slug, cmd.contacts.len()))
    }
}

/// A writer the test reads back.
#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Log {
    fn write(&mut self, line: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(line);
        Ok(line.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn each_ignored_field_is_logged_without_its_value() {
    let log = Log::default();
    let writer = log.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_ansi(false)
        .with_writer(move || writer.clone())
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);
    let forged = format!("x\nforged line {}", "y".repeat(500));
    let sent = json!({ "slug": "rtp", "contacts": { "ana@example.com": { forged: "a secret" } } });
    let request = Request::post("/v1/channels")
        .header("content-type", "application/json")
        .body(Body::from(sent.to_string()))
        .unwrap();
    let response = channels_router(Service).oneshot(request).await.unwrap();
    assert_eq!(response.status(), 201);
    let log = String::from_utf8(log.0.lock().unwrap().clone()).unwrap();
    assert!(log.contains("Channel") && log.contains("ignored"), "{log}");
    assert!(log.contains("x\\nforged line"), "{log}");
    assert_eq!(log.lines().count(), 1, "{log}");
    assert!(
        log.len() < 400 && !log.contains("secret") && !log.contains("ana@"),
        "{log}"
    );
}
