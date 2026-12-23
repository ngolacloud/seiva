//! RT-4 regression: a shutdown signal must not close the listener at the same
//! instant readiness turns `503`.
//!
//! Kubernetes removes a terminating pod from the Service endpoints
//! asynchronously, so new connections keep arriving for a few seconds after
//! `SIGTERM`. `serve_router_with_drain` flips `/health/ready` to `503` first,
//! keeps accepting and serving for the drain delay, and only then stops
//! accepting. Without the delay the requests below are refused.
//!
//! Driven over a real socket (raw HTTP/1.1), since "the listener still accepts"
//! cannot be observed through `oneshot`.

use std::net::SocketAddr;
use std::time::{Duration, Instant};

use axum::routing::get;
use seiva::http::{router, Health, HealthState};
use seiva::server::serve_router_with_drain;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::oneshot;

/// Long enough for three local requests on a loaded host, short for a test.
const DRAIN: Duration = Duration::from_secs(3);

/// One `GET` on a fresh connection; the response status code, or the I/O error
/// (e.g. connection refused once the listener is closed).
async fn status(addr: SocketAddr, path: &str) -> std::io::Result<u16> {
    let mut tcp = TcpStream::connect(addr).await?;
    tcp.write_all(
        format!("GET {path} HTTP/1.1\r\nhost: localhost\r\nconnection: close\r\n\r\n").as_bytes(),
    )
    .await?;
    let mut raw = Vec::new();
    tcp.read_to_end(&mut raw).await?;
    let text = String::from_utf8_lossy(&raw);
    // "HTTP/1.1 200 OK\r\n..."
    text.get(9..12)
        .and_then(|code| code.parse().ok())
        .ok_or_else(|| std::io::Error::other(format!("not an HTTP response: {text:?}")))
}

#[tokio::test(flavor = "multi_thread")]
async fn readiness_is_503_while_requests_are_still_served_until_the_drain_ends() {
    // Learn a free port, then serve on it.
    let addr = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let health = Health::starting();
    let app = router(health.clone()).route("/work", get(|| async { "done" }));
    let (stop, stopped) = oneshot::channel::<()>();
    let server = tokio::spawn(serve_router_with_drain(
        addr,
        app,
        health.clone(),
        DRAIN,
        async move {
            let _ = stopped.await;
        },
    ));

    // Up and Ready.
    let mut ready = None;
    for _ in 0..250 {
        if let Ok(code) = status(addr, "/health/ready").await {
            ready = Some(code);
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(ready, Some(200), "the server never became ready");

    // The shutdown signal: readiness flips to Draining...
    stop.send(()).unwrap();
    let signalled = Instant::now();
    while health.state() != HealthState::Draining {
        assert!(
            signalled.elapsed() < Duration::from_secs(2),
            "health never went Draining"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }

    // ...but inside the drain window the listener still accepts NEW connections:
    // readiness answers 503, liveness 200, and an ordinary request is served.
    assert_eq!(
        status(addr, "/health/ready")
            .await
            .expect("the listener must still accept during the drain"),
        503
    );
    assert_eq!(
        status(addr, "/health/live")
            .await
            .expect("the listener must still accept during the drain"),
        200,
        "liveness stays 200 while draining"
    );
    assert_eq!(
        status(addr, "/work")
            .await
            .expect("an ordinary request must still be served during the drain"),
        200
    );
    assert!(
        signalled.elapsed() < DRAIN,
        "the checks above must run inside the drain window ({:?} elapsed)",
        signalled.elapsed()
    );
    assert!(
        !server.is_finished(),
        "serve returned before the drain delay ended"
    );

    // After the delay the server stops accepting and returns cleanly.
    tokio::time::timeout(DRAIN + Duration::from_secs(10), server)
        .await
        .expect("the server did not stop after the drain")
        .unwrap()
        .unwrap();
    assert!(
        signalled.elapsed() >= DRAIN,
        "the listener closed after {:?}, before the {DRAIN:?} drain delay",
        signalled.elapsed()
    );
    assert!(
        TcpStream::connect(addr).await.is_err(),
        "the listener must be closed once the drain is over"
    );
}
