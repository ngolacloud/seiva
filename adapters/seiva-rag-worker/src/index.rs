//! `seiva::rag::VectorIndex` over DORM's RAG shadow tables (ADR 0048, G8).
//!
//! DORM keeps one shadow table per `#[derive(Rag)]` model (`dorm_rag_<table>`):
//! the record key, the chunk index, the text, the vector, a content hash, the
//! embedder id and dimension, and copies of the tenant and of the
//! `#[rag(metadata = [...])]` columns. [`DormRagIndex`] searches one of them for
//! `seiva::rag`'s `Retriever` / `answer` / `SearchTool`:
//!
//! ```text
//! search(query, AccessFilter::of(caller))
//!   SELECT … FROM dorm_rag_tickets r JOIN tickets m ON m.id = r.record_pk
//!    WHERE r.record_pk IN (SELECT tickets.id FROM tickets        -- DORM's compiler, through
//!                           WHERE tickets.tenant = $1             --   its tenant scope
//!                             AND (tickets.needs IS NULL OR tickets.needs IN ($2, …)))
//!      AND r.embedder = $route AND r.embedder_version = $dim     -- same route, same width
//!    ORDER BY r.embedding <=> $query                             -- cosine distance
//!    LIMIT $k
//! ```
//!
//! **How the reader's [`AccessFilter`](seiva::rag::AccessFilter) maps onto DORM.**
//! DORM stores no ACL of its own, and its shadow table's copies of the tenant and
//! metadata are refreshed only when a chunk is re-embedded (a change to a
//! metadata column alone enqueues the row, but the worker rewrites only chunks
//! whose text or embedder changed). So the access decision is made against the
//! **model's rows**, the way DORM's own semantic search pre-filters: a subquery of
//! primary keys built by DORM's compiler through its scope seam
//! (`dorm_core::scope`), which folds in —
//!
//! - *the tenant*: for a `tenant_scoped` model the reader's tenant, under
//!   `db::with_tenant` — the predicate every DORM query gets; a reader with no
//!   tenant sees nothing (DORM would refuse the query, fail-closed). A model that
//!   is not tenant-scoped is visible to every tenant in DORM, so its chunks are
//!   **shared** (`Access::tenant = None`) — the same rule;
//! - *soft delete*: a soft-deleted row's chunks are hidden, and a deleted row's
//!   chunks disappear at once (the join), before the worker drains its event;
//! - *the permission*: none (anyone in the tenant), one permission for the whole
//!   model ([`DormIndexConfig::requires`]), or a **field** of the row holding the
//!   permission a reader needs ([`DormIndexConfig::permission_field`]; `NULL` =
//!   anyone in the tenant).
//!
//! All of it is in the `WHERE`, before `ORDER BY … LIMIT k`: the top `k` are
//! counted among the chunks the reader may see, and an invisible chunk never
//! leaves the database. With DORM's HNSW index the search turns on pgvector's
//! iterative index scan for its transaction (pgvector ≥ 0.8), so a selective
//! filter keeps the scan going instead of returning fewer than `k` rows.
//!
//! **Provenance.** A hit's document is `<Model>/<pk>`, its source URI
//! `dorm://<Model>/<pk>`; the writer is a fixed name (by default `dorm:<Model>`,
//! the system that indexed it) or a field naming who wrote the row
//! ([`DormIndexConfig::writer_field`]) — then a row whose writer is `NULL` or empty
//! is excluded in the `WHERE`, never returned without provenance.
//!
//! **Scores.** Rows are ordered by pgvector's cosine distance; a hit's score is
//! [`seiva::rag::cosine`] of the stored vector (read back exactly), the function of
//! the in-memory and pgvector indexes. A model whose `#[rag(distance = …)]` is not
//! cosine still ranks by cosine — the port's contract — but DORM's index is built
//! for its own metric, so those searches are exact scans of the visible chunks.
//!
//! **Writes belong to DORM.** The shadow table is derived from the model's rows:
//! a trigger enqueues every change and the worker re-embeds what changed. A chunk
//! written here would be overwritten on the row's next change and would carry
//! columns (hash, metadata copies) that no longer match the row, so
//! [`replace_document`](seiva::rag::VectorIndex::replace_document) is refused with
//! [`RagError::Index`]: write the row, and the worker indexes it.

