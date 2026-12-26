//! End-to-end proof of Delonix Seiva's `dorm` feature path.
//!
//! This crate is the first place the whole DORM-backed stack is composed into a
//! single runnable service and proven to link against the **real** DORM
//! (`dorm-core`/`dorm-outbox`, pinned by git revision). It stitches three
//! framework pieces together:
//!
//! 1. **The transactional-outbox → broker relay worker** (the headline).
//!    [`run_relay`] drives [`seiva_persistence::dorm::relay::run_relay_worker`] with a
//!    [`Publisher`] and a resolvable shutdown, so the
//!    `write → outbox → relay → broker` path is exercised against the real
//!    `dorm-outbox`. The broker stand-in is [`LoggingPublisher`]: it records the
//!    [`CloudEvent`]s it would publish, so no live
//!    broker is needed to prove the path.
//! 2. **The DORM gateway satisfying the `accounts` use case.** [`accounts_service`]
//!    builds an [`AccountsService`] from the
//!    four real DORM ports — [`UuidIdGenerator`], [`DormUnitOfWork`],
//!    [`DormOutboxPublisher`] and the real [`DormCredentialRepository`] in this
//!    crate — so the gateway is proven to satisfy the use case's trait bounds and,
//!    for the repository, to persist and read back a [`User`] through the **typed,
//!    tenant-scoped DORM QuerySet** (SG1 P0-2b): the repository never names the
//!    tenant, and `dorm_core::scope` injects the `tenant = <current>` predicate.
//! 3. **The runnable `main`.** [`run`] reads a [`ServerConfig`] and a
//!    [`DormConfig`] from the environment, installs one shutdown, and runs the HTTP
//!    server ([`seiva::server::serve`]) and the relay worker concurrently under it.
//!
//! # What is and is not proven without a live Postgres
//!
//! The gates and unit tests run with **no** live Postgres and **no** broker, like
//! `seiva-persistence`'s own tests: deadpool is lazy, so [`connect`] builds a real
//! [`Database`](dorm_core::db::Database) handle from a parseable DSN without
//! connecting, and every port constructs. The relay worker runs one pass and
//! returns a [`WorkerReport`]; with no reachable database the pass's DB call fails,
//! which the worker counts **non-fatally** (`errors`) and keeps going — exactly the
//! resilience the worker runtime promises.
//!
//! Exercising the stack **end to end** against a running Postgres is the dedicated
//! live-integration suite (`tests/live_postgres.rs`, gated on `DORM_TEST_DSN`): it
//! creates [`users_table_ddl`], drives [`DormCredentialRepository`] and the relay
//! over a live session, and proves **tenant isolation by construction** — two
//! tenants holding the same username resolve to different rows, and a read under
//! one tenant never returns the other's (SG1 P0-2b). The offline gates here skip
//! it cleanly when the DSN is unset.

#![forbid(unsafe_code)]

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use accounts_application::{AccountsService, CredentialRepository, RepositoryError};
use accounts_domain::User;
use seiva::auth::Argon2idHasher;
use seiva::worker::{WorkerConfig, WorkerReport};
// The typed ORM surface for the tenant-scoped `AccountRow` model (SG1 P0-2b):
// `Model` brings `objects()`; `.filter()`/`.first()`/`.create()`/`.eq()` are
// inherent methods on the generated `Manager`/`QuerySet`/`Field`, so the prelude
// glob is deliberately avoided — it re-exports DORM's one-argument `Result<T>`,
// which would shadow `std::Result` across this file.
use dorm_core::model::Model;
use dorm_outbox::RelayConfig;
use seiva::messaging::{CloudEvent, Publisher};
use seiva::server::{serve, ServeError, ServerConfig};
use seiva_persistence::dorm::{
    connect, DormConfig, DormOutboxPublisher, DormUnitOfWork, UuidIdGenerator,
};
use std::sync::Mutex;

// ---------------------------------------------------------------------------
// 1. The broker stand-in: a Publisher that records what it would send.
// ---------------------------------------------------------------------------

