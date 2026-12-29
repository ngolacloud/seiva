//! `seiva module new <name> --persist` (ADR 0060): the module keeps its records in
//! PostgreSQL from the first run, through sqlx or, with `--data dorm`, `seiva::orm`.
//!
//! What a project otherwise writes by hand over `seiva::persistence::sqlx::with_current_tx`: the
//! migration, the repository, an id generator that survives a restart, and the pool,
//! unit of work and outbox relay in the composition root. The module is generated as
//! usual and these functions edit it, so the facade, domain, application and interface
//! are exactly those of a module in memory.

use super::fields::{self, Field, Kind};
use super::{
    deploy, for_shape, parse_fields, turn_on_seiva_feature, GeneratedFile, ModuleShape,
    ScaffoldError, FRAMEWORK_VERSION,
};
use crate::schema::{parse, rows, rust, Schema};

/// Columns every PostgreSQL table already has.
const SYSTEM_COLUMNS: [&str; 6] = ["tableoid", "xmin", "cmin", "xmax", "cmax", "ctid"];

/// The fields of a module generated without `--field`.
pub(super) fn or_sample(fields: &[Field]) -> Vec<Field> {
    if fields.is_empty() {
        parse_fields(&["title:string".to_owned()]).expect("the sample field is valid")
    } else {
        fields.to_vec()
    }
}

/// Whether every field can be a PostgreSQL column.
///
/// # Errors
///
/// A message naming the field that cannot.
pub fn check_columns(fields: &[Field]) -> Result<(), String> {
    for name in fields.iter().map(Field::name) {
        if SYSTEM_COLUMNS.contains(&name) {
            return Err(format!(
                "every PostgreSQL table already has a column `{name}`; name the field differently"
            ));
        }
        if name.len() > 63 {
            return Err(format!(
                "`{name}` is longer than the 63 characters of a PostgreSQL column name"
            ));
        }
    }
    Ok(())
}

/// Where a module keeps the Rust side of its tables (ADR 0064).
#[must_use]
pub fn rust_model_path(module: &str, shape: ModuleShape) -> String {
    match shape {
        ModuleShape::Layered => format!("modules/{module}/infrastructure/src/model.rs"),
        ModuleShape::Lite => format!("modules/{module}/src/infrastructure/model.rs"),
    }
}

/// The first line of a migration that belongs to `module`: its own service takes it too.
#[must_use]
pub fn migration_marker(module: &str) -> String {
    format!("-- seiva:module {module}\n")
}

/// The migrations of `all` (file name and text) that the service of `module` runs: the
/// framework's tables and the module's. One from before the marker goes by its name.
#[must_use]
pub fn migrations_of(module: &str, all: &[(String, String)]) -> Vec<(String, String)> {
    let marker = migration_marker(module);
    let mine = |name: &str, sql: &str| {
        let what = name.trim_start_matches(|c: char| c.is_ascii_digit());
        sql.starts_with(&marker)
            // `create_seiva_outbox`, and what a project adds to it: `seiva_outbox_trace`.
            || what.starts_with("_create_seiva_outbox.")
            || what.starts_with("_seiva_outbox_")
            || what.starts_with(&format!("_create_{module}_records."))
    };
    let mut out: Vec<_> = all
        .iter()
        .filter(|(name, sql)| mine(name, sql))
        .cloned()
        .collect();
    out.sort();
    out
}

/// What the generated repository of a module that persists is written with. Both run on
/// the same pool, in the same transaction and over the same tables.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Repository {
    /// SQL, through sqlx (ADR 0060).
    Sqlx,
    /// `seiva::orm` (ADR 0063).
    Orm,
}

impl Repository {
    /// The one in the source of a module's `infrastructure` layer, if it persists.
    #[must_use]
    pub fn of(infrastructure: &str) -> Option<Self> {
        [Self::Sqlx, Self::Orm]
            .into_iter()
            .find(|r| infrastructure.contains(&format!("pub struct {}", r.type_name())))
    }

