//! `seiva schema sync` and the packaging of a service (ADR 0064), through the real binary.
//!
//! No database here: what is proved is that a change on either side reaches the other and
//! the migrations, the service's copy included, that what cannot be decided is refused with
//! the project untouched, and that the result builds. The pure rules are tested where they
//! are (`schema::rows`, `schema::migration`).

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const ROWS: &str = "modules/orders/infrastructure/src/model.rs";
const ADAPTER: &str = "modules/orders/infrastructure/src/lib.rs";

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

/// A project with `orders`, in PostgreSQL and with its own service.
fn project(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("schema-sync-{name}"));
    if dir.exists() {
        std::fs::remove_dir_all(&dir).expect("clearing the scratch dir");
    }
    std::fs::create_dir_all(&dir).expect("creating the scratch dir");
    seiva(&dir, &["project", "new", "shop"]);
    let root = dir.join("shop");
    let module = ["module", "new", "orders", "--persist"];
    seiva(&root, &[&module[..], &["--field", "title:string"]].concat());
    seiva(&root, &["service", "add", "orders"]);
    root
}

fn read(root: &Path, file: &str) -> String {
    std::fs::read_to_string(root.join(file)).unwrap_or_else(|e| panic!("{file}: {e}"))
}

fn edit(root: &Path, file: &str, from: &str, to: &str) {
    let text = read(root, file);
    assert!(text.contains(from), "{file} has no `{from}`");
    std::fs::write(root.join(file), text.replacen(from, to, 1)).expect(file);
}

/// Every file of the project and its text.
fn tree(root: &Path) -> Vec<(PathBuf, String)> {
    let (mut out, mut stack) = (Vec::new(), vec![root.to_path_buf()]);
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(dir).expect("a directory") {
            let path = entry.expect("an entry").path();
            if path.is_dir() {
                stack.push(path);
            } else {
                let text = std::fs::read_to_string(&path).unwrap_or_default();
                out.push((path, text));
            }
        }
    }
    out.sort();
    out
}

fn migration(root: &Path, dir: &str, end: &str) -> String {
    let mut found: Vec<PathBuf> = std::fs::read_dir(root.join(dir))
        .expect("migrations")
        .map(|entry| entry.expect("an entry").path())
        .filter(|path| path.to_string_lossy().ends_with(end))
        .collect();
    assert_eq!(found.len(), 1, "{dir}/*{end}: {found:?}");
    std::fs::read_to_string(found.remove(0)).expect("the migration")
}

#[test]
fn both_sides_change_and_meet_in_one_migration_that_builds() {
    let root = project("both");
    seiva(&root, &["schema", "check"]);
    let before = tree(&root);
    seiva(&root, &["schema", "sync"]);
    assert_eq!(before, tree(&root), "there was nothing to do");

    // The database engineer, in the schema; the software engineer, in Rust.
    let title = "    title   String\n";
    let schema =
        format!("{title}    placed  DateTime @default(now()) @ignore\n\n    @@index([title])\n");
    edit(&root, "schema/shop.schema", title, &schema);
    let field = "    pub title: String,\n";
    edit(
        &root,
        ROWS,
        field,
        &format!("{field}    pub color: Option<String>,\n"),
    );
    let edited = tree(&root);
    let check = run(&root, &["schema", "check"]);
    assert_eq!(check.status.code(), Some(1), "check must see it");
    seiva(&root, &["schema", "sync", "--dry-run"]);
    assert_eq!(edited, tree(&root), "neither check nor --dry-run writes");

    seiva(&root, &["schema", "sync", "--name", "details"]);
    seiva(&root, &["schema", "check"]);
    let up = migration(&root, "migrations", "_orders_details.up.sql");
    for sql in [
        "ADD COLUMN \"placed\" timestamp with time zone NOT NULL DEFAULT now();",
        "ADD COLUMN \"color\" text;",
        "CREATE INDEX \"orders_records_title_idx\" ON \"orders_records\" (\"title\");",
    ] {
        assert!(up.contains(sql), "{sql}\n{up}");
    }
    let service = migration(
        &root,
        "apps/orders-service/migrations",
        "_orders_details.up.sql",
    );
    assert_eq!(up, service, "the service carries it too");
    assert!(read(&root, "schema/shop.schema").contains("color   String?\n"));
    let rows = read(&root, ROWS);
    assert!(
        rows.contains(".bind(self.color)") && !rows.contains("\"placed\""),
        "{rows}"
    );

    // The domain says where the new column comes from, and the whole project builds.
    let set = "        title: record.title,\n";
    edit(&root, ADAPTER, set, &format!("{set}        color: None,\n"));
    let status = Command::new(std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_owned()))
        .args(["build", "--tests", "--workspace", "--quiet"])
        .current_dir(&root)
        .env(
            "CARGO_TARGET_DIR",
            std::env::temp_dir().join("seiva-scaffold-fitness-target"),
        )
        .status()
        .expect("running cargo build");
    assert!(status.success(), "the project does not build");
}

