//! The [`DeliveryEngine`]: assemble the primitives into one reliable send.
//!
//! A worker host calls [`tick`](DeliveryEngine::tick) on a cadence. Each tick
//! claims a batch of due deliveries under a lease, delivers the rows of each
//! endpoint in order — different endpoints concurrently, so a slow receiver only
//! delays its own rows — and, for each row, decides an outcome and records it:
//!
//! 1. Resolve the subscription's signer ([`SigningSecrets`]) — unknown ⇒ a
//!    permanent [`Failed`](super::DeliveryStatus::Failed).
//! 2. [Validate egress](super::validate_egress) — blocked ⇒ permanent `Failed`.
//! 3. Sign with [`Webhook`], then POST through the destination's
//!    [`CircuitBreaker`], each POST bounded by a
//!    [`timeout`](seiva::resilience::timeout). The breaker counts a timeout, a
//!    transport error, a `5xx` and a `429` as endpoint unhealth; any other `4xx`
//!    means the receiver is up and answering, so it stays healthy for everyone
//!    else.
//! 4. Map the result: a `2xx` ⇒ [`Delivered`](super::DeliveryStatus::Delivered); a
//!    retryable status / timeout / transport error ⇒ reschedule on the
//!    [`RetrySchedule`] (honouring a `Retry-After` on `429`/`503`), or
//!    [`Dead`](super::DeliveryStatus::Dead) once the attempt cap is spent; a
//!    non-retryable `4xx` ⇒ permanent `Failed`; an **open breaker** ⇒ *deferred*
//!    without spending an attempt.
//!
//! A tick never works past its lease: a POST only starts while it can still
//! finish (timeout included) inside the first three quarters of the lease, and
//! a row that cannot is *released* back to `Pending` untouched for the next
//! tick. So no other replica can reclaim a row this one is still sending, and
//! each row is signed at the moment it is sent, not when the batch was claimed.
//!
//! The last quarter of the lease is headroom for the ledger writes, but a slow
//! write can still outlast it. So every write carries the claim's
//! [`ClaimToken`](super::ClaimToken): if another replica has claimed the row
//! since, the ledger refuses the write ([`LedgerError::Fenced`]) and the row
//! stays as the newer claim holds it. The tick counts it in
//! [`TickReport::fenced`]; it is never counted as the outcome it would have
//! recorded.

use std::collections::hash_map::DefaultHasher;
use std::collections::HashMap;
use std::future::Future;
use std::hash::{Hash, Hasher};
use std::pin::Pin;
use std::sync::Mutex;
use std::task::Poll;
use std::time::{Duration, SystemTime};

use crate::resilience::{BreakerConfig, BreakerError, CircuitBreaker, RetryPolicy};
use async_trait::async_trait;
// tokio's `Instant` (not std's) so a paused test clock moves the tick's elapsed
// time together with the per-POST timeout.
use tokio::time::Instant;

use super::ledger::{Delivery, DeliveryLedger, DeliveryStatus, DeliveryUpdate, LedgerError};
use super::validate_egress;
use crate::webhooks::Webhook;

/// The request an [`HttpSender`] POSTs: the destination plus the three Standard
/// Webhooks headers already computed. Borrowed from the [`Delivery`] and the
/// freshly-signed signature, so building it allocates nothing.
#[derive(Debug, Clone)]
pub struct HttpRequest<'a> {
    /// The destination URL (already egress-validated by the engine).
    pub url: &'a str,
    /// The value for the [`webhook-id`](crate::webhooks::ID_HEADER) header (= the
    /// idempotency key).
    pub id: &'a str,
    /// The Unix-seconds send time for the [`webhook-timestamp`](crate::webhooks::TIMESTAMP_HEADER)
    /// header; the same value the signature was computed over.
    pub timestamp: i64,
    /// The `v1,…` value for the [`webhook-signature`](crate::webhooks::SIGNATURE_HEADER)
    /// header.
    pub signature: &'a str,
    /// The `Content-Type` to send the body as.
    pub content_type: &'a str,
    /// The raw request body.
    pub body: &'a [u8],
}

