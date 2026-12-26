//! `--data dorm` (ADR 0063): the repository of a module, or of the service of one, through
//! `seiva::orm`.
//!
//! It is `--persist` with another adapter. The table, the migration, the unit of work and
//! the outbox are the same, because the ORM runs on the pool and in the transaction of
//! sqlx; only the repository and its `models.rs` are not.

use super::fields::{self, Field, Kind};
use super::persist::{or_sample, replaced};
use super::{turn_on_seiva_feature, GeneratedFile, ModuleShape, ScaffoldError};
use crate::schema::{self, rust};

/// The ORM's struct for the records of `module`, as [`super::append_namespace_block`]
/// names the model.
fn model(module: &str) -> String {
    format!("{}Record", super::to_pascal_case(module))
}

const ADAPTER: &str = r##"
/// The PostgreSQL [`RecordRepository`], over the table `@module@_records`, through
/// `seiva::orm`.
#[derive(Clone)]
pub struct OrmRecordRepository {
    database: seiva::orm::Database,
}

impl OrmRecordRepository {
    /// Reads go to `database`; writes join the transaction of the use case.
    pub fn new(database: seiva::orm::Database) -> Self {
        Self { database }
    }

    /// How many records there are.
    pub async fn count(&self) -> Result<usize, RepositoryError> {
        let count = self.database.scope(@Row@::objects().all().count());
        usize::try_from(count.await.map_err(failed)?).map_err(failed)
    }
}

fn failed(error: impl std::fmt::Display) -> RepositoryError {
    RepositoryError(error.to_string())
}

/// A row, through the domain's own constructor.
fn record_from(row: @Row@) -> PortResult<Record> {
    Ok(Record::new(row.id.as_u128(), @read@)?)
}

/// A record, as the row to insert.
fn row_from(record: Record) -> PortResult<New@Row@> {
    Ok(New@Row@ {
        id: seiva::orm::types::Uuid::from_u128(record.id),
        @columns@
    })
}

impl RecordRepository for OrmRecordRepository {
    async fn save(&self, record: &Record) -> Result<(), RepositoryError> {
        let row = row_from(record.clone()).map_err(failed)?;
        let this = @row@::id.eq(row.id);
        let changes = vec![
            @changes@
        ];
        self.database
            .scope(@Row@::objects().update_or_create(this, row, changes))
            .await
            .map_err(failed)?;
        Ok(())
    }

    async fn list(&self) -> Result<Vec<Record>, RepositoryError> {
        let rows = @Row@::objects().order_by([@row@::id.asc()]).all();
        let rows = self.database.scope(rows).await.map_err(failed)?;
        rows.into_iter()
            .map(|row| record_from(row).map_err(failed))
            .collect()
    }
}
"##;

/// The argument of `Record::new`, from the column of `row`. PostgreSQL has no unsigned
/// type, so those come back from a wider one.
fn read(field: &Field) -> String {
    let value = format!("row.{}", field.name());
    let back = match field.kind() {
        Kind::U32 => "u32",
        Kind::U64 => "u64",
        _ => return value,
    };
    if field.is_optional() {
        format!("{value}.map({back}::try_from).transpose()?")
    } else {
        format!("{back}::try_from({value})?")
    }
}

fn adapter(module: &str, fields: &[Field]) -> String {
    let row = model(module);
    ADAPTER
        .replace("@module@", module)
        .replace("@Row@", &row)
        .replace("@row@", &schema::snake(&row))
        .replace("@read@", &fields::each(fields, ", ", read))
        .replace(
            "@columns@",
            &fields::each(fields, "\n        ", |f| {
                format!("{}: {},", f.name(), super::persist::bind(f))
            }),
        )
        .replace(
            "@changes@",
            &fields::each(fields, "\n            ", |f| {
                let copy = if f.kind() == Kind::String {
                    ".clone()"
                } else {
                    ""
                };
                format!(
                    "{}::{name}.set(row.{name}{copy}),",
                    schema::snake(&row),
                    name = f.name()
                )
            }),
        )
}

