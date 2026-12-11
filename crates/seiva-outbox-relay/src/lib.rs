//! The transactional-outbox → broker relay worker (Parte DORM-A; DORM ADR 0054).
//!
//! The old `dorm-messaging` `OutboxBus`, re-homed in Seiva. Consuming the
//! in-database outbox stays DORM's (`dorm-outbox`: `relay` one pass, `record_once`
//! for the inbox); this crate is the **relay loop** the brief assigns to the
//! framework — one pass drains a `dorm-outbox` batch and forwards each
//! [`CloudEvent`] through a `seiva-messaging` [`Publisher`], at-least-once. The
//! surrounding loop (interval, graceful shutdown, metrics) is the framework's
//! worker runtime ([`run_relay_worker`]).
//!
//! **Safe at N replicas (ADR 0028 §1, as amended).** Every pass here runs
//! through [`exclusive_pass`]: it holds its consumer's cursor row for the pass,
//! so two replicas draining the same `(consumer, topic)` never read the same
//! batch — the second skips its pass. No leader, no lease, no migration; see
//! [`exclusive_pass`].
//!
//! DORM is a pinned git dependency; this crate is excluded from the Seiva
//! workspace until the `dorm` feature wires it in (ADR 0004).

#![forbid(unsafe_code)]

use std::future::Future;
use std::sync::Arc;

use async_trait::async_trait;
use dorm_core::value::Value;
use dorm_core::{db, Error, Result};
use dorm_outbox::{RelayConfig, CURSOR, DEAD, OUTBOX};
use seiva::worker::{run_worker, WorkerConfig, WorkerReport};
use seiva_events::{
    drain_in_process_with, DeadLetterSink, OutboxReader, OutboxRecord, RelayPolicy,
    SubscriberRegistry,
};
use seiva_messaging::{CloudEvent, Publisher};
use seiva_observability::trace_context::{self, TraceContext};
use seiva_ports::{BoxError, IdempotencyStore, PortResult};
use tracing::Instrument;

/// Parse a [`CloudEvent`] from an outbox payload, mapping the messaging error to
/// a DORM error so the `dorm-outbox` relay can carry it.
fn cloud_event(payload: &serde_json::Value) -> Result<CloudEvent> {
    CloudEvent::from_json(payload).map_err(|e| Error::Config(e.to_string()))
}

/// Run one pass for `consumer`/`topic` **alone** (ADR 0028 §1, as amended): the
/// pass holds that consumer's cursor row, locked `FOR UPDATE SKIP LOCKED` in a
/// transaction that lasts the pass, so a second replica draining the same
/// `(consumer, topic)` finds the row taken and skips its pass instead of reading
/// the same batch. Returns `Ok(None)` when another replica holds it — this pass
/// did nothing.
///
/// - **Fan-out and order are untouched.** The lock is on the consumer's cursor
///   row, not on the outbox rows: another consumer of the same topic keeps its
///   own cursor and is not held, and one consumer still reads its topic in id
///   order. The parallelism is across consumers and topics; one `(consumer,
///   topic)` is drained by one replica at a time.
/// - **No lease.** A replica that dies mid-pass loses its connection — a
///   cancelled or panicking pass closes it rather than recycling it (see
///   `dorm_core::db`), as a killed process does — and PostgreSQL rolls the
///   transaction back, which releases the row. Its batch is read again by the
///   next pass: at-least-once, never stuck.
/// - **What the pass settled commits with it**, even when the pass then returns
///   an error: the cursor advances it made stay made, as they did before the
///   lock; the error is returned after the commit.
/// - The pass's statements share the transaction; a nested `db::atomic` (the
///   handler's in [`drain`], the dead-letter park) is a savepoint, so a failing
///   handler does not abort the pass.
///
/// Like every `dorm_core::db` call it runs in the caller's ambient DORM session.
pub async fn exclusive_pass<F, Fut, T>(consumer: &str, topic: &str, pass: F) -> Result<Option<T>>
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = Result<T>>,
{
    let key = [
        Value::Text(consumer.to_owned()),
        Value::Text(topic.to_owned()),
    ];
    // The row must exist to be locked. It is created on its own, before the pass
    // transaction, with the statement `dorm_outbox::relay` starts with.
    db::run(
        &format!("INSERT INTO {CURSOR} (consumer, topic) VALUES ($1, $2) ON CONFLICT DO NOTHING"),
        &key,
    )
    .await?;
    let outcome = db::atomic(move |_tx| async move {
        let held = db::sql(
            &format!(
                "SELECT 1 FROM {CURSOR} WHERE consumer = $1 AND topic = $2 \
                 FOR UPDATE SKIP LOCKED"
            ),
            &key,
        )
        .await?;
        if held.is_empty() {
            return Ok(None);
        }
        // `Ok` either way, so the transaction commits what the pass settled.
        Ok(Some(pass().await))
    })
    .await?;
    outcome.transpose()
}

/// Forward outbox events to an external broker through `publisher`, **one pass**,
/// at-least-once: drain what `consumer` has not seen for `topic` and publish each,
/// advancing the cursor only after a successful publish (a failed publish leaves
/// the cursor, so the event is retried; after `max_attempts` it dead-letters, as
/// [`dorm_outbox::relay`] defines). Returns how many it forwarded this pass.
///
/// The pass is [exclusive](exclusive_pass): a replica that finds another one
/// forwarding for the same `(consumer, topic)` forwards nothing and returns `0`,
/// so N replicas publish each event once, not N times.
pub async fn forward<P: Publisher>(
    consumer: &str,
    topic: &str,
    cfg: RelayConfig,
    publisher: &P,
) -> Result<u64> {
    let stats = exclusive_pass(consumer, topic, || {
        dorm_outbox::relay(consumer, topic, cfg, move |ev| async move {
            let event = cloud_event(&ev.payload)?;
            publisher
                .publish(topic, &event)
                .await
                .map_err(|e| Error::Db(format!("broker publish failed: {e}")))
        })
    })
    .await?;
    Ok(stats.map_or(0, |s| s.processed))
}

/// Run the outbox → broker relay as a **worker**: the framework's loop
/// ([`run_worker`]) drives [`forward`] one pass at a time, with an interval,
/// graceful shutdown and metrics, until `shutdown` resolves. This is the whole
/// messaging path end to end — a business write lands an event in the outbox
/// transactionally (DORM), and this worker carries it to the broker,
/// at-least-once. Returns the accumulated [`WorkerReport`].
pub async fn run_relay_worker<P, S>(
    worker: WorkerConfig,
    shutdown: S,
    consumer: String,
    topic: String,
    relay_cfg: RelayConfig,
    publisher: P,
) -> WorkerReport
where
    P: Publisher,
    S: Future<Output = ()>,
{
    let publisher = Arc::new(publisher);
    run_worker(worker, shutdown, move || {
        // Each pass owns its clones, so the future borrows only its own locals.
        let publisher = publisher.clone();
        let consumer = consumer.clone();
        let topic = topic.clone();
        // RelayConfig is Copy — each pass gets its own copy.
        let cfg = relay_cfg;
        async move {
            forward(&consumer, &topic, cfg, &*publisher)
                .await
                // Bridge the DORM error to the worker's boundary error type.
                .map_err(|e| Box::new(e) as seiva_ports::BoxError)
        }
    })
    .await
}

