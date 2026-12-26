//! The bulk engine over real files (ADR 0057, D4).
//!
//! Every test here writes to a `tempfile::TempDir` and reads back what landed.
//! A test that only asserted on the SQL string would prove the string, not the
//! `COPY`, and this slice exists to prove the engine actually moves data.
#![cfg(feature = "bulk")]

use std::path::Path;

use seiva_analytics::bulk::{BulkError, Engine, Format, Limits};
use tempfile::TempDir;

/// An engine with a three-row table in it.
fn seeded() -> Engine {
    let engine = Engine::in_memory().expect("DuckDB starts");
    engine
        .execute_raw("CREATE TABLE events (id BIGINT, tenant VARCHAR, amount DOUBLE)")
        .expect("the table is created");
    engine
        .execute_raw(
            "INSERT INTO events VALUES (1, 'acme', 10.5), (2, 'acme', 20.25), (3, 'globex', 30.0)",
        )
        .expect("the rows land");
    engine
}

#[test]
fn a_parquet_round_trip_keeps_every_row() {
    let dir = TempDir::new().expect("a temporary directory");
    let file = dir.path().join("events.parquet");
    let engine = seeded();

    engine
        .export("SELECT * FROM events", &file, Format::Parquet)
        .expect("the export runs");
    assert!(file.exists(), "nothing was written to {}", file.display());

    engine
        .create_from("restored", &file, Format::Parquet)
        .expect("the import runs");
    assert_eq!(
        engine
            .count("SELECT count(*) FROM restored")
            .expect("counted"),
        3
    );
    assert_eq!(
        engine
            .count("SELECT count(*) FROM restored WHERE tenant = 'acme'")
            .expect("counted"),
        2,
        "the values did not survive the round trip"
    );
}

#[test]
fn a_csv_round_trip_keeps_every_row() {
    let dir = TempDir::new().expect("a temporary directory");
    let file = dir.path().join("events.csv");
    let engine = seeded();

    engine
        .export("SELECT * FROM events", &file, Format::Csv)
        .expect("the export runs");
    engine
        .create_from("restored", &file, Format::Csv)
        .expect("the import runs");
    assert_eq!(
        engine
            .count("SELECT count(*) FROM restored")
            .expect("counted"),
        3
    );
}

#[test]
fn the_format_decides_the_bytes_and_not_the_extension() {
    // The control that `Format` is doing work: the SAME filename gets Parquet's
    // magic number under `Parquet` and readable text under `Csv`. An engine
    // that ignored the keyword would write the same bytes twice.
    let dir = TempDir::new().expect("a temporary directory");
    let file = dir.path().join("same-name.out");
    let engine = seeded();

    engine
        .export("SELECT * FROM events", &file, Format::Parquet)
        .expect("the export runs");
    let bytes = std::fs::read(&file).expect("the file reads");
    assert_eq!(&bytes[..4], b"PAR1", "this is not a Parquet file");

    engine
        .export("SELECT * FROM events", &file, Format::Csv)
        .expect("the export runs");
    let text = std::fs::read_to_string(&file).expect("the file reads as text");
    assert!(
        text.starts_with("id,tenant,amount"),
        "the CSV has no header: {text:?}"
    );
    assert!(text.contains("globex"), "the CSV has no rows: {text:?}");
}

#[test]
fn a_quote_in_the_filename_round_trips_through_duckdb() {
    // The doubling is not just a string transform: DuckDB has to accept it.
    // Refusing such a name would have been the easy answer and the wrong one —
    // `o'brien` is a legitimate filename on every filesystem this runs on.
    let dir = TempDir::new().expect("a temporary directory");
    let file = dir.path().join("o'brien.parquet");
    let engine = seeded();

    engine
        .export("SELECT * FROM events", &file, Format::Parquet)
        .expect("a filename with an apostrophe is exported");
    assert!(file.exists(), "nothing was written to {}", file.display());
    engine
        .create_from("restored", &file, Format::Parquet)
        .expect("a filename with an apostrophe is imported");
    assert_eq!(
        engine
            .count("SELECT count(*) FROM restored")
            .expect("counted"),
        3
    );
}

