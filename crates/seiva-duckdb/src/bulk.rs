//! The bulk data engine (ADR 0057, D4): `COPY TO` and `COPY FROM` over local
//! Parquet and CSV.
//!
//! Tenant data export, bulk import, the admin console's "download this as a
//! file", the analytical dumps that feed D2's Parquet path. This is DuckDB used
//! as a **data tool** rather than as a database, and the ADR calls it the
//! surface with the least new risk because it reads and writes files the caller
//! named.
//!
//! "Files the caller named" is the whole security surface, and there are exactly
//! three places where a caller's string reaches SQL that no bind parameter can
//! carry:
//!
//! 1. **The path.** `COPY … TO '<path>'` takes a literal, not a parameter, so the
//!    path is concatenated. Single quotes are **doubled**, which is SQL's own
//!    escape and keeps a legitimate `/tmp/o'brien.parquet` working rather than
//!    refusing it — asserted by a test that writes to exactly that name.
//! 2. **The scheme.** A path that names a remote location is **refused**, even
//!    though this slice enables neither `httpfs` nor `postgres` and DuckDB would
//!    therefore fail on it anyway. The refusal is here so that enabling those
//!    features later cannot silently widen this surface: under D6 a remote
//!    destination must pass `EgressPolicy` first, and the day that lands it will
//!    be a new door, not an old one that quietly started opening.
//! 3. **The identifier.** A table name or an attach alias is an identifier, so it
//!    is validated
//!    against a narrow shape *and* double-quoted. Validating without quoting
//!    would break a legitimate reserved word; quoting without validating would
//!    accept a name carrying a `"`.
//!
//! The two identifiers are **not the same rule**: a table may be qualified
//! (`analytics.events`), an alias may not, because an alias is a database name
//! and there is nothing to qualify it with. The first draft used one rule for
//! both and DuckDB answered the difference with a parser error.
//!
//! A fourth place is not a string at all: **the settings themselves**. The
//! constructor turns DuckDB's extension autoloading off and then locks the
//! configuration, because without the lock a caller can turn it back on through
//! [`Engine::execute_raw`] — measured, it succeeds. The limits worth having are
//! typed numbers applied before the lock, never a list of setting names.
//!
//! What this slice does **not** do: it opens no file-backed database (that is
//! D3's executor, which owns the `.duckdb` file it creates), attaches nothing
//! (D5), and reaches no network (D6). An engine here is in-memory, and the only
//! files it touches are the ones named in a `COPY`.

use std::path::Path;

use duckdb::Connection;

/// Which file format a `COPY` reads or writes.
///
/// A closed set and never a caller's string: the format goes into SQL as a
/// keyword, so a `&str` here would be the one injection point the quoting rules
/// above could not close.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    /// Columnar, compressed, typed. The default for anything a machine reads.
    Parquet,
    /// Row text with a header. The default for anything a person opens.
    Csv,
}

impl Format {
    /// The `FORMAT` keyword DuckDB knows this by.
    const fn keyword(self) -> &'static str {
        match self {
            Format::Parquet => "PARQUET",
            Format::Csv => "CSV",
        }
    }

    /// The reader function `CREATE TABLE … AS SELECT` goes through.
    const fn reader(self) -> &'static str {
        match self {
            Format::Parquet => "read_parquet",
            Format::Csv => "read_csv_auto",
        }
    }
}

/// Why a bulk operation did not happen.
#[derive(Debug, thiserror::Error)]
pub enum BulkError {
    /// The engine could not be opened.
    #[error("the DuckDB engine could not be opened: {0}")]
    Open(#[source] duckdb::Error),
    /// DuckDB refused the statement, or the file could not be read or written.
    #[error("the bulk operation failed: {0}")]
    Failed(#[source] duckdb::Error),
    /// The path is not valid text, so it cannot be put into a SQL literal.
    #[error("the path is not valid UTF-8 and cannot be named in SQL")]
    PathNotText,
    /// The path names somewhere other than this machine's filesystem.
    #[error("{path} is not a local path: {reason}")]
    PathNotLocal {
        /// The path as given.
        path: String,
        /// Which rule refused it.
        reason: &'static str,
    },
    /// The table name is not a plain identifier.
    #[error("{identifier} is not a table name this engine will put into SQL")]
    IdentifierRefused {
        /// The name as given.
        identifier: String,
    },
}

/// The resource limits an engine is built with.
///
/// A closed struct of numbers, and never a list of setting names: see
/// [`Engine::in_memory_with`] for why that distinction is the whole point.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// `memory_limit`, in MiB. `None` leaves DuckDB's own default.
    pub memory_mib: Option<u64>,
    /// `threads`. `None` leaves DuckDB's own default.
    pub threads: Option<u32>,
}

/// `COPY TO` and `COPY FROM` over local Parquet and CSV.
///
/// In-memory, always: see the [module documentation](self) on why a file-backed
/// engine belongs to D3 and not here.
pub struct Engine {
    connection: Connection,
}

impl std::fmt::Debug for Engine {
    /// Without the connection. It prints nothing useful and a data tool's logs
    /// should not start carrying handles.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Engine").finish_non_exhaustive()
    }
}

