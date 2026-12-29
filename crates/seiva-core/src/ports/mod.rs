//! Trait-only ports the application layer codes against.
//!
//! A module's `application` crate depends on this crate — never on
//! `seiva` — to declare the outbound capabilities a use case needs.
//! The `infrastructure` crate wires concrete implementations (over sqlx,
//! say); the framework resolves them at composition time. Keeping this
//! crate free of any runtime, macro or data layer is what lets the application
//! layer stay independent of both the framework and the ORM.
//!
//! This is the first cut of the boundary; its exact shape is fixed by the Seiva
//! core ADR. The ports below are the ones a module relies on:
//! [`UnitOfWork`], [`EventPublisher`], [`Clock`], [`IdGenerator`] and the durable
//! [`IdempotencyStore`] (ADR 0011), plus the analytical read port
//! [`AnalyticalQueries`] (ADR 0057).

use async_trait::async_trait;

mod analytics;
pub use analytics::{AnalyticalQueries, Answer, Question, RaggedAnswer, Value};

mod audit_chain;
pub use audit_chain::{
    audit_canonical, verify_chain, AuditBreak, AuditChain, AuditChainLog, AuditVerification,
    ChainedAuditEntry, Sha256Fn, AUDIT_CHAIN_FORMAT, AUDIT_GENESIS,
};
use std::future::Future;
use std::pin::Pin;
use std::time::{Duration, SystemTime};

/// The error any port may surface, kept opaque and dependency-free: a boxed
/// std error so this crate carries no error library. Adapters map their
/// concrete errors (a DB error, a broker error) into this at the boundary, so
/// the application layer sees one uniform failure type.
pub type BoxError = Box<dyn std::error::Error + Send + Sync + 'static>;

/// Result returned by every port.
pub type PortResult<T> = Result<T, BoxError>;

/// A 128-bit opaque identifier. Rendered as a UUID or ULID by the framework and
/// by adapters; this crate stays free of a UUID dependency so the boundary
/// imposes no identifier library on downstream code.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Id(pub [u8; 16]);

impl std::fmt::Debug for Id {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Id({})", hex16(&self.0))
    }
}

/// A stable, deterministic 128-bit id for a textual key, so the same
/// `(scope, key)` always yields the same id across runs and platforms — the Odoo
/// "external id" without a mapping table.
///
/// `scope` is conventionally `"<module>.<resource>"` (a seed row) or
/// `"scim.user"` (a directory resource), and `key` the caller's stable textual
/// key — a seed row's `id` column, or an identity provider's `externalId`. The hash is FNV-1a over `scope`, a `0x1f` separator and `key`, so
/// `("a.b", "c")` and `("a", "b.c")` never collide. Pure integer arithmetic, so it
/// is reproducible everywhere (no `rand`, no platform hasher).
#[must_use]
pub fn external_id(scope: &str, key: &str) -> Id {
    // FNV-1a, 128-bit.
    const OFFSET: u128 = 0x6c62_272e_07bb_0142_62b8_2175_6295_c58d;
    const PRIME: u128 = 0x0000_0000_0100_0000_0000_0000_0000_013b;
    let mut hash = OFFSET;
    for &byte in scope
        .as_bytes()
        .iter()
        .chain(std::iter::once(&0x1f))
        .chain(key.as_bytes())
    {
        hash ^= u128::from(byte);
        hash = hash.wrapping_mul(PRIME);
    }
    Id(hash.to_be_bytes())
}

fn hex16(bytes: &[u8; 16]) -> String {
    let mut s = String::with_capacity(32);
    for b in bytes {
        s.push(char::from_digit((b >> 4) as u32, 16).unwrap());
        s.push(char::from_digit((b & 0x0f) as u32, 16).unwrap());
    }
    s
}

/// The tenant a unit of work is bound to (SG1, ADR 0021 of the data layer).
///
/// An opaque, non-empty identifier for one tenant. It is deliberately a distinct
/// type — not a bare `String`/`Option<String>` — so the data-layer gateway can
/// make the tenant **impossible to forget**: a session is opened for a [`Scope`],
/// and a [`Scope`] is either a `TenantId` or an explicit, audited
/// [`Scope::Global`]. There is no "no tenant" default to fall through.
///
/// This crate stays free of any data-layer dependency , so `TenantId` carries no ORM coupling; `seiva::orm` filters by it
/// at the edge.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct TenantId(String);