#[test]
fn a_remote_path_is_refused_before_anything_happens() {
    let engine = seeded();
    for url in [
        "s3://bucket/events.parquet",
        "https://example.com/events.parquet",
        "az://container/events.parquet",
        "duckdb-ext://somewhere/events.parquet",
    ] {
        let outcome = engine.export("SELECT * FROM events", Path::new(url), Format::Parquet);
        assert!(
            matches!(outcome, Err(BulkError::PathNotLocal { .. })),
            "{url} was not refused: {outcome:?}"
        );
    }
    // The control: this slice enables neither `httpfs` nor `postgres`, so the
    // refusal above is the guard's and not DuckDB's missing extension. Proven
    // by asking DuckDB directly which extensions it has loaded.
    assert_eq!(
        engine
            .count("SELECT count(*) FROM duckdb_extensions() WHERE loaded AND extension_name IN ('httpfs', 'postgres_scanner', 'postgres')")
            .expect("the extension list reads"),
        0,
        "a network extension is loaded in a default build"
    );
}

#[test]
fn an_identifier_that_breaks_out_does_not_drop_the_table() {
    // The headline for the quoting rule. `users` must still be there after the
    // refusal — if the name reached SQL unquoted, it would not be.
    let dir = TempDir::new().expect("a temporary directory");
    let file = dir.path().join("events.parquet");
    let engine = seeded();
    engine
        .execute_raw("CREATE TABLE users (id BIGINT)")
        .expect("the table is created");
    engine
        .execute_raw("INSERT INTO users VALUES (1)")
        .expect("a row");
    engine
        .export("SELECT * FROM events", &file, Format::Parquet)
        .expect("the export runs");

    let outcome = engine.import("events\"; DROP TABLE users; --", &file, Format::Parquet);
    assert!(
        matches!(outcome, Err(BulkError::IdentifierRefused { .. })),
        "the name was not refused: {outcome:?}"
    );
    assert_eq!(
        engine.count("SELECT count(*) FROM users").expect("counted"),
        1,
        "users was dropped"
    );
}

#[test]
fn a_reserved_word_is_a_usable_table_name() {
    // Why the name is quoted and not merely validated: `order` is a legitimate
    // table name and a bare `COPY order FROM …` is a syntax error.
    let dir = TempDir::new().expect("a temporary directory");
    let file = dir.path().join("events.parquet");
    let engine = seeded();
    engine
        .export("SELECT * FROM events", &file, Format::Parquet)
        .expect("the export runs");

    engine
        .create_from("order", &file, Format::Parquet)
        .expect("a reserved word is a table name");
    assert_eq!(
        engine
            .count("SELECT count(*) FROM \"order\"")
            .expect("counted"),
        3
    );
}

#[test]
fn a_schema_qualified_name_reaches_its_schema() {
    let dir = TempDir::new().expect("a temporary directory");
    let file = dir.path().join("events.parquet");
    let engine = seeded();
    engine
        .execute_raw("CREATE SCHEMA analytics")
        .expect("the schema is created");
    engine
        .export("SELECT * FROM events", &file, Format::Parquet)
        .expect("the export runs");

    engine
        .create_from("analytics.events", &file, Format::Parquet)
        .expect("a qualified name is accepted");
    assert_eq!(
        engine
            .count("SELECT count(*) FROM analytics.events")
            .expect("counted"),
        3,
        "the table did not land in the schema"
    );
    // The control: the unqualified `events` is the seeded one, untouched.
    assert_eq!(
        engine
            .count("SELECT count(*) FROM events")
            .expect("counted"),
        3
    );
}

#[test]
fn an_import_appends_to_an_existing_table() {
    // `import` and `create_from` are not the same operation: this one lands in a
    // table the caller already shaped, which is how an append works.
    let dir = TempDir::new().expect("a temporary directory");
    let file = dir.path().join("events.parquet");
    let engine = seeded();
    engine
        .export("SELECT * FROM events", &file, Format::Parquet)
        .expect("the export runs");

    engine
        .import("events", &file, Format::Parquet)
        .expect("the import runs");
    assert_eq!(
        engine
            .count("SELECT count(*) FROM events")
            .expect("counted"),
        6,
        "the import did not append"
    );
}