impl Engine {
    /// An in-memory engine, with extension autoloading off and the
    /// configuration locked.
    ///
    /// # Errors
    ///
    /// [`BulkError::Open`] if DuckDB will not start, [`BulkError::Failed`] if it
    /// will not accept the settings below.
    pub fn in_memory() -> Result<Self, BulkError> {
        Self::in_memory_with(Limits::default())
    }

    /// The same, with the resource limits a caller needs set **before** the
    /// configuration is locked.
    ///
    /// These two have to be one call. Locking the configuration is what keeps the
    /// extension door shut, and a locked engine will not accept a `memory_limit`
    /// afterwards — so a separate `set_memory_limit` would either have to leave
    /// the door open or always fail. One constructor, limits first, lock last.
    ///
    /// # Errors
    ///
    /// As [`Self::in_memory`].
    pub fn in_memory_with(limits: Limits) -> Result<Self, BulkError> {
        let engine = Self {
            connection: Connection::open_in_memory().map_err(BulkError::Open)?,
        };
        engine.close_the_extension_door()?;
        engine.apply(limits)?;
        engine.lock_the_configuration()?;
        Ok(engine)
    }

    /// The caller's limits, as typed numbers rather than a setting name and a
    /// string.
    ///
    /// A `&[(&str, &str)]` of settings would have been the obvious shape and it
    /// is the wrong one: `autoload_known_extensions` **is** a setting name, so a
    /// caller handing one in could reopen the very door the constructor above
    /// shuts. The knobs are a closed struct of numbers for that reason, and the
    /// numbers cannot carry SQL.
    fn apply(&self, limits: Limits) -> Result<(), BulkError> {
        if let Some(mib) = limits.memory_mib {
            self.connection
                .execute_batch(&format!("SET memory_limit = '{mib}MiB';"))
                .map_err(BulkError::Failed)?;
        }
        if let Some(threads) = limits.threads {
            self.connection
                .execute_batch(&format!("SET threads = {threads};"))
                .map_err(BulkError::Failed)?;
        }
        Ok(())
    }

    /// Refuse every later `SET`, so the extension door has no handle on the
    /// inside.
    ///
    /// **Measured, and this is why it is here.** Without it, a caller holding an
    /// engine can simply run `SET autoload_known_extensions = true` through
    /// [`Self::execute`] — it succeeds, the value flips, and DuckDB is back to
    /// fetching extensions mid-query. "The settings are off" is a statement about
    /// what the constructor did; `lock_configuration` is what makes it a
    /// statement about what the engine can do.
    ///
    /// It costs the caller every other runtime knob, which is why
    /// [`Self::in_memory_with`] exists: the knobs worth having are applied first,
    /// as numbers, and then the door closes on all of them together.
    fn lock_the_configuration(&self) -> Result<(), BulkError> {
        self.connection
            .execute_batch("SET lock_configuration = true;")
            .map_err(BulkError::Failed)
    }