impl TenantId {
    /// Builds a tenant id from a non-empty string. Returns `None` for an empty or
    /// whitespace-only value, so an absent tenant can never masquerade as one.
    #[must_use]
    pub fn new(value: impl Into<String>) -> Option<Self> {
        let value = value.into();
        if value.trim().is_empty() {
            None
        } else {
            Some(Self(value))
        }
    }

    /// The tenant id as a string slice.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Consumes the id, returning the owned string (used by adapters to bind it to
    /// the data layer).
    #[must_use]
    pub fn into_string(self) -> String {
        self.0
    }
}

impl std::fmt::Debug for TenantId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "TenantId({})", self.0)
    }
}

impl std::fmt::Display for TenantId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// The isolation scope a unit of work / session runs under (SG1).
///
/// Every data-layer session is opened for an **explicit** scope. The common case
/// is [`Tenant`](Scope::Tenant), which constrains every `tenant_scoped` model to
/// that tenant automatically (the predicate on reads/updates/deletes, the column
/// value on inserts) — a forgotten filter cannot cross tenants. The rare,
/// deliberate cross-tenant case is [`Global`](Scope::Global), which `seiva::orm`
/// records (it emits a `tracing` event),
/// so a global query is a visible choice on the record, never an accident.
///
/// `#[non_exhaustive]`: a consumer matches with a `_` arm, so a future scope kind
/// (e.g. an organisation tier above tenant) is a non-breaking addition.
#[derive(Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Scope {
    /// Constrain all `tenant_scoped` access to this tenant.
    Tenant(TenantId),
    /// Bypass tenant scoping deliberately (audited at the gateway). Use only for
    /// genuine cross-tenant admin/maintenance work.
    Global,
}

impl Scope {
    /// Convenience constructor: a tenant scope from a non-empty string, or `None`.
    #[must_use]
    pub fn tenant(value: impl Into<String>) -> Option<Self> {
        TenantId::new(value).map(Scope::Tenant)
    }

    /// The bound tenant, if this is a [`Tenant`](Scope::Tenant) scope.
    #[must_use]
    pub fn tenant_id(&self) -> Option<&TenantId> {
        match self {
            Scope::Tenant(t) => Some(t),
            Scope::Global => None,
        }
    }
}

impl std::fmt::Debug for Scope {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Scope::Tenant(t) => write!(f, "Scope::Tenant({t})"),
            Scope::Global => f.write_str("Scope::Global"),
        }
    }
}

/// Reads the current time. Injected so use cases are deterministic under test:
/// a fake clock returns a fixed instant with no real time involved.
pub trait Clock: Send + Sync {
    fn now(&self) -> SystemTime;
}

impl<T: Clock + ?Sized> Clock for std::sync::Arc<T> {
    fn now(&self) -> SystemTime {
        (**self).now()
    }
}

/// Mints new identifiers. Injected so a test double can hand out a predictable
/// sequence instead of random values.
pub trait IdGenerator: Send + Sync {
    fn new_id(&self) -> Id;
}

/// What a password hashing operation can refuse.
///
/// Kept deliberately small (a single owned message per variant) so that a
/// `Result<_, PasswordError>` returned by value stays well under clippy's
/// `result_large_err` threshold.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PasswordError {
    /// The Argon2id hashing operation failed.
    Hash(String),
    /// A stored PHC string could not be parsed (malformed or unsupported).
    Phc(String),
}

impl std::fmt::Display for PasswordError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PasswordError::Hash(m) => write!(f, "password hashing failed: {m}"),
            PasswordError::Phc(m) => write!(f, "invalid PHC hash string: {m}"),
        }
    }
}

impl std::error::Error for PasswordError {}

/// A password hashing backend — one algorithm that can hash a new password and
/// verify a stored PHC string it recognises. Implement this to add an algorithm
/// (bcrypt, scrypt, …) to a `seiva::auth::PasswordHashers` registry **without
/// editing the framework** — the extension point modelled on Django's `PASSWORD_HASHERS`.
pub trait PasswordHasher: Send + Sync {
    /// The PHC algorithm identifier this backend produces and recognises, e.g.
    /// `"argon2id"`.
    fn id(&self) -> &'static str;

    /// Hashes `password`, returning a storable PHC string.
    ///
    /// # Errors
    /// Returns [`PasswordError::Hash`] if the computation fails.
    fn hash(&self, password: &str) -> Result<String, PasswordError>;

    /// Whether this backend recognises (and so can [`verify`](Self::verify)) `phc`.
    fn identifies(&self, phc: &str) -> bool;

