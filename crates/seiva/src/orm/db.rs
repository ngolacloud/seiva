//! Where a statement runs, and in which transaction.
//!
//! # Which connection
//!
//! `Author::objects()` takes no connection, as in Django. A statement looks for one in
//! this order:
//!
//! 1. the open transaction of the task: the one [`SqlxUnitOfWork`] or [`atomic`] opened;
//! 2. the [`Database`] of the enclosing [`Database::scope`];
//! 3. the one [`Database::install`] left as the default of the process.
//!
//! With none of the three it fails with [`Error::NoDatabase`].
//!
//! # Concurrency
//!
//! Outside a transaction every statement takes a connection of its own from the pool, so
//! `tokio::join!` over several queries runs them at the same time, up to the size of the
//! pool. Inside one there is one connection, and the statements take turns.
//!
//! A nested [`atomic`] keeps the connection to itself until it ends. Another future of the
//! same transaction waits, so its writes never land inside a savepoint that is not its own
//! and disappear when that one rolls back.
//!
//! Task-locals do not cross `tokio::spawn`: a spawned task is outside the transaction and
//! outside the scope.
//!
//! [`SqlxUnitOfWork`]: crate::persistence::sqlx::SqlxUnitOfWork

use std::future::Future;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use futures_util::{Stream, StreamExt as _};
use seiva_core::ports::Scope;
use sqlx::postgres::{PgArguments, PgPool, Postgres};
use sqlx::query::Query;
use sqlx::AssertSqlSafe;

use crate::orm::error::{Error, Result};
use crate::orm::row::Row;
use crate::orm::value::Value;
use crate::persistence::sqlx::{ambient, current_scope};

/// How many rows [`stream`] reads ahead of its consumer.
const STREAM_BUFFER: usize = 64;

static DEFAULT: OnceLock<Database> = OnceLock::new();

tokio::task_local! {
    static SESSION: Bound<Database>;
    static TENANCY: Bound<Scope>;
    static WITH_DELETED: ();
    static HARD_DELETE: ();
}

/// A task-local value, and whether a transaction was already open when it was bound. The
/// one bound last wins, and this is what tells which came last.
#[derive(Clone)]
struct Bound<T> {
    value: T,
    inside_tx: bool,
}

impl<T> Bound<T> {
    fn new(value: T) -> Self {
        Self {
            value,
            inside_tx: in_transaction(),
        }
    }
}

/// A database the ORM can talk to: one pool that writes and, if there are any, pools that
/// only read.
///
/// Cheap to clone. The pools are sqlx's, built and sized by the composition root; behind a
/// PgBouncer in transaction mode, build them with `statement_cache_capacity(0)`.
#[derive(Clone, Debug)]
pub struct Database {
    writer: PgPool,
    readers: Arc<[PgPool]>,
    turn: Arc<AtomicUsize>,
}

impl Database {
    /// A database where `pool` both reads and writes.
    #[must_use]
    pub fn new(pool: PgPool) -> Self {
        Self {
            writer: pool,
            readers: Arc::from([]),
            turn: Arc::default(),
        }
    }

    /// Send the reads made outside a transaction to `readers`, in turns.
    ///
    /// A replica is behind its primary, so such a read may miss a row just written. A read
    /// that cannot afford it asks for [`on_writer`](crate::orm::QuerySet::on_writer) or runs
    /// in a transaction.
    #[must_use]
    pub fn with_readers(mut self, readers: impl IntoIterator<Item = PgPool>) -> Self {
        self.readers = readers.into_iter().collect();
        self
    }

    /// The pool that writes: what a [`SqlxUnitOfWork`](crate::persistence::sqlx::SqlxUnitOfWork), an
    /// outbox relay or a raw query is built from.
    #[must_use]
    pub fn writer(&self) -> &PgPool {
        &self.writer
    }

    fn reader(&self) -> &PgPool {
        if self.readers.is_empty() {
            return &self.writer;
        }
        let turn = self.turn.fetch_add(1, Ordering::Relaxed);
        &self.readers[turn % self.readers.len()]
    }

    /// Make this the database of every statement that finds no other. Once per process, at
    /// the composition root.
    ///
    /// # Errors
    ///
    /// [`Error::Config`] when one is installed already: replacing it would move queries in
    /// flight to another database.
    pub fn install(self) -> Result<()> {
        DEFAULT
            .set(self)
            .map_err(|_| Error::Config("a default database is already installed".into()))
    }