/// Derive the broker [`RelayConfig`] from the DORM-free [`RelayPolicy`] the
/// in-process driver uses — the one place the two failure policies meet, so a
/// deployment configures **one** `RelayPolicy` and both the in-process
/// [`drain_in_process_with`](seiva_events::drain_in_process_with) and this crate's
/// broker [`forward`]/[`run_relay_worker`] apply the same max-attempts + backoff
/// (ADR 0028, D-2). `seiva-events` cannot name `dorm_outbox` (it is DORM-free), so
/// the conversion lives here at the boundary, as a free function rather than a
/// `From` impl (both types are foreign to this crate — the orphan rule forbids the
/// trait impl).
#[must_use]
pub fn relay_config(policy: RelayPolicy) -> RelayConfig {
    // Derive the retry budget/backoff from the policy's `seiva_resilience::RetryPolicy`
    // — the one crate that owns the exponential-backoff schedule — so the broker relay
    // paces a transient failure on the SAME schedule as the in-process drain and any
    // `seiva-client` inter-service call (ADR 0028, D-2). The `batch` knob is the drain's
    // alone (an i64 cursor count on the broker side), so it stays on `RelayPolicy`.
    let retry = policy.retry_policy();
    RelayConfig {
        // The broker batch is an i64 cursor count; the in-process batch is a usize.
        batch: policy.batch as i64,
        max_attempts: retry.max_attempts,
        backoff_base_ms: retry.backoff_base_ms,
    }
}

/// The DORM adapter of [`seiva_events::DeadLetterSink`]: it buries a poison pill in
/// the **real** `dorm_outbox_dead` table, so the in-process driver dead-letters
/// exactly where `dorm_outbox::relay` does on the broker path — the durable half of
/// the D-2 parity that [`TracingDeadLetters`](seiva_events::TracingDeadLetters)
/// (log-only) stands in for offline.
///
/// Like every `dorm_core::db` call it runs in the caller's ambient DORM session
/// (`with_session`), the same one the driver and the [`DormOutboxReader`] share, so
/// the dead-letter insert and the cursor advance commit against one connection.
pub struct DormDeadLetters {
    consumer: String,
}

impl DormDeadLetters {
    /// A dead-letter sink writing under `consumer` — the same consumer id whose
    /// cursor the paired [`DormOutboxReader`] advances, so a buried event is
    /// attributed to the consumer that could not deliver it.
    pub fn new(consumer: impl Into<String>) -> Self {
        Self {
            consumer: consumer.into(),
        }
    }
}

#[async_trait]
impl DeadLetterSink for DormDeadLetters {
    async fn dead_letter(&self, record: &OutboxRecord, error: &str) -> PortResult<()> {
        // The same columns `dorm_outbox::dead_letter` writes, so a poison pill buried
        // by the in-process driver is indistinguishable from one the broker relay
        // buried: consumer, the outbox row id, topic, the CloudEvents payload, error.
        db::run(
            &format!(
                "INSERT INTO {DEAD} (consumer, outbox_id, topic, payload, error) \
                 VALUES ($1, $2, $3, $4, $5)"
            ),
            &[
                Value::Text(self.consumer.clone()),
                // Outbox row ids are positive, so the u64 cursor token fits i64.
                Value::I64(record.position as i64),
                Value::Text(record.event.ty.clone()),
                Value::Json(record.event.to_json()),
                Value::Text(error.to_owned()),
            ],
        )
        .await
        .map_err(boxed)?;
        Ok(())
    }
}

/// Drain the outbox for `consumer`/`topic`, calling `handler` for each event
/// **exactly-once in effect**: the handler's database work and the inbox record
/// commit in one transaction, so a redelivery (at-least-once) is a no-op. One
/// pass; returns how many events were processed. The pass is
/// [exclusive](exclusive_pass): another replica's pass on the same `(consumer,
/// topic)` makes this one return `0`.
pub async fn drain<H, Fut>(consumer: &str, topic: &str, cfg: RelayConfig, handler: H) -> Result<u64>
where
    H: Fn(CloudEvent) -> Fut,
    Fut: Future<Output = Result<()>>,
{
    let handler = &handler;
    let consumer_owned = consumer.to_string();
    let stats = exclusive_pass(consumer, topic, || {
        dorm_outbox::relay(consumer, topic, cfg, move |ev| {
            let consumer = consumer_owned.clone();
            async move {
                let event = cloud_event(&ev.payload)?;
                // Open a handling span and parent it to the trace context the publisher
                // injected onto the envelope (ADR 0027, Fase 2), so the emitting use
                // case's span is the parent of this one — the trace survives the
                // outbox→broker→subscriber hop. Symmetric to `seiva_events::dispatch` on
                // the in-process path; a no-op until a service enables
                // `seiva-observability/tracing` at its root, so the default build pays
                // nothing (`set_parent` does not even touch the span).
                let span = tracing::info_span!(
                    "seiva.outbox.drain",
                    event_type = %event.ty,
                    event_id = %event.id
                );
                trace_context::set_parent(
                    &span,
                    &TraceContext {
                        traceparent: event.traceparent.clone(),
                        tracestate: event.tracestate.clone(),
                    },
                );
                // The inbox guard and the handler's effect share one transaction:
                // record-once returns false on a redelivery, so the handler is
                // skipped — exactly-once effect under at-least-once delivery.
                dorm_core::db::atomic(move |_tx| async move {
                    if dorm_outbox::record_once(&consumer, &event.id).await? {
                        handler(event).await
                    } else {
                        Ok(())
                    }
                })
                .instrument(span)
                .await
            }
        })
    })
    .await?;
    Ok(stats.map_or(0, |s| s.processed))
}

/// Box a concrete error into the ports' opaque [`BoxError`], so a DORM/serde/
/// messaging failure crosses the [`OutboxReader`] boundary as the one uniform
/// failure type the application layer sees (`seiva-ports`).
fn boxed<E>(e: E) -> BoxError
where
    E: std::error::Error + Send + Sync + 'static,
{
    Box::new(e)
}