    fn type_name(self) -> &'static str {
        match self {
            Self::Sqlx => "SqlxRecordRepository",
            Self::Orm => "OrmRecordRepository",
        }
    }

    /// The feature of `seiva` it needs.
    fn feature(self) -> &'static str {
        match self {
            Self::Sqlx => "sqlx",
            Self::Orm => "orm",
        }
    }

    /// What it is built from, given the `pool` of the composition root.
    fn database(self) -> &'static str {
        match self {
            Self::Sqlx => "pool.clone()",
            Self::Orm => "seiva::orm::Database::new(pool.clone())",
        }
    }
}

/// The migrations of `module`: its table and, unless `outbox_exists`, the framework's.
/// `version` numbers the first one; the files are pairs `sqlx migrate` can revert.
#[must_use]
pub fn persistence_migrations(
    module: &str,
    fields: &[Field],
    version: u64,
    outbox_exists: bool,
) -> Vec<GeneratedFile> {
    let columns: String = or_sample(fields)
        .iter()
        .map(|f| {
            let null = if f.is_optional() { "" } else { " NOT NULL" };
            format!(",\n    \"{}\" {}{null}", f.name(), column_type(f))
        })
        .collect();
    let marker = migration_marker(module);
    let mut out = Vec::new();
    let mut add = |name: &str, up: String, down: String| {
        let version = version + out.len() as u64 / 2;
        for (direction, contents) in [("up", up), ("down", down)] {
            out.push(GeneratedFile {
                path: format!("migrations/{version}_{name}.{direction}.sql"),
                contents,
            });
        }
    };
    if !outbox_exists {
        add(
            "create_seiva_outbox",
            FRAMEWORK_TABLES.to_owned(),
            "DROP TABLE seiva_idempotency;\nDROP TABLE seiva_outbox;\n".to_owned(),
        );
    }
    add(
        &format!("create_{module}_records"),
        format!("{marker}CREATE TABLE {module}_records (\n    id uuid PRIMARY KEY{columns}\n);\n"),
        format!("{marker}DROP TABLE {module}_records;\n"),
    );
    out
}

/// The project schema with the model of `module` as the migration above creates it, which
/// has no version.
///
/// # Errors
///
/// [`ScaffoldError::MissingAnchor`] when the namespace is not as it was just written.
pub fn persist_in_schema(schema: &str, module: &str) -> Result<String, ScaffoldError> {
    const VERSION: &str = "    version Int    @version\n";
    let at = schema
        .find(&format!("namespace {module} {{"))
        .and_then(|start| Some(start + schema[start..].find(VERSION)?))
        .ok_or_else(|| ScaffoldError::MissingAnchor {
            anchor: format!("namespace {module}"),
            what: "the project schema".to_owned(),
        })?;
    Ok(format!(
        "{}{}",
        &schema[..at],
        &schema[at + VERSION.len()..]
    ))
}

/// The tables of `seiva::persistence::sqlx::outbox_migrations` and `idempotency_migrations`; a
/// test of the CLI compares them.
pub const FRAMEWORK_TABLES: &str = "\
-- The events use cases leave to be delivered (see `SqlxOutboxRelay`).
CREATE TABLE seiva_outbox (
    id bigserial PRIMARY KEY,
    topic text NOT NULL,
    payload bytea NOT NULL,
    occurred_at timestamptz NOT NULL DEFAULT now(),
    forwarded_at timestamptz,
    attempts integer NOT NULL DEFAULT 0,
    next_attempt_at timestamptz,
    last_error text,
    dead_at timestamptz,
    traceparent text,
    tracestate text
);
CREATE INDEX seiva_outbox_due ON seiva_outbox (id)
    WHERE forwarded_at IS NULL AND dead_at IS NULL;

-- Which subscriber has already handled which event.
CREATE TABLE seiva_idempotency (
    key text PRIMARY KEY,
    fingerprint text NOT NULL,
    response bytea,
    created_at timestamptz NOT NULL DEFAULT now(),
    expires_at timestamptz NOT NULL
);
";

fn column_type(field: &Field) -> &'static str {
    match field.kind() {
        Kind::String => "text",
        Kind::Bool => "boolean",
        Kind::I32 => "integer",
        Kind::I64 | Kind::U32 | Kind::U64 => "bigint",
    }
}

