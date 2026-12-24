//! Integration tests for the ADR 0033 delivery engine: the queue/claim,
//! retry-with-backoff, dead-letter after the attempt cap, the per-endpoint
//! circuit breaker, egress validation, the idempotency key, and the deliveries
//! ledger as the durable source of truth.
//!
//! The engine is driven with an injected `now`, so every timing assertion is
//! deterministic without a real wall-clock wait. Every test runs on a paused
//! tokio clock: the engine advances `now` by the tick's elapsed runtime time
//! (each row is signed at its send time), which a paused clock moves only when a
//! timer — a slow receiver, the per-POST `timeout` — is waited out.

#![cfg(feature = "webhook-delivery")]

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use seiva::resilience::{BreakerConfig, RetryPolicy};
use seiva::webhooks::delivery::{
    ClaimToken, Delivery, DeliveryConfig, DeliveryEngine, DeliveryId, DeliveryLedger,
    DeliveryStatus, DeliveryUpdate, HttpRequest, HttpResponse, InMemoryLedger, LedgerError,
    LedgerResult, NewDelivery, RetrySchedule, SendError, SigningSecrets,
};
use seiva::webhooks::{SignedHeaders, Webhook, DEFAULT_TOLERANCE};
use seiva_core::ports::Scope;

const SECRET: &str = "whsec_MfKQ9r8GKYqrTwjUPD8ILPZIo2LaLaSw";
const ENDPOINT: &str = "https://hooks.example.com/ingest";
const PAYLOAD: &[u8] = br#"{"event":"order.placed","data":{"id":1}}"#;

// ---------- test doubles ----------

/// A `SigningSecrets` that hands the same secret to every known subscription and
/// `None` to an unknown one.
struct OneSecret {
    secret: String,
    known: &'static str,
}

impl SigningSecrets for OneSecret {
    fn signer(&self, subscription: &str) -> Option<Webhook> {
        if subscription == self.known {
            Some(Webhook::new(&self.secret).unwrap())
        } else {
            None
        }
    }
}

/// One scripted response (or a transport error, or a hang that outlives the POST
/// timeout) per `post` call, in order; the calls are also counted and the last
/// request captured for signature assertions.
#[derive(Clone)]
struct ScriptedSender {
    script: Arc<Mutex<std::collections::VecDeque<Reply>>>,
    calls: Arc<AtomicUsize>,
    last: Arc<Mutex<Option<CapturedRequest>>>,
}

#[derive(Clone)]
enum Reply {
    Respond(u16, String),
    /// A status with a `Retry-After` delay.
    RetryAfter(u16, Duration),
    Transport(String),
    /// Sleep longer than any sane POST timeout, so `timeout` cancels it.
    Hang,
}

#[derive(Clone)]
struct CapturedRequest {
    id: String,
    timestamp: i64,
    signature: String,
    body: Vec<u8>,
}

impl ScriptedSender {
    fn new(replies: impl IntoIterator<Item = Reply>) -> Self {
        Self {
            script: Arc::new(Mutex::new(replies.into_iter().collect())),
            calls: Arc::new(AtomicUsize::new(0)),
            last: Arc::new(Mutex::new(None)),
        }
    }

    fn call_count(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    fn last_request(&self) -> Option<CapturedRequest> {
        self.last.lock().unwrap().clone()
    }
}

#[async_trait]
impl seiva::webhooks::delivery::HttpSender for ScriptedSender {
    async fn post(&self, request: HttpRequest<'_>) -> Result<HttpResponse, SendError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        *self.last.lock().unwrap() = Some(CapturedRequest {
            id: request.id.to_string(),
            timestamp: request.timestamp,
            signature: request.signature.to_string(),
            body: request.body.to_vec(),
        });
        let reply = self
            .script
            .lock()
            .unwrap()
            .pop_front()
            // Default once the script runs dry: keep succeeding.
            .unwrap_or(Reply::Respond(200, "ok".to_string()));
        match reply {
            Reply::Respond(status, body) => Ok(HttpResponse::new(status, body)),
            Reply::RetryAfter(status, delay) => {
                Ok(HttpResponse::new(status, "slow down").with_retry_after(delay))
            }
            Reply::Transport(msg) => Err(SendError::new(msg)),
            Reply::Hang => {
                tokio::time::sleep(Duration::from_secs(3600)).await;
                Ok(HttpResponse::new(200, "unreachable"))
            }
        }
    }
}

// ---------- helpers ----------

fn secrets() -> OneSecret {
    OneSecret {
        secret: SECRET.to_string(),
        known: "sub_1",
    }
}

fn enqueued(id: &str) -> NewDelivery {
    NewDelivery {
        id: DeliveryId::new(id),
        subscription: "sub_1".to_string(),
        event_id: "evt_1".to_string(),
        endpoint: ENDPOINT.to_string(),
        payload: PAYLOAD.to_vec(),
        scope: Scope::tenant("acme"),
    }
}

/// `now`, `now + secs`.
fn at(base: SystemTime, secs: u64) -> SystemTime {
    base + Duration::from_secs(secs)
}

async fn row(ledger: &InMemoryLedger, id: &str) -> Delivery {
    ledger
        .get(&DeliveryId::new(id))
        .await
        .unwrap()
        .expect("row exists")
}

// A config with a fast, bounded schedule for the tests.
fn config(max_attempts: u32) -> DeliveryConfig {
    DeliveryConfig {
        // The exponential RetryPolicy schedule, jitter-free, so the backoff
        // assertions below are exact.
        retry: RetryPolicy {
            max_attempts,
            backoff_base_ms: 1000,
        }
        .into(),
        post_timeout: Duration::from_millis(100),
        breaker: BreakerConfig {
            failure_threshold: 1,
            open_cooldown: Duration::from_secs(30),
            half_open_max: 1,
            success_threshold: 1,
        },
        lease: Duration::from_secs(30),
        batch: 16,
        content_type: "application/json".to_string(),
        excerpt_limit: 64,
    }
}

// ---------- the ledger: enqueue / claim / fail-closed ----------

#[tokio::test(start_paused = true)]
async fn enqueue_is_idempotent_on_the_delivery_id() {
    let ledger = InMemoryLedger::new();
    ledger.enqueue(enqueued("msg_1")).await.unwrap();
    // The same id again leaves a single row.
    ledger.enqueue(enqueued("msg_1")).await.unwrap();
    assert_eq!(ledger.len(), 1);

    let d = row(&ledger, "msg_1").await;
    assert_eq!(d.status, DeliveryStatus::Pending);
    assert_eq!(d.attempt, 0);
}