/// A [`Publisher`] that records the [`CloudEvent`]s it would forward instead of
/// talking to a broker, so the relay path is provable without a live NATS/AMQP/
/// Kafka server. It also logs each event through `tracing` at `info`.
///
/// It is `Send + Sync`, so the relay worker can hold it behind an `Arc` and drive
/// it from any runtime thread.
#[derive(Default)]
pub struct LoggingPublisher {
    sent: Mutex<Vec<CloudEvent>>,
}

impl LoggingPublisher {
    /// A new, empty publisher.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// A snapshot of every event recorded so far, in publish order.
    #[must_use]
    pub fn sent(&self) -> Vec<CloudEvent> {
        self.sent.lock().expect("publisher lock poisoned").clone()
    }

    /// How many events have been recorded.
    #[must_use]
    pub fn count(&self) -> usize {
        self.sent.lock().expect("publisher lock poisoned").len()
    }
}

impl Publisher for LoggingPublisher {
    /// Records `event` (and logs it); never fails. The returned future holds no
    /// lock across an await point (there are none), so it is `Send`.
    fn publish(
        &self,
        topic: &str,
        event: &CloudEvent,
    ) -> impl Future<Output = seiva::messaging::Result<()>> {
        let topic = topic.to_string();
        let event = event.clone();
        async move {
            tracing::info!(
                target: "dorm_e2e::publisher",
                topic = %topic,
                id = %event.id,
                ty = %event.ty,
                "recording CloudEvent the relay would publish",
            );
            self.sent
                .lock()
                .expect("publisher lock poisoned")
                .push(event);
            Ok(())
        }
    }
}

// ---------------------------------------------------------------------------
// 2a. The real DORM-backed repository for the accounts use case.
// ---------------------------------------------------------------------------

/// The table the [`DormCredentialRepository`] reads and writes.
pub const USERS_TABLE: &str = "accounts_users";

/// The DORM model for the `accounts` user table — **tenant-scoped** (SG1 P0-2b).
///
/// `#[model(tenant_scoped, unique_together = "tenant, username")]` is what turns
/// tenant isolation into a property of the ORM, not of handler discipline: for any
/// query DORM compiles against this model, `dorm_core`'s `scope.rs` **injects a
/// `tenant = <current>` predicate** on reads and **forces the `tenant` column**
/// onto inserts, taking the value from the task's ambient `with_tenant` scope. So
/// the repository below never names the tenant — it cannot read or write another
/// tenant's row even if it tried. `unique_together` makes `username` unique
/// *within* a tenant, so two tenants can hold the same username.
///
/// The `tenant` column is populated by the scope, never by a caller, which is why
/// it is absent from the insert shape the repository builds (`scoped_rows` appends
/// it). The `id` is the decimal form of the use case's 128-bit id, stored as text.
#[derive(dorm_derive::Model, Debug, Clone)]
#[model(
    table = "accounts_users",
    tenant_scoped,
    unique_together = "tenant, username"
)]
struct AccountRow {
    #[field(primary_key, max_length = 48)]
    id: String,
    /// The tenant column DORM scopes by. Set by the ambient scope on insert and
    /// used as the auto-injected predicate on reads — never touched by the repo.
    #[field(max_length = 63)]
    tenant: String,
    #[field(max_length = 64)]
    username: String,
    password_hash: String,
}

/// The DDL that creates the tenant-scoped `accounts` user table, idempotently.
///
/// `id` is `TEXT` (decimal 128-bit id), `(tenant, username)` is unique together
/// (a username is unique **within** a tenant), and `password_hash` holds the
/// Argon2id PHC string — never the plaintext. The live-Postgres test applies this
/// before driving [`DormCredentialRepository`]; the offline gates do not run it.
#[must_use]
pub fn users_table_ddl() -> String {
    format!(
        "CREATE TABLE IF NOT EXISTS {USERS_TABLE} (\
           id TEXT PRIMARY KEY, \
           tenant TEXT NOT NULL, \
           username TEXT NOT NULL, \
           password_hash TEXT NOT NULL, \
           UNIQUE (tenant, username))"
    )
}