/// The value bound to a column. PostgreSQL has no unsigned type, so those widen.
pub(super) fn bind(field: &Field) -> String {
    let value = format!("record.{}", field.name());
    match (field.kind(), field.is_optional()) {
        (Kind::U32, false) => format!("i64::from({value})"),
        (Kind::U32, true) => format!("{value}.map(i64::from)"),
        (Kind::U64, false) => format!("i64::try_from({value})?"),
        (Kind::U64, true) => format!("{value}.map(i64::try_from).transpose()?"),
        _ => value,
    }
}

/// The argument of `Record::new` taken from the row.
fn read(field: &Field) -> String {
    narrow(field, &format!("row.{}", field.name()))
}

/// `value`, a column as PostgreSQL gives it, as the type of the field: [`bind`] undone.
pub(super) fn narrow(field: &Field, value: &str) -> String {
    match (field.kind(), field.is_optional()) {
        (Kind::U32, false) => format!("u32::try_from({value})?"),
        (Kind::U64, false) => format!("u64::try_from({value})?"),
        (Kind::U32, true) => format!("{value}.map(u32::try_from).transpose()?"),
        (Kind::U64, true) => format!("{value}.map(u64::try_from).transpose()?"),
        _ => value.to_owned(),
    }
}

const ADAPTER: &str = r##"
pub mod model;
use model::@Row@;

/// The PostgreSQL [`RecordRepository`], over the table `@module@_records`.
#[derive(Clone)]
pub struct SqlxRecordRepository {
    pool: sqlx::PgPool,
}

impl SqlxRecordRepository {
    /// Reads go through `pool`; writes join the transaction of the use case.
    pub fn new(pool: sqlx::PgPool) -> Self {
        Self { pool }
    }

    /// How many records there are.
    pub async fn count(&self) -> Result<usize, RepositoryError> {
        let count: i64 = sqlx::query_scalar("SELECT count(*) FROM @module@_records")
            .fetch_one(&self.pool)
            .await
            .map_err(failed)?;
        usize::try_from(count).map_err(failed)
    }
}

fn failed(error: impl std::fmt::Display) -> RepositoryError {
    RepositoryError(error.to_string())
}

/// The row that keeps `record`. A column added to the schema is a field missing here: say
/// where its value comes from.
fn row_from(record: Record) -> PortResult<@Row@> {
    Ok(@Row@ {
        id: uuid::Uuid::from_u128(record.id),
        @sets@
    })
}

/// A row, through the domain's own constructor.
fn record_from(row: @Row@) -> PortResult<Record> {
    let id = row.id.as_u128();
    Ok(Record::new(id, @read@)?)
}

impl RecordRepository for SqlxRecordRepository {
    async fn save(&self, record: &Record) -> Result<(), RepositoryError> {
        let row = row_from(record.clone()).map_err(failed)?;
        seiva::persistence::sqlx::with_current_tx(move |tx| {
            Box::pin(async move {
                row.upsert().execute(&mut **tx).await?;
                Ok(())
            })
        })
        .await
        .map_err(failed)
    }

    async fn list(&self) -> Result<Vec<Record>, RepositoryError> {
        let rows = sqlx::query(@Row@::SELECT)
            .fetch_all(&self.pool)
            .await
            .map_err(failed)?;
        rows.iter()
            .map(|row| record_from(@Row@::read(row).map_err(failed)?).map_err(failed))
            .collect()
    }
}
"##;

const IDS: &str = r##"
/// Time-ordered random ids (UUIDv7): unlike a counter, they survive a restart and
/// several replicas.
#[derive(Clone, Default)]
pub struct UuidGenerator;

impl IdGenerator for UuidGenerator {
    fn new_id(&self) -> Id {
        Id(uuid::Uuid::now_v7().into_bytes())
    }
}
"##;

fn sqlx_adapter(module: &str, fields: &[Field]) -> String {
    let names = |make: &dyn Fn(&Field) -> String| fields::each(fields, ", ", make);
    ADAPTER
        .replace("@module@", module)
        .replace(
            "@Row@",
            &format!("{}RecordRow", super::to_pascal_case(module)),
        )
        .replace("@read@", &names(&read))
        .replace(
            "@sets@",
            &fields::each(fields, "\n        ", |f| {
                format!("{}: {},", f.name(), bind(f))
            }),
        )
}