#[test]
fn what_it_cannot_decide_is_refused_and_nothing_changes() {
    let root = project("refusals");
    let title = "    title   String\n";
    let field = "    pub title: String,\n";
    let schema = |to: &str| edit(&root, "schema/shop.schema", title, to);
    let rust = |to: &str| edit(&root, ROWS, field, to);
    let start = [read(&root, "schema/shop.schema"), read(&root, ROWS)];
    let refused = |why: &str| {
        let before = tree(&root);
        let out = run(&root, &["schema", "sync"]);
        let error = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(64), "{why}: {error}");
        assert!(error.contains(why), "{why}: {error}");
        assert_eq!(before, tree(&root), "{why}");
        std::fs::write(root.join("schema/shop.schema"), &start[0]).expect("the schema");
        std::fs::write(root.join(ROWS), &start[1]).expect("the rows");
    };
    schema("");
    refused("--allow-drop");
    schema(&format!("{title}    n Int\n"));
    refused("new and required");
    schema(&format!("{title}    n Int?\n"));
    rust(&format!("{field}    pub n: Option<String>,\n"));
    refused("OrdersRecord.n: the schema has Int?, Rust has String?");
    rust(&format!("{field}    pub n: u32,\n"));
    refused("is not the type of a column");
    edit(&root, ROWS, "ORDER BY", "WHERE true ORDER BY");
    refused("changed outside its structs");

    // Said out loud, a rename keeps the data and a drop goes through.
    let rename = "orders_records.title=name";
    seiva(
        &root,
        &["schema", "sync", "--name", "named", "--rename", rename],
    );
    let up = migration(&root, "migrations", "_orders_named.up.sql");
    assert!(up.contains("RENAME COLUMN \"title\" TO \"name\";") && !up.contains("DROP"));
    assert!(read(&root, ROWS).contains("pub name: String,"));
    edit(&root, "schema/shop.schema", "    name   String\n", "");
    seiva(&root, &["schema", "sync", "--allow-drop", "--name", "gone"]);
    assert!(migration(&root, "migrations", "_orders_gone.up.sql").contains("DROP COLUMN \"name\""));
}

#[test]
fn a_service_has_what_it_needs_and_nothing_of_another() {
    let root = project("packaging");
    seiva(
        &root,
        &[
            "module",
            "new",
            "order_items",
            "--persist",
            "--shape",
            "lite",
        ],
    );
    seiva(&root, &["module", "new", "drafts"]);
    for module in ["order_items", "drafts"] {
        seiva(&root, &["service", "add", module]);
    }
    for (module, name, owned) in [
        ("orders", "orders-service", true),
        ("order_items", "order-items-service", true),
        ("drafts", "drafts-service", false),
    ] {
        let base = format!("apps/{module}-service");
        let file = |name: &str| read(&root, &format!("{base}/{name}"));
        let all: String = tree(&root.join(&base))
            .into_iter()
            .map(|(_, text)| text)
            .collect();
        assert!(
            !all.contains("@name@") && !all.contains("@module@"),
            "{module}"
        );
        let deployment = file("k8s/deployment.yaml");
        assert!(
            deployment.contains(&format!("  name: {name}\n")),
            "{deployment}"
        );
        assert!(deployment.contains("runAsUser: 65532"), "{deployment}");
        assert_eq!(
            deployment.contains("args: [\"migrate\"]"),
            owned,
            "{module}"
        );
        assert_eq!(deployment.contains("secretKeyRef"), owned, "{module}");
        assert_eq!(
            file("compose.yaml").contains("command: [\"migrate\"]"),
            owned
        );
        assert_eq!(file("src/main.rs").contains("sqlx::migrate!()"), owned);
        for target in ["up:", "image:", "deploy:"] {
            assert!(
                file("Makefile").contains(&format!("\n{target}")),
                "{module} {target}"
            );
        }
        for (key, kind) in [("deployment", "Deployment"), ("service", "Service")] {
            assert!(file(&format!("k8s/{key}.yaml")).contains(&format!("kind: {kind}\n")));
        }
        let tables: Vec<&str> = ["orders", "order_items"]
            .into_iter()
            .filter(|m| all.contains(&format!("CREATE TABLE {m}_records")))
            .collect();
        assert_eq!(
            tables,
            if owned { vec![module] } else { vec![] },
            "only its own tables"
        );
    }
    // As generated, it goes without --allow-dirty, although no git holds it.
    seiva(&root, &["service", "remove", "order_items"]);
}