/// The DORM adapter of [`seiva_events::OutboxReader`]: the pull-based read side of
/// the **real** in-database outbox (`dorm-outbox`), so the DORM-free in-process
/// driver [`seiva_events::drain_in_process`] runs a monolith's choreography off the
/// same outbox a split service would relay to a broker (ADR 0021 Fase 2).
///
/// It reuses `dorm_outbox`'s own cursor semantics — read the events for a topic
/// after the per-consumer cursor (`id > position`, oldest first), and advance that
/// cursor forward only (never backwards) — but exposes them as the
/// [`read_batch`](OutboxReader::read_batch) / [`advance`](OutboxReader::advance) pair
/// the driver controls for at-least-once delivery, rather than the push-shaped
/// [`dorm_outbox::relay`] used by [`forward`]/[`drain`]. The event body is the same
/// CloudEvents envelope the broker path carries, so a subscriber handler is
/// byte-identical across the two paths.
///
/// **A malformed row never stalls the consumer.** A row whose payload is not a
/// CloudEvents envelope cannot be dispatched, and failing the whole read on it
/// would fail every pass on the same row forever. Instead, when such a row is at
/// the head of the read (every earlier row for the topic is already behind the
/// cursor), [`read_batch`](OutboxReader::read_batch) parks it in the
/// `dorm_outbox_dead` table with the decode error — the same table and columns
/// `dorm_outbox::relay` dead-letters into — logs it at `error`, and advances the
/// cursor past it. A malformed row *behind* decodable ones ends the batch there,
/// so the cursor never skips an event that has not been dispatched; the next read
/// finds it at the head. Nothing is dropped silently: a parked row stays in the
/// dead-letter table for inspection and replay. Parking and advancing commit in
/// **one transaction** that first locks the consumer's cursor row, so a failure
/// between them parks nothing, and two replicas draining the same consumer park a
/// row once: the second waits on the lock, then finds the cursor already past it.
///
/// Like every `dorm_core::db` call, [`read_batch`](OutboxReader::read_batch) and
/// [`advance`](OutboxReader::advance) run in the caller's ambient DORM session
/// (`with_session`); the driver, dispatch and inbox claim share it.
///
/// **At N replicas**, drive it through [`drain_in_process_exclusive`] or
/// [`run_in_process_dispatch_worker_exclusive`]: the generic driver alone lets two
/// replicas of the same consumer read the same batch (ADR 0028 §1).
pub struct DormOutboxReader {
    consumer: String,
    topic: String,
}

impl DormOutboxReader {
    /// A reader for `consumer`'s cursor over `topic`. The pair keys the cursor row
    /// (`dorm_outbox`'s `CURSOR` table), so two consumers of the same topic each keep
    /// their own position (fan-out), exactly as the broker relay does.
    pub fn new(consumer: impl Into<String>, topic: impl Into<String>) -> Self {
        Self {
            consumer: consumer.into(),
            topic: topic.into(),
        }
    }
}

/// Decode one outbox row's payload text into a [`CloudEvent`]. On failure, the
/// payload to park (the parsed JSON, or the raw text as a JSON string when it is
/// not JSON at all) and the decode error.
fn decode_row(payload_text: &str) -> std::result::Result<CloudEvent, (serde_json::Value, String)> {
    let payload: serde_json::Value = serde_json::from_str(payload_text).map_err(|e| {
        (
            serde_json::Value::String(payload_text.to_owned()),
            format!("outbox payload is not JSON: {e}"),
        )
    })?;
    CloudEvent::from_json(&payload)
        .map_err(|e| (payload, format!("outbox payload is not a CloudEvent: {e}")))
}

/// The outbox-table operations [`DormOutboxReader`] runs — the seam that keeps the
/// poison-row policy of [`read_settling_poison`] testable without a database.
#[async_trait]
trait OutboxTable {
    /// Ensure the cursor row exists and read its position.
    async fn position(&self) -> PortResult<i64>;
    /// Up to `max` rows of the topic after `position`, oldest first, as
    /// `(id, payload text)`.
    async fn rows_after(&self, position: i64, max: usize) -> PortResult<Vec<(i64, String)>>;
    /// Park a row that cannot be decoded in the dead-letter table, with its error,
    /// **and** advance the cursor past it — both or neither. Returns `false`, and
    /// changes nothing, when the cursor is already at or past `id` (another replica
    /// parked it first).
    async fn park_and_advance(
        &self,
        id: i64,
        payload: serde_json::Value,
        error: &str,
    ) -> PortResult<bool>;
    /// Move the cursor forward to `id` (never backwards).
    async fn advance_to(&self, id: i64) -> PortResult<()>;
    /// Who reads, for the log line: `(consumer, topic)`.
    fn names(&self) -> (&str, &str);
}

/// Read the next batch, settling malformed rows instead of failing on them (see
/// [`DormOutboxReader`]): a malformed row at the head of the read is parked and the
/// cursor advanced past it; one behind decodable rows ends the batch before it. An
/// all-malformed read is re-read, so an empty batch still means the outbox is
/// drained up to the cursor.
async fn read_settling_poison<T>(table: &T, max: usize) -> PortResult<Vec<OutboxRecord>>
where
    T: OutboxTable + Sync,
{
    loop {
        let position = table.position().await?;
        let rows = table.rows_after(position, max).await?;
        if rows.is_empty() {
            return Ok(Vec::new());
        }
        let mut batch = Vec::with_capacity(rows.len());
        for (id, payload_text) in rows {
            match decode_row(&payload_text) {
                Ok(event) => batch.push(OutboxRecord {
                    // Row ids are positive, so the cursor token fits u64 unchanged.
                    position: id as u64,
                    event,
                }),
                // Behind an undispatched event: advancing past it now would skip
                // that event, so stop here; it heads the next read.
                Err(_) if !batch.is_empty() => break,
                Err((payload, error)) => {
                    // One transaction: if it fails the cursor stays and the row is
                    // retried, never dropped and never parked without the advance.
                    if !table.park_and_advance(id, payload, &error).await? {
                        // Another replica parked it and moved the cursor first.
                        continue;
                    }
                    let (consumer, topic) = table.names();
                    tracing::error!(
                        target: "seiva::outbox",
                        consumer,
                        topic,
                        outbox_id = id,
                        error = %error,
                        "malformed outbox row parked in the dead-letter table; cursor advanced past it"
                    );
                }
            }
        }
        if !batch.is_empty() {
            return Ok(batch);
        }
    }
}