    /// Verifies `password` against a PHC string this backend recognises.
    ///
    /// # Errors
    /// Returns [`PasswordError::Phc`] if `phc` is malformed for this backend.
    fn verify(&self, password: &str, phc: &str) -> Result<bool, PasswordError>;

    /// Whether a hash this backend produced should be re-made because its
    /// parameters drifted from the backend's current defaults. Defaults to `false`.
    fn needs_rehash(&self, _phc: &str) -> bool {
        false
    }
}

/// Publishes a domain event. The payload is already serialized by the caller
/// (the interface layer owns the envelope format, e.g. CloudEvents); this port
/// only moves bytes to a topic, so no serialization library rides in here.
///
/// Whether the publish is transactional (outbox in the same transaction) or
/// best-effort is a property of the implementation and of `seiva.toml`, not of
/// this trait: the application layer asks to publish and the boundary decides
/// how the guarantee is kept.
#[async_trait]
pub trait EventPublisher: Send + Sync {
    async fn publish(&self, topic: &str, payload: &[u8]) -> PortResult<()>;
}

/// The transaction boundary — **scope-based** (ADR 0002, amended by ADR 0004 of
/// the data-layer gateway).
///
/// The application decides where a transaction begins and ends, one per use
/// case, by running the use-case body inside [`transaction`](UnitOfWork::transaction):
/// the data layer **commits if the body returns `Ok` and rolls back if it
/// returns `Err`**. Statements the body performs through the data layer join
/// this transaction. To publish an event only after a successful commit (the
/// outbox-relay wake), act on the `Ok` the call returns — no separate
/// `on_commit` hook is needed.
///
/// Scope-based rather than handle-based (`begin`/`commit`) because the
/// body is then the whole transaction: nobody can forget the `commit()`, or return
/// between the two. Used generically (a handler is
/// generic over its ports), so this trait need not be object-safe.
pub trait UnitOfWork: Send + Sync {
    /// Runs `work` in a transaction **bound to `scope`** (SG1), committing on `Ok`
    /// and rolling back on `Err`.
    ///
    /// `scope` is a **required** argument, not a default: every transaction names
    /// the tenant it runs for ([`Scope::Tenant`]) or the deliberate, audited
    /// cross-tenant case ([`Scope::Global`]). A data-layer implementation that
    /// enforces tenant isolation (`seiva::orm`) constrains every
    /// `tenant_scoped` statement the body runs to this scope automatically, so a
    /// forgotten filter cannot cross tenants — and the caller cannot forget to
    /// choose, because the compiler requires the argument. A tenant-scoped handler
    /// derives the scope from the request's authenticated tenant (`Ctx`), failing
    /// closed when none is present.
    ///
    /// Returns a **boxed `Send` future** (`Pin<Box<dyn Future + Send>>`). The
    /// `Send` bound is part of the contract, so a use case that awaits it stays
    /// `Send` in a generic async context — an HTTP handler drives it directly,
    /// with no `spawn_blocking` offload. Boxing (one allocation per transaction,
    /// negligible against a database round-trip) erases the opaque future type,
    /// which also sidesteps the higher-ranked-lifetime inference limits an
    /// `impl Future` return hits with the generic `work` closure.
    fn transaction<'a, T, F, Fut>(
        &'a self,
        scope: Scope,
        work: F,
    ) -> Pin<Box<dyn Future<Output = PortResult<T>> + Send + 'a>>
    where
        F: FnOnce() -> Fut + Send + 'a,
        Fut: Future<Output = PortResult<T>> + Send + 'a,
        T: Send + 'a;
}

/// What claiming an idempotency key found — the outcome of [`IdempotencyStore::begin`].
///
/// The key is already **scoped** by the caller (tenant + identity + operation +
/// version folded in) before it reaches the store, so two tenants' keys can never
/// collide here. The `fingerprint` the caller passes alongside pins the key to one
/// request's semantically-relevant bytes; reusing the key with a different
/// fingerprint is [`Mismatch`](IdempotencyOutcome::Mismatch) and must not execute.
///
/// `#[non_exhaustive]`: a consumer matches with a `_` arm, so a future outcome is a
/// non-breaking addition.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum IdempotencyOutcome {
    /// First claim: the caller performs the effect, then calls
    /// [`finish`](IdempotencyStore::finish) with the response to persist.
    Fresh,
    /// Already completed: the stored response bytes — return them, perform **no**
    /// effect. (The caller owns the encoding; the store moves opaque bytes.)
    Replay(Vec<u8>),
    /// A concurrent claim of the same key is still in flight: the caller waits a
    /// bounded time or answers a conflict (`409`/`425`), never executing twice.
    InProgress,
    /// The key was reused with a **different** fingerprint — the same key must
    /// mean the same operation. The caller answers `409` and does not execute.
    Mismatch,
}

