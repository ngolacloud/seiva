//! The sqlx adapter proper, gated behind the `sqlx` feature.

use super::network::{self, Relay};
use crate::ambient_tx::{
    boxed, current_scope as shared_current_scope, with_current_tx_mut, TxState,
};
use crate::observability::trace_context::inject_current;
use async_trait::async_trait;
use seiva_core::ports::{
    AuditEntry, AuditLog, AuditQuery, AuditSink, EventPublisher, IdempotencyOutcome,
    IdempotencyStore, PortResult, Scope, UnitOfWork,
};
use sqlx::postgres::{PgConnectOptions, PgConnection, PgPool, PgPoolOptions, PgSslMode};
use sqlx::{Executor as _, Postgres, Row as _, Transaction};
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

tokio::task_local! {
    /// The current unit of work's transaction + scope (the shared [`TxState`] seam).
    /// Bound only inside [`SqlxUnitOfWork::transaction`]; read by [`with_current_tx`]
    /// / [`current_scope`]. A `static` cannot be generic, so each adapter declares its
    /// own key over its concrete handle type.
    static CURRENT: Arc<TxState<Transaction<'static, Postgres>>>;
    /// What else is known of that transaction.
    static OPEN: Arc<Open>;
    /// The address of the [`TxState`] that a [`with_current_tx`] around this code holds.
    static HELD: usize;
}

/// The transaction of the task, beside its handle.
struct Open {
    /// The pool it was opened from.
    #[cfg(any(feature = "orm", feature = "jobs"))]
    pool: PgPool,
    /// Whether a statement of `seiva::orm` failed in it. PostgreSQL then refuses every other
    /// statement, and answers a `COMMIT` by rolling back without an error.
    aborted: AtomicBool,
    /// Whether it was handed out by [`with_current_tx`]. What was run on it there, and how it
    /// ended, is known only to the server.
    lent: AtomicBool,
}