#[async_trait]
impl OutboxTable for DormOutboxReader {
    /// The same two statements `dorm_outbox::relay` runs before a drain pass.
    async fn position(&self) -> PortResult<i64> {
        db::run(
            &format!(
                "INSERT INTO {CURSOR} (consumer, topic) VALUES ($1, $2) ON CONFLICT DO NOTHING"
            ),
            &[
                Value::Text(self.consumer.clone()),
                Value::Text(self.topic.clone()),
            ],
        )
        .await
        .map_err(boxed)?;
        let rows = db::sql(
            &format!("SELECT position FROM {CURSOR} WHERE consumer = $1 AND topic = $2"),
            &[
                Value::Text(self.consumer.clone()),
                Value::Text(self.topic.clone()),
            ],
        )
        .await
        .map_err(boxed)?;
        rows.first()
            .ok_or_else(|| BoxError::from("the outbox cursor row vanished"))?
            .try_get::<i64>(0)
            .map_err(boxed)
    }

    async fn rows_after(&self, position: i64, max: usize) -> PortResult<Vec<(i64, String)>> {
        let rows = db::sql(
            &format!(
                "SELECT id, payload::text FROM {OUTBOX} \
                 WHERE topic = $1 AND id > $2 ORDER BY id LIMIT $3"
            ),
            &[
                Value::Text(self.topic.clone()),
                Value::I64(position),
                Value::I64(max as i64),
            ],
        )
        .await
        .map_err(boxed)?;
        rows.iter()
            .map(|row| {
                Ok((
                    row.try_get::<i64>(0).map_err(boxed)?,
                    row.try_get::<String>(1).map_err(boxed)?,
                ))
            })
            .collect()
    }

    async fn park_and_advance(
        &self,
        id: i64,
        payload: serde_json::Value,
        error: &str,
    ) -> PortResult<bool> {
        let consumer = self.consumer.clone();
        let topic = self.topic.clone();
        let error = error.to_owned();
        db::atomic(move |_tx| async move {
            // Lock the cursor row for the transaction: a replica parking the same
            // row blocks here until this one commits, then reads the advanced
            // cursor and backs off — one dead-letter row, not two.
            let rows = db::sql(
                &format!(
                    "SELECT position FROM {CURSOR} WHERE consumer = $1 AND topic = $2 FOR UPDATE"
                ),
                &[Value::Text(consumer.clone()), Value::Text(topic.clone())],
            )
            .await?;
            let position = rows
                .first()
                .ok_or_else(|| Error::Db("the outbox cursor row vanished".into()))?
                .try_get::<i64>(0)?;
            if position >= id {
                return Ok(false);
            }
            // The columns `dorm_outbox::relay` dead-letters with: consumer, the
            // outbox row id, the outbox topic, the payload, the error.
            db::run(
                &format!(
                    "INSERT INTO {DEAD} (consumer, outbox_id, topic, payload, error) \
                     VALUES ($1, $2, $3, $4, $5)"
                ),
                &[
                    Value::Text(consumer.clone()),
                    Value::I64(id),
                    Value::Text(topic.clone()),
                    Value::Json(payload),
                    Value::Text(error),
                ],
            )
            .await?;
            db::run(
                &format!(
                    "UPDATE {CURSOR} SET position = $3, updated_at = now() \
                     WHERE consumer = $1 AND topic = $2 AND position < $3"
                ),
                &[Value::Text(consumer), Value::Text(topic), Value::I64(id)],
            )
            .await?;
            Ok(true)
        })
        .await
        .map_err(boxed)
    }

    async fn advance_to(&self, id: i64) -> PortResult<()> {
        // Never backwards (`position < $3`), so a slower concurrent pass cannot
        // rewind the cursor — the same guard `dorm_outbox` keeps.
        db::run(
            &format!(
                "UPDATE {CURSOR} SET position = $3, updated_at = now() \
                 WHERE consumer = $1 AND topic = $2 AND position < $3"
            ),
            &[
                Value::Text(self.consumer.clone()),
                Value::Text(self.topic.clone()),
                Value::I64(id),
            ],
        )
        .await
        .map_err(boxed)?;
        Ok(())
    }

    fn names(&self) -> (&str, &str) {
        (&self.consumer, &self.topic)
    }
}

#[async_trait]
impl OutboxReader for DormOutboxReader {
    async fn read_batch(&self, max: usize) -> PortResult<Vec<OutboxRecord>> {
        read_settling_poison(self, max).await
    }

    async fn advance(&self, position: u64) -> PortResult<()> {
        self.advance_to(position as i64).await
    }
}

/// [`drain_in_process_with`](seiva_events::drain_in_process_with) over the DORM
/// outbox, one replica at a time: the pass runs [exclusive](exclusive_pass) on the
/// reader's `(consumer, topic)`, so two replicas never dispatch the same batch.
/// Returns `0` when another replica holds the consumer, otherwise what the pass
/// settled. This, not the generic driver, is how a DORM deployment drains
/// in-process at N replicas (ADR 0028 §1, as amended).
pub async fn drain_in_process_exclusive<S, D>(
    reader: &DormOutboxReader,
    registry: &SubscriberRegistry,
    inbox: &S,
    policy: RelayPolicy,
    dead_letters: &D,
) -> PortResult<usize>
where
    S: IdempotencyStore,
    D: DeadLetterSink + Sync,
{
    let pass = exclusive_pass(&reader.consumer, &reader.topic, || async {
        // The driver's own error rides inside `Ok`, so the pass commits what it
        // settled before failing — as the driver alone does.
        Ok(drain_in_process_with(reader, registry, inbox, policy, dead_letters).await)
    })
    .await
    .map_err(boxed)?;
    pass.unwrap_or(Ok(0))
}

