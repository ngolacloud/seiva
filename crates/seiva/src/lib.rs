//! Delonix Seiva — a Rust backend framework for robust, high-criticality
//! systems, with the ease of FastAPI and NestJS, a production- and
//! cluster-ready server, and a pluggable data layer (sqlx by default).
//!
//! This crate is the framework entrypoint a downstream application depends on.
//! It is deliberately thin today: the foundation (repository, contract origin,
//! default bus) is fixed by ADR 0001, the core ports and their test doubles by
//! ADR 0002, and the runtime (HTTP/gRPC, the application-layer command/query
//! dispatch, the worker runtime) is built on top in later phases. The ports an
//! application codes against are re-exported here from [`seiva_core::ports`] so
//! downstream code has a single import.
//!
//! The core never depends on DORM: the ORM enters only through the
//! `seiva-persistence` gateway behind the `dorm` feature (ADR 0001, decision 5).

#![forbid(unsafe_code)]

// Let macro-generated code name this crate by its absolute path (`::seiva::..`)
// even inside this crate's own tests, mirroring how downstream code sees it.
extern crate self as seiva;

/// The trait-only boundary the application layer codes against.
pub mod ports {
    pub use seiva_core::ports::*;
}

pub mod admin;
#[cfg(feature = "agent")]
pub mod agent;
#[cfg(feature = "ai-gateway")]
pub mod ai_gateway;
#[cfg(feature = "ambient-tx")]
pub mod ambient_tx;
#[cfg(feature = "auth")]
pub mod auth;
#[cfg(feature = "client")]
pub mod client;
pub mod config;
#[cfg(feature = "console-admin")]
pub mod console_admin;
#[cfg(feature = "egress")]
pub mod egress;
#[cfg(feature = "events")]
pub mod events;
pub mod grpc;
#[cfg(feature = "http")]
pub mod http;
#[cfg(feature = "identity")]
pub mod identity;
#[cfg(feature = "jobs")]
pub mod jobs;
#[cfg(feature = "kms")]
pub mod kms;
#[cfg(feature = "llm")]
pub mod llm;
#[cfg(feature = "mail")]
pub mod mail;
#[cfg(feature = "mcp-server")]
pub mod mcp_server;
#[cfg(feature = "messaging")]
pub mod messaging;
#[cfg(feature = "mfa")]
pub mod mfa;
#[cfg(feature = "notifications")]
pub mod notifications;
#[cfg(feature = "oauth")]
pub mod oauth;
pub mod observability;
pub mod openapi;
#[cfg(feature = "orm")]
pub mod orm;
#[cfg(feature = "sqlx")]
pub mod persistence;
#[cfg(feature = "rag")]
pub mod rag;
#[cfg(feature = "ratelimit-redis")]
pub mod ratelimit;
#[cfg(feature = "realtime")]
pub mod realtime;
#[cfg(feature = "resilience")]
pub mod resilience;
#[cfg(feature = "scim")]
pub mod scim;
pub mod seed;
#[cfg(feature = "server")]
pub mod server;
/// The former path of [`persistence::sqlx`] (ADR 0062). It goes in the release after 0.7.
#[cfg(feature = "sqlx")]
#[deprecated(
    since = "0.7.0",
    note = "use `seiva::persistence::sqlx`; `seiva upgrade` rewrites a project"
)]
pub mod sqlx {
    pub use crate::persistence::sqlx::*;
}
#[cfg(feature = "storage")]
pub mod storage;
#[cfg(feature = "webhooks")]
pub mod webhooks;
#[cfg(feature = "worker")]
pub mod worker;

pub use seiva_core::{contract, cqrs, event, id, register_event, schema};

/// A 128-bit identifier that crosses the wire as a JSON string (ADR 0018), so no
/// client loses precision above 2^53. Use it for id fields on wire DTOs.
pub use seiva_core::WireId;

/// Marks a trait as a module's versioned public contract (ADR 0001). See
/// [`contract`] for what it generates and the hand-written equivalent.
///
/// Despite the name, this is NOT the GoF *Facade* pattern (which hides a complex
/// subsystem). It is the module's **inbound port / Published Language** — the one
/// versioned, permission-guarded contract other modules and the HTTP/gRPC
/// transports see. "facade" is the project's established term for that role.
pub use seiva_core::facade;

/// Re-exported so the code `#[seiva::facade]` generates can submit each facade
/// into the discovery inventory via `inventory::submit!` without
/// the facade crate depending on `inventory` directly.
pub use seiva_core::inventory;

/// Re-exported so `#[derive(WireSchema)]` output can name `serde_json::Value`
/// without the DTO's crate depending on
/// `serde_json` directly.
pub use seiva_core::serde_json;

/// Derives [`schema::WireSchema`] for a DTO — the type contributes its own JSON
/// Schema fragment and registers it by name for the OpenAPI generator (ADR 0007).
/// See [`schema`] for what it generates and the hand-written equivalent.
pub use seiva_core::WireSchema;

/// Generates a facade-driven axum router from an `impl <Facade> for <Service>`
/// block: one route per method, its path version and required permission read
/// from the facade descriptor (never hard-coded). Applied as
/// `#[seiva::controller]`; the HTTP primitives it emits live in `seiva::http`.
pub use seiva_macros::controller;

/// Generates the agent tools of a facade from an `impl <Facade> for <Service>`
/// block: the methods the facade marked `#[tool(effect = ..)]`, dispatched to the
/// service with the caller's context (ADR 0048 §3). Applied as
/// `#[seiva::tools]`; served by `seiva::mcp_server` (feature `mcp-server`).
pub use seiva_macros::tools;

/// The framework version, surfaced to the CLI and to `health` endpoints.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Whether the `dorm` cargo feature is on in this build.
///
/// It reports the **flag**, not a linked data layer, and the difference matters:
/// this crate has no dependency on DORM and never will (ADR 0001, decision 5).
/// DORM enters a project only through the separate `seiva-persistence` gateway,
/// which is excluded from the workspace and unpublished, and which a project
/// depends on directly. So the feature marks the boundary — code behind it is
/// compiled — while no DORM code is linked into a binary by this crate on
/// either setting. A project's actual data layer is the `[data] layer` key of
/// its `seiva.toml`, which is what `seiva doctor` reports under `project`.
pub const DORM_ENABLED: bool = cfg!(feature = "dorm");
