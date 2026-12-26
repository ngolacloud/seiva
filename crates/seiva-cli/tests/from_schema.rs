//! `seiva schema sync` on whole schemas (ADR 0063 and 0064), through the real binary. The tests that need
//! PostgreSQL read `SEIVA_SERVICE_TEST_DSN`, the address of a server, and use `psql` and the
//! `sqlx` command.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn command(dir: &Path, args: &[&str]) -> Command {
    let checkout = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut command = Command::new(env!("CARGO_BIN_EXE_seiva"));
    command
        .args(args)
        .current_dir(dir)
        .env_remove("DATABASE_URL")
        .env(
            "SEIVA_FRAMEWORK_DIR",
            checkout.canonicalize().expect("the checkout"),
        );
    command
}

fn text(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

fn seiva(dir: &Path, args: &[&str]) -> String {
    let out = command(dir, args).output().expect("running seiva");
    assert!(out.status.success(), "`seiva {args:?}`: {}", text(&out));
    text(&out)
}

fn refused(dir: &Path, args: &[&str], reason: &str) {
    let out = command(dir, args).output().expect("running seiva");
    assert_eq!(out.status.code(), Some(64), "{args:?}: {}", text(&out));
    assert!(text(&out).contains(reason), "{args:?}: {}", text(&out));
}

fn project(name: &str, modules: &[&[&str]]) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("from-schema-{name}"));
    if dir.exists() {
        std::fs::remove_dir_all(&dir).expect("clearing the scratch dir");
    }
    std::fs::create_dir_all(&dir).expect("creating the scratch dir");
    seiva(&dir, &["project", "new", "shop"]);
    let root = dir.join("shop");
    for module in modules {
        seiva(&root, &[&["module", "new"], *module].concat());
    }
    root
}

/// Puts `body` in the namespace `orders`, the only one.
fn describe(root: &Path, body: &str) {
    let file = root.join("schema/shop.schema");
    let old = std::fs::read_to_string(&file).expect("the schema");
    let head = &old[..old.find("namespace orders").expect("the namespace")];
    std::fs::write(&file, format!("{head}namespace orders {{\n{body}\n}}\n")).expect("written");
}

