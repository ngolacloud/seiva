//! The data layers Seiva does not publish: DORM and SeaORM, behind the ports of
//! [`seiva_core::ports`] (ADR 0062).
//!
//! | Feature | Module | What it is |
//! |---|---|---|
//! | `dorm` | `dorm` | The Delonix ORM, experimental; its relay is `dorm::relay` |
//! | `seaorm` | `seaorm` | SeaORM 2 on PostgreSQL; its events go out by the relay of `seiva::persistence::sqlx` |
//!
//! The default layer is `seiva::persistence::sqlx`, in the framework.
//!
//! A use case names none of them. It is written against `UnitOfWork`, `EventPublisher`,
//! `IdempotencyStore`, `AuditSink` and `AuditLog`, and the composition root of each service
//! chooses who implements them. Two services may choose differently, each with its own
//! database, and cooperate through events. One transaction never spans two layers.
//!
//! What the ports promise is checked, not described: every layer runs
//! `seiva_core::testing::persistence` against a real database. They do differ in one thing.
//! DORM adds the tenant to each query by itself. SeaORM and sqlx only expose the scope, so
//! there the filter is yours to write.

#![forbid(unsafe_code)]

#[cfg(feature = "dorm")]
pub mod dorm;
#[cfg(feature = "seaorm")]
pub mod seaorm;