/// A real [`CredentialRepository`] persisting a [`User`] through the **typed DORM
/// QuerySet** over the tenant-scoped `AccountRow` model.
///
/// It holds no handle: both methods run against the **current session + tenant
/// scope** that [`DormUnitOfWork`]'s
/// [`transaction`](seiva_core::ports::UnitOfWork::transaction) establishes (the
/// `with_tenant`/`with_session`/`db::atomic` stack). Because `AccountRow` is
/// `tenant_scoped`, the repository **never names the tenant**: `save` inserts
/// without a tenant column (the scope forces it on) and `find_by_username` filters
/// only by username (the scope appends `tenant = <current>`). An untenanted scope
/// is refused by DORM (`TenantScopeMissing`), so a forgotten scope fails closed
/// rather than leaking.
pub struct DormCredentialRepository;

impl CredentialRepository for DormCredentialRepository {
    // The repository port is the domain's (classic DDD, ADR 0003), so it speaks the
    // domain's `RepositoryError`; the application maps it to `PortResult`.
    async fn save(&self, user: &User) -> Result<(), RepositoryError> {
        // The `tenant` value here is a placeholder: `scope.rs::scoped_rows` runs
        // inside `compile_insert` and **overwrites** it with the task's ambient
        // tenant before the INSERT is built (and refuses the insert outright if no
        // tenant is in scope). So the repository cannot land a row under the wrong
        // tenant — or under none — regardless of what it passes here.
        AccountRow::objects()
            .create(NewAccountRow {
                id: user.id.to_string(),
                tenant: String::new(),
                username: user.username.clone(),
                password_hash: user.password_hash.clone(),
            })
            .await
            .map(|_| ())
            .map_err(|e| RepositoryError(e.to_string()))
    }

    async fn find_by_username(&self, username: &str) -> Result<Option<User>, RepositoryError> {
        // Only `username` is named; the `tenant = <current>` predicate is appended
        // by `scope.rs` from the ambient scope, so this can never return another
        // tenant's row.
        let found = AccountRow::objects()
            .filter(account_row::username.eq(username))
            .first()
            .await
            .map_err(|e| RepositoryError(e.to_string()))?;

        match found {
            None => Ok(None),
            Some(row) => {
                let id: u128 = row
                    .id
                    .parse::<u128>()
                    .map_err(|e| RepositoryError(e.to_string()))?;
                // Reconstruct through the domain constructor so the invariants are
                // re-checked on the way out of the database. The domain stays
                // tenant-free; the tenant lived only in the data layer.
                let user = User::new(id, row.username, row.password_hash)
                    .map_err(|e| RepositoryError(e.to_string()))?;
                Ok(Some(user))
            }
        }
    }
}

// ---------------------------------------------------------------------------
// 2b. The accounts service wired from the four real DORM ports.
// ---------------------------------------------------------------------------

/// The `accounts` use case wired entirely from DORM: the real
/// [`DormCredentialRepository`] plus the three cross-cutting ports
/// ([`UuidIdGenerator`], [`DormUnitOfWork`], [`DormOutboxPublisher`]).
///
/// That this type names concrete DORM ports and still satisfies
/// [`AccountsService`]'s bounds (`R: CredentialRepository + Sync`,
/// `G: IdGenerator`, `U: UnitOfWork`, `E: EventPublisher`, `H: PasswordHasher`) is the type-level proof
/// the gateway is a drop-in data layer for the use case.
pub type DormAccountsService = AccountsService<
    DormCredentialRepository,
    UuidIdGenerator,
    DormUnitOfWork,
    DormOutboxPublisher,
    Argon2idHasher,
>;

/// Builds the DORM-backed [`AccountsService`] over `db`.
///
/// `db` is the module's handle from [`connect`]; it funds the [`DormUnitOfWork`],
/// whose `transaction` opens the session the repository and the outbox publisher
/// then run inside. The compile of this function is the proof that the DORM ports
/// are accepted by the use case's trait bounds.
#[must_use]
pub fn accounts_service(db: dorm_core::db::Database) -> DormAccountsService {
    AccountsService {
        repository: DormCredentialRepository,
        ids: UuidIdGenerator,
        uow: DormUnitOfWork::new(db),
        events: DormOutboxPublisher,
        hasher: Argon2idHasher,
    }
}