    /// Run `fut` with this as its database. How two modules of one process use two.
    ///
    /// Opened inside a transaction of this database, its statements join it. Inside one of
    /// another database they are refused with [`Error::AnotherDatabase`].
    pub async fn scope<F: Future>(&self, fut: F) -> F::Output {
        SESSION.scope(Bound::new(self.clone()), fut).await
    }
}

/// The database a statement outside any transaction uses.
fn database() -> Result<Database> {
    SESSION
        .try_with(|s| s.value.clone())
        .ok()
        .or_else(|| DEFAULT.get().cloned())
        .ok_or(Error::NoDatabase)
}

/// Whether a transaction is open in this task.
#[must_use]
pub fn in_transaction() -> bool {
    ambient::is_open()
}

/// Whether a transaction is open, refusing the case where the task asked for another
/// database after opening it.
fn joins_transaction() -> Result<bool> {
    if !in_transaction() {
        return Ok(false);
    }
    match SESSION.try_with(|s| s.inside_tx && !ambient::is_of(&s.value.writer)) {
        Ok(true) => Err(Error::AnotherDatabase),
        _ => Ok(true),
    }
}

/// Run `fut` for `scope`, for code outside a unit of work.
///
/// [`SqlxUnitOfWork`](crate::persistence::sqlx::SqlxUnitOfWork) names the scope of its transaction
/// itself, so this is for the reads that need none. A `tenant_scoped` model is then
/// filtered by that tenant, and its inserts carry it. [`Scope::Global`] turns the filter
/// off, and leaves a warning in the log.
pub async fn with_scope<F: Future>(scope: Scope, fut: F) -> F::Output {
    if scope == Scope::Global {
        tracing::warn!(target: "seiva::orm", "tenant filter off: entering Scope::Global");
    }
    TENANCY.scope(Bound::new(scope), fut).await
}

/// The scope in force, or `None` when nobody named one. The innermost wins.
pub(crate) fn effective_scope() -> Option<Scope> {
    let named = TENANCY.try_with(Clone::clone).ok();
    match named {
        Some(named) if named.inside_tx || !in_transaction() => Some(named.value),
        _ => current_scope(),
    }
}

/// Run `fut` with soft-deleted rows visible.
pub async fn with_deleted<F: Future>(fut: F) -> F::Output {
    WITH_DELETED.scope((), fut).await
}

pub(crate) fn include_deleted() -> bool {
    WITH_DELETED.try_with(|()| ()).is_ok()
}

/// Run `fut` with deletes that remove the row even on a soft-delete model.
pub async fn with_hard_delete<F: Future>(fut: F) -> F::Output {
    HARD_DELETE.scope((), fut).await
}

pub(crate) fn is_hard_delete() -> bool {
    HARD_DELETE.try_with(|()| ()).is_ok()
}

/// Run `body` in a transaction: commit on `Ok`, roll back on `Err`, on a panic, and when
/// the future is dropped before it ends.
///
/// Inside a transaction it is a savepoint, and undoes only its own work. A use case opens
/// its transaction through the [`UnitOfWork`](seiva_core::ports::UnitOfWork) port; this is
/// for the parts of a repository that may fail on their own.
///
/// One dropped halfway, by a timeout or a `select!`, cannot tell the server where to go
/// back to. The whole transaction is then rolled back and its commit fails.
///
/// # Errors
///
/// The error of `body`, or the one of opening or committing.
pub async fn atomic<T, F, Fut>(body: F) -> Result<T>
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = Result<T>>,
{
    if joins_transaction()? {
        return ambient::nested(body).await;
    }
    let writer = database()?.writer;
    let tx = writer.begin().await?;
    ambient::outermost(&writer, tx, effective_scope(), body).await
}

