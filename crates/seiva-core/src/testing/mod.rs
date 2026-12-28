//! In-memory reference doubles for the core ports (ADR 0002).
//!
//! One double per port in [`seiva_core::ports`], including the analytical read port of
//! ADR 0057 ([`ScriptedAnalytics`]). Construct a use case with these and
//! assert on recorded events and transaction outcomes, with no server, broker
//! or database involved. Each double is cheap to clone and shares its recorded
//! state, so a test can hold a handle, pass a clone into the handler, and read
//! back what happened.

mod analytics;
pub mod persistence;
pub use analytics::ScriptedAnalytics;

use crate::ports::{
    AuditEntry, AuditLog, AuditQuery, AuditSink, Clock, EventPublisher, Id, IdGenerator,
    IdempotencyOutcome, IdempotencyStore, PasswordError, PasswordHasher, PortResult,
    RateLimitDecision, RateLimitStore, RefreshTokenRecord, RefreshTokenStore, Scope, UnitOfWork,
};
use async_trait::async_trait;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// A [`Clock`] fixed at a chosen instant, advanceable for time-based tests.
#[derive(Clone)]
pub struct FixedClock {
    now: Arc<Mutex<SystemTime>>,
}

impl FixedClock {
    /// A clock fixed at `t`.
    pub fn at(t: SystemTime) -> Self {
        Self {
            now: Arc::new(Mutex::new(t)),
        }
    }

    /// A clock fixed at `secs` seconds after the Unix epoch.
    pub fn at_unix_secs(secs: u64) -> Self {
        Self::at(UNIX_EPOCH + Duration::from_secs(secs))
    }

    /// Moves the clock forward by `by`.
    pub fn advance(&self, by: Duration) {
        let mut now = self.now.lock().expect("FixedClock poisoned");
        *now += by;
    }
}

impl Clock for FixedClock {
    fn now(&self) -> SystemTime {
        *self.now.lock().expect("FixedClock poisoned")
    }
}

/// A [`PasswordHasher`] that hashes nothing: it writes the password's bytes in hex
/// behind a `$fake$` marker, so a test can tell a stored credential from the plaintext
/// without paying for a real key derivation.
///
/// **Never bind it outside a test.** Anyone who reads the stored value reads the
/// password. `seiva::auth::Argon2idHasher` is the real one.
#[derive(Debug, Default, Clone, Copy)]
pub struct FakePasswordHasher;

impl PasswordHasher for FakePasswordHasher {
    fn id(&self) -> &'static str {
        "fake"
    }

    fn hash(&self, password: &str) -> Result<String, PasswordError> {
        let hex: String = password.bytes().map(|b| format!("{b:02x}")).collect();
        Ok(format!("$fake${hex}"))
    }

    fn identifies(&self, phc: &str) -> bool {
        phc.starts_with("$fake$")
    }

    fn verify(&self, password: &str, phc: &str) -> Result<bool, PasswordError> {
        if !self.identifies(phc) {
            return Err(PasswordError::Phc("not a `$fake$` string".to_owned()));
        }
        Ok(self.hash(password)? == phc)
    }
}

/// An [`IdGenerator`] that hands out deterministic ids from a counter, written
/// big-endian into the 16 bytes of [`Id`].
#[derive(Clone)]
pub struct SequenceIdGenerator {
    next: Arc<Mutex<u128>>,
}

impl SequenceIdGenerator {
    /// A generator whose first id is `1`.
    pub fn new() -> Self {
        Self::starting_at(1)
    }

    /// A generator whose first id is `start`.
    pub fn starting_at(start: u128) -> Self {
        Self {
            next: Arc::new(Mutex::new(start)),
        }
    }
}

impl Default for SequenceIdGenerator {
    fn default() -> Self {
        Self::new()
    }
}

impl IdGenerator for SequenceIdGenerator {
    fn new_id(&self) -> Id {
        let mut next = self.next.lock().expect("SequenceIdGenerator poisoned");
        let value = *next;
        *next += 1;
        Id(value.to_be_bytes())
    }
}

/// One event captured by [`RecordingEventPublisher`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecordedEvent {
    pub topic: String,
    pub payload: Vec<u8>,
}

/// An [`EventPublisher`] that records every published event for assertions.
#[derive(Clone, Default)]
pub struct RecordingEventPublisher {
    events: Arc<Mutex<Vec<RecordedEvent>>>,
}