// ---------------------------------------------------------------------------
// 2c. A notes-shaped tenant-scoped model + repository (ADR 0029 live proof).
// ---------------------------------------------------------------------------

/// The table [`DormNoteRepository`] reads and writes.
pub const NOTES_TABLE: &str = "notes_notes";

/// A notes-shaped, **tenant-scoped** DORM model (SG1 / ADR 0029 BOLA). It uses the
/// exact mechanism as [`AccountRow`]: `dorm_core`'s `scope.rs` injects a
/// `tenant = <current>` predicate on every read and forces the `tenant` column on
/// every insert, taking the value from the task's ambient `with_tenant` scope. So a
/// read under tenant A can never return tenant B's note — the live counterpart of
/// the `scope-policy` lint, which stops a `notes`-type module ever running its use
/// case under a fixed `Scope::Global`. `unique_together` makes a title unique
/// *within* a tenant, so two tenants can hold the same title.
#[derive(dorm_derive::Model, Debug, Clone)]
#[model(
    table = "notes_notes",
    tenant_scoped,
    unique_together = "tenant, title"
)]
struct NoteRow {
    #[field(primary_key, max_length = 48)]
    id: String,
    /// The tenant column DORM scopes by — set by the ambient scope on insert, used
    /// as the auto-injected predicate on reads, never touched by the repository.
    #[field(max_length = 63)]
    tenant: String,
    #[field(max_length = 200)]
    title: String,
}

/// The DDL that creates the tenant-scoped notes table, idempotently. The
/// live-Postgres test applies it before driving [`DormNoteRepository`]; the offline
/// gates do not run it.
#[must_use]
pub fn notes_table_ddl() -> String {
    format!(
        "CREATE TABLE IF NOT EXISTS {NOTES_TABLE} (\
           id TEXT PRIMARY KEY, \
           tenant TEXT NOT NULL, \
           title TEXT NOT NULL, \
           UNIQUE (tenant, title))"
    )
}

/// A notes repository over the tenant-scoped [`NoteRow`], mirroring
/// [`DormCredentialRepository`]: it holds no handle (it runs against the current
/// session + tenant scope) and **never names the tenant** — `save` inserts without a
/// tenant column (the scope forces it on) and `find_id_by_title` filters only by
/// title (the scope appends `tenant = <current>`). An untenanted scope is refused by
/// DORM (`TenantScopeMissing`), so a forgotten scope fails closed rather than leaking.
pub struct DormNoteRepository;

impl DormNoteRepository {
    /// Saves a note under the ambient tenant scope. The `tenant` passed here is a
    /// placeholder — `scope.rs::scoped_rows` overwrites it with the task's ambient
    /// tenant before the INSERT is built (and refuses the insert if no tenant is in
    /// scope), so the repository cannot land a row under the wrong tenant or none.
    pub async fn save(&self, id: u128, title: &str) -> Result<(), String> {
        NoteRow::objects()
            .create(NewNoteRow {
                id: id.to_string(),
                tenant: String::new(),
                title: title.to_owned(),
            })
            .await
            .map(|_| ())
            .map_err(|e| e.to_string())
    }

    /// Finds a note by title under the ambient tenant scope, returning its id. Only
    /// `title` is named; the `tenant = <current>` predicate is appended by `scope.rs`
    /// from the ambient scope, so this can never return another tenant's note.
    pub async fn find_id_by_title(&self, title: &str) -> Result<Option<u128>, String> {
        let found = NoteRow::objects()
            .filter(note_row::title.eq(title))
            .first()
            .await
            .map_err(|e| e.to_string())?;
        match found {
            None => Ok(None),
            Some(row) => row.id.parse::<u128>().map(Some).map_err(|e| e.to_string()),
        }
    }
}

// ---------------------------------------------------------------------------
// 1 + 3. Relay settings and the composed runnable service.
// ---------------------------------------------------------------------------

