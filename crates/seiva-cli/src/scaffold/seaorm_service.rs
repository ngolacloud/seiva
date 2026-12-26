//! `seiva service add <name> --data seaorm` (ADR 0062): the service of a module that
//! persists, on SeaORM instead of sqlx.
//!
//! The module is not touched, and neither is the monolith. The repository is written in the
//! service itself, over the tables the module's migrations already create, so
//! `seiva service remove` takes all of it away again.

use super::fields::{self, Field, Kind};
use super::persist::{bind, narrow, replaced};
use super::{parse_fields, turn_on_seiva_feature, GeneratedFile, ModuleShape, ScaffoldError};

/// The fields of the module's `Record`, in the order `Record::new` takes them, read from
/// the source of its `domain` layer.
///
/// # Errors
///
/// A message naming what a repository cannot be written for.
pub fn record_fields(domain: &str) -> Result<Vec<Field>, String> {
    let body = domain
        .split_once("pub struct Record {")
        .and_then(|(_, rest)| rest.split_once("\n}"))
        .map(|(body, _)| body)
        .ok_or("its domain has no `pub struct Record { … }`")?;
    let mut specs = Vec::new();
    for line in body.lines().map(str::trim) {
        if line.is_empty() || line.starts_with("//") || line.starts_with('#') {
            continue;
        }
        let (name, ty) = line
            .strip_prefix("pub ")
            .and_then(|field| field.trim_end_matches(',').split_once(": "))
            .ok_or_else(|| format!("`{line}` in its `Record` is not a public field"))?;
        if name == "id" {
            continue;
        }
        let (ty, optional) = match ty.strip_prefix("Option<") {
            Some(inner) => (inner.trim_end_matches('>'), ":optional"),
            None => (ty, ""),
        };
        let kind = if ty == "String" { "string" } else { ty };
        specs.push(format!("{name}:{kind}{optional}"));
    }
    parse_fields(&specs)
}

/// Where a project takes `seiva-persistence` from. It is not on crates.io, and it has to
/// come from the same place as the `seiva` it implements the ports of: two copies of
/// `seiva-core` in one build are two different sets of traits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdapterSource {
    /// A checkout of the framework.
    Checkout(String),
    /// A revision of its repository.
    Git(String),
}

impl AdapterSource {
    /// The source the project's own `[patch.crates-io]` section names, if it has one.
    #[must_use]
    pub fn of_project(workspace_manifest: &str) -> Option<Self> {
        super::framework_patch_rev(workspace_manifest)
            .map(Self::Git)
            .or_else(|| super::framework_patch_root(workspace_manifest).map(Self::Checkout))
    }

    fn requirement(&self) -> String {
        match self {
            Self::Checkout(root) => {
                format!("path = \"{root}/adapters/seiva-persistence\"")
            }
            Self::Git(rev) => {
                format!("git = \"{}\", rev = \"{rev}\"", super::FRAMEWORK_REPOSITORY)
            }
        }
    }
}

/// A service's manifest with its `seiva-persistence` taken from `source`, or `None` when
/// it already is, or has none that `seiva` wrote.
#[must_use]
pub fn retarget_adapter(manifest: &str, source: &AdapterSource) -> Option<String> {
    const START: &str = "seiva-persistence = { ";
    let line = manifest.lines().find(|line| line.starts_with(START))?;
    let (_, features) = line.split_once(", features = ")?;
    let new = format!("{START}{}, features = {features}", source.requirement());
    (new != line).then(|| manifest.replacen(line, &new, 1))
}

const REPOSITORY: &str = r##"//! This service's [`RecordRepository`], through SeaORM (ADR 0062): the table
//! `@module@_records`, as the migrations of the project create it.

use @domain@::{Record, RecordRepository, RepositoryError};
use sea_orm::{ConnectionTrait, DatabaseBackend, DatabaseConnection, QueryResult, Statement};
use seiva_core::ports::PortResult;
use seiva_persistence::seaorm::with_current_tx;

/// The SeaORM [`RecordRepository`].
#[derive(Clone)]
pub struct SeaOrmRecordRepository {
    connection: DatabaseConnection,
}

impl SeaOrmRecordRepository {
    /// Reads go through `connection`; writes join the transaction of the use case.
    pub fn new(connection: DatabaseConnection) -> Self {
        Self { connection }
    }

    /// How many records there are.
    pub async fn count(&self) -> Result<usize, RepositoryError> {
        let row = self
            .connection
            .query_one_raw(Statement::from_string(
                DatabaseBackend::Postgres,
                "SELECT count(*) AS total FROM @module@_records",
            ))
            .await
            .map_err(failed)?
            .ok_or_else(|| failed("no answer to a count"))?;
        let total: i64 = row.try_get("", "total").map_err(failed)?;
        usize::try_from(total).map_err(failed)
    }
}