#[test]
fn the_types_survive_the_parquet_round_trip() {
    // Parquet carries its own schema, which is why `create_from` exists: a
    // hand-written CREATE TABLE is where an import starts silently casting.
    let dir = TempDir::new().expect("a temporary directory");
    let file = dir.path().join("events.parquet");
    let engine = seeded();
    engine
        .export("SELECT * FROM events", &file, Format::Parquet)
        .expect("the export runs");
    engine
        .create_from("restored", &file, Format::Parquet)
        .expect("the import runs");

    for (column, expected) in [
        ("id", "BIGINT"),
        ("tenant", "VARCHAR"),
        ("amount", "DOUBLE"),
    ] {
        assert_eq!(
            engine
                .count(&format!(
                    "SELECT count(*) FROM (SELECT typeof({column}) AS t FROM restored LIMIT 1) WHERE t = '{expected}'"
                ))
                .expect("the type reads"),
            1,
            "{column} is not {expected} after the round trip"
        );
    }
}

#[test]
fn a_failing_query_says_what_duckdb_said() {
    let dir = TempDir::new().expect("a temporary directory");
    let engine = Engine::in_memory().expect("DuckDB starts");
    let outcome = engine.export(
        "SELECT * FROM a_table_that_is_not_there",
        &dir.path().join("x.parquet"),
        Format::Parquet,
    );
    let Err(BulkError::Failed(error)) = outcome else {
        panic!("the failure was not reported as Failed: {outcome:?}");
    };
    let said = error.to_string();
    assert!(
        said.contains("a_table_that_is_not_there"),
        "the message does not name the table: {said}"
    );
}

#[test]
fn parquet_is_linked_in_and_not_fetched() {
    // The measurement that made `features = ["parquet"]` non-negotiable. Without
    // it, this same export succeeds — by DuckDB fetching the `parquet` extension
    // from `extensions.duckdb.org` mid-query (571 ms instead of a few, and one
    // more loaded extension than before). With it, the extension is part of the
    // binary, and `install_mode` says so in DuckDB's own words.
    let engine = seeded();
    assert_eq!(
        engine
            .count(
                "SELECT count(*) FROM duckdb_extensions()
                 WHERE extension_name = 'parquet' AND install_mode = 'STATICALLY_LINKED'"
            )
            .expect("the extension list reads"),
        1,
        "parquet is not statically linked — it will be fetched at query time"
    );
}

#[test]
fn the_engine_will_not_fetch_or_autoload_an_extension() {
    // The other half, and the one that survives a feature being dropped by
    // accident: even a known extension that IS sitting in ~/.duckdb/extensions
    // from some other program's download must not be loaded behind the
    // program's back. This is what makes a warm machine and a cold one agree.
    let engine = Engine::in_memory().expect("DuckDB starts");
    for setting in ["autoinstall_known_extensions", "autoload_known_extensions"] {
        assert_eq!(
            engine
                .count(&format!(
                    "SELECT count(*) FROM duckdb_settings()
                     WHERE name = '{setting}' AND value = 'false'"
                ))
                .expect("the settings read"),
            1,
            "{setting} is not off"
        );
    }
}

#[test]
fn a_query_that_needs_an_unlinked_extension_fails_instead_of_fetching() {
    // The behavioural proof. `read_json_auto` belongs to the `json` extension,
    // which this crate does not link. With the door shut the query FAILS; with
    // autoloading on, DuckDB would have gone and got it.
    let dir = TempDir::new().expect("a temporary directory");
    let file = dir.path().join("x.json");
    std::fs::write(&file, b"[{\"id\": 1}]").expect("the file writes");
    let engine = Engine::in_memory().expect("DuckDB starts");

    let outcome = engine.create_from("fetched", &file, Format::Csv);
    // The control: CSV is core, so the same shape of call works. It is the
    // extension that is missing, not the call.
    assert!(
        outcome.is_ok(),
        "reading a local file at all failed: {outcome:?}"
    );

    let needs_json = engine.count(&format!(
        "SELECT count(*) FROM read_json_auto('{}')",
        file.display()
    ));
    assert!(
        needs_json.is_err(),
        "an unlinked extension was loaded anyway: {needs_json:?}"
    );
}