use async_trait::async_trait;
use dorm_core::compiler::{Plan, Sql};
use dorm_core::db;
use dorm_core::error::Error as DormError;
use dorm_core::expr::Q;
use dorm_core::meta::ModelMeta;
use dorm_core::registry;
use dorm_core::scope;
use dorm_core::value::Value;
use dorm_rag::migrations::shadow_table;
use dorm_rag::DistanceMetric;
use seiva::rag::{
    cosine, Access, AccessFilter, Chunk, Hit, Provenance, RagError, SearchQuery, VectorIndex,
};

/// The oldest pgvector with iterative index scans (0.8.0): without them a
/// filtered search through DORM's HNSW index could return fewer than `k` rows.
pub const MIN_PGVECTOR_FOR_ANN: (u32, u32) = (0, 8);

/// The permission a reader needs to see a model's chunks.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Permission {
    /// None: anyone in the tenant (or anyone, for a model that is not
    /// tenant-scoped).
    Anyone,
    /// The same permission for every chunk of the model.
    Fixed(String),
    /// The permission named, per row, by this model **field**; `NULL` means
    /// anyone in the tenant.
    Field(String),
}

/// Who wrote a chunk, for its [`Provenance`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Writer {
    /// A fixed name (the default is `dorm:<Model>`).
    Fixed(String),
    /// The writer named, per row, by this model **field**; a row without one
    /// (`NULL` or empty) is not returned.
    Field(String),
}

/// Which DORM model to search, and how its rows map to `seiva::rag`'s access and
/// provenance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DormIndexConfig {
    model: String,
    permission: Permission,
    title: Option<String>,
    writer: Writer,
    exact: bool,
}

impl DormIndexConfig {
    /// The registered model `model` (its `#[derive(Model, Rag)]` name, e.g.
    /// `"Ticket"`): no permission, no title, writer `dorm:<Model>`, and DORM's HNSW
    /// index with iterative scans.
    pub fn new(model: impl Into<String>) -> Self {
        let model = model.into();
        Self {
            writer: Writer::Fixed(format!("dorm:{model}")),
            model,
            permission: Permission::Anyone,
            title: None,
            exact: false,
        }
    }

    /// Every chunk of the model needs `permission`.
    pub fn requires(mut self, permission: impl Into<String>) -> Self {
        self.permission = Permission::Fixed(permission.into());
        self
    }

    /// The permission a reader needs is in this field of each row.
    pub fn permission_field(mut self, field: impl Into<String>) -> Self {
        self.permission = Permission::Field(field.into());
        self
    }

    /// The chunk's title is this field of the row.
    pub fn title_field(mut self, field: impl Into<String>) -> Self {
        self.title = Some(field.into());
        self
    }

    /// Every chunk was written by `writer`.
    pub fn writer(mut self, writer: impl Into<String>) -> Self {
        self.writer = Writer::Fixed(writer.into());
        self
    }

    /// Who wrote each row is in this field.
    pub fn writer_field(mut self, field: impl Into<String>) -> Self {
        self.writer = Writer::Field(field.into());
        self
    }

    /// Exact search: no iterative index scan (and no pgvector 0.8 requirement);
    /// the planner may still choose the index, so prefer this only where the
    /// visible chunks are few.
    pub fn exact(mut self) -> Self {
        self.exact = true;
        self
    }

    /// The model.
    pub fn model(&self) -> &str {
        &self.model
    }
}

