//! Defects found by driving the CLI end to end, each through the real binary: it used
//! to guess at a wrong manifest, generate code that cannot compile, stop half-way, and
//! destroy or show what it should not.

#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn scratch(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("hardening-{name}"));
    if dir.exists() {
        std::fs::remove_dir_all(&dir).expect("clearing the scratch dir");
    }
    std::fs::create_dir_all(&dir).expect("creating the scratch dir");
    dir
}

/// `seiva`, with none of the caller's database or environment settings.
fn command(dir: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_seiva"));
    command.args(args).current_dir(dir);
    for var in [
        "APP_ENV",
        "DATABASE_URL",
        "DELONIX_ORM_DSN",
        "PGHOST",
        "SEIVA_DORM_BIN",
    ] {
        command.env_remove(var);
    }
    command
}

fn run(dir: &Path, args: &[&str]) -> Output {
    command(dir, args).output().expect("running seiva")
}

fn ok(dir: &Path, args: &[&str]) -> String {
    let out = run(dir, args);
    assert!(out.status.success(), "seiva {args:?}: {}", text(&out));
    text(&out)
}

/// Both streams: what the person sees.
fn text(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

fn project(name: &str, data: &str) -> PathBuf {
    let tmp = scratch(name);
    ok(&tmp, &["project", "new", "shop", "--data", data]);
    tmp.join("shop")
}

fn edit(path: &Path, from: &str, to: &str) {
    let text = std::fs::read_to_string(path).expect("reading");
    assert!(text.contains(from), "{from} not in {}", path.display());
    std::fs::write(path, text.replace(from, to)).expect("writing");
}

fn tree(root: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).expect("reading a directory") {
            let path = entry.expect("an entry").path();
            if path.is_dir() {
                stack.push(path.clone());
                out.push((path, Vec::new()));
            } else {
                let body = std::fs::read(&path).expect("reading a file");
                out.push((path, body));
            }
        }
    }
    out.sort();
    out
}

/// A directory of stand-ins for the database tools: each prints its arguments and the
/// database it was handed in the environment.
fn tools(root: &Path) -> String {
    let bin = root.join("fake-bin");
    std::fs::create_dir_all(&bin).expect("fake-bin");
    for tool in ["sqlx", "sea-orm-cli", "dorm"] {
        let path = bin.join(tool);
        std::fs::write(
            &path,
            "#!/bin/sh\necho \"RAN $*\"\n[ \"$DATABASE_URL$DELONIX_ORM_DSN\" = \"$EXPECTED\" ] && echo HANDED\nexit 0\n",
        )
        .expect("a tool");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    }
    format!(
        "{}:{}",
        bin.display(),
        std::env::var("PATH").unwrap_or_default()
    )
}

#[test]
fn a_wrong_manifest_value_is_refused_and_never_rewritten() {
    for (i, (from, to)) in [
        ("layer = \"sqlx\"", "layer = \"sqlxx\""),
        ("kind = \"api\"", "kind = \"wroker\""),
        ("port = 8080", "port = 99999"),
        ("[project]", "[[["),
    ]
    .into_iter()
    .enumerate()
    {
        let root = project(&format!("manifest-{i}"), "sqlx");
        edit(&root.join("seiva.toml"), from, to);
        let before = tree(&root);
        let out = run(&root, &["module", "new", "orders"]);
        assert_eq!(out.status.code(), Some(64), "{to}: {}", text(&out));
        assert_eq!(tree(&root), before, "{to}: nothing may be written");

        let doctor = run(&root, &["doctor"]);
        assert!(!doctor.status.success());
        let line = text(&doctor);
        let line = line
            .lines()
            .find(|l| l.contains("seiva.toml") && l.contains("FAIL"));
        assert!(
            line.is_some(),
            "{to}: doctor must say so: {}",
            text(&doctor)
        );
    }
}

#[test]
fn a_project_name_cannot_lead_out_of_the_project() {
    let root = project("escape", "sqlx");
    edit(
        &root.join("seiva.toml"),
        "name = \"shop\"",
        "name = \"../../stolen\"",
    );
    let out = run(&root, &["db", "status"]);
    assert_eq!(out.status.code(), Some(64), "{}", text(&out));
    assert!(!root.join("../stolen.schema").exists());
}

#[test]
fn any_valid_spelling_of_the_project_name_works() {
    for (i, spelling) in ["name = \"shop\" # mine", "name=\"shop\"", "name = 'shop'"]
        .into_iter()
        .enumerate()
    {
        let root = project(&format!("spelling-{i}"), "sqlx");
        edit(&root.join("seiva.toml"), "name = \"shop\"", spelling);
        ok(&root, &["module", "new", "orders"]);
        ok(&root, &["ext", "add", "console-admin"]);
    }
}

