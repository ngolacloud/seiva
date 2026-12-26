//! `seiva module new --persist` (ADR 0060), through the real binary.
//!
//! The database itself is not exercised here: what is proved is that the generated
//! adapter, composition root and service compile in both shapes, that the migrations
//! are numbered in order, and that the framework's tables are the ones it expects.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn framework_root() -> PathBuf {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    root.canonicalize().expect("the checkout")
}

fn run(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_seiva"))
        .args(args)
        .current_dir(dir)
        .env("SEIVA_FRAMEWORK_DIR", framework_root())
        .output()
        .expect("running seiva")
}

fn seiva(dir: &Path, args: &[&str]) {
    let out = run(dir, args);
    let error = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "`seiva {args:?}` failed: {error}");
}

fn project(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("persist-{name}"));
    if dir.exists() {
        std::fs::remove_dir_all(&dir).expect("clearing the scratch dir");
    }
    std::fs::create_dir_all(&dir).expect("creating the scratch dir");
    seiva(&dir, &["project", "new", "shop"]);
    dir.join("shop")
}

#[test]
fn a_persisted_module_and_its_service_build_in_both_shapes() {
    let root = project("build");
    // Every type, required and optional, and a name SQL reserves.
    let fields = [
        "order:string",
        "a:bool",
        "b:i32",
        "c:i64",
        "d:u32",
        "e:u64",
        "note:string:optional",
        "f:bool:optional",
        "g:i32:optional",
        "h:i64:optional",
        "i:u32:optional",
        "j:u64:optional",
    ];
    for (name, shape) in [("products", "layered"), ("items", "lite")] {
        let mut args = vec!["module", "new", name, "--persist", "--shape", shape];
        args.extend(fields.iter().flat_map(|field| ["--field", field]));
        seiva(&root, &args);
        seiva(&root, &["service", "add", name]);
    }
    // The sample field, and a module that stays in memory beside them.
    seiva(&root, &["module", "new", "notes", "--persist"]);
    seiva(&root, &["module", "new", "drafts"]);

    let mut migrations: Vec<String> = std::fs::read_dir(root.join("migrations"))
        .expect("migrations")
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter(|name| name.ends_with(".up.sql"))
        .collect();
    migrations.sort();
    let names: Vec<&str> = migrations.iter().map(|m| &m[15..]).collect();
    assert_eq!(
        names,
        [
            "create_seiva_outbox.up.sql",
            "create_products_records.up.sql",
            "create_items_records.up.sql",
            "create_notes_records.up.sql"
        ]
    );
    let main = std::fs::read_to_string(root.join("apps/shop-api/src/main.rs")).expect("main.rs");
    assert_eq!(
        main.matches("seiva::persistence::sqlx::connect(").count(),
        1
    );
    assert_eq!(main.matches("SqlxRecordRepository::new(").count(), 3);
    assert_eq!(main.matches("InMemoryRecordRepository::new(").count(), 1);
    let service = root.join("apps/products-service/src/main.rs");
    let service = std::fs::read_to_string(service).expect("the service");
    assert!(service.contains("var(\"PRODUCTS_DATABASE_URL\")"));

    // The target directory is shared with the other tests that build a project.
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_owned());
    let status = Command::new(cargo)
        .args(["build", "--tests", "--workspace", "--quiet"])
        .current_dir(&root)
        .env(
            "CARGO_TARGET_DIR",
            std::env::temp_dir().join("seiva-scaffold-fitness-target"),
        )
        .status()
        .expect("running cargo build");
    assert!(status.success(), "the generated project does not build");
}

