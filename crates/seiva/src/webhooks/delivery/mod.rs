//! A durable, retrying **outbound-delivery engine** on top of the signing this
//! crate already ships (ADR 0033).
//!
//! `seiva::webhooks` signs a webhook correctly — the `HMAC-SHA256` over
//! `{id}.{timestamp}.{payload}`, the three headers, the replay window. That is
//! the hard *cryptographic* half and it is untouched here. What this module adds
//! is everything *around* the signature: taking a payload destined for a tenant's
//! endpoint and delivering it **reliably** — because a receiver is down, slow or
//! flaky far more often than it is healthy-and-instant.
//!
//! # The shape
//!
//! - A [`DeliveryLedger`] — the durable source of truth: one [`Delivery`] row per
//!   `(subscription, event)`, carrying its [`DeliveryStatus`]
//!   (`Pending` → `InFlight` → `Delivered` | `Failed` | `Dead`), the attempt
//!   count, `next_attempt_at`, and the last HTTP status + response excerpt. An
//!   [`InMemoryLedger`] double runs it offline in dev and test; a product binds
//!   `SqlxDeliveryLedger` for real durability.
//! - An [`HttpSender`] port — the one seam that actually touches the network, so
//!   the engine (and this module) link no HTTP client. A test binds a scripted
//!   double; a product binds a `reqwest`/`hyper` adapter.
//! - A [`SigningSecrets`] resolver — hands the engine the [`Webhook`](crate::webhooks::Webhook)
//!   signer for a subscription. The secret lives here, **never in the ledger**.
//! - The [`DeliveryEngine`] — claims due rows under a lease, signs with
//!   `seiva::webhooks`, validates egress, POSTs under a bounded timeout and a
//!   **per-endpoint circuit breaker**, and records the outcome: a transient
//!   failure reschedules on a webhook [`RetrySchedule`] (seconds to hours, with
//!   jitter, honouring a receiver's `Retry-After`) until a cap, past which the row
//!   is **dead-lettered**.
//!
//! # Guarantees
//!
//! - **At-least-once with idempotency.** A retried delivery may arrive twice; it
//!   carries the same [`webhook-id`](crate::webhooks::ID_HEADER) every time so the receiver
//!   deduplicates. The engine never pretends exactly-once over the network.
//! - **Durable, off the request path.** A delivery is *recorded as owed* and sent
//!   asynchronously by a worker `tick`; a slow receiver never holds an API request
//!   open, and a crash loses nothing the ledger committed.
//! - **Per-endpoint isolation.** One tenant's dead endpoint trips its own breaker
//!   and its rows are *deferred*, so it cannot starve delivery to everyone else.
//!   Within a tick, different endpoints are sent concurrently, so a slow one
//!   delays only its own rows.
//! - **One sender per row at a time.** A tick starts a POST only while it can
//!   finish inside the row's lease, and releases the rest for the next tick, so
//!   another replica never reclaims a row that is still being sent. Each row is
//!   signed at its send time.
//! - **Writes fenced by the claim.** Each claim gives the row a new
//!   [`ClaimToken`], and every outcome or release is written only if the row is
//!   still in flight under that token. A write that arrives after the lease
//!   lapsed and another replica claimed the row is refused
//!   ([`LedgerError::Fenced`], counted in [`TickReport::fenced`]), so a slow
//!   ledger write never overwrites the row another replica holds (ADR 0050).
//! - **Egress-safe.** Every destination is [validated](validate_egress) against
//!   loopback / link-local / RFC 1918 / cloud-metadata ranges before the POST — a
//!   conservative in-engine SSRF guard until ADR 0045 makes it a shared primitive.
//!
//! # Runtime-free library
//!
//! The engine composes futures; it starts no runtime of its own. A worker host
//! (the job queue of ADR 0034, or `seiva::worker`) calls [`DeliveryEngine::tick`]
//! on a cadence; the timing of the retry is the stored `next_attempt_at`, not an
//! in-process sleep. The only timer is the per-POST [`seiva::resilience::timeout`],
//! driven by the caller's runtime (whose monotonic clock also measures how much
//! of the lease a tick has spent).

mod egress;
mod engine;
mod ledger;
mod memory;
mod subscriber;

pub use egress::{validate_egress, EgressError};
pub use engine::{
    DeliveryConfig, DeliveryEngine, DeliveryError, HttpRequest, HttpResponse, HttpSender,
    RetrySchedule, SendError, SigningSecrets, TickReport,
};
pub use ledger::{
    ClaimToken, Delivery, DeliveryId, DeliveryLedger, DeliveryStatus, DeliveryUpdate, LedgerError,
    LedgerResult, NewDelivery,
};
pub use memory::InMemoryLedger;
#[cfg(any(test, feature = "testing"))]
pub use subscriber::InMemorySubscriptions;
pub use subscriber::{
    delivery_id, delivery_tick, run_delivery_worker, DeliverySubscriber, Subscription,
    Subscriptions,
};
