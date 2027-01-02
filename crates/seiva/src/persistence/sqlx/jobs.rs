//! The Postgres [`JobQueue`] and [`DeadLetterQueue`] of ADR 0034.
//!
//! Until this queue existed the only implementation was the in-memory double, so
//! **nothing a product enqueued survived a restart**. The port, the pass and the
//! worker loop were all built; the word "durable" was not yet true.
//!
//! ## What the database is relied on for
//!
//! - **`claim` is one statement.** An `UPDATE` of what a
//!   `SELECT … FOR UPDATE SKIP LOCKED` picked, so two workers claiming at the same instant get
//!   disjoint rows and neither waits on the other. `SKIP LOCKED` is the whole
//!   reason this is a database and not a mutex: a lock-waiting claim turns N
//!   workers into one.
//! - **The lease recovers work.** A row left `in_flight` by a crashed worker
//!   becomes claimable again once `lease_expires_at` has passed, which is why a
//!   lease exists rather than a timeout that merely reports.
//! - **One clock, the database's.** Leases, delays and "due now" are stamped and compared
//!   with `statement_timestamp()`. With each worker's own clock, one that runs ahead takes a
//!   job another is still running. A `run_at` the caller chose is the caller's.
//! - **The attempt is spent at claim time**, exactly as the in-memory double
//!   spends it. A worker that crashes mid-handle must not get its attempt back, or
//!   a job that reliably crashes its worker is retried forever and never
//!   dead-lettered.
//! - **Every transition is fenced on the claim token.** `ack`, `retry` and `fail`
//!   carry `AND claim_token = $token` in their `WHERE`, so a worker whose lease
//!   lapsed and whose job was re-claimed by another cannot record work it no
//!   longer owns. They return `false` rather than erroring: losing a race is not a
//!   failure, it is the fence doing its job.
//! - **Idempotency is a partial unique index**, not a read-then-write. Two
//!   concurrent `enqueue` calls under one key race in the application and agree in
//!   the database: the loser gets a unique violation and reads back the winner's
//!   id (ADR 0011).
//!
//! ## The table
//!
//! `migrate()` creates one table and three indexes, four with `fair_by_scope`. `(status, run_at)` is the one `claim`
//! reads. `(status, lease_expires_at)` finds the rows of a crashed worker without scanning
//! every job the table ever held. The partial unique index on `(scope, idempotency_key)`
//! makes a duplicate `enqueue` a no-op under concurrency.
//!
//! The claim token is a `BIGINT`, reinterpreted from `u64` and back. The cast is lossless,
//! and wrapping is harmless: the token is a fence and never an ordering.
//!
//! ## What it is not
//!
//! No `LISTEN/NOTIFY` wake, no recurring jobs, and no transactional
//! claim-effect-mark — the handler still runs outside the claim's transaction, so
//! delivery is at-least-once and a handler must be idempotent, which is what
//! `JobQueue`'s own documentation says. ADR 0034's implementation status records
//! each of those, and the `UnitOfWork` the third needs is still absent (ADR 0002).

use std::time::{Duration, SystemTime};

use crate::jobs::{
    backend, check_claim_arguments, check_new_job, dead_page_size, idempotency_scope, ClaimToken,
    DeadJob, DeadLetterQueue, Enqueued, JobQueue, JobResult, JobStatus, LeasedJob, NewJob,
    LEASE_LAPSED_WITH_NO_ATTEMPTS_LEFT,
};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use seiva_core::ports::{Id, Scope};
use sqlx::{AssertSqlSafe, PgConnection};

use super::adapter::{in_transaction_of, with_current_tx};

/// The table a queue reads and writes, with the identifier checked once.
///
/// A table name reaches SQL by interpolation — there is no bind parameter for an
/// identifier in any SQL dialect — so it is validated here, at construction, and
/// never again at the call sites. Letters, digits and underscores only, not
/// starting with a digit: anything a quote could escape out of is refused before
/// it is ever concatenated.
#[derive(Debug, Clone)]
pub struct PgJobsConfig {
    table: String,
    fair_by_scope: bool,
}

impl Default for PgJobsConfig {
    fn default() -> Self {
        Self {
            table: "seiva_jobs".to_owned(),
            fair_by_scope: false,
        }
    }
}