    /// Turn off DuckDB's own extension autoloading and autoinstalling.
    ///
    /// This is not hardening-by-habit. **Measured**: a build of this crate
    /// *without* `features = ["parquet"]` still exports Parquet happily — because
    /// DuckDB notices the missing extension, **fetches `parquet` from
    /// `extensions.duckdb.org` and loads it**, mid-query. The export took 571 ms
    /// instead of a few, `duckdb_extensions()` went from one loaded extension to
    /// two, and nothing in the program said a word about it.
    ///
    /// So a crate that merely *declares* which extensions it links does not
    /// decide which extensions it runs. Two settings do:
    ///
    /// - `autoinstall_known_extensions = false` stops the download.
    /// - `autoload_known_extensions = false` stops the load, including of a copy
    ///   already sitting in `~/.duckdb/extensions` from some other program's
    ///   download — which is how this would have passed CI on a warm machine and
    ///   failed on a cold one.
    ///
    /// With them off, what this crate can do is exactly what it was compiled
    /// with, which is the premise D6 of ADR 0057 is written on. The day `httpfs`
    /// and `postgres` arrive, they arrive as features and through the egress
    /// guard — not because a query asked nicely.
    fn close_the_extension_door(&self) -> Result<(), BulkError> {
        self.connection
            .execute_batch(
                "SET autoinstall_known_extensions = false;
                 SET autoload_known_extensions = false;",
            )
            .map_err(BulkError::Failed)
    }

    /// Run a statement the caller owns — the `CREATE TABLE` an import lands in,
    /// the `INSERT` a test sets up with.
    ///
    /// **`_raw` is the whole point of the name.** The read-only invariant of
    /// ADR 0057 (D5) is a property of the *methods this crate offers*, not of the
    /// engine: measured, a locked engine still accepts a plain
    /// `ATTACH 'other.duckdb' AS x` and still lets a write through to it. There is
    /// no DuckDB setting that forbids a writable attach while leaving `COPY`
    /// working, so the boundary cannot be a fence — it is the API surface, and
    /// `attach_read_only` is the only attach on it.
    ///
    /// A caller who needs more than the typed operations is not blocked; they
    /// write `execute_raw`, and that word sits in their code where a reader will
    /// see it. ADR 0045 makes the same argument about egress: a guard with a
    /// supported override is a suggestion, and the honest alternative is a door
    /// that says what it is.
    ///
    /// # Errors
    ///
    /// [`BulkError::Failed`] with whatever DuckDB said.
    pub fn execute_raw(&self, sql: &str) -> Result<usize, BulkError> {
        self.connection.execute(sql, []).map_err(BulkError::Failed)
    }

    /// Attach a store this engine did not create, read-only (D5).
    ///
    /// The only attach this crate offers, and it has no mode parameter: "any
    /// store DuckDB did not create is attached `READ_ONLY`" is the invariant, and
    /// an `attach(path, alias, mode)` would have made it a default.
    ///
    /// A missing file is **not** checked for here. `ATTACH … (READ_ONLY)` of a
    /// path that is not there already fails with DuckDB's own message, and a
    /// check beforehand would be a check that lies the moment the file is removed
    /// between the stat and the attach.
    ///
    /// # Errors
    ///
    /// [`BulkError::IdentifierRefused`] for an alias that is not a plain name,
    /// [`BulkError::PathNotText`] or [`BulkError::PathNotLocal`] for the path,
    /// and [`BulkError::Failed`] if DuckDB refused — including when the file is
    /// not there, is not a DuckDB database, or is held open for writing by
    /// another process.
    pub fn attach_read_only(&self, path: &Path, alias: &str) -> Result<(), BulkError> {
        let name = quoted_alias(alias)?;
        let source = local_literal(path)?;
        self.connection
            .execute_batch(&format!("ATTACH '{source}' AS {name} (READ_ONLY);"))
            .map_err(BulkError::Failed)
    }

    /// Let go of an attached store.
    ///
    /// # Errors
    ///
    /// [`BulkError::IdentifierRefused`] for an alias that is not a plain name,
    /// [`BulkError::Failed`] if nothing is attached under it.
    pub fn detach(&self, alias: &str) -> Result<(), BulkError> {
        let name = quoted_alias(alias)?;
        self.connection
            .execute_batch(&format!("DETACH {name};"))
            .map_err(BulkError::Failed)
    }

    /// The connection, for the sibling modules of this crate.
    ///
    /// `pub(crate)` and not `pub`: a caller holding the raw `Connection` could
    /// turn the extension autoloading back on and attach whatever it liked, and
    /// the whole point of [`Self::execute_raw`] is that stepping outside the
    /// invariant should take a word that says so.
    #[cfg(feature = "analytics")]
    pub(crate) fn connection(&self) -> &Connection {
        &self.connection
    }