/// A durable, distributed idempotency store — the reusable guarantee behind a
/// retried command, HTTP call, job or admin action (ADR 0011).
///
/// The base framework codes against this port and never against a specific
/// database: an adapter (the sqlx layer, say) provides the durability and the
/// cross-replica atomicity. The contract:
///
/// - [`begin`](Self::begin) atomically claims `scoped_key` for a request
///   fingerprinted `fingerprint`, valid for `ttl`. It is the only arbiter of
///   concurrency — a durable uniqueness/CAS, not an in-memory lock — so two
///   replicas racing the same key resolve to exactly one [`Fresh`](IdempotencyOutcome::Fresh).
/// - The caller performs the effect only on `Fresh`, then calls
///   [`finish`](Self::finish) with the response. For true atomicity the
///   reservation, the domain mutation and the outbox write run in **one**
///   transaction, so a committed key always has its effect and vice versa.
/// - [`finish`](Self::finish) persists the response so a later `begin` replays it
///   without re-executing.
#[async_trait]
pub trait IdempotencyStore: Send + Sync {
    /// Claims `scoped_key` for `fingerprint`, valid `ttl`. See [`IdempotencyOutcome`].
    async fn begin(
        &self,
        scoped_key: &str,
        fingerprint: &str,
        ttl: Duration,
    ) -> PortResult<IdempotencyOutcome>;

    /// Persists `response` for `scoped_key` and marks it completed, so a later
    /// [`begin`](Self::begin) returns [`Replay`](IdempotencyOutcome::Replay).
    async fn finish(&self, scoped_key: &str, response: &[u8]) -> PortResult<()>;

    /// Releases a claim taken by [`begin`](Self::begin) that will **not** be
    /// [`finish`](Self::finish)ed, so a later `begin` for the same key is
    /// [`Fresh`](IdempotencyOutcome::Fresh) again instead of
    /// [`InProgress`](IdempotencyOutcome::InProgress).
    ///
    /// A caller invokes this when the effect it reserved the key for **failed**
    /// before `finish`: without it the orphaned `InProgress` claim makes every
    /// redelivery skip the effect until the TTL elapses, turning a transient
    /// handler error into a lost effect (ADR 0028 — the at-least-once direction).
    /// Where the reservation and the effect share one transaction, that
    /// transaction's rollback is the compensation and this is not needed; this is
    /// the compensating seam for stores/drivers that cannot wrap both in a single
    /// transaction (the in-process dispatcher over a non-transactional store).
    ///
    /// Releasing a key that is already finished, already absent, or never claimed
    /// is a no-op. The default is a no-op (returns `Ok`) for append-only stores
    /// that expire records some other way; such a store keeps the pre-ADR-0028
    /// skip-until-TTL behaviour until it overrides this.
    async fn abort(&self, scoped_key: &str) -> PortResult<()> {
        let _ = scoped_key;
        Ok(())
    }

    /// Best-effort **synchronous** release of an in-flight claim — the
    /// compensation seam for a caller that must release the claim from a context
    /// where the async [`abort`](Self::abort) cannot be awaited: a `Drop` guard
    /// running because the in-process dispatch future was **cancelled** between
    /// the effect and [`finish`](Self::finish).
    ///
    /// It closes the *cancellation* leg of the same leak [`abort`](Self::abort)
    /// closes on the *error* leg: without it, a claim taken by `begin` and then
    /// abandoned by a dropped future stays [`InProgress`](IdempotencyOutcome::InProgress)
    /// until the TTL, so every redelivery skips the effect — a transient
    /// cancellation turned into a lost effect (ADR 0028, the at-least-once
    /// direction).
    ///
    /// Releasing a key that is already finished, already absent, or never claimed
    /// is a no-op. The default is a no-op: a store whose claim is released some
    /// other way — a transactional store whose rollback compensates, or an
    /// append-only store that expires by TTL — needs nothing here; the
    /// non-transactional in-process store overrides it to drop the in-flight
    /// record. It is synchronous on purpose (a `Drop` cannot await), so an
    /// override **must not block**: it releases already-held in-memory/handle
    /// state and never performs IO.
    fn abort_blocking(&self, scoped_key: &str) {
        let _ = scoped_key;
    }