/// `files`, a module with its `fields` already in place, with its adapter added.
///
/// # Errors
///
/// [`ScaffoldError::MissingAnchor`] when a template no longer has a place this edits.
pub fn persist_module(
    mut files: Vec<GeneratedFile>,
    module: &str,
    fields: &[Field],
    repository: Repository,
    shape: ModuleShape,
) -> Result<Vec<GeneratedFile>, ScaffoldError> {
    let fields = or_sample(fields);
    let (adapter, dependencies) = match repository {
        Repository::Sqlx => (
            sqlx_adapter(module, &fields),
            "# PostgreSQL: `SqlxRecordRepository` (ADR 0060).\n\
             sqlx = { version = \"0.9\", default-features = false, features = \
             [\"runtime-tokio\", \"postgres\", \"uuid\"] }\n",
        ),
        Repository::Orm => (
            super::orm::module_adapter(module, &fields),
            "# The ids of `UuidGenerator`; PostgreSQL is `seiva::orm` (ADR 0063).\n",
        ),
    };
    let adapter = adapter + IDS;
    let manifests = [
        format!("modules/{module}/infrastructure/Cargo.toml"),
        format!("modules/{module}/Cargo.toml"),
    ];
    for file in &mut files {
        if manifests.contains(&file.path) {
            file.contents =
                turn_on_seiva_feature(&file.contents, repository.feature(), &file.path)?;
            // Only the infrastructure manifest of a layered module says it.
            file.contents = file.contents.replacen(
                "The data layer stays off here.",
                &format!("The feature `{}` is the data layer.", repository.feature()),
                1,
            );
            replace(
                file,
                "async-trait = \"0.1\"\n",
                &format!(
                    "async-trait = \"0.1\"\n{dependencies}\
                     uuid = {{ version = \"1\", features = [\"v7\"] }}\n"
                ),
            )?;
        } else if file.path.ends_with("/facade/src/lib.rs") || file.path.ends_with("/src/facade.rs")
        {
            // PostgreSQL text cannot hold it: without this the caller gets a 500.
            const VALIDATE: &str = "fn validate(&self) -> Result<(), ValidationError> {\n";
            let checks: String = fields
                .iter()
                .filter(|f| f.kind() == Kind::String)
                .map(|f| {
                    let text = if f.is_optional() {
                        format!("self.{}.as_deref().unwrap_or_default()", f.name())
                    } else {
                        format!("self.{}", f.name())
                    };
                    format!(
                        "        if {text}.contains('\\0') {{\n            return \
                         Err(ValidationError::new(\"{} must not contain a NUL character\"));\n        }}\n",
                        f.name()
                    )
                })
                .collect();
            replace(file, VALIDATE, &format!("{VALIDATE}{checks}"))?;
        } else if file.path.ends_with("/infrastructure/src/lib.rs")
            || file.path.ends_with("/src/infrastructure.rs")
        {
            for (from, to) in [
                (
                    "pub async fn load_seed(repo: &InMemoryRecordRepository) -> usize {",
                    "///\n/// # Errors\n///\n/// A row the repository cannot save: no table yet, for \
                     one.\npub async fn load_seed<R: RecordRepository>(repo: &R) -> Result<usize, \
                     RepositoryError> {",
                ),
                (
                    "                if repo.save(&record).await.is_ok() {\n                    loaded += 1;\n                }\n",
                    "                repo.save(&record).await?;\n                loaded += 1;\n",
                ),
                ("    loaded\n}\n", "    Ok(loaded)\n}\n"),
            ] {
                replace(file, from, to)?;
            }
            file.contents.push_str(&adapter);
        }
    }
    let schema = described(module, &fields)?;
    files.push(match repository {
        Repository::Sqlx => GeneratedFile {
            path: rust_model_path(module, shape),
            contents: rows::render(&schema, module, &|_| true),
        },
        Repository::Orm => GeneratedFile {
            path: super::models_path(module, shape),
            contents: rust::models(&schema, module),
        },
    });
    Ok(files)
}

/// The schema of a module that persists, as [`persist_in_schema`] leaves it.
pub(super) fn described(module: &str, fields: &[Field]) -> Result<Schema, ScaffoldError> {
    let text = super::append_namespace_block("", module)
        .and_then(|s| super::schema_with_fields(&s, module, fields))
        .and_then(|s| persist_in_schema(&s, module))?;
    parse(&text).map_err(|error| ScaffoldError::MissingAnchor {
        anchor: error.to_string(),
        what: format!("the model of `{module}`"),
    })
}

