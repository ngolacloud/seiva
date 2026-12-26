//! The data-layer admin proof: a compact CRUD module (`Catalog`) on `seiva::orm` that
//! the admin console drives through its CONTRACT OPERATIONS (ADR 0009 Phase-3).
//!
//! `Catalog` exposes the five CRUD operations over a real PostgreSQL table
//! (`catalog_items`): each handler runs inside a [`SqlxUnitOfWork`] transaction, whose
//! scope limits every query of the model to the caller's tenant. The console
//! never touches the table: it calls `create`/`get`/`list`/`update`/`delete`, so
//! the module keeps its domain invariants (§4/§5). It registers an `AdminResource`
//! (ADR 0009) so the console surfaces it, gated by `catalog.*` permissions.

#![forbid(unsafe_code)]

use std::sync::Arc;
use std::time::Duration;

use axum::http::StatusCode;
use seiva::admin::{AdminPermissions, AdminResource};
use seiva::http::{fingerprint, scoped_key, Ctx, Problem, Validate, ValidationError};
use seiva::orm::{Error, Model};
use seiva::persistence::sqlx::{idempotency_migrations, PgPool, SqlxUnitOfWork};
use seiva::{controller, facade, register_admin};
use seiva_core::ports::{IdempotencyOutcome, IdempotencyStore, Scope, UnitOfWork};
use serde::{Deserialize, Serialize};

/// The durable idempotency window: a key is honoured for replay for this long
/// after its first use (ADR 0011). A day is a generous client-retry horizon.
const IDEMPOTENCY_TTL: Duration = Duration::from_secs(24 * 60 * 60);

/// DDL for the demo table. `IF NOT EXISTS`, so a second run is a no-op. Every row
/// carries a `tenant`; the operations scope by the caller's tenant (`&Ctx`), so a
/// caller never sees or touches another tenant's rows (server-side, ADR 0006).
#[must_use]
pub fn catalog_table_ddl() -> &'static str {
    "CREATE TABLE IF NOT EXISTS catalog_items (\
       id bigserial PRIMARY KEY, \
       tenant TEXT NOT NULL, \
       name TEXT NOT NULL, \
       price BIGINT NOT NULL, \
       cost BIGINT NOT NULL DEFAULT 0, \
       version BIGINT NOT NULL DEFAULT 1)"
}

/// Creates the demo table and the idempotency table. Running it twice is a no-op.
///
/// # Errors
///
/// A database failure.
pub async fn create_tables(pool: &PgPool) -> Result<(), sqlx::Error> {
    let table = catalog_table_ddl().to_owned();
    for sql in std::iter::once(table).chain(idempotency_migrations()) {
        sqlx::query(sqlx::AssertSqlSafe(sql)).execute(pool).await?;
    }
    Ok(())
}

/// The row. `tenant_scoped` puts the caller's tenant in every query, and `version` refuses
/// a save over a row that changed since it was read.
#[derive(Model, Debug, Clone)]
#[model(table = "catalog_items", tenant_scoped)]
pub struct CatalogItem {
    #[field(primary_key)]
    id: i64,
    tenant: String,
    name: String,
    price: i64,
    #[field(default = "0")]
    cost: i64,
    #[field(version, default = "1")]
    version: i64,
}

impl CatalogItem {
    /// The row as the caller may see it: `cost` only with `catalog.cost.view`.
    fn shown_to(self, ctx: &Ctx) -> Result<ItemDto, CatalogError> {
        Ok(ItemDto {
            id: u64::try_from(self.id).map_err(err)?,
            name: self.name,
            price: self.price,
            cost: ctx.has(COST_PERMISSION).then_some(self.cost),
            version: u64::try_from(self.version).map_err(err)?,
        })
    }
}

/// Create body.
#[derive(Debug, Clone, Deserialize, Serialize, seiva::WireSchema)]
pub struct CreateItem {
    /// The item's name (non-empty).
    pub name: String,
    /// The item's price, in minor units.
    pub price: i64,
    /// The internal cost (a masked field): only returned to a caller holding
    /// `catalog.cost.view`. Optional on create (defaults to 0).
    #[serde(default)]
    pub cost: Option<i64>,
}

impl Validate for CreateItem {
    fn validate(&self) -> Result<(), ValidationError> {
        if self.name.trim().is_empty() {
            return Err(ValidationError::new("name must not be empty"));
        }
        Ok(())
    }
}