/// What can go wrong with a transaction, apart from its body.
#[derive(Debug, thiserror::Error)]
pub(crate) enum Fault {
    #[error(transparent)]
    Sqlx(#[from] sqlx::Error),
    #[error("the transaction is gone: a nested one was dropped before it ended")]
    Lost,
    #[error("the transaction was rolled back: a statement in it failed and its error was ignored")]
    Aborted,
    #[error(transparent)]
    Unknown(CommitOutcomeUnknown),
}

/// The connection was lost while the transaction was being committed, so the data may have been
/// kept or not. Every other failure of a [`SqlxUnitOfWork`] means that nothing was kept.
///
/// Repeat the work only if doing it twice is harmless, or after looking at what is there. To
/// find it in the error of a unit of work: `error.downcast_ref::<CommitOutcomeUnknown>()`.
#[derive(Debug, thiserror::Error)]
#[error("the connection was lost during the commit; it is not known whether the data was kept")]
pub struct CommitOutcomeUnknown(#[source] sqlx::Error);

/// What a failed `COMMIT` means.
fn commit_fault(error: sqlx::Error) -> Fault {
    let refused = match &error {
        // Class 57 is the server going away, in the middle of the commit too.
        sqlx::Error::Database(e) => !e.code().is_some_and(|code| code.starts_with("57P")),
        _ => false,
    };
    if refused {
        Fault::Sqlx(error)
    } else {
        Fault::Unknown(CommitOutcomeUnknown(error))
    }
}

/// Runs `work` with `tx` as the ambient transaction, then commits on `Ok` and rolls back on
/// `Err`. The error of `work` comes back unchanged: a rollback that fails does not mask it.
async fn run<T, E, Fut>(
    #[cfg_attr(not(any(feature = "orm", feature = "jobs")), allow(unused_variables))] pool: &PgPool,
    tx: Transaction<'static, Postgres>,
    scope: Option<Scope>,
    work: impl FnOnce() -> Fut,
    fault: impl Fn(Fault) -> E,
) -> Result<T, E>
where
    Fut: Future<Output = Result<T, E>>,
{
    let state = TxState::with_scope(tx, scope);
    let open = Arc::new(Open {
        #[cfg(any(feature = "orm", feature = "jobs"))]
        pool: pool.clone(),
        aborted: AtomicBool::new(false),
        lent: AtomicBool::new(false),
    });
    let bound = OPEN.scope(Arc::clone(&open), async { work().await });
    let result = CURRENT.scope(Arc::clone(&state), bound).await;
    // Taken back whatever the outcome. It is missing when a nested transaction was dropped
    // halfway, and that drop has rolled it back already.
    let tx = state.take().await;
    let value = result?;
    let mut tx = tx.ok_or_else(|| fault(Fault::Lost))?;
    if open.aborted.load(Ordering::Relaxed) {
        return Err(fault(Fault::Aborted));
    }
    if open.lent.load(Ordering::Relaxed) {
        refuse_aborted(&mut tx).await.map_err(&fault)?;
    }
    tx.commit().await.map_err(|e| fault(commit_fault(e)))?;
    Ok(value)
}

/// Asks the server whether `tx` can still be committed. In an aborted transaction it refuses
/// any statement, while the `COMMIT` itself would roll back and report success. sqlx does not
/// expose the state it reads after each statement, so this costs a round trip.
async fn refuse_aborted(tx: &mut Transaction<'static, Postgres>) -> Result<(), Fault> {
    /// `in_failed_sql_transaction`.
    const ABORTED: &str = "25P02";
    match tx.execute("SELECT").await {
        Ok(_) => Ok(()),
        Err(sqlx::Error::Database(e)) if e.code().as_deref() == Some(ABORTED) => {
            Err(Fault::Aborted)
        }
        Err(e) => Err(e.into()),
    }
}

/// Whether the task is in a transaction of `pool`.
#[cfg(any(feature = "orm", feature = "jobs"))]
pub(crate) fn in_transaction_of(pool: &PgPool) -> bool {
    // Two clones of one pool share the options they were built with.
    OPEN.try_with(|open| std::ptr::eq(open.pool.options(), pool.options()))
        .unwrap_or(false)
}

/// The ambient transaction, as `seiva::orm` uses it.
#[cfg(feature = "orm")]
pub(crate) mod ambient {
    pub(crate) use super::in_transaction_of as is_of;
    use super::{run, Arc, AtomicBool, Fault, Future, Open, Ordering, Pin, TxState};
    use super::{PgPool, Postgres, Scope, Transaction, CURRENT, OPEN};
    use crate::orm::{Error, Result};
    use sqlx::Executor as _;

    type Tx = Transaction<'static, Postgres>;

    impl From<Fault> for Error {
        fn from(fault: Fault) -> Self {
            match fault {
                Fault::Sqlx(e) => e.into(),
                Fault::Lost => Error::TransactionLost,
                Fault::Aborted => Error::TransactionAborted,
                Fault::Unknown(e) => Error::CommitUnknown(e.0.to_string()),
            }
        }
    }

    pub(crate) fn is_open() -> bool {
        CURRENT.try_with(|_| ()).is_ok()
    }

    /// Runs one statement in the open transaction.
    pub(crate) async fn with_tx<R>(
        statement: impl for<'c> FnOnce(
            &'c mut Tx,
        ) -> Pin<
            Box<dyn Future<Output = std::result::Result<R, sqlx::Error>> + Send + 'c>,
        >,
    ) -> Result<R> {
        let state = CURRENT.with(Arc::clone);
        let mut handle = state.handle().await;
        let tx = handle.as_mut().ok_or(Error::TransactionLost)?;
        let outcome = statement(tx).await;
        if matches!(outcome, Err(sqlx::Error::Database(_))) {
            OPEN.with(|open| open.aborted.store(true, Ordering::Relaxed));
        }
        Ok(outcome?)
    }

    /// Runs `body` in `tx`, opened from `pool`.
    pub(crate) async fn outermost<T, Fut>(
        pool: &PgPool,
        tx: Tx,
        scope: Option<Scope>,
        body: impl FnOnce() -> Fut,
    ) -> Result<T>
    where
        Fut: Future<Output = Result<T>>,
    {
        run(pool, tx, scope, body, Error::from).await
    }

    /// Runs `body` in a savepoint of the open transaction.
    ///
    /// The handle leaves the outer transaction while `body` runs, and its lock is held. So a
    /// sibling future waits, and a future dropped halfway leaves nothing behind to commit.
    pub(crate) async fn nested<T, Fut>(body: impl FnOnce() -> Fut) -> Result<T>
    where
        Fut: Future<Output = Result<T>>,
    {
        let outer = CURRENT.with(Arc::clone);
        let mut slot = outer.handle().await;
        let mut tx = slot.take().ok_or(Error::TransactionLost)?;
        if let Err(e) = tx.execute("SAVEPOINT seiva_orm").await {
            *slot = Some(tx);
            OPEN.with(|open| open.aborted.store(true, Ordering::Relaxed));
            return Err(e.into());
        }

        let inner = TxState::with_scope(tx, outer.scope());
        let open = Arc::new(Open {
            pool: OPEN.with(|open| open.pool.clone()),
            aborted: AtomicBool::new(false),
            lent: AtomicBool::new(false),
        });
        let bound = OPEN.scope(Arc::clone(&open), async { body().await });
        let mut outcome = CURRENT.scope(Arc::clone(&inner), bound).await;
        let mut tx = inner.take().await.ok_or(Error::TransactionLost)?;
        if outcome.is_ok() && open.aborted.load(Ordering::Relaxed) {
            outcome = Err(Error::TransactionAborted);
        }
        // The name can repeat: PostgreSQL takes the latest, which is this one. If the end of
        // the savepoint fails, the handle does not go back and nothing can be committed.
        tx.execute(if outcome.is_ok() {
            "RELEASE SAVEPOINT seiva_orm"
        } else {
            "ROLLBACK TO SAVEPOINT seiva_orm; RELEASE SAVEPOINT seiva_orm"
        })
        .await?;
        *slot = Some(tx);
        outcome
    }
}

/// The sqlx connection configuration a composition root hands the adapter.
#[derive(Debug, Clone)]
pub struct SqlxConfig {
    /// The Postgres connection URL (e.g.
    /// `postgres://user@host/db` or `postgres:///db?host=/var/run/postgresql`).
    pub dsn: String,
    /// Maximum pooled connections.
    pub pool_max: u32,
}

/// How long a pool waits, for [`connect_with`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct PoolLimits {
    /// How long a caller waits for a connection. 30 seconds by default, as in sqlx.
    pub acquire_timeout: Duration,
    /// For how long the network may be silent before a connection is closed and its statement
    /// ends in an error. `None`, the default, waits for as long as the operating system does,
    /// which may be for ever.
    ///
    /// It is about the network only: a slow statement on a server that is reachable is not cut.
    /// At least 4 seconds. The connections then pass through a relay inside this process, which
    /// costs two more copies of each message. Outside Linux, a statement that was still being
    /// sent when the network went away waits for the system's own limit.
    pub network_timeout: Option<Duration>,
}

