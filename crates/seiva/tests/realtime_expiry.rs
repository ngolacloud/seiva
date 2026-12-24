//! A live connection ends when the credential it was opened with does.

#![cfg(feature = "realtime-ws")]

use std::time::{Duration, SystemTime};

use axum::extract::ws::WebSocketUpgrade;
use axum::response::IntoResponse;
use axum::routing::get;
use axum::Router;
use seiva::identity::Principal;
use seiva::realtime::{serve_sse, serve_ws, Authenticated, Frame, Hub, WsConfig};
use seiva_core::ports::Scope;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const SOON: Duration = Duration::from_millis(300);

fn alice() -> Authenticated {
    let principal = Principal::new("alice", ["realtime.connect"]);
    Authenticated::new(principal, Scope::Global)
}

/// Opens a WebSocket (`/ws`) or an event stream (`/sse`), publishes one frame and
/// returns everything the server sent until it hung up, or `None` if it did not.
async fn listen(path: &str, identity: Authenticated) -> (Hub, Option<Vec<u8>>) {
    let hub = Hub::new();
    let ws = {
        let (hub, identity) = (hub.clone(), identity.clone());
        get(|upgrade: WebSocketUpgrade| async move {
            serve_ws(
                hub,
                upgrade,
                identity,
                vec!["news".into()],
                None,
                WsConfig::default(),
            )
            .unwrap()
        })
    };
    let sse = {
        let hub = hub.clone();
        get(|| async move {
            serve_sse(hub, identity, vec!["news".into()])
                .unwrap()
                .into_response()
        })
    };
    let app = Router::new().route("/ws", ws).route("/sse", sse);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut client = TcpStream::connect(listener.local_addr().unwrap())
        .await
        .unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await });

    let upgrade = if path == "/ws" {
        "Connection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\n\
         Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n"
    } else {
        "Connection: close\r\n"
    };
    let request = format!("GET {path} HTTP/1.1\r\nHost: localhost\r\n{upgrade}\r\n");
    client.write_all(request.as_bytes()).await.unwrap();
    // Bounded: an identity that already expired may be gone before it is seen.
    for _ in 0..50 {
        if hub.connection_count() > 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    hub.publish("news", Frame::text("hello")).await.unwrap();

    let mut heard = Vec::new();
    let ended = tokio::time::timeout(SOON * 5, client.read_to_end(&mut heard)).await;
    (hub, ended.is_ok().then_some(heard))
}

fn contains(heard: &[u8], what: &[u8]) -> bool {
    heard.windows(what.len()).any(|part| part == what)
}

#[tokio::test]
async fn a_websocket_closes_with_a_reason_when_the_token_expires() {
    let (hub, heard) = listen("/ws", alice().until(SystemTime::now() + SOON)).await;
    let heard = heard.expect("the server hangs up");
    assert!(contains(&heard, b"hello"), "it worked until then");
    // A close frame (0x88) with the status 1008.
    assert!(contains(&heard, b"\x88\x11\x03\xf0session expired"));
    assert_eq!(hub.connection_count(), 0);
}

#[tokio::test]
async fn an_event_stream_ends_when_the_token_expires() {
    let (hub, heard) = listen("/sse", alice().until(SystemTime::now() + SOON)).await;
    let heard = heard.expect("the server ends the stream");
    assert!(contains(&heard, b"data: hello"), "it worked until then");
    assert_eq!(hub.connection_count(), 0);
}

#[tokio::test]
async fn an_identity_that_already_expired_hears_nothing_for_long() {
    let (_, heard) = listen("/ws", alice().until(SystemTime::UNIX_EPOCH)).await;
    assert!(contains(
        &heard.expect("the server hangs up"),
        b"session expired"
    ));
}

#[tokio::test]
async fn without_an_expiry_the_connection_stays() {
    for path in ["/ws", "/sse"] {
        let (hub, heard) = listen(path, alice()).await;
        assert!(heard.is_none(), "{path} hung up");
        assert_eq!(hub.connection_count(), 1);
    }
}