/// Update body: the id, the expected version (optimistic concurrency) plus the
/// new field values.
#[derive(Debug, Clone, Deserialize, Serialize, seiva::WireSchema)]
pub struct UpdateItem {
    /// The id of the item to change.
    pub id: u64,
    /// The version the caller last saw (from a prior read). The update applies
    /// only if the stored version still matches — otherwise the row changed under
    /// the caller and the update is a `409` (optimistic concurrency, ETag-style).
    pub version: u64,
    /// The new name (non-empty).
    pub name: String,
    /// The new price.
    pub price: i64,
    /// The new internal cost (masked field); defaults to 0 if omitted.
    #[serde(default)]
    pub cost: Option<i64>,
}

impl Validate for UpdateItem {
    fn validate(&self) -> Result<(), ValidationError> {
        if self.name.trim().is_empty() {
            return Err(ValidationError::new("name must not be empty"));
        }
        Ok(())
    }
}

/// List query (read from the query string on `GET /v1/catalogs`): optional
/// substring search, ordering and pagination. Every field is optional, so an
/// empty query lists the first page in the default order. The server validates
/// `order` against a fixed allow-list (mirroring the registered `ordering`) and
/// clamps `page_size`, so a client can never inject a column name or ask for an
/// unbounded page.
#[derive(Debug, Clone, Default, Deserialize, Serialize, seiva::WireSchema)]
pub struct ListQuery {
    /// Case-insensitive substring to match against the name (parameterised ILIKE).
    #[serde(default)]
    pub search: Option<String>,
    /// Column to order by: `id` or `name` (anything else falls back to `id`).
    #[serde(default)]
    pub order: Option<String>,
    /// Order descending instead of ascending.
    #[serde(default)]
    pub desc: Option<bool>,
    /// Zero-based page index (default 0).
    #[serde(default)]
    pub page: Option<u32>,
    /// Rows per page (default 25, clamped to 1..=100).
    #[serde(default)]
    pub page_size: Option<u32>,
}

/// Delete body: just the id.
#[derive(Debug, Clone, Deserialize, Serialize, seiva::WireSchema)]
pub struct DeleteItem {
    /// The id of the item to remove.
    pub id: u64,
}

impl Validate for DeleteItem {
    fn validate(&self) -> Result<(), ValidationError> {
        Ok(())
    }
}

/// Response DTO. Also `Deserialize` so a stored idempotent response can be read
/// back for a replay (ADR 0011).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, seiva::WireSchema)]
pub struct ItemDto {
    /// The item's id.
    pub id: u64,
    /// The item's name.
    pub name: String,
    /// The item's price.
    pub price: i64,
    /// The internal cost — a **masked** field: `None` (omitted) unless the caller
    /// holds `catalog.cost.view`. The mask is applied server-side from the `&Ctx`,
    /// so an unauthorized caller never receives the value.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cost: Option<i64>,
    /// The row's current version — the value a client echoes back in `UpdateItem`
    /// so a stale edit is rejected (optimistic concurrency).
    pub version: u64,
}

/// The facade's error type: a message plus the HTTP status it maps to. Mapped to
/// an RFC 9457 problem by the controller. Most boundary failures are `422`
/// (unprocessable); an idempotency conflict is `409` (ADR 0011).
#[derive(Debug, Clone)]
pub struct CatalogError {
    /// The HTTP status this error maps to.
    pub status: StatusCode,
    /// The human-readable detail.
    pub message: String,
}

impl CatalogError {
    /// A `422 Unprocessable Entity` boundary error.
    fn unprocessable(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::UNPROCESSABLE_ENTITY,
            message: message.into(),
        }
    }

    /// A `409 Conflict` — an idempotency key reused with different content, or a
    /// first request with this key still in flight.
    fn conflict(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::CONFLICT,
            message: message.into(),
        }
    }
}

impl From<CatalogError> for Problem {
    fn from(error: CatalogError) -> Self {
        Problem::new(error.status, "Catalog error").with_detail(error.message)
    }
}

/// The `catalog` module's public contract: full CRUD over catalogue items.
#[facade(version = "v1")]
pub trait Catalog {
    /// Create an item (`POST /v1/catalogs`), owned by the caller's tenant.
    #[requires("catalog.create")]
    async fn create(&self, ctx: &Ctx, cmd: CreateItem) -> Result<ItemDto, CatalogError>;

    /// Fetch one of the caller's tenant's items by id (`GET /v1/catalogs/{id}`).
    #[requires("catalog.read")]
    async fn get(&self, ctx: &Ctx, id: u64) -> Result<ItemDto, CatalogError>;

    /// List the caller's tenant's items (`GET /v1/catalogs`), with optional
    /// search, ordering and pagination from the query string.
    #[requires("catalog.read")]
    async fn list(&self, ctx: &Ctx, query: ListQuery) -> Result<Vec<ItemDto>, CatalogError>;