impl Default for PoolLimits {
    fn default() -> Self {
        Self {
            acquire_timeout: Duration::from_secs(30),
            network_timeout: None,
        }
    }
}

impl PoolLimits {
    /// Sets [`acquire_timeout`](Self::acquire_timeout).
    #[must_use]
    pub fn acquire_timeout(mut self, timeout: Duration) -> Self {
        self.acquire_timeout = timeout;
        self
    }

    /// Sets [`network_timeout`](Self::network_timeout).
    #[must_use]
    pub fn network_timeout(mut self, timeout: Duration) -> Self {
        self.network_timeout = Some(timeout);
        self
    }
}

/// Builds a Postgres connection [`PgPool`] from `config`. The pool is the handle a
/// [`SqlxUnitOfWork`] / [`SqlxAuditSink`] / [`SqlxIdempotencyStore`] is built from.
///
/// sqlx uses TLS only with the feature `sqlx-tls`, and with `sslmode=prefer`, its default, it
/// connects in clear text without it. That is logged as a warning when the server is remote.
///
/// See [`connect_with`], which this calls with the default [`PoolLimits`].
pub async fn connect(config: &SqlxConfig) -> Result<PgPool, sqlx::Error> {
    connect_with(config, PoolLimits::default()).await
}

/// Builds a pool as [`connect`] does, with these `limits`.
///
/// Once the pool has had a connection that accepts writes, one that accepts only reads is
/// closed instead of handed out again. That is what an old primary is after a switchover. A
/// pool on a read replica never has the first, and keeps its connections.
pub async fn connect_with(config: &SqlxConfig, limits: PoolLimits) -> Result<PgPool, sqlx::Error> {
    let options: PgConnectOptions = config.dsn.parse()?;
    let remote_host = may_be_in_clear(&options).then(|| options.get_host().to_owned());
    let (relay, options) = match limits.network_timeout {
        Some(silence) => Relay::bind(options, silence, limits.acquire_timeout).await?,
        None => (None, options),
    };
    let writes = Arc::new(AtomicBool::new(false));
    let opened = Arc::clone(&writes);
    let pool = PgPoolOptions::new()
        .max_connections(config.pool_max)
        .acquire_timeout(limits.acquire_timeout)
        // The question below finds a dead connection as well, for the same round trip.
        .test_before_acquire(false)
        .after_connect(move |connection, _| {
            let writes = Arc::clone(&opened);
            Box::pin(async move {
                if accepts_writes(connection).await? {
                    writes.store(true, Ordering::Relaxed);
                }
                Ok(())
            })
        })
        .before_acquire(move |connection, _| {
            let writes = Arc::clone(&writes);
            Box::pin(async move {
                Ok(accepts_writes(connection).await? || !writes.load(Ordering::Relaxed))
            })
        })
        .connect_lazy_with(options);
    if let Some(relay) = relay {
        tokio::spawn(relay.run(pool.close_event()));
    }
    // Fails here, and not at the first use, when the server cannot be reached.
    let mut connection = pool.acquire().await?;
    if let Some(host) = remote_host {
        let ssl = "SELECT ssl FROM pg_stat_ssl WHERE pid = pg_backend_pid()";
        // Something else than PostgreSQL may not have the view, and then nothing is known.
        let ssl = connection.fetch_one(sqlx::raw_sql(ssl)).await;
        if matches!(ssl.and_then(|row| row.try_get::<bool, _>(0)), Ok(false)) {
            tracing::warn!(
                %host,
                "the connection to PostgreSQL is not encrypted: turn on the feature `sqlx-tls` \
                 and use sslmode=verify-full, or say sslmode=disable if this is on purpose"
            );
        }
    }
    drop(connection);
    Ok(pool)
}