impl PgJobsConfig {
    /// The default configuration: the `seiva_jobs` table.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Reads and writes `table` instead.
    ///
    /// # Errors
    ///
    /// [`InvalidTable`](ConfigError::InvalidTable) when the name is empty or
    /// carries anything but ASCII letters, digits and underscores, or begins with a
    /// digit.
    pub fn with_table(mut self, table: impl Into<String>) -> Result<Self, ConfigError> {
        let table = table.into();
        let valid = !table.is_empty()
            && !table.starts_with(|c: char| c.is_ascii_digit())
            && table.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        if !valid {
            return Err(ConfigError::InvalidTable(table));
        }
        self.table = table;
        Ok(self)
    }

    /// Shares each claim between the scopes that have work: one job of each, then a second of
    /// each. Without it the oldest job goes first, so a tenant with a long backlog makes the
    /// others wait until it is done.
    ///
    /// Between scopes the order is random, so that none is always left out when there are more
    /// scopes than places. Within one the oldest still goes first. A claim then costs more with
    /// each scope that has work, and with each due job of a kind this worker does not run.
    ///
    /// It shares the claims and not the workers: long jobs of one tenant can still occupy all of
    /// them.
    /// [`migrate`](PgJobQueue::migrate) adds the index it needs.
    #[must_use]
    pub fn fair_by_scope(mut self) -> Self {
        self.fair_by_scope = true;
        self
    }

    /// The table in force.
    #[must_use]
    pub fn table(&self) -> &str {
        &self.table
    }
}

/// What a configuration can get wrong.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ConfigError {
    /// A table name that is not a bare SQL identifier.
    InvalidTable(String),
}

impl std::fmt::Display for ConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidTable(table) => write!(
                f,
                "table {table:?} is not a bare identifier (letters, digits and underscores, \
                 not starting with a digit)"
            ),
        }
    }
}

impl std::error::Error for ConfigError {}

/// A durable queue over one Postgres table.
#[derive(Debug, Clone)]
pub struct PgJobQueue {
    pool: sqlx::PgPool,
    config: PgJobsConfig,
}

impl PgJobQueue {
    /// A queue over `pool`, reading and writing the configured table.
    #[must_use]
    pub fn new(pool: sqlx::PgPool, config: PgJobsConfig) -> Self {
        Self { pool, config }
    }

    /// The pool, for a product that wants to share it.
    #[must_use]
    pub fn pool(&self) -> &sqlx::PgPool {
        &self.pool
    }

    /// The table in force.
    #[must_use]
    pub fn table(&self) -> &str {
        self.config.table()
    }

    /// Creates the table and its indexes if they are absent.
    ///
    /// Idempotent, so a composition root may call it on every boot. An index that exists is not
    /// touched. A new one on a table in use waits at most five seconds for the open transactions
    /// that wrote to it, and is then an error: the queue would wait behind it. Three indexes, and a
    /// fourth for [`fair_by_scope`](PgJobsConfig::fair_by_scope), each earning its place:
    ///
    /// - `(status, run_at)` — ADR 0034's own index, the one `claim` reads.
    /// - `(status, lease_expires_at)` — the orphan recovery path. Without it,
    ///   finding the rows a crashed worker left behind is a scan of every job the
    ///   table ever held, including the `done` ones.
    /// - A **partial unique** index on `(scope, idempotency_key)` where the key is
    ///   not null. Partial because most jobs carry no key, and unique because that
    ///   is what makes a duplicate `enqueue` a no-op under concurrency rather than
    ///   under a read-then-write that two callers can both win.
    ///
    /// # Errors
    ///
    /// [`JobError::Backend`](seiva::jobs::JobError::Backend) if the DDL fails.
    pub async fn migrate(&self) -> JobResult<()> {
        let table = self.table();
        let ddl = format!(
            "CREATE TABLE IF NOT EXISTS {table} (
                 id               BYTEA PRIMARY KEY,
                 kind             TEXT NOT NULL,
                 payload          BYTEA NOT NULL,
                 scope            TEXT NOT NULL,
                 status           TEXT NOT NULL,
                 run_at           TIMESTAMPTZ NOT NULL,
                 attempt          INTEGER NOT NULL DEFAULT 0,
                 max_attempts     INTEGER NOT NULL,
                 claim_token      BIGINT NOT NULL DEFAULT 0,
                 lease_expires_at TIMESTAMPTZ,
                 idempotency_key  TEXT,
                 last_error       TEXT,
                 failed_at        TIMESTAMPTZ,
                 enqueued_at      TIMESTAMPTZ NOT NULL DEFAULT now()
             )"
        );
        sqlx::query(AssertSqlSafe(ddl))
            .execute(&self.pool)
            .await
            .map_err(backend)?;