#[tokio::test(start_paused = true)]
async fn enqueue_without_a_scope_fails_closed() {
    let ledger = InMemoryLedger::new();
    let mut new = enqueued("msg_1");
    new.scope = None;
    let err = ledger.enqueue(new).await.unwrap_err();
    assert_eq!(
        err,
        seiva::webhooks::delivery::LedgerError::MissingScope,
        "a tenant-less delivery is refused, never recorded"
    );
    assert!(ledger.is_empty());
}

#[tokio::test(start_paused = true)]
async fn claim_due_leases_a_row_so_a_second_claim_skips_it() {
    let ledger = InMemoryLedger::new();
    ledger.enqueue(enqueued("msg_1")).await.unwrap();
    let now = at(UNIX_EPOCH, 1_000);

    let first = ledger
        .claim_due(now, 16, Duration::from_secs(30))
        .await
        .unwrap();
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].status, DeliveryStatus::InFlight);

    // A second claim within the lease window sees nothing.
    let second = ledger
        .claim_due(now, 16, Duration::from_secs(30))
        .await
        .unwrap();
    assert!(second.is_empty(), "the lease hides the in-flight row");

    // Once the lease lapses, the orphan is reclaimable (crash recovery).
    let later = at(now, 31);
    let third = ledger
        .claim_due(later, 16, Duration::from_secs(30))
        .await
        .unwrap();
    assert_eq!(
        third.len(),
        1,
        "an expired lease makes the orphan claimable"
    );
}

// ---------- the ledger fence: a write lands only under the current claim ----------

/// A terminal `Delivered` update, for the fence tests.
fn delivered_update(now: SystemTime) -> DeliveryUpdate {
    DeliveryUpdate {
        status: DeliveryStatus::Delivered,
        attempt: 1,
        next_attempt_at: now,
        last_http_status: Some(200),
        last_response_excerpt: Some("ok".to_string()),
    }
}

#[tokio::test(start_paused = true)]
async fn each_claim_gives_the_row_a_new_token() {
    let ledger = InMemoryLedger::new();
    ledger.enqueue(enqueued("msg_1")).await.unwrap();
    assert_eq!(row(&ledger, "msg_1").await.claim, ClaimToken::UNCLAIMED);

    let now = at(UNIX_EPOCH, 1_000);
    let lease = Duration::from_secs(30);
    let first = ledger.claim_due(now, 16, lease).await.unwrap();
    let second = ledger.claim_due(at(now, 31), 16, lease).await.unwrap();
    assert_ne!(first[0].claim, ClaimToken::UNCLAIMED);
    assert!(
        second[0].claim > first[0].claim,
        "the reclaim of a lapsed lease supersedes the first claim"
    );
    assert_eq!(row(&ledger, "msg_1").await.claim, second[0].claim);
}

#[tokio::test(start_paused = true)]
async fn a_write_from_a_superseded_claim_is_fenced_and_changes_nothing() {
    let ledger = InMemoryLedger::new();
    ledger.enqueue(enqueued("msg_1")).await.unwrap();
    let id = DeliveryId::new("msg_1");
    let now = at(UNIX_EPOCH, 1_000);
    let lease = Duration::from_secs(30);

    // Worker A claims; its lease lapses; worker B claims the row again.
    let stale = ledger.claim_due(now, 16, lease).await.unwrap()[0].claim;
    let current = ledger.claim_due(at(now, 31), 16, lease).await.unwrap()[0].claim;

    // A's late write (a release back to Pending here) is refused…
    let release = DeliveryUpdate {
        status: DeliveryStatus::Pending,
        attempt: 0,
        next_attempt_at: UNIX_EPOCH,
        last_http_status: None,
        last_response_excerpt: None,
    };
    assert_eq!(
        ledger.record(&id, stale, release).await,
        Err(LedgerError::Fenced)
    );
    // …and leaves B's row exactly as B holds it.
    let held = row(&ledger, "msg_1").await;
    assert_eq!(held.status, DeliveryStatus::InFlight);
    assert_eq!(held.claim, current);
    assert!(
        ledger
            .claim_due(at(now, 32), 16, lease)
            .await
            .unwrap()
            .is_empty(),
        "B's lease still hides the row: the stale release did not free it"
    );

    // B's own write lands.
    ledger
        .record(&id, current, delivered_update(at(now, 33)))
        .await
        .unwrap();
    assert_eq!(
        row(&ledger, "msg_1").await.status,
        DeliveryStatus::Delivered
    );
}

#[tokio::test(start_paused = true)]
async fn a_write_after_the_lease_lapsed_still_lands_if_no_one_else_claimed_the_row() {
    let ledger = InMemoryLedger::new();
    ledger.enqueue(enqueued("msg_1")).await.unwrap();
    let now = at(UNIX_EPOCH, 1_000);
    let claim = ledger
        .claim_due(now, 16, Duration::from_secs(30))
        .await
        .unwrap()[0]
        .claim;
    // Long past the lease, but the claim is still the row's current one.
    ledger
        .record(
            &DeliveryId::new("msg_1"),
            claim,
            delivered_update(at(now, 600)),
        )
        .await
        .unwrap();
    assert_eq!(
        row(&ledger, "msg_1").await.status,
        DeliveryStatus::Delivered
    );
}

#[tokio::test(start_paused = true)]
async fn a_row_that_is_not_in_flight_cannot_be_written() {
    let ledger = InMemoryLedger::new();
    ledger.enqueue(enqueued("msg_1")).await.unwrap();
    let id = DeliveryId::new("msg_1");
    let now = at(UNIX_EPOCH, 1_000);

    // Never claimed: no token matches it.
    assert_eq!(
        ledger
            .record(&id, ClaimToken::UNCLAIMED, delivered_update(now))
            .await,
        Err(LedgerError::Fenced)
    );
    assert_eq!(row(&ledger, "msg_1").await.status, DeliveryStatus::Pending);

    // A claim writes once; a second write under the same claim is refused.
    let claim = ledger
        .claim_due(now, 16, Duration::from_secs(30))
        .await
        .unwrap()[0]
        .claim;
    ledger
        .record(&id, claim, delivered_update(now))
        .await
        .unwrap();
    let mut again = delivered_update(now);
    again.status = DeliveryStatus::Pending;
    assert_eq!(
        ledger.record(&id, claim, again).await,
        Err(LedgerError::Fenced)
    );
    assert_eq!(
        row(&ledger, "msg_1").await.status,
        DeliveryStatus::Delivered
    );

    // An unknown id is still NotFound, not Fenced.
    assert_eq!(
        ledger
            .record(&DeliveryId::new("nope"), claim, delivered_update(now))
            .await,
        Err(LedgerError::NotFound)
    );
}

