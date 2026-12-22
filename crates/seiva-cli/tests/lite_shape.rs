//! ADR 0058: `seiva module new <m> --shape lite` — one crate, the five layers as
//! Rust modules — driven through the real binary, end to end on disk.
//!
//! Proved here: the lite module is generated and registered as ONE crate; `seiva
//! lint` reads its layers from the source and refuses a forbidden edge the
//! compiler would accept; `service add` splits it like a layered one; `generate
//! operation` edits its three layer files; and `--data dorm` paves the typed DORM
//! adapter behind the lite crate's own `dorm` feature.
//!
//! Whether the generated crate COMPILES is proved by `seiva`'s
//! `generated_lite_project_compiles_standalone` (a generated project, built
//! against this checkout) and by `examples/bookmarks`, the scaffold's output kept
//! in the workspace — not here, where it would build the framework once more.

use std::path::{Path, PathBuf};
use std::process::Output;

fn scratch(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("lite-shape-{name}"));
    if dir.exists() {
        std::fs::remove_dir_all(&dir).expect("clearing the scratch dir");
    }
    std::fs::create_dir_all(&dir).expect("creating the scratch dir");
    dir
}

fn run(dir: &Path, args: &[&str]) -> Output {
    std::process::Command::new(env!("CARGO_BIN_EXE_seiva"))
        .args(args)
        .current_dir(dir)
        .output()
        .expect("running seiva")
}