impl RecordingEventPublisher {
    pub fn new() -> Self {
        Self::default()
    }

    /// Every event published so far, in order.
    pub fn events(&self) -> Vec<RecordedEvent> {
        self.events.lock().expect("publisher poisoned").clone()
    }

    /// The topics published so far, in order.
    pub fn topics(&self) -> Vec<String> {
        self.events().into_iter().map(|event| event.topic).collect()
    }

    /// How many events were published.
    pub fn count(&self) -> usize {
        self.events.lock().expect("publisher poisoned").len()
    }
}

#[async_trait]
impl EventPublisher for RecordingEventPublisher {
    async fn publish(&self, topic: &str, payload: &[u8]) -> PortResult<()> {
        self.events
            .lock()
            .expect("publisher poisoned")
            .push(RecordedEvent {
                topic: topic.to_owned(),
                payload: payload.to_owned(),
            });
        Ok(())
    }
}

/// What happened to a transaction run through [`InMemoryUnitOfWork`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TxOutcome {
    Committed,
    RolledBack,
}

/// A scope-based [`UnitOfWork`] that records each transaction's outcome: the
/// work body committing (`Ok`) or rolling back (`Err`), mirroring the guarantee
/// the real one keeps. It also records the [`Scope`] each transaction was
/// run under (SG1), so a test can assert a handler scoped its work to the right
/// tenant. Hold a clone, pass one into the handler, then read
/// [`outcomes`](Self::outcomes) / [`scopes`](Self::scopes) back after the use case runs.
#[derive(Clone, Default)]
pub struct InMemoryUnitOfWork {
    log: Arc<Mutex<Vec<TxOutcome>>>,
    scopes: Arc<Mutex<Vec<Scope>>>,
}

impl InMemoryUnitOfWork {
    pub fn new() -> Self {
        Self::default()
    }

    /// The outcome of every transaction run so far, in order.
    pub fn outcomes(&self) -> Vec<TxOutcome> {
        self.log.lock().expect("uow poisoned").clone()
    }

    /// The [`Scope`] every transaction was run under so far, in order — lets a test
    /// assert a handler bound its work to the expected tenant (SG1).
    pub fn scopes(&self) -> Vec<Scope> {
        self.scopes.lock().expect("uow poisoned").clone()
    }
}

impl UnitOfWork for InMemoryUnitOfWork {
    fn transaction<'a, T, F, Fut>(
        &'a self,
        scope: Scope,
        work: F,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = PortResult<T>> + Send + 'a>>
    where
        F: FnOnce() -> Fut + Send + 'a,
        Fut: std::future::Future<Output = PortResult<T>> + Send + 'a,
        T: Send + 'a,
    {
        Box::pin(async move {
            self.scopes.lock().expect("uow poisoned").push(scope);
            match work().await {
                Ok(value) => {
                    self.log
                        .lock()
                        .expect("uow poisoned")
                        .push(TxOutcome::Committed);
                    Ok(value)
                }
                Err(err) => {
                    self.log
                        .lock()
                        .expect("uow poisoned")
                        .push(TxOutcome::RolledBack);
                    Err(err)
                }
            }
        })
    }
}

/// An in-memory [`IdempotencyStore`] double for unit-testing the idempotency
/// **state machine** (Fresh → Replay, Mismatch, InProgress) with no database.
///
/// It is a faithful single-process model: the `Mutex` serialises `begin`, so a
/// key claimed and not yet `finish`ed answers [`IdempotencyOutcome::InProgress`]
/// to a second claim, and a completed key answers [`Replay`](IdempotencyOutcome::Replay).
/// It does **not** prove the *distributed, durable* guarantee — a Mutex is not a
/// cross-replica CAS and nothing survives a restart. The real guarantee is proved
/// against a live database with `SqlxIdempotencyStore` (ADR 0011); use this only
/// for logic tests.
#[derive(Clone, Default)]
pub struct InMemoryIdempotencyStore {
    keys: Arc<Mutex<HashMap<String, IdemRecord>>>,
}

#[derive(Clone)]
struct IdemRecord {
    fingerprint: String,
    response: Option<Vec<u8>>,
    /// `None` for a ttl too long to represent: such a key never expires.
    expires_at: Option<Instant>,
}