// ---------- happy path: deliver, sign, and prove the idempotency key ----------

#[tokio::test(start_paused = true)]
async fn a_delivered_webhook_is_signed_with_its_id_as_the_idempotency_key() {
    let ledger = InMemoryLedger::new();
    ledger.enqueue(enqueued("msg_1")).await.unwrap();
    let sender = ScriptedSender::new([Reply::Respond(200, "ok".to_string())]);
    let engine = DeliveryEngine::new(ledger.clone(), sender.clone(), secrets(), config(5));

    let now = at(UNIX_EPOCH, 1_700_000_000);
    let report = engine.tick(now).await.unwrap();
    assert_eq!(report.claimed, 1);
    assert_eq!(report.delivered, 1);

    let d = row(&ledger, "msg_1").await;
    assert_eq!(d.status, DeliveryStatus::Delivered);
    assert_eq!(d.attempt, 1);
    assert_eq!(d.last_http_status, Some(200));

    // The captured request carries the delivery id as webhook-id, and its
    // signature verifies under the subscription's secret — the receiver can use
    // the same id to deduplicate (at-least-once + idempotency).
    let req = sender.last_request().unwrap();
    assert_eq!(req.id, "msg_1");
    let wh = Webhook::new(SECRET).unwrap();
    let headers = SignedHeaders {
        id: &req.id,
        timestamp: &req.timestamp.to_string(),
        signature: &req.signature,
    };
    wh.verify(&headers, &req.body, now, DEFAULT_TOLERANCE)
        .expect("the delivered payload verifies under the signing secret");
}

// ---------- retry with backoff, then dead-letter after the cap ----------

#[tokio::test(start_paused = true)]
async fn a_transient_failure_retries_with_backoff_then_dead_letters_after_the_cap() {
    let ledger = InMemoryLedger::new();
    ledger.enqueue(enqueued("msg_1")).await.unwrap();
    // Every attempt is a 503 (retryable); the cap is three attempts.
    let sender = ScriptedSender::new([
        Reply::Respond(503, "unavailable".to_string()),
        Reply::Respond(503, "unavailable".to_string()),
        Reply::Respond(503, "unavailable".to_string()),
    ]);
    // Breaker tolerant enough not to trip during this test (we are proving the
    // retry/dead-letter path, not the breaker).
    let mut cfg = config(3);
    cfg.breaker.failure_threshold = 100;
    let engine = DeliveryEngine::new(ledger.clone(), sender.clone(), secrets(), cfg);

    // Attempt 1 at t0 → reschedule.
    let t0 = at(UNIX_EPOCH, 1_000);
    let r1 = engine.tick(t0).await.unwrap();
    assert_eq!((r1.retried, r1.dead), (1, 0));
    let d = row(&ledger, "msg_1").await;
    assert_eq!(d.status, DeliveryStatus::Pending);
    assert_eq!(d.attempt, 1);
    // Backoff after attempt 1 is base × 2 = 2000 ms (the shared RelayPolicy schedule).
    assert_eq!(d.next_attempt_at, t0 + Duration::from_millis(2000));

    // Before the backoff elapses the row is NOT due: a tick claims nothing.
    let early = at(t0, 1); // +1s, still < 2s backoff
    let r_early = engine.tick(early).await.unwrap();
    assert_eq!(
        r_early.claimed, 0,
        "a rescheduled row is not due before its backoff"
    );
    assert_eq!(sender.call_count(), 1, "no second POST before the backoff");

    // Attempt 2 once due → reschedule again (backoff base × 4 = 4000 ms).
    let t1 = t0 + Duration::from_millis(2000);
    let r2 = engine.tick(t1).await.unwrap();
    assert_eq!((r2.retried, r2.dead), (1, 0));
    let d = row(&ledger, "msg_1").await;
    assert_eq!(d.attempt, 2);
    assert_eq!(d.next_attempt_at, t1 + Duration::from_millis(4000));

    // Attempt 3 reaches the cap → dead-letter.
    let t2 = t1 + Duration::from_millis(4000);
    let r3 = engine.tick(t2).await.unwrap();
    assert_eq!((r3.retried, r3.dead), (0, 1));
    let d = row(&ledger, "msg_1").await;
    assert_eq!(
        d.status,
        DeliveryStatus::Dead,
        "dead-lettered after the attempt cap"
    );
    assert_eq!(d.attempt, 3);
    assert_eq!(d.last_http_status, Some(503));
    assert_eq!(sender.call_count(), 3, "exactly max_attempts POSTs");
}

// ---------- permanent HTTP rejection is not retried ----------

#[tokio::test(start_paused = true)]
async fn a_non_retryable_client_error_fails_permanently_without_retrying() {
    let ledger = InMemoryLedger::new();
    ledger.enqueue(enqueued("msg_1")).await.unwrap();
    let sender = ScriptedSender::new([Reply::Respond(404, "no such hook".to_string())]);
    let mut cfg = config(5);
    cfg.breaker.failure_threshold = 100;
    let engine = DeliveryEngine::new(ledger.clone(), sender.clone(), secrets(), cfg);

    let report = engine.tick(at(UNIX_EPOCH, 1_000)).await.unwrap();
    assert_eq!(report.failed, 1);
    let d = row(&ledger, "msg_1").await;
    assert_eq!(d.status, DeliveryStatus::Failed);
    assert_eq!(d.last_http_status, Some(404));
    assert_eq!(sender.call_count(), 1, "a 404 is never retried");
}

