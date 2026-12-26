//! Delivering what [`SqlxOutboxPublisher`](crate::persistence::sqlx::SqlxOutboxPublisher) wrote: the read
//! side of `seiva_outbox` (ADR 0021).

use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::events::{dispatch, RelayPolicy, SubscriberRegistry};
use crate::messaging::CloudEvent;
use seiva_core::ports::{BoxError, PortResult, Scope, UnitOfWork};
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row as _};

use crate::persistence::sqlx::{with_current_tx, SqlxIdempotencyStore, SqlxUnitOfWork};

/// Dispatches the events of `seiva_outbox` to the subscribers of this process.
///
/// Each event is **one transaction**: the row is locked, every subscriber runs, and the
/// inbox claims, whatever the subscribers wrote through [`with_current_tx`] and the
/// delivered mark commit together or not at all. An effect in this database therefore
/// happens exactly once; an effect outside it, or in a transaction the subscriber opens
/// for itself, happens at least once.
///
/// Any number of replicas may run it: a row another replica holds is skipped, never
/// waited for. An event that fails is retried after the policy's backoff while later
/// events go on, so **delivery is not strictly ordered**; after
/// [`max_attempts`](RelayPolicy::max_attempts) it is set aside with its error until
/// [`replay_dead`](Self::replay_dead).
///
/// A subscriber runs in the trace of the request that published the event, when the service
/// has the feature `tracing-otlp` and the row has a trace context (ADR 0027).
///
/// The transaction stays open while a subscriber runs, so slow work (a transcode, a
/// call to another service) belongs in a job the subscriber enqueues.
///
/// ```ignore
/// let relay = SqlxOutboxRelay::new(pool, "shop-api", registry, RelayPolicy::default());
/// let config = WorkerConfig::new("outbox", Duration::from_millis(500)).drain_fast_at(1);
/// run_worker(config, shutdown, move || { let relay = relay.clone(); async move { relay.pass().await } }).await;
/// ```
#[derive(Clone)]
pub struct SqlxOutboxRelay {
    pool: PgPool,
    source: Arc<str>,
    registry: Arc<SubscriberRegistry>,
    policy: RelayPolicy,
}

/// An event set aside after its last attempt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeadEvent {
    /// The outbox row, for [`SqlxOutboxRelay::replay_dead`].
    pub id: i64,
    /// The event's topic.
    pub topic: String,
    /// How many times it was tried.
    pub attempts: i32,
    /// Why the last attempt failed.
    pub error: String,
}

impl SqlxOutboxRelay {
    /// `source` names this service in the envelope of every event it dispatches.
    #[must_use]
    pub fn new(
        pool: PgPool,
        source: impl Into<Arc<str>>,
        registry: SubscriberRegistry,
        policy: RelayPolicy,
    ) -> Self {
        Self {
            pool,
            source: source.into(),
            registry: Arc::new(registry),
            policy,
        }
    }

    /// One pass: tries up to `policy.batch` due events and returns how many it tried.
    /// `0` means nothing is due.
    ///
    /// A failing subscriber is not an error of the pass; it is recorded on the event.
    ///
    /// # Errors
    ///
    /// A database failure.
    pub async fn pass(&self) -> PortResult<u64> {
        let mut tried = 0;
        while tried < self.policy.batch as u64 && self.next().await? {
            tried += 1;
        }
        Ok(tried)
    }

    /// Tries the oldest due event; `false` when there is none.
    async fn next(&self) -> PortResult<bool> {
        // The row, kept outside the transaction: a failure must be recorded after the
        // rollback, which is the point of recording it.
        let taken: Mutex<Option<(i64, i32)>> = Mutex::new(None);
        let uow = SqlxUnitOfWork::new(self.pool.clone());
        let done = uow
            .transaction(Scope::Global, || async {
                let Some(row) = lock_next().await? else {
                    return Ok(());
                };
                let (id, attempts): (i64, i32) = (row.try_get("id")?, row.try_get("attempts")?);
                *taken.lock().expect("outbox slot poisoned") = Some((id, attempts));
                let topic: String = row.try_get("topic")?;
                let data = serde_json::from_slice(row.try_get("payload")?)
                    .map_err(|e| BoxError::from(format!("the payload is not JSON: {e}")))?;
                let mut event = CloudEvent::new(id.to_string(), &*self.source, topic, data);
                event.traceparent = trace_column(&row, "traceparent")?;
                event.tracestate = trace_column(&row, "tracestate")?;
                let inbox = SqlxIdempotencyStore::new(self.pool.clone());
                dispatch(&event, &self.registry, &inbox).await?;
                with_current_tx(move |tx| {
                    Box::pin(async move {
                        sqlx::query("UPDATE seiva_outbox SET forwarded_at = now() WHERE id = $1")
                            .bind(id)
                            .execute(&mut **tx)
                            .await?;
                        Ok(())
                    })
                })
                .await
            })
            .await;
        let taken = taken.into_inner().expect("outbox slot poisoned");
        match (done, taken) {
            (Ok(()), taken) => Ok(taken.is_some()),
            // Nothing was taken: the database itself failed.
            (Err(error), None) => Err(error),
            (Err(error), Some((id, attempts))) => {
                self.record_failure(id, attempts, &error).await?;
                Ok(true)
            }
        }
    }