/// A receiver's response, reduced to what the engine decides on: the HTTP status,
/// a short body excerpt for the ledger and the receiver's `Retry-After`, if any.
#[derive(Debug, Clone)]
pub struct HttpResponse {
    /// The HTTP status code.
    pub status: u16,
    /// A short excerpt of the response body (for debugging; the engine truncates
    /// it to the configured limit before recording).
    pub body_excerpt: String,
    /// The receiver's `Retry-After`, as a delay. On a `429` or a `503` the engine
    /// waits at least this long before the next attempt (capped at the
    /// [`RetrySchedule`]'s longest delay, so a receiver cannot park a delivery
    /// forever). An adapter sets it with [`with_retry_after`](Self::with_retry_after);
    /// `None` (the [`new`](Self::new) default) leaves the schedule alone.
    pub retry_after: Option<Duration>,
}

impl HttpResponse {
    /// Build a response.
    #[must_use]
    pub fn new(status: u16, body_excerpt: impl Into<String>) -> Self {
        Self {
            status,
            body_excerpt: body_excerpt.into(),
            retry_after: None,
        }
    }

    /// Attach the receiver's `Retry-After` (already converted to a delay: the
    /// header's delta-seconds, or an HTTP-date minus now).
    #[must_use]
    pub fn with_retry_after(mut self, delay: Duration) -> Self {
        self.retry_after = Some(delay);
        self
    }

    /// Whether the status is a `2xx` success.
    #[must_use]
    pub fn is_success(&self) -> bool {
        (200..300).contains(&self.status)
    }
}

/// A transport-level failure from an [`HttpSender`]: no HTTP response came back
/// (a connection refused/reset, a DNS error, a TLS failure). It is treated as a
/// **transient** failure — retried, and counted against the endpoint's breaker.
/// The message is safe to log: it carries no payload or secret.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("webhook transport error: {0}")]
pub struct SendError(String);

impl SendError {
    /// Build a transport error from a message.
    #[must_use]
    pub fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

/// The one seam that touches the network, kept a port so this module links no HTTP
/// client. A product binds a `reqwest`/`hyper` adapter that sets the three
/// Standard Webhooks headers from the [`HttpRequest`]; a test binds a scripted
/// double.
#[async_trait]
pub trait HttpSender: Send + Sync {
    /// POST `request` to its URL with the Standard Webhooks headers, returning the
    /// receiver's [`HttpResponse`] — or a [`SendError`] if no response was
    /// obtained at all (a transport failure, distinct from an HTTP error status).
    async fn post(&self, request: HttpRequest<'_>) -> Result<HttpResponse, SendError>;
}

/// Resolves the [`Webhook`] signer for a subscription. The secret
/// lives here — **never in the ledger** — so the durable record carries no key
/// material. Kept synchronous: a signer lookup is an in-memory/cache hit, not a
/// round trip.
pub trait SigningSecrets: Send + Sync {
    /// The signer for `subscription`, or `None` if the subscription is unknown —
    /// in which case the delivery is permanently [`Failed`](super::DeliveryStatus::Failed)
    /// (a misconfiguration, not something a retry fixes).
    fn signer(&self, subscription: &str) -> Option<Webhook>;
}

/// When a transiently-failing delivery is tried again, and how many times.
///
/// A webhook receiver that is down is usually down for a deploy, a restart or an
/// incident — seconds to hours, not milliseconds — so the schedule is an explicit
/// list of delays on that scale, not the in-process [`RetryPolicy`] backoff
/// (whose 5 × 50 ms default dead-letters everything a receiver gets during a
/// two-second restart).
/// The delay drives the row's stored `next_attempt_at`; nothing sleeps.
///
/// The [`Default`] is the schedule the Standard Webhooks spec recommends: an
/// immediate first attempt, then retries after 5 s, 5 min, 30 min, 2 h, 5 h,
/// 10 h and 10 h — eight attempts over about 27 hours — each spread by ±20 %
/// jitter so the rows a receiver failed together do not all come back at the
/// same instant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetrySchedule {
    /// The **delivery attempt cap**, including the first attempt: a row whose
    /// `max_attempts`-th attempt fails transiently is dead-lettered. `0` is
    /// treated as `1`.
    pub max_attempts: u32,
    /// `delays[i]` is the wait after the `(i + 1)`-th failed attempt. Attempts
    /// past the end of the list reuse its last entry; an empty list retries
    /// immediately.
    pub delays: Vec<Duration>,
    /// How far each delay is spread, in percent of the delay (clamped to `100`):
    /// the actual wait is uniform in `delay ± delay × jitter_percent / 100`. The
    /// spread is derived from the delivery id and the attempt number, so it is
    /// reproducible (and testable) yet differs from row to row. `0` disables it.
    pub jitter_percent: u8,
}

impl Default for RetrySchedule {
    fn default() -> Self {
        const MINUTE: u64 = 60;
        const HOUR: u64 = 60 * MINUTE;
        Self {
            max_attempts: 8,
            delays: [
                5,
                5 * MINUTE,
                30 * MINUTE,
                2 * HOUR,
                5 * HOUR,
                10 * HOUR,
                10 * HOUR,
            ]
            .into_iter()
            .map(Duration::from_secs)
            .collect(),
            jitter_percent: 20,
        }
    }
}

impl From<RetryPolicy> for RetrySchedule {
    /// The [`RetryPolicy`] exponential schedule as a delivery schedule, with no
    /// jitter — the exact delays the engine used before it had its own schedule.
    fn from(policy: RetryPolicy) -> Self {
        let max_attempts = policy.max_attempts.max(1);
        Self {
            max_attempts,
            delays: (1..max_attempts).map(|n| policy.backoff(n)).collect(),
            jitter_percent: 0,
        }
    }
}

impl RetrySchedule {
    /// The un-jittered wait after the `attempt`-th failed attempt (1-based).
    #[must_use]
    pub fn base_delay(&self, attempt: u32) -> Duration {
        let index = (attempt.max(1) - 1) as usize;
        self.delays
            .get(index)
            .or(self.delays.last())
            .copied()
            .unwrap_or(Duration::ZERO)
    }

