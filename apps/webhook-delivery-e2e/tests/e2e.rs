//! End-to-end proof that the ADR 0033 delivery engine, wired to the runtime,
//! delivers a signed webhook over real HTTPS.
//!
//! The whole wire, no doubles on the hot path except the ledger:
//!
//! 1. a [`DeliverySubscriber`] is registered on the event bus and a domain event
//!    is pushed through [`seiva::events::dispatch`] — the subscriber enqueues one
//!    owed [`Delivery`] into the ledger (the ADR 0021 enqueue side);
//! 2. one [`delivery_tick`] (the ADR 0034 job) claims the row, signs it with
//!    `seiva::webhooks`, validates egress, and POSTs it through a **real**
//!    [`ReqwestSender`] to a **local HTTPS** server;
//! 3. the server VERIFIES the Standard Webhooks signature and answers `200`;
//! 4. the ledger row is observed `Delivered`.
//!
//! The engine's egress guard blocks loopback/`localhost`, so the destination URL
//! uses a public-looking hostname (`webhook.test`) that reqwest is told to resolve
//! statically to `127.0.0.1` — the standard way to drive an SSRF-guarded client at
//! a local server without weakening the guard.

use std::net::TcpListener;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use axum::body::Bytes;
use axum::http::{HeaderMap, StatusCode};
use axum::routing::post;
use axum::Router;
use seiva::egress::client::GuardedClient;
use seiva::egress::resolve::StaticResolver;
use seiva::egress::EgressPolicy;
use seiva::events::{dispatch, SubscriberRegistry};
use seiva::messaging::CloudEvent;
use seiva::webhooks::delivery::{
    delivery_id, delivery_tick, DeliverySubscriber, InMemorySubscriptions, Subscription,
};
use seiva::webhooks::delivery::{
    DeliveryConfig, DeliveryEngine, DeliveryLedger, DeliveryStatus, InMemoryLedger, SigningSecrets,
};
use seiva::webhooks::{SignedHeaders, Webhook, DEFAULT_TOLERANCE};
use seiva_core::ports::Scope;
use seiva_core::testing::InMemoryIdempotencyStore;
use tokio::sync::oneshot;
use webhook_delivery_e2e::ReqwestSender;

const SECRET: &str = "whsec_MfKQ9r8GKYqrTwjUPD8ILPZIo2LaLaSw";
const SUBSCRIPTION: &str = "sub_1";
const EVENT_TYPE: &str = "order.placed";
const EVENT_ID: &str = "evt-e2e-1";

/// A `SigningSecrets` that hands the test secret to the one known subscription.
struct OneSecret;

impl SigningSecrets for OneSecret {
    fn signer(&self, subscription: &str) -> Option<Webhook> {
        (subscription == SUBSCRIPTION).then(|| Webhook::new(SECRET).unwrap())
    }
}

/// Start a local HTTPS server that verifies the Standard Webhooks signature of
/// every POST and signals the first verified delivery. Returns the bound port and
/// a receiver that fires once a correctly-signed request has arrived.
///
/// Two routes. `/ingest` is the endpoint a tenant would register, and it fires the
/// signal. `/bounce` answers `302 Location: …/ingest` and nothing else: it is a
/// public endpoint doing what the egress guard cannot check, since the guard vets
/// the URL that was **registered**. The two together let one test prove that the
/// signed POST never arrives at the place the redirect points to — and because
/// that place is `/ingest` on this same server, the proof is the signal staying
/// silent, and no real address is ever contacted.
async fn start_verifying_https_server() -> (u16, Vec<u8>, oneshot::Receiver<()>) {
    // rustls 0.23 needs a process-wide provider before a ServerConfig is built.
    let _ = rustls::crypto::ring::default_provider().install_default();

    // A self-signed certificate for the hostname the engine will POST to. Its PEM
    // comes back with the port and the client trusts it as a ROOT, so the
    // handshake is verified for real — the guarded client offers no way to turn
    // verification off, and this suite no longer needs one.
    let cert = rcgen::generate_simple_self_signed(vec!["webhook.test".to_string()]).unwrap();
    let pem = cert.cert.pem().into_bytes();
    let tls = axum_server::tls_rustls::RustlsConfig::from_pem(
        pem.clone(),
        cert.key_pair.serialize_pem().into_bytes(),
    )
    .await
    .unwrap();

    let (tx, rx) = oneshot::channel::<()>();
    let tx = Arc::new(std::sync::Mutex::new(Some(tx)));

    // Bind a std listener to an ephemeral port so the port is known before the
    // router is built: `/bounce` needs it to redirect to `/ingest` on itself.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();

    let app = Router::new().route(
        "/ingest",
        post(move |headers: HeaderMap, body: Bytes| {
            let tx = Arc::clone(&tx);
            async move {
                let id = headers.get("webhook-id").and_then(|v| v.to_str().ok());
                let ts = headers
                    .get("webhook-timestamp")
                    .and_then(|v| v.to_str().ok());
                let sig = headers
                    .get("webhook-signature")
                    .and_then(|v| v.to_str().ok());
                let (Some(id), Some(ts), Some(sig)) = (id, ts, sig) else {
                    return StatusCode::BAD_REQUEST;
                };
                let wh = Webhook::new(SECRET).unwrap();
                let signed = SignedHeaders {
                    id,
                    timestamp: ts,
                    signature: sig,
                };
                match wh.verify(&signed, &body, SystemTime::now(), DEFAULT_TOLERANCE) {
                    Ok(()) => {
                        // Fire the "delivered-and-verified" signal exactly once.
                        if let Some(tx) = tx.lock().unwrap().take() {
                            let _ = tx.send(());
                        }
                        StatusCode::OK
                    }
                    Err(_) => StatusCode::BAD_REQUEST,
                }
            }
        }),
    );
    let app = app.route(
        "/bounce",
        post(move || async move {
            (
                StatusCode::FOUND,
                [(
                    axum::http::header::LOCATION,
                    format!("https://webhook.test:{port}/ingest"),
                )],
            )
        }),
    );

    tokio::spawn(async move {
        axum_server::from_tcp_rustls(listener, tls)
            .expect("wrap the bound listener in the rustls acceptor")
            .serve(app.into_make_service())
            .await
            .unwrap();
    });

    (port, pem, rx)
}

