//! Facade layer: the module's versioned public contract and wire DTOs.
//!
//! Naming note: this is the module's INBOUND PORT / Published Language, not
//! the GoF Facade pattern — "facade" is the project's term for the one
//! versioned, permission-guarded contract others see.
//!
//! This is what other modules and the HTTP/gRPC transports see. The
//! `#[seiva_core::facade]` macro (imported here as `facade`) keeps the trait as
//! the single source of truth and generates the `NotesFacade`
//! descriptor read by the OpenAPI/proto generators and the contract checks.
//!
//! The generated controller uses the facade's OWN DTOs as the wire types,
//! so the write DTO derives `serde` and implements `seiva_core::wire::Validate`,
//! the response DTO derives `serde::Serialize`, and the error maps to an
//! RFC 9457 `seiva_core::wire::Problem` — all transport-neutral contract types
//! (ADR 0003), so this layer depends on `seiva-core` and
//! `serde`, and NOT on any transport crate. The HTTP edge renders
//! the `Problem` as `application/problem+json`; another transport maps it
//! its own way.
#![allow(async_fn_in_trait)]

use seiva_core::wire::{Problem, Validate, ValidationError};
use seiva_core::{facade, WireSchema};
use serde::{Deserialize, Serialize};

/// Command DTO: the JSON body of `create`, validated by the controller's
/// `Valid<T>` extractor. Rename `Record`/`title` to the real shape.
/// `WireSchema` publishes its real fields to the OpenAPI document.
#[derive(Debug, Clone, Deserialize, Serialize, WireSchema)]
pub struct CreateRecord {
    /// The record's title; must be non-empty after trimming.
    pub title: String,
}

impl Validate for CreateRecord {
    fn validate(&self) -> Result<(), ValidationError> {
        if self.title.trim().is_empty() {
            return Err(ValidationError::new("title must not be empty"));
        }
        Ok(())
    }
}

/// Response DTO: what `create` returns. Never a domain type — the
/// application layer maps the domain entity to this at the boundary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, WireSchema)]
pub struct RecordDto {
    /// The record's identifier.
    pub id: u128,
    /// The record's title.
    pub title: String,
}

/// Response DTO: a list of records returned by `list`. A NAMED wrapper (not a
/// bare `Vec`) so the OpenAPI document and the gRPC proto name the list shape.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, WireSchema)]
pub struct RecordList {
    /// The records in this response.
    pub items: Vec<RecordDto>,
}

/// The facade's error type: one variant per way the contract can fail, so the
/// TYPE decides the HTTP status. The controller maps it to an RFC 9457 problem
/// via this `Into<Problem>`, so the module owns how failures surface. Add a
/// variant (and its status) for each new failure, e.g. `NotFound` → 404.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecordError {
    /// The command broke a domain rule (e.g. an empty title). `422`.
    Invalid(String),
    /// An infrastructure failure (repository, transaction). `500`, with a
    /// generic detail: the application logs the cause, it is never sent
    /// to the client (OWASP API8).
    Internal,
}

impl std::fmt::Display for RecordError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RecordError::Invalid(detail) => f.write_str(detail),
            RecordError::Internal => f.write_str("an internal error occurred"),
        }
    }
}

impl std::error::Error for RecordError {}

impl From<RecordError> for Problem {
    fn from(error: RecordError) -> Self {
        let detail = error.to_string();
        match error {
            RecordError::Invalid(_) => Problem::unprocessable_entity(detail),
            RecordError::Internal => Problem::internal(detail),
        }
    }
}

/// The `notes` module's versioned public contract.
#[facade(version = "v1")]
pub trait Notes {
    /// Create a record (guarded; `POST /v1/notes`).
    // BENCHMARK: the scaffold guards this with `#[requires("notes.create")]`.
    // With no authenticator wired that answers 403, and no other app in this
    // harness has an auth layer, so it is declared `#[public]` instead to
    // compare like with like. The only edit to the generated code; see the
    // README.
    #[public]
    async fn create(&self, cmd: CreateRecord) -> Result<RecordDto, RecordError>;

    /// List records (guarded; `GET /v1/notes`). The controller routes a
    /// method named `list` to the resource's collection GET automatically.
    #[requires("notes.read")]
    async fn list(&self) -> Result<RecordList, RecordError>;
}