/// A `3xx` is the endpoint's own answer and is not an acceptance.
///
/// The egress guard vets the URL a tenant **registered**; it cannot vet where a
/// redirect points, so the delivery client is built with
/// `redirect(Policy::none())` and a `3xx` comes back as a status like any other.
/// What the engine does with it was unpinned until this test: `is_success` is
/// `200..300` and `is_retryable_status` is `408 | 425 | 429 | 5xx`, so a `3xx`
/// falls through to a permanent failure — which is right, and which the
/// one-character version of this (`200..400`, a common way to write it) would
/// turn into "delivered" for a POST the endpoint never accepted. Nothing in the
/// suite said so: `302` and `307` appeared nowhere in it.
#[tokio::test(start_paused = true)]
async fn a_redirect_is_the_endpoints_own_answer_and_is_not_retried() {
    for status in [301, 302, 307, 308] {
        let ledger = InMemoryLedger::new();
        ledger.enqueue(enqueued("msg_1")).await.unwrap();
        let sender = ScriptedSender::new([Reply::Respond(
            status,
            "https://elsewhere.test/".to_string(),
        )]);
        let mut cfg = config(5);
        cfg.breaker.failure_threshold = 100;
        let engine = DeliveryEngine::new(ledger.clone(), sender.clone(), secrets(), cfg);

        let report = engine.tick(at(UNIX_EPOCH, 1_000)).await.unwrap();
        assert_eq!(report.failed, 1, "{status} is a failure");
        assert_eq!(report.delivered, 0, "{status} is NOT a delivery");
        let d = row(&ledger, "msg_1").await;
        assert_eq!(d.status, DeliveryStatus::Failed);
        assert_eq!(d.last_http_status, Some(status));
        assert_eq!(
            sender.call_count(),
            1,
            "{status} is answered once and not retried: the endpoint is up and \
             said no"
        );
    }
}

/// And a redirect leaves the breaker closed, for the reason a `4xx` does: the
/// endpoint answered, so it is not the endpoint that is unhealthy.
#[tokio::test(start_paused = true)]
async fn a_redirect_leaves_the_endpoint_breaker_closed() {
    let ledger = InMemoryLedger::new();
    ledger.enqueue(enqueued("msg_1")).await.unwrap();
    ledger.enqueue(enqueued("msg_2")).await.unwrap();
    let sender = ScriptedSender::new([
        Reply::Respond(302, "https://elsewhere.test/".to_string()),
        Reply::Respond(200, "ok".to_string()),
    ]);
    let engine = DeliveryEngine::new(ledger.clone(), sender.clone(), secrets(), config(5));

    let report = engine.tick(at(UNIX_EPOCH, 1_000)).await.unwrap();
    assert_eq!(
        (report.failed, report.delivered, report.deferred),
        (1, 1, 0),
        "the second row is delivered, so the first did not defer it"
    );
    assert_eq!(sender.call_count(), 2);
}

// ---------- egress validation: a blocked endpoint never leaves the process ----------

#[tokio::test(start_paused = true)]
async fn a_blocked_egress_target_fails_without_a_post() {
    let ledger = InMemoryLedger::new();
    let mut new = enqueued("msg_1");
    new.endpoint = "https://169.254.169.254/latest/meta-data/".to_string();
    ledger.enqueue(new).await.unwrap();
    let sender = ScriptedSender::new([]);
    let engine = DeliveryEngine::new(ledger.clone(), sender.clone(), secrets(), config(5));

    let report = engine.tick(at(UNIX_EPOCH, 1_000)).await.unwrap();
    assert_eq!(report.failed, 1);
    let d = row(&ledger, "msg_1").await;
    assert_eq!(d.status, DeliveryStatus::Failed);
    assert_eq!(
        sender.call_count(),
        0,
        "a blocked target is never POSTed to"
    );
}

// ---------- unknown subscription (no signer) ----------

#[tokio::test(start_paused = true)]
async fn an_unknown_subscription_fails_permanently() {
    let ledger = InMemoryLedger::new();
    let mut new = enqueued("msg_1");
    new.subscription = "sub_unknown".to_string();
    ledger.enqueue(new).await.unwrap();
    let sender = ScriptedSender::new([]);
    let engine = DeliveryEngine::new(ledger.clone(), sender.clone(), secrets(), config(5));

    let report = engine.tick(at(UNIX_EPOCH, 1_000)).await.unwrap();
    assert_eq!(report.failed, 1);
    assert_eq!(sender.call_count(), 0, "no signer ⇒ no POST");
    assert_eq!(row(&ledger, "msg_1").await.status, DeliveryStatus::Failed);
}

// ---------- the per-POST timeout is a transient failure ----------

#[tokio::test(start_paused = true)]
async fn a_slow_receiver_times_out_and_is_retried() {
    let ledger = InMemoryLedger::new();
    ledger.enqueue(enqueued("msg_1")).await.unwrap();
    // First POST hangs past the 100 ms timeout; the retry then succeeds.
    let sender = ScriptedSender::new([Reply::Hang, Reply::Respond(200, "ok".to_string())]);
    let mut cfg = config(5);
    cfg.breaker.failure_threshold = 100;
    let engine = DeliveryEngine::new(ledger.clone(), sender.clone(), secrets(), cfg);

    let t0 = at(UNIX_EPOCH, 1_000);
    let r1 = engine.tick(t0).await.unwrap();
    assert_eq!((r1.retried, r1.delivered), (1, 0), "a timeout is transient");
    let d = row(&ledger, "msg_1").await;
    assert_eq!(d.status, DeliveryStatus::Pending);
    assert_eq!(d.attempt, 1);

    // The retry, once due, succeeds.
    let r2 = engine.tick(d.next_attempt_at).await.unwrap();
    assert_eq!(r2.delivered, 1);
    assert_eq!(
        row(&ledger, "msg_1").await.status,
        DeliveryStatus::Delivered
    );
}

// ---------- per-endpoint circuit breaker: a dead endpoint is deferred ----------

