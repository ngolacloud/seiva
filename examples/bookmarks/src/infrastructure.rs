//! Infrastructure layer: adapters implementing the application's outbound
//! ports. Depends on `application` + `domain` + `seiva-core` (and
//! `seiva` for the seed loader); never on `interface`.
//!
//! The default adapters are in-memory, so a scaffolded project compiles and
//! runs with NO database. A DORM-backed repository arrives via the `dorm`
//! feature (the `seiva-persistence` gateway) — swap this type for it in the
//! composition root when you turn the feature on. The adapters are `Clone`
//! (state behind an `Arc`) so the transport can hold the service as axum
//! state.
//!
//! The repository is keyed by id, so `save` is an **idempotent upsert** —
//! which is what makes the seed loader ([`load_seed`]) safe to run on every
//! boot without duplicating rows (ADR 0022).

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
// The repository PORT is the domain's (classic DDD, ADR 0003); this adapter
// implements it and speaks its `RepositoryError`.
use crate::domain::{Record, RecordRepository, RepositoryError};
use seiva_core::ports::{EventPublisher, Id, IdGenerator, PortResult, Scope, UnitOfWork};

/// An in-memory [`RecordRepository`], keyed by id so a repeated `save` of
/// the same id overwrites (upsert). Replace with the DORM-backed adapter
/// (feature `dorm`) or an external one for production.
#[derive(Clone, Default)]
pub struct InMemoryRecordRepository {
    by_id: Arc<Mutex<HashMap<u128, Record>>>,
}

impl InMemoryRecordRepository {
    /// Creates an empty repository.
    pub fn new() -> Self {
        Self::default()
    }

    /// Every record saved so far, ordered by id — for composition-level assertions.
    pub fn saved(&self) -> Vec<Record> {
        let guard = self.by_id.lock().expect("repository poisoned");
        let mut records: Vec<Record> = guard.values().cloned().collect();
        records.sort_by_key(|record| record.id);
        records
    }
}

impl RecordRepository for InMemoryRecordRepository {
    async fn save(&self, record: &Record) -> Result<(), RepositoryError> {
        // Upsert by id: idempotent, so seeding the same key twice is a no-op.
        self.by_id
            .lock()
            .map_err(|_| RepositoryError("repository lock poisoned".to_owned()))?
            .insert(record.id, record.clone());
        Ok(())
    }

    async fn list(&self) -> Result<Vec<Record>, RepositoryError> {
        // `saved()` returns the records sorted by id — a stable list order.
        Ok(self.saved())
    }
}

/// The `seed/` reference data, embedded at build time (ADR 0022). Declared
/// in the link-time seed registry so a fitness test and `seiva db seed` can
/// discover it; applied by [`load_seed`] in the composition root.
const SEED_CSV: &str = include_str!("../seed/record.csv");

seiva::register_seed!(seiva::seed::SeedSource {
    module: "bookmarks",
    resource: "record",
    csv: SEED_CSV,
    demo: false,
});

/// Loads the `seed/` reference data into `repo` through an idempotent upsert
/// (no domain events). The row's `id` column is a stable textual key hashed
/// to a deterministic entity id, so re-running overwrites rather than
/// duplicating. Returns the number of rows loaded.
pub async fn load_seed(repo: &InMemoryRecordRepository) -> usize {
    let mut loaded = 0;
    for row in seiva::seed::parse_csv(SEED_CSV) {
        let (Some(key), Some(title)) = (row.get("id"), row.get("title")) else {
            continue;
        };
        let id = seiva::seed::external_u128("bookmarks.record", key);
        match Record::new(id, title.clone()) {
            Ok(record) => {
                if repo.save(&record).await.is_ok() {
                    loaded += 1;
                }
            }
            Err(error) => eprintln!("seiva: skipping invalid seed row `{key}`: {error}"),
        }
    }
    loaded
}

/// A process-local monotonic [`IdGenerator`] adapter: it hands out
/// 1, 2, 3, … as 128-bit ids. Replace with a ULID/UUID generator in
/// production; this keeps the scaffold dependency-free and deterministic.
#[derive(Clone, Default)]
pub struct CounterIdGenerator {
    next: Arc<AtomicU64>,
}

impl IdGenerator for CounterIdGenerator {
    fn new_id(&self) -> Id {
        let value = self.next.fetch_add(1, Ordering::Relaxed) + 1;
        let mut bytes = [0u8; 16];
        bytes[8..].copy_from_slice(&value.to_be_bytes());
        Id(bytes)
    }
}

/// A pass-through [`UnitOfWork`]: it runs the use-case body directly, with no
/// real transaction. The DORM gateway's unit of work (feature `dorm`) wraps
/// the body in a real database transaction and the transactional outbox, so
/// the save and the event commit atomically; this keeps the scaffold runnable
/// with no database while the use case already codes against the port.
#[derive(Clone, Default)]
pub struct DirectUnitOfWork;

impl UnitOfWork for DirectUnitOfWork {
    fn transaction<'a, T, F, Fut>(
        &'a self,
        _scope: Scope,
        work: F,
    ) -> Pin<Box<dyn Future<Output = PortResult<T>> + Send + 'a>>
    where
        F: FnOnce() -> Fut + Send + 'a,
        Fut: Future<Output = PortResult<T>> + Send + 'a,
        T: Send + 'a,
    {
        Box::pin(async move { work().await })
    }
}

/// An [`EventPublisher`] that logs the emitted event at `debug`, so a dev run
/// with `RUST_LOG=debug` shows the use case fired it. At `info` it would write
/// one line per request: the benchmark measured that at 10% of the create
/// route's throughput. The DORM gateway (feature `dorm`) writes it to the
/// transactional outbox instead, and the relay worker forwards it to the
/// broker; module choreography is wired in the composition root, not here.
#[derive(Clone, Default)]
pub struct LoggingEventPublisher;

#[async_trait]
impl EventPublisher for LoggingEventPublisher {
    async fn publish(&self, topic: &str, _payload: &[u8]) -> PortResult<()> {
        tracing::debug!(topic, "domain event emitted");
        Ok(())
    }
}