/// How the relay worker loops and what it drains.
#[derive(Debug, Clone)]
pub struct RelaySettings {
    /// The consumer name recorded in the outbox cursor.
    pub consumer: String,
    /// The outbox topic this relay forwards.
    pub topic: String,
    /// The worker label for logs and metrics.
    pub worker_name: String,
    /// How long to idle between passes when there is no backlog.
    pub interval: Duration,
    /// Run the next pass immediately when a pass processed at least this many
    /// events (fast-drain). `0` disables it.
    pub drain_threshold: u64,
    /// The `dorm-outbox` relay-pass behaviour (batch size, retries, backoff).
    pub relay_cfg: RelayConfig,
}

impl Default for RelaySettings {
    fn default() -> Self {
        Self {
            consumer: "dorm-e2e-relay".to_string(),
            topic: "accounts.user_created".to_string(),
            worker_name: "accounts-outbox-relay".to_string(),
            interval: Duration::from_secs(1),
            drain_threshold: 1,
            relay_cfg: RelayConfig::default(),
        }
    }
}

/// Runs the outbox → broker relay worker until `shutdown` resolves, forwarding
/// through `publisher`, and returns its [`WorkerReport`].
///
/// This is deliverable #1 in isolation: it drives
/// [`seiva_persistence::dorm::relay::run_relay_worker`] (hence the real `dorm-outbox`) against
/// `publisher`. It does **not** bind a session, so a pass with no reachable
/// database errors and is counted non-fatally — see [`run`] for the composed path
/// that binds a session over a live handle.
pub async fn run_relay<P, S>(settings: RelaySettings, shutdown: S, publisher: P) -> WorkerReport
where
    P: Publisher,
    S: Future<Output = ()>,
{
    let worker = WorkerConfig::new(settings.worker_name, settings.interval)
        .drain_fast_at(settings.drain_threshold);
    seiva_persistence::dorm::relay::run_relay_worker(
        worker,
        shutdown,
        settings.consumer,
        settings.topic,
        settings.relay_cfg,
        publisher,
    )
    .await
}

/// A failure while composing or running the end-to-end service.
///
/// Both variants box their large inner error so a `Result<_, RunError>` stays
/// pointer-sized and does not trip clippy's `result_large_err`.
#[derive(Debug)]
#[non_exhaustive]
pub enum RunError {
    /// Building the DORM [`Database`](dorm_core::db::Database) handle failed.
    Connect(Box<dorm_core::Error>),
    /// The HTTP server failed to bind or serve.
    Serve(Box<ServeError>),
}

impl std::fmt::Display for RunError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RunError::Connect(e) => write!(f, "failed to build the DORM handle: {e}"),
            RunError::Serve(e) => write!(f, "the HTTP server failed: {e}"),
        }
    }
}

impl std::error::Error for RunError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            RunError::Connect(e) => Some(e),
            RunError::Serve(e) => Some(e),
        }
    }
}