impl InMemoryIdempotencyStore {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Drop an **in-flight** (un-`finish`ed) claim so a later `begin` is `Fresh`
    /// again; a finished record (`response: Some`) is a real `Replay` and must
    /// survive. Shared by the async [`abort`](IdempotencyStore::abort) (error-leg
    /// compensation) and the synchronous
    /// [`abort_blocking`](IdempotencyStore::abort_blocking) (cancellation-leg
    /// compensation) so both release identically. Pure in-memory work (lock +
    /// mutate), so it is safe to call from a `Drop` guard.
    fn release_in_flight(&self, scoped_key: &str) {
        let mut keys = self.keys.lock().expect("idempotency store poisoned");
        if let Some(record) = keys.get(scoped_key) {
            if record.response.is_none() {
                keys.remove(scoped_key);
            }
        }
    }
}

#[async_trait]
impl IdempotencyStore for InMemoryIdempotencyStore {
    async fn begin(
        &self,
        scoped_key: &str,
        fingerprint: &str,
        ttl: Duration,
    ) -> PortResult<IdempotencyOutcome> {
        let mut keys = self.keys.lock().expect("idempotency store poisoned");
        match keys.get(scoped_key) {
            None => {
                keys.insert(
                    scoped_key.to_owned(),
                    IdemRecord {
                        fingerprint: fingerprint.to_owned(),
                        response: None,
                        expires_at: Instant::now().checked_add(ttl),
                    },
                );
                Ok(IdempotencyOutcome::Fresh)
            }
            Some(record) if record.fingerprint != fingerprint => Ok(IdempotencyOutcome::Mismatch),
            Some(record) => match &record.response {
                Some(bytes) => Ok(IdempotencyOutcome::Replay(bytes.clone())),
                None => Ok(IdempotencyOutcome::InProgress),
            },
        }
    }

    async fn finish(&self, scoped_key: &str, response: &[u8]) -> PortResult<()> {
        let mut keys = self.keys.lock().expect("idempotency store poisoned");
        if let Some(record) = keys.get_mut(scoped_key) {
            record.response = Some(response.to_vec());
        }
        Ok(())
    }

    async fn abort(&self, scoped_key: &str) -> PortResult<()> {
        // Release an un-finished claim so a redelivery is `Fresh` again (the
        // error-leg compensation). A finished record (`response: Some`) is a real
        // `Replay` and must survive, so only an in-flight claim is removed.
        self.release_in_flight(scoped_key);
        Ok(())
    }

    fn abort_blocking(&self, scoped_key: &str) {
        // The synchronous twin of `abort`, for a `Drop` guard compensating a
        // cancelled in-process dispatch (it cannot `.await`): same in-flight
        // release, no IO.
        self.release_in_flight(scoped_key);
    }

    async fn purge_expired(&self) -> PortResult<u64> {
        let now = Instant::now();
        let mut keys = self.keys.lock().expect("idempotency store poisoned");
        let before = keys.len();
        keys.retain(|_, record| record.expires_at.is_none_or(|at| at > now));
        Ok((before - keys.len()) as u64)
    }
}

/// An [`AuditSink`] that records every entry for assertions. Cheap to clone and
/// shares its log, so a test holds a handle, passes a clone into the handler or
/// the audit middleware, and reads back what was recorded.
#[derive(Clone, Default)]
pub struct RecordingAuditSink {
    entries: Arc<Mutex<Vec<AuditEntry>>>,
}

impl RecordingAuditSink {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Every audit entry recorded so far, in order.
    #[must_use]
    pub fn entries(&self) -> Vec<AuditEntry> {
        self.entries.lock().expect("audit sink poisoned").clone()
    }
}

#[async_trait]
impl AuditSink for RecordingAuditSink {
    async fn record(&self, entry: &AuditEntry) -> PortResult<()> {
        self.entries
            .lock()
            .expect("audit sink poisoned")
            .push(entry.clone());
        Ok(())
    }
}

// The same double reads back its own entries, so a test can write through the
// `AuditSink` and query through the `AuditLog` — the write/read twin of the audit
// trail (ADR 0013), with no database.
#[async_trait]
impl AuditLog for RecordingAuditSink {
    async fn query(&self, query: &AuditQuery) -> PortResult<Vec<AuditEntry>> {
        let guard = self.entries.lock().expect("audit sink poisoned");
        let limit = query.effective_limit() as usize;
        // Newest first: entries are recorded in order, so iterate in reverse, keep
        // those the query matches, and stop at the effective limit.
        Ok(guard
            .iter()
            .rev()
            .filter(|entry| query.matches(entry))
            .take(limit)
            .cloned()
            .collect())
    }
}

