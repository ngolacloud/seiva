//! ADR 0061: `seiva upgrade` takes a project from before 0.6 to `seiva` and `seiva-core`,
//! through the real binary.
//!
//! `fixtures/before-0.6` is what the 0.5.1 CLI wrote (`project new shop`, a layered module,
//! a lite one and a service), less what is not a manifest or a source. This checks that
//! nothing of it still names a former crate, that a second run changes nothing, and that
//! the result passes `seiva lint` and compiles with its tests.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn framework_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap()
}

/// Copies a directory. A fixture's `Cargo.toml.old` becomes `Cargo.toml`: under its own
/// name cargo would take it for a package of this repository.
fn copy(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap().flatten() {
        let name = entry.file_name().into_string().unwrap();
        let target = to.join(name.trim_end_matches(".old"));
        if entry.path().is_dir() {
            copy(&entry.path(), &target);
        } else {
            let text = std::fs::read_to_string(entry.path()).unwrap();
            let root = framework_root().to_string_lossy().replace('\\', "/");
            std::fs::write(target, text.replace("@FRAMEWORK@", &root)).unwrap();
        }
    }
}

/// Every file of the project with its text, `target` and the lock left out.
fn files(dir: &Path) -> Vec<(PathBuf, String)> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() {
            if !path.ends_with("target") {
                out.extend(files(&path));
            }
        } else if !path.ends_with("Cargo.lock") {
            out.push((path.clone(), std::fs::read_to_string(&path).unwrap()));
        }
    }
    out.sort();
    out
}

fn succeeds(command: &mut Command) -> Output {
    let out = command.output().unwrap();
    assert!(
        out.status.success(),
        "{command:?} failed:\n{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    out
}

fn seiva(dir: &Path, args: &[&str]) -> Output {
    succeeds(
        Command::new(env!("CARGO_BIN_EXE_seiva"))
            .args(args)
            .current_dir(dir)
            .env("SEIVA_FRAMEWORK_DIR", framework_root()),
    )
}

#[test]
fn a_project_of_0_5_1_builds_after_the_upgrade() {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("upgrade-before-0.6");
    let _ = std::fs::remove_dir_all(&root);
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/before-0.6");
    copy(&fixture, &root);
    let before = files(&root);
    let names_a_former_crate = |text: &str, sign: &str| {
        text.lines()
            .filter(|line| !line.trim_start().starts_with(sign))
            .any(|line| {
                line.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-'))
                    .any(|word| {
                        let name = word.replace('_', "-");
                        seiva_cli::scaffold::former(&name).is_some()
                    })
            })
    };
    let manifest = |path: &Path| path.ends_with("Cargo.toml");
    let named = |all: &[(PathBuf, String)]| -> Vec<PathBuf> {
        all.iter()
            .filter(|(path, text)| match path.extension() {
                Some(e) if e == "rs" => names_a_former_crate(text, "//"),
                _ => manifest(path) && names_a_former_crate(text, "#"),
            })
            .map(|(path, _)| path.clone())
            .collect()
    };
    assert!(named(&before).len() > 15, "the fixture is an old project");

    seiva(&root, &["upgrade", "--dry-run"]);
    assert_eq!(files(&root), before, "--dry-run writes nothing");

    seiva(&root, &["upgrade"]);
    let after = files(&root);
    assert_eq!(named(&after), Vec::<PathBuf>::new());

    let again = seiva(&root, &["upgrade"]);
    let again = String::from_utf8_lossy(&again.stdout).into_owned();
    assert!(again.contains("already up to date"), "{again}");
    assert_eq!(files(&root), after);

    seiva(&root, &["lint"]);
    succeeds(
        Command::new(env!("CARGO"))
            .args(["fmt", "--all", "--check"])
            .current_dir(&root),
    );
    let shared = Path::new(env!("CARGO_TARGET_TMPDIR")).join("upgrade-target");
    succeeds(
        Command::new(env!("CARGO"))
            .args(["test", "--quiet"])
            .current_dir(&root)
            .env("CARGO_TARGET_DIR", shared),
    );
}