        let fair = (
            "scope",
            format!(
                "CREATE INDEX IF NOT EXISTS {table}_scope_idx \
                 ON {table} (scope, run_at) WHERE status IN ('pending', 'in_flight')"
            ),
        );
        let indexes = [
            (
                "due",
                format!("CREATE INDEX IF NOT EXISTS {table}_due_idx ON {table} (status, run_at)"),
            ),
            (
                "lease",
                format!(
                    "CREATE INDEX IF NOT EXISTS {table}_lease_idx \
                     ON {table} (status, lease_expires_at)"
                ),
            ),
            (
                "key",
                format!(
                    "CREATE UNIQUE INDEX IF NOT EXISTS {table}_key_idx \
                     ON {table} (scope, idempotency_key) WHERE idempotency_key IS NOT NULL"
                ),
            ),
        ];
        for (name, index) in indexes
            .into_iter()
            .chain(self.config.fair_by_scope.then_some(fair))
        {
            // `CREATE INDEX` locks the table before it looks for the index, and a unit of work
            // that has enqueued holds that lock until it ends. PostgreSQL cuts a name at 63.
            let exists: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT FROM pg_index i JOIN pg_class c ON c.oid = i.indexrelid \
                 WHERE i.indrelid = to_regclass($1) AND c.relname = left(lower($2), 63))",
            )
            .bind(table)
            .bind(format!("{table}_{name}_idx"))
            .fetch_one(&self.pool)
            .await
            .map_err(backend)?;
            if exists {
                continue;
            }
            let mut tx = self.pool.begin().await.map_err(backend)?;
            for statement in ["SET LOCAL lock_timeout = '5s'".to_owned(), index] {
                sqlx::query(AssertSqlSafe(statement))
                    .execute(&mut *tx)
                    .await
                    .map_err(backend)?;
            }
            tx.commit().await.map_err(backend)?;
        }
        Ok(())
    }

    /// Counts per status, for an operator's dashboard.
    ///
    /// # Errors
    ///
    /// [`JobError::Backend`](seiva::jobs::JobError::Backend) if the read fails.
    pub async fn counts(&self, scope: &Scope) -> JobResult<crate::jobs::StatusCounts> {
        let sql = format!(
            "SELECT status, COUNT(*)::BIGINT AS n FROM {} WHERE scope = $1 GROUP BY status",
            self.table()
        );
        let rows: Vec<(String, i64)> = sqlx::query_as(AssertSqlSafe(sql))
            .bind(idempotency_scope(scope))
            .fetch_all(&self.pool)
            .await
            .map_err(backend)?;
        let mut counts = crate::jobs::StatusCounts::new();
        for (status, n) in rows {
            if let Some(known) = status_from_str(&status) {
                counts.insert(known.as_str(), usize::try_from(n).unwrap_or(usize::MAX));
            }
        }
        Ok(counts)
    }
}

/// The column spelling back to a status, or `None` for a value this build does
/// not know.
///
/// A row written by a newer build is skipped rather than guessed: counting an
/// unknown status as `pending` would tell an operator work is waiting that no
/// worker will claim.
fn status_from_str(value: &str) -> Option<JobStatus> {
    match value {
        "pending" => Some(JobStatus::Pending),
        "in_flight" => Some(JobStatus::InFlight),
        "done" => Some(JobStatus::Done),
        "dead" => Some(JobStatus::Dead),
        _ => None,
    }
}

/// Sixteen bytes of OS entropy.
///
/// There is no fallback. A predictable job id in a multi-tenant queue is a handle
/// another tenant's operator could guess, and `dead_payload` takes an id.
fn mint_id() -> JobResult<Id> {
    let mut bytes = [0u8; 16];
    // `getrandom::Error` is not a `std::error::Error` (the crate is built without
    // `std`), so it cannot be boxed; its `Display` carries the OS code, which is
    // the part an operator needs.
    getrandom::fill(&mut bytes)
        .map_err(|error| backend(format!("the OS refused entropy for a job id: {error}")))?;
    Ok(Id(bytes))
}

/// An instant as `TIMESTAMPTZ` takes it.
fn at(time: SystemTime) -> DateTime<Utc> {
    DateTime::<Utc>::from(time)
}

/// The database's clock. `clock_timestamp()` would do, but it is volatile, and a comparison
/// with a volatile value cannot use the index.
const NOW: &str = "statement_timestamp()";