/// An in-memory [`RateLimitStore`] double (fixed window over `Instant`) for
/// unit-testing the store-based middleware with no Redis. A single-process model:
/// it does not prove the *distributed* guarantee (that is proved live against
/// Redis, ADR 0015) — use it only for logic tests.
#[derive(Clone, Default)]
pub struct InMemoryRateLimitStore {
    windows: Arc<Mutex<HashMap<String, (u32, Instant)>>>,
}

impl InMemoryRateLimitStore {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}

#[async_trait]
impl RateLimitStore for InMemoryRateLimitStore {
    async fn check(
        &self,
        key: &str,
        limit: u32,
        window: Duration,
    ) -> PortResult<RateLimitDecision> {
        let now = Instant::now();
        let mut windows = self.windows.lock().expect("rate-limit store poisoned");
        let entry = windows.entry(key.to_owned()).or_insert((0, now));
        if now.duration_since(entry.1) >= window {
            *entry = (0, now); // window rolled over
        }
        if entry.0 < limit {
            entry.0 += 1;
            Ok(RateLimitDecision::Permitted)
        } else {
            let retry_after = window - now.duration_since(entry.1);
            Ok(RateLimitDecision::Limited { retry_after })
        }
    }

    async fn peek(
        &self,
        key: &str,
        limit: u32,
        window: Duration,
    ) -> PortResult<Option<RateLimitDecision>> {
        let windows = self.windows.lock().expect("rate-limit store poisoned");
        let spent = windows.get(key).and_then(|(count, start)| {
            let left = window.checked_sub(start.elapsed())?;
            (*count >= limit && !left.is_zero()).then_some(left)
        });
        Ok(Some(match spent {
            Some(retry_after) => RateLimitDecision::Limited { retry_after },
            None => RateLimitDecision::Permitted,
        }))
    }
}

/// An in-memory [`RefreshTokenStore`] (ADR 0035).
///
/// Keyed by `token_hash`, like the real thing: a test that reaches for a record
/// any other way is testing something the production store will not offer.
///
/// [`rotate`](RefreshTokenStore::rotate) takes the lock for the whole
/// read-modify-write, so two tasks presenting the same live token cannot both see
/// it live — the property the port's documentation demands of an adapter, held
/// here by the mutex rather than by a transaction.
#[derive(Clone, Default)]
pub struct InMemoryRefreshTokenStore {
    records: Arc<Mutex<Vec<RefreshTokenRecord>>>,
}

impl InMemoryRefreshTokenStore {
    /// A new, empty store.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// How many records it holds, rotated and revoked ones included.
    #[must_use]
    pub fn len(&self) -> usize {
        self.records.lock().expect("refresh store poisoned").len()
    }

    /// Whether it holds nothing.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// A copy of every record, for assertions a test cannot make through the port
    /// (that a plaintext secret never reached the store, for instance).
    #[must_use]
    pub fn records(&self) -> Vec<RefreshTokenRecord> {
        self.records.lock().expect("refresh store poisoned").clone()
    }
}

#[async_trait]
impl RefreshTokenStore for InMemoryRefreshTokenStore {
    async fn insert(&self, record: &RefreshTokenRecord) -> PortResult<()> {
        let mut records = self.records.lock().expect("refresh store poisoned");
        if records.iter().any(|r| r.token_hash == record.token_hash) {
            return Err("refresh token hash already present".into());
        }
        records.push(record.clone());
        Ok(())
    }

    async fn find_by_hash(&self, token_hash: &str) -> PortResult<Option<RefreshTokenRecord>> {
        let records = self.records.lock().expect("refresh store poisoned");
        Ok(records.iter().find(|r| r.token_hash == token_hash).cloned())
    }

    async fn rotate(&self, id: Id, successor: &RefreshTokenRecord) -> PortResult<bool> {
        let mut records = self.records.lock().expect("refresh store poisoned");
        if records.iter().any(|r| r.token_hash == successor.token_hash) {
            return Err("refresh token hash already present".into());
        }
        let live = |r: &&mut RefreshTokenRecord| r.id == id && r.rotated_to.is_none() && !r.revoked;
        let Some(record) = records.iter_mut().find(live) else {
            return Ok(false);
        };
        record.rotated_to = Some(successor.id);
        records.push(successor.clone());
        Ok(true)
    }

