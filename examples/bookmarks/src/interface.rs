//! Interface layer: the HTTP/gRPC transport. It wires this module's facade
//! to the real framework transports.
//!
//! LAYERING DECISION: the `#[seiva::controller]` lives HERE, not in
//! `application`, so the application layer stays transport-free. The
//! controller [`BookmarksController<R, G, U, E>`] is GENERIC over the four
//! ports (repository, id generator, unit of work, event publisher), so this
//! layer depends only on `application` (the service and the `RecordRepository`
//! port) and NEVER on `infrastructure` — the layering rule forbids
//! `interface -> infrastructure`. A concrete self type is still what
//! `#[seiva::controller]` dispatches through, but `BookmarksController<R, G, U, E>`
//! is concrete once the ports are chosen, and the macro propagates the
//! generics + their bounds onto the generated router.
//!
//! The macro generates a `bookmarks_router(service)` builder whose route
//! version and per-route permission come from the facade descriptor at run
//! time. The COMPOSITION ROOT in `apps/` picks the concrete adapters and
//! calls `bookmarks_router(BookmarksController::new(repo, ids, uow, events))`. The same
//! descriptor drives this module's OpenAPI document ([`openapi`]), so the
//! wire contract is generated, never hand-maintained.

use std::sync::Arc;

use crate::application::{RecordRepository, RecordService};
use crate::facade::{Bookmarks, BookmarksFacade, CreateRecord, RecordDto, RecordError, RecordList};
use seiva::contract::Facade;
use seiva::controller;
use seiva_core::ports::{EventPublisher, IdGenerator, UnitOfWork};

/// Transport adapter: a concrete `Bookmarks` service exposed over HTTP,
/// generic over the repository port `R` and the id-generator port `G`.
/// Held behind an [`Arc`] so it is `Clone + Send + Sync + 'static` — the
/// bound the generated `bookmarks_router` places on its axum state — without
/// requiring the service or its ports to be `Clone`.
pub struct BookmarksController<R, G, U, E>(Arc<RecordService<R, G, U, E>>);

// Manual `Clone` (not derived): the controller is `Clone` for ANY port set
// because it only holds an `Arc`; the derive would wrongly demand each port
// be `Clone`.
impl<R, G, U, E> Clone for BookmarksController<R, G, U, E> {
    fn clone(&self) -> Self {
        Self(Arc::clone(&self.0))
    }
}

impl<R, G, U, E> BookmarksController<R, G, U, E> {
    /// Builds the controller over the given ports (repository, id generator, unit
    /// of work, event publisher). The composition root in `apps/` chooses them
    /// (the in-memory adapters, or sqlx-backed ones); the interface never names a
    /// concrete adapter.
    pub fn new(repository: R, ids: G, uow: U, events: E) -> Self {
        BookmarksController(Arc::new(RecordService {
            repository,
            ids,
            uow,
            events,
        }))
    }
}

#[controller]
impl<R, G, U, E> Bookmarks for BookmarksController<R, G, U, E>
where
    R: RecordRepository + Send + Sync + 'static,
    G: IdGenerator + Send + Sync + 'static,
    U: UnitOfWork + Send + Sync + 'static,
    E: EventPublisher + Send + Sync + 'static,
{
    async fn create(&self, cmd: CreateRecord) -> Result<RecordDto, RecordError> {
        self.0.create(cmd).await
    }

    async fn list(&self) -> Result<RecordList, RecordError> {
        self.0.list().await
    }
}

/// The module's OpenAPI 3.1 document, generated from the facade descriptor.
/// (A proto3 document is available from the same descriptor via
/// `seiva proto`; it is not generated per-module to keep this crate free
/// of the gRPC generator.)
pub fn openapi() -> serde_json::Value {
    seiva::openapi::openapi_document(
        seiva::openapi::ApiInfo {
            title: "bookmarks API".to_string(),
            version: BookmarksFacade::DESCRIPTOR.version.to_string(),
        },
        &[BookmarksFacade::DESCRIPTOR],
    )
}

/// The `demo/` demonstration data, embedded at build time (ADR 0022).
/// Declared in the seed registry as a DEMO source and applied by
/// [`load_demo`] — in DEV ONLY — through the facade, so each row runs the
/// real use case (the domain invariants, and the event where the facade
/// publishes one). It never ships to production.
const DEMO_CSV: &str = include_str!("../demo/record.csv");

seiva::register_seed!(seiva::seed::SeedSource {
    module: "bookmarks",
    resource: "record",
    csv: DEMO_CSV,
    demo: true,
});

/// Loads the `demo/` data through the facade. The composition root calls
/// this only when `config.env.is_development()`, so demo data never reaches
/// production. Invalid rows are reported and skipped, never fatal; returns
/// the number of rows accepted.
pub async fn load_demo<R, G, U, E>(controller: &BookmarksController<R, G, U, E>) -> usize
where
    R: RecordRepository + Send + Sync + 'static,
    G: IdGenerator + Send + Sync + 'static,
    U: UnitOfWork + Send + Sync + 'static,
    E: EventPublisher + Send + Sync + 'static,
{
    let mut loaded = 0;
    for row in seiva::seed::parse_csv(DEMO_CSV) {
        let Some(title) = row.get("title") else {
            continue;
        };
        match controller
            .create(CreateRecord {
                title: title.clone(),
            })
            .await
        {
            Ok(_) => loaded += 1,
            Err(error) => eprintln!("seiva: skipping demo row: {error}"),
        }
    }
    loaded
}