#[test]
fn lint_outside_a_project_is_not_a_pass() {
    let dir = Path::new("/");
    let out = run(dir, &["lint"]);
    assert!(!out.status.success(), "{}", text(&out));
}

#[test]
fn a_command_finds_its_project_from_any_directory_of_it() {
    let root = project("subdir", "sqlx");
    ok(&root, &["module", "new", "orders"]);
    let inside = root.join("modules/orders/domain/src");
    let lint = ok(&inside, &["lint"]);
    assert!(lint.contains("1 module(s)"), "{lint}");
    ok(&inside, &["module", "new", "notes"]);
    assert!(root.join("modules/notes").is_dir());
    assert!(!inside.join("modules").exists());
}

#[test]
fn a_name_that_cannot_compile_is_refused_before_writing() {
    let root = project("reserved", "sqlx");
    ok(&root, &["module", "new", "orders"]);
    let before = tree(&root);
    for args in [
        &["module", "new", "result"][..],
        &["module", "new", "self"],
        &["module", "new", "tokio", "--shape", "lite"],
        &["generate", "operation", "orders", "type"],
    ] {
        let out = run(&root, args);
        assert!(!out.status.success(), "{args:?}: {}", text(&out));
        assert!(text(&out).contains("cannot be used"), "{}", text(&out));
    }
    assert_eq!(tree(&root), before);
}

#[test]
fn a_project_that_cannot_take_a_change_is_left_as_it_was() {
    // Each anchor is needed later than the last: the first edits used to stay behind.
    for (i, (file, anchor)) in [
        ("Cargo.toml", "# seiva:module-members"),
        ("apps/shop-api/Cargo.toml", "# seiva:module-deps"),
        ("apps/shop-api/src/main.rs", "// seiva:module-merges"),
    ]
    .into_iter()
    .enumerate()
    {
        let root = project(&format!("atomic-{i}"), "sqlx");
        edit(&root.join(file), anchor, "# gone");
        let before = tree(&root);
        let out = run(&root, &["module", "new", "orders"]);
        assert!(!out.status.success());
        assert_eq!(tree(&root), before, "{file}: half a module was left");
    }

    let root = project("atomic-service", "sqlx");
    ok(&root, &["module", "new", "orders"]);
    edit(&root.join("Cargo.toml"), "# seiva:module-members", "# gone");
    let before = tree(&root);
    assert!(!run(&root, &["service", "add", "orders"]).status.success());
    assert_eq!(tree(&root), before, "half a service was left");
}

#[test]
fn lint_reports_a_module_nothing_serves() {
    let root = project("orphan", "sqlx");
    let manifest = std::fs::read(root.join("seiva.toml")).expect("seiva.toml");
    ok(&root, &["module", "new", "orders"]);
    std::fs::write(root.join("seiva.toml"), manifest).expect("restoring");
    let out = run(&root, &["lint"]);
    assert!(!out.status.success());
    assert!(text(&out).contains("unregistered-module"), "{}", text(&out));
}

fn git(root: &Path, args: &[&str]) {
    let out = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args(["-c", "commit.gpgsign=false"])
        .args(args)
        .current_dir(root)
        .output()
        .expect("git");
    assert!(out.status.success(), "git {args:?}: {}", text(&out));
}

#[test]
fn service_remove_keeps_work_that_only_exists_there() {
    let root = project("remove", "sqlx");
    git(&root, &["init", "-q"]);
    ok(&root, &["module", "new", "orders"]);
    ok(&root, &["service", "add", "orders"]);
    let main = root.join("apps/orders-service/src/main.rs");
    let mut source = std::fs::read_to_string(&main).expect("main.rs");
    source.push_str("// my work\n");
    std::fs::write(&main, source).expect("writing");

    let before = tree(&root);
    let out = run(&root, &["service", "remove", "orders"]);
    assert_eq!(out.status.code(), Some(64), "{}", text(&out));
    assert!(text(&out).contains("--allow-dirty"), "{}", text(&out));
    let dry = ok(&root, &["service", "remove", "orders", "--dry-run"]);
    assert!(
        dry.contains("remove  apps/orders-service/src/main.rs"),
        "{dry}"
    );
    assert!(dry.contains("--allow-dirty"), "{dry}");
    assert_eq!(tree(&root), before, "neither may touch anything");

    // Committed, git can bring it back: no question to ask.
    git(&root, &["add", "-A"]);
    git(&root, &["commit", "-qm", "x"]);
    ok(&root, &["service", "remove", "orders"]);
    assert!(!root.join("apps/orders-service").exists());
}