    /// Deletes records whose TTL has elapsed; returns how many. A scheduled
    /// worker calls this so the store does not grow without bound. The default is
    /// a no-op (returns `0`) for stores that expire records some other way.
    async fn purge_expired(&self) -> PortResult<u64> {
        Ok(0)
    }
}

/// An audit record of a sensitive — typically administrative — mutation
/// (ADR 0013): who did what, to which object, with what result, and a
/// correlation id. Field-level `details` are **redacted** of secrets before they
/// ever reach a sink (see [`AuditEntry::redacted`]); the full request body with
/// its secrets is never stored.
///
/// `#[non_exhaustive]`: build one from [`AuditEntry::default`] and set fields, never
/// by exhaustive literal, so a new audit field is a non-breaking addition.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct AuditEntry {
    /// The acting principal's subject (empty for anonymous).
    pub actor: String,
    /// The tenant the action was scoped to, if any.
    pub tenant: Option<String>,
    /// The operation, e.g. `"POST /v1/accounts/create_user"`.
    pub operation: String,
    /// The target object's id, when the handler knows it.
    pub object: Option<String>,
    /// The result, e.g. the HTTP status as a string (`"201"`, `"403"`).
    pub outcome: String,
    /// The request's correlation id, for tracing.
    pub request_id: Option<String>,
    /// Redacted field-level detail (never the full body, never a secret value).
    pub details: Vec<(String, String)>,
}

impl AuditEntry {
    /// Starts an entry for `actor` performing `operation` with the given `outcome`
    /// (e.g. an HTTP status as a string), then refined through the builder methods.
    /// Build entries this way, not by field literal: [`AuditEntry`] is
    /// `#[non_exhaustive]`, so a new field never breaks a caller.
    #[must_use]
    pub fn new(
        actor: impl Into<String>,
        operation: impl Into<String>,
        outcome: impl Into<String>,
    ) -> Self {
        Self {
            actor: actor.into(),
            operation: operation.into(),
            outcome: outcome.into(),
            ..Self::default()
        }
    }

    /// Scopes the entry to `tenant`.
    #[must_use]
    pub fn in_tenant(mut self, tenant: Option<impl Into<String>>) -> Self {
        self.tenant = tenant.map(Into::into);
        self
    }

    /// Records the target object's id.
    #[must_use]
    pub fn on_object(mut self, object: Option<impl Into<String>>) -> Self {
        self.object = object.map(Into::into);
        self
    }

    /// Attaches the request's correlation id.
    #[must_use]
    pub fn with_request_id(mut self, request_id: Option<impl Into<String>>) -> Self {
        self.request_id = request_id.map(Into::into);
        self
    }

    /// Appends one redactable detail pair (redaction happens in [`redacted`](Self::redacted)).
    #[must_use]
    pub fn with_detail(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.details.push((name.into(), value.into()));
        self
    }

    /// Returns the entry with every sensitive `details` value replaced by
    /// `"[redacted]"` ([`is_sensitive_field`]). Call this before recording so a
    /// password, hash, token or key can never land in the audit log.
    #[must_use]
    pub fn redacted(mut self) -> Self {
        for (name, value) in &mut self.details {
            if is_sensitive_field(name) {
                *value = "[redacted]".to_owned();
            }
        }
        self
    }
}

/// Whether a field name looks sensitive and so its value must be redacted from an
/// audit record or a log: passwords, hashes, tokens, keys, secrets, credentials
/// and authorization material (case-insensitive substring match — deliberately
/// broad, since over-redacting an audit detail is safe and under-redacting leaks).
#[must_use]
pub fn is_sensitive_field(name: &str) -> bool {
    const NEEDLES: &[&str] = &[
        "password",
        "passwd",
        "secret",
        "token",
        "hash",
        "apikey",
        "api_key",
        "credential",
        "authorization",
        "cookie",
        "private",
    ];
    let lower = name.to_ascii_lowercase();
    // A bare "key" is sensitive on its own, plus any of the needles as substrings.
    lower == "key" || NEEDLES.iter().any(|needle| lower.contains(needle))
}

/// A persistent sink for [`AuditEntry`] records (ADR 0013). The base framework
/// codes against this port; an adapter (the sqlx layer) persists the entries.
#[async_trait]
pub trait AuditSink: Send + Sync {
    /// Persists one audit entry. Called with an already-[`redacted`](AuditEntry::redacted)
    /// entry.
    async fn record(&self, entry: &AuditEntry) -> PortResult<()>;
}

