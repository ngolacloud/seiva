//! What the `seiva` and `cargo-seiva` binaries are made of (ADR 0061).
//!
//! | module | holds |
//! | --- | --- |
//! | [`scaffold`] | the generators: projects, modules, services |
//! | [`manifest`] | `module.toml` |
//! | [`schema`] | the project's schema: its migrations and its models |
//! | [`lint`] | the architecture rules `seiva lint` and `cargo seiva lint` check |
//!
//! It is a library so that the tests and both binaries share one implementation.
//! It is not an API: install the CLI, do not depend on this crate.

#![forbid(unsafe_code)]

pub mod lint;
pub mod manifest;
pub mod scaffold;
pub mod schema;
