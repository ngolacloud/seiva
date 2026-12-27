//! The project schema across a project's life, through the real `seiva` binary
//! (ADR 0055): it is Seiva's descriptor of the project's databases for every
//! data layer, not a DORM file. `module split` records the service's own
//! database in it and `module merge` removes it; a project that lacks the file
//! (a real sqlx project never had one) gets it back from `module new` and
//! `seiva upgrade`.
//!
//! The commands here are spelled `module split` / `module merge` on purpose,
//! even though ADR 0056 D4 renamed the pair to `service add` / `service remove`:
//! this file is now also the proof that the deprecated spellings keep doing the
//! same work. The new spelling is exercised in `tests/service_verb.rs`, which
//! compares the two trees byte for byte.
//!
//! No database and no build: the commands only write files.

use std::path::{Path, PathBuf};
use std::process::Output;

/// A fresh, empty directory under cargo's per-test scratch space.
fn scratch(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("schema-lifecycle-{name}"));
    if dir.exists() {
        std::fs::remove_dir_all(&dir).expect("clearing the scratch dir");
    }
    std::fs::create_dir_all(&dir).expect("creating the scratch dir");
    dir
}

/// Runs `seiva args…` in `dir` and asserts it succeeded.
fn seiva(dir: &Path, args: &[&str]) -> Output {
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_seiva"))
        .args(args)
        .current_dir(dir)
        .output()
        .expect("running seiva");
    assert!(
        out.status.success(),
        "`seiva {}` failed ({}):\n{}{}",
        args.join(" "),
        out.status,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    out
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn read(path: PathBuf) -> String {
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("reading {}: {e}", path.display()))
}

#[test]
fn split_and_merge_keep_the_schema_in_step_on_sqlx() {
    let tmp = scratch("sqlx");
    seiva(&tmp, &["project", "new", "shop", "--data", "sqlx"]);
    let root = tmp.join("shop");
    seiva(&root, &["module", "new", "orders"]);
    let schema_path = root.join("schema/shop.schema");
    let before_split = read(schema_path.clone());
    assert!(before_split.contains("datasource db {"), "{before_split}");
    assert!(
        before_split.contains("url      = env(\"DATABASE_URL\")"),
        "a sqlx project's schema names its database too:\n{before_split}"
    );
    assert!(before_split.contains("namespace orders {"));

    // The dry run lists the schema edit and writes nothing.
    let dry = stdout(&seiva(&root, &["module", "split", "orders", "--dry-run"]));
    assert!(
        dry.contains("schema/shop.schema (datasource orders, read from ORDERS_DATABASE_URL)"),
        "{dry}"
    );
    assert_eq!(read(schema_path.clone()), before_split);

    let split = stdout(&seiva(&root, &["module", "split", "orders"]));
    let schema = read(schema_path.clone());
    assert!(schema.contains("datasource db {"), "{schema}");
    assert!(schema.contains("datasource orders {"), "{schema}");
    assert!(
        schema.contains("url      = env(\"ORDERS_DATABASE_URL\")"),
        "{schema}"
    );
    let compose = read(root.join("apps/orders-service/compose.yaml"));
    assert!(
        compose.contains("ORDERS_DATABASE_URL: postgres://orders:orders@orders-db:5432/orders"),
        "the service reads its database by the schema's name:\n{compose}"
    );
    assert!(
        !compose.contains("DELONIX_ORM_DSN"),
        "a sqlx service is not handed DORM's variable:\n{compose}"
    );
    assert!(!split.to_lowercase().contains("dorm"), "{split}");
    let readme = read(root.join("apps/orders-service/README.md"));
    assert!(!readme.to_lowercase().contains("dorm"), "{readme}");

    let merge = stdout(&seiva(&root, &["module", "merge", "orders"]));
    assert!(merge.contains("datasource orders"), "{merge}");
    assert_eq!(
        read(schema_path),
        before_split,
        "merge removes exactly what split added"
    );
    std::fs::remove_dir_all(&tmp).ok();
}

#[test]
fn a_split_service_of_an_orm_project_reads_its_own_database() {
    let tmp = scratch("dorm");
    seiva(&tmp, &["project", "new", "shop", "--data", "dorm"]);
    let root = tmp.join("shop");
    seiva(&root, &["module", "new", "orders"]);
    let split = stdout(&seiva(&root, &["module", "split", "orders"]));
    let compose = read(root.join("apps/orders-service/compose.yaml"));
    let dsn = "postgres://orders:orders@orders-db:5432/orders";
    assert!(
        compose.contains(&format!("ORDERS_DATABASE_URL: {dsn}")),
        "{compose}"
    );
    assert!(!compose.contains("DELONIX_ORM_DSN"), "{compose}");
    assert!(split.contains("`seiva::orm::Database`"), "{split}");
    let schema = read(root.join("schema/shop.schema"));
    assert!(schema.contains("datasource orders {"), "{schema}");
    std::fs::remove_dir_all(&tmp).ok();
}

#[test]
fn a_project_without_its_schema_is_repaired() {
    let tmp = scratch("repair");
    seiva(&tmp, &["project", "new", "legacy", "--data", "sqlx"]);
    let root = tmp.join("legacy");
    seiva(&root, &["module", "new", "tenancy"]);
    seiva(&root, &["module", "new", "billing"]);
    seiva(&root, &["module", "split", "billing"]);
    // What dxmentor, dxexclusive and delonix-360 look like: seiva.toml, modules
    // and split services, but no schema/ at all.
    std::fs::remove_dir_all(root.join("schema")).unwrap();
    let schema_path = root.join("schema/legacy.schema");

    // `seiva upgrade --dry-run` says it would write it, and writes nothing.
    let dry = stdout(&seiva(&root, &["upgrade", "--dry-run"]));
    assert!(
        dry.contains("schema/legacy.schema: created (it was missing)"),
        "{dry}"
    );
    assert!(!schema_path.exists());

    // `seiva upgrade` writes it from the manifests.
    seiva(&root, &["upgrade"]);
    let schema = read(schema_path.clone());
    assert!(
        schema.contains("url      = env(\"DATABASE_URL\")"),
        "{schema}"
    );
    assert!(schema.contains("namespace tenancy {"), "{schema}");
    assert!(schema.contains("namespace billing {"), "{schema}");
    assert!(schema.contains("datasource billing {"), "{schema}");
    assert!(
        schema.contains("url      = env(\"BILLING_DATABASE_URL\")"),
        "{schema}"
    );
    // Idempotent: a second upgrade finds nothing to do.
    let again = stdout(&seiva(&root, &["upgrade"]));
    assert!(again.contains("already up to date"), "{again}");

    // `module new` repairs it too, instead of failing to read it.
    std::fs::remove_dir_all(root.join("schema")).unwrap();
    seiva(&root, &["module", "new", "ledger"]);
    let schema = read(schema_path);
    for namespace in ["tenancy", "billing", "ledger"] {
        assert!(
            schema.contains(&format!("namespace {namespace} {{")),
            "{namespace}:\n{schema}"
        );
    }
    assert!(schema.contains("datasource billing {"), "{schema}");
    assert_eq!(schema.matches("namespace ledger {").count(), 1, "{schema}");
    std::fs::remove_dir_all(&tmp).ok();
}

/// With `external` the project may have no SQL database, so no command brings back a
/// schema it does not have (#281). One it keeps is still completed.
#[test]
fn an_external_project_without_a_schema_is_not_given_one() {
    let tmp = scratch("external");
    seiva(&tmp, &["project", "new", "own", "--data", "external"]);
    let root = tmp.join("own");
    seiva(&root, &["module", "new", "note"]);
    let schema = root.join("schema");
    std::fs::remove_dir_all(&schema).unwrap();

    let upgraded = stdout(&seiva(&root, &["upgrade"]));
    assert!(upgraded.contains("already up to date"), "{upgraded}");
    assert!(!schema.exists(), "`upgrade` created it");

    // `seiva db` has no tooling for this layer: it says so and fails.
    let status = std::process::Command::new(env!("CARGO_BIN_EXE_seiva"))
        .args(["db", "status"])
        .current_dir(&root)
        .output()
        .expect("running seiva");
    assert!(!status.status.success());
    assert!(!schema.exists(), "`db status` created it");

    seiva(&root, &["module", "new", "other"]);
    assert!(!schema.exists(), "`module new` created it");
    assert!(root.join("modules/other").is_dir());

    // One the project wrote for itself gets the namespaces it lacks.
    std::fs::create_dir(&schema).unwrap();
    std::fs::write(schema.join("own.schema"), "namespace note {\n}\n").unwrap();
    seiva(&root, &["upgrade"]);
    let completed = read(schema.join("own.schema"));
    assert!(completed.contains("namespace other {"), "{completed}");
    std::fs::remove_dir_all(&tmp).ok();
}
