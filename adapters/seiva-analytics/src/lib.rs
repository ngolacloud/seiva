//! Native DuckDB surfaces for Seiva (ADR 0057) — the bulk data engine, the
//! read-only invariant, and the analytical read port.
#![forbid(unsafe_code)]

#[cfg(feature = "analytics")]
pub mod analytics;
#[cfg(feature = "bulk")]
pub mod bulk;