/// Whether sqlx may use clear text over a network without anybody having asked for it.
fn may_be_in_clear(options: &PgConnectOptions) -> bool {
    let host = network::address(options);
    let local = options.get_socket().is_some()
        || options.get_host().starts_with('/')
        || host == "localhost"
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback());
    !local && matches!(options.get_ssl_mode(), PgSslMode::Prefer | PgSslMode::Allow)
}

/// Whether a transaction opened now could write: not on a standby, nor where
/// `default_transaction_read_only` is on.
async fn accepts_writes(connection: &mut PgConnection) -> Result<bool, sqlx::Error> {
    // The simple protocol: one round trip, and no prepared statement for a pooler to lose.
    let row = connection
        .fetch_one(sqlx::raw_sql("SHOW transaction_read_only"))
        .await?;
    Ok(row.try_get::<String, _>(0)? == "off")
}

/// Runs `f` with the current unit of work's live `sqlx` transaction (SG1), the
/// **read/write seam a module's repository uses**.
///
/// The scope-based [`UnitOfWork`] passes no handle to the body, so a repository
/// calls this to reach the transaction the surrounding [`SqlxUnitOfWork::transaction`]
/// opened. Every statement run on the `&mut Transaction` joins that transaction and
/// commits or rolls back with it. Errors if called outside one (the task-local is
/// unbound).
///
/// The closure returns a **boxed** future whose lifetime is tied to the borrowed
/// `&mut Transaction` (the `for<'c>` bound) — that higher-ranked lifetime is what
/// lets the body `.await` while holding the transaction reference:
///
/// ```ignore
/// seiva::persistence::sqlx::with_current_tx(|tx| Box::pin(async move {
///     sqlx::query("INSERT INTO notes (id, title) VALUES ($1, $2)")
///         .bind(id).bind(title)
///         .execute(&mut **tx)
///         .await
///         .map(|_| ())
///         .map_err(Into::into)
/// })).await
/// ```
///
/// A statement that fails aborts the whole transaction, even if its error is ignored: the
/// unit of work then ends in an error, because nothing was kept. To go on after a failure
/// that is expected, run the statement in a savepoint: `sqlx::Acquire::begin(&mut **tx)`.
///
/// # Errors
///
/// The error of `f`; or one of its own when there is no unit of work, or when this is called
/// inside the closure of another `with_current_tx`, which has the transaction. A job is
/// enqueued through here too, so enqueue it after the closure and not in it.
pub async fn with_current_tx<F, T>(f: F) -> PortResult<T>
where
    F: for<'c> FnOnce(
        &'c mut Transaction<'static, Postgres>,
    ) -> Pin<Box<dyn Future<Output = PortResult<T>> + Send + 'c>>,
{
    let _ = OPEN.try_with(|open| open.lent.store(true, Ordering::Relaxed));
    let current = CURRENT
        .try_with(|state| Arc::as_ptr(state) as usize)
        .unwrap_or_default();
    // It would wait for ever for the transaction that its own caller has.
    if HELD.try_with(|held| *held == current).unwrap_or(false) {
        return Err(
            "the transaction is in use by the `with_current_tx` around this call; \
                    call it after that closure"
                .into(),
        );
    }
    HELD.scope(current, with_current_tx_mut(&CURRENT, "sqlx", f))
        .await
}

/// The [`Scope`] the current unit of work was opened for, or `None` outside a
/// transaction. A tenant-aware repository reads it to constrain its own SQL (the
/// sqlx adapter does not auto-filter — the query is the user's).
#[must_use]
pub fn current_scope() -> Option<Scope> {
    shared_current_scope(&CURRENT)
}

/// The sqlx-backed [`UnitOfWork`]: the scope-based port mapped onto
/// `pool.begin()` / `commit` / `rollback`.
///
/// `transaction` opens a transaction, binds it (with the per-call [`Scope`]) into
/// a task-local, runs the body, and **commits when the body returns
/// `Ok` and rolls back when it returns `Err`**. The body's original (typed)
/// boundary error is returned unchanged — a rollback failure does not mask it — so
/// a status-bearing error survives to the HTTP edge.
///
/// `Ok` means that the data was kept. When the body returns `Ok` after a statement failed
/// and its error was ignored, PostgreSQL has rolled everything back, and `transaction`
/// answers with an error.
pub struct SqlxUnitOfWork {
    pool: PgPool,
}

