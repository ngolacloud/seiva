//! CI gate: the canonical `examples/**` modules obey the Clean-Architecture layer
//! dependency rule (ADR 0003), enforced here so a regression fails `cargo test`.
//!
//! The layer rule (`seiva::lint`) was a fitness function only ever run by
//! `seiva lint` over a project's `modules/` — never over the reference modules in
//! `examples/`, where every scaffolded module is copied from. So a forbidden
//! inter-layer edge added to an example (a `facade` reaching into `infrastructure`,
//! a `domain` pulling a DORM crate) passed CI green (SG2/SB-1). This test closes
//! that: it scans `examples/**` with the SAME rule and fails on any violation.

use std::path::Path;

use seiva_cli::lint::{
    check_data_layer_neutrality, check_layers, check_scope_policy, scan_module_layers,
    scan_scope_sources,
};

#[test]
fn examples_obey_the_layer_dependency_rule() {
    let examples = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples");

    // Top-level modules (accounts, notes, polls, …) plus the `shop/` grouping,
    // whose modules (catalog, orders, …) sit one level down.
    let mut modules = scan_module_layers(&examples).expect("scan examples/");
    modules.extend(scan_module_layers(&examples.join("shop")).expect("scan examples/shop/"));

    // Guard against a silently-empty scan (a moved directory, a path typo) that
    // would make this gate vacuously pass.
    assert!(
        modules.len() >= 3,
        "expected to discover the canonical example modules, found {}: {:?}",
        modules.len(),
        modules.iter().map(|m| &m.module).collect::<Vec<_>>()
    );

    let violations = check_layers(&modules);
    assert!(
        violations.is_empty(),
        "layer-rule violations in examples/ (a forbidden inter-layer dependency):\n{violations:#?}"
    );

    // Data-layer neutrality (ADR 0030): no `application`/`domain` of a reference
    // module may name an ORM or adapter crate. Proves the gate does not
    // false-positive on the canonical modules it is meant to protect.
    let neutrality = check_data_layer_neutrality(&modules);
    assert!(
        neutrality.is_empty(),
        "data-layer-neutrality violations in examples/ (an ORM/adapter named by a pure layer):\n{neutrality:#?}"
    );
}

/// `DATA_MODULES` is a list, and a list goes stale: a data module added to `seiva` and
/// not to it would be open to every `interface`. So each public module of `seiva` is
/// placed here by hand, and a new one fails until it is.
#[test]
fn seiva_modules_are_classified() {
    const NOT_DATA: [&str; 36] = [
        "admin",
        "agent",
        "ai_gateway",
        "auth",
        "client",
        "config",
        "console_admin",
        "contract",
        "egress",
        "events",
        "grpc",
        "http",
        "identity",
        "jobs",
        "kms",
        "llm",
        "mail",
        "mcp_server",
        "messaging",
        "mfa",
        "notifications",
        "oauth",
        "observability",
        "openapi",
        "ports",
        "rag",
        "ratelimit",
        "realtime",
        "resilience",
        "scim",
        "seed",
        "server",
        "storage",
        "webhooks",
        "wire",
        "worker",
    ];
    let lib = Path::new(env!("CARGO_MANIFEST_DIR")).join("../seiva/src/lib.rs");
    let text = std::fs::read_to_string(lib).expect("read crates/seiva/src/lib.rs");
    let modules: Vec<&str> = text
        .lines()
        .filter_map(|line| line.strip_prefix("pub mod "))
        .map(|rest| rest.trim_end_matches([';', '{', ' ']))
        .collect();
    assert!(modules.contains(&"http"), "found only {modules:?}");
    let unplaced: Vec<&&str> = modules
        .iter()
        .filter(|m| !NOT_DATA.contains(m) && !seiva_cli::lint::DATA_MODULES.contains(m))
        .collect();
    assert!(
        unplaced.is_empty(),
        "new modules of `seiva`: {unplaced:?}. Add each to `DATA_MODULES` in \
         crates/seiva-cli/src/lint/mod.rs if only `infrastructure` may name it, or to \
         `NOT_DATA` here (ADR 0061, decision 5)"
    );
}