fn failed(error: impl std::fmt::Display) -> RepositoryError {
    RepositoryError(error.to_string())
}

/// A row, through the domain's own constructor.
fn record_from(row: &QueryResult) -> PortResult<Record> {
    let id = row.try_get::<sea_orm::prelude::Uuid>("", "id")?.as_u128();
    Ok(Record::new(id, @read@)?)
}

impl RecordRepository for SeaOrmRecordRepository {
    async fn save(&self, record: &Record) -> Result<(), RepositoryError> {
        let record = record.clone();
        with_current_tx(move |txn| {
            Box::pin(async move {
                txn.execute_raw(Statement::from_sql_and_values(
                    DatabaseBackend::Postgres,
                    r#"INSERT INTO @module@_records (id, @columns@)
                       VALUES (@places@)
                       ON CONFLICT (id) DO UPDATE SET @updates@"#,
                    [
                        sea_orm::prelude::Uuid::from_u128(record.id).into(),
                        @binds@
                    ],
                ))
                .await?;
                Ok(())
            })
        })
        .await
        .map_err(failed)
    }

    async fn list(&self) -> Result<Vec<Record>, RepositoryError> {
        let rows = self
            .connection
            .query_all_raw(Statement::from_string(
                DatabaseBackend::Postgres,
                r#"SELECT id, @columns@ FROM @module@_records ORDER BY id"#,
            ))
            .await
            .map_err(failed)?;
        rows.iter()
            .map(|row| record_from(row).map_err(failed))
            .collect()
    }
}
"##;

/// The argument of `Record::new` read from `row`, through SeaORM.
fn read(field: &Field) -> String {
    let ty = match field.kind() {
        Kind::String => "String",
        Kind::Bool => "bool",
        Kind::I32 => "i32",
        Kind::I64 | Kind::U32 | Kind::U64 => "i64",
    };
    let ty = if field.is_optional() {
        format!("Option<{ty}>")
    } else {
        ty.to_owned()
    };
    let value = format!("row.try_get::<{ty}>(\"\", \"{}\")?", field.name());
    narrow(field, &value)
}

fn repository(module: &str, fields: &[Field], shape: ModuleShape) -> String {
    let names = |make: &dyn Fn(&Field) -> String| fields::each(fields, ", ", make);
    let domain = match shape {
        ModuleShape::Layered => format!("{module}_domain"),
        ModuleShape::Lite => format!("{module}::domain"),
    };
    REPOSITORY
        .replace("@domain@", &domain)
        .replace("@module@", module)
        .replace("@read@", &names(&read))
        .replace("@columns@", &names(&|f| format!("\"{}\"", f.name())))
        .replace(
            "@places@",
            &(1..=fields.len() + 1)
                .map(|n| format!("${n}"))
                .collect::<Vec<_>>()
                .join(", "),
        )
        .replace(
            "@updates@",
            &names(&|f| format!("\"{0}\" = excluded.\"{0}\"", f.name())),
        )
        .replace(
            "@binds@",
            &fields::each(fields, "\n                        ", |f| {
                format!("({}).into(),", bind(f))
            }),
        )
}