fn replace(file: &mut GeneratedFile, from: &str, to: &str) -> Result<(), ScaffoldError> {
    file.contents = replaced(&file.contents, from, to, &file.path)?;
    Ok(())
}

pub(super) fn replaced(
    text: &str,
    from: &str,
    to: &str,
    what: &str,
) -> Result<String, ScaffoldError> {
    if !text.contains(from) {
        return Err(ScaffoldError::MissingAnchor {
            anchor: from.to_owned(),
            what: what.to_owned(),
        });
    }
    Ok(text.replacen(from, to, 1))
}

/// The manifest of a composition root that opens the pool and runs the relay. Applying
/// it twice changes nothing.
///
/// # Errors
///
/// [`ScaffoldError::MissingAnchor`] when it does not depend on `seiva` as generated.
pub fn persist_in_app_manifest(
    cargo: &str,
    repository: Repository,
) -> Result<String, ScaffoldError> {
    let what = "the composition root's Cargo.toml";
    let mut out = turn_on_seiva_feature(cargo, repository.feature(), what)?;
    // Without it a database that offers TLS is reached in clear text.
    out = turn_on_seiva_feature(&out, "sqlx-tls", what)?;
    let core = |line: &str| {
        line.strip_prefix("seiva-core")
            .is_some_and(|rest| rest.starts_with([' ', '=', '.']))
    };
    if !out.lines().any(core) {
        out = replaced(
            &out,
            "serde_json = ",
            &format!("seiva-core = \"{FRAMEWORK_VERSION}\"\nserde_json = "),
            what,
        )?;
    }
    Ok(out)
}

const POOL: &str = r##"    // The database of the modules that persist (ADR 0060). `seiva db migrate` creates
    // its tables.
    let Ok(dsn) = std::env::var("@env@") else {
        tracing::error!("@env@ is not set: it names the PostgreSQL database");
        return ExitCode::FAILURE;
    };
    tracing::info!("connecting to the database");
    let database = seiva::persistence::sqlx::SqlxConfig { dsn, pool_max: 10 };
    let pool = match seiva::persistence::sqlx::connect(&database).await {
        Ok(pool) => pool,
        Err(error) => {
            tracing::error!(%error, "cannot reach the database");
            return ExitCode::FAILURE;
        }
    };
    // Delivers the events the use cases leave in the outbox. Register here what reacts
    // to one; an event nobody reacts to is marked as delivered.
    let subscribers = seiva::events::SubscriberRegistry::new();
    let relay = seiva::persistence::sqlx::SqlxOutboxRelay::new(
        pool.clone(),
        env!("CARGO_PKG_NAME"),
        subscribers,
        seiva::events::RelayPolicy::default(),
    );
    let outbox = seiva::worker::WorkerConfig::new("outbox", std::time::Duration::from_millis(500))
        .drain_fast_at(1);
    tokio::spawn(seiva::worker::run_worker(
        outbox,
        seiva::server::shutdown_signal(),
        move || {
            let relay = relay.clone();
            async move { relay.pass().await }
        },
    ));
"##;

const SEEDED: &str = r##"    let @module@_repo = @module@_infrastructure::@Repository@::new(@database@);
    let @module@_seeded = seiva_core::ports::UnitOfWork::transaction(
        &seiva::persistence::sqlx::SqlxUnitOfWork::new(pool.clone()),
        // seiva:allow-global — reference data, the same for every tenant
        seiva_core::ports::Scope::Global,
        || async { Ok(@module@_infrastructure::load_seed(&@module@_repo).await?) },
    )
    .await;
    let @module@_seeded = match @module@_seeded {
        Ok(seeded) => seeded,
        Err(error) => {
            tracing::error!(%error, "cannot seed `@module@`; has `seiva db migrate` run?");
            return ExitCode::FAILURE;
        }
    };
"##;

