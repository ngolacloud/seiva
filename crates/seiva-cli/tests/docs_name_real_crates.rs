//! CI gate: the reference pages name crates that actually exist.
//!
//! The umbrella crate was renamed `delonix-seiva` → `seiva` (commit `fbad8d5`),
//! and the old name survived in the pages a newcomer reads first. That is worse
//! than a dead link: `delonix-seiva` is **still on crates.io at 0.1.0**, a single
//! pre-rename version, so following the reference table gave a framework four
//! minor versions behind — and it compiled, so nothing announced the mistake.
//!
//! This reads the crate table in `docs/reference/crates/index.md` (and its
//! Portuguese sibling) and asserts every crate it names is a real directory under
//! `crates/` or `adapters/` with that `name` in its manifest.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Every crate name declared by a manifest under `crates/` or `adapters/` (ADR 0062).
fn workspace_crate_names() -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    let entries = ["crates", "adapters"]
        .into_iter()
        .flat_map(|dir| std::fs::read_dir(repo_root().join(dir)).expect("read a crate folder"));
    for entry in entries {
        let manifest = entry.expect("dir entry").path().join("Cargo.toml");
        let Ok(text) = std::fs::read_to_string(&manifest) else {
            continue;
        };
        // The first `name = "..."` after `[package]`, so a `[[bin]]` name below it
        // (seiva-cli ships a `seiva` binary) cannot be mistaken for the crate's.
        if let Some(pkg) = text.split("[package]").nth(1) {
            if let Some(line) = pkg.lines().find(|l| l.trim_start().starts_with("name")) {
                if let Some(name) = line.split('"').nth(1) {
                    names.insert(name.to_owned());
                }
            }
        }
    }
    names
}

/// The crate names a reference table's rows name in their first cell.
fn table_crate_names(page: &Path) -> BTreeSet<String> {
    let text = std::fs::read_to_string(page).expect("read reference page");
    text.lines()
        .filter_map(|line| {
            let cell = line.strip_prefix("| `")?;
            let name = cell.split('`').next()?;
            (name.starts_with("seiva") || name.starts_with("cargo-seiva") || name.contains('-'))
                .then(|| name.to_owned())
        })
        .collect()
}

#[test]
fn the_reference_tables_name_crates_that_exist() {
    let real = workspace_crate_names();
    assert!(
        real.len() >= 7,
        "expected to read the workspace's crate manifests, found {}: {:?}",
        real.len(),
        real
    );

    let mut problems = Vec::new();
    for page in [
        "docs/reference/crates/index.md",
        "docs/reference/crates/index.pt.md",
    ] {
        let named = table_crate_names(&repo_root().join(page));
        assert!(
            named.len() >= 10,
            "expected to read the crate table in {page}, found {} row(s): {named:?}",
            named.len()
        );
        for name in &named {
            // A capability folded into the framework is a module of it (ADR 0061).
            if let Some(module) = name.strip_prefix("seiva::") {
                let module = module.replace("::", "/");
                let src = repo_root().join("crates/seiva/src");
                if !src.join(format!("{module}.rs")).is_file()
                    && !src.join(&module).join("mod.rs").is_file()
                {
                    problems.push(format!("{page}: `{name}` is not a module of `seiva`."));
                }
                continue;
            }
            // `seiva_persistence::seaorm` is a module of an unpublished crate (ADR 0062).
            let krate = name.split("::").next().unwrap_or(name).replace('_', "-");
            if !real.contains(&krate) {
                problems.push(format!(
                    "{page}: names `{name}`, which is not a crate in this workspace. \
                     A renamed crate whose old name is still published (as `delonix-seiva` \
                     is, at 0.1.0) sends a reader to the wrong framework silently."
                ));
            }
        }
    }

    assert!(
        problems.is_empty(),
        "the reference pages name {} crate(s) that do not exist:\n{}",
        problems.len(),
        problems.join("\n")
    );
}
