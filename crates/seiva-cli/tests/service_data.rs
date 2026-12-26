//! `seiva service add <name> --data <layer>` (ADR 0062), through the real binary: a
//! service on a data layer of its own, beside a monolith that stays on the project's.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output};
use std::time::{Duration, Instant};

fn run(dir: &Path, args: &[&str]) -> Output {
    let checkout = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    Command::new(env!("CARGO_BIN_EXE_seiva"))
        .args(args)
        .current_dir(dir)
        .env(
            "SEIVA_FRAMEWORK_DIR",
            checkout.canonicalize().expect("the checkout"),
        )
        .output()
        .expect("running seiva")
}

fn seiva(dir: &Path, args: &[&str]) -> String {
    let out = run(dir, args);
    let error = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "`seiva {args:?}` failed: {error}");
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn project(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("service-data-{name}"));
    if dir.exists() {
        std::fs::remove_dir_all(&dir).expect("clearing the scratch dir");
    }
    std::fs::create_dir_all(&dir).expect("creating the scratch dir");
    seiva(&dir, &["project", "new", "shop"]);
    dir.join("shop")
}

fn read(root: &Path, file: &str) -> String {
    std::fs::read_to_string(root.join(file)).unwrap_or_else(|e| panic!("{file}: {e}"))
}

/// Every file of the project and its text.
fn tree(root: &Path) -> Vec<(PathBuf, String)> {
    let mut found = Vec::new();
    let mut open = vec![root.to_path_buf()];
    while let Some(dir) = open.pop() {
        for entry in std::fs::read_dir(dir).expect("a directory").flatten() {
            let path = entry.path();
            if path.is_dir() {
                open.push(path);
            } else {
                let text = std::fs::read_to_string(&path).unwrap_or_default();
                found.push((path, text));
            }
        }
    }
    found.sort();
    found
}

#[test]
fn a_service_on_another_layer_comes_and_goes_without_touching_the_module() {
    let root = project("round-trip");
    seiva(&root, &["module", "new", "orders", "--persist"]);
    let before = tree(&root);

    let add = ["service", "add", "orders", "--data", "seaorm"];
    seiva(&root, &[&add[..], &["--dry-run"]].concat());
    assert_eq!(tree(&root), before, "a dry run writes nothing");

    seiva(&root, &add);
    let main = read(&root, "apps/orders-service/src/main.rs");
    assert!(
        !main.contains("seiva::persistence::sqlx"),
        "a leftover of sqlx:\n{main}"
    );
    assert!(
        main.contains("sqlx::migrate!()"),
        "it applies its own migrations"
    );
    let own = std::fs::read_dir(root.join("apps/orders-service/migrations"));
    assert_eq!(own.expect("its migrations").count(), 4);
    assert!(read(&root, "modules/orders/module.toml").contains("service_data = \"seaorm\""));
    let monolith = read(&root, "apps/shop-api/src/main.rs");
    assert!(monolith.contains("SqlxRecordRepository"));

    // The project is in no git repository: `remove` only goes ahead because it finds the
    // service exactly as `add` generates it, for the layer that was recorded.
    seiva(&root, &["service", "remove", "orders"]);
    assert_eq!(tree(&root), before, "remove leaves nothing behind");
}

#[test]
fn it_refuses_what_it_cannot_write_and_changes_nothing() {
    let root = project("refusals");
    seiva(&root, &["module", "new", "orders", "--persist"]);
    let refused = |data: &str, reason: &str| {
        let before = tree(&root);
        let out = run(&root, &["service", "add", "orders", "--data", data]);
        let error = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(64), "{data}: {error}");
        assert!(error.contains(reason), "{data}: {error}");
        assert_eq!(tree(&root), before);
    };
    refused("mongo", "unknown data layer `mongo`");
    refused("dorm", "--data sqlx");

    let domain = root.join("modules/orders/domain/src/lib.rs");
    let generated = std::fs::read_to_string(&domain).expect("the domain");
    let own = generated.replacen("pub title: String", "pub title: Title", 1);
    std::fs::write(&domain, own).expect("a type of the project's own");
    refused("seaorm", "`Title` is not a field type");
    std::fs::write(&domain, generated).expect("as it was");

    // On crates.io there is a `seiva` and no `seiva-persistence`.
    let manifest = read(&root, "Cargo.toml");
    let published = manifest.split("# Local framework checkout").next();
    std::fs::write(root.join("Cargo.toml"), published.expect("a manifest")).expect("written");
    refused("seaorm", "cargo install --git");
}

/// `repository.rs` names the columns, and `schema sync` does not write it (ADR 0064).
#[test]
fn a_renamed_column_is_not_left_to_fail_when_the_service_runs() {
    let root = project("renamed");
    seiva(&root, &["module", "new", "orders", "--persist"]);
    let add = ["service", "add", "orders", "--data", "seaorm"];
    seiva(&root, &add);
    let rename = ["schema", "sync", "--rename", "orders_records.title=name"];
    let out = run(&root, &rename);
    let notes = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{notes}");
    assert!(
        notes.contains("apps/orders-service/src/repository.rs"),
        "{notes}"
    );

    let root = project("renamed-before");
    seiva(&root, &["module", "new", "orders", "--persist"]);
    seiva(&root, &rename);
    let before = tree(&root);
    let out = run(&root, &add);
    let error = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(64), "{error}");
    assert!(error.contains("(title, name)"), "{error}");
    assert_eq!(tree(&root), before);
}