    /// Change one of the caller's tenant's items (`POST /v1/catalogs/update`).
    #[requires("catalog.change")]
    async fn update(&self, ctx: &Ctx, cmd: UpdateItem) -> Result<ItemDto, CatalogError>;

    /// Delete one of the caller's tenant's items (`POST /v1/catalogs/delete`).
    #[requires("catalog.delete")]
    async fn delete(&self, ctx: &Ctx, cmd: DeleteItem) -> Result<(), CatalogError>;
}

// Surface `catalog` in the admin console (ADR 0009): couples only to the
// framework contract, not the admin UI. Permissions mirror the facade guards.
register_admin!(AdminResource {
    namespace: "catalog",
    // Must equal the OpenAPI resource segment, which is the facade name lowercased
    // AND pluralised (`Catalog` -> `catalogs`), so the console pairs the resource
    // with its `/v1/catalogs/...` operations.
    resource: "catalogs",
    label: "Catalogue",
    facade: "Catalog",
    version: "v1",
    list_fields: &["id", "name", "price"],
    search_fields: &["name"],
    filters: &[],
    ordering: &["id", "name"],
    page_size: 25,
    permissions: AdminPermissions {
        view: "catalog.read",
        create: "catalog.create",
        change: "catalog.change",
        delete: "catalog.delete",
    },
});

/// The `Catalog` service: each operation runs inside a [`SqlxUnitOfWork`]
/// transaction. `Clone` (holds an `Arc`) so the generated router can hold it as axum
/// state.
#[derive(Clone)]
pub struct CatalogController {
    uow: Arc<SqlxUnitOfWork>,
    idem: Arc<dyn IdempotencyStore>,
}

impl CatalogController {
    /// Builds the controller over a unit of work and an idempotency store
    /// (both durable, cross-replica — the store makes a retried write dedupe even
    /// across replicas, ADR 0011).
    #[must_use]
    pub fn new(uow: Arc<SqlxUnitOfWork>, idem: Arc<dyn IdempotencyStore>) -> Self {
        Self { uow, idem }
    }
}

/// Maps a boundary error to the facade error type (`422`).
fn err(e: impl std::fmt::Display) -> CatalogError {
    CatalogError::unprocessable(e.to_string())
}

/// What a `create` attempt resolved to inside the transaction, so the `409`
/// idempotency conflicts map to the right status *after* the transaction commits
/// (returning them as an `Err` from the closure would roll back and remap to 422).
enum CreateOutcome {
    /// A fresh insert or a replayed prior response — both an idempotent success.
    Done(ItemDto),
    /// A `409`: the key is reused with different content, or its first request is
    /// still in flight.
    Conflict(&'static str),
}

/// The caller's tenant, fail-closed: an untenanted or anonymous caller gets an error,
/// never a global transaction. Passed to [`UnitOfWork::transaction`], it limits every
/// query the body runs to that tenant.
fn scope_of(ctx: &Ctx) -> Result<Scope, CatalogError> {
    ctx.tenant()
        .and_then(Scope::tenant)
        .ok_or_else(|| CatalogError::unprocessable("caller has no tenant"))
}

const COST_PERMISSION: &str = "catalog.cost.view";

#[controller]
impl Catalog for CatalogController {
    async fn create(&self, ctx: &Ctx, cmd: CreateItem) -> Result<ItemDto, CatalogError> {
        let scope = scope_of(ctx)?;
        // Durable idempotency is opt-in: when the caller sent an `Idempotency-Key`,
        // fold it (scoped to this identity + operation) and a canonical fingerprint
        // of the body into the store. The claim runs INSIDE the transaction, so the
        // reservation commits atomically with the insert — two replicas racing one
        // key resolve to exactly one insert (ADR 0011).
        let idem = ctx.idempotency_key().map(|key| {
            let scoped = scoped_key(ctx.principal(), ctx.method(), ctx.path(), key);
            let body = serde_json::to_value(&cmd).unwrap_or(serde_json::Value::Null);
            let print = fingerprint(ctx.method(), ctx.path(), None, &body);
            (scoped, print)
        });
        let store = Arc::clone(&self.idem);
        let new = NewCatalogItem {
            tenant: ctx.tenant().unwrap_or_default().to_owned(),
            name: cmd.name,
            price: cmd.price,
            cost: cmd.cost,
        };
        let outcome = self
            .uow
            .transaction(scope, move || async move {
                if let Some((scoped, print)) = &idem {
                    match store.begin(scoped, print, IDEMPOTENCY_TTL).await? {
                        IdempotencyOutcome::Fresh => {} // fall through to the insert
                        IdempotencyOutcome::Replay(bytes) => {
                            return Ok(CreateOutcome::Done(serde_json::from_slice(&bytes)?));
                        }
                        IdempotencyOutcome::Mismatch => {
                            return Ok(CreateOutcome::Conflict(
                                "this Idempotency-Key was already used for a request with different content",
                            ));
                        }
                        // In progress, or a future outcome kind: refuse rather than
                        // silently re-run the insert, as seiva::http's bus does.
                        _ => {
                            return Ok(CreateOutcome::Conflict(
                                "a request with this Idempotency-Key is still being processed; retry shortly",
                            ));
                        }
                    }
                }
                let row = CatalogItem::objects().create(new).await?;
                let dto = row.shown_to(ctx).map_err(|e| e.message)?;
                // Persist the response for replay — the exact bytes a retry returns.
                if let Some((scoped, _)) = &idem {
                    store.finish(scoped, &serde_json::to_vec(&dto)?).await?;
                }
                Ok(CreateOutcome::Done(dto))
            })
            .await
            .map_err(err)?;
        match outcome {
            CreateOutcome::Done(dto) => Ok(dto),
            CreateOutcome::Conflict(msg) => Err(CatalogError::conflict(msg)),
        }
    }