#[tokio::test(start_paused = true)]
async fn a_dead_endpoints_breaker_opens_and_its_rows_are_deferred() {
    let ledger = InMemoryLedger::new();
    // Two deliveries to the SAME endpoint.
    ledger.enqueue(enqueued("msg_1")).await.unwrap();
    let mut second = enqueued("msg_2");
    second.id = DeliveryId::new("msg_2");
    ledger.enqueue(second).await.unwrap();

    // Every POST is a transport failure; the breaker trips after one (config).
    let sender = ScriptedSender::new([
        Reply::Transport("connection refused".to_string()),
        Reply::Transport("connection refused".to_string()),
    ]);
    let engine = DeliveryEngine::new(ledger.clone(), sender.clone(), secrets(), config(5));

    let t0 = at(UNIX_EPOCH, 1_000);
    let report = engine.tick(t0).await.unwrap();
    assert_eq!(report.claimed, 2);
    // The first POST fails transiently and trips the breaker; the second row,
    // same endpoint, is deferred without a POST.
    assert_eq!(report.retried, 1, "the first attempt is a transient retry");
    assert_eq!(
        report.deferred, 1,
        "the second row is deferred by the open breaker"
    );
    assert_eq!(
        sender.call_count(),
        1,
        "the open breaker spares the dead endpoint a second POST"
    );

    // The deferred row kept its attempt budget (the endpoint was down, not the
    // payload's fault) and is rescheduled past the breaker cooldown.
    let deferred = [row(&ledger, "msg_1").await, row(&ledger, "msg_2").await]
        .into_iter()
        .find(|d| d.last_response_excerpt.as_deref() == Some("endpoint circuit open; deferred"))
        .expect("one row was deferred");
    assert_eq!(deferred.status, DeliveryStatus::Pending);
    assert_eq!(deferred.attempt, 0, "a deferral spends no attempt");
    assert_eq!(deferred.next_attempt_at, t0 + Duration::from_secs(30));
}

// ---------- HTTP-3: a webhook retry schedule, and 5xx/429 count as unhealth ----------

/// A receiver that is down (`503`) for every request signed before `back_at`
/// (Unix seconds) and healthy after — a deploy or a restart.
#[derive(Clone)]
struct OutageSender {
    back_at: i64,
    calls: Arc<AtomicUsize>,
}

#[async_trait]
impl seiva::webhooks::delivery::HttpSender for OutageSender {
    async fn post(&self, request: HttpRequest<'_>) -> Result<HttpResponse, SendError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if request.timestamp < self.back_at {
            Ok(HttpResponse::new(503, "deploying"))
        } else {
            Ok(HttpResponse::new(200, "ok"))
        }
    }
}

/// Tick at the row's own `next_attempt_at` until it reaches a terminal state,
/// returning the instants the attempts were made at.
async fn drive_to_terminal<S>(
    engine: &DeliveryEngine<InMemoryLedger, S, OneSecret>,
    ledger: &InMemoryLedger,
    id: &str,
    start: SystemTime,
) -> Vec<SystemTime>
where
    S: seiva::webhooks::delivery::HttpSender,
{
    let mut attempts = Vec::new();
    let mut at = start;
    for _ in 0..50 {
        let report = engine.tick(at).await.unwrap();
        assert_eq!(report.claimed, 1, "the row is due at its next_attempt_at");
        attempts.push(at);
        let d = row(ledger, id).await;
        if d.status.is_terminal() {
            return attempts;
        }
        at = d.next_attempt_at;
    }
    panic!("the delivery never reached a terminal state");
}

#[tokio::test(start_paused = true)]
async fn the_default_schedule_rides_out_a_two_second_receiver_outage() {
    // The audit's case: a receiver answers 503 for two seconds during a deploy.
    // With the old 5 × 50 ms schedule every pending webhook was dead-lettered
    // after ~1.5 s; the default schedule must wait the outage out.
    let ledger = InMemoryLedger::new();
    ledger.enqueue(enqueued("msg_1")).await.unwrap();
    let t0 = at(UNIX_EPOCH, 1_700_000_000);
    let sender = OutageSender {
        back_at: 1_700_000_002,
        calls: Arc::new(AtomicUsize::new(0)),
    };
    let engine = DeliveryEngine::new(
        ledger.clone(),
        sender.clone(),
        secrets(),
        DeliveryConfig::default(),
    );

    let attempts = drive_to_terminal(&engine, &ledger, "msg_1", t0).await;

    let d = row(&ledger, "msg_1").await;
    assert_eq!(
        d.status,
        DeliveryStatus::Delivered,
        "a two-second outage must not dead-letter the webhook"
    );
    assert_eq!(attempts.len(), 2, "one 503, then delivered on the retry");
    assert_eq!(sender.calls.load(Ordering::SeqCst), 2);
}