    /// The wait after the `attempt`-th failed attempt of the delivery `key`: the
    /// [`base_delay`](Self::base_delay) spread by the jitter. The same `(key,
    /// attempt)` always gives the same delay.
    #[must_use]
    pub fn delay(&self, attempt: u32, key: &str) -> Duration {
        let base = self.base_delay(attempt);
        let percent = u128::from(self.jitter_percent.min(100));
        let base_ms = base.as_millis();
        let spread = base_ms * percent / 100;
        if spread == 0 {
            return base;
        }
        let mut hasher = DefaultHasher::new();
        key.hash(&mut hasher);
        attempt.hash(&mut hasher);
        // Uniform in [base - spread, base + spread].
        let offset = u128::from(hasher.finish()) % (2 * spread + 1);
        let millis = base_ms - spread + offset;
        Duration::from_millis(u64::try_from(millis).unwrap_or(u64::MAX))
    }

    /// The longest delay in the schedule — the cap on a receiver's `Retry-After`.
    #[must_use]
    pub fn max_delay(&self) -> Duration {
        self.delays.iter().copied().max().unwrap_or(Duration::ZERO)
    }
}

/// How the engine retries, times out and trips.
#[derive(Debug, Clone)]
pub struct DeliveryConfig {
    /// The retry schedule: the delay before each next attempt and the **delivery
    /// attempt cap** (`max_attempts`) past which a transiently-failing row is
    /// dead-lettered. Defaults to seconds-to-hours over eight attempts; a
    /// [`RetryPolicy`] converts with `.into()`.
    pub retry: RetrySchedule,
    /// The per-POST timeout budget. A receiver slower than this is a transient
    /// failure, cancelled and retried. Capped at three eighths of the
    /// [`lease`](Self::lease) (half of the tick's sending window), so a POST can
    /// never outlive the lease of the row it sends.
    pub post_timeout: Duration,
    /// The per-endpoint circuit breaker configuration.
    pub breaker: BreakerConfig,
    /// How long a claimed row is leased to one worker before another may reclaim
    /// it (crash recovery). A tick starts POSTs only during the first three
    /// quarters of it (the rest is headroom to record the outcomes); a row whose
    /// POST would not finish in that window is released for the next tick.
    pub lease: Duration,
    /// How many due rows one [`tick`](DeliveryEngine::tick) claims. Rows for
    /// different endpoints are sent concurrently; rows for one endpoint, in order.
    pub batch: usize,
    /// The `Content-Type` of the POSTed body.
    pub content_type: String,
    /// The maximum length (in bytes) of a recorded response excerpt.
    pub excerpt_limit: usize,
}

impl Default for DeliveryConfig {
    fn default() -> Self {
        Self {
            retry: RetrySchedule::default(),
            post_timeout: Duration::from_secs(10),
            breaker: BreakerConfig::default(),
            lease: Duration::from_secs(30),
            batch: 32,
            content_type: "application/json".to_string(),
            excerpt_limit: 512,
        }
    }
}

/// What one [`tick`](DeliveryEngine::tick) did — a tally per outcome, for metrics
/// and tests.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TickReport {
    /// How many due rows were claimed this tick.
    pub claimed: usize,
    /// Delivered successfully (a `2xx`).
    pub delivered: usize,
    /// Transiently failed and rescheduled for a later attempt.
    pub retried: usize,
    /// Transiently failed with the attempt cap spent — dead-lettered.
    pub dead: usize,
    /// Permanently failed (blocked egress, unknown signer, non-retryable status).
    pub failed: usize,
    /// Deferred because the endpoint's breaker was open (no attempt spent).
    pub deferred: usize,
    /// The outcome was decided but the ledger write failed; the row stays
    /// `in_flight` for lease recovery. Counted so a tick never silently drops one.
    pub record_errors: usize,
    /// The outcome (or release) was decided but its write was
    /// [fenced](LedgerError::Fenced): the lease lapsed before the write landed and
    /// another claim has taken the row since, so the write changed nothing and
    /// the row is that claim's to finish. A row counted here may still have been
    /// POSTed by this tick; the receiver deduplicates on the `webhook-id`.
    pub fenced: usize,
    /// Not attempted: the tick's sending window (inside the lease) ran out first,
    /// so the row went back to `Pending` untouched — same attempt count, same
    /// due time — for the next tick.
    pub released: usize,
}

