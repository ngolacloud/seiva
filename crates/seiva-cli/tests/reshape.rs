//! ADR 0058: `seiva module reshape <m> --to lite|layered`, through the real
//! binary, on a generated project.
//!
//! Proved here: a lite module with an operation and a split service goes to five
//! crates and back with its five layer files byte-identical; every consumer (the
//! app, the service) and the workspace follow; the result COMPILES with its tests
//! in both shapes and passes `seiva lint`; a construct the rewrite cannot carry is
//! refused before any write; and uncommitted changes stop it.

use std::path::{Path, PathBuf};
use std::process::Output;

fn scratch(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("reshape-{name}"));
    if dir.exists() {
        std::fs::remove_dir_all(&dir).expect("clearing the scratch dir");
    }
    std::fs::create_dir_all(&dir).expect("creating the scratch dir");
    dir
}

/// This checkout, so a generated project builds against it (`[patch.crates-io]`).
fn framework_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap()
}

fn run(dir: &Path, args: &[&str]) -> Output {
    std::process::Command::new(env!("CARGO_BIN_EXE_seiva"))
        .args(args)
        .current_dir(dir)
        .env("SEIVA_FRAMEWORK_DIR", framework_root())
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

const LAYERS: [&str; 5] = [
    "facade",
    "domain",
    "application",
    "infrastructure",
    "interface",
];

/// A project with a lite `notes` module, an `archive` operation and a split service.
fn lite_project(name: &str) -> PathBuf {
    let tmp = scratch(name);
    seiva(&tmp, &["project", "new", "shop", "--data", "sqlx"]);
    let root = tmp.join("shop");
    seiva(&root, &["module", "new", "notes", "--shape", "lite"]);
    seiva(&root, &["generate", "operation", "notes", "archive"]);
    seiva(&root, &["service", "add", "notes"]);
    root
}

/// `cargo build --tests` of the generated workspace, in the target directory the
/// scaffold's own compile tests share, so the framework builds once.
fn cargo_builds(root: &Path) {
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_owned());
    let status = std::process::Command::new(cargo)
        .args(["build", "--tests", "--workspace"])
        .current_dir(root)
        .env(
            "CARGO_TARGET_DIR",
            std::env::temp_dir().join("seiva-scaffold-fitness-target"),
        )
        .status()
        .expect("running cargo build");
    assert!(
        status.success(),
        "the reshaped project must build with its tests"
    );
}

#[test]
fn a_lite_module_goes_to_five_crates_and_back_and_builds_both_ways() {
    let root = lite_project("round-trip");
    let module = root.join("modules/notes");
    let original: Vec<String> = LAYERS
        .iter()
        .map(|l| read(module.join(format!("src/{l}.rs"))))
        .collect();

    // lite → layered
    seiva(&root, &["module", "reshape", "notes", "--to", "layered"]);
    for layer in LAYERS {
        assert!(
            module.join(layer).join("Cargo.toml").is_file(),
            "no {layer} crate"
        );
        assert!(module.join(layer).join("src/lib.rs").is_file());
    }
    assert!(!module.join("src").exists() && !module.join("Cargo.toml").exists());
    assert!(read(module.join("module.toml")).contains("shape = \"layered\""));
    let workspace = read(root.join("Cargo.toml"));
    assert!(
        workspace.contains("\"modules/notes/interface\","),
        "{workspace}"
    );
    assert!(!workspace.contains("\"modules/notes\","), "{workspace}");
    for app in ["apps/shop-api", "apps/notes-service"] {
        let manifest = read(root.join(app).join("Cargo.toml"));
        assert!(
            manifest.contains("notes-interface = { path = \"../../modules/notes/interface\" }"),
            "{app}: {manifest}"
        );
        assert!(read(root.join(app).join("src/main.rs")).contains("notes_interface::notes_router("));
    }
    // The application crate names its siblings by path, not the whole module.
    let application = read(module.join("application/Cargo.toml"));
    assert!(
        application.contains("notes-domain = { path = \"../domain\" }"),
        "{application}"
    );
    assert!(!application.contains("notes-interface"), "{application}");
    seiva(&root, &["lint"]);
    cargo_builds(&root);

    // layered → lite: the five layer files come back byte for byte.
    seiva(&root, &["module", "reshape", "notes", "--to", "lite"]);
    for (layer, before) in LAYERS.iter().zip(&original) {
        assert_eq!(
            &read(module.join(format!("src/{layer}.rs"))),
            before,
            "src/{layer}.rs changed across the round trip"
        );
    }
    for layer in LAYERS {
        assert!(
            !module.join(layer).exists(),
            "the {layer} crate must be gone"
        );
    }
    assert!(read(root.join("apps/shop-api/Cargo.toml"))
        .contains("notes = { path = \"../../modules/notes\" }"));
    seiva(&root, &["lint"]);
    cargo_builds(&root);
}