impl SqlxUnitOfWork {
    /// Wraps a [`connect`]-built pool as a unit of work.
    #[must_use]
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

impl UnitOfWork for SqlxUnitOfWork {
    fn transaction<'a, T, F, Fut>(
        &'a self,
        scope: Scope,
        work: F,
    ) -> Pin<Box<dyn Future<Output = PortResult<T>> + Send + 'a>>
    where
        F: FnOnce() -> Fut + Send + 'a,
        Fut: Future<Output = PortResult<T>> + Send + 'a,
        T: Send + 'a,
    {
        let pool = self.pool.clone();
        Box::pin(async move {
            let tx = pool.begin().await.map_err(boxed)?;
            run(&pool, tx, Some(scope), work, |fault| match fault {
                Fault::Sqlx(e) => boxed(e),
                Fault::Unknown(e) => boxed(e),
                other => boxed(other),
            })
            .await
        })
    }
}

/// The DDL for the sqlx transactional outbox (`seiva_outbox`), re-exported so a
/// composition root (or an `sqlx migrate` script) can create it. `IF NOT EXISTS`,
/// so running it twice is a no-op.
#[must_use]
pub fn outbox_migrations() -> Vec<String> {
    [
        "CREATE TABLE IF NOT EXISTS seiva_outbox (\
           id bigserial PRIMARY KEY, \
           topic text NOT NULL, \
           payload bytea NOT NULL, \
           occurred_at timestamptz NOT NULL DEFAULT now(), \
           forwarded_at timestamptz)",
        // Added with the relay: a table created before it gets them here.
        "ALTER TABLE seiva_outbox \
           ADD COLUMN IF NOT EXISTS attempts integer NOT NULL DEFAULT 0, \
           ADD COLUMN IF NOT EXISTS next_attempt_at timestamptz, \
           ADD COLUMN IF NOT EXISTS last_error text, \
           ADD COLUMN IF NOT EXISTS dead_at timestamptz",
        // The W3C trace context of the request that published the event (ADR 0027).
        "ALTER TABLE seiva_outbox \
           ADD COLUMN IF NOT EXISTS traceparent text, \
           ADD COLUMN IF NOT EXISTS tracestate text",
        "CREATE INDEX IF NOT EXISTS seiva_outbox_due ON seiva_outbox (id) \
           WHERE forwarded_at IS NULL AND dead_at IS NULL",
    ]
    .map(str::to_owned)
    .to_vec()
}

/// The sqlx-backed [`EventPublisher`]: writes the event to the `seiva_outbox` table
/// **in the current transaction** (the transactional-outbox pattern). Paired with
/// [`SqlxUnitOfWork`], the event and the business change commit together or not at
/// all. It must be called inside a [`UnitOfWork::transaction`] (it reaches the
/// ambient transaction via [`with_current_tx`]);
/// [`SqlxOutboxRelay`](crate::persistence::sqlx::SqlxOutboxRelay) delivers the rows afterwards, and
/// without one running they stay in the table. The payload is the opaque bytes the application
/// emitted (the interface owns the envelope format).
///
/// With the feature `tracing-otlp`, the row also keeps the trace context of the current span,
/// and the relay continues that trace (ADR 0027). On a table that has no columns for it yet,
/// the event is written without the context: run [`outbox_migrations`] again.
pub struct SqlxOutboxPublisher;

/// Whether `seiva_outbox` has the columns of the trace context. A table made by an older
/// version does not, and an `INSERT` that names them would abort the caller's transaction.
const OUTBOX_KEEPS_TRACES: &str = "SELECT count(*) = 2 FROM pg_attribute \
    WHERE attrelid = to_regclass('seiva_outbox') \
    AND attname IN ('traceparent', 'tracestate') AND NOT attisdropped";