#[test]
fn the_extension_door_has_no_handle_on_the_inside() {
    // The measurement that put `lock_configuration` here. WITHOUT the lock this
    // `execute` succeeds and the value flips to true: "autoloading is off" would
    // then be a statement about what the constructor did, not about what the
    // engine can do. A caller holding an engine could put DuckDB straight back
    // to fetching extensions mid-query.
    let engine = Engine::in_memory().expect("DuckDB starts");
    let reopen = engine.execute_raw("SET autoload_known_extensions = true");
    assert!(reopen.is_err(), "the setting was accepted: {reopen:?}");
    assert_eq!(
        engine
            .count(
                "SELECT count(*) FROM duckdb_settings()
                 WHERE name = 'autoload_known_extensions' AND value = 'false'"
            )
            .expect("the settings read"),
        1,
        "autoloading came back on"
    );
}

#[test]
fn the_limits_are_applied_before_the_door_closes_on_them() {
    // The ordering IS the feature: a locked engine refuses a `memory_limit`, so
    // limits-then-lock is the only order in which both are possible. Probed by
    // swapping the two calls, which kills this test.
    let engine = Engine::in_memory_with(Limits {
        memory_mib: Some(512),
        threads: Some(2),
    })
    .expect("DuckDB starts");

    assert_eq!(
        engine
            .count("SELECT count(*) FROM duckdb_settings() WHERE name = 'threads' AND value = '2'")
            .expect("the settings read"),
        1,
        "the thread count did not take"
    );
    // DuckDB normalises `memory_limit` into its own spelling, so this asserts on
    // the number of bytes it decided on rather than on the string handed in.
    assert_eq!(
        engine
            .count(
                "SELECT count(*) FROM duckdb_settings()
                 WHERE name = 'memory_limit' AND value LIKE '512.0%'"
            )
            .expect("the settings read"),
        1,
        "the memory limit did not take"
    );
    // And the lock still happened afterwards.
    assert!(engine
        .execute_raw("SET autoload_known_extensions = true")
        .is_err());
}

#[test]
fn the_limit_is_the_callers_number_and_not_a_default() {
    // The control for the test above, written so it does not depend on how many
    // cores the machine has: ask for two DIFFERENT thread counts and require each
    // to come back. A default happening to match one of them cannot match both.
    for wanted in [1u32, 3] {
        let engine = Engine::in_memory_with(Limits {
            threads: Some(wanted),
            ..Limits::default()
        })
        .expect("DuckDB starts");
        assert_eq!(
            engine
                .count(&format!(
                    "SELECT count(*) FROM duckdb_settings()
                     WHERE name = 'threads' AND value = '{wanted}'"
                ))
                .expect("the settings read"),
            1,
            "threads = {wanted} did not take"
        );
    }
}

/// A `.duckdb` file with one row in it, made by a DIFFERENT engine.
///
/// Note what this helper has to use to build the fixture: `execute_raw` and a
/// plain `ATTACH`, because the crate offers no writable attach at all. The
/// fixture is written by the one door that says it is a door — which is the
/// boundary D5 draws, demonstrated by the test suite's own shape.
fn a_foreign_store(dir: &TempDir) -> std::path::PathBuf {
    let file = dir.path().join("foreign.duckdb");
    let owner = Engine::in_memory().expect("DuckDB starts");
    owner
        .execute_raw(&format!("ATTACH '{}' AS mine", file.display()))
        .expect("the owner attaches its own file");
    owner
        .execute_raw("CREATE TABLE mine.ledger (id BIGINT, tenant VARCHAR)")
        .expect("the owner creates its table");
    owner
        .execute_raw("INSERT INTO mine.ledger VALUES (1, 'acme')")
        .expect("the owner writes its row");
    owner.execute_raw("DETACH mine").expect("the owner lets go");
    file
}