#[tokio::test(start_paused = true)]
async fn a_persistently_failing_receiver_is_retried_for_about_a_day_before_dead_letter() {
    let ledger = InMemoryLedger::new();
    ledger.enqueue(enqueued("msg_1")).await.unwrap();
    // Always down. A tolerant breaker: this proves the schedule, not the breaker.
    let sender = ScriptedSender::new(std::iter::repeat_n(
        Reply::Respond(503, "down".to_string()),
        50,
    ));
    let mut cfg = DeliveryConfig::default();
    cfg.breaker.failure_threshold = 1_000;
    let engine = DeliveryEngine::new(ledger.clone(), sender.clone(), secrets(), cfg);

    let t0 = at(UNIX_EPOCH, 1_700_000_000);
    let attempts = drive_to_terminal(&engine, &ledger, "msg_1", t0).await;

    let d = row(&ledger, "msg_1").await;
    assert_eq!(d.status, DeliveryStatus::Dead);
    assert!(
        attempts.len() >= 8,
        "at least eight attempts, got {}",
        attempts.len()
    );
    assert_eq!(d.attempt as usize, attempts.len());
    // The first retry waits seconds (5 s ± 20 %), not milliseconds.
    let first_wait = attempts[1].duration_since(attempts[0]).unwrap();
    assert!(
        first_wait >= Duration::from_secs(4),
        "first retry after {first_wait:?}"
    );
    // And the whole budget spans hours (27.6 h ± 20 % jitter).
    let span = attempts.last().unwrap().duration_since(t0).unwrap();
    assert!(
        span >= Duration::from_secs(20 * 3600),
        "dead-lettered after only {span:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_5xx_or_429_trips_the_endpoint_breaker_and_defers_the_rest() {
    for status in [500, 503, 429] {
        let ledger = InMemoryLedger::new();
        ledger.enqueue(enqueued("msg_1")).await.unwrap();
        ledger.enqueue(enqueued("msg_2")).await.unwrap();
        // The breaker trips after one failure (config); both rows hit the same
        // endpoint, which answers `status` to everything.
        let sender = ScriptedSender::new([
            Reply::Respond(status, "unhealthy".to_string()),
            Reply::Respond(status, "unhealthy".to_string()),
        ]);
        let engine = DeliveryEngine::new(ledger.clone(), sender.clone(), secrets(), config(5));

        let report = engine.tick(at(UNIX_EPOCH, 1_000)).await.unwrap();
        assert_eq!(report.retried, 1, "{status}: the first attempt is retried");
        assert_eq!(
            report.deferred, 1,
            "{status}: the failing endpoint's breaker opened and deferred the second row"
        );
        assert_eq!(
            sender.call_count(),
            1,
            "{status}: an open breaker spares the endpoint a second POST"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn a_4xx_rejection_leaves_the_endpoint_breaker_closed() {
    let ledger = InMemoryLedger::new();
    ledger.enqueue(enqueued("msg_1")).await.unwrap();
    ledger.enqueue(enqueued("msg_2")).await.unwrap();
    let sender = ScriptedSender::new([
        Reply::Respond(404, "no such hook".to_string()),
        Reply::Respond(200, "ok".to_string()),
    ]);
    // Even a threshold of one does not trip on a 404: the endpoint is up.
    let engine = DeliveryEngine::new(ledger.clone(), sender.clone(), secrets(), config(5));

    let report = engine.tick(at(UNIX_EPOCH, 1_000)).await.unwrap();
    assert_eq!(
        (report.failed, report.delivered, report.deferred),
        (1, 1, 0)
    );
    assert_eq!(sender.call_count(), 2);
}

#[tokio::test(start_paused = true)]
async fn a_retry_after_on_429_or_503_postpones_the_next_attempt() {
    for status in [429, 503] {
        let ledger = InMemoryLedger::new();
        ledger.enqueue(enqueued("msg_1")).await.unwrap();
        let sender = ScriptedSender::new([Reply::RetryAfter(status, Duration::from_secs(600))]);
        let mut cfg = config(5);
        cfg.breaker.failure_threshold = 100;
        // The default schedule without jitter: 5 s first, 10 h at most.
        cfg.retry = RetrySchedule {
            jitter_percent: 0,
            ..RetrySchedule::default()
        };
        let engine = DeliveryEngine::new(ledger.clone(), sender.clone(), secrets(), cfg);

        let t0 = at(UNIX_EPOCH, 1_000);
        engine.tick(t0).await.unwrap();
        let d = row(&ledger, "msg_1").await;
        // The schedule says 5 s; the receiver asked for ten minutes.
        assert_eq!(d.status, DeliveryStatus::Pending);
        assert_eq!(
            d.next_attempt_at,
            t0 + Duration::from_secs(600),
            "{status}: Retry-After is honoured"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn a_retry_after_on_another_status_is_ignored() {
    let ledger = InMemoryLedger::new();
    ledger.enqueue(enqueued("msg_1")).await.unwrap();
    // HTTP defines Retry-After for 429/503; a 500 carrying one keeps the schedule.
    let sender = ScriptedSender::new([Reply::RetryAfter(500, Duration::from_secs(600))]);
    let mut cfg = config(5);
    cfg.breaker.failure_threshold = 100;
    let engine = DeliveryEngine::new(ledger.clone(), sender.clone(), secrets(), cfg);

    let t0 = at(UNIX_EPOCH, 1_000);
    engine.tick(t0).await.unwrap();
    assert_eq!(
        row(&ledger, "msg_1").await.next_attempt_at,
        t0 + Duration::from_secs(2)
    );
}

#[tokio::test(start_paused = true)]
async fn a_retry_after_is_capped_at_the_schedules_longest_delay() {
    let ledger = InMemoryLedger::new();
    ledger.enqueue(enqueued("msg_1")).await.unwrap();
    // A receiver asking for a year cannot park the delivery that long.
    let sender =
        ScriptedSender::new([Reply::RetryAfter(503, Duration::from_secs(365 * 24 * 3600))]);
    let mut cfg = config(5);
    cfg.breaker.failure_threshold = 100;
    let longest = cfg.retry.max_delay();
    let engine = DeliveryEngine::new(ledger.clone(), sender.clone(), secrets(), cfg);

    let t0 = at(UNIX_EPOCH, 1_000);
    engine.tick(t0).await.unwrap();
    assert_eq!(row(&ledger, "msg_1").await.next_attempt_at, t0 + longest);
}

// ---------- HTTP-4 / DATA-8: sign at send time, never send past the lease ----------

/// One POST as the receiver saw it: when it arrived (runtime time since the
/// sender was built), and what it carried.
#[derive(Clone, Debug)]
struct Sent {
    id: String,
    arrived: Duration,
    timestamp: i64,
    signature: String,
    body: Vec<u8>,
}

/// A receiver that answers `200` after a per-delivery delay (a default for every
/// id, overridable per id), logging every POST it receives.
#[derive(Clone)]
struct TimedSender {
    origin: tokio::time::Instant,
    default_delay: Duration,
    per_id: Arc<std::collections::HashMap<String, Duration>>,
    log: Arc<Mutex<Vec<Sent>>>,
}

impl TimedSender {
    fn new(default_delay: Duration, per_id: &[(&str, Duration)]) -> Self {
        Self {
            origin: tokio::time::Instant::now(),
            default_delay,
            per_id: Arc::new(
                per_id
                    .iter()
                    .map(|(id, delay)| ((*id).to_string(), *delay))
                    .collect(),
            ),
            log: Arc::new(Mutex::new(Vec::new())),
        }
    }

    fn sent(&self) -> Vec<Sent> {
        self.log.lock().unwrap().clone()
    }

    fn posts_of(&self, id: &str) -> usize {
        self.sent().iter().filter(|s| s.id == id).count()
    }
}

#[async_trait]
impl seiva::webhooks::delivery::HttpSender for TimedSender {
    async fn post(&self, request: HttpRequest<'_>) -> Result<HttpResponse, SendError> {
        self.log.lock().unwrap().push(Sent {
            id: request.id.to_string(),
            arrived: self.origin.elapsed(),
            timestamp: request.timestamp,
            signature: request.signature.to_string(),
            body: request.body.to_vec(),
        });
        let delay = self
            .per_id
            .get(request.id)
            .copied()
            .unwrap_or(self.default_delay);
        tokio::time::sleep(delay).await;
        Ok(HttpResponse::new(200, "ok"))
    }
}

fn tolerant(post_timeout: Duration, lease: Duration) -> DeliveryConfig {
    let mut cfg = config(5);
    cfg.post_timeout = post_timeout;
    cfg.lease = lease;
    cfg.breaker.failure_threshold = 100;
    cfg
}

#[tokio::test(start_paused = true)]
async fn each_row_is_signed_at_its_send_time_not_at_the_claim() {
    let ledger = InMemoryLedger::new();
    ledger.enqueue(enqueued("msg_1")).await.unwrap();
    ledger.enqueue(enqueued("msg_2")).await.unwrap();
    // Same endpoint (so sent in order); the receiver takes 8 s over the first.
    let sender = TimedSender::new(Duration::ZERO, &[("msg_1", Duration::from_secs(8))]);
    let cfg = tolerant(Duration::from_secs(10), Duration::from_secs(60));
    let engine = DeliveryEngine::new(ledger.clone(), sender.clone(), secrets(), cfg);

    let t0 = at(UNIX_EPOCH, 1_700_000_000);
    let report = engine.tick(t0).await.unwrap();
    assert_eq!(report.delivered, 2);

    let second = sender
        .sent()
        .into_iter()
        .find(|s| s.id == "msg_2")
        .expect("msg_2 was sent");
    assert_eq!(second.arrived, Duration::from_secs(8));
    // Signed when it was sent (t0 + 8 s), not when the batch was claimed (t0):
    // with a slow batch the claim-time stamp ages past a receiver's window.
    assert_eq!(second.timestamp, 1_700_000_008, "signed at send time");
    let received_at = t0 + second.arrived;
    let wh = Webhook::new(SECRET).unwrap();
    let headers = SignedHeaders {
        id: &second.id,
        timestamp: &second.timestamp.to_string(),
        signature: &second.signature,
    };
    wh.verify(&headers, &second.body, received_at, Duration::ZERO)
        .expect("the signature is fresh when it arrives");
}

#[tokio::test(start_paused = true)]
async fn a_tick_never_sends_past_its_lease_so_no_replica_sends_a_row_twice() {
    // Five rows to one endpoint that takes 9 s per POST, a 30 s lease. Before the
    // fix replica A kept sending serially for 45 s; replica B, ticking at 31 s,
    // reclaimed the rows whose lease had lapsed — including the one A was still
    // sending — and both POSTed them.
    let ledger = InMemoryLedger::new();
    for i in 1..=5 {
        ledger.enqueue(enqueued(&format!("msg_{i}"))).await.unwrap();
    }
    let sender = TimedSender::new(Duration::from_secs(9), &[]);
    let cfg = tolerant(Duration::from_secs(10), Duration::from_secs(30));
    let replica_a = DeliveryEngine::new(ledger.clone(), sender.clone(), secrets(), cfg.clone());
    let replica_b = DeliveryEngine::new(ledger.clone(), sender.clone(), secrets(), cfg);

    let t0 = at(UNIX_EPOCH, 1_700_000_000);
    let (report_a, report_b) = tokio::join!(replica_a.tick(t0), async {
        tokio::time::sleep(Duration::from_secs(31)).await;
        replica_b.tick(at(t0, 31)).await
    });
    let (report_a, report_b) = (report_a.unwrap(), report_b.unwrap());

    for i in 1..=5 {
        let id = format!("msg_{i}");
        assert!(
            sender.posts_of(&id) <= 1,
            "{id} was POSTed {} times by two replicas",
            sender.posts_of(&id)
        );
    }
    // A sent only what fits in its lease (two 9 s POSTs inside the 22.5 s
    // sending window) and released the rest, untouched, for the next tick.
    assert_eq!((report_a.delivered, report_a.released), (2, 3));
    for sent in sender
        .sent()
        .iter()
        .filter(|s| s.arrived < Duration::from_secs(31))
    {
        assert!(
            sent.arrived + Duration::from_secs(9) <= Duration::from_secs(30),
            "{} was still being sent by A after its lease lapsed",
            sent.id
        );
    }
    // B picked the released rows up and carried on.
    assert_eq!(report_b.claimed, 3);
    assert!(report_b.delivered >= 1);
    let released = row(&ledger, "msg_5").await;
    assert_eq!(released.attempt, 0, "a release spends no attempt");
}

#[tokio::test(start_paused = true)]
async fn a_slow_endpoint_does_not_hold_up_other_endpoints() {
    let ledger = InMemoryLedger::new();
    // "a_slow" sorts (and is claimed) first; its receiver never answers.
    let mut slow = enqueued("a_slow");
    slow.endpoint = "https://slow.example.com/ingest".to_string();
    ledger.enqueue(slow).await.unwrap();
    ledger.enqueue(enqueued("b_fast")).await.unwrap();
    let sender = TimedSender::new(Duration::ZERO, &[("a_slow", Duration::from_secs(3600))]);
    let cfg = tolerant(Duration::from_secs(10), Duration::from_secs(30));
    let engine = DeliveryEngine::new(ledger.clone(), sender.clone(), secrets(), cfg);

    let report = engine.tick(at(UNIX_EPOCH, 1_700_000_000)).await.unwrap();
    assert_eq!((report.delivered, report.retried), (1, 1));

    let fast = sender
        .sent()
        .into_iter()
        .find(|s| s.id == "b_fast")
        .expect("b_fast was sent");
    assert_eq!(
        fast.arrived,
        Duration::ZERO,
        "the healthy endpoint is not queued behind the slow one's timeout"
    );
}

#[tokio::test(start_paused = true)]
async fn a_post_timeout_longer_than_the_lease_is_capped_inside_it() {
    let ledger = InMemoryLedger::new();
    ledger.enqueue(enqueued("msg_1")).await.unwrap();
    // A receiver that never answers, a 10 min timeout and a 30 s lease.
    let sender = TimedSender::new(Duration::from_secs(3600), &[]);
    let cfg = tolerant(Duration::from_secs(600), Duration::from_secs(30));
    let engine = DeliveryEngine::new(ledger.clone(), sender.clone(), secrets(), cfg);

    let started = tokio::time::Instant::now();
    let report = engine.tick(at(UNIX_EPOCH, 1_000)).await.unwrap();
    assert_eq!(report.retried, 1, "the POST timed out");
    assert!(
        started.elapsed() <= Duration::from_secs(30),
        "the POST ran {:?}, past its 30 s lease",
        started.elapsed()
    );
}

// ---------- a ledger write that outlives the lease is fenced ----------

/// An [`InMemoryLedger`] whose claim and record are slow: the claim returns only
/// after `claim_delay` (so the tick's sending window is spent and it releases the
/// rows), and each record lands only after `record_delay` — long enough for the
/// lease to lapse and another replica to claim the row in between.
#[derive(Clone)]
struct SlowLedger {
    inner: InMemoryLedger,
    claim_delay: Duration,
    record_delay: Duration,
}

#[async_trait]
impl DeliveryLedger for SlowLedger {
    async fn enqueue(&self, new: NewDelivery) -> LedgerResult<()> {
        self.inner.enqueue(new).await
    }

    async fn claim_due(
        &self,
        now: SystemTime,
        max: usize,
        lease: Duration,
    ) -> LedgerResult<Vec<Delivery>> {
        let claimed = self.inner.claim_due(now, max, lease).await?;
        tokio::time::sleep(self.claim_delay).await;
        Ok(claimed)
    }

    async fn record(
        &self,
        id: &DeliveryId,
        claim: ClaimToken,
        update: DeliveryUpdate,
    ) -> LedgerResult<()> {
        tokio::time::sleep(self.record_delay).await;
        self.inner.record(id, claim, update).await
    }

    async fn get(&self, id: &DeliveryId) -> LedgerResult<Option<Delivery>> {
        self.inner.get(id).await
    }
}

#[tokio::test(start_paused = true)]
async fn a_late_release_cannot_free_a_row_another_replica_is_sending() {
    // Replica A claims msg_1 at 0 s, but its claim is slow (15 s), so the POST no
    // longer fits its sending window and it releases the row. The release write
    // is slow too and lands at 33 s, after the 30 s lease lapsed. Meanwhile
    // replica B claimed the row at 31 s and is POSTing it (9 s). Without the
    // fence, A's release put the row back to Pending under B's feet, and replica
    // C, ticking at 35 s, claimed and POSTed it a second time.
    let ledger = InMemoryLedger::new();
    ledger.enqueue(enqueued("msg_1")).await.unwrap();
    let sender = TimedSender::new(Duration::from_secs(9), &[]);
    let cfg = tolerant(Duration::from_secs(10), Duration::from_secs(30));
    let slow = SlowLedger {
        inner: ledger.clone(),
        claim_delay: Duration::from_secs(15),
        record_delay: Duration::from_secs(18),
    };
    let replica_a = DeliveryEngine::new(slow, sender.clone(), secrets(), cfg.clone());
    let replica_b = DeliveryEngine::new(ledger.clone(), sender.clone(), secrets(), cfg.clone());
    let replica_c = DeliveryEngine::new(ledger.clone(), sender.clone(), secrets(), cfg);

    let t0 = at(UNIX_EPOCH, 1_700_000_000);
    let (report_a, report_b, held_at_34, report_c) = tokio::join!(
        replica_a.tick(t0),
        async {
            tokio::time::sleep(Duration::from_secs(31)).await;
            replica_b.tick(at(t0, 31)).await
        },
        async {
            // Just after A's late release (33 s), while B is still sending.
            tokio::time::sleep(Duration::from_secs(34)).await;
            row(&ledger, "msg_1").await
        },
        async {
            tokio::time::sleep(Duration::from_secs(35)).await;
            replica_c.tick(at(t0, 35)).await
        },
    );
    let (report_a, report_b, report_c) = (report_a.unwrap(), report_b.unwrap(), report_c.unwrap());

    // The webhook went out once: C found nothing due.
    assert_eq!(
        sender.posts_of("msg_1"),
        1,
        "msg_1 was POSTed more than once"
    );
    assert_eq!(
        report_c.claimed, 0,
        "the row was never handed to a third claim"
    );
    // A's late release changed nothing: the row was still B's, in flight.
    assert_eq!(held_at_34.status, DeliveryStatus::InFlight);
    assert_eq!(held_at_34.attempt, 0);
    assert_eq!((report_a.released, report_a.fenced), (0, 1));
    assert_eq!(report_b.delivered, 1);
    let done = row(&ledger, "msg_1").await;
    assert_eq!(done.status, DeliveryStatus::Delivered);
    assert_eq!(done.attempt, 1);
}

#[tokio::test(start_paused = true)]
async fn a_late_outcome_cannot_overwrite_the_newer_claims_result() {
    // Replica A POSTs msg_1 at 0 s and gets a 503, but its record of the retry is
    // slow and lands at 40 s. The lease lapsed at 30 s; replica B claimed the
    // row at 31 s and delivered it. Without the fence, A's late write turned the
    // Delivered row back into a due Pending retry, and replica C POSTed the
    // webhook a third time at 45 s.
    let ledger = InMemoryLedger::new();
    ledger.enqueue(enqueued("msg_1")).await.unwrap();
    let sender = ScriptedSender::new([Reply::Respond(503, "down".into())]);
    let slow = SlowLedger {
        inner: ledger.clone(),
        claim_delay: Duration::ZERO,
        record_delay: Duration::from_secs(40),
    };
    let replica_a = DeliveryEngine::new(slow, sender.clone(), secrets(), config(5));
    let replica_b = DeliveryEngine::new(ledger.clone(), sender.clone(), secrets(), config(5));
    let replica_c = DeliveryEngine::new(ledger.clone(), sender.clone(), secrets(), config(5));

    let t0 = at(UNIX_EPOCH, 1_700_000_000);
    let (report_a, report_b, report_c) = tokio::join!(
        replica_a.tick(t0),
        async {
            tokio::time::sleep(Duration::from_secs(31)).await;
            replica_b.tick(at(t0, 31)).await
        },
        async {
            tokio::time::sleep(Duration::from_secs(45)).await;
            replica_c.tick(at(t0, 45)).await
        },
    );
    let (report_a, report_b, report_c) = (report_a.unwrap(), report_b.unwrap(), report_c.unwrap());

    // A's POST and B's (A's lease lapsed, so B's resend is the at-least-once
    // the receiver deduplicates), and no third.
    assert_eq!(sender.call_count(), 2, "msg_1 was POSTed a third time");
    assert_eq!(report_c.claimed, 0);
    // B's result stands.
    let done = row(&ledger, "msg_1").await;
    assert_eq!(done.status, DeliveryStatus::Delivered);
    assert_eq!(done.last_http_status, Some(200));
    assert_eq!(done.attempt, 1);
    // A's retry was decided but fenced, never counted as a retry.
    assert_eq!((report_a.retried, report_a.fenced), (0, 1));
    assert_eq!(report_b.delivered, 1);
}