/// A filter over the audit trail, read back from an [`AuditLog`] (ADR 0013) and
/// returned newest first. Every set field is **AND-combined**; a `None` or empty
/// field matches anything, so the default (all `None`, `limit` 0) asks for the most
/// recent [`DEFAULT_LIMIT`](AuditQuery::DEFAULT_LIMIT) entries.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AuditQuery {
    /// Match only entries by this actor subject (exact; empty/`None` = any).
    pub actor: Option<String>,
    /// Match only entries scoped to this tenant (exact; empty/`None` = any). The
    /// admin audit view is tenant-scoped, so a tenant operator reads only their own
    /// trail.
    pub tenant: Option<String>,
    /// Match only entries on this object id (exact; empty/`None` = any).
    pub object: Option<String>,
    /// Match only entries with this outcome, e.g. `"201"`/`"403"` (exact; empty/`None` = any).
    pub outcome: Option<String>,
    /// The maximum number of entries to return; `0` means
    /// [`DEFAULT_LIMIT`](AuditQuery::DEFAULT_LIMIT). An [`AuditLog`] must never return
    /// more than this, so a history view cannot ask for an unbounded page.
    pub limit: u32,
}

impl AuditQuery {
    /// The page cap applied when [`limit`](Self::limit) is `0`.
    pub const DEFAULT_LIMIT: u32 = 100;

    /// The effective limit: [`limit`](Self::limit), or [`DEFAULT_LIMIT`](Self::DEFAULT_LIMIT)
    /// when it is `0`.
    #[must_use]
    pub fn effective_limit(&self) -> u32 {
        if self.limit == 0 {
            Self::DEFAULT_LIMIT
        } else {
            self.limit
        }
    }

    /// Whether `entry` satisfies every set filter. An unset or empty filter field
    /// matches anything; a set one must match exactly. This is the pure predicate an
    /// [`AuditLog`] applies, factored out so the matching is unit-testable without a
    /// store.
    #[must_use]
    pub fn matches(&self, entry: &AuditEntry) -> bool {
        let str_match = |filter: &Option<String>, value: &str| match filter.as_deref() {
            None | Some("") => true,
            Some(wanted) => wanted == value,
        };
        let opt_match = |filter: &Option<String>, value: &Option<String>| match filter.as_deref() {
            None | Some("") => true,
            Some(wanted) => value.as_deref() == Some(wanted),
        };
        str_match(&self.actor, &entry.actor)
            && opt_match(&self.tenant, &entry.tenant)
            && opt_match(&self.object, &entry.object)
            && str_match(&self.outcome, &entry.outcome)
    }
}

/// The **read** side of the audit trail (ADR 0013): the history view the admin
/// surface needs, the twin of [`AuditSink`]'s write side. An implementation returns
/// the entries matching an [`AuditQuery`], **newest first** and **bounded** by the
/// query's [`effective_limit`](AuditQuery::effective_limit). The base framework codes
/// against this port; an adapter (the sqlx layer) reads the persisted entries.
#[async_trait]
pub trait AuditLog: Send + Sync {
    /// Returns the entries matching `query`, newest first, capped at the query's
    /// effective limit.
    async fn query(&self, query: &AuditQuery) -> PortResult<Vec<AuditEntry>>;
}

/// The outcome of a rate-limit check for one client (ADR 0015).
///
/// `#[non_exhaustive]`: a consumer matches with a `_` arm, so a future decision
/// kind is a non-breaking addition.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum RateLimitDecision {
    /// Within budget — serve the request.
    Permitted,
    /// Budget exhausted — reject (`429`); retry after this long.
    Limited {
        /// Time until the client's window rolls over.
        retry_after: Duration,
    },
}

/// A **distributed** rate-limit backend (ADR 0015): the authority a cluster
/// shares so a client's budget is enforced across replicas, not per-process.
///
/// The base framework's default limiter is in-process (fine for a single
/// instance, and documented as such); a deployment that runs several replicas
/// behind a load balancer wires a shared store (e.g. Redis) through this port so
/// one client cannot get `N × limit` by spreading requests across instances. The
/// check must be **atomic** in the backend (a single round trip that increments
/// and expires), not a read-modify-write, so concurrent replicas cannot race past
/// the limit. Rate limiting is abuse-dampening, not a durable business guarantee,
/// so a store that is briefly unavailable fails **open** at the call site by
/// default. The call site may override this — a deployment fronting auth/OTP, for
/// which an unthrottled window is worse than shedding load, can choose to fail
/// **closed** (e.g. `seiva::http`'s `DistributedRateLimit::on_store_error`).
#[async_trait]
pub trait RateLimitStore: Send + Sync {
    /// Records one hit for `key` and reports whether it is within `limit` per
    /// `window`. Implementations increment-and-expire atomically.
    async fn check(&self, key: &str, limit: u32, window: Duration)
        -> PortResult<RateLimitDecision>;