/// The client the engine posts with: the production build plus the three things
/// only a test may say.
///
/// `never_follow()` is what `webhook-delivery-service`'s `delivery_client_builder`
/// carries, and it is spelled again here rather than imported because importing
/// it would pull the whole delivery service and its Postgres client into an
/// end-to-end test that does not need them. It is one call, and the test below is what
/// gives it teeth: delete it and that test goes red, which is the thing that was
/// not true of this suite before.
///
/// The three test-only parts: the lookup that sends `webhook.test` at the
/// loopback this server listens on, the permit for exactly that address, and the
/// server's own certificate as a trusted root. Note what is NOT here —
/// `reqwest`'s `.resolve()` override, which the guarded client does not expose
/// and which would bypass the guard if it did (an override is consulted ahead of
/// the configured resolver), and `danger_accept_invalid_certs`, which it will
/// never expose.
fn delivery_client(cert_pem: &[u8]) -> GuardedClient {
    GuardedClient::builder(
        EgressPolicy::https_only().permit_blocked_cidr("127.0.0.1/32".parse().unwrap()),
        Arc::new(StaticResolver::new().with("webhook.test", &["127.0.0.1"])),
    )
    .never_follow()
    .add_root_certificate(reqwest::Certificate::from_pem(cert_pem).unwrap())
    .build()
    .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_published_event_is_delivered_over_real_https_and_recorded() {
    let (port, cert_pem, verified) = start_verifying_https_server().await;

    // `webhook.test` passes the egress guard (not localhost, not an IP literal);
    // reqwest resolves it to the local server's loopback address + port. The
    // destination URL carries the real port so the connect targets it.
    let endpoint = format!("https://webhook.test:{port}/ingest");
    let client = delivery_client(&cert_pem);

    // The ledger (the durable source of truth) and the engine over the REAL sender.
    let ledger = InMemoryLedger::new();
    // Generous timeout; a tolerant breaker (this proves the happy path end-to-end).
    let mut breaker = DeliveryConfig::default().breaker;
    breaker.failure_threshold = 100;
    let config = DeliveryConfig {
        post_timeout: Duration::from_secs(10),
        breaker,
        ..Default::default()
    };
    let engine = DeliveryEngine::new(
        ledger.clone(),
        ReqwestSender::new(client),
        OneSecret,
        config,
    );

    // --- enqueue side (ADR 0021): the subscriber turns the event into an owed row.
    let mut subscriptions = InMemorySubscriptions::new();
    subscriptions.register(
        EVENT_TYPE,
        Subscription {
            id: SUBSCRIPTION.to_string(),
            endpoint: endpoint.clone(),
            scope: Scope::tenant("acme").unwrap(),
        },
    );
    let subscriber = DeliverySubscriber::new("webhooks", ledger.clone(), subscriptions);
    let mut registry = SubscriberRegistry::new();
    registry.register(EVENT_TYPE, Arc::new(subscriber));

    let event = CloudEvent::new(
        EVENT_ID,
        "/shop/orders",
        EVENT_TYPE,
        serde_json::json!({ "order": 7, "total": "42.00" }),
    );
    dispatch(&event, &registry, &InMemoryIdempotencyStore::new())
        .await
        .expect("the subscriber enqueues the owed delivery");

    let id = delivery_id(SUBSCRIPTION, EVENT_ID);
    // The row is owed and pending before any tick.
    assert_eq!(
        ledger.get(&id).await.unwrap().unwrap().status,
        DeliveryStatus::Pending,
        "the event is enqueued as owed"
    );

    // --- send side (ADR 0034): one tick claims the row and delivers it for real.
    let claimed = delivery_tick(&engine).await.expect("the tick runs");
    assert_eq!(claimed, 1, "the tick claimed the one due row");

    // The receiver actually got a correctly-signed request.
    tokio::time::timeout(Duration::from_secs(5), verified)
        .await
        .expect("the receiver got the delivery within the timeout")
        .expect("the verified signal fired");

    // --- the ledger records the terminal success.
    let row = ledger.get(&id).await.unwrap().unwrap();
    assert_eq!(
        row.status,
        DeliveryStatus::Delivered,
        "the ledger records Delivered after a 2xx over real HTTPS"
    );
    assert_eq!(row.last_http_status, Some(200));
    assert_eq!(row.attempt, 1, "delivered on the first attempt");
}

/// A public endpoint that answers `302` does not get the signed POST delivered
/// where it points, and the ledger records a permanent failure.
///
/// This is the end-to-end half of the guard. `validate_egress` vets the URL the
/// tenant **registered**, so an endpoint that answers
/// `302 Location: http://169.254.169.254/` would hand the signed POST to the
/// cloud metadata service — with `reqwest`'s default policy, which follows up to
/// ten redirects, and without the guard ever being wrong. The unit test in
/// `webhook-delivery-service/tests/no_redirects.rs` holds the client alone; this
/// one holds the whole chain: subscriber, ledger, engine, a real TLS handshake,
/// and the ledger row at the end of it.
///
/// The redirect points at `/ingest` on the same server, the one route that fires
/// the "a correctly-signed request arrived" signal. So the proof is that the
/// signal **never fires**, and nothing outside this process is ever contacted.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_redirecting_endpoint_is_not_followed_and_is_recorded_as_failed() {
    let (port, cert_pem, verified) = start_verifying_https_server().await;
    let endpoint = format!("https://webhook.test:{port}/bounce");

    let ledger = InMemoryLedger::new();
    let mut breaker = DeliveryConfig::default().breaker;
    breaker.failure_threshold = 100;
    let config = DeliveryConfig {
        post_timeout: Duration::from_secs(10),
        breaker,
        ..Default::default()
    };
    let engine = DeliveryEngine::new(
        ledger.clone(),
        ReqwestSender::new(delivery_client(&cert_pem)),
        OneSecret,
        config,
    );

    let mut subscriptions = InMemorySubscriptions::new();
    subscriptions.register(
        EVENT_TYPE,
        Subscription {
            id: SUBSCRIPTION.to_string(),
            endpoint: endpoint.clone(),
            scope: Scope::tenant("acme").unwrap(),
        },
    );
    let subscriber = DeliverySubscriber::new("webhooks", ledger.clone(), subscriptions);
    let mut registry = SubscriberRegistry::new();
    registry.register(EVENT_TYPE, Arc::new(subscriber));

    let event = CloudEvent::new(
        EVENT_ID,
        "/shop/orders",
        EVENT_TYPE,
        serde_json::json!({ "order": 7, "total": "42.00" }),
    );
    dispatch(&event, &registry, &InMemoryIdempotencyStore::new())
        .await
        .expect("the subscriber enqueues the owed delivery");

    let id = delivery_id(SUBSCRIPTION, EVENT_ID);
    let claimed = delivery_tick(&engine).await.expect("the tick runs");
    assert_eq!(claimed, 1, "the tick claimed the one due row");

    let row = ledger.get(&id).await.unwrap().unwrap();
    assert_eq!(
        row.status,
        DeliveryStatus::Failed,
        "a 302 is the endpoint's own answer and not an acceptance"
    );
    assert_eq!(
        row.last_http_status,
        Some(302),
        "and the ledger records what the endpoint actually said"
    );
    assert_eq!(row.attempt, 1, "answered once, not retried");

    // The signal fires only on a correctly-signed POST to `/ingest`. If the
    // client had followed the redirect, it would have fired by now: the first
    // delivery already completed a TLS handshake and a full request to the same
    // server, so this is not a race against a slow network.
    assert!(
        tokio::time::timeout(Duration::from_millis(500), verified)
            .await
            .is_err(),
        "the signed POST reached the redirect's target, which is the whole of \
         what the policy exists to prevent"
    );
}