    /// How many rows a single-value query answers with. For counting what an
    /// import landed.
    ///
    /// # Errors
    ///
    /// [`BulkError::Failed`] if the query fails or does not answer one number.
    pub fn count(&self, sql: &str) -> Result<u64, BulkError> {
        self.connection
            .query_row(sql, [], |row| row.get::<_, i64>(0))
            .map(|n| u64::try_from(n).unwrap_or(0))
            .map_err(BulkError::Failed)
    }

    /// Write the result of `query` to `path` in `format` (`COPY … TO`).
    ///
    /// The query is the caller's; the path is checked and quoted here.
    ///
    /// # Errors
    ///
    /// [`BulkError::PathNotText`] or [`BulkError::PathNotLocal`] before anything
    /// is written, and [`BulkError::Failed`] if DuckDB refused.
    pub fn export(&self, query: &str, path: &Path, format: Format) -> Result<(), BulkError> {
        let target = local_literal(path)?;
        let sql = format!("COPY ({query}) TO '{target}' (FORMAT {})", format.keyword());
        self.connection
            .execute_batch(&sql)
            .map_err(BulkError::Failed)
    }

    /// Read `path` into an existing `table` (`COPY … FROM`).
    ///
    /// # Errors
    ///
    /// [`BulkError::IdentifierRefused`], [`BulkError::PathNotText`] or
    /// [`BulkError::PathNotLocal`] before anything is read, and
    /// [`BulkError::Failed`] if DuckDB refused.
    pub fn import(&self, table: &str, path: &Path, format: Format) -> Result<(), BulkError> {
        let name = quoted_identifier(table)?;
        let source = local_literal(path)?;
        let sql = format!("COPY {name} FROM '{source}' (FORMAT {})", format.keyword());
        self.connection
            .execute_batch(&sql)
            .map_err(BulkError::Failed)
    }

    /// Create `table` from `path`, taking its columns and types from the file
    /// (`CREATE TABLE … AS SELECT * FROM read_…`).
    ///
    /// The half of an import a caller does not want to hand-write: a Parquet
    /// file already carries its schema, and retyping it in a `CREATE TABLE` is
    /// how an import starts silently casting.
    ///
    /// # Errors
    ///
    /// As [`Self::import`].
    pub fn create_from(&self, table: &str, path: &Path, format: Format) -> Result<(), BulkError> {
        let name = quoted_identifier(table)?;
        let source = local_literal(path)?;
        let sql = format!(
            "CREATE TABLE {name} AS SELECT * FROM {}('{source}')",
            format.reader()
        );
        self.connection
            .execute_batch(&sql)
            .map_err(BulkError::Failed)
    }
}

/// A path as a SQL string literal: local, text, and with its quotes escaped.
///
/// The scheme rule is one line and not a list of prefixes. The first draft here
/// did carry a list — `s3://`, `gcs://`, `az://`, `http://`, `file://` and the
/// rest — and a probe that disabled it changed no test result: every entry in it
/// contains `://`, so the general rule was already doing the whole job and the
/// list was proving nothing. A list would also have to be kept current with
/// whatever an extension adds, which is the opposite of what a refusal should
/// depend on. One rule, applied to every scheme there is or will be.
fn local_literal(path: &Path) -> Result<String, BulkError> {
    let text = path.to_str().ok_or(BulkError::PathNotText)?;
    if text.contains("://") {
        return Err(BulkError::PathNotLocal {
            path: text.to_owned(),
            reason: "a path with a scheme is not a local path",
        });
    }
    // SQL's own escape. Doubling rather than refusing, so `/tmp/o'brien.parquet`
    // still works — a legitimate filename on every filesystem this runs on.
    Ok(text.replace('\'', "''"))
}

/// One name, validated AND quoted.
///
/// Validated, because quoting alone accepts a name carrying a `"`. Quoted,
/// because validation alone breaks a legitimate reserved word like `order`.
fn quoted_part(part: &str, whole: &str) -> Result<String, BulkError> {
    let refused = || BulkError::IdentifierRefused {
        identifier: whole.to_owned(),
    };
    if part.is_empty() || part.len() > 128 {
        return Err(refused());
    }
    let mut chars = part.chars();
    let first = chars.next().ok_or_else(refused)?;
    if !(first.is_ascii_alphabetic() || first == '_') {
        return Err(refused());
    }
    if !chars.all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return Err(refused());
    }
    Ok(format!("\"{part}\""))
}