/// CI gate for the tenant-scope policy (ADR 0029 BOLA): no `application`/`domain`
/// layer of a reference module may pass a literal `Scope::Global` without the
/// audited `seiva:allow-global` opt-out. The tenant-scoped modules (`notes`,
/// `accounts`) name no `Scope::Global` at all; the single-tenant demos (`polls`,
/// `shop/*`) carry a marker, so the scan must come back clean — proving the gate
/// does not false-positive on the canonical modules it protects.
#[test]
fn examples_obey_the_tenant_scope_policy() {
    let examples = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples");

    let mut sources = scan_scope_sources(&examples).expect("scan examples/");
    sources.extend(scan_scope_sources(&examples.join("shop")).expect("scan examples/shop/"));

    // Guard against a silently-empty scan (a moved directory, a path typo) that
    // would make this gate vacuously pass.
    assert!(
        sources.len() >= 3,
        "expected to read the example modules' application/domain sources, found {}",
        sources.len()
    );

    let violations = check_scope_policy(&sources);
    assert!(
        violations.is_empty(),
        "scope-policy violations in examples/ (an unmarked literal `Scope::Global` \
         bypassing tenant isolation):\n{violations:#?}"
    );
}

/// What a module's public contract may never link: an async runtime or a
/// transport. The layer rule above judges a facade's *declared* dependencies; this
/// judges what they *pull in*, the way a real build resolves features (`cargo
/// tree -p`, per package, not the workspace-wide union `cargo metadata` reports).
/// A facade once reached axum and hyper through `seiva-http` (for `Ctx`) and tokio
/// through `seiva`'s unconditional `seiva-worker` (ADR 0003, amended 2026-12-22).
const FACADE_FORBIDDEN: &[&str] = &[
    "tokio",
    "mio",
    "axum",
    "axum-core",
    "hyper",
    "tonic",
    "tower",
];

#[test]
fn example_facades_link_no_runtime_and_no_transport() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let facades = [
        "notes-facade",
        "accounts-facade",
        "polls-facade",
        "shop-orders-facade",
        "shop-catalog-facade",
        "shop-inventory-facade",
        "shop-payments-facade",
        "shop-notifications-facade",
    ];
    for facade in facades {
        let output = std::process::Command::new(env!("CARGO"))
            .current_dir(&root)
            .args(["tree", "--locked", "-q", "-e", "normal", "--prefix", "none"])
            .args(["--format", "{p}", "-p", facade])
            .output()
            .expect("run cargo tree");
        assert!(
            output.status.success(),
            "cargo tree -p {facade} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let tree = String::from_utf8(output.stdout).expect("utf-8 tree");
        let crates: Vec<&str> = tree
            .lines()
            .filter_map(|l| l.split_whitespace().next())
            .collect();
        // A silently-empty tree would pass vacuously: the facade itself is line one.
        assert_eq!(
            crates.first(),
            Some(&facade),
            "unexpected tree for {facade}:\n{tree}"
        );
        let reached: Vec<&&str> = FACADE_FORBIDDEN
            .iter()
            .filter(|forbidden| crates.contains(forbidden))
            .collect();
        assert!(
            reached.is_empty(),
            "`{facade}` links {reached:?}: a facade is the public contract and must pull \
             no async runtime or transport (declare `seiva` with `default-features = false` \
             and take `Ctx`/`Problem`/`Validate` from `seiva-core`)"
        );
    }
}