#[async_trait]
impl EventPublisher for SqlxOutboxPublisher {
    async fn publish(&self, topic: &str, payload: &[u8]) -> PortResult<()> {
        // Own the inputs so the boxed future borrows only `tx` (the `for<'c>` bound
        // on `with_current_tx` demands the future hold no other external borrow).
        let topic = topic.to_owned();
        let payload = payload.to_vec();
        let trace = inject_current();
        with_current_tx(move |tx| {
            Box::pin(async move {
                // Empty without `tracing-otlp`, so an untraced event costs no extra query.
                if !trace.is_empty() {
                    let keeps: bool = sqlx::query_scalar(OUTBOX_KEEPS_TRACES)
                        .fetch_one(&mut **tx)
                        .await
                        .map_err(boxed)?;
                    if keeps {
                        return sqlx::query(
                            "INSERT INTO seiva_outbox (topic, payload, traceparent, tracestate) \
                             VALUES ($1, $2, $3, $4)",
                        )
                        .bind(topic)
                        .bind(payload)
                        .bind(trace.traceparent)
                        .bind(trace.tracestate)
                        .execute(&mut **tx)
                        .await
                        .map(|_| ())
                        .map_err(boxed);
                    }
                    static WARNED: std::sync::Once = std::sync::Once::new();
                    WARNED.call_once(|| {
                        tracing::warn!(
                            "seiva_outbox has no `traceparent` column, so traces stop at the \
                             outbox: run outbox_migrations() again"
                        );
                    });
                }
                sqlx::query("INSERT INTO seiva_outbox (topic, payload) VALUES ($1, $2)")
                    .bind(topic)
                    .bind(payload)
                    .execute(&mut **tx)
                    .await
                    .map(|_| ())
                    .map_err(boxed)
            })
        })
        .await
    }
}

/// The DDL for the sqlx idempotency table (`seiva_idempotency`, ADR 0011).
/// `IF NOT EXISTS`, so running it twice is a no-op.
#[must_use]
pub fn idempotency_migrations() -> Vec<String> {
    vec!["CREATE TABLE IF NOT EXISTS seiva_idempotency (\
           key text PRIMARY KEY, \
           fingerprint text NOT NULL, \
           response bytea, \
           created_at timestamptz NOT NULL DEFAULT now(), \
           expires_at timestamptz NOT NULL)"
        .to_owned()]
}

/// The sqlx-backed [`IdempotencyStore`] (ADR 0011): the durable, cross-replica
/// guarantee over `seiva_idempotency`. The claim is an atomic
/// `INSERT … ON CONFLICT (key) DO NOTHING` — a database CAS, not an in-memory lock
/// — so two replicas racing one key resolve to exactly one
/// [`Fresh`](IdempotencyOutcome::Fresh).
///
/// Call `begin`/`finish` **inside** a [`SqlxUnitOfWork::transaction`]: the
/// reservation then commits in the same transaction as the domain mutation and the
/// outbox write, so a committed key always has its effect and a rollback un-claims
/// it. `purge_expired` runs on its own pooled connection (a scheduled worker, not
/// a request transaction).
pub struct SqlxIdempotencyStore {
    pool: PgPool,
}

impl SqlxIdempotencyStore {
    /// Wraps a [`connect`]-built pool as an idempotency store.
    #[must_use]
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

#[async_trait]
impl IdempotencyStore for SqlxIdempotencyStore {
    async fn begin(
        &self,
        scoped_key: &str,
        fingerprint: &str,
        ttl: Duration,
    ) -> PortResult<IdempotencyOutcome> {
        // Seconds as f64 for `make_interval(secs => …)`; saturates for an
        // absurdly long ttl, which only makes the record live longer.
        let ttl_secs = ttl.as_secs_f64();
        let scoped_key = scoped_key.to_owned();
        let fingerprint = fingerprint.to_owned();
        with_current_tx(move |tx| {
            Box::pin(async move {
                // Atomic claim: only the first inserter affects a row.
                let claimed = sqlx::query(
                    "INSERT INTO seiva_idempotency (key, fingerprint, expires_at) \
                     VALUES ($1, $2, now() + make_interval(secs => $3)) \
                     ON CONFLICT (key) DO NOTHING",
                )
                .bind(scoped_key.as_str())
                .bind(fingerprint.as_str())
                .bind(ttl_secs)
                .execute(&mut **tx)
                .await
                .map_err(boxed)?;
                if claimed.rows_affected() == 1 {
                    return Ok(IdempotencyOutcome::Fresh);
                }
                // The key already exists: inspect it. A different fingerprint is a
                // Mismatch; a null response is still InProgress; otherwise Replay.
                let (stored_fp, response): (String, Option<Vec<u8>>) = sqlx::query_as(
                    "SELECT fingerprint, response FROM seiva_idempotency WHERE key = $1",
                )
                .bind(scoped_key.as_str())
                .fetch_one(&mut **tx)
                .await
                .map_err(boxed)?;
                if stored_fp != fingerprint {
                    return Ok(IdempotencyOutcome::Mismatch);
                }
                Ok(match response {
                    Some(bytes) => IdempotencyOutcome::Replay(bytes),
                    None => IdempotencyOutcome::InProgress,
                })
            })
        })
        .await
    }

    async fn finish(&self, scoped_key: &str, response: &[u8]) -> PortResult<()> {
        let scoped_key = scoped_key.to_owned();
        let response = response.to_vec();
        with_current_tx(move |tx| {
            Box::pin(async move {
                sqlx::query("UPDATE seiva_idempotency SET response = $2 WHERE key = $1")
                    .bind(scoped_key)
                    .bind(response)
                    .execute(&mut **tx)
                    .await
                    .map(|_| ())
                    .map_err(boxed)
            })
        })
        .await
    }