/// `main_rs`, where `module` is already wired in memory, with it on the database that
/// `env` names. The pool and the relay are opened once, by the first module.
///
/// # Errors
///
/// [`ScaffoldError::MissingAnchor`] when the module's wiring is not as generated.
pub fn persist_in_main(
    main_rs: &str,
    module: &str,
    shape: ModuleShape,
    env: &str,
    repository: Repository,
) -> Result<String, ScaffoldError> {
    let what = "the composition root's main.rs";
    let own = |text: &str| for_shape(&text.replace("@module@", module), module, shape);
    let mut seeded = own(SEEDED)
        .replace("@Repository@", repository.type_name())
        .replace("@database@", repository.database());
    // Under the path of 0.6 too, `seiva::sqlx`: a second pool would not compile.
    if !main_rs.contains("sqlx::connect(") {
        seeded = format!("{}{seeded}", POOL.replace("@env@", env));
    }
    let mut out = main_rs.to_owned();
    for (from, to) in [
        (
            "    let @module@_repo = @module@_infrastructure::InMemoryRecordRepository::new();\n    let _ = @module@_infrastructure::load_seed(&@module@_repo).await;\n",
            seeded.as_str(),
        ),
        (
            "        @module@_infrastructure::CounterIdGenerator::default(),\n        @module@_infrastructure::DirectUnitOfWork,\n        @module@_infrastructure::LoggingEventPublisher,\n",
            &own("        @module@_infrastructure::UuidGenerator,\n        seiva::persistence::sqlx::SqlxUnitOfWork::new(pool.clone()),\n        seiva::persistence::sqlx::SqlxOutboxPublisher,\n"),
        ),
        // The demo goes through the use case, which gives it new ids: once is enough.
        (
            "    if load_demo {\n        let _ = @module@_interface::load_demo(",
            &own("    if load_demo && @module@_repo.count().await == Ok(@module@_seeded) {\n        let _ = @module@_interface::load_demo("),
        ),
    ] {
        out = replaced(&out, &own(from), to, what)?;
    }
    Ok(out)
}

/// The files of `module`'s own service, for a module that persists: it reads its
/// database from the variable its compose file already sets.
///
/// # Errors
///
/// As [`persist_in_main`] and [`persist_in_app_manifest`].
pub fn persist_service(
    mut files: Vec<GeneratedFile>,
    module: &str,
    shape: ModuleShape,
    repository: Repository,
) -> Result<Vec<GeneratedFile>, ScaffoldError> {
    let env = super::module_database_env(module);
    let memory = super::service_data_note(module, super::DataLayer::Sqlx);
    for file in &mut files {
        if file.path.ends_with("/src/main.rs") {
            file.contents = persist_in_main(&file.contents, module, shape, &env, repository)?;
            replace(file, " (in-memory adapters)", "")?;
            let relay = "    // Delivers the events the use cases leave in the outbox.";
            replace(file, relay, &format!("{MIGRATE}{relay}"))?;
        } else if file.path.ends_with("/Cargo.toml") {
            file.contents = persist_in_app_manifest(&file.contents, repository)?;
            file.contents.push_str(
                "# `migrate` applies the service's own migrations, which the binary carries.\n\
                 sqlx = { version = \"0.9\", default-features = false, features = \
                 [\"runtime-tokio\", \"postgres\", \"macros\", \"migrate\"] }\n",
            );
        } else if file.path.ends_with("/README.md") {
            replace(file, &memory, &persisted_service_note(module))?;
        }
    }
    let port = files
        .iter()
        .find(|f| f.path.ends_with("/Delonixfile"))
        .and_then(|f| f.contents.split_once("\nEXPOSE "))
        .and_then(|(_, rest)| rest.lines().next()?.parse().ok())
        .ok_or_else(|| ScaffoldError::MissingAnchor {
            anchor: "EXPOSE".to_owned(),
            what: "the service's Delonixfile".to_owned(),
        })?;
    let base = super::service_member_path(module);
    // The files that say how it runs differ: this one has a database to wait for.
    files.retain(|f| f.path.ends_with("/README.md") || !deploy::is_packaging(&base, &f.path));
    files.extend(deploy::packaging(module, port, deploy::Database::Owned));
    files.push(GeneratedFile {
        path: format!("{base}/build.rs"),
        contents: "//! A new migration rebuilds the service, which carries them (ADR 0064).\n\n\
                   fn main() {\n    println!(\"cargo:rerun-if-changed=migrations\");\n}\n"
            .to_owned(),
    });
    Ok(files)
}