/// SQL for the database's clock plus the microseconds bound at `$bind`.
fn now_plus(bind: u8) -> String {
    format!("{NOW} + ${bind}::BIGINT * INTERVAL '1 microsecond'")
}

/// SQL for "this row can be claimed now".
fn due(row: &str) -> String {
    format!(
        "( ({row}.status = 'pending' AND {row}.run_at <= {NOW})
           OR ({row}.status = 'in_flight' AND {row}.lease_expires_at <= {NOW}) )"
    )
}

/// SQL that locks the jobs of a claim, one of each scope at a time.
///
/// `scopes` walks the index from one scope to the next, `ready` keeps those with work, and each
/// then gives only its first jobs. So a backlog is never read whole, as a window function over
/// what is due would do.
///
/// How many each gives: enough to fill a claim even if only one scope has more than one job,
/// and eight claims in all, because workers that claim at the same instant skip the rows that
/// the others hold.
///
/// The limits are numbers in the text, and `first` has one it never reaches, for the planner. If
/// it does not know how few rows there are, it reads the whole table, or compiles the query.
fn fair_pick(table: &str, limit: i32) -> String {
    let spare = i64::from(limit) * 8;
    let ready = |row: &str| {
        format!(
            "{row}.scope = s.scope AND {row}.status IN ('pending', 'in_flight') \
             AND {row}.run_at <= {NOW} AND {row}.kind = ANY($2) AND {}",
            due(row)
        )
    };
    format!(
        "WITH RECURSIVE scopes AS (
              (SELECT scope FROM {table} WHERE status IN ('pending', 'in_flight')
                ORDER BY scope LIMIT 1)
              UNION ALL
              SELECT following.scope
                FROM scopes
               CROSS JOIN LATERAL (
                      SELECT t.scope FROM {table} AS t
                       WHERE t.status IN ('pending', 'in_flight') AND t.scope > scopes.scope
                       ORDER BY t.scope
                       LIMIT 1
                    ) AS following
            ),
            ready AS MATERIALIZED (
              SELECT s.scope FROM scopes AS s
               CROSS JOIN LATERAL (
                      SELECT 1 FROM {table} AS e WHERE {ready_e} ORDER BY e.run_at LIMIT 1
                    ) AS one
            ),
            share AS MATERIALIZED (
              SELECT GREATEST({spare} / GREATEST(COUNT(*), 1), {limit} - COUNT(*), 0) + 1 AS jobs
                FROM ready
            ),
            waiting AS MATERIALIZED (
              SELECT first.id, first.turn
                FROM ready AS s
               CROSS JOIN LATERAL (
                      SELECT few.id, few.turn FROM (
                      SELECT q.id, row_number() OVER (ORDER BY q.run_at) AS turn
                        FROM {table} AS q
                       WHERE {ready_q}
                       ORDER BY q.run_at
                       LIMIT (SELECT jobs FROM share)
                      ) AS few LIMIT {spare} + 1
                    ) AS first
               ORDER BY first.turn, random()
               LIMIT {spare}
            ),
            picked AS MATERIALIZED (
              SELECT c.id
                FROM waiting
                JOIN {table} AS c ON c.id = waiting.id
               WHERE {due_c}
               ORDER BY waiting.turn, random()
               LIMIT {limit}
               FOR UPDATE OF c SKIP LOCKED
            )",
        ready_e = ready("e"),
        ready_q = ready("q"),
        due_c = due("c"),
    )
}

/// `duration` for [`now_plus`], held to a century: more is past what `TIMESTAMPTZ` adds.
fn micros(duration: Duration) -> i64 {
    const CENTURY: i64 = 100 * 365 * 24 * 60 * 60 * 1_000_000;
    i64::try_from(duration.as_micros()).map_or(CENTURY, |us| us.min(CENTURY))
}

/// `TIMESTAMPTZ` back to an instant.
fn instant(time: DateTime<Utc>) -> SystemTime {
    SystemTime::from(time)
}

/// The claim token as `BIGINT` holds it.
///
/// `ClaimToken` counts in `u64` and wraps; `BIGINT` is signed. The cast is
/// lossless in both directions because it is a bit reinterpretation, and wrapping
/// is exactly what [`ClaimToken::next`] does — the token is a fence, never an
/// ordering, so the only property that matters is that a fresh claim differs from
/// the one before it.
#[allow(
    clippy::cast_possible_wrap,
    reason = "a fence is a bit pattern, not a number"
)]
fn token_to_sql(token: ClaimToken) -> i64 {
    token.get() as i64
}