/// Everything the engine surfaces to its caller.
#[derive(Debug, thiserror::Error)]
pub enum DeliveryError {
    /// The ledger could not be queried for due work.
    #[error(transparent)]
    Ledger(#[from] LedgerError),
}

/// The decided outcome of one delivery, before it is tallied.
enum Outcome {
    Delivered,
    Retried,
    Dead,
    Failed,
    Deferred,
    RecordError,
    Fenced,
    Released,
}

/// A tick's clock: the injected `now` the batch was claimed at, advanced by the
/// monotonic time the tick has spent since — so a row is signed and scheduled at
/// the moment it is actually sent, while tests stay deterministic.
#[derive(Clone, Copy)]
struct TickClock {
    claimed_at: SystemTime,
    started: Instant,
}

impl TickClock {
    fn now(&self) -> SystemTime {
        self.claimed_at + self.started.elapsed()
    }
}

/// A transport-level attempt failure, as seen inside the breaker-guarded call.
/// Private: it never leaves the engine.
enum AttemptFailure {
    Timeout,
    Send(SendError),
    /// The receiver answered, but with a status that says it is unhealthy or
    /// overloaded (`5xx`, `429`).
    Status(HttpResponse),
}

/// The durable, retrying outbound-delivery engine (ADR 0033).
///
/// Generic over its three ports so a test binds in-memory doubles and a product
/// binds real adapters, with no `dyn` indirection. Construct with [`new`](Self::new)
/// and drive with [`tick`](Self::tick).
pub struct DeliveryEngine<L, S, K> {
    ledger: L,
    sender: S,
    secrets: K,
    config: DeliveryConfig,
    /// One breaker per destination endpoint, created on first use. Keyed by the
    /// endpoint URL so one dead receiver trips only its own circuit.
    breakers: Mutex<HashMap<String, CircuitBreaker>>,
}

impl<L, S, K> DeliveryEngine<L, S, K>
where
    L: DeliveryLedger,
    S: HttpSender,
    K: SigningSecrets,
{
    /// Assemble an engine from its ports and configuration.
    pub fn new(ledger: L, sender: S, secrets: K, config: DeliveryConfig) -> Self {
        let window = sending_window(config.lease);
        if config.post_timeout > window / 2 {
            tracing::warn!(
                post_timeout = ?config.post_timeout,
                lease = ?config.lease,
                capped = ?(window / 2),
                "webhook post_timeout too long for the lease; capped so a POST cannot outlive its lease"
            );
        }
        Self {
            ledger,
            sender,
            secrets,
            config,
            breakers: Mutex::new(HashMap::new()),
        }
    }

    /// The ledger this engine drives, for the caller to enqueue and inspect.
    pub fn ledger(&self) -> &L {
        &self.ledger
    }

    /// Claim and deliver one batch of due rows, recording each outcome.
    ///
    /// `now` is injected (like [`Webhook::verify`](crate::webhooks::Webhook::verify)) so the
    /// due-window, the backoff schedule and the signature timestamp are all
    /// deterministic under test; pass `SystemTime::now()` in production. It is
    /// the claim time: each row is signed and scheduled at `now` plus the time
    /// the tick has spent so far (measured on the runtime's monotonic clock).
    ///
    /// The rows of one endpoint are sent in order, and different endpoints
    /// concurrently, so one slow receiver delays only its own rows. A POST starts
    /// only if it can finish within the tick's sending window (three quarters of
    /// the lease); the rows left when it closes are
    /// [released](TickReport::released) for the next tick instead of being sent
    /// after another replica may have reclaimed them.
    ///
    /// # Errors
    ///
    /// Returns [`DeliveryError::Ledger`] only if the *claim* fails; a per-delivery
    /// record failure is tallied in [`TickReport::record_errors`] (or, for a
    /// write that lost its claim, [`TickReport::fenced`]), never aborting the
    /// rest of the batch.
    pub async fn tick(&self, now: SystemTime) -> Result<TickReport, DeliveryError> {
        // Started before the claim: the lease runs from `now`, so the tick's
        // elapsed time must count the claim too.
        let clock = TickClock {
            claimed_at: now,
            started: Instant::now(),
        };
        let due = self
            .ledger
            .claim_due(now, self.config.batch, self.config.lease)
            .await?;

        // One group per endpoint, in claim order.
        let mut groups: Vec<Vec<&Delivery>> = Vec::new();
        let mut by_endpoint: HashMap<&str, usize> = HashMap::new();
        for delivery in &due {
            let index = *by_endpoint
                .entry(delivery.endpoint.as_str())
                .or_insert_with(|| {
                    groups.push(Vec::new());
                    groups.len() - 1
                });
            groups[index].push(delivery);
        }
        drop(by_endpoint);

        let outcomes = join_all(
            groups
                .into_iter()
                .map(|rows| self.deliver_endpoint(rows, clock)),
        )
        .await;

        let mut report = TickReport {
            claimed: due.len(),
            ..TickReport::default()
        };
        for outcome in outcomes.into_iter().flatten() {
            match outcome {
                Outcome::Delivered => report.delivered += 1,
                Outcome::Retried => report.retried += 1,
                Outcome::Dead => report.dead += 1,
                Outcome::Failed => report.failed += 1,
                Outcome::Deferred => report.deferred += 1,
                Outcome::RecordError => report.record_errors += 1,
                Outcome::Fenced => report.fenced += 1,
                Outcome::Released => report.released += 1,
            }
        }
        Ok(report)
    }

    /// Deliver one endpoint's rows in order, releasing the ones the tick's
    /// sending window has no room left for.
    async fn deliver_endpoint(&self, rows: Vec<&Delivery>, clock: TickClock) -> Vec<Outcome> {
        let window = sending_window(self.config.lease);
        let post_timeout = self.post_timeout();
        let mut outcomes = Vec::with_capacity(rows.len());
        for delivery in rows {
            let outcome = if clock.started.elapsed() + post_timeout <= window {
                self.deliver_one(delivery, clock).await
            } else {
                self.release(delivery).await
            };
            outcomes.push(outcome);
        }
        outcomes
    }

    /// The per-POST timeout: the configured one, capped at half the sending
    /// window so a POST cannot outlive the lease.
    fn post_timeout(&self) -> Duration {
        self.config
            .post_timeout
            .min(sending_window(self.config.lease) / 2)
    }

    /// Hand an unattempted row back: `Pending` again with everything as it was
    /// claimed (attempt count, due time, last response), so the next tick — on
    /// this replica or another — picks it up first.
    async fn release(&self, delivery: &Delivery) -> Outcome {
        tracing::debug!(
            delivery = %delivery.id,
            "tick sending window spent; delivery released for the next tick"
        );
        let update = DeliveryUpdate {
            status: DeliveryStatus::Pending,
            attempt: delivery.attempt,
            next_attempt_at: delivery.next_attempt_at,
            last_http_status: delivery.last_http_status,
            last_response_excerpt: delivery.last_response_excerpt.clone(),
        };
        self.persist(delivery, update, Outcome::Released).await
    }

    /// Decide and persist the outcome of one delivery.
    async fn deliver_one(&self, delivery: &Delivery, clock: TickClock) -> Outcome {
        let (update, outcome) = self.decide(delivery, clock).await;
        self.persist(delivery, update, outcome).await
    }

    /// Write `update` for `delivery` under the claim it was leased with,
    /// returning `outcome` — or [`Outcome::Fenced`] if another claim has taken
    /// the row since, or [`Outcome::RecordError`] if the ledger failed.
    async fn persist(
        &self,
        delivery: &Delivery,
        update: DeliveryUpdate,
        outcome: Outcome,
    ) -> Outcome {
        match self
            .ledger
            .record(&delivery.id, delivery.claim, update)
            .await
        {
            Ok(()) => outcome,
            Err(LedgerError::Fenced) => {
                tracing::warn!(
                    delivery = %delivery.id,
                    claim = %delivery.claim,
                    "delivery write fenced: the lease lapsed and another claim holds the row; write dropped"
                );
                Outcome::Fenced
            }
            Err(error) => {
                tracing::error!(
                    delivery = %delivery.id,
                    %error,
                    "failed to record delivery outcome; row stays in_flight for lease recovery"
                );
                Outcome::RecordError
            }
        }
    }

    /// Resolve → validate → sign → POST, returning the ledger mutation and the
    /// tally outcome without touching the ledger (so [`deliver_one`](Self::deliver_one)
    /// owns the single `record`).
    async fn decide(&self, delivery: &Delivery, clock: TickClock) -> (DeliveryUpdate, Outcome) {
        // Read the clock now, right before signing: the signature timestamp is
        // the send time, not the time the batch was claimed.
        let now = clock.now();
        // 1. Signer. An unknown subscription is a permanent misconfiguration.
        let Some(signer) = self.secrets.signer(&delivery.subscription) else {
            tracing::warn!(
                delivery = %delivery.id,
                subscription = %delivery.subscription,
                "no signer for subscription; delivery permanently failed"
            );
            return (
                self.terminal(
                    DeliveryStatus::Failed,
                    delivery.attempt,
                    now,
                    None,
                    Some("no signing secret for subscription".to_string()),
                ),
                Outcome::Failed,
            );
        };

        // 2. Egress. A blocked destination is a permanent failure (SSRF guard).
        if let Err(error) = validate_egress(&delivery.endpoint) {
            tracing::warn!(delivery = %delivery.id, %error, "egress blocked; delivery permanently failed");
            return (
                self.terminal(
                    DeliveryStatus::Failed,
                    delivery.attempt,
                    now,
                    None,
                    Some(error.to_string()),
                ),
                Outcome::Failed,
            );
        }

        // 3. Sign and POST under the endpoint's breaker and a per-POST timeout.
        let timestamp = crate::webhooks::unix_secs(now);
        let signature = signer.sign(delivery.id.as_str(), timestamp, &delivery.payload);
        let breaker = self.breaker_for(&delivery.endpoint);
        let request = HttpRequest {
            url: &delivery.endpoint,
            id: delivery.id.as_str(),
            timestamp,
            signature: signature.as_str(),
            content_type: &self.config.content_type,
            body: &delivery.payload,
        };
        let post_timeout = self.post_timeout();
        let sender = &self.sender;
        let outcome = breaker
            .call(async move {
                match crate::resilience::timeout(post_timeout, sender.post(request)).await {
                    // A `5xx` or a `429`: the receiver is down, failing or asking
                    // us to back off — endpoint unhealth, so it counts against
                    // the breaker like a timeout does.
                    Ok(Ok(response)) if counts_against_breaker(response.status) => {
                        Err(AttemptFailure::Status(response))
                    }
                    // Any other status: the endpoint is up and answering, a
                    // breaker *success* (a `404` is the payload's problem, not
                    // the endpoint's health).
                    Ok(Ok(response)) => Ok(response),
                    // A transport error or a timeout: the endpoint is unhealthy,
                    // so it counts against the breaker.
                    Ok(Err(send_error)) => Err(AttemptFailure::Send(send_error)),
                    Err(_timed_out) => Err(AttemptFailure::Timeout),
                }
            })
            .await;

        // The attempt number just made (attempts already made + this one), and
        // when it ended: the retry is scheduled from here.
        let n = delivery.attempt + 1;
        let now = clock.now();
        match outcome {
            Ok(response) if response.is_success() => {
                tracing::debug!(delivery = %delivery.id, status = response.status, "delivered");
                let excerpt = self.excerpt(&response.body_excerpt);
                (
                    self.terminal(
                        DeliveryStatus::Delivered,
                        n,
                        now,
                        Some(response.status),
                        Some(excerpt),
                    ),
                    Outcome::Delivered,
                )
            }
            Ok(response) | Err(BreakerError::Inner(AttemptFailure::Status(response)))
                if is_retryable_status(response.status) =>
            {
                tracing::warn!(delivery = %delivery.id, status = response.status, "retryable HTTP status");
                let excerpt = self.excerpt(&response.body_excerpt);
                // A receiver's Retry-After is honoured where HTTP defines it.
                let not_before = match response.status {
                    429 | 503 => response.retry_after,
                    _ => None,
                };
                self.schedule_or_dead(
                    delivery,
                    n,
                    now,
                    Some(response.status),
                    Some(excerpt),
                    not_before,
                )
            }
            Ok(response) | Err(BreakerError::Inner(AttemptFailure::Status(response))) => {
                // A client error the receiver will not change its mind on.
                tracing::warn!(delivery = %delivery.id, status = response.status, "permanent HTTP rejection");
                let excerpt = self.excerpt(&response.body_excerpt);
                (
                    self.terminal(
                        DeliveryStatus::Failed,
                        n,
                        now,
                        Some(response.status),
                        Some(excerpt),
                    ),
                    Outcome::Failed,
                )
            }
            Err(BreakerError::Open) => {
                // The endpoint's circuit is open: defer this row WITHOUT spending
                // an attempt, so a dead receiver cannot burn a delivery's budget.
                tracing::debug!(delivery = %delivery.id, endpoint = %delivery.endpoint, "endpoint circuit open; deferring");
                let defer_until = now + self.config.breaker.open_cooldown;
                (
                    DeliveryUpdate {
                        status: DeliveryStatus::Pending,
                        attempt: delivery.attempt,
                        next_attempt_at: defer_until,
                        last_http_status: None,
                        last_response_excerpt: Some("endpoint circuit open; deferred".to_string()),
                    },
                    Outcome::Deferred,
                )
            }
            Err(BreakerError::Inner(failure)) => {
                let reason = match failure {
                    AttemptFailure::Timeout => "POST timed out".to_string(),
                    AttemptFailure::Send(error) => error.to_string(),
                    // Every status routed here is retryable; matched above.
                    AttemptFailure::Status(response) => format!("HTTP {}", response.status),
                };
                tracing::warn!(delivery = %delivery.id, reason = %reason, "transient delivery failure");
                self.schedule_or_dead(delivery, n, now, None, Some(reason), None)
            }
        }
    }

    /// A transient failure: reschedule the next attempt on the retry schedule
    /// (no sooner than the receiver's `not_before`, capped at the schedule's
    /// longest delay), or dead-letter the row once the attempt cap is spent.
    fn schedule_or_dead(
        &self,
        delivery: &Delivery,
        attempt_made: u32,
        now: SystemTime,
        http_status: Option<u16>,
        excerpt: Option<String>,
        not_before: Option<Duration>,
    ) -> (DeliveryUpdate, Outcome) {
        let cap = self.config.retry.max_attempts.max(1);
        if attempt_made >= cap {
            tracing::warn!(
                delivery = %delivery.id,
                attempts = attempt_made,
                "delivery attempt cap reached; dead-lettered"
            );
            (
                self.terminal(
                    DeliveryStatus::Dead,
                    attempt_made,
                    now,
                    http_status,
                    excerpt,
                ),
                Outcome::Dead,
            )
        } else {
            let schedule = &self.config.retry;
            let mut wait = schedule.delay(attempt_made, delivery.id.as_str());
            if let Some(asked) = not_before {
                wait = wait.max(asked.min(schedule.max_delay()));
            }
            (
                DeliveryUpdate {
                    status: DeliveryStatus::Pending,
                    attempt: attempt_made,
                    next_attempt_at: now + wait,
                    last_http_status: http_status,
                    last_response_excerpt: excerpt,
                },
                Outcome::Retried,
            )
        }
    }

    /// A terminal update (`next_attempt_at` is irrelevant and set to `now`).
    fn terminal(
        &self,
        status: DeliveryStatus,
        attempt: u32,
        now: SystemTime,
        http_status: Option<u16>,
        excerpt: Option<String>,
    ) -> DeliveryUpdate {
        DeliveryUpdate {
            status,
            attempt,
            next_attempt_at: now,
            last_http_status: http_status,
            last_response_excerpt: excerpt,
        }
    }

    /// The breaker guarding `endpoint`, created on first use. Every clone shares
    /// state, so one dead endpoint trips its own circuit across all workers.
    fn breaker_for(&self, endpoint: &str) -> CircuitBreaker {
        let mut map = self.breakers.lock().unwrap_or_else(|e| e.into_inner());
        map.entry(endpoint.to_string())
            .or_insert_with(|| CircuitBreaker::new(self.config.breaker))
            .clone()
    }

    /// Truncate a response body to the configured excerpt limit, on a char
    /// boundary, marking a cut with an ellipsis.
    fn excerpt(&self, body: &str) -> String {
        let limit = self.config.excerpt_limit;
        if body.len() <= limit {
            return body.to_string();
        }
        let mut end = limit;
        while end > 0 && !body.is_char_boundary(end) {
            end -= 1;
        }
        let mut truncated = body[..end].to_string();
        truncated.push('…');
        truncated
    }
}

/// The part of a `lease` a tick may spend sending: three quarters. The last
/// quarter is headroom for recording the outcomes before the lease lapses and
/// another replica may reclaim the rows.
fn sending_window(lease: Duration) -> Duration {
    lease / 4 * 3
}

/// Poll every future in `futures` concurrently on the current task and collect
/// their outputs in order. A minimal `join_all` (the batch is small, so polling
/// every pending future on each wake is fine) to avoid a `futures` dependency.
async fn join_all<F: Future>(futures: impl IntoIterator<Item = F>) -> Vec<F::Output> {
    let mut futures: Vec<Pin<Box<F>>> = futures.into_iter().map(Box::pin).collect();
    let mut outputs: Vec<Option<F::Output>> = futures.iter().map(|_| None).collect();
    std::future::poll_fn(|cx| {
        let mut pending = false;
        for (future, output) in futures.iter_mut().zip(outputs.iter_mut()) {
            if output.is_none() {
                match future.as_mut().poll(cx) {
                    Poll::Ready(value) => *output = Some(value),
                    Poll::Pending => pending = true,
                }
            }
        }
        if pending {
            Poll::Pending
        } else {
            Poll::Ready(())
        }
    })
    .await;
    outputs.into_iter().flatten().collect()
}

/// Whether a status says the *endpoint* is unhealthy — a server error, or a
/// `429` asking callers to back off — and so counts against its breaker.
fn counts_against_breaker(status: u16) -> bool {
    status == 429 || (500..600).contains(&status)
}

/// Whether an HTTP status is worth retrying: request-timeout, too-early,
/// too-many-requests, and the whole `5xx` server-error class. Any other `4xx` is
/// a permanent rejection the receiver will not reconsider.
fn is_retryable_status(status: u16) -> bool {
    matches!(status, 408 | 425 | 429) || (500..600).contains(&status)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_schedule_is_seconds_to_hours_over_eight_attempts() {
        let schedule = RetrySchedule::default();
        assert_eq!(schedule.max_attempts, 8);
        assert_eq!(schedule.base_delay(1), Duration::from_secs(5));
        assert_eq!(schedule.base_delay(7), Duration::from_secs(10 * 3600));
        // Past the end of the list the last delay repeats.
        assert_eq!(schedule.base_delay(20), Duration::from_secs(10 * 3600));
        assert_eq!(schedule.max_delay(), Duration::from_secs(10 * 3600));
    }

    #[test]
    fn jitter_stays_in_bounds_is_reproducible_and_spreads_rows() {
        let schedule = RetrySchedule::default();
        let base = schedule.base_delay(2); // 5 min
        let (low, high) = (base * 80 / 100, base * 120 / 100);
        let mut seen = std::collections::HashSet::new();
        for i in 0..50 {
            let key = format!("msg_{i}");
            let delay = schedule.delay(2, &key);
            assert!(delay >= low && delay <= high, "{delay:?} outside ±20 %");
            assert_eq!(delay, schedule.delay(2, &key), "same row, same delay");
            seen.insert(delay);
        }
        assert!(seen.len() > 40, "rows failed together come back spread out");
    }

    #[test]
    fn a_retry_policy_converts_to_its_exact_jitter_free_schedule() {
        let policy = RetryPolicy {
            max_attempts: 4,
            backoff_base_ms: 1000,
        };
        let schedule = RetrySchedule::from(policy);
        assert_eq!(schedule.max_attempts, 4);
        for n in 1..4 {
            assert_eq!(schedule.delay(n, "any"), policy.backoff(n));
        }
    }

    #[test]
    fn an_empty_schedule_retries_immediately() {
        let schedule = RetrySchedule {
            max_attempts: 3,
            delays: Vec::new(),
            jitter_percent: 50,
        };
        assert_eq!(schedule.delay(1, "msg"), Duration::ZERO);
        assert_eq!(schedule.max_delay(), Duration::ZERO);
    }
}