#[test]
fn services_on_seaorm_build_beside_a_monolith_on_sqlx() {
    let root = project("build");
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
        seiva(&root, &["service", "add", name, "--data", "seaorm"]);
    }
    // A layer of the project's own: the service starts in memory and says so.
    seiva(&root, &["module", "new", "notes", "--persist"]);
    seiva(&root, &["service", "add", "notes", "--data", "external"]);
    assert!(read(&root, "apps/notes-service/README.md").contains("owns persistence"));

    let target = std::env::temp_dir().join("seiva-scaffold-fitness-target");
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_owned());
    let status = Command::new(cargo)
        .args(["build", "--workspace", "--quiet"])
        .current_dir(&root)
        .env("CARGO_TARGET_DIR", &target)
        .status()
        .expect("running cargo build");
    assert!(status.success(), "the generated project does not build");

    let Ok(server) = std::env::var("SEIVA_SERVICE_TEST_DSN") else {
        eprintln!("skipping: set SEIVA_SERVICE_TEST_DSN to run the services against PostgreSQL");
        return;
    };
    both_layers_serve_at_once(&root, &target, &server);
}

/// The monolith on sqlx and the `products` service on SeaORM, running together, each with
/// a database of its own. `server` is a DSN without a database.
fn both_layers_serve_at_once(root: &Path, target: &Path, server: &str) {
    let mut processes = Vec::new();
    let token = seiva(
        root,
        &[
            "token",
            "--permission",
            "products.create",
            "--permission",
            "products.read",
        ],
    );
    for (database, start, env, port) in [
        ("service_data_shop", &["start"][..], "DATABASE_URL", 18_480),
        (
            "service_data_products",
            &["start", "--service", "products"],
            "PRODUCTS_DATABASE_URL",
            18_481,
        ),
    ] {
        let maintenance = format!("{server}/postgres");
        psql(&maintenance, &format!("DROP DATABASE IF EXISTS {database}"));
        psql(&maintenance, &format!("CREATE DATABASE {database}"));
        let dsn = format!("{server}/{database}");
        // As `seiva start` builds it: alone, a binary has other features than in the
        // workspace build above, and what waits below is for a service, not for rustc.
        let service = database != "service_data_shop";
        let bin = if service {
            "products-service"
        } else {
            "shop-api"
        };
        let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_owned());
        let mut command = Command::new(cargo);
        command.args([
            if service { "run" } else { "build" },
            "--quiet",
            "--bin",
            bin,
        ]);
        if service {
            // The service creates its own tables (ADR 0064), and again changes nothing.
            command.args(["--", "migrate"]);
        }
        command
            .current_dir(root)
            .env("CARGO_TARGET_DIR", target)
            .env(env, &dsn);
        for _ in 0..if service { 2 } else { 1 } {
            assert!(command.status().expect("running cargo").success(), "{bin}");
        }
        let mut migrations: Vec<PathBuf> = std::fs::read_dir(root.join("migrations"))
            .expect("migrations")
            .map(|entry| entry.expect("a file").path())
            .filter(|path| !service && path.to_string_lossy().ends_with(".up.sql"))
            .collect();
        migrations.sort();
        for migration in migrations {
            psql(&dsn, &std::fs::read_to_string(migration).expect("a file"));
        }
        let child = Command::new(env!("CARGO_BIN_EXE_seiva"))
            .args(start)
            .current_dir(root)
            .env("CARGO_TARGET_DIR", target)
            .env(env, &dsn)
            .env("SEIVA_HTTP_ADDR", format!("127.0.0.1:{port}"))
            .spawn()
            .expect("starting the service");
        processes.push((Running(child), dsn, port));
    }

    let body = r#"{"order":"cup","a":true,"b":-1,"c":2,"d":4000000000,"e":5,"note":null,"i":7}"#;
    for (_, dsn, port) in &processes {
        let url = format!("http://127.0.0.1:{port}");
        wait_until(&format!("{url} is ready"), || {
            curl(&[&format!("{url}/health/ready")]).is_some()
        });
        let records = format!("{url}/v1/products");
        let bearer = format!("Authorization: Bearer {}", token.trim());
        let created = curl(&[
            "-X",
            "POST",
            "-H",
            &bearer,
            "-H",
            "content-type: application/json",
            "-d",
            body,
            &records,
        ])
        .expect("a record is created");
        assert!(created.contains("cup"), "{created}");
        let listed = curl(&["-H", &bearer, &records]).expect("the records are listed");
        assert!(listed.contains("4000000000"), "{listed}");

        let one = "SELECT count(*) FROM products_records WHERE \"order\" = 'cup' AND i = 7";
        assert_eq!(
            psql(dsn, one),
            "1",
            "{port}: one record, in its own database"
        );
        let pending = "SELECT count(*) FROM seiva_outbox WHERE forwarded_at IS NULL";
        wait_until(&format!("{port} delivers its events"), || {
            psql(dsn, pending) == "0"
        });
        assert_ne!(psql(dsn, "SELECT count(*) FROM seiva_outbox"), "0");
    }
}

/// Stops the process whatever the test does.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        // Not SIGKILL: on SIGTERM `seiva start` stops the server it started.
        let pid = self.0.id().to_string();
        let _ = Command::new("kill").args(["-TERM", &pid]).status();
        let _ = self.0.wait();
    }
}

fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        // Long, because `seiva start` waits for whoever else holds the target directory.
        assert!(
            start.elapsed() < Duration::from_secs(120),
            "waiting: {what}"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn psql(dsn: &str, sql: &str) -> String {
    let out = Command::new("psql")
        .args([
            "-X",
            "-q",
            "-A",
            "-t",
            "-v",
            "ON_ERROR_STOP=1",
            "-c",
            sql,
            dsn,
        ])
        .output()
        .expect("psql is installed");
    let error = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{sql}: {error}");
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

fn curl(args: &[&str]) -> Option<String> {
    let out = Command::new("curl")
        .args(["-sS", "--fail"])
        .args(args)
        .output()
        .expect("curl is installed");
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}