/// `BIGINT` back to a claim token.
#[allow(
    clippy::cast_sign_loss,
    reason = "a fence is a bit pattern, not a number"
)]
fn token_from_sql(value: i64) -> ClaimToken {
    ClaimToken::new(value as u64)
}

/// The columns a leased job is built from, in one place so `claim` cannot drift
/// from what `LeasedJob::new` wants.
type LeasedRow = (
    Vec<u8>,       // id
    String,        // kind
    Vec<u8>,       // payload
    String,        // scope
    i32,           // attempt
    i32,           // max_attempts
    i64,           // claim_token
    DateTime<Utc>, // lease_expires_at
);

/// The columns one dead job is read as, beside [`LeasedRow`] so the two stay
/// visibly different: a dead row carries the failure, never the payload.
type DeadRow = (
    Vec<u8>,               // id
    String,                // kind
    String,                // scope
    i32,                   // attempt
    i32,                   // max_attempts
    i64,                   // octet_length(payload)
    Option<DateTime<Utc>>, // failed_at
    Option<String>,        // last_error
);

/// A stored `scope` column back to a [`Scope`].
///
/// The inverse of [`idempotency_scope`]. A value this build cannot read is an
/// error rather than a guess: answering `Global` for an unreadable tenant would
/// hand a cross-tenant job to a tenant-scoped worker.
fn scope_from_sql(value: &str) -> JobResult<Scope> {
    if value == "global" {
        return Ok(Scope::Global);
    }
    value
        .strip_prefix("tenant:")
        .and_then(Scope::tenant)
        .ok_or_else(|| {
            backend(format!(
                "stored scope {value:?} is neither global nor a tenant"
            ))
        })
}

#[async_trait]
impl JobQueue for PgJobQueue {
    /// In a unit of work of this queue's pool the job is written in its transaction: it is
    /// owed if, and only if, the change commits. Elsewhere it is committed at once.
    ///
    /// Until that unit of work ends, another enqueue with the same idempotency key waits for it.
    /// So enqueue last, and several keys always in the same order.
    async fn enqueue(&self, new: NewJob) -> JobResult<Enqueued> {
        check_new_job(&new)?;
        let table = self.table().to_owned();
        if in_transaction_of(&self.pool) {
            return with_current_tx(move |tx| {
                // The error of the queue is a value here, to come back as it is.
                Box::pin(async move { Ok(Self::insert(&table, tx, new).await) })
            })
            .await
            .map_err(backend)?;
        }
        let mut conn = self.pool.acquire().await.map_err(backend)?;
        Self::insert(&table, &mut conn, new).await
    }

    async fn claim(
        &self,
        kinds: &[&str],
        limit: usize,
        lease: Duration,
    ) -> JobResult<Vec<LeasedJob>> {
        check_claim_arguments(limit, lease)?;
        if kinds.is_empty() {
            return Ok(Vec::new());
        }
        let table = self.table();
        let owned: Vec<String> = kinds.iter().map(|k| (*k).to_owned()).collect();

        // The sweep comes first, and it is not an optimisation. A row whose lease
        // lapsed with its attempt budget spent is dead; claiming it again spends an
        // attempt that does not exist, and the claim below has no `max_attempts`
        // guard precisely because this statement has taken those rows out of its
        // way. Without it, a job that kills its worker every time is handed back
        // for ever: measured here at `max_attempts = 3`, claimed again at attempt
        // 4, 5 and 6, `in_flight` throughout and never `dead`.
        //
        // `attempt >= max_attempts` is the same boundary `LeasedJob::
        // is_final_attempt` gives the live worker, so the worker that dies and the
        // worker that reports a permanent failure end the job in the same place.
        // It runs inside `claim` rather than in a background sweeper so that a
        // product which never runs one still cannot accumulate a job that retries
        // for ever.
        let sweep = format!(
            "UPDATE {table}
                SET status = 'dead',
                    lease_expires_at = NULL,
                    last_error = $1,
                    failed_at = {NOW}
              WHERE status = 'in_flight'
                AND lease_expires_at <= {NOW}
                AND attempt >= max_attempts"
        );
        sqlx::query(AssertSqlSafe(sweep))
            .bind(LEASE_LAPSED_WITH_NO_ATTEMPTS_LEFT)
            .execute(&self.pool)
            .await
            .map_err(backend)?;

        // One statement. The `SELECT … FOR UPDATE SKIP LOCKED` is what keeps two
        // workers off one row without either of them waiting; the `UPDATE` stamps the lease and spends the attempt in the same transaction,
        // so there is no window in which a row is leased but un-attempted.
        //
        // `claim_token + 1` is the fence. It is minted in SQL rather than in Rust so
        // that two workers racing on the *same* row — which `SKIP LOCKED` prevents
        // but a lease expiry does not — cannot mint the same token.
        let limit = i32::try_from(limit).unwrap_or(i32::MAX);
        let picked = if self.config.fair_by_scope {
            fair_pick(table, limit)
        } else {
            format!(
                "WITH picked AS MATERIALIZED (
                      SELECT c.id FROM {table} AS c
                       WHERE c.kind = ANY($2) AND {due}
                       ORDER BY c.run_at
                       LIMIT {limit}
                       FOR UPDATE SKIP LOCKED
                    )",
                due = due("c"),
            )
        };
        let sql = format!(
            "{picked}
             UPDATE {table} AS j
                SET status = 'in_flight',
                    attempt = j.attempt + 1,
                    claim_token = j.claim_token + 1,
                    lease_expires_at = {expires}
               FROM picked
              WHERE j.id = picked.id
          RETURNING j.id, j.kind, j.payload, j.scope, j.attempt, j.max_attempts,
                    j.claim_token, j.lease_expires_at",
            expires = now_plus(1),
        );
        let rows: Vec<LeasedRow> = sqlx::query_as(AssertSqlSafe(sql))
            .bind(micros(lease))
            .bind(&owned[..])
            .fetch_all(&self.pool)
            .await
            .map_err(backend)?;

