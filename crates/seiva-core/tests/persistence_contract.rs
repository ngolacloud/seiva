//! The in-memory doubles under the suite the databases run (ADR 0062), so a use case
//! tested over them meets the behaviour it will find in production.

#![cfg(feature = "testing")]

use seiva_core::testing::{
    persistence, InMemoryIdempotencyStore, InMemoryUnitOfWork, RecordingAuditSink,
};

#[tokio::test]
async fn the_doubles_keep_the_persistence_contract() {
    let uow = InMemoryUnitOfWork::new();
    persistence::idempotency(&uow, &InMemoryIdempotencyStore::new(), "idem").await;
    let trail = RecordingAuditSink::new();
    persistence::audit(&trail, &trail, "audit").await;
}