fn migrations(root: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(root.join("migrations"))
        .into_iter()
        .flatten()
        .map(|entry| {
            entry
                .expect("a file")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    names.sort();
    names
}

/// `orders` is in memory in most of these projects, so it is named to get its tables.
const SYNC: [&str; 6] = ["schema", "sync", "--name", "step", "--module", "orders"];

#[test]
fn a_fresh_project_and_a_persisted_one_can_both_start_from_the_schema() {
    // Two modules: the sample model of each has a name and a table of its own.
    let root = project("fresh", &[&["orders"], &["notes", "--shape", "lite"]]);
    let said = seiva(&root, &["schema", "sync"]);
    assert!(said.contains("in memory, so with no table"), "{said}");
    assert!(migrations(&root).is_empty(), "nobody asked for tables");
    let said = seiva(&root, &[&SYNC[..], &["--module", "notes"]].concat());
    assert!(said.contains("`notes` has no Rust side to write"), "{said}");
    let made = migrations(&root);
    assert_eq!(made.len(), 4, "a pair for each module: {made:?}");
    let again = seiva(&root, &["schema", "sync"]);
    assert!(again.contains("Nothing to do"), "{again}");
    assert_eq!(migrations(&root), made, "and no empty one");

    // `--persist` wrote the table and the record of it. Without the record, the schema has
    // to say first that it describes the table that is there.
    let root = project("persisted", &[&["orders", "--persist"]]);
    let before = migrations(&root);
    let lock = root.join("schema/shop.lock");
    let record = std::fs::read_to_string(&lock).expect("the record");
    std::fs::remove_file(&lock).expect("an older project has none");
    refused(&root, &SYNC, "--baseline");
    assert!(!lock.exists());
    seiva(&root, &["schema", "sync", "--baseline"]);
    assert_eq!(migrations(&root), before);
    assert_eq!(std::fs::read_to_string(&lock).expect("the record"), record);
    let file = root.join("schema/shop.schema");
    let schema = std::fs::read_to_string(&file).expect("the schema");
    let more = schema.replace("title   String\n", "title   String\n    note    String?\n");
    std::fs::write(&file, more).expect("written");
    seiva(&root, &SYNC);
    let last = migrations(&root).pop().expect("a migration");
    let sql = std::fs::read_to_string(root.join("migrations").join(last)).expect("the sql");
    assert!(
        sql.contains(r#"ALTER TABLE "orders_records" ADD COLUMN "note" text;"#),
        "{sql}"
    );
}

#[test]
fn a_module_on_the_orm_starts_with_its_migration_its_struct_and_its_record() {
    let root = project("orm", &[&["orders"], &["notes", "--data", "dorm"]]);
    let manifest = std::fs::read_to_string(root.join("seiva.toml")).expect("the manifest");
    assert!(manifest.contains("layer = \"sqlx\""), "one tool for both");
    let models = root.join("modules/notes/infrastructure/src/models.rs");
    let first = std::fs::read_to_string(&models).expect("the structs");

    // The table of `notes` is made. The one of `orders`, in memory, still is not.
    seiva(&root, &SYNC);
    let last = migrations(&root).pop().expect("a migration");
    let sql = std::fs::read_to_string(root.join("migrations").join(last)).expect("the sql");
    assert!(sql.contains(r#"CREATE TABLE "orders_records""#), "{sql}");
    assert!(!sql.contains("notes_records"), "{sql}");
    assert_eq!(std::fs::read_to_string(&models).expect("again"), first);

    // In a project whose layer is `dorm`, `db dev <name>` is `schema sync --name <name>`.
    let dir = root.parent().expect("a directory").join("second");
    std::fs::create_dir_all(&dir).expect("a directory");
    seiva(&dir, &["project", "new", "shop", "--data", "dorm"]);
    let root = dir.join("shop");
    seiva(&root, &["module", "new", "orders", "--persist"]);
    let said = seiva(&root, &["db", "dev", "add_note"]);
    assert!(said.contains("Nothing to do"), "{said}");
    let file = root.join("schema/shop.schema");
    let schema = std::fs::read_to_string(&file).expect("the schema");
    let more = schema.replace("title   String\n", "title   String\n    note    String?\n");
    std::fs::write(&file, more).expect("written");
    let said = seiva(&root, &["db", "dev", "add_note"]);
    assert!(said.contains("add_note.up.sql"), "{said}");
    let models = root.join("modules/orders/infrastructure/src/models.rs");
    let models = std::fs::read_to_string(models).expect("the structs");
    assert!(models.contains("pub note: Option<String>"), "{models}");

    // Its service carries both migrations, and `schema check` agrees with all of it.
    seiva(&root, &["service", "add", "orders"]);
    let mut own: Vec<_> = std::fs::read_dir(root.join("apps/orders-service/migrations"))
        .expect("the migrations of the service")
        .map(|file| {
            file.expect("a file")
                .file_name()
                .into_string()
                .expect("a name")
        })
        .collect();
    own.sort();
    assert_eq!(own, migrations(&root));
    seiva(&root, &["schema", "check"]);
}

/// The first two steps of `docs/howto/switch-to-dorm.md`: both sides stay until the last
/// query has moved.
#[test]
fn a_module_on_sqlx_that_turns_the_orm_on_gets_its_structs_and_keeps_its_rows() {
    let root = project("switch", &[&["orders", "--persist"]]);
    let made = migrations(&root);
    let layer = root.join("modules/orders/infrastructure");
    let rows = std::fs::read_to_string(layer.join("src/model.rs")).expect("the rows");
    let manifest = std::fs::read_to_string(layer.join("Cargo.toml")).expect("the manifest");
    assert!(manifest.contains("\"sqlx\""), "{manifest}");
    let on = manifest.replacen("features = [\"sqlx\"", "features = [\"sqlx\", \"orm\"", 1);
    assert_ne!(on, manifest);
    std::fs::write(layer.join("Cargo.toml"), on).expect("written");
    seiva(&root, &["schema", "sync"]);
    let models = std::fs::read_to_string(layer.join("src/models.rs")).expect("the structs");
    assert!(models.contains("pub struct OrdersRecord"), "{models}");
    assert_eq!(
        std::fs::read_to_string(layer.join("src/model.rs")).expect("the rows"),
        rows
    );
    assert_eq!(migrations(&root), made, "the table is already right");
}

/// A project `seiva db init` set up for the published DORM keeps its `data/`, whose
/// migrations are another history.
#[test]
fn a_project_on_the_published_dorm_is_not_mixed_with_the_native_one() {
    let root = project("published", &[&["orders"]]);
    let manifest = root.join("seiva.toml");
    let text = std::fs::read_to_string(&manifest).expect("the manifest");
    let old = text.replace("layer = \"sqlx\"", "layer = \"dorm\"");
    std::fs::write(&manifest, &old).expect("written");
    std::fs::create_dir(root.join("data")).expect("data");
    std::fs::write(root.join("data/dorm.schema"), "").expect("its schema");
    refused(
        &root,
        &["module", "new", "notes", "--data", "dorm"],
        "switch-to-dorm",
    );
    refused(&root, &SYNC, "switch-to-dorm");
    for command in [
        &["db", "init"][..],
        &["db", "dev", "x"],
        &["db", "migrate"],
        &["db", "status"],
        &["db", "rollback"],
        &["db", "reset", "--yes"],
        &["db", "pull"],
    ] {
        refused(&root, command, "switch-to-dorm");
    }
    assert!(!root.join("modules/notes").exists() && migrations(&root).is_empty());
    assert_eq!(
        std::fs::read_to_string(&manifest).expect("the manifest"),
        old
    );
}

#[test]
fn a_mistake_changes_nothing_and_says_where() {
    let root = project("mistakes", &[&["orders"]]);
    describe(
        &root,
        "  model A {\n    id Uuid @id\n    x String @uniqe\n  }",
    );
    refused(&root, &SYNC, "unknown attribute `@uniqe`");
    describe(&root, "  model A { id Uuid @id }");
    refused(
        &root,
        &["schema", "sync", "--name", "../x"],
        "is not a valid name",
    );
    std::fs::write(root.join("schema/shop.lock"), "<<<<<<< HEAD\n").expect("written");
    refused(&root, &SYNC, "is not as it was written");
    assert!(migrations(&root).is_empty());
}

// ---- against PostgreSQL ------------------------------------------------------------------

fn server() -> Option<String> {
    let server = std::env::var("SEIVA_SERVICE_TEST_DSN").ok();
    if server.is_none() {
        eprintln!("skipping: set SEIVA_SERVICE_TEST_DSN to run the migrations on PostgreSQL");
    }
    server
}

fn sql(dsn: &str, sql: &str) -> Output {
    Command::new("psql")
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
        .expect("psql is installed")
}

fn psql(dsn: &str, statement: &str) -> String {
    let out = sql(dsn, statement);
    assert!(out.status.success(), "{statement}: {}", text(&out));
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

fn database(server: &str, name: &str) -> String {
    let maintenance = format!("{server}/postgres");
    psql(&maintenance, &format!("DROP DATABASE IF EXISTS {name}"));
    psql(&maintenance, &format!("CREATE DATABASE {name}"));
    format!("{server}/{name}")
}

fn db(root: &Path, dsn: &str, args: &[&str]) -> Output {
    command(root, &[&["db"], args].concat())
        .env("DATABASE_URL", dsn)
        .output()
        .expect("running seiva")
}

fn migrate(root: &Path, dsn: &str) {
    let out = db(root, dsn, &["migrate"]);
    assert!(out.status.success(), "{}", text(&out));
}

/// Everything the schema decides, with its names, and in no order.
fn catalogue(dsn: &str) -> String {
    psql(
        dsn,
        "SELECT line FROM (
           SELECT format('column %s.%s %s null=%s identity=%s default=%s', c.relname, a.attname,
                  format_type(a.atttypid, a.atttypmod), NOT a.attnotnull, a.attidentity,
                  pg_get_expr(d.adbin, d.adrelid)) AS line
             FROM pg_attribute a JOIN pg_class c ON c.oid = a.attrelid
             LEFT JOIN pg_attrdef d ON d.adrelid = c.oid AND d.adnum = a.attnum
            WHERE c.relkind = 'r' AND a.attnum > 0 AND NOT a.attisdropped
              AND c.relnamespace = 'public'::regnamespace AND c.relname <> '_sqlx_migrations'
           UNION ALL
           SELECT format('constraint %s %s %s', conrelid::regclass, conname, pg_get_constraintdef(oid))
             FROM pg_constraint
            WHERE connamespace = 'public'::regnamespace AND contype <> 'n'
              AND conrelid <> 0 AND conrelid::regclass::text <> '_sqlx_migrations'
           UNION ALL
           SELECT 'index ' || indexdef FROM pg_indexes
            WHERE schemaname = 'public' AND tablename <> '_sqlx_migrations'
           UNION ALL
           SELECT format('enum %s %s', t.typname, string_agg(e.enumlabel, ',' ORDER BY e.enumsortorder))
             FROM pg_enum e JOIN pg_type t ON t.oid = e.enumtypid GROUP BY t.typname
         ) x ORDER BY line",
    )
}

const FIRST: &str = r#"
  enum Status { open paid }
  model Order {
    id        Int      @id @default(autoincrement())
    tenant    String   @db.VarChar(20)
    status    Status   @default(open)
    amount    Int      @default(0)
    code      String   @unique
    createdAt DateTime @default(now())
    lines     Line[]
    @@index([tenant, createdAt])
    @@check("amount >= 0")
  }
  model Line {
    id    Uuid  @id
    order Order @relation(onDelete: Cascade)
    sku   String
    @@unique([order, sku])
  }"#;

/// Every kind of change that has a way back.
const SECOND: &str = r#"
  enum Kind { retail trade }
  model Purchase {
    id        Int      @id @default(autoincrement())
    tenant    String
    status    String   @default("open")
    total     BigInt   @default(1)
    code      String?
    kind      Kind     @default(retail)
    note      String?  @index
    createdAt DateTime @default(now())
    lines     Line[]
    @@index([tenant])
    @@check("total >= 0")
    @@check("total < 1000")
  }
  model Line {
    id    Uuid     @id
    order Purchase @relation(onDelete: Restrict)
    sku   String   @index
  }
  model Tag {
    name String @id
    line Line?  @relation(onDelete: SetNull)
  }"#;

#[test]
fn step_by_step_or_all_at_once_the_database_is_the_same() {
    let Some(server) = server() else { return };
    let root = project("steps", &[&["orders"]]);
    let dsn = database(&server, "from_schema_steps");
    describe(&root, FIRST);
    seiva(&root, &SYNC);
    migrate(&root, &dsn);
    let first = catalogue(&dsn);
    psql(
        &dsn,
        "INSERT INTO orders (tenant, amount, code) VALUES ('a', 7, 'x');
         INSERT INTO lines SELECT gen_random_uuid(), id, 'cup' FROM orders",
    );

    // `status` goes from an enum to a text, which PostgreSQL can do and never undo safely:
    // it is a loss, so it goes in a migration of its own, at the end.
    let second = SECOND.replace(
        "status    String   @default(\"open\")",
        "status    Status   @default(open)",
    );
    let second = second.replace("enum Kind", "enum Status { open paid }\n  enum Kind");
    describe(&root, &second);
    refused(&root, &SYNC, "--rename orders");
    let renames = [
        "--rename",
        "orders=purchases",
        "--rename",
        "purchases.amount=total",
    ];
    seiva(&root, &[&SYNC[..], &renames[..]].concat());
    migrate(&root, &dsn);
    let stepped = catalogue(&dsn);
    assert_eq!(
        psql(&dsn, "SELECT total, code FROM purchases"),
        "7|x",
        "the row is still there"
    );

    let whole = project("whole", &[&["orders"]]);
    let fresh = database(&server, "from_schema_whole");
    describe(&whole, &second);
    seiva(&whole, &SYNC);
    migrate(&whole, &fresh);
    assert_eq!(stepped, catalogue(&fresh), "two ways to one schema");

    let out = db(&root, &dsn, &["rollback"]);
    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(catalogue(&dsn), first, "and the way back");
    assert_eq!(psql(&dsn, "SELECT amount, code FROM orders"), "7|x");
    migrate(&root, &dsn);

    describe(&root, SECOND);
    refused(&root, &SYNC, "--allow-drop");
    let said = seiva(&root, &[&SYNC[..], &["--allow-drop"]].concat());
    assert!(
        said.contains("LOSES DATA: changes `purchases.status`"),
        "{said}"
    );
    migrate(&root, &dsn);
    let out = db(&root, &dsn, &["rollback"]);
    assert!(!out.status.success());
    assert!(text(&out).contains("cannot be undone"), "{}", text(&out));
    assert_eq!(
        psql(&dsn, "SELECT status FROM purchases"),
        "open",
        "nothing was touched"
    );
    assert!(!catalogue(&dsn).contains("enum status"));
}

/// What `--data dorm` writes by hand is what the schema it writes beside it asks for.
#[test]
fn the_first_migration_of_a_module_makes_the_table_its_schema_describes() {
    let Some(server) = server() else { return };
    let fields = [
        "a:bool",
        "b:i32",
        "c:u32",
        "d:u64:optional",
        "e:string:optional",
    ];
    let fields: Vec<&str> = fields.iter().flat_map(|f| ["--field", f]).collect();
    let table = |name: &str, extra: &[&str], from_schema: bool| {
        let root = project(name, &[&[&["orders"], extra, &fields[..]].concat()]);
        if from_schema {
            let file = root.join("schema/shop.schema");
            let schema = std::fs::read_to_string(&file).expect("the schema");
            let plain = schema.replace("    version Int    @version\n", "");
            std::fs::write(&file, plain).expect("written");
            seiva(&root, &SYNC);
        }
        let dsn = database(&server, &format!("from_schema_{name}"));
        migrate(&root, &dsn);
        catalogue(&dsn)
            .lines()
            .filter(|line| line.contains("orders_records"))
            .collect::<Vec<_>>()
            .join("\n")
    };
    let written = table("by_module", &["--data", "dorm"], false);
    assert_eq!(written.matches("column ").count(), 6, "{written}");
    assert_eq!(written, table("by_schema", &[], true));
}

#[test]
fn a_label_is_added_in_its_place_to_a_table_in_use() {
    let Some(server) = server() else { return };
    let root = project("labels", &[&["orders"]]);
    let dsn = database(&server, "from_schema_labels");
    let with = |labels: &str| {
        format!("enum Status {{ {labels} }}\n model Order {{ id Uuid @id\n status Status }}")
    };
    describe(&root, &with("open paid"));
    seiva(&root, &SYNC);
    migrate(&root, &dsn);
    psql(
        &dsn,
        "INSERT INTO orders VALUES (gen_random_uuid(), 'paid')",
    );
    describe(&root, &with("draft open packed sent paid"));
    seiva(&root, &SYNC);
    migrate(&root, &dsn);
    assert_eq!(
        psql(
            &dsn,
            "SELECT array_to_string(enum_range(NULL::status), ' ')"
        ),
        "draft open packed sent paid"
    );
    describe(&root, &with("open"));
    refused(&root, &SYNC, "loses a label");
}

#[test]
fn migrations_that_race_apply_once_and_a_failure_leaves_nothing() {
    let Some(server) = server() else { return };
    let root = project("together", &[&["orders"]]);
    // Not `public`: the names in the SQL follow the search path of the connection.
    let plain = database(&server, "from_schema_together");
    psql(&plain, "CREATE SCHEMA app");
    let dsn = format!("{plain}?options=-csearch_path%3Dapp");
    describe(&root, FIRST);
    seiva(&root, &SYNC);
    let running: Vec<_> = (0..6)
        .map(|_| {
            command(&root, &["db", "migrate"])
                .env("DATABASE_URL", &dsn)
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .expect("running seiva")
        })
        .collect();
    // The command `sqlx` takes no lock (its library does), so some may stop with an error.
    // What they may not do is apply it twice, or in part.
    let ended: Vec<_> = running
        .into_iter()
        .map(|child| child.wait_with_output().expect("it ends"))
        .collect();
    assert!(
        ended.iter().any(|out| out.status.success()),
        "{}",
        ended.iter().map(text).collect::<String>()
    );
    migrate(&root, &dsn);
    assert_eq!(
        psql(&plain, "SELECT count(*) FROM app._sqlx_migrations"),
        "1"
    );
    assert_eq!(
        psql(&plain, "SELECT to_regclass('app.lines') IS NOT NULL"),
        "t"
    );

    // The next migration has a statement that works and one that a row breaks.
    psql(
        &plain,
        "INSERT INTO app.orders (tenant, code) VALUES ('a', 'x'), ('a', 'y')",
    );
    let stricter = FIRST.replace(
        "@@index([tenant, createdAt])",
        "@@index([tenant, createdAt])\n    @@index([amount])\n    @@check(\"code <> 'y'\")",
    );
    describe(&root, &stricter);
    seiva(&root, &SYNC);
    let out = db(&root, &dsn, &["migrate"]);
    assert!(!out.status.success(), "{}", text(&out));
    assert_eq!(
        psql(
            &plain,
            "SELECT to_regclass('app.orders_amount_idx') IS NULL"
        ),
        "t",
        "all of it or none"
    );
    psql(&plain, "DELETE FROM app.orders WHERE code = 'y'");
    migrate(&root, &dsn);

    // Editing a migration that has run is refused, not ignored.
    let applied = migrations(&root)
        .into_iter()
        .find(|f| f.ends_with(".up.sql"))
        .expect("the first one");
    let file = root.join("migrations").join(applied);
    let edited = std::fs::read_to_string(&file).expect("the sql") + "-- later\n";
    std::fs::write(&file, edited).expect("written");
    let out = db(&root, &dsn, &["migrate"]);
    assert!(!out.status.success());
    assert!(text(&out).contains("modified"), "{}", text(&out));
}

/// A program over the generated structs, on the generated tables.
const PROGRAM: &str = r##"
#[path = "../src/models.rs"]
#[allow(dead_code)]
mod models;
use models::{order, Line, NewLine, NewOrder, Order};
use seiva::orm::prelude::*;

#[tokio::main]
async fn main() -> Result<()> {
    let pool = sqlx::PgPool::connect(&std::env::var("DATABASE_URL").unwrap()).await.unwrap();
    Database::new(pool).install()?;
    with_scope(seiva_core::ports::Scope::tenant("a").unwrap(), async {
        let made = Order::objects().create(NewOrder {
            tenant: "a".into(), r#type: "web".into(), status: Some("paid".into()),
            total: Some(5.into()), self_: Some(1.5), deleted_at: None,
        }).await?;
        let plain = |ty: &str, status: Option<&str>| NewOrder {
            tenant: "a".into(), r#type: ty.into(), status: status.map(Into::into),
            total: None, self_: None, deleted_at: None,
        };
        let two = Order::objects().bulk_create(vec![plain("x", None), plain("y", Some("paid"))]);
        let said: Vec<_> = two.await?.into_iter().map(|o| (o.status, o.version)).collect();
        assert_eq!(said, [("open".to_owned(), 1), ("paid".to_owned(), 1)]);
        let id = seiva::orm::types::Uuid::from_u128(7);
        Line::objects().create(NewLine { id, order: ForeignKey::from_id(Value::I64(made.id)), sku: "cup".into() }).await?;
        let found = Order::objects().filter(order::r#type.eq("web")).all().await?;
        assert_eq!((found.len(), found[0].status.as_str(), found[0].self_), (1, "paid", Some(1.5)));
        let lines = Line::objects().all().all().await?;
        assert_eq!(lines[0].sku, "cup");
        Ok(())
    }).await
}
"##;

const EVERYTHING: &str = r#"
  enum Status { open paid }
  model Order {
    id        Int       @id @default(autoincrement())
    tenant    String    @db.VarChar(20)
    type      String    @index
    status    Status    @default(open)
    total     Decimal   @default(0)
    self      Float?    @map("weight")
    version   Int       @version
    createdAt DateTime  @default(now())
    deletedAt DateTime?
    lines     Line[]
    @@tenantScoped
    @@softDelete
    @@index([tenant, createdAt])
    @@check("total >= 0")
  }
  model Line {
    id    Uuid  @id
    order Order @relation(onDelete: Cascade)
    sku   String
    @@unique([order, sku])
  }
  model Everything {
    a Uuid @default("00000000-0000-0000-0000-000000000001")
    b BigInt
    c Boolean @default(true)
    d Json @default("{}")
    e Bytes?
    f Inet?
    g Cidr?
    h MacAddr?
    i DateTime @updatedAt
    j String @default("it's \ %")
    line Line
    @@id([a, line])
  }"#;

#[test]
fn the_structs_compile_and_fit_the_tables() {
    let root = project("structs", &[&["orders", "--persist"]]);
    let infrastructure = root.join("modules/orders/infrastructure");
    let manifest = infrastructure.join("Cargo.toml");
    let text = std::fs::read_to_string(&manifest).expect("the manifest");
    let with_orm = text.replacen("\"sqlx\"", "\"sqlx\", \"orm\"", 1);
    assert_ne!(with_orm, text, "{text}");
    std::fs::write(
        &manifest,
        format!("{with_orm}\n[dev-dependencies]\ntokio = {{ version = \"1\", features = [\"full\"] }}\n"),
    )
    .expect("written");
    // The model the module came with stays: its row, in `model.rs`, is still in use.
    let schema = std::fs::read_to_string(root.join("schema/shop.schema")).expect("the schema");
    let sample = &schema[schema.find("model OrdersRecord").expect("the sample")..];
    let sample = &sample[..sample.find("\n  }").expect("its end") + 4];
    describe(&root, &format!("{EVERYTHING}\n  {sample}"));
    let said = seiva(&root, &SYNC);
    let models = infrastructure.join("src/models.rs");
    assert!(said.contains("infrastructure/src/models.rs"), "{said}");
    // They have one side: an edit by hand is refused, not lost.
    let written = std::fs::read_to_string(&models).expect("the structs");
    std::fs::write(&models, format!("{written}// mine\n")).expect("written");
    refused(&root, &SYNC, "it was changed by hand");
    seiva(&root, &[&SYNC[..], &["--overwrite-rust"]].concat());
    assert_eq!(
        std::fs::read_to_string(&models).expect("the structs"),
        written
    );
    seiva(&root, &["schema", "check"]);
    let example = infrastructure.join("examples/models.rs");
    std::fs::create_dir_all(example.parent().expect("a folder")).expect("made");
    std::fs::write(&example, PROGRAM).expect("written");
    let target = Path::new(env!("CARGO_TARGET_TMPDIR")).join("from-schema-target");
    let cargo = |args: &[&str], dsn: &str| {
        let out = Command::new(env!("CARGO"))
            .args(args)
            .current_dir(&root)
            .env("CARGO_TARGET_DIR", &target)
            .env("DATABASE_URL", dsn)
            .output()
            .expect("cargo runs");
        let models = std::fs::read_to_string(&models).unwrap_or_default();
        assert!(out.status.success(), "{}\n{models}", self::text(&out));
    };
    let example = ["-p", "orders-infrastructure", "--example", "models"];
    cargo(&[&["build"], &example[..]].concat(), "");
    let Some(server) = server() else { return };
    let dsn = database(&server, "from_schema_structs");
    migrate(&root, &dsn);
    cargo(&[&["run"], &example[..]].concat(), &dsn);
    assert_eq!(
        psql(&dsn, "SELECT total, weight FROM orders WHERE type = 'web'"),
        "5|1.5"
    );
}