/// `files`, the service of a module that persists as `persist_service` writes it for sqlx,
/// moved to SeaORM.
///
/// # Errors
///
/// [`ScaffoldError::MissingAnchor`] when that service no longer has a place this edits.
pub fn seaorm_service(
    mut files: Vec<GeneratedFile>,
    module: &str,
    fields: &[Field],
    shape: ModuleShape,
    source: &AdapterSource,
) -> Result<Vec<GeneratedFile>, ScaffoldError> {
    let base = super::service_member_path(module);
    for file in &mut files {
        let what = file.path.clone();
        let mut swap = |from: &str, to: &str| -> Result<(), ScaffoldError> {
            file.contents = replaced(&file.contents, from, to, &what)?;
            Ok(())
        };
        if what.ends_with("/src/main.rs") {
            let infrastructure = match shape {
                ModuleShape::Layered => format!("{module}_infrastructure"),
                ModuleShape::Lite => format!("{module}::infrastructure"),
            };
            swap(
                "use axum::Router;\n",
                "mod repository;\n\nuse axum::Router;\n",
            )?;
            swap(
                "    let database = seiva::persistence::sqlx::SqlxConfig { dsn, pool_max: 10 };\n    let pool = match seiva::persistence::sqlx::connect(&database).await {\n        Ok(pool) => pool,\n",
                "    let database = seaorm::SeaOrmConfig { dsn, pool_max: 10 };\n    let connection = match seaorm::connect(&database).await {\n        Ok(connection) => connection,\n",
            )?;
            swap(
                "    let relay = seiva::persistence::sqlx::SqlxOutboxRelay::new(\n        pool.clone(),\n        env!(\"CARGO_PKG_NAME\"),\n        subscribers,\n        seiva::events::RelayPolicy::default(),\n    );\n",
                "    let relay = match seaorm::outbox_relay(\n        &connection,\n        env!(\"CARGO_PKG_NAME\"),\n        subscribers,\n        seiva::events::RelayPolicy::default(),\n    ) {\n        Ok(relay) => relay,\n        Err(error) => {\n            tracing::error!(%error, \"cannot read the outbox\");\n            return ExitCode::FAILURE;\n        }\n    };\n",
            )?;
            // `migrate` runs over the pool that SeaORM holds.
            swap(
                "        return match sqlx::migrate!().run(&pool).await {\n",
                "        let pool = match seaorm::pg_pool(&connection) {\n            Ok(pool) => pool,\n            Err(error) => {\n                tracing::error!(%error, \"cannot migrate the database\");\n                return ExitCode::FAILURE;\n            }\n        };\n        return match sqlx::migrate!().run(pool).await {\n",
            )?;
            swap(
                &format!("{infrastructure}::SqlxRecordRepository::new(pool.clone())"),
                "repository::SeaOrmRecordRepository::new(connection.clone())",
            )?;
            // The seed's transaction, and then the use case's.
            for _ in 0..2 {
                swap(
                    "seiva::persistence::sqlx::SqlxUnitOfWork::new(pool.clone())",
                    "seaorm::SeaOrmUnitOfWork::new(connection.clone())",
                )?;
            }
            swap(
                "seiva::persistence::sqlx::SqlxOutboxPublisher",
                "seaorm::SeaOrmOutboxPublisher",
            )?;
            swap(
                "use std::process::ExitCode;\n",
                "use seiva_persistence::seaorm;\nuse std::process::ExitCode;\n",
            )?;
        } else if what.ends_with("/Cargo.toml") {
            let domain = match shape {
                ModuleShape::Layered => {
                    format!("{module}-domain = {{ path = \"../../modules/{module}/domain\" }}\n")
                }
                ModuleShape::Lite => String::new(),
            };
            file.contents = turn_on_seiva_feature(&file.contents, "events", &what)?;
            file.contents.push_str(&format!(
                "{domain}\
                 # This service's data layer (ADR 0062). `seiva-persistence` is not on crates.io,\n\
                 # and has to come from where `[patch.crates-io]` takes `seiva`.\n\
                 seiva-persistence = {{ {}, features = [\"seaorm\"] }}\n\
                 sea-orm = {{ version = \"2.0\", default-features = false, features = [\"with-uuid\"] }}\n",
                source.requirement()
            ));
        }
    }
    files.push(GeneratedFile {
        path: format!("{base}/src/repository.rs"),
        contents: repository(module, fields, shape),
    });
    Ok(files)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_fields_are_read_back_from_the_domain() {
        let domain = "pub struct Record {\n    /// The id.\n    pub id: u128,\n    pub title: String,\n    pub price: Option<u64>,\n}\n";
        let read = record_fields(domain).expect("a generated record");
        let given = parse_fields(&["title:string".into(), "price:u64:optional".into()]);
        assert_eq!(Ok(read), given);

        for (domain, named) in [
            ("pub struct Other {\n}\n", "pub struct Record"),
            (
                "pub struct Record {\n    pub id: u128,\n    pub at: Instant,\n}\n",
                "Instant",
            ),
            ("pub struct Record {\n    title: String,\n}\n", "title"),
        ] {
            let error = record_fields(domain).expect_err(domain);
            assert!(error.contains(named), "{error}");
        }
    }

    #[test]
    fn the_adapter_comes_from_where_the_project_takes_seiva() {
        let path = super::super::workspace_patch_section("/src/seiva");
        let git = super::super::workspace_git_patch_section("abc123");
        assert_eq!(
            AdapterSource::of_project(&format!("[workspace]\n{path}")),
            Some(AdapterSource::Checkout("/src/seiva".into()))
        );
        assert_eq!(
            AdapterSource::of_project(&format!("[workspace]\n{git}")),
            Some(AdapterSource::Git("abc123".into()))
        );
        assert_eq!(AdapterSource::of_project("[workspace]\n"), None);
    }

    #[test]
    fn a_new_revision_of_the_framework_takes_the_adapter_with_it() {
        let old = "[dependencies]\nseiva-persistence = { git = \"https://x\", rev = \"old\", features = [\"seaorm\"] }\nserde = \"1\"\n";
        let source = AdapterSource::Git("new".into());
        let new = retarget_adapter(old, &source).expect("another revision");
        assert!(
            new.contains("rev = \"new\", features = [\"seaorm\"] }\nserde"),
            "{new}"
        );
        assert_eq!(retarget_adapter(&new, &source), None);
        assert_eq!(retarget_adapter("[dependencies]\n", &source), None);
    }
}