#[test]
fn a_foreign_store_is_readable_and_not_writable() {
    // The invariant of D5, in one test: read yes, write no, and no way to ask
    // for anything else — `attach_read_only` has no mode parameter.
    let dir = TempDir::new().expect("a temporary directory");
    let file = a_foreign_store(&dir);
    let engine = Engine::in_memory().expect("DuckDB starts");

    engine
        .attach_read_only(&file, "theirs")
        .expect("a foreign store attaches");
    assert_eq!(
        engine
            .count("SELECT count(*) FROM theirs.ledger")
            .expect("reading works"),
        1
    );

    for write in [
        "INSERT INTO theirs.ledger VALUES (2, 'globex')",
        "UPDATE theirs.ledger SET tenant = 'other'",
        "DELETE FROM theirs.ledger",
        "CREATE TABLE theirs.extra (id BIGINT)",
        "DROP TABLE theirs.ledger",
    ] {
        let outcome = engine.execute_raw(write);
        assert!(
            outcome.is_err(),
            "a foreign store accepted `{write}`: {outcome:?}"
        );
    }

    // Letting go really lets go: the name stops resolving. Without this
    // assertion a `detach` that did nothing passed every test here — probed.
    engine.detach("theirs").expect("letting go works");
    let after_detach = engine.count("SELECT count(*) FROM theirs.ledger");
    assert!(
        after_detach.is_err(),
        "the store is still attached after detach: {after_detach:?}"
    );

    // And the file on disk still says what it said.
    let after = Engine::in_memory().expect("DuckDB starts");
    after
        .attach_read_only(&file, "again")
        .expect("it attaches again");
    assert_eq!(
        after
            .count("SELECT count(*) FROM again.ledger")
            .expect("reading works"),
        1,
        "the foreign store changed on disk"
    );
}

#[test]
fn a_foreign_store_can_be_exported_from() {
    // Why read-only is not the same as useless, and where D5 meets D4: the
    // whole point of attaching somebody else's store is to get data OUT of it.
    let dir = TempDir::new().expect("a temporary directory");
    let file = a_foreign_store(&dir);
    let out = dir.path().join("extract.parquet");
    let engine = Engine::in_memory().expect("DuckDB starts");
    engine
        .attach_read_only(&file, "theirs")
        .expect("a foreign store attaches");

    engine
        .export("SELECT * FROM theirs.ledger", &out, Format::Parquet)
        .expect("the export runs");
    engine
        .create_from("extracted", &out, Format::Parquet)
        .expect("the import runs");
    assert_eq!(
        engine
            .count("SELECT count(*) FROM extracted WHERE tenant = 'acme'")
            .expect("counted"),
        1
    );
}

#[test]
fn the_alias_goes_through_the_same_identifier_rule() {
    let dir = TempDir::new().expect("a temporary directory");
    let file = a_foreign_store(&dir);
    let engine = Engine::in_memory().expect("DuckDB starts");

    for alias in [
        "theirs\"; DROP TABLE users; --",
        "",
        "a.b",
        "1theirs",
        "the irs",
    ] {
        let outcome = engine.attach_read_only(&file, alias);
        assert!(
            matches!(outcome, Err(BulkError::IdentifierRefused { .. })),
            "{alias:?} was accepted as an alias: {outcome:?}"
        );
    }
    // The control: a plain name, and a reserved word, both attach.
    engine
        .attach_read_only(&file, "order")
        .expect("a reserved word is an alias");
    engine.detach("order").expect("and detaches");
}

#[test]
fn a_remote_store_is_refused_before_the_attach() {
    let engine = Engine::in_memory().expect("DuckDB starts");
    let outcome = engine.attach_read_only(Path::new("s3://bucket/their.duckdb"), "theirs");
    assert!(
        matches!(outcome, Err(BulkError::PathNotLocal { .. })),
        "a remote store was attached: {outcome:?}"
    );
}

#[test]
fn a_store_that_is_not_there_fails_as_duckdb_puts_it() {
    // No existence check of our own, deliberately: it would be a check that lies
    // the moment the file is removed between the stat and the attach. DuckDB's
    // own message names the path, which is what a reader needs.
    let dir = TempDir::new().expect("a temporary directory");
    let missing = dir.path().join("not-there.duckdb");
    let engine = Engine::in_memory().expect("DuckDB starts");

    let outcome = engine.attach_read_only(&missing, "theirs");
    let Err(BulkError::Failed(error)) = outcome else {
        panic!("a missing store did not fail as DuckDB's refusal: {outcome:?}");
    };
    let said = error.to_string();
    assert!(
        said.contains("not-there.duckdb"),
        "the message does not name the file: {said}"
    );
}

#[test]
fn the_engine_does_not_print_its_connection() {
    let engine = Engine::in_memory().expect("DuckDB starts");
    assert_eq!(format!("{engine:?}"), "Engine { .. }");
}