    async fn get(&self, ctx: &Ctx, id: u64) -> Result<ItemDto, CatalogError> {
        let this =
            CatalogItem::objects().filter(catalog_item::id.eq(i64::try_from(id).map_err(err)?));
        self.uow
            .transaction(scope_of(ctx)?, || async { Ok(this.first().await?) })
            .await
            .map_err(err)?
            .ok_or_else(|| CatalogError::unprocessable("item not found"))?
            .shown_to(ctx)
    }

    async fn list(&self, ctx: &Ctx, query: ListQuery) -> Result<Vec<ItemDto>, CatalogError> {
        // The order column comes from a FIXED allow-list (mirrors the registered
        // `ordering`); anything else falls back to `id`.
        let descending = query.desc.unwrap_or(false);
        let order = match (query.order.as_deref(), descending) {
            (Some("name"), false) => catalog_item::name.asc(),
            (Some("name"), true) => catalog_item::name.desc(),
            (_, false) => catalog_item::id.asc(),
            (_, true) => catalog_item::id.desc(),
        };
        let page_size = i64::from(query.page_size.unwrap_or(25).clamp(1, 100));
        let offset = i64::from(query.page.unwrap_or(0)).saturating_mul(page_size);
        let mut items = CatalogItem::objects()
            .order_by([order])
            .limit(page_size)
            .offset(offset);
        if let Some(term) = query.search.filter(|s| !s.trim().is_empty()) {
            items = items.filter(catalog_item::name.icontains(term));
        }
        self.uow
            .transaction(scope_of(ctx)?, || async { Ok(items.all().await?) })
            .await
            .map_err(err)?
            .into_iter()
            .map(|row| row.shown_to(ctx))
            .collect()
    }

    async fn update(&self, ctx: &Ctx, cmd: UpdateItem) -> Result<ItemDto, CatalogError> {
        let this =
            CatalogItem::objects().filter(catalog_item::id.eq(i64::try_from(cmd.id).map_err(err)?));
        let version = i64::try_from(cmd.version).map_err(err)?;
        // `None` is a missing row, and the inner error a save that lost its race.
        let saved = self
            .uow
            .transaction(scope_of(ctx)?, || async {
                let Some(mut row) = this.first().await? else {
                    return Ok(None);
                };
                row.name = cmd.name;
                row.price = cmd.price;
                row.cost = cmd.cost.unwrap_or(0);
                match seiva::orm::model::update_if_version(&mut row, version).await {
                    Ok(()) => Ok(Some(Ok(row))),
                    Err(Error::Conflict { .. }) => Ok(Some(Err(CatalogError::conflict(
                        "the item was modified since you loaded it (version conflict); reload and retry",
                    )))),
                    Err(other) => Err(other.into()),
                }
            })
            .await
            .map_err(err)?;
        saved
            .ok_or_else(|| CatalogError::unprocessable("item not found"))??
            .shown_to(ctx)
    }

    async fn delete(&self, ctx: &Ctx, cmd: DeleteItem) -> Result<(), CatalogError> {
        let this =
            CatalogItem::objects().filter(catalog_item::id.eq(i64::try_from(cmd.id).map_err(err)?));
        self.uow
            .transaction(scope_of(ctx)?, || async { Ok(this.delete().await?) })
            .await
            .map(drop)
            .map_err(err)
    }
}