    async fn replace_unused(
        &self,
        id: Id,
        replacement: &RefreshTokenRecord,
        not_before: std::time::SystemTime,
    ) -> PortResult<bool> {
        let mut records = self.records.lock().expect("refresh store poisoned");
        if records
            .iter()
            .any(|r| r.token_hash == replacement.token_hash)
        {
            return Err("refresh token hash already present".into());
        }
        let Some(spent) = records.iter().position(|r| r.id == id && !r.revoked) else {
            return Ok(false);
        };
        let Some(unused) = records.iter().position(|r| {
            Some(r.id) == records[spent].rotated_to
                && r.rotated_to.is_none()
                && !r.revoked
                && r.issued_at >= not_before
        }) else {
            return Ok(false);
        };
        records[unused].revoked = true;
        records[spent].rotated_to = Some(replacement.id);
        let issued_at = records[unused].issued_at;
        records.push(RefreshTokenRecord {
            issued_at,
            ..replacement.clone()
        });
        Ok(true)
    }

    async fn revoke_family(&self, family_id: Id) -> PortResult<u64> {
        let mut records = self.records.lock().expect("refresh store poisoned");
        let mut changed = 0;
        for record in records.iter_mut().filter(|r| r.family_id == family_id) {
            if !record.revoked {
                record.revoked = true;
                changed += 1;
            }
        }
        Ok(changed)
    }