/// What the infrastructure layer of `module` gains, `models.rs` aside: it is
/// written from the schema, as `seiva schema sync` will again.
pub(super) fn module_adapter(module: &str, fields: &[Field]) -> String {
    let row = model(module);
    format!(
        "\nmod models;\nuse models::{{{}, New{row}, {row}}};\nuse seiva::orm::Model as _;\n{}",
        schema::snake(&row),
        adapter(module, fields)
    )
}

/// Where the infrastructure layer of a module keeps the structs of the ORM.
#[must_use]
pub fn models_path(module: &str, shape: ModuleShape) -> String {
    match shape {
        ModuleShape::Layered => format!("modules/{module}/infrastructure/src/models.rs"),
        ModuleShape::Lite => format!("modules/{module}/src/infrastructure/models.rs"),
    }
}

/// The struct of the ORM for a table as `--persist` creates it, for a service whose module
/// is on sqlx.
fn service_models(module: &str, fields: &[Field]) -> Result<String, ScaffoldError> {
    let schema = super::persist::described(module, fields)?;
    let source = rust::models(&schema, module);
    let (_, code) = source.split_once("\n\n").unwrap_or(("", &source));
    Ok(format!(
        "//! The table `{module}_records`, as the migrations of the project create it.\n\n{code}"
    ))
}

/// `files`, the service of a module that persists as `persist_service` writes it for sqlx,
/// with a repository of its own through `seiva::orm`.
///
/// # Errors
///
/// [`ScaffoldError::MissingAnchor`] when that service no longer has a place this edits.
pub fn orm_service(
    mut files: Vec<GeneratedFile>,
    module: &str,
    fields: &[Field],
    shape: ModuleShape,
) -> Result<Vec<GeneratedFile>, ScaffoldError> {
    let base = super::service_member_path(module);
    let fields = or_sample(fields);
    let (domain, infrastructure) = match shape {
        ModuleShape::Layered => (
            format!("{module}_domain"),
            format!("{module}_infrastructure"),
        ),
        ModuleShape::Lite => (
            format!("{module}::domain"),
            format!("{module}::infrastructure"),
        ),
    };
    for file in &mut files {
        let what = file.path.clone();
        if what.ends_with("/src/main.rs") {
            for (from, to) in [
                (
                    "use axum::Router;\n".to_owned(),
                    "mod models;\nmod repository;\n\nuse axum::Router;\n",
                ),
                (
                    format!("{infrastructure}::SqlxRecordRepository::new(pool.clone())"),
                    "repository::OrmRecordRepository::new(seiva::orm::Database::new(pool.clone()))",
                ),
            ] {
                file.contents = replaced(&file.contents, &from, to, &what)?;
            }
        } else if what.ends_with("/Cargo.toml") {
            file.contents = turn_on_seiva_feature(&file.contents, "orm", &what)?;
            if shape == ModuleShape::Layered {
                file.contents.push_str(&format!(
                    "{module}-domain = {{ path = \"../../modules/{module}/domain\" }}\n"
                ));
            }
        }
    }
    let row = model(module);
    let mut add = |name: &str, contents: String| {
        files.push(GeneratedFile {
            path: format!("{base}/src/{name}.rs"),
            contents,
        });
    };
    add("models", service_models(module, &fields)?);
    add(
        "repository",
        format!(
            "//! This service's [`RecordRepository`], through `seiva::orm` (ADR 0063).\n\n\
             use crate::models::{{{}, New{row}, {row}}};\n\
             use {domain}::{{Record, RecordRepository, RepositoryError}};\n\
             use seiva::orm::Model as _;\n\
             use seiva_core::ports::PortResult;\n{}",
            schema::snake(&row),
            adapter(module, &fields)
        ),
    );
    Ok(files)
}