        let mut leased = Vec::with_capacity(rows.len());
        for (id, kind, payload, scope, attempt, max_attempts, token, lease_expires_at) in rows {
            leased.push(LeasedJob::new(
                id_from_sql(&id)?,
                kind,
                payload,
                scope_from_sql(&scope)?,
                u32::try_from(attempt).unwrap_or(u32::MAX),
                u32::try_from(max_attempts).unwrap_or(u32::MAX),
                token_from_sql(token),
                instant(lease_expires_at),
            ));
        }
        Ok(leased)
    }

    async fn renew(&self, job: &LeasedJob, lease: Duration) -> JobResult<bool> {
        let sql = format!(
            "UPDATE {} SET lease_expires_at = {} \
              WHERE id = $1 AND claim_token = $2 AND status = 'in_flight'",
            self.table(),
            now_plus(3)
        );
        let affected = sqlx::query(AssertSqlSafe(sql))
            .bind(job.id().0.as_slice())
            .bind(token_to_sql(job.claim()))
            .bind(micros(lease))
            .execute(&self.pool)
            .await
            .map_err(backend)?
            .rows_affected();
        Ok(affected == 1)
    }

    async fn ack(&self, job: &LeasedJob) -> JobResult<bool> {
        let sql = format!(
            "UPDATE {} SET status = 'done', lease_expires_at = NULL \
              WHERE id = $1 AND claim_token = $2",
            self.table()
        );
        self.fenced(sql, job).await
    }

    async fn retry(&self, job: &LeasedJob, delay: Duration) -> JobResult<bool> {
        // The claim is released to `UNCLAIMED`, so the worker that just handed the
        // job back cannot also ack it. The attempt is **not** touched: it was spent
        // at claim time, which is where the double spends it too.
        let sql = format!(
            "UPDATE {} SET status = 'pending', run_at = {}, lease_expires_at = NULL, \
                           claim_token = $4 \
              WHERE id = $1 AND claim_token = $2",
            self.table(),
            now_plus(3)
        );
        let affected = sqlx::query(AssertSqlSafe(sql))
            .bind(job.id().0.as_slice())
            .bind(token_to_sql(job.claim()))
            .bind(micros(delay))
            .bind(token_to_sql(ClaimToken::UNCLAIMED))
            .execute(&self.pool)
            .await
            .map_err(backend)?
            .rows_affected();
        Ok(affected == 1)
    }

    async fn fail(&self, job: &LeasedJob, error: &str) -> JobResult<bool> {
        let sql = format!(
            "UPDATE {} SET status = 'dead', lease_expires_at = NULL, \
                           last_error = $3, failed_at = {NOW} \
              WHERE id = $1 AND claim_token = $2",
            self.table()
        );
        let affected = sqlx::query(AssertSqlSafe(sql))
            .bind(job.id().0.as_slice())
            .bind(token_to_sql(job.claim()))
            .bind(error)
            .execute(&self.pool)
            .await
            .map_err(backend)?
            .rows_affected();
        Ok(affected == 1)
    }
}

