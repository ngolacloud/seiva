//! A refused credential leaves a line in the log, and the credential does not (OWASP A09).
//!
//! Alone in its binary: `tracing` caches for the whole process whether a line is wanted,
//! and a test on another thread, with no subscriber, would turn this one off.

#![cfg(feature = "http")]

use std::io::Write;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::Request;
use axum::routing::get;
use axum::Router;
use seiva::http::{
    router_with_modules, AuthConfig, Health, HttpSecurity, Principal, RateLimit, TokenAuthenticator,
};
use tower::ServiceExt;

const GOOD: &str = "the-right-token";

async fn send(app: &Router, token: &str) {
    let peer: SocketAddr = "198.51.100.1:1000".parse().unwrap();
    let request = Request::builder()
        .uri("/x")
        .extension(ConnectInfo(peer))
        .header("authorization", format!("Bearer {token}"))
        .body(Body::empty())
        .unwrap();
    app.clone().oneshot(request).await.unwrap();
}

#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<u8>>>);

impl Write for Log {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().expect("log").write(bytes)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn a_refused_credential_is_logged_and_the_credential_is_not() {
    let log = Log::default();
    let writer = log.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_ansi(false)
        .with_writer(move || writer.clone())
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);

    let ana = Principal::in_tenant("ana", "acme", ["x"]);
    let auth = AuthConfig::bearer(Arc::new(TokenAuthenticator::new().with_token(GOOD, ana)));
    let security = HttpSecurity {
        rate_limit: Some(RateLimit {
            max_requests: 3,
            window: Duration::from_secs(60),
        }),
        ..HttpSecurity::default()
    };
    let module = Router::new().route("/x", get(|| async { "ok" }));
    let app = router_with_modules(Health::starting(), &security, auth, module);

    send(&app, GOOD).await;
    for _ in 0..6 {
        send(&app, "s3cret-guess").await;
    }

    let log = String::from_utf8(log.0.lock().expect("log").clone()).expect("text");
    let refused: Vec<&str> = log
        .lines()
        .filter(|line| line.contains("credential refused"))
        .collect();
    assert_eq!(refused.len(), 3, "one line per refusal, no flood: {log}");
    assert!(refused[0].contains("WARN") && refused[0].contains("seiva::auth"));
    assert!(refused[0].contains("198.51.100.1") && refused[0].contains("/x"));
    assert!(refused[0].contains("request_id"), "{}", refused[0]);
    assert_eq!(log.matches("too many refused credentials").count(), 1);
    assert!(!log.contains("s3cret-guess") && !log.contains(GOOD));
}