/// Run `body` in a `SERIALIZABLE` transaction, and run it again when PostgreSQL finds that
/// it conflicts with a concurrent one. At most `attempts` times, with a growing pause.
///
/// Serializable is what protects a rule over several rows ("one doctor stays on call"),
/// which no row lock covers. `body` may run more than once, so it does nothing that a
/// rollback cannot undo.
///
/// # Errors
///
/// [`Error::Config`] inside a transaction, whose isolation level is already set. After the
/// last attempt, the [`Error::Serialization`] of that attempt.
pub async fn serializable<T, F, Fut>(attempts: u32, body: F) -> Result<T>
where
    F: Fn() -> Fut,
    Fut: Future<Output = Result<T>>,
{
    if in_transaction() {
        return Err(Error::Config(
            "serializable() opens a transaction, so it cannot run inside one".into(),
        ));
    }
    let writer = database()?.writer;
    let mut attempt = 1;
    loop {
        let tx = writer
            .begin_with("BEGIN ISOLATION LEVEL SERIALIZABLE")
            .await?;
        match ambient::outermost(&writer, tx, effective_scope(), &body).await {
            Err(e) if e.is_retryable() && attempt < attempts => {
                tokio::time::sleep(Duration::from_millis(5 << attempt.min(7))).await;
                attempt += 1;
            }
            outcome => return outcome,
        }
    }
}

fn bind(sql: String, params: &[Value]) -> Query<'static, Postgres, PgArguments> {
    params
        .iter()
        .cloned()
        .fold(sqlx::query(AssertSqlSafe(sql)), Query::bind)
}

async fn fetch_from(sql: &str, params: &[Value], reads: bool) -> Result<Vec<Row>> {
    let query = bind(sql.to_owned(), params);
    let rows = if joins_transaction()? {
        ambient::with_tx(move |tx| Box::pin(async move { query.fetch_all(&mut **tx).await }))
            .await?
    } else {
        let db = database()?;
        let pool = if reads { db.reader() } else { db.writer() };
        query.fetch_all(pool).await?
    };
    Ok(rows.into_iter().map(Row::new).collect())
}

/// Rows of a compiled statement that must run on the writer.
pub(crate) async fn fetch(sql: &str, params: &[Value]) -> Result<Vec<Row>> {
    fetch_from(sql, params, false).await
}

/// Rows of a compiled statement that may run on a reader.
pub(crate) async fn fetch_read(sql: &str, params: &[Value]) -> Result<Vec<Row>> {
    fetch_from(sql, params, true).await
}

/// Run a statement you wrote and return its rows. On the writer, or in the open
/// transaction.
///
/// The ORM adds nothing to it: neither the tenant filter nor the soft-delete one. Values go
/// in `params` and `$n`, never in the text.
///
/// # Errors
///
/// What the database answers.
pub async fn sql(sql: &str, params: &[Value]) -> Result<Vec<Row>> {
    fetch(sql, params).await
}

/// Run a statement you wrote and return how many rows it touched. See [`sql`].
///
/// # Errors
///
/// What the database answers.
pub async fn execute(sql: &str, params: &[Value]) -> Result<u64> {
    let query = bind(sql.to_owned(), params);
    let done = if joins_transaction()? {
        ambient::with_tx(move |tx| Box::pin(async move { query.execute(&mut **tx).await })).await?
    } else {
        query.execute(database()?.writer()).await?
    };
    Ok(done.rows_affected())
}

/// Rows as they arrive, without holding them all. On a connection of its own, for as long
/// as the stream lives; dropping it gives the connection back.
pub(crate) fn stream(
    sql: String,
    params: &[Value],
    reads: bool,
) -> Result<impl Stream<Item = Result<Row>> + Send + Unpin + 'static> {
    if joins_transaction()? {
        return Err(Error::Config(
            "stream() reads on a connection of its own, so inside a transaction it would miss \
             what the transaction wrote; use all() there"
                .into(),
        ));
    }
    let db = database()?;
    let pool = if reads { db.reader() } else { db.writer() }.clone();
    let query = bind(sql, params);
    let (send, receive) = tokio::sync::mpsc::channel(STREAM_BUFFER);
    let task = AbortOnDrop(tokio::spawn(async move {
        let mut rows = query.fetch(&pool);
        while let Some(row) = rows.next().await {
            if send
                .send(row.map(Row::new).map_err(Error::from))
                .await
                .is_err()
            {
                break;
            }
        }
    }));
    Ok(Box::pin(futures_util::stream::unfold(
        (receive, task),
        |(mut receive, task)| async move { Some((receive.recv().await?, (receive, task))) },
    )))
}

/// Stops the task that reads a stream nobody is reading any more.
struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}