    async fn abort(&self, scoped_key: &str) -> PortResult<()> {
        // Release only an in-flight claim (null response); a finished record is a
        // real Replay and must survive.
        let scoped_key = scoped_key.to_owned();
        with_current_tx(move |tx| {
            Box::pin(async move {
                sqlx::query("DELETE FROM seiva_idempotency WHERE key = $1 AND response IS NULL")
                    .bind(scoped_key)
                    .execute(&mut **tx)
                    .await
                    .map(|_| ())
                    .map_err(boxed)
            })
        })
        .await
    }

    async fn purge_expired(&self) -> PortResult<u64> {
        let result = sqlx::query("DELETE FROM seiva_idempotency WHERE expires_at < now()")
            .execute(&self.pool)
            .await
            .map_err(boxed)?;
        Ok(result.rows_affected())
    }
}

/// The DDL for the sqlx audit table (`seiva_audit`, ADR 0013). `IF NOT EXISTS`.
#[must_use]
pub fn audit_migrations() -> Vec<String> {
    vec!["CREATE TABLE IF NOT EXISTS seiva_audit (\
           id bigserial PRIMARY KEY, \
           at timestamptz NOT NULL DEFAULT now(), \
           actor text NOT NULL, \
           tenant text, \
           operation text NOT NULL, \
           object text, \
           outcome text NOT NULL, \
           request_id text, \
           details jsonb NOT NULL DEFAULT '{}')"
        .to_owned()]
}

/// The sqlx-backed [`AuditSink`] (ADR 0013): appends each entry to `seiva_audit`.
///
/// Audit does **not** join the request's transaction — it
/// records on its own pooled connection (the audit middleware runs above any
/// transaction and must capture denied mutations too). Entries arrive already
/// redacted.
pub struct SqlxAuditSink {
    pool: PgPool,
}

impl SqlxAuditSink {
    /// Wraps a [`connect`]-built pool as an audit sink.
    #[must_use]
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

#[async_trait]
impl AuditSink for SqlxAuditSink {
    async fn record(&self, entry: &AuditEntry) -> PortResult<()> {
        let details = serde_json::Value::Object(
            entry
                .details
                .iter()
                .cloned()
                .map(|(k, v)| (k, serde_json::Value::String(v)))
                .collect(),
        );
        sqlx::query(
            "INSERT INTO seiva_audit \
             (actor, tenant, operation, object, outcome, request_id, details) \
             VALUES ($1, $2, $3, $4, $5, $6, $7)",
        )
        .bind(&entry.actor)
        .bind(&entry.tenant)
        .bind(&entry.operation)
        .bind(&entry.object)
        .bind(&entry.outcome)
        .bind(&entry.request_id)
        .bind(sqlx::types::Json(details))
        .execute(&self.pool)
        .await
        .map(|_| ())
        .map_err(boxed)
    }
}

/// The sqlx-backed [`AuditLog`] (ADR 0013): the **read** twin of [`SqlxAuditSink`],
/// returning the persisted `seiva_audit` entries matching an [`AuditQuery`],
/// **newest first** and **bounded** by the query's
/// [`effective_limit`](AuditQuery::effective_limit).
///
/// Like the sink it reads on its own pooled connection (the admin read path runs
/// above any request transaction). The filters are AND-combined and **bound** as
/// parameters — never interpolated — so `actor`/`tenant`/`object`/`outcome` match
/// exactly (an unset or empty filter matches anything, exactly as
/// [`AuditQuery::matches`] defines it). Ordering is by the `bigserial` primary key
/// descending, so "newest first" is the insertion order the sink produced, and the
/// `LIMIT` is the bounded effective limit, so a history view can never ask for an
/// unbounded page.
pub struct SqlxAuditLog {
    pool: PgPool,
}

impl SqlxAuditLog {
    /// Wraps a [`connect`]-built pool as an audit log reader.
    #[must_use]
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

#[async_trait]
impl AuditLog for SqlxAuditLog {
    async fn query(&self, query: &AuditQuery) -> PortResult<Vec<AuditEntry>> {
        use sqlx::Row;

        // Build the WHERE clause from only the *set* filters (a `None` or empty
        // filter matches anything — the same rule `AuditQuery::matches` applies),
        // binding each as a parameter so a value can never be interpolated into SQL.
        let mut conditions: Vec<String> = Vec::new();
        let mut binds: Vec<String> = Vec::new();
        let mut push = |column: &str, filter: &Option<String>| {
            if let Some(wanted) = filter.as_deref().filter(|s| !s.is_empty()) {
                binds.push(wanted.to_owned());
                conditions.push(format!("{column} = ${}", binds.len()));
            }
        };
        push("actor", &query.actor);
        push("tenant", &query.tenant);
        push("object", &query.object);
        push("outcome", &query.outcome);

        let where_clause = if conditions.is_empty() {
            String::new()
        } else {
            format!(" WHERE {}", conditions.join(" AND "))
        };
        // The limit is server-controlled and bounded; bind it too (as i64) rather
        // than interpolate, keeping the whole statement parameterized.
        let limit = i64::from(query.effective_limit());
        let sql = format!(
            "SELECT actor, tenant, operation, object, outcome, request_id, details \
             FROM seiva_audit{where_clause} ORDER BY id DESC LIMIT ${}",
            binds.len() + 1
        );

        // Only framework-owned column names and `$n` placeholders are interpolated
        // (every filter VALUE is bound above); `AssertSqlSafe` is sqlx 0.9's opt-in
        // for a non-`'static` query string.
        let mut q = sqlx::query(sqlx::AssertSqlSafe(sql));
        for bind in binds {
            q = q.bind(bind);
        }
        q = q.bind(limit);
        let rows = q.fetch_all(&self.pool).await.map_err(boxed)?;

        let mut entries = Vec::with_capacity(rows.len());
        for row in rows {
            let actor: String = row.try_get("actor").map_err(boxed)?;
            let tenant: Option<String> = row.try_get("tenant").map_err(boxed)?;
            let operation: String = row.try_get("operation").map_err(boxed)?;
            let object: Option<String> = row.try_get("object").map_err(boxed)?;
            let outcome: String = row.try_get("outcome").map_err(boxed)?;
            let request_id: Option<String> = row.try_get("request_id").map_err(boxed)?;
            let details: serde_json::Value = row.try_get("details").map_err(boxed)?;

            // Reconstruct through the builder, never a literal (`AuditEntry` is
            // `#[non_exhaustive]`). `details` comes back as the redacted JSON object
            // the sink stored; rehydrate it as the `(name, value)` detail pairs.
            let mut entry = AuditEntry::new(actor, operation, outcome)
                .in_tenant(tenant)
                .on_object(object)
                .with_request_id(request_id);
            if let serde_json::Value::Object(map) = details {
                for (name, value) in map {
                    let value = match value {
                        serde_json::Value::String(s) => s,
                        other => other.to_string(),
                    };
                    entry = entry.with_detail(name, value);
                }
            }
            entries.push(entry);
        }
        Ok(entries)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // The DDL helpers are non-empty and idempotent-looking (offline sanity).
    #[test]
    fn migrations_are_present_and_idempotent() {
        for stmt in outbox_migrations()
            .iter()
            .chain(&idempotency_migrations())
            .chain(&audit_migrations())
        {
            assert!(
                stmt.contains("IF NOT EXISTS"),
                "DDL must be idempotent: {stmt}"
            );
        }
    }

    // The ports fail cleanly when driven with no ambient transaction, rather than
    // panicking — the task-local is simply unbound here.
    #[tokio::test]
    async fn ports_require_an_ambient_transaction() {
        assert!(current_scope().is_none());
        let published = SqlxOutboxPublisher.publish("t", b"x").await;
        assert!(
            published.is_err(),
            "publish outside a transaction must error"
        );
        let claimed =
            with_current_tx(|_tx| Box::pin(async { Ok::<(), seiva_core::ports::BoxError>(()) }))
                .await;
        assert!(
            claimed.is_err(),
            "with_current_tx outside a transaction must error"
        );
    }

    #[test]
    fn clear_text_is_a_surprise_only_when_remote_and_not_asked_for() {
        for (dsn, surprise) in [
            ("postgres://u@db.example.com/x", true),
            ("postgres://u@10.0.0.7/x", true),
            ("postgres://u@db/x?sslmode=allow", true),
            ("postgres://u@localhost/x?hostaddr=10.0.0.7", true),
            ("postgres://u@db/x?host=fe80::1%25en0", true),
            ("postgres://u@db/x?host=db:5433", true),
            // Asked for, or never in clear text.
            ("postgres://u@db/x?sslmode=disable", false),
            ("postgres://u@db/x?sslmode=require", false),
            ("postgres://u@db/x?sslmode=verify-full", false),
            // No network.
            ("postgres://u@localhost/x", false),
            ("postgres://u@127.0.0.1/x", false),
            ("postgres://u@[::1]/x", false),
            ("postgres://u@db/x?hostaddr=127.0.0.1", false),
            ("postgres:///x?host=/var/run/postgresql", false),
        ] {
            assert_eq!(may_be_in_clear(&dsn.parse().unwrap()), surprise, "{dsn}");
        }
    }
}