    async fn record_failure(&self, id: i64, attempts: i32, error: &BoxError) -> PortResult<()> {
        let attempts = attempts.saturating_add(1);
        let dead = u32::try_from(attempts).unwrap_or(u32::MAX) >= self.policy.max_attempts;
        let wait = self.policy.backoff(u32::try_from(attempts).unwrap_or(1));
        if dead {
            tracing::error!(outbox_id = id, attempts, %error, "event set aside: no attempts left");
        } else {
            tracing::warn!(outbox_id = id, attempts, %error, "event failed; it will be retried");
        }
        sqlx::query(
            "UPDATE seiva_outbox SET attempts = $2, last_error = $3, \
             next_attempt_at = now() + make_interval(secs => $4), \
             dead_at = CASE WHEN $5 THEN now() END \
             WHERE id = $1 AND forwarded_at IS NULL",
        )
        .bind(id)
        .bind(attempts)
        .bind(error.to_string())
        .bind(wait.as_secs_f64())
        .bind(dead)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// The events set aside, oldest first, at most `limit`.
    ///
    /// # Errors
    ///
    /// A database failure.
    pub async fn dead(&self, limit: u32) -> PortResult<Vec<DeadEvent>> {
        let rows: Vec<(i64, String, i32, Option<String>)> = sqlx::query_as(
            "SELECT id, topic, attempts, last_error FROM seiva_outbox \
             WHERE dead_at IS NOT NULL ORDER BY id LIMIT $1",
        )
        .bind(i64::from(limit))
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|(id, topic, attempts, error)| DeadEvent {
                id,
                topic,
                attempts,
                error: error.unwrap_or_default(),
            })
            .collect())
    }

    /// Makes an event that was set aside due again, with a full budget of attempts.
    /// `false` when `id` is not such an event.
    ///
    /// # Errors
    ///
    /// A database failure.
    pub async fn replay_dead(&self, id: i64) -> PortResult<bool> {
        let done = sqlx::query(
            "UPDATE seiva_outbox SET dead_at = NULL, attempts = 0, next_attempt_at = NULL \
             WHERE id = $1 AND dead_at IS NOT NULL",
        )
        .bind(id)
        .execute(&self.pool)
        .await?;
        Ok(done.rows_affected() == 1)
    }

    /// Deletes the events delivered more than `age` ago. Run it from a scheduled job:
    /// nothing else empties the table.
    ///
    /// # Errors
    ///
    /// A database failure.
    pub async fn purge_delivered(&self, age: Duration) -> PortResult<u64> {
        let done = sqlx::query(
            "DELETE FROM seiva_outbox WHERE forwarded_at < now() - make_interval(secs => $1)",
        )
        .bind(age.as_secs_f64())
        .execute(&self.pool)
        .await?;
        Ok(done.rows_affected())
    }
}

/// A column of the trace context. A table made by an older version has none, and its events
/// are still delivered.
fn trace_column(row: &PgRow, name: &str) -> PortResult<Option<String>> {
    match row.try_get(name) {
        Err(sqlx::Error::ColumnNotFound(_)) => Ok(None),
        value => Ok(value?),
    }
}

/// Locks the oldest due event for the current transaction. Rows are marked one by one
/// instead of behind a cursor: a sequence hands out ids before their transactions
/// commit, so a cursor would step over an event that commits late.
async fn lock_next() -> PortResult<Option<PgRow>> {
    with_current_tx(|tx| {
        Box::pin(async move {
            // `*`, because a table made by an older version lacks the trace columns. Not
            // kept as a prepared statement: it would fail once a migration adds them.
            Ok(sqlx::query(
                "SELECT * FROM seiva_outbox \
                 WHERE forwarded_at IS NULL AND dead_at IS NULL \
                 AND (next_attempt_at IS NULL OR next_attempt_at <= now()) \
                 ORDER BY id LIMIT 1 FOR UPDATE SKIP LOCKED",
            )
            .persistent(false)
            .fetch_optional(&mut **tx)
            .await?)
        })
    })
    .await
}