/// [`run_in_process_dispatch_worker_with`](seiva_events::run_in_process_dispatch_worker_with)
/// over the DORM outbox with every pass [exclusive](drain_in_process_exclusive):
/// the in-process worker a DORM monolith runs at N replicas. Same loop, same
/// policy, same [`WorkerReport`]; a pass that finds the consumer held counts as
/// a pass that processed nothing.
pub async fn run_in_process_dispatch_worker_exclusive<S, D, Sig>(
    config: WorkerConfig,
    shutdown: Sig,
    reader: DormOutboxReader,
    registry: SubscriberRegistry,
    inbox: S,
    policy: RelayPolicy,
    dead_letters: D,
) -> WorkerReport
where
    S: IdempotencyStore,
    D: DeadLetterSink + Sync,
    Sig: Future<Output = ()>,
{
    let reader = Arc::new(reader);
    let inbox = Arc::new(inbox);
    let registry = Arc::new(registry);
    let dead_letters = Arc::new(dead_letters);
    run_worker(config, shutdown, move || {
        // Each pass owns its clones, as in the generic driver's worker.
        let reader = Arc::clone(&reader);
        let inbox = Arc::clone(&inbox);
        let registry = Arc::clone(&registry);
        let dead_letters = Arc::clone(&dead_letters);
        async move {
            let handled =
                drain_in_process_exclusive(&reader, &registry, &*inbox, policy, &*dead_letters)
                    .await?;
            Ok(handled as u64)
        }
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    use seiva_events::{
        drain_in_process, run_in_process_dispatch_worker, EventSubscriber, SubscriberRegistry,
        WorkerConfig,
    };
    use seiva_testing::InMemoryIdempotencyStore;

    /// A test subscriber that "reserves stock" by counting its runs.
    struct Counting(Arc<AtomicUsize>);

    #[async_trait]
    impl EventSubscriber for Counting {
        fn subscriber_id(&self) -> &str {
            "inventory"
        }

        async fn handle(&self, _event: &CloudEvent) -> PortResult<()> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }

    /// An in-memory [`OutboxTable`]: the outbox rows of one topic, a cursor and the
    /// dead-letter table, so the poison-row policy runs without a database.
    #[derive(Default)]
    struct FakeTable {
        rows: Vec<(i64, String)>,
        cursor: std::sync::Mutex<i64>,
        parked: std::sync::Mutex<Vec<(i64, serde_json::Value, String)>>,
        fail_park: bool,
    }

    impl FakeTable {
        fn with_rows(rows: &[(i64, &str)]) -> Self {
            Self {
                rows: rows.iter().map(|(id, p)| (*id, (*p).to_owned())).collect(),
                ..Self::default()
            }
        }
        fn cursor(&self) -> i64 {
            *self.cursor.lock().unwrap()
        }
        fn parked_ids(&self) -> Vec<i64> {
            self.parked.lock().unwrap().iter().map(|p| p.0).collect()
        }
    }

    #[async_trait]
    impl OutboxTable for FakeTable {
        async fn position(&self) -> PortResult<i64> {
            Ok(self.cursor())
        }
        async fn rows_after(&self, position: i64, max: usize) -> PortResult<Vec<(i64, String)>> {
            Ok(self
                .rows
                .iter()
                .filter(|(id, _)| *id > position)
                .take(max)
                .cloned()
                .collect())
        }
        async fn park_and_advance(
            &self,
            id: i64,
            payload: serde_json::Value,
            error: &str,
        ) -> PortResult<bool> {
            // Mirrors the DORM transaction: all or nothing, and a no-op once the
            // cursor is past the row.
            let mut cursor = self.cursor.lock().unwrap();
            if *cursor >= id {
                return Ok(false);
            }
            if self.fail_park {
                return Err(BoxError::from("dead-letter table unavailable"));
            }
            self.parked
                .lock()
                .unwrap()
                .push((id, payload, error.to_owned()));
            *cursor = id;
            Ok(true)
        }
        async fn advance_to(&self, id: i64) -> PortResult<()> {
            let mut cursor = self.cursor.lock().unwrap();
            *cursor = (*cursor).max(id);
            Ok(())
        }
        fn names(&self) -> (&str, &str) {
            ("inventory", "orders.placed")
        }
    }

    /// The fake wired as an [`OutboxReader`] exactly as [`DormOutboxReader`] is.
    struct FakeReader(FakeTable);

    #[async_trait]
    impl OutboxReader for FakeReader {
        async fn read_batch(&self, max: usize) -> PortResult<Vec<OutboxRecord>> {
            read_settling_poison(&self.0, max).await
        }
        async fn advance(&self, position: u64) -> PortResult<()> {
            self.0.advance_to(position as i64).await
        }
    }

    fn good(id: &str) -> String {
        CloudEvent::new(
            id,
            "/shop/orders",
            "orders.placed",
            serde_json::json!({ "order_id": id }),
        )
        .to_json()
        .to_string()
    }

    /// No `source`/`type`: valid JSON, not a CloudEvent.
    const MALFORMED: &str = r#"{"id":"broken"}"#;

    /// DATA-7: a malformed row at the head of the outbox used to fail every
    /// `read_batch`, so the driver never advanced and the consumer stalled forever.
    /// Now the row is parked and the events behind it are delivered.
    #[tokio::test]
    async fn a_malformed_row_does_not_stall_the_drain() {
        let good_2 = good("order-2");
        let reader = FakeReader(FakeTable::with_rows(&[(1, MALFORMED), (2, &good_2)]));
        let runs = Arc::new(AtomicUsize::new(0));
        let mut registry = SubscriberRegistry::new();
        registry.register("orders.placed", Arc::new(Counting(runs.clone())));
        let inbox = InMemoryIdempotencyStore::new();

        let n = drain_in_process(&reader, &registry, &inbox)
            .await
            .expect("a malformed row must not fail the pass");
        assert_eq!(n, 1, "the event behind the malformed row is delivered");
        assert_eq!(runs.load(Ordering::SeqCst), 1);
        assert_eq!(reader.0.cursor(), 2, "the cursor moved past both rows");

        let parked = reader.0.parked.lock().unwrap().clone();
        assert_eq!(parked.len(), 1, "the malformed row is kept, not dropped");
        assert_eq!(parked[0].0, 1);
        assert_eq!(parked[0].1, serde_json::json!({ "id": "broken" }));
        assert!(parked[0].2.contains("not a CloudEvent"), "{}", parked[0].2);

        let n = drain_in_process(&reader, &registry, &inbox)
            .await
            .expect("the next pass succeeds too");
        assert_eq!(n, 0, "drained");
    }

    /// A malformed row behind undispatched events ends the batch before it: the
    /// cursor must not jump past events that have not been dispatched yet.
    #[tokio::test]
    async fn a_malformed_row_behind_good_rows_ends_the_batch_without_skipping_them() {
        let (good_1, good_3) = (good("order-1"), good("order-3"));
        let table = FakeTable::with_rows(&[(1, &good_1), (2, MALFORMED), (3, &good_3)]);

        let batch = read_settling_poison(&table, 10).await.unwrap();
        let ids: Vec<u64> = batch.iter().map(|r| r.position).collect();
        assert_eq!(ids, vec![1], "the batch stops before the malformed row");
        assert_eq!(table.cursor(), 0, "nothing undispatched was skipped");
        assert!(table.parked_ids().is_empty());

        table.advance_to(1).await.unwrap(); // the driver dispatched row 1
        let batch = read_settling_poison(&table, 10).await.unwrap();
        let ids: Vec<u64> = batch.iter().map(|r| r.position).collect();
        assert_eq!(ids, vec![3]);
        assert_eq!(table.parked_ids(), vec![2]);
        assert_eq!(table.cursor(), 2);
    }

    /// A read that is all malformed rows is read again, so an empty batch still
    /// means "drained", not "the batch happened to be all poison".
    #[tokio::test]
    async fn an_all_malformed_read_is_re_read() {
        let good_3 = good("order-3");
        let table = FakeTable::with_rows(&[(1, MALFORMED), (2, "not json"), (3, &good_3)]);
        let batch = read_settling_poison(&table, 2).await.unwrap();
        let ids: Vec<u64> = batch.iter().map(|r| r.position).collect();
        assert_eq!(ids, vec![3]);
        assert_eq!(table.parked_ids(), vec![1, 2]);
        // A payload that is not JSON at all is parked verbatim, as a JSON string.
        let parked = table.parked.lock().unwrap().clone();
        assert_eq!(parked[1].1, serde_json::json!("not json"));
        assert!(parked[1].2.contains("not JSON"), "{}", parked[1].2);
    }

    /// If the row cannot be parked, the cursor stays: the row is retried on the
    /// next pass, never dropped.
    #[tokio::test]
    async fn a_row_that_cannot_be_parked_keeps_the_cursor() {
        let table = FakeTable {
            fail_park: true,
            ..FakeTable::with_rows(&[(1, MALFORMED)])
        };
        assert!(read_settling_poison(&table, 10).await.is_err());
        assert_eq!(table.cursor(), 0);
    }

    /// Live proof of DATA-7 over the **real** outbox: a malformed row published
    /// ahead of a good event is parked in `dorm_outbox_dead` and the drain delivers
    /// the good event instead of failing on the same row forever. Gated on
    /// `SEIVA_DORM_TEST_DSN`; it skips cleanly when unset.
    #[tokio::test]
    async fn live_a_malformed_outbox_row_is_parked_and_the_drain_moves_on() {
        let Ok(dsn) = std::env::var("SEIVA_DORM_TEST_DSN") else {
            eprintln!("skipping: set SEIVA_DORM_TEST_DSN to run the live poison-row proof");
            return;
        };
        let db = Arc::new(
            dorm_core::db::Database::connect(&dsn, None, false)
                .expect("connect to the test database"),
        );
        dorm_core::db::with_session(db, async move {
            for ddl in dorm_outbox::migrations() {
                dorm_core::db::run_ddl(&ddl)
                    .await
                    .expect("outbox migrations apply");
            }
            // A topic of its own per run isolates the cursor from the other live
            // tests and from rows an earlier run left behind on the same database.
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let topic = format!("orders.poison.{nanos}");
            let topic = topic.as_str();
            let consumer = "inventory-poison";
            let event = CloudEvent::new(
                "poison-order-ok",
                "/shop/orders",
                topic,
                serde_json::json!({ "order_id": "poison-order-ok" }),
            );
            let owned_topic = topic.to_owned();
            let broken_id = db::atomic(move |_tx| async move {
                let id = dorm_outbox::publish(&owned_topic, &serde_json::json!({ "id": "broken" }))
                    .await?;
                dorm_outbox::publish(&owned_topic, &event.to_json()).await?;
                Ok(id)
            })
            .await
            .expect("publish into the outbox");

            let reader = DormOutboxReader::new(consumer, topic);
            let runs = Arc::new(AtomicUsize::new(0));
            let mut registry = SubscriberRegistry::new();
            registry.register(topic, Arc::new(Counting(runs.clone())));
            let inbox = InMemoryIdempotencyStore::new();

            let n = drain_in_process(&reader, &registry, &inbox)
                .await
                .expect("a malformed row must not fail the pass");
            assert_eq!(n, 1, "the good event behind it is delivered");
            assert_eq!(runs.load(Ordering::SeqCst), 1);

            let rows = db::sql(
                &format!(
                    "SELECT error FROM {DEAD} WHERE consumer = $1 AND topic = $2 AND outbox_id = $3"
                ),
                &[
                    Value::Text(consumer.into()),
                    Value::Text(topic.into()),
                    Value::I64(broken_id),
                ],
            )
            .await
            .expect("read the dead-letter table");
            assert_eq!(rows.len(), 1, "the malformed row is parked, not dropped");
            let error = rows[0].try_get::<String>(0).unwrap();
            assert!(error.contains("not a CloudEvent"), "{error}");

            let n = drain_in_process(&reader, &registry, &inbox)
                .await
                .expect("the next pass succeeds");
            assert_eq!(n, 0, "drained");
        })
        .await;
    }

    /// Live proof that parking is one transaction guarded by the cursor lock: a
    /// replica that read the malformed row before another parked it does not park
    /// it again — neither sequentially (a stale read) nor when two replicas drain
    /// the same consumer at once. Gated on `SEIVA_DORM_TEST_DSN`.
    #[tokio::test]
    async fn live_a_malformed_row_is_parked_once_across_replicas() {
        let Ok(dsn) = std::env::var("SEIVA_DORM_TEST_DSN") else {
            eprintln!("skipping: set SEIVA_DORM_TEST_DSN to run the live park-once proof");
            return;
        };
        let db = Arc::new(
            dorm_core::db::Database::connect(&dsn, None, false)
                .expect("connect to the test database"),
        );
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let consumer = "inventory-replicas";
        let stale_topic = format!("orders.replicas.stale.{nanos}");
        let racing_topic = format!("orders.replicas.racing.{nanos}");

        /// Publish one malformed row on `topic`; its outbox id.
        async fn publish_broken(topic: &str) -> i64 {
            let topic = topic.to_owned();
            db::atomic(move |_tx| async move {
                dorm_outbox::publish(&topic, &serde_json::json!({ "id": "broken" })).await
            })
            .await
            .expect("publish into the outbox")
        }

        /// The dead-letter rows `consumer` holds for `topic`.
        async fn parked(consumer: &str, topic: &str) -> usize {
            db::sql(
                &format!("SELECT 1 FROM {DEAD} WHERE consumer = $1 AND topic = $2"),
                &[Value::Text(consumer.into()), Value::Text(topic.into())],
            )
            .await
            .expect("read the dead-letter table")
            .len()
        }

        let (stale_id, racing_id) = dorm_core::db::with_session(db.clone(), async {
            for ddl in dorm_outbox::migrations() {
                dorm_core::db::run_ddl(&ddl)
                    .await
                    .expect("outbox migrations apply");
            }
            (
                publish_broken(&stale_topic).await,
                publish_broken(&racing_topic).await,
            )
        })
        .await;

        // A stale replica: it read the row before the first replica parked it.
        let stale = DormOutboxReader::new(consumer, stale_topic.as_str());
        dorm_core::db::with_session(db.clone(), async {
            stale.position().await.expect("the cursor row exists");
            let payload = serde_json::json!({ "id": "broken" });
            assert!(stale
                .park_and_advance(stale_id, payload.clone(), "first")
                .await
                .expect("the first park commits"));
            assert!(!stale
                .park_and_advance(stale_id, payload, "second")
                .await
                .expect("the second park is a no-op"));
            assert_eq!(parked(consumer, &stale_topic).await, 1, "parked once");
            assert_eq!(stale.position().await.unwrap(), stale_id, "cursor past it");
        })
        .await;

        // Two replicas draining the same consumer at once, each on its own session.
        let (a, b) = (
            DormOutboxReader::new(consumer, racing_topic.as_str()),
            DormOutboxReader::new(consumer, racing_topic.as_str()),
        );
        let (ra, rb) = tokio::join!(
            dorm_core::db::with_session(db.clone(), a.read_batch(10)),
            dorm_core::db::with_session(db.clone(), b.read_batch(10)),
        );
        assert!(ra.expect("replica a").is_empty());
        assert!(rb.expect("replica b").is_empty());
        dorm_core::db::with_session(db, async {
            assert_eq!(parked(consumer, &racing_topic).await, 1, "parked once");
            assert_eq!(a.position().await.unwrap(), racing_id, "cursor past it");
        })
        .await;
    }

    /// Live proof that [`drain_in_process`] drives the choreography off the **real**
    /// `dorm-outbox` through [`DormOutboxReader`]: an `orders.placed` published into
    /// the transactional outbox is drained exactly once, and a second pass drains
    /// nothing (the cursor advanced). Gated on `SEIVA_DORM_TEST_DSN` (a libpq DSN);
    /// it skips cleanly when unset, so the default `cargo test` stays offline — and
    /// this crate has no PostgreSQL in CI without a token.
    #[tokio::test]
    async fn live_drain_in_process_over_the_dorm_outbox() {
        let Ok(dsn) = std::env::var("SEIVA_DORM_TEST_DSN") else {
            eprintln!("skipping: set SEIVA_DORM_TEST_DSN to run the live outbox drain proof");
            return;
        };
        let db = Arc::new(
            dorm_core::db::Database::connect(&dsn, None, false)
                .expect("connect to the test database"),
        );
        dorm_core::db::with_session(db, async move {
            // A fresh outbox schema (idempotent DDL).
            for ddl in dorm_outbox::migrations() {
                dorm_core::db::run_ddl(&ddl)
                    .await
                    .expect("outbox migrations apply");
            }

            let topic = "orders.placed";
            let consumer = "inventory";
            let event = CloudEvent::new(
                "live-order-1",
                "/shop/orders",
                topic,
                serde_json::json!({ "order_id": "live-order-1" }),
            );

            // The orders module publishes inside a transaction (the outbox invariant:
            // the event commits with the business write).
            db::atomic(move |_tx| async move {
                dorm_outbox::publish(topic, &event.to_json()).await?;
                Ok(())
            })
            .await
            .expect("publish into the outbox");

            // Drive the DORM-free driver over the real outbox cursor.
            let reader = DormOutboxReader::new(consumer, topic);
            let runs = Arc::new(AtomicUsize::new(0));
            let mut registry = SubscriberRegistry::new();
            registry.register(topic, Arc::new(Counting(runs.clone())));
            let inbox = InMemoryIdempotencyStore::new();

            let n = drain_in_process(&reader, &registry, &inbox)
                .await
                .expect("the first drain pass succeeds");
            assert_eq!(n, 1, "one event drained");
            assert_eq!(runs.load(Ordering::SeqCst), 1, "inventory reserved once");

            let n = drain_in_process(&reader, &registry, &inbox)
                .await
                .expect("the second drain pass succeeds");
            assert_eq!(n, 0, "the cursor advanced; nothing left to drain");
            assert_eq!(
                runs.load(Ordering::SeqCst),
                1,
                "still exactly one reservation"
            );
        })
        .await;
    }

    /// The in-process **worker** (`run_in_process_dispatch_worker`) drains the real
    /// DORM outbox in a loop and stops on shutdown — proving a monolith progresses
    /// the choreography on its own, not just a single hand-driven `drain_in_process`
    /// pass. Uses a dedicated topic so the `(consumer, topic)` cursor is isolated
    /// from the other live test on a shared database. Gated on `SEIVA_DORM_TEST_DSN`.
    #[tokio::test]
    async fn live_in_process_worker_drains_the_dorm_outbox() {
        let Ok(dsn) = std::env::var("SEIVA_DORM_TEST_DSN") else {
            eprintln!("skipping: set SEIVA_DORM_TEST_DSN to run the live worker proof");
            return;
        };
        let db = Arc::new(
            dorm_core::db::Database::connect(&dsn, None, false)
                .expect("connect to the test database"),
        );
        dorm_core::db::with_session(db, async move {
            for ddl in dorm_outbox::migrations() {
                dorm_core::db::run_ddl(&ddl)
                    .await
                    .expect("outbox migrations apply");
            }

            // A topic dedicated to this test isolates its cursor and its rows from
            // the single-pass live test above (same table, same database).
            let topic = "orders.worker.placed";
            let consumer = "inventory-worker";

            // Two orders published transactionally into the real outbox.
            for id in ["w-order-1", "w-order-2"] {
                let event = CloudEvent::new(
                    id,
                    "/shop/orders",
                    topic,
                    serde_json::json!({ "order_id": id }),
                );
                db::atomic(move |_tx| async move {
                    dorm_outbox::publish(topic, &event.to_json()).await?;
                    Ok(())
                })
                .await
                .expect("publish into the outbox");
            }

            let reader = DormOutboxReader::new(consumer, topic);
            let runs = Arc::new(AtomicUsize::new(0));
            let mut registry = SubscriberRegistry::new();
            registry.register(topic, Arc::new(Counting(runs.clone())));
            let inbox = InMemoryIdempotencyStore::new();

            // Stop once both freshly-published orders have been reserved: the worker
            // drains them in its first pass, so this is already satisfied when the
            // shutdown is first polled, and the loop exits cleanly.
            let probe = runs.clone();
            let shutdown = async move {
                while probe.load(Ordering::SeqCst) < 2 {
                    tokio::task::yield_now().await;
                }
            };

            let report = run_in_process_dispatch_worker(
                WorkerConfig::new("live-in-process-dispatch", std::time::Duration::ZERO),
                shutdown,
                reader,
                registry,
                inbox,
            )
            .await;

            assert!(
                report.processed >= 2,
                "the worker drained at least the two published orders"
            );
            assert_eq!(
                runs.load(Ordering::SeqCst),
                2,
                "both orders were reserved exactly once"
            );
        })
        .await;
    }

    // --- ADR 0028 §1: one replica per (consumer, topic) ---------------------------

    /// The live database, or `None` (the test skips) without `SEIVA_DORM_TEST_DSN`.
    fn live_db(what: &str) -> Option<Arc<db::Database>> {
        let Ok(dsn) = std::env::var("SEIVA_DORM_TEST_DSN") else {
            eprintln!("skipping: set SEIVA_DORM_TEST_DSN to run the live {what}");
            return None;
        };
        Some(Arc::new(
            db::Database::connect(&dsn, None, false).expect("connect to the test database"),
        ))
    }

    /// A topic of its own per run, with `n` events published into the real outbox;
    /// the topic and the event ids in order.
    async fn publish_events(prefix: &str, n: usize) -> (String, Vec<String>) {
        for ddl in dorm_outbox::migrations() {
            db::run_ddl(&ddl).await.expect("outbox migrations apply");
        }
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let topic = format!("{prefix}.{nanos}");
        let ids: Vec<String> = (1..=n).map(|i| format!("{prefix}-{nanos}-{i}")).collect();
        for id in &ids {
            let event = CloudEvent::new(
                id.clone(),
                "/shop/orders",
                topic.clone(),
                serde_json::json!({}),
            );
            let owned = topic.clone();
            db::atomic(move |_tx| async move {
                dorm_outbox::publish(&owned, &event.to_json()).await?;
                Ok(())
            })
            .await
            .expect("publish into the outbox");
        }
        (topic, ids)
    }

    /// Holds a pass open: it records what it is given and, the first time, says so
    /// (`inside`) and waits to be released (`release`).
    #[derive(Default)]
    struct Gate {
        seen: std::sync::Mutex<Vec<String>>,
        entered: std::sync::atomic::AtomicBool,
        inside: tokio::sync::Notify,
        release: tokio::sync::Notify,
    }

    impl Gate {
        async fn pass(&self, id: &str) {
            self.seen.lock().unwrap().push(id.to_owned());
            if !self.entered.swap(true, Ordering::SeqCst) {
                self.inside.notify_one();
                self.release.notified().await;
            }
        }

        fn seen(&self) -> Vec<String> {
            self.seen.lock().unwrap().clone()
        }
    }

    impl Publisher for Gate {
        async fn publish(&self, _topic: &str, event: &CloudEvent) -> seiva_messaging::Result<()> {
            self.pass(&event.id).await;
            Ok(())
        }
    }

    #[async_trait]
    impl EventSubscriber for Gate {
        fn subscriber_id(&self) -> &str {
            "inventory-gated"
        }

        async fn handle(&self, event: &CloudEvent) -> PortResult<()> {
            self.pass(&event.id).await;
            Ok(())
        }
    }

    fn broker_cfg() -> RelayConfig {
        relay_config(RelayPolicy::default())
    }

    /// The F0.6 proof on the broker path: two replicas forward the same `(consumer,
    /// topic)` at once. While the first holds its pass open, the second forwards
    /// nothing; every event reaches the broker exactly once.
    #[tokio::test]
    async fn live_two_replicas_forward_each_event_once() {
        let Some(db) = live_db("two-replica forward proof") else {
            return;
        };
        db::with_session(db, async {
            let (topic, ids) = publish_events("orders.replicas.forward", 5).await;
            let consumer = "broker-replicas";
            let broker = Gate::default();
            let first = forward(consumer, &topic, broker_cfg(), &broker);
            let second = async {
                broker.inside.notified().await;
                let n = forward(consumer, &topic, broker_cfg(), &broker)
                    .await
                    .expect("the second replica's pass");
                broker.release.notify_one();
                n
            };
            let (first, second) = tokio::join!(first, second);
            assert_eq!(second, 0, "the second replica found the consumer held");
            assert_eq!(first.expect("the first replica's pass"), 5);
            assert_eq!(broker.seen(), ids, "each event published once, in order");
            let again = forward(consumer, &topic, broker_cfg(), &broker)
                .await
                .unwrap();
            assert_eq!(again, 0, "drained");
        })
        .await;
    }

    /// The same on the in-process path, each replica with an inbox of its own, so
    /// it is the pass lock — not a shared inbox — that keeps the second replica
    /// off the batch: every event's effect runs exactly once.
    #[tokio::test]
    async fn live_two_replicas_drain_in_process_each_event_once() {
        let Some(db) = live_db("two-replica in-process proof") else {
            return;
        };
        db::with_session(db, async {
            let (topic, ids) = publish_events("orders.replicas.inprocess", 5).await;
            let reader = DormOutboxReader::new("inventory-replicas-ip", topic.clone());
            let gate = Arc::new(Gate::default());
            let mut registry = SubscriberRegistry::new();
            registry.register(topic.clone(), gate.clone());
            let (inbox_a, inbox_b) = (
                InMemoryIdempotencyStore::new(),
                InMemoryIdempotencyStore::new(),
            );
            let policy = RelayPolicy::default();
            let dead = seiva_events::TracingDeadLetters;
            let first = drain_in_process_exclusive(&reader, &registry, &inbox_a, policy, &dead);
            let second = async {
                gate.inside.notified().await;
                let n = drain_in_process_exclusive(&reader, &registry, &inbox_b, policy, &dead)
                    .await
                    .expect("the second replica's pass");
                gate.release.notify_one();
                n
            };
            let (first, second) = tokio::join!(first, second);
            assert_eq!(second, 0, "the second replica found the consumer held");
            assert_eq!(first.expect("the first replica's pass"), 5);
            assert_eq!(gate.seen(), ids, "each effect ran once, in order");
        })
        .await;
    }

    /// No lease is needed: a replica that dies holding the consumer (its pass
    /// dropped mid-flight, as a cancelled task or a killed process) loses its
    /// connection, PostgreSQL rolls its transaction back, and the next replica
    /// takes the consumer and delivers the whole batch — the dead one's event
    /// again too (at-least-once, never stuck).
    #[tokio::test]
    async fn live_a_replica_that_dies_mid_pass_releases_the_consumer() {
        let Some(db) = live_db("dead-replica proof") else {
            return;
        };
        db::with_session(db, async {
            let (topic, ids) = publish_events("orders.replicas.dies", 3).await;
            let consumer = "broker-replica-dies";
            let dying = Gate::default();
            let mut first = Box::pin(forward(consumer, &topic, broker_cfg(), &dying));
            tokio::select! {
                r = &mut first => panic!("the first pass was to hang, not finish: {r:?}"),
                () = dying.inside.notified() => {}
            }
            let other = Gate::default();
            // The second gate must not hold its own pass open.
            other.entered.store(true, Ordering::SeqCst);
            let held = forward(consumer, &topic, broker_cfg(), &other)
                .await
                .unwrap();
            assert_eq!(held, 0, "held while the first replica lives");
            drop(first);
            // The dropped connection closes asynchronously; the row frees then.
            let mut n = 0;
            for _ in 0..100 {
                n = forward(consumer, &topic, broker_cfg(), &other)
                    .await
                    .unwrap();
                if n > 0 {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
            assert_eq!(n, 3, "the next replica delivers the whole batch");
            assert_eq!(other.seen(), ids);
            assert_eq!(
                dying.seen(),
                ids[..1],
                "the dead replica got as far as the first"
            );
        })
        .await;
    }
}