/// A table name: one name, or a schema and a name.
fn quoted_identifier(identifier: &str) -> Result<String, BulkError> {
    let mut parts = identifier.split('.');
    let first = quoted_part(parts.next().unwrap_or_default(), identifier)?;
    let Some(second) = parts.next() else {
        return Ok(first);
    };
    if parts.next().is_some() {
        return Err(BulkError::IdentifierRefused {
            identifier: identifier.to_owned(),
        });
    }
    Ok(format!("{first}.{}", quoted_part(second, identifier)?))
}

/// An attach alias: **one** name, and never a qualified one.
///
/// A separate rule from [`quoted_identifier`] because the two are not the same
/// grammar, and the first draft here used the table rule for both. `a.b` passed
/// it and DuckDB then answered `Parser Error: syntax error at or near "."` —
/// a refusal, but DuckDB's and not ours, which is the shape of a guard that is
/// really just passing the buck. An alias is a database name: there is nothing
/// to qualify it with.
///
/// It is [`quoted_part`] and nothing more. An explicit `alias.contains('.')`
/// stood here until a probe disabled it and **no test changed its answer**: the
/// part rule allows `[A-Za-z0-9_]` only, so it already refuses a dot. The second
/// check was a second way to say the same thing, which is a line to delete and
/// not a line to test.
fn quoted_alias(alias: &str) -> Result<String, BulkError> {
    quoted_part(alias, alias)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_quote_in_a_path_is_escaped_and_not_refused() {
        assert_eq!(
            local_literal(Path::new("/tmp/o'brien.parquet")).expect("a legitimate name"),
            "/tmp/o''brien.parquet"
        );
    }

    #[test]
    fn every_scheme_is_refused_known_or_not() {
        for url in [
            // What DuckDB understands today, with `httpfs` or an object store.
            "s3://bucket/key.parquet",
            "gcs://bucket/key.parquet",
            "https://example.com/x.parquet",
            "az://container/x.parquet",
            // A URL to a local file is still a URL and still not a path.
            "file:///tmp/x.parquet",
            // And whatever an extension adds tomorrow, which is the point of
            // refusing on the scheme itself rather than on a list of names.
            "duckdb-ext://somewhere/x.parquet",
        ] {
            let outcome = local_literal(Path::new(url));
            assert!(
                matches!(outcome, Err(BulkError::PathNotLocal { .. })),
                "{url} was accepted as a local path"
            );
        }
    }

    #[test]
    fn an_ordinary_relative_path_is_still_a_path() {
        assert_eq!(
            local_literal(Path::new("out/data.parquet")).expect("a relative path is local"),
            "out/data.parquet"
        );
    }

    #[test]
    fn an_identifier_is_validated_and_quoted() {
        assert_eq!(quoted_identifier("events").expect("plain"), "\"events\"");
        assert_eq!(
            quoted_identifier("analytics.events").expect("qualified"),
            "\"analytics\".\"events\""
        );
        // A reserved word is fine BECAUSE it is quoted.
        assert_eq!(quoted_identifier("order").expect("reserved"), "\"order\"");
    }

    #[test]
    fn an_alias_is_one_name_where_a_table_may_be_two() {
        // The two grammars are not the same, and the first draft used one rule
        // for both. A qualified name is a legitimate TABLE and never an alias.
        assert_eq!(
            quoted_identifier("analytics.events").expect("a qualified table"),
            "\"analytics\".\"events\""
        );
        assert!(matches!(
            quoted_alias("analytics.events"),
            Err(BulkError::IdentifierRefused { .. })
        ));
        // And the parts rule is shared, so an alias gets it too.
        assert_eq!(quoted_alias("order").expect("a reserved word"), "\"order\"");
        assert!(matches!(
            quoted_alias("1theirs"),
            Err(BulkError::IdentifierRefused { .. })
        ));
    }

    #[test]
    fn an_identifier_that_could_break_out_is_refused() {
        for name in [
            "events\"; DROP TABLE users; --",
            "events'",
            "",
            "a.b.c",
            ".events",
            "events.",
            "1events",
            "events-2026",
            "events table",
        ] {
            assert!(
                matches!(
                    quoted_identifier(name),
                    Err(BulkError::IdentifierRefused { .. })
                ),
                "{name:?} was accepted as a table name"
            );
        }
    }
}