    /// What [`check`](Self::check) would answer now, counting nothing: `Limited` when `key`
    /// has no budget left. `None`, the default, is a store that cannot tell.
    async fn peek(
        &self,
        _key: &str,
        _limit: u32,
        _window: Duration,
    ) -> PortResult<Option<RateLimitDecision>> {
        Ok(None)
    }
}

/// A shared limiter is still a limiter.
///
/// A composition root holds one store behind an `Arc` and hands it to several
/// callers. Without this, each caller either stores `Arc<dyn RateLimitStore>` —
/// which costs every type that holds it its auto traits, `UnwindSafe` among them
/// — or re-wraps the same store in a newtype. `?Sized`, so
/// `Arc<dyn RateLimitStore>` is covered as well as `Arc<ConcreteStore>`.
#[async_trait]
impl<T: RateLimitStore + ?Sized> RateLimitStore for std::sync::Arc<T> {
    async fn check(
        &self,
        key: &str,
        limit: u32,
        window: Duration,
    ) -> PortResult<RateLimitDecision> {
        (**self).check(key, limit, window).await
    }

    async fn peek(
        &self,
        key: &str,
        limit: u32,
        window: Duration,
    ) -> PortResult<Option<RateLimitDecision>> {
        (**self).peek(key, limit, window).await
    }
}

/// The store key for **consumer-side inbox deduplication**: processing one event
/// at most once per consumer (ADR 0011). Compose it from the consumer's name and
/// the event id, then claim it through [`IdempotencyStore::begin`] **in the same
/// transaction** as the effect — on [`Fresh`](IdempotencyOutcome::Fresh) apply
/// the effect and [`finish`](IdempotencyStore::finish); on any other outcome the
/// event was already handled, so skip it (and still ack after commit). A
/// redelivery of the same event id resolves to the same key, so the effect never
/// repeats even though the broker may deliver more than once.
///
/// ```
/// use seiva_core::ports::inbox_key;
/// assert_eq!(inbox_key("billing", "evt-123"), "inbox:billing:evt-123");
/// ```
#[must_use]
pub fn inbox_key(consumer: &str, event_id: &str) -> String {
    format!("inbox:{consumer}:{event_id}")
}

/// A refresh-token record as the store holds it (ADR 0035).
///
/// The plaintext secret is **never** here: the record carries `token_hash`, the
/// lowercase-hex SHA-256 of the presented secret, so a dump of this table hands an
/// attacker nothing that can be presented. Lookup is by that hash over an indexed
/// column — one indexed read per refresh, not a scan.
///
/// `rotated_to` is the one-time-use marker and the theft signal in one field:
/// `None` means the token is live, `Some(successor)` means it was already spent.
/// A second presentation of a spent token is a **reuse**, and the whole
/// `family_id` is revoked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefreshTokenRecord {
    /// This token's own identifier.
    pub id: Id,
    /// The session this token belongs to. Every successor minted by a rotation
    /// stays in the same family, so revoking the family logs the session out
    /// however many times it has rotated.
    pub family_id: Id,
    /// Lowercase-hex SHA-256 of the secret. The indexed lookup column.
    pub token_hash: String,
    /// The subject the token authenticates.
    pub subject: String,
    /// The tenant the session is scoped to, if any.
    pub tenant: Option<String>,
    /// An opaque device or session binding, if the caller supplied one.
    pub device: Option<String>,
    /// When this token was minted. A replacement for a token whose response was lost keeps
    /// the instant of that one (see [`RefreshTokenStore::replace_unused`]).
    pub issued_at: SystemTime,
    /// When this token stops being accepted.
    pub expires_at: SystemTime,
    /// The absolute end of the session: a rotation past this moment is refused
    /// even when the presented token is still within its own `expires_at`.
    pub family_expires_at: SystemTime,
    /// `Some(successor)` once this token has been spent by a rotation.
    pub rotated_to: Option<Id>,
    /// Set by a revocation. A revoked token is refused whether or not it was
    /// already rotated.
    pub revoked: bool,
}