    async fn revoke_all_for_subject(&self, subject: &str) -> PortResult<u64> {
        let mut records = self.records.lock().expect("refresh store poisoned");
        let mut changed = 0;
        for record in records.iter_mut().filter(|r| r.subject == subject) {
            if !record.revoked {
                record.revoked = true;
                changed += 1;
            }
        }
        Ok(changed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(actor: &str, object: &str, outcome: &str) -> AuditEntry {
        // `AuditEntry` is `#[non_exhaustive]`, so build it through the builder.
        AuditEntry::new(actor, "POST /x", outcome).on_object(Some(object))
    }

    #[test]
    fn the_fake_hasher_marks_verifies_and_refuses_a_foreign_hash() {
        let hasher = FakePasswordHasher;
        let stored = hasher.hash("hunter2").unwrap();
        assert!(stored.starts_with("$fake$") && !stored.contains("hunter2"));
        assert!(hasher.verify("hunter2", &stored).unwrap());
        assert!(!hasher.verify("other", &stored).unwrap());
        assert!(hasher.verify("hunter2", "$argon2id$v=19$x").is_err());
    }

    #[tokio::test]
    async fn audit_log_reads_back_newest_first_filtered_and_bounded() {
        let sink = RecordingAuditSink::new();
        // Written oldest → newest. The middle entry is tenant-scoped.
        sink.record(&entry("alice", "1", "201")).await.unwrap();
        let mut scoped_entry = entry("bob", "2", "403");
        scoped_entry.tenant = Some("acme".to_owned());
        sink.record(&scoped_entry).await.unwrap();
        sink.record(&entry("alice", "3", "201")).await.unwrap();

        // No filter → everything, NEWEST FIRST.
        let all = sink.query(&AuditQuery::default()).await.unwrap();
        let objects: Vec<_> = all.iter().map(|e| e.object.clone().unwrap()).collect();
        assert_eq!(objects, vec!["3", "2", "1"], "newest first");

        // Filter by actor.
        let alices = sink
            .query(&AuditQuery {
                actor: Some("alice".to_owned()),
                ..AuditQuery::default()
            })
            .await
            .unwrap();
        assert_eq!(alices.len(), 2);
        assert!(alices.iter().all(|e| e.actor == "alice"));

        // Filter by outcome.
        let denied = sink
            .query(&AuditQuery {
                outcome: Some("403".to_owned()),
                ..AuditQuery::default()
            })
            .await
            .unwrap();
        assert_eq!(denied.len(), 1);
        assert_eq!(denied[0].object.as_deref(), Some("2"));

        // Filter by tenant → exactly the one tenant-scoped entry.
        let scoped = sink
            .query(&AuditQuery {
                tenant: Some("acme".to_owned()),
                ..AuditQuery::default()
            })
            .await
            .unwrap();
        assert_eq!(scoped.len(), 1);
        assert_eq!(scoped[0].object.as_deref(), Some("2"));

        // The limit bounds the result (and keeps the newest).
        let newest_only = sink
            .query(&AuditQuery {
                limit: 1,
                ..AuditQuery::default()
            })
            .await
            .unwrap();
        assert_eq!(newest_only.len(), 1);
        assert_eq!(newest_only[0].object.as_deref(), Some("3"));
    }

    #[test]
    fn fixed_clock_holds_and_advances() {
        let clock = FixedClock::at_unix_secs(1_000);
        assert_eq!(clock.now(), UNIX_EPOCH + Duration::from_secs(1_000));
        clock.advance(Duration::from_secs(5));
        assert_eq!(clock.now(), UNIX_EPOCH + Duration::from_secs(1_005));
    }

    #[test]
    fn sequence_ids_are_deterministic_and_distinct() {
        let gen = SequenceIdGenerator::new();
        assert_eq!(gen.new_id(), Id(1u128.to_be_bytes()));
        assert_eq!(gen.new_id(), Id(2u128.to_be_bytes()));
        let gen2 = SequenceIdGenerator::starting_at(10);
        assert_eq!(gen2.new_id(), Id(10u128.to_be_bytes()));
    }

    #[tokio::test]
    async fn recording_publisher_captures_events_in_order() {
        let publisher = RecordingEventPublisher::new();
        publisher.publish("notes.created", b"a").await.unwrap();
        publisher.publish("notes.updated", b"b").await.unwrap();
        assert_eq!(publisher.count(), 2);
        assert_eq!(publisher.topics(), ["notes.created", "notes.updated"]);
        assert_eq!(publisher.events()[0].payload, b"a");
    }

    #[tokio::test]
    async fn an_ok_body_commits_and_an_err_body_rolls_back() {
        let uow = InMemoryUnitOfWork::new();
        let ok: PortResult<i32> = uow.transaction(Scope::Global, || async { Ok(7) }).await;
        assert_eq!(ok.unwrap(), 7);
        let err: PortResult<i32> = uow
            .transaction(Scope::Global, || async { Err("boom".into()) })
            .await;
        assert!(err.is_err());
        assert_eq!(
            uow.outcomes(),
            [TxOutcome::Committed, TxOutcome::RolledBack]
        );
    }

    #[tokio::test]
    async fn the_scope_each_transaction_runs_under_is_recorded() {
        // SG1 P0-2: `transaction` takes the tenant scope as a required argument, and
        // the double records it so a handler test can assert its work was bound to
        // the right tenant (and that an audited-global path is a deliberate choice).
        let uow = InMemoryUnitOfWork::new();
        let acme = Scope::tenant("acme").expect("non-empty");
        let _: PortResult<()> = uow.transaction(acme.clone(), || async { Ok(()) }).await;
        let _: PortResult<()> = uow.transaction(Scope::Global, || async { Ok(()) }).await;
        assert_eq!(uow.scopes(), [acme, Scope::Global]);
    }

    // The payoff of ADR 0002: a use case tested with the four doubles alone —
    // no server, no broker, no database. This is the shape of a real module's
    // application-layer unit test. The handler depends only on the ports.
    struct CreateNote<C: Clock, G: IdGenerator, U: UnitOfWork, E: EventPublisher> {
        clock: C,
        ids: G,
        uow: U,
        events: E,
    }

    impl<C: Clock, G: IdGenerator, U: UnitOfWork, E: EventPublisher> CreateNote<C, G, U, E> {
        /// Mints an id inside a transaction, then publishes the created event
        /// only after the transaction commits. Returns the new note's id and time.
        async fn execute(&self) -> PortResult<(Id, SystemTime)> {
            let created_at = self.clock.now();
            // The transaction commits iff the body returns Ok (scope-based UoW).
            let id = self
                .uow
                .transaction(Scope::Global, || async { Ok(self.ids.new_id()) })
                .await?;
            // Publish after a successful commit (the relay draining the outbox);
            // the id bytes stand in for a real serialized event.
            self.events.publish("notes.created", &id.0).await?;
            Ok((id, created_at))
        }
    }

    #[tokio::test]
    async fn use_case_runs_against_the_four_doubles_only() {
        let handler = CreateNote {
            clock: FixedClock::at_unix_secs(1_700_000_000),
            ids: SequenceIdGenerator::new(),
            uow: InMemoryUnitOfWork::new(),
            events: RecordingEventPublisher::new(),
        };

        let (id, created_at) = handler.execute().await.unwrap();

        assert_eq!(id, Id(1u128.to_be_bytes()));
        assert_eq!(created_at, UNIX_EPOCH + Duration::from_secs(1_700_000_000));
        // The event is visible only because the transaction committed first.
        assert_eq!(handler.uow.outcomes(), [TxOutcome::Committed]);
        assert_eq!(handler.events.topics(), ["notes.created"]);
        assert_eq!(handler.events.events()[0].payload, id.0);
    }

    #[tokio::test]
    async fn idempotency_state_machine_fresh_then_replay_mismatch_inprogress() {
        let store = InMemoryIdempotencyStore::new();
        let ttl = Duration::from_secs(60);

        // First claim is Fresh.
        assert_eq!(
            store.begin("acme:create:k1", "fp-a", ttl).await.unwrap(),
            IdempotencyOutcome::Fresh
        );
        // While in flight (no finish yet), a second claim is InProgress.
        assert_eq!(
            store.begin("acme:create:k1", "fp-a", ttl).await.unwrap(),
            IdempotencyOutcome::InProgress
        );
        // The same key with a DIFFERENT fingerprint is a Mismatch (never executes).
        assert_eq!(
            store.begin("acme:create:k1", "fp-b", ttl).await.unwrap(),
            IdempotencyOutcome::Mismatch
        );
        // After finishing, the key replays the stored response.
        store
            .finish("acme:create:k1", b"stored-result")
            .await
            .unwrap();
        assert_eq!(
            store.begin("acme:create:k1", "fp-a", ttl).await.unwrap(),
            IdempotencyOutcome::Replay(b"stored-result".to_vec())
        );
        // A different scoped key (another tenant) is wholly independent.
        assert_eq!(
            store.begin("globex:create:k1", "fp-a", ttl).await.unwrap(),
            IdempotencyOutcome::Fresh
        );
    }

    #[tokio::test]
    async fn inbox_dedup_consumes_a_redelivered_event_once() {
        use crate::ports::inbox_key;
        let store = InMemoryIdempotencyStore::new();
        let ttl = Duration::from_secs(60);
        let key = inbox_key("billing", "evt-1");
        let mut effects = 0;

        // Two deliveries of the same (consumer, event): claim+mark, effect once.
        for _ in 0..2 {
            if store.begin(&key, "evt-1", ttl).await.unwrap() == IdempotencyOutcome::Fresh {
                effects += 1;
                store.finish(&key, b"").await.unwrap();
            }
        }
        assert_eq!(effects, 1, "a redelivered event is consumed once");

        // A different event id for the same consumer is independent.
        assert_eq!(
            store
                .begin(&inbox_key("billing", "evt-2"), "evt-2", ttl)
                .await
                .unwrap(),
            IdempotencyOutcome::Fresh
        );
    }

    #[tokio::test]
    async fn abort_releases_an_in_flight_claim_but_preserves_a_finished_one() {
        let store = InMemoryIdempotencyStore::new();
        let ttl = Duration::from_secs(60);

        // An in-flight claim (begun, not finished) is released by `abort`, so the
        // next `begin` is `Fresh` again — the compensation for a failed effect.
        assert_eq!(
            store.begin("k-inflight", "fp", ttl).await.unwrap(),
            IdempotencyOutcome::Fresh
        );
        assert_eq!(
            store.begin("k-inflight", "fp", ttl).await.unwrap(),
            IdempotencyOutcome::InProgress,
            "a second begin before finish/abort is InProgress"
        );
        store.abort("k-inflight").await.unwrap();
        assert_eq!(
            store.begin("k-inflight", "fp", ttl).await.unwrap(),
            IdempotencyOutcome::Fresh,
            "abort released the orphaned claim"
        );

        // A finished claim is a real Replay and must survive abort (idempotency is
        // not undone just because a later, unrelated abort fires on the key).
        store.finish("k-done", b"resp").await.unwrap(); // no-op: never begun
        assert_eq!(
            store.begin("k-done", "fp", ttl).await.unwrap(),
            IdempotencyOutcome::Fresh
        );
        store.finish("k-done", b"resp").await.unwrap();
        store.abort("k-done").await.unwrap();
        assert_eq!(
            store.begin("k-done", "fp", ttl).await.unwrap(),
            IdempotencyOutcome::Replay(b"resp".to_vec()),
            "abort must not erase a finished (Replay) record"
        );

        // Aborting a never-claimed key is a no-op.
        store.abort("k-absent").await.unwrap();
    }
}