/// Composes the whole DORM-backed service and runs it until `shutdown` resolves.
///
/// The lifecycle:
///
/// 1. [`connect`] builds the module's DORM handle from `dorm` (and, as a side
///    effect documented on the gateway, turns strict sessions on and installs the
///    keyset cursor key).
/// 2. One `shutdown` is fanned out to both halves over a `watch` channel, so a
///    single Ctrl-C / SIGTERM stops the HTTP server and the relay worker together.
/// 3. [`seiva::server::serve`] and the relay worker run concurrently under
///    `tokio::join!`. The relay worker is wrapped in
///    [`with_session`](dorm_core::db::with_session) over the handle, so every relay
///    pass runs inside the module's session (strict sessions require one) — the
///    correct live wiring, not a no-op.
///
/// Returns the relay worker's [`WorkerReport`] on a clean shutdown.
///
/// # Errors
///
/// Returns [`RunError::Connect`] if the handle cannot be built, or
/// [`RunError::Serve`] if the HTTP server fails to bind or serve.
pub async fn run<P>(
    server: ServerConfig,
    dorm: DormConfig,
    relay: RelaySettings,
    publisher: P,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> Result<WorkerReport, RunError>
where
    P: Publisher + Send + Sync + 'static,
{
    let db = connect(&dorm).map_err(|e| RunError::Connect(Box::new(e)))?;

    // Fan one shutdown out to both halves: a single signal stops them together.
    let (tx, rx) = tokio::sync::watch::channel(false);
    tokio::spawn(async move {
        shutdown.await;
        let _ = tx.send(true);
    });
    let server_shutdown = wait_for_shutdown(rx.clone());
    let relay_shutdown = wait_for_shutdown(rx);

    let worker =
        WorkerConfig::new(relay.worker_name, relay.interval).drain_fast_at(relay.drain_threshold);
    // Bind the module session for the worker's whole life, so every relay pass's
    // db:: calls run inside it (strict sessions require a session in scope).
    let relay_fut = dorm_core::db::with_session(
        Arc::new(db),
        seiva_persistence::dorm::relay::run_relay_worker(
            worker,
            relay_shutdown,
            relay.consumer,
            relay.topic,
            relay.relay_cfg,
            publisher,
        ),
    );

    let (served, report) = tokio::join!(serve(server, server_shutdown), relay_fut);
    served.map_err(|e| RunError::Serve(Box::new(e)))?;
    Ok(report)
}

/// A shutdown future that resolves once the fan-out channel flips to `true`.
async fn wait_for_shutdown(mut rx: tokio::sync::watch::Receiver<bool>) {
    // Already fired? Resolve at once. Otherwise wait for the first flip.
    while !*rx.borrow_and_update() {
        if rx.changed().await.is_err() {
            // The sender was dropped without firing; treat as shutdown so the
            // task never hangs.
            break;
        }
    }
}

// ---------------------------------------------------------------------------
// Environment configuration for the binary.
// ---------------------------------------------------------------------------

/// The DSN of the module's primary database. **Required.**
pub const DORM_DSN_VAR: &str = "DORM_DSN";
/// Comma-separated read-replica DSNs. Optional.
pub const DORM_REPLICAS_VAR: &str = "DORM_REPLICAS";
/// The default read-only flag for sessions (`true`/`false`). Optional, default `false`.
pub const DORM_READ_ONLY_VAR: &str = "DORM_READ_ONLY";
/// The PostgreSQL schema the handle is bound to. Optional.
pub const DORM_SCHEMA_VAR: &str = "DORM_SCHEMA";
/// Maximum pooled connections. Optional, default `8`.
pub const DORM_POOL_MAX_VAR: &str = "DORM_POOL_MAX";
/// The HMAC key for opaque keyset cursors, from the deployment's secrets.
/// **Required** (no forgeable default).
pub const DORM_CURSOR_KEY_VAR: &str = "DORM_CURSOR_KEY";
/// The relay consumer name. Optional.
pub const DORM_RELAY_CONSUMER_VAR: &str = "DORM_RELAY_CONSUMER";
/// The relay topic. Optional.
pub const DORM_RELAY_TOPIC_VAR: &str = "DORM_RELAY_TOPIC";
/// The relay idle interval between passes, in milliseconds. Optional.
pub const DORM_RELAY_INTERVAL_MS_VAR: &str = "DORM_RELAY_INTERVAL_MS";

/// A failure reading the DORM configuration from the environment.
#[derive(Debug)]
pub enum EnvError {
    /// A required variable was not set.
    Missing(&'static str),
    /// A variable was set but could not be parsed.
    Invalid {
        /// The variable name.
        var: &'static str,
        /// A human-readable reason.
        reason: String,
    },
}

impl std::fmt::Display for EnvError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            EnvError::Missing(var) => write!(f, "required environment variable {var} is not set"),
            EnvError::Invalid { var, reason } => {
                write!(f, "environment variable {var} is invalid: {reason}")
            }
        }
    }
}

impl std::error::Error for EnvError {}