impl PgJobQueue {
    /// Writes `new` on `conn`, in whatever transaction it has open.
    async fn insert(table: &str, conn: &mut PgConnection, new: NewJob) -> JobResult<Enqueued> {
        let scope = idempotency_scope(new.scope());
        let run_at = new.due_at().map(at);
        let id = mint_id()?;

        let Some(key) = new.key() else {
            let sql = format!(
                "INSERT INTO {table} (id, kind, payload, scope, status, run_at, max_attempts) \
                 VALUES ($1, $2, $3, $4, 'pending', COALESCE($5, {NOW}), $6)"
            );
            sqlx::query(AssertSqlSafe(sql))
                .bind(id.0.as_slice())
                .bind(new.kind())
                .bind(new.payload())
                .bind(&scope)
                .bind(run_at)
                .bind(i32::try_from(new.attempt_budget()).unwrap_or(i32::MAX))
                .execute(&mut *conn)
                .await
                .map_err(backend)?;
            return Ok(Enqueued::Accepted(id));
        };

        // `ON CONFLICT DO NOTHING` plus a `RETURNING`: the insert either lands and
        // returns the new id, or conflicts with the partial unique index and
        // returns nothing, which is the signal to read the winner's id back. Doing
        // it as a read-then-write instead would let two concurrent callers both
        // read "absent" and both insert, which is exactly the duplicate the key is
        // there to prevent.
        let sql = format!(
            "INSERT INTO {table} \
                 (id, kind, payload, scope, status, run_at, max_attempts, idempotency_key) \
             VALUES ($1, $2, $3, $4, 'pending', COALESCE($5, {NOW}), $6, $7) \
             ON CONFLICT (scope, idempotency_key) WHERE idempotency_key IS NOT NULL \
             DO NOTHING \
             RETURNING id"
        );
        let inserted: Option<(Vec<u8>,)> = sqlx::query_as(AssertSqlSafe(sql))
            .bind(id.0.as_slice())
            .bind(new.kind())
            .bind(new.payload())
            .bind(&scope)
            .bind(run_at)
            .bind(i32::try_from(new.attempt_budget()).unwrap_or(i32::MAX))
            .bind(key)
            .fetch_optional(&mut *conn)
            .await
            .map_err(backend)?;

        if inserted.is_some() {
            return Ok(Enqueued::Accepted(id));
        }

        let sql = format!("SELECT id FROM {table} WHERE scope = $1 AND idempotency_key = $2");
        let existing: Option<(Vec<u8>,)> = sqlx::query_as(AssertSqlSafe(sql))
            .bind(&scope)
            .bind(key)
            .fetch_optional(&mut *conn)
            .await
            .map_err(backend)?;
        match existing {
            Some((bytes,)) => Ok(Enqueued::Duplicate(id_from_sql(&bytes)?)),
            // The row conflicted and then vanished: a purge ran between the two
            // statements. Reporting it rather than retrying keeps the caller in
            // charge of what to do about a queue somebody is emptying underneath
            // it.
            None => Err(backend(
                "the idempotency key conflicted but its job is gone; a purge ran \
                 between the insert and the read",
            )),
        }
    }

    /// Runs a fenced, two-bind `UPDATE` and reports whether it matched.
    async fn fenced(&self, sql: String, job: &LeasedJob) -> JobResult<bool> {
        let affected = sqlx::query(AssertSqlSafe(sql))
            .bind(job.id().0.as_slice())
            .bind(token_to_sql(job.claim()))
            .execute(&self.pool)
            .await
            .map_err(backend)?
            .rows_affected();
        Ok(affected == 1)
    }
}

/// Sixteen stored bytes back to a [`Id`].
fn id_from_sql(bytes: &[u8]) -> JobResult<Id> {
    <[u8; 16]>::try_from(bytes)
        .map(Id)
        .map_err(|_| backend(format!("stored id is {} bytes, not 16", bytes.len())))
}