/// `<module>-service migrate`: the service applies its own migrations and stops. `sqlx`
/// holds a lock while it does, so replicas that start together do not race.
const MIGRATE: &str = r##"    // `migrate`: apply this service's migrations (its `migrations/`), and stop.
    if std::env::args().nth(1).as_deref() == Some("migrate") {
        return match sqlx::migrate!().run(&pool).await {
            Ok(()) => {
                tracing::info!("the database is up to date");
                ExitCode::SUCCESS
            }
            Err(error) => {
                tracing::error!(%error, "cannot migrate the database");
                ExitCode::FAILURE
            }
        };
    }
"##;

/// How a service whose module persists gets its tables.
#[must_use]
pub fn persisted_service_note(module: &str) -> String {
    let env = super::module_database_env(module);
    format!(
        "The service keeps its records in the PostgreSQL database `{env}` names. `make up` \
         and `make deploy` create its tables before it starts; to do it by hand, run \
         `{env}=... cargo run -p {module}-service -- migrate`."
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The composition root names `seiva::persistence::sqlx` and `seiva::events`, so its manifest has
    /// to turn on `sqlx`, which brings the other, however the line was written.
    #[test]
    fn the_root_manifest_turns_on_the_sqlx_feature() {
        for (before, after) in [
            (
                "seiva = \"0.5\"",
                "seiva = { version = \"0.5\", features = [\"sqlx\", \"sqlx-tls\"] }",
            ),
            (
                "seiva = { version = \"0.5\", default-features = false, features = [\"server\"] }",
                "seiva = { version = \"0.5\", default-features = false, features = [\"server\", \"sqlx\", \"sqlx-tls\"] }",
            ),
        ] {
            let manifest = format!("[dependencies]\n{before}\nserde_json = \"1\"\n");
            let once = persist_in_app_manifest(&manifest, Repository::Sqlx).expect("a generated manifest");
            assert!(once.contains(&format!("\n{after}\n")), "{once}");
            assert!(once.contains("\nseiva-core = "), "{once}");
            let twice = persist_in_app_manifest(&once, Repository::Sqlx).expect("twice");
            assert_eq!(once, twice, "applying it twice changes nothing");
        }
        // Not a line it can edit safely: say so, and do not write a broken manifest.
        for odd in ["seiva = {", "seiva.workspace = true"] {
            let manifest = format!("[dependencies]\n{odd}\nserde_json = \"1\"\n");
            assert!(
                persist_in_app_manifest(&manifest, Repository::Sqlx).is_err(),
                "{odd}"
            );
        }
    }

    /// A project whose first module was persisted by 0.6 has the pool under that path.
    #[test]
    fn a_pool_opened_under_the_path_of_0_6_is_not_opened_again() {
        let wired = "    let notes_repo = notes_infrastructure::InMemoryRecordRepository::new();
    let _ = notes_infrastructure::load_seed(&notes_repo).await;
        notes_infrastructure::CounterIdGenerator::default(),
        notes_infrastructure::DirectUnitOfWork,
        notes_infrastructure::LoggingEventPublisher,
    if load_demo {
        let _ = notes_interface::load_demo(";
        let pools = |main: &str| {
            persist_in_main(
                main,
                "notes",
                ModuleShape::Layered,
                "DATABASE_URL",
                Repository::Sqlx,
            )
            .expect("wired as generated")
            .matches("sqlx::connect(")
            .count()
        };
        assert_eq!(pools(wired), 1);
        for path in ["seiva::sqlx", "seiva::persistence::sqlx"] {
            let opened = format!(
                "    let pool = match {path}::connect(&database).await {{
"
            );
            assert_eq!(pools(&format!("{opened}{wired}")), 1, "{path}");
        }
    }

    #[test]
    fn a_service_takes_what_a_project_adds_to_the_outbox() {
        let names = [
            "1_create_seiva_outbox.up.sql",
            "2_create_notes_records.up.sql",
            "3_create_polls_records.up.sql",
            "4_seiva_outbox_trace.up.sql",
        ];
        let all = names.map(|name| (name.to_owned(), String::new()));
        let taken = migrations_of("notes", &all);
        let taken: Vec<_> = taken.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(taken, [names[0], names[1], names[3]]);
    }
}