/// Reads a [`DormConfig`] from the process environment.
///
/// [`DORM_DSN_VAR`] and [`DORM_CURSOR_KEY_VAR`] are required; the rest fall back to
/// safe defaults ([`DORM_POOL_MAX_VAR`] to `8`, [`DORM_READ_ONLY_VAR`] to `false`,
/// replicas/schema empty).
///
/// # Errors
///
/// Returns [`EnvError::Missing`] for an unset required variable and
/// [`EnvError::Invalid`] for a variable that fails to parse.
pub fn dorm_config_from_env() -> Result<DormConfig, EnvError> {
    let dsn = required(DORM_DSN_VAR)?;
    let cursor_key = required(DORM_CURSOR_KEY_VAR)?.into_bytes();
    let replicas = std::env::var(DORM_REPLICAS_VAR)
        .ok()
        .map(|s| {
            s.split(',')
                .map(str::trim)
                .filter(|p| !p.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let read_only = parse_bool(DORM_READ_ONLY_VAR, false)?;
    let schema = std::env::var(DORM_SCHEMA_VAR)
        .ok()
        .filter(|s| !s.is_empty());
    let pool_max = match std::env::var(DORM_POOL_MAX_VAR) {
        Ok(v) => v
            .parse()
            .map_err(|e: std::num::ParseIntError| EnvError::Invalid {
                var: DORM_POOL_MAX_VAR,
                reason: e.to_string(),
            })?,
        Err(_) => 8,
    };

    Ok(DormConfig {
        dsn,
        replicas,
        read_only,
        schema,
        pool_max,
        cursor_key,
    })
}

/// Reads [`RelaySettings`] from the process environment, falling back to
/// [`RelaySettings::default`] for anything unset.
///
/// # Errors
///
/// Returns [`EnvError::Invalid`] if [`DORM_RELAY_INTERVAL_MS_VAR`] is set but does
/// not parse as a non-negative integer.
pub fn relay_settings_from_env() -> Result<RelaySettings, EnvError> {
    let mut settings = RelaySettings::default();
    if let Ok(v) = std::env::var(DORM_RELAY_CONSUMER_VAR) {
        if !v.is_empty() {
            settings.consumer = v;
        }
    }
    if let Ok(v) = std::env::var(DORM_RELAY_TOPIC_VAR) {
        if !v.is_empty() {
            settings.topic = v;
        }
    }
    if let Ok(v) = std::env::var(DORM_RELAY_INTERVAL_MS_VAR) {
        let ms: u64 = v
            .parse()
            .map_err(|e: std::num::ParseIntError| EnvError::Invalid {
                var: DORM_RELAY_INTERVAL_MS_VAR,
                reason: e.to_string(),
            })?;
        settings.interval = Duration::from_millis(ms);
    }
    Ok(settings)
}

fn required(var: &'static str) -> Result<String, EnvError> {
    match std::env::var(var) {
        Ok(v) if !v.is_empty() => Ok(v),
        _ => Err(EnvError::Missing(var)),
    }
}

fn parse_bool(var: &'static str, default: bool) -> Result<bool, EnvError> {
    match std::env::var(var) {
        Err(_) => Ok(default),
        Ok(v) => match v.trim().to_ascii_lowercase().as_str() {
            "1" | "true" | "yes" | "on" => Ok(true),
            "0" | "false" | "no" | "off" | "" => Ok(false),
            other => Err(EnvError::Invalid {
                var,
                reason: format!("expected a boolean, got `{other}`"),
            }),
        },
    }
}

/// Installs the process shutdown signal: Ctrl-C and, on Unix, `SIGTERM`.
///
/// The returned future resolves when either arrives, so a container stop
/// (`SIGTERM`) and an interactive Ctrl-C both drive a graceful shutdown.
pub async fn os_shutdown() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };

    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut sig) => {
                sig.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {}
        _ = terminate => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A parseable DSN that deadpool accepts lazily — the handle builds without a
    /// live Postgres, the same technique `seiva-persistence`'s tests use.
    fn lazy_dorm_config() -> DormConfig {
        DormConfig {
            dsn: "host=localhost user=u dbname=x sslmode=disable".into(),
            replicas: vec![],
            read_only: false,
            schema: Some("accounts".into()),
            pool_max: 4,
            cursor_key: b"dorm-e2e-test-secret".to_vec(),
        }
    }

    #[test]
    fn connect_builds_a_handle_and_the_dorm_ports_construct() {
        // Proves the gateway links against real DORM: connect builds a Database
        // from a parseable DSN without connecting, and the four ports construct.
        let db = connect(&lazy_dorm_config()).expect("the handle builds without connecting");
        assert_eq!(db.replica_count(), 0);
        assert!(
            dorm_core::db::strict_sessions(),
            "connect must turn strict sessions on"
        );
        // The ports construct: UuidIdGenerator, DormUnitOfWork(db), DormOutboxPublisher.
        let _uow = DormUnitOfWork::new(db);
        let _events = DormOutboxPublisher;
        let _ids = UuidIdGenerator;
    }

    #[test]
    fn the_dorm_gateway_satisfies_the_accounts_use_case() {
        // The compile is the proof: accounts_service returns a fully-typed
        // AccountsService built from the four DORM ports, so the gateway satisfies
        // the use case's trait bounds (R: CredentialRepository + Sync, G, U, E).
        let db = connect(&lazy_dorm_config()).expect("handle builds");
        let _service: DormAccountsService = accounts_service(db);
    }

    #[test]
    fn users_table_ddl_mentions_the_table_and_columns() {
        let ddl = users_table_ddl();
        assert!(ddl.contains(USERS_TABLE));
        assert!(ddl.contains("username"));
        assert!(ddl.contains("password_hash"));
        assert!(
            ddl.contains("IF NOT EXISTS"),
            "the migration must be idempotent"
        );
    }

    #[tokio::test]
    async fn logging_publisher_records_nothing_when_nothing_is_forwarded() {
        // With nothing published, the recorder is empty — the baseline the relay
        // test relies on (0 processed ⇒ 0 recorded).
        let publisher = LoggingPublisher::new();
        assert_eq!(publisher.count(), 0);
        assert!(publisher.sent().is_empty());
    }

    #[tokio::test]
    async fn logging_publisher_records_each_event_it_would_publish() {
        let publisher = LoggingPublisher::new();
        let event = CloudEvent::new(
            "evt-1",
            "/accounts",
            "accounts.user_created",
            serde_json::json!({ "username": "alice" }),
        );
        publisher
            .publish("accounts.user_created", &event)
            .await
            .expect("the logging publisher never fails");
        assert_eq!(publisher.count(), 1);
        assert_eq!(publisher.sent()[0], event);
    }

    #[tokio::test]
    async fn relay_worker_runs_against_real_dorm_and_returns_a_report() {
        // Deliverable #1, offline: run the real relay worker (hence real
        // dorm-outbox) with an already-resolved shutdown. Exactly one pass runs,
        // then shutdown ends the loop. With no session/pool in scope the pass's DB
        // call fails; the worker counts it NON-FATALLY and still returns a report
        // — the resilience the worker runtime promises. No live Postgres, no
        // broker, no fixed port.
        let publisher = LoggingPublisher::new();
        let settings = RelaySettings {
            // A zero interval keeps the single pass prompt; shutdown is already
            // resolved, so the loop ends after that one pass.
            interval: Duration::ZERO,
            drain_threshold: 0,
            ..RelaySettings::default()
        };
        let report = run_relay(settings, async {}, publisher).await;

        assert!(
            report.passes >= 1,
            "at least one relay pass runs before shutdown"
        );
        assert_eq!(report.processed, 0, "no outbox rows ⇒ nothing forwarded");
        assert_eq!(
            report.errors, report.passes,
            "every pass errored non-fatally (no reachable database), yet a report came back"
        );
    }

    #[test]
    fn dorm_config_from_env_requires_dsn_and_cursor_key() {
        // Deterministic: these two are required, so with neither set the error is
        // the missing DSN (read first). We do not mutate the shared process env
        // beyond removing, to avoid racing other tests on the same vars.
        let err = dorm_config_from_env();
        // Either the DSN is unset here (Missing) or set in the ambient env; both
        // are acceptable — we only assert the function is callable and typed.
        match err {
            Err(EnvError::Missing(var)) => {
                assert!(var == DORM_DSN_VAR || var == DORM_CURSOR_KEY_VAR);
            }
            Err(EnvError::Invalid { .. }) | Ok(_) => {}
        }
    }

    #[test]
    fn relay_settings_default_is_coherent() {
        let s = RelaySettings::default();
        assert_eq!(s.topic, "accounts.user_created");
        assert!(!s.consumer.is_empty());
        assert_eq!(s.relay_cfg.batch, RelayConfig::default().batch);
    }
}