fn seiva(dir: &Path, args: &[&str]) -> Output {
    let out = run(dir, args);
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

fn text(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

fn read(path: PathBuf) -> String {
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("reading {}: {e}", path.display()))
}

/// A fresh project with one lite module, `notes`.
fn project_with_lite_notes(name: &str) -> PathBuf {
    let tmp = scratch(name);
    seiva(&tmp, &["project", "new", "shop", "--data", "sqlx"]);
    let root = tmp.join("shop");
    seiva(&root, &["module", "new", "notes", "--shape", "lite"]);
    root
}

#[test]
fn a_lite_module_is_generated_and_wired_as_one_crate() {
    let root = project_with_lite_notes("wired");
    let module = root.join("modules/notes");
    for file in [
        "Cargo.toml",
        "module.toml",
        "src/lib.rs",
        "src/facade.rs",
        "src/domain.rs",
        "src/application.rs",
        "src/infrastructure.rs",
        "src/interface.rs",
    ] {
        assert!(module.join(file).is_file(), "missing modules/notes/{file}");
    }
    for layer in [
        "facade",
        "domain",
        "application",
        "infrastructure",
        "interface",
    ] {
        assert!(
            !module.join(layer).exists(),
            "a lite module has no `{layer}` crate"
        );
    }
    assert!(read(module.join("module.toml")).contains("shape = \"lite\""));

    let workspace = read(root.join("Cargo.toml"));
    assert!(workspace.contains("\"modules/notes\","), "{workspace}");
    assert!(!workspace.contains("modules/notes/facade"), "{workspace}");
    let app = read(root.join("apps/shop-api/Cargo.toml"));
    assert!(
        app.contains("notes = { path = \"../../modules/notes\" }"),
        "{app}"
    );
    let main = read(root.join("apps/shop-api/src/main.rs"));
    assert!(main.contains("notes::interface::notes_router("), "{main}");

    // A layered module beside it is unaffected.
    seiva(&root, &["module", "new", "orders"]);
    assert!(root.join("modules/orders/facade/Cargo.toml").is_file());
    let lint = seiva(&root, &["lint"]);
    assert!(
        text(&lint).contains("passed for 2 module(s)"),
        "{}",
        text(&lint)
    );
}

/// The lint is the lite shape's only enforcement, so watch it refuse: the same
/// forbidden edge a layered module's compiler would reject, and a file outside the
/// five layers, each named.
#[test]
fn seiva_lint_refuses_a_forbidden_edge_in_a_lite_module() {
    let root = project_with_lite_notes("lint");
    let domain = root.join("modules/notes/src/domain.rs");
    let original = read(domain.clone());
    std::fs::write(
        &domain,
        format!("{original}\nuse crate::infrastructure::InMemoryRecordRepository;\n"),
    )
    .unwrap();
    std::fs::write(root.join("modules/notes/src/util.rs"), "pub fn x() {}\n").unwrap();

    let out = run(&root, &["lint"]);
    let said = text(&out);
    assert!(!out.status.success(), "the lint must fail:\n{said}");
    assert!(
        said.contains("notes::domain") && said.contains("notes-infrastructure"),
        "{said}"
    );
    assert!(
        said.contains("lite-unlayered-source") && said.contains("util.rs"),
        "{said}"
    );

    std::fs::write(&domain, original).unwrap();
    std::fs::remove_file(root.join("modules/notes/src/util.rs")).unwrap();
    seiva(&root, &["lint"]);
}

#[test]
fn a_lite_module_splits_into_a_service_through_its_one_crate() {
    let root = project_with_lite_notes("split");
    seiva(&root, &["service", "add", "notes"]);
    let cargo = read(root.join("apps/notes-service/Cargo.toml"));
    assert!(
        cargo.contains("notes = { path = \"../../modules/notes\" }"),
        "{cargo}"
    );
    assert!(!cargo.contains("notes-interface"), "{cargo}");
    let main = read(root.join("apps/notes-service/src/main.rs"));
    assert!(main.contains("notes::interface::notes_router("), "{main}");
}

/// `seiva generate operation` edits a lite module's three layer files, and the
/// result still satisfies the layer rule.
#[test]
fn an_operation_is_generated_into_a_lite_modules_layer_files() {
    let root = project_with_lite_notes("operation");
    let out = seiva(&root, &["generate", "operation", "notes", "archive"]);
    for layer in ["facade", "application", "interface"] {
        assert!(
            text(&out).contains(&format!("edit    modules/notes/src/{layer}.rs")),
            "{}",
            text(&out)
        );
    }
    let facade = read(root.join("modules/notes/src/facade.rs"));
    assert!(facade.contains("ArchiveRequest"), "{facade}");
    let interface = read(root.join("modules/notes/src/interface.rs"));
    assert!(interface.contains(".archive(cmd).await"), "{interface}");
    seiva(&root, &["lint"]);

    // Twice is refused, and leaves the files as they were.
    let again = run(&root, &["generate", "operation", "notes", "archive"]);
    assert_eq!(again.status.code(), Some(64), "{}", text(&again));
    assert_eq!(read(root.join("modules/notes/src/facade.rs")), facade);
}

/// `--shape lite --data dorm` paves the typed DORM adapter in the lite crate and
/// says where it is; the lint still passes, since only `infrastructure` names it.
#[test]
fn a_lite_module_can_pave_the_dorm_adapter() {
    let root = project_with_lite_notes("dorm");
    let out = seiva(
        &root,
        &["module", "new", "tags", "--shape", "lite", "--data", "dorm"],
    );
    assert!(
        text(&out).contains("tags::infrastructure::dorm_adapter::DormRecordRepository"),
        "{}",
        text(&out)
    );
    let cargo = read(root.join("modules/tags/Cargo.toml"));
    assert!(cargo.contains("[features]\ndorm = "), "{cargo}");
    let infra = read(root.join("modules/tags/src/infrastructure.rs"));
    assert!(infra.contains("pub mod dorm_adapter"), "{infra}");
    seiva(&root, &["lint"]);
}

/// An unknown shape is refused before anything is written.
#[test]
fn an_unknown_shape_is_refused_before_any_write() {
    let root = project_with_lite_notes("refusals");
    let unknown = run(&root, &["module", "new", "tags", "--shape", "thin"]);
    assert!(!unknown.status.success());
    assert!(!root.join("modules/tags").exists());
}