#[async_trait]
impl DeadLetterQueue for PgJobQueue {
    async fn list_dead(&self, scope: &Scope, limit: u32) -> JobResult<Vec<DeadJob>> {
        // `dead_page_size` and not local arithmetic: the cap and the default are
        // the port's, and a backend that recomputed them would be free to drift
        // from the in-memory double that every product's tests measure against.
        let page = dead_page_size(limit);
        // `octet_length(payload)` rather than the payload: the size is the first
        // thing that explains a failure and is safe to show; the bytes are the
        // product's secret and are read only through `dead_payload`, which a
        // product is expected to put an authorisation check in front of.
        //
        // `failed_at DESC NULLS LAST` because a row that reached `dead` before this
        // column existed has none, and a null sorting first would put the least
        // informative rows at the top of an operator's page.
        let sql = format!(
            "SELECT id, kind, scope, attempt, max_attempts, \
                    octet_length(payload)::BIGINT, failed_at, last_error \
               FROM {} \
              WHERE scope = $1 AND status = 'dead' \
              ORDER BY failed_at DESC NULLS LAST \
              LIMIT $2",
            self.table()
        );
        let rows: Vec<DeadRow> = sqlx::query_as(AssertSqlSafe(sql))
            .bind(idempotency_scope(scope))
            .bind(i64::from(page))
            .fetch_all(&self.pool)
            .await
            .map_err(backend)?;

        let mut dead = Vec::with_capacity(rows.len());
        for (id, kind, stored_scope, attempt, max_attempts, len, failed_at, last_error) in rows {
            dead.push(DeadJob {
                id: id_from_sql(&id)?,
                kind,
                scope: scope_from_sql(&stored_scope)?,
                attempts: u32::try_from(attempt).unwrap_or(u32::MAX),
                max_attempts: u32::try_from(max_attempts).unwrap_or(u32::MAX),
                payload_len: usize::try_from(len).unwrap_or(usize::MAX),
                // `DeadJob::failed_at` is not optional, and a row that reached
                // `dead` before this column existed has no value. The epoch is the
                // honest answer — it sorts last and reads as "unknown" — where
                // `now()` would claim the job failed during this request.
                failed_at: failed_at.map_or(SystemTime::UNIX_EPOCH, instant),
                last_error,
            });
        }
        Ok(dead)
    }

    async fn dead_payload(&self, scope: &Scope, id: Id) -> JobResult<Option<Vec<u8>>> {
        // The scope is in the `WHERE`, not checked on what came back: a read that
        // fetches the row first and compares afterwards has already pulled another
        // tenant's payload into this process.
        let sql = format!(
            "SELECT payload FROM {} WHERE id = $1 AND scope = $2 AND status = 'dead'",
            self.table()
        );
        let row: Option<(Vec<u8>,)> = sqlx::query_as(AssertSqlSafe(sql))
            .bind(id.0.as_slice())
            .bind(idempotency_scope(scope))
            .fetch_optional(&self.pool)
            .await
            .map_err(backend)?;
        Ok(row.map(|(payload,)| payload))
    }

    async fn replay(&self, scope: &Scope, id: Id) -> JobResult<bool> {
        // Back to `pending`, due now, with the attempt counter **reset**: an
        // operator replaying a dead job has usually fixed the thing that killed it,
        // and a replay that kept a spent budget would die on its first try with no
        // attempt left to show for it. `last_error` is kept — it is the evidence of
        // why this job was ever dead, and the status is what takes the row out of
        // `list_dead`, so keeping it costs the listing nothing. `failed_at` is
        // cleared because a job that is running again has not failed; no listing
        // reads it while the row is pending, and `fail` writes it afresh if this
        // run dies too.
        let sql = format!(
            "UPDATE {} SET status = 'pending', run_at = {NOW}, attempt = 0, \
                           claim_token = 0, lease_expires_at = NULL, failed_at = NULL \
              WHERE id = $1 AND scope = $2 AND status = 'dead'",
            self.table()
        );
        let affected = sqlx::query(AssertSqlSafe(sql))
            .bind(id.0.as_slice())
            .bind(idempotency_scope(scope))
            .execute(&self.pool)
            .await
            .map_err(backend)?
            .rows_affected();
        Ok(affected == 1)
    }

    async fn purge(&self, scope: &Scope, id: Id) -> JobResult<bool> {
        // `AND status = 'dead'` is not decoration. Without it this is a DELETE by
        // id that would also take a pending or in-flight job, and the port calls
        // purge "the last resort for poison work nobody will fix" — work that is
        // still live is not that, and a worker holding its lease would find the row
        // gone and read every fenced write as a race it never lost.
        let sql = format!(
            "DELETE FROM {} WHERE id = $1 AND scope = $2 AND status = 'dead'",
            self.table()
        );
        let affected = sqlx::query(AssertSqlSafe(sql))
            .bind(id.0.as_slice())
            .bind(idempotency_scope(scope))
            .execute(&self.pool)
            .await
            .map_err(backend)?
            .rows_affected();
        Ok(affected == 1)
    }
}
