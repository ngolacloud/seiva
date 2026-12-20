//! Native DuckDB surfaces for Seiva (ADR 0057) — the bulk data engine.
#![forbid(unsafe_code)]

#[cfg(feature = "bulk")]
pub mod bulk;
