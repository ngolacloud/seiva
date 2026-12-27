//! `seiva upgrade` moves every crate of the workspace, wherever the project keeps it.
//!
//! One crate left behind puts two versions of the framework in the build. 0.8.0 read a list
//! of folders and missed what a project had added under `shared/`.

use std::path::Path;
use std::process::{Command, Output};

const OLD: &str = "[dependencies]\nseiva-core = \"0.6\"\n";

fn write(root: &Path, file: &str, text: &str) {
    let path = root.join(file);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn project(name: &str, workspace: &str, crates: &[&str]) -> std::path::PathBuf {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = std::fs::remove_dir_all(&root);
    write(
        &root,
        "seiva.toml",
        "[project]\nname = \"shop\"\nkind = \"api\"\n\n[data]\nlayer = \"external\"\n\n[server]\nport = 8080\n",
    );
    write(&root, "Cargo.toml", workspace);
    for dir in crates {
        let name = dir.replace('/', "-");
        let manifest = format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\n\n{OLD}");
        write(&root, &format!("{dir}/Cargo.toml"), &manifest);
    }
    root
}

fn upgrade(root: &Path) -> Output {
    let out = Command::new(env!("CARGO_BIN_EXE_seiva"))
        .arg("upgrade")
        .current_dir(root)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    out
}

fn is_old(root: &Path, dir: &str) -> bool {
    std::fs::read_to_string(root.join(dir).join("Cargo.toml"))
        .unwrap()
        .contains("\"0.6\"")
}

#[test]
fn every_member_moves_and_its_sources_with_it() {
    let crates = [
        "apps/shop-api",
        "shared/kernel",
        "shared/platform",
        "libs/money",
        "Tools/seed",
        "plugins/tax",
        "plugins/old",
    ];
    let root = project(
        "upgrade-members",
        "[workspace]\nmembers = [\"apps/shop-api\", \"shared/kernel\", \"shared/platform\", \
         \"./libs/money\", \"Tools/seed\", \"plugins/*\", \"../elsewhere\"]\nexclude = [\"plugins/old\"]\n",
        &crates,
    );
    // Not in `members`: a path dependency inside the project is one for cargo.
    write(
        &root,
        "crates/limits/Cargo.toml",
        &format!("[package]\nname = \"limits\"\nversion = \"0.1.0\"\n\n{OLD}"),
    );
    let api = root.join("apps/shop-api/Cargo.toml");
    let text = std::fs::read_to_string(&api).unwrap();
    std::fs::write(&api, text + "limits = { path = \"../../crates/limits\" }\n").unwrap();
    write(
        &root,
        "shared/platform/src/lib.rs",
        "pub use seiva::sqlx::with_current_tx;\n",
    );

    upgrade(&root);
    let left: Vec<&str> = crates
        .into_iter()
        .chain(["crates/limits"])
        .filter(|dir| is_old(&root, dir))
        .collect();
    assert_eq!(left, ["plugins/old"], "only the excluded crate stays");
    assert_eq!(
        std::fs::read_to_string(root.join("shared/platform/src/lib.rs")).unwrap(),
        "pub use seiva::persistence::sqlx::with_current_tx;\n"
    );

    let again = upgrade(&root);
    let again = String::from_utf8_lossy(&again.stdout).into_owned();
    assert!(again.contains("already up to date"), "{again}");
}

#[test]
fn a_member_it_cannot_resolve_is_named() {
    let root = project(
        "upgrade-pattern",
        "[workspace]\nmembers = [\"libs/**\"]\n",
        &["libs/a/b"],
    );
    let out = upgrade(&root);
    let err = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(err.contains("`libs/**`"), "{err}");
}
