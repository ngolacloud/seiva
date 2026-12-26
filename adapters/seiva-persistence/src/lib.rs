//! The data layer Seiva supports and does not publish: SeaORM 2 on PostgreSQL, behind the
//! ports of [`seiva_core::ports`] (ADR 0062). It is the module `seaorm`, with the feature of
//! that name; its events go out by the relay of `seiva::persistence::sqlx`.
//!
//! The default layer is `seiva::persistence::sqlx`, in the framework, and `seiva::orm` is the
//! native ORM over it.
//!
//! A use case names no layer. It is written against `UnitOfWork`, `EventPublisher`,
//! `IdempotencyStore`, `AuditSink` and `AuditLog`, and the composition root of each service
//! chooses who implements them. Two services may choose differently, each with its own
//! database, and cooperate through events. One transaction never spans two layers.
//!
//! What the ports promise is checked, not described: every layer runs
//! `seiva_core::testing::persistence` against a real database. They do differ in one thing.
//! `seiva::orm` adds the tenant to each query by itself. SeaORM and plain sqlx only expose the
//! scope, so there the filter is yours to write.

#![forbid(unsafe_code)]

#[cfg(feature = "seaorm")]
pub mod seaorm;