/// A module as `module new` writes it becomes lite: its layers ask `seiva` for different
/// features, and the one crate asks for all of them.
#[test]
fn a_freshly_generated_layered_module_becomes_lite() {
    let tmp = scratch("fresh-layered");
    seiva(&tmp, &["project", "new", "shop", "--data", "sqlx"]);
    let root = tmp.join("shop");
    seiva(&root, &["module", "new", "notes"]);
    seiva(&root, &["module", "reshape", "notes", "--to", "lite"]);
    let manifest = read(root.join("modules/notes/Cargo.toml"));
    let seiva_line = manifest
        .lines()
        .find(|l| l.starts_with("seiva = "))
        .unwrap_or_else(|| panic!("no seiva in {manifest}"));
    assert!(seiva_line.contains("\"http\""), "{seiva_line}");
}

/// What the rewrite cannot carry over is refused with its file, and nothing is
/// written; a module already in the shape is refused too.
#[test]
fn what_cannot_be_carried_over_is_refused_before_any_write() {
    let root = lite_project("refusal");
    let interface = root.join("modules/notes/src/interface.rs");
    let original = read(interface.clone());
    std::fs::write(
        &interface,
        format!("{original}\n#[allow(unused_imports)]\nuse crate::{{facade::Notes, application::RecordService}};\n"),
    )
    .unwrap();
    let before = read(root.join("Cargo.toml"));

    let out = run(&root, &["module", "reshape", "notes", "--to", "layered"]);
    assert_eq!(out.status.code(), Some(64), "{}", text(&out));
    assert!(
        text(&out).contains("src/interface.rs") && text(&out).contains("crate::{"),
        "{}",
        text(&out)
    );
    assert!(
        !root.join("modules/notes/facade").exists(),
        "nothing may be written"
    );
    assert_eq!(read(root.join("Cargo.toml")), before);

    std::fs::write(&interface, original).unwrap();
    let same = run(&root, &["module", "reshape", "notes", "--to", "lite"]);
    assert_eq!(same.status.code(), Some(64), "{}", text(&same));
    assert!(text(&same).contains("already lite"), "{}", text(&same));
}

/// In a git repository, uncommitted changes in the files a reshape rewrites stop
/// it (so `git` can always undo one), unless `--allow-dirty`.
#[test]
fn uncommitted_changes_stop_a_reshape_unless_allowed() {
    let root = lite_project("dirty");
    let git = |args: &[&str]| {
        let status = std::process::Command::new("git")
            .args(args)
            .current_dir(&root)
            .output()
            .expect("running git");
        assert!(
            status.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&status.stderr)
        );
    };
    git(&["init", "-q"]);
    git(&["add", "-A"]);
    git(&[
        "-c",
        "user.name=t",
        "-c",
        "user.email=t@example.invalid",
        "commit",
        "-qm",
        "init",
    ]);

    let domain = root.join("modules/notes/src/domain.rs");
    std::fs::write(&domain, format!("{}\n// edited\n", read(domain.clone()))).unwrap();
    let out = run(&root, &["module", "reshape", "notes", "--to", "layered"]);
    assert_eq!(out.status.code(), Some(64), "{}", text(&out));
    assert!(text(&out).contains("uncommitted"), "{}", text(&out));
    assert!(!root.join("modules/notes/domain").exists());

    let dry = seiva(
        &root,
        &["module", "reshape", "notes", "--to", "layered", "--dry-run"],
    );
    assert!(
        text(&dry).contains("write   modules/notes/domain/src/lib.rs"),
        "{}",
        text(&dry)
    );
    assert!(
        !root.join("modules/notes/domain").exists(),
        "a dry run writes nothing"
    );

    seiva(
        &root,
        &[
            "module",
            "reshape",
            "notes",
            "--to",
            "layered",
            "--allow-dirty",
        ],
    );
    assert!(read(root.join("modules/notes/domain/src/lib.rs")).contains("// edited"));
}