/// The lite shape (ADR 0058) is held to the same rule, and this gate proves it
/// READ the lite example rather than skipping it: a lite module has no layer
/// crates, so a scan that only knew `<module>/<layer>/Cargo.toml` would leave it
/// out and the rule above would pass over it in silence. So the example must be
/// found, with all five layers, each naming exactly the siblings its role allows,
/// and with no source outside a layer.
#[test]
fn the_lite_example_is_read_layer_by_layer_from_its_source() {
    let examples = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples");
    let modules = scan_module_layers(&examples).expect("scan examples/");
    let lite = modules
        .iter()
        .find(|m| m.module == "bookmarks")
        .expect("the lite example `examples/bookmarks` must be scanned, not skipped");
    let siblings = |layer: &str| -> Vec<&str> {
        lite.layers[layer]
            .iter()
            .filter_map(|dep| dep.strip_prefix("bookmarks-"))
            .collect()
    };
    assert_eq!(siblings("facade"), Vec::<&str>::new());
    assert_eq!(siblings("domain"), Vec::<&str>::new());
    assert_eq!(siblings("application"), vec!["domain", "facade"]);
    // The source names what the code USES: the generated adapters implement the
    // domain's repository port and never touch `application` (the layered
    // manifest declares it anyway), so the source scan is the tighter reading.
    assert_eq!(siblings("infrastructure"), vec!["domain"]);
    assert_eq!(siblings("interface"), vec!["application", "facade"]);
    // Crates are read too. Note what is NOT seen: the interface never spells
    // `seiva::http` — `#[seiva::controller]` names it in its expansion — so a
    // source scan sees `seiva` and `seiva-core` there, not the transport. That
    // is the macro blind spot ADR 0058 records.
    assert_eq!(
        lite.layers["interface"],
        vec![
            "bookmarks-application",
            "bookmarks-facade",
            "seiva",
            "seiva-core",
            "seiva::contract",
            "seiva::controller",
            "seiva::openapi",
            "seiva::register_seed",
            "seiva::seed",
            "serde-json",
        ]
    );

    let read = seiva_cli::lint::lite::read_lite_module(&examples.join("bookmarks"))
        .expect("read examples/bookmarks")
        .expect("examples/bookmarks is a lite module");
    let unlayered = seiva_cli::lint::lite::check_lite_unlayered(&read);
    assert!(
        unlayered.is_empty(),
        "source outside the five layers:\n{unlayered:#?}"
    );
}

/// As `seiva` leaves the Rust it writes.
fn rustfmt(source: &str) -> String {
    use std::io::Write as _;
    let mut child = std::process::Command::new("rustfmt")
        .args(["--edition", "2021"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .expect("rustfmt");
    let mut stdin = child.stdin.take().expect("its input");
    stdin.write_all(source.as_bytes()).expect("the source");
    drop(stdin);
    let output = child.wait_with_output().expect("the formatted source");
    assert!(output.status.success());
    String::from_utf8(output.stdout).expect("text")
}

/// `examples/books` is not a project, so `seiva db dev` cannot run in it. Its structs and its
/// migration are still what that command writes from its schema.
#[test]
fn the_orm_example_is_what_its_schema_generates() {
    use seiva_cli::schema::migration::{diff, Snapshot};
    let books = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/books");
    let read = |file: &str| std::fs::read_to_string(books.join(file)).expect(file);
    let schema = seiva_cli::schema::parse(&read("schema/books.schema")).expect("the schema");
    let migration = diff(&Snapshot::default(), &Snapshot::of(&schema), &[]).expect("a migration");
    let marker = seiva_cli::scaffold::migration_marker("books");
    let (up, down) = migration.files();
    let (up, down) = (format!("{marker}{up}"), format!("{marker}{down}"));
    for (file, generated) in [
        (
            "src/infrastructure/models.rs",
            rustfmt(&seiva_cli::schema::rust::models(&schema, "books")),
        ),
        ("migrations/20261226000000_create_books.up.sql", up),
        ("migrations/20261226000000_create_books.down.sql", down),
    ] {
        if std::env::var_os("SEIVA_BLESS").is_some() {
            std::fs::write(books.join(file), &generated).expect(file);
        }
        assert_eq!(read(file), generated, "SEIVA_BLESS=1 rewrites {file}");
    }
}