/// A model field resolved to its database column.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Field {
    name: String,
    column: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum PermissionOf {
    Anyone,
    Fixed(String),
    Field(Field),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum WriterOf {
    Fixed(String),
    Field(Field),
}

/// Everything the search statement needs, as identifiers resolved from DORM's
/// static model metadata — never a caller's text — so it can be built and tested
/// without a database.
#[derive(Debug, Clone)]
struct Shape {
    model: String,
    table: String,
    shadow: String,
    pk_column: String,
    tenant_column: Option<String>,
    permission: PermissionOf,
    title_column: Option<String>,
    writer: WriterOf,
}

/// A [`VectorIndex`] over one DORM model's RAG shadow table. Queries run through
/// DORM's `db` layer, so in the DORM session in scope (the process default, or a
/// `db::with_session`). Cheap to clone.
#[derive(Debug, Clone)]
pub struct DormRagIndex {
    meta: &'static ModelMeta,
    pk_field: &'static str,
    shape: Shape,
    dimensions: u32,
    iterative: bool,
}

impl DormRagIndex {
    /// Resolve `config` against DORM's registry (the model and its
    /// `#[derive(Rag)]` must be linked into this binary) and check the database:
    /// the shadow table exists, its `embedding` column gives the dimension, and —
    /// unless [`exact`](DormIndexConfig::exact) or the model's metric is not cosine —
    /// pgvector has iterative index scans.
    pub async fn open(config: DormIndexConfig) -> Result<Self, RagError> {
        let meta = registry::model(&config.model).map_err(dorm)?;
        let rag = dorm_rag::rags()
            .find(|r| r.model == meta.name)
            .ok_or_else(|| {
                RagError::Index(format!(
                    "model `{}` has no `#[derive(Rag)]` configuration to search",
                    meta.name
                ))
            })?;
        let pk = meta
            .primary_key()
            .ok_or_else(|| RagError::Index(format!("model `{}` has no primary key", meta.name)))?;
        let field = |name: &str, what: &str| model_field(meta, name, what);
        let permission = match &config.permission {
            Permission::Anyone => PermissionOf::Anyone,
            Permission::Fixed(p) if p.trim().is_empty() => {
                return Err(RagError::Invalid("an empty permission".into()))
            }
            Permission::Fixed(p) => PermissionOf::Fixed(p.clone()),
            Permission::Field(f) => PermissionOf::Field(field(f, "permission")?),
        };
        let title_column = config
            .title
            .as_deref()
            .map(|f| field(f, "title").map(|f| f.column))
            .transpose()?;
        let writer = match &config.writer {
            Writer::Fixed(w) if w.trim().is_empty() => {
                return Err(RagError::NoProvenance(meta.name.to_owned()))
            }
            Writer::Fixed(w) => WriterOf::Fixed(w.clone()),
            Writer::Field(f) => WriterOf::Field(field(f, "writer")?),
        };
        let shadow = shadow_table(meta.table);

        let column_type = first_text(
            "SELECT format_type(atttypid, atttypmod) FROM pg_attribute \
             WHERE attrelid = to_regclass($1) AND attname = 'embedding' AND NOT attisdropped",
            &[Value::Text(shadow.clone())],
        )
        .await?;
        let dimensions = column_type
            .as_deref()
            .and_then(parse_vector_type)
            .ok_or_else(|| {
                RagError::Index(format!(
                    "`{shadow}` has no `vector(n)` embedding column ({}): run DORM's RAG \
                     migration for `{}` first",
                    column_type.as_deref().unwrap_or("no such table"),
                    meta.name
                ))
            })?;

        let iterative = !config.exact && rag.distance == DistanceMetric::Cosine;
        if iterative {
            let version = first_text(
                "SELECT extversion FROM pg_extension WHERE extname = 'vector'",
                &[],
            )
            .await?
            .unwrap_or_default();
            if parse_version(&version) < MIN_PGVECTOR_FOR_ANN {
                return Err(RagError::Index(format!(
                    "pgvector {version} has no iterative index scans, so a filtered search \
                     through DORM's HNSW index could return fewer than k chunks: upgrade to \
                     0.8.0 or later, or open the index with `DormIndexConfig::exact()`"
                )));
            }
        }

        Ok(Self {
            meta,
            pk_field: pk.name,
            shape: Shape {
                model: meta.name.to_owned(),
                table: meta.table.to_owned(),
                shadow,
                pk_column: pk.column.to_owned(),
                tenant_column: meta.tenant_field().map(|t| t.column.to_owned()),
                permission,
                title_column,
                writer,
            },
            dimensions,
            iterative,
        })
    }

    /// The model searched.
    pub fn model(&self) -> &str {
        self.meta.name
    }

    /// The shadow table searched.
    pub fn shadow_table(&self) -> &str {
        &self.shape.shadow
    }

    /// The width of the shadow table's vectors.
    pub fn dimensions(&self) -> u32 {
        self.dimensions
    }

    /// A query vector the column can compare: its width, finite, not all zero.
    fn check_query(&self, v: &[f32]) -> Result<(), RagError> {
        check_query(v, self.dimensions, &self.shape.shadow)
    }

    /// The rows the reader may see, as DORM's own pre-filter: a subquery of
    /// primary keys compiled by DORM's one compiler **through its scope seam**
    /// (`dorm_core::scope`), so the reader's tenant and the model's soft delete are
    /// folded in exactly as for any DORM query, plus the permission and writer
    /// conditions. `None` when the reader can see nothing (a tenant-scoped model
    /// and a reader with no tenant: DORM would refuse the query, fail-closed).
    async fn prefilter(&self, filter: &AccessFilter) -> Result<Option<Sql>, RagError> {
        let plan = reader_plan(self.meta, self.pk_field, &self.shape, filter);
        let sql = match (self.shape.tenant_column.is_some(), filter.tenant()) {
            (true, None) => return Ok(None),
            (true, Some(t)) => {
                db::with_tenant(t.to_owned(), async { scope::compile_select(&plan) }).await
            }
            (false, _) => scope::compile_select(&plan),
        };
        sql.map(Some).map_err(dorm)
    }
}

/// The pre-filter plan: the primary key only, unordered, with the permission
/// and writer conditions (the tenant and soft delete are added by DORM's scope).
fn reader_plan(
    meta: &'static ModelMeta,
    pk_field: &str,
    shape: &Shape,
    filter: &AccessFilter,
) -> Plan {
    let mut plan = Plan::new(meta);
    plan.values = vec![pk_field.to_owned()];
    plan.unordered = true;
    if let PermissionOf::Field(f) = &shape.permission {
        let open = Q::new(format!("{}__isnull", f.name), true);
        let held: Vec<Value> = filter
            .permissions()
            .iter()
            .map(|p| Value::Text(p.clone()))
            .collect();
        plan.filters.push(if held.is_empty() {
            open
        } else {
            open | Q::many(format!("{}__in", f.name), held)
        });
    }
    if let WriterOf::Field(f) = &shape.writer {
        plan.filters
            .push(Q::new(format!("{}__isnull", f.name), false));
        plan.excludes.push(Q::new(f.name.clone(), ""));
    }
    plan
}

impl Shape {
    /// The search statement and its parameters, pure. The pre-filter's
    /// parameters come first (its `$1..$m` keep their numbers, as in DORM's own
    /// search); every value is bound; the identifiers spliced in come from DORM's
    /// static model metadata.
    fn search_sql(&self, query: &SearchQuery<'_>, prefilter: &Sql) -> (String, Vec<Value>) {
        let mut params = prefilter.params.clone();
        let mut bind = |v: Value| {
            params.push(v);
            params.len()
        };
        let q = bind(Value::Text(vector_literal(query.vector)));
        let route = bind(Value::Text(query.model.to_owned()));
        let width = bind(Value::Text(query.vector.len().to_string()));
        let mut select = vec![
            "r.record_pk::text".to_owned(),
            "r.chunk_index".to_owned(),
            "r.content".to_owned(),
            "r.embedder".to_owned(),
            "r.embedding::text".to_owned(),
        ];
        let mut predicates = vec![
            format!("r.record_pk IN ({})", prefilter.text),
            format!("r.embedder = ${route}"),
            format!("r.embedder_version = ${width}"),
        ];
        // The access the reader is shown is the row's, read now — not the copy in
        // the shadow table, which DORM refreshes only when a chunk is re-embedded.
        select.push(match &self.tenant_column {
            Some(c) => format!("m.{c}::text"),
            None => "NULL::text".to_owned(),
        });
        match &self.permission {
            PermissionOf::Anyone => select.push("NULL::text".to_owned()),
            PermissionOf::Fixed(p) => {
                let perms = bind(Value::TextArray(
                    query.filter.permissions().iter().cloned().collect(),
                ));
                let needed = bind(Value::Text(p.clone()));
                select.push(format!("${needed}::text"));
                predicates.push(format!("${needed}::text = ANY(${perms}::text[])"));
            }
            PermissionOf::Field(f) => select.push(format!("m.{}::text", f.column)),
        }
        select.push(match &self.title_column {
            Some(c) => format!("m.{c}::text"),
            None => "NULL::text".to_owned(),
        });
        select.push(match &self.writer {
            WriterOf::Fixed(_) => "NULL::text".to_owned(),
            WriterOf::Field(f) => format!("m.{}::text", f.column),
        });
        let k = bind(Value::I64(i64::try_from(query.k).unwrap_or(i64::MAX)));
        let sql = format!(
            "SELECT {} FROM {} r JOIN {} m ON m.{} = r.record_pk WHERE {} \
             ORDER BY r.embedding <=> ${q}::text::vector LIMIT ${k}",
            select.join(", "),
            self.shadow,
            self.table,
            self.pk_column,
            predicates.join(" AND "),
        );
        (sql, params)
    }

    fn chunk_of(&self, row: &dorm_core::row::Row) -> Result<Chunk, RagError> {
        let pk: String = row.try_get(0).map_err(dorm)?;
        let ordinal: i32 = row.try_get(1).map_err(dorm)?;
        let text: String = row.try_get(2).map_err(dorm)?;
        let model: String = row.try_get(3).map_err(dorm)?;
        let embedding: String = row.try_get(4).map_err(dorm)?;
        let tenant: Option<String> = row.try_get(5).map_err(dorm)?;
        let requires: Option<String> = row.try_get(6).map_err(dorm)?;
        let title: Option<String> = row.try_get(7).map_err(dorm)?;
        let document = format!("{}/{pk}", self.model);
        let writer = match &self.writer {
            WriterOf::Fixed(w) => w.clone(),
            WriterOf::Field(_) => row
                .try_get::<Option<String>>(8)
                .map_err(dorm)?
                .filter(|w| !w.is_empty())
                .ok_or_else(|| RagError::NoProvenance(document.clone()))?,
        };
        Ok(Chunk {
            id: format!("{document}#{ordinal}"),
            ordinal: usize::try_from(ordinal).unwrap_or(0),
            title,
            text,
            access: Access { tenant, requires },
            source: Provenance {
                uri: format!("dorm://{}/{pk}", self.model),
                writer,
            },
            model,
            vector: parse_vector(&embedding).ok_or_else(|| {
                RagError::Index(format!("`{}` returned an unreadable vector", self.shadow))
            })?,
            document,
        })
    }
}

#[async_trait]
impl VectorIndex for DormRagIndex {
    async fn replace_document(&self, document: &str, _chunks: Vec<Chunk>) -> Result<(), RagError> {
        Err(RagError::Index(format!(
            "`{document}`: `{}` is indexed by DORM's RAG worker from the model's rows (shadow \
             table `{}`); write the row and the worker re-indexes it — chunks are not written \
             here, so the shadow table never drifts from its rows",
            self.meta.name, self.shape.shadow
        )))
    }

    async fn search(&self, query: &SearchQuery<'_>) -> Result<Vec<Hit>, RagError> {
        self.check_query(query.vector)?;
        if query.k == 0 {
            return Ok(Vec::new());
        }
        let Some(prefilter) = self.prefilter(query.filter).await? else {
            return Ok(Vec::new());
        };
        let (sql, params) = self.shape.search_sql(query, &prefilter);
        let iterative = self.iterative;
        let rows = db::atomic(|_tx| async move {
            if iterative {
                // Keep scanning the HNSW index until `k` rows pass the filter
                // (pgvector ≥ 0.8), for this transaction only.
                db::fetch(
                    "SELECT set_config('hnsw.iterative_scan', 'strict_order', true)",
                    &[],
                )
                .await?;
            }
            db::fetch(&sql, &params).await
        })
        .await
        .map_err(dorm)?;
        let mut hits = rows
            .iter()
            .map(|row| {
                let chunk = self.shape.chunk_of(row)?;
                Ok(Hit {
                    score: cosine(query.vector, &chunk.vector),
                    chunk,
                })
            })
            .collect::<Result<Vec<Hit>, RagError>>()?;
        // The database ordered by distance; ties are settled with the score the
        // other indexes use.
        hits.sort_by(|a, b| {
            b.score
                .partial_cmp(&a.score)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        hits.truncate(query.k);
        Ok(hits)
    }
}

/// `field` of the model, with its column.
fn model_field(meta: &ModelMeta, field: &str, what: &str) -> Result<Field, RagError> {
    let f = meta.field(field).ok_or_else(|| {
        RagError::Index(format!(
            "the {what} field `{field}` is not a field of `{}`",
            meta.name
        ))
    })?;
    Ok(Field {
        name: f.name.to_owned(),
        column: f.column.to_owned(),
    })
}

/// The first column of the first row, as text.
async fn first_text(sql: &str, params: &[Value]) -> Result<Option<String>, RagError> {
    db::fetch(sql, params)
        .await
        .map_err(dorm)?
        .first()
        .map(|r| r.try_get::<String>(0))
        .transpose()
        .map_err(dorm)
}

fn check_query(v: &[f32], dimensions: u32, shadow: &str) -> Result<(), RagError> {
    let d = dimensions as usize;
    if v.len() != d {
        return Err(RagError::Index(format!(
            "the query has {} dimensions; `{shadow}` keeps {d}",
            v.len()
        )));
    }
    if v.iter().any(|x| !x.is_finite()) {
        return Err(RagError::Index(
            "the query has a component that is not finite".into(),
        ));
    }
    if v.iter().all(|x| *x == 0.0) {
        return Err(RagError::Index(
            "the query is a zero vector, which has no cosine distance".into(),
        ));
    }
    Ok(())
}

/// `vector(384)` → 384.
fn parse_vector_type(t: &str) -> Option<u32> {
    t.strip_prefix("vector(")?
        .strip_suffix(')')?
        .parse()
        .ok()
        .filter(|d| *d > 0)
}

/// `[f1,f2,…]` — pgvector's text form, bound as text and cast in SQL. `f32`'s
/// `Display` is the shortest text that reads back as the same value.
fn vector_literal(v: &[f32]) -> String {
    let parts: Vec<String> = v.iter().map(f32::to_string).collect();
    format!("[{}]", parts.join(","))
}

/// pgvector's text form back to the vector (pgvector prints each component with
/// the shortest text that reads back exactly).
fn parse_vector(s: &str) -> Option<Vec<f32>> {
    let inner = s.trim().strip_prefix('[')?.strip_suffix(']')?;
    if inner.trim().is_empty() {
        return Some(Vec::new());
    }
    inner.split(',').map(|x| x.trim().parse().ok()).collect()
}

/// `0.8.1` → `(0, 8)`; anything unreadable → `(0, 0)`.
fn parse_version(v: &str) -> (u32, u32) {
    let mut parts = v.split('.').map(|p| p.parse::<u32>().unwrap_or(0));
    (parts.next().unwrap_or(0), parts.next().unwrap_or(0))
}

fn dorm(e: DormError) -> RagError {
    RagError::Index(e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use dorm_core::compiler::StatementKind;
    use seiva::identity::Principal;

    fn shape(tenant: bool, permission: PermissionOf, writer: WriterOf) -> Shape {
        Shape {
            model: "Ticket".into(),
            table: "tickets".into(),
            shadow: "dorm_rag_tickets".into(),
            pk_column: "id".into(),
            tenant_column: tenant.then(|| "tenant".to_owned()),
            permission,
            title_column: Some("title".into()),
            writer,
        }
    }

    fn field(name: &str) -> Field {
        Field {
            name: name.into(),
            column: name.into(),
        }
    }

    /// What DORM's scope + compiler produce for a tenant-scoped model.
    fn prefilter() -> Sql {
        Sql {
            text: "SELECT tickets.id FROM tickets WHERE (tickets.needs IS NULL OR tickets.needs \
                   IN ($1)) AND tickets.tenant = $2"
                .into(),
            params: vec![Value::Text("docs.hr".into()), Value::Text("acme".into())],
            columns: Vec::new(),
            kind: StatementKind::Read,
        }
    }

    #[test]
    fn the_prefilter_comes_first_and_every_value_is_bound() {
        let s = shape(
            true,
            PermissionOf::Field(field("needs")),
            WriterOf::Field(field("author")),
        );
        let reader = AccessFilter::of(&Principal::in_tenant("ana", "acme", ["docs.hr"]));
        let (sql, params) = s.search_sql(
            &SearchQuery {
                vector: &[0.5, 1.0],
                model: "docs-embed",
                filter: &reader,
                k: 3,
            },
            &prefilter(),
        );
        assert!(
            sql.contains(
                "FROM dorm_rag_tickets r JOIN tickets m ON m.id = r.record_pk WHERE \
                 r.record_pk IN (SELECT tickets.id FROM tickets WHERE"
            ),
            "{sql}"
        );
        assert!(
            sql.contains("r.embedder = $4 AND r.embedder_version = $5"),
            "{sql}"
        );
        // The filter precedes the nearest-neighbour order and the limit.
        let order = sql
            .find("ORDER BY r.embedding <=> $3::text::vector LIMIT $6")
            .unwrap();
        assert!(sql.find("tickets.tenant = $2").unwrap() < order, "{sql}");
        // The access shown is the live row's.
        assert!(sql.contains("m.tenant::text, m.needs::text, m.title::text, m.author::text"));
        assert!(
            !sql.contains("acme") && !sql.contains("0.5"),
            "nothing spliced: {sql}"
        );
        assert_eq!(
            params,
            vec![
                Value::Text("docs.hr".into()),
                Value::Text("acme".into()),
                Value::Text("[0.5,1]".into()),
                Value::Text("docs-embed".into()),
                Value::Text("2".into()),
                Value::I64(3),
            ]
        );
    }

    #[test]
    fn a_fixed_permission_is_a_bound_predicate_and_a_shared_model_has_no_tenant() {
        let nobody = AccessFilter::of(&Principal::new("svc", ["docs.read"]));
        let empty = Sql {
            text: "SELECT notes.id FROM notes".into(),
            params: Vec::new(),
            columns: Vec::new(),
            kind: StatementKind::Read,
        };
        let (sql, params) = shape(
            false,
            PermissionOf::Fixed("docs.read".into()),
            WriterOf::Fixed("w".into()),
        )
        .search_sql(
            &SearchQuery {
                vector: &[1.0, 0.0],
                model: "m",
                filter: &nobody,
                k: 1,
            },
            &empty,
        );
        assert!(sql.contains("$5::text = ANY($4::text[])"), "{sql}");
        assert!(
            sql.contains(
                "SELECT r.record_pk::text, r.chunk_index, r.content, r.embedder, \
                              r.embedding::text, NULL::text, $5::text"
            ),
            "{sql}"
        );
        assert_eq!(params[3], Value::TextArray(vec!["docs.read".into()]));
    }

    #[test]
    fn vectors_round_trip_through_pgvectors_text() {
        let v = [0.1f32, -2.5, 1.0e-7, 3.0];
        assert_eq!(parse_vector(&vector_literal(&v)).unwrap(), v);
        assert_eq!(
            parse_vector("[1,0.5,-0.25]").unwrap(),
            vec![1.0, 0.5, -0.25]
        );
        assert!(parse_vector("1,2").is_none());
        assert_eq!(parse_vector_type("vector(384)"), Some(384));
        assert_eq!(parse_vector_type("text"), None);
        assert!(parse_version("0.8.1") >= MIN_PGVECTOR_FOR_ANN);
        assert!(parse_version("0.7.4") < MIN_PGVECTOR_FOR_ANN);
    }

    #[test]
    fn bad_queries_are_refused_before_the_database() {
        assert!(check_query(&[1.0], 2, "t").is_err());
        assert!(check_query(&[f32::NAN, 1.0], 2, "t").is_err());
        assert!(check_query(&[0.0, 0.0], 2, "t").is_err());
        assert!(check_query(&[0.0, 1.0], 2, "t").is_ok());
    }
}