#[test]
fn service_remove_allow_dirty_and_an_untouched_service_go_without_git() {
    let root = project("remove-dirty", "sqlx");
    ok(&root, &["module", "new", "orders"]);
    ok(&root, &["service", "add", "orders"]);
    std::fs::write(root.join("apps/orders-service/notes.txt"), "mine").expect("writing");
    assert!(!run(&root, &["service", "remove", "orders"])
        .status
        .success());
    ok(&root, &["service", "remove", "orders", "--allow-dirty"]);

    ok(&root, &["service", "add", "orders"]);
    ok(&root, &["service", "remove", "orders"]);
    assert!(!root.join("apps/orders-service").exists());
}

#[test]
fn db_reset_refuses_production_however_it_is_spelt_and_wherever_it_is_set() {
    let root = project("reset-env", "sqlx");
    let path = tools(&root);
    let reset = |env: Option<&str>| {
        let mut command = command(&root, &["db", "reset", "--yes"]);
        command
            .env("PATH", &path)
            .env("DATABASE_URL", "postgres://localhost/shop");
        if let Some(env) = env {
            command.env("APP_ENV", env);
        }
        command.output().expect("seiva")
    };
    assert!(text(&reset(None)).contains("RAN database reset"));
    assert!(text(&reset(Some("dev"))).contains("RAN database reset"));
    for env in ["production", "prod", "live"] {
        let out = reset(Some(env));
        assert_eq!(out.status.code(), Some(64), "{env}");
        assert!(!text(&out).contains("RAN"), "{env}: {}", text(&out));
    }
    std::fs::write(root.join(".env"), "APP_ENV=production\n").expect(".env");
    let out = reset(None);
    assert!(!text(&out).contains("RAN"), "{}", text(&out));
}

#[test]
fn db_reset_asks_for_the_name_of_a_database_on_another_machine() {
    for (layer, var) in [
        ("sqlx", "DATABASE_URL"),
        ("seaorm", "DATABASE_URL"),
        ("dorm", "DATABASE_URL"),
        ("dorm", "DELONIX_ORM_DSN"),
    ] {
        let root = project(&format!("reset-{layer}-{var}"), layer);
        let path = tools(&root);
        std::fs::create_dir_all(root.join("data")).expect("data");
        std::fs::write(root.join("data/dorm.schema"), "").expect("dorm.schema");
        let reset = |extra: &[&str]| {
            let args = [&["db", "reset", "--yes"], extra].concat();
            command(&root, &args)
                .env("PATH", &path)
                .env(var, "postgres://app:S3cret@db.example:5432/shop")
                .output()
                .expect("seiva")
        };
        let out = reset(&[]);
        assert_eq!(out.status.code(), Some(64), "{layer}: {}", text(&out));
        assert!(!text(&out).contains("RAN"), "{layer}: {}", text(&out));
        assert!(text(&out).contains("db.example:5432/shop"));
        assert!(!text(&out).contains("S3cret"), "{}", text(&out));

        let named = text(&reset(&["--confirm-target", "db.example:5432/shop"]));
        assert!(named.contains("RAN"), "{layer}: {named}");
        assert!(!named.contains("S3cret"), "{named}");
    }
}

#[test]
fn a_database_password_is_handed_over_and_never_shown() {
    let dsn = "postgres://app:S3cret@db.example/x";
    for (layer, args) in [
        ("seaorm", &["db", "pull", "--dsn", dsn][..]),
        ("dorm", &["db", "pull", "--dsn", dsn]),
        ("dorm", &["db", "studio", "--dsn", dsn]),
    ] {
        let root = project(&format!("secret-{layer}-{}", args[1]), layer);
        let path = tools(&root);
        // The published DORM, which `seiva db` still drives where it was set up.
        std::fs::create_dir_all(root.join("data")).expect("data");
        std::fs::write(root.join("data/dorm.schema"), "").expect("dorm.schema");
        for verbose in [false, true] {
            let mut args = args.to_vec();
            if verbose {
                args.insert(0, "-v");
            }
            let out = command(&root, &args)
                .env("PATH", &path)
                .env("EXPECTED", dsn)
                .output()
                .expect("seiva");
            let shown = text(&out);
            assert!(shown.contains("RAN"), "{args:?}: {shown}");
            assert!(shown.contains("HANDED"), "the tool needs it: {shown}");
            // The stand-in prints its arguments, so this covers `ps` as well.
            assert!(!shown.contains("S3cret"), "{args:?}: {shown}");
        }
    }
}