/// Where refresh-token records live (ADR 0035).
///
/// The framework codes against this port; an adapter persists the records. Every
/// method is idempotent in the sense a logout needs: revoking an already-revoked
/// family is a success that revokes nothing.
///
/// An implementation **must** index `token_hash`, and **must not** store the
/// plaintext secret anywhere.
#[async_trait]
pub trait RefreshTokenStore: Send + Sync {
    /// Persist a freshly minted record.
    async fn insert(&self, record: &RefreshTokenRecord) -> PortResult<()>;

    /// Find the record whose secret hashes to `token_hash`. `None` is the
    /// ordinary "unknown token" answer, not an error.
    async fn find_by_hash(&self, token_hash: &str) -> PortResult<Option<RefreshTokenRecord>>;

    /// Spend `id` and store the `successor` its rotation minted, as **one atomic
    /// step**. `true` when this call spent it; `false`, changing nothing, when the
    /// token was already spent or revoked.
    ///
    /// Both halves of the atomicity are security properties. Two requests presenting
    /// the same live token must not both win, or a stolen token goes unnoticed. And a
    /// concurrent [`revoke_family`](Self::revoke_family) or
    /// [`revoke_all_for_subject`](Self::revoke_all_for_subject) must see the token
    /// either before the rotation or with its successor, or the successor outlives
    /// the logout.
    async fn rotate(&self, id: Id, successor: &RefreshTokenRecord) -> PortResult<bool>;

    /// Put `replacement` in the place of the token that the spent `id` was rotated to, as
    /// **one atomic step**: revoke that token, store `replacement` with its `issued_at`, and
    /// point `id` at it. `true` when it was done.
    ///
    /// `false`, changing nothing, unless `id` is spent and not revoked, and the token it was
    /// rotated to is neither spent nor revoked and was issued at `not_before` or later.
    /// Keeping `issued_at` is what stops a client that retries for ever from moving the
    /// window along with it.
    ///
    /// The default answers `false`: a store that does not implement it tolerates no retry.
    async fn replace_unused(
        &self,
        _id: Id,
        _replacement: &RefreshTokenRecord,
        _not_before: SystemTime,
    ) -> PortResult<bool> {
        Ok(false)
    }

    /// Revoke every token in `family_id`. Returns how many records changed, so a
    /// caller can tell a real logout from a no-op.
    async fn revoke_family(&self, family_id: Id) -> PortResult<u64>;

    /// Revoke every token of `subject`, across all their families: the
    /// "sign me out everywhere" action. Returns how many records changed.
    async fn revoke_all_for_subject(&self, subject: &str) -> PortResult<u64>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sensitive_fields_are_detected_case_insensitively() {
        for name in [
            "password", "Password", "api_key", "x-secret", "pwdHash", "key", "cookie",
        ] {
            assert!(is_sensitive_field(name), "{name} must be sensitive");
        }
        for name in ["username", "title", "amount", "keyboard_layout"] {
            assert!(!is_sensitive_field(name), "{name} must not be sensitive");
        }
    }

    #[test]
    fn redacted_masks_only_sensitive_values() {
        let entry = AuditEntry {
            operation: "POST /x".to_owned(),
            details: vec![
                ("username".to_owned(), "alice".to_owned()),
                ("password".to_owned(), "hunter2".to_owned()),
            ],
            ..AuditEntry::default()
        }
        .redacted();
        assert_eq!(
            entry.details[0],
            ("username".to_owned(), "alice".to_owned())
        );
        assert_eq!(
            entry.details[1],
            ("password".to_owned(), "[redacted]".to_owned())
        );
    }

    #[test]
    fn tenant_id_rejects_empty_and_whitespace() {
        assert!(TenantId::new("").is_none());
        assert!(TenantId::new("   ").is_none());
        let t = TenantId::new("acme").expect("non-empty is valid");
        assert_eq!(t.as_str(), "acme");
        assert_eq!(t.to_string(), "acme");
    }

    #[test]
    fn scope_distinguishes_tenant_from_global() {
        let tenant = Scope::tenant("acme").expect("non-empty");
        assert_eq!(tenant.tenant_id().map(TenantId::as_str), Some("acme"));
        assert!(Scope::Global.tenant_id().is_none());
        assert!(Scope::tenant("  ").is_none());
    }

    #[test]
    fn id_renders_as_lowercase_hex() {
        let bytes = [0xde, 0xad, 0xbe, 0xef, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1];
        let id = Id(bytes);
        // Validate our dependency-free formatter against std's lowercase hex.
        let expected: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(format!("{id:?}"), format!("Id({expected})"));
    }
}
