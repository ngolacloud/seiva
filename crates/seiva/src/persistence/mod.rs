//! The data layers `seiva` brings, each in a module named after its tool (ADR 0062).
//!
//! The contract is the ports of `seiva-core`, and
//! `seiva_core::testing::persistence` (feature `testing`) is the suite a layer passes. A
//! service picks its layer in the composition root, and only `infrastructure` names one.
//!
//! [`sqlx`] is the default, on PostgreSQL. [`seiva::orm`](crate::orm) is over it,
//! and shares everything it brings. The layer over SeaORM is in the crate
//! `seiva-persistence`, which is not published.

pub mod sqlx;