/// `PATH` with a stand-in for `sqlx migrate add -r <name>` at its end, so a real one wins.
/// `seiva db dev` runs the tool only when the clock is past the last migration, as when a
/// minute ends between the two: from `…59` it goes to `…00`, past `…60` and `…61`.
#[cfg(unix)]
fn with_a_sqlx(root: &Path) -> String {
    use std::os::unix::fs::PermissionsExt as _;
    let bin = root.join("fake-bin");
    std::fs::create_dir_all(&bin).expect("fake-bin");
    let tool = bin.join("sqlx");
    let script = "#!/bin/sh\nv=$(date -u +%Y%m%d%H%M%S)\n\
                  : > \"migrations/${v}_$4.up.sql\"\n: > \"migrations/${v}_$4.down.sql\"\n";
    std::fs::write(&tool, script).expect("a tool");
    std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    let path = std::env::var("PATH").unwrap_or_default();
    format!("{path}:{}", bin.display())
}

/// Modules created one after the other number their migrations ahead of the clock, and
/// `sqlx migrate add` goes by the clock.
#[cfg(unix)]
#[test]
fn a_migration_written_right_after_a_module_comes_after_its_own() {
    let root = project("numbers");
    for name in ["a", "b", "c"] {
        seiva(&root, &["module", "new", name, "--persist"]);
    }
    let path = with_a_sqlx(&root);
    for name in ["first", "second"] {
        let out = Command::new(env!("CARGO_BIN_EXE_seiva"))
            .args(["db", "dev", name])
            .current_dir(&root)
            .env("PATH", &path)
            .output()
            .expect("running seiva");
        let error = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "`seiva db dev {name}`: {error}");
    }
    let mut files: Vec<String> = std::fs::read_dir(root.join("migrations"))
        .expect("migrations")
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter(|name| name.ends_with(".up.sql"))
        .collect();
    files.sort();
    let names: Vec<&str> = files.iter().map(|m| &m[15..]).collect();
    assert_eq!(names[4..], ["first.up.sql", "second.up.sql"], "{files:?}");
    let versions: std::collections::BTreeSet<&str> = files.iter().map(|m| &m[..14]).collect();
    assert_eq!(versions.len(), 6, "one number each: {files:?}");
}

#[test]
fn persist_refuses_what_it_cannot_write() {
    let root = project("refusals");
    for args in [
        &["module", "new", "bad", "--persist", "--data", "seaorm"][..],
        &["module", "new", "bad", "--persist", "--field", "ctid:u64"],
    ] {
        let out = run(&root, args);
        assert_eq!(out.status.code(), Some(64), "{args:?}");
        assert!(!root.join("modules/bad").exists() && !root.join("migrations").exists());
    }
}

/// The generated migration is a consolidated copy of the adapter's own DDL: a column
/// added there and not here would break the relay of every new project. The adapter is
/// behind a feature this crate does not turn on, so its source is read.
#[test]
fn the_generated_framework_tables_are_those_of_the_adapter() {
    let adapter = framework_root().join("crates/seiva/src/persistence/sqlx/adapter.rs");
    let adapter = std::fs::read_to_string(adapter).expect("the adapter");
    let body = |function: &str| {
        let from = adapter.split_once(function).expect(function).1;
        from.split_once("\n}\n").expect("its end").0.to_owned()
    };
    let adapter = body("pub fn outbox_migrations()") + &body("pub fn idempotency_migrations()");
    let expected = columns(&adapter);
    assert_eq!(expected.len(), 16, "{expected:?}");
    assert_eq!(columns(seiva_cli::scaffold::FRAMEWORK_TABLES), expected);
}

/// The column definitions in `sql`, sorted: whatever starts with a name and a type.
fn columns(sql: &str) -> Vec<String> {
    let sql = sql
        .replace("ADD COLUMN IF NOT EXISTS", "")
        .replace('\\', " ");
    let mut out: Vec<String> = sql
        .split([',', '\n'])
        .map(|part| {
            part.trim()
                .trim_end_matches(['"', ')'])
                .trim_end_matches("now(")
        })
        .filter(|part| {
            let mut words = part.split(' ');
            let name = words.next().unwrap_or_default();
            let types = ["text", "bytea", "bigserial", "integer", "timestamptz"];
            name.chars().all(|c| c.is_ascii_lowercase() || c == '_')
                && words.next().is_some_and(|ty| types.contains(&ty))
        })
        .map(str::to_owned)
        .collect();
    out.sort();
    out
}
