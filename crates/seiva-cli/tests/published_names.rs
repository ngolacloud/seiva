//! CI gate for ADR 0061, decision 6: no new crate name reaches crates.io.
//!
//! > *A new capability is a module and a feature. A gate fails when a crate outside
//! > the four is publishable, so a fifth name is a decision in a diff.*
//!
//! A name on crates.io is close to permanent, and cargo publishes by default: a new
//! crate is publishable until somebody writes `publish = false`. On 2026-12-23 that
//! default was about to put sixteen names on the registry that nobody had decided on.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use seiva_cli::lint::CratePublication;

/// The crates Seiva publishes (ADR 0061, decision 1).
const PUBLISHED: [&str; 4] = ["seiva", "seiva-core", "seiva-macros", "seiva-cli"];

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Every package under `dir`, at any depth: the crates outside the workspace count,
/// because `cargo publish --manifest-path` publishes them just as well.
fn packages_under(dir: &Path, found: &mut Vec<CratePublication>) {
    let manifest = dir.join("Cargo.toml");
    if manifest.is_file() {
        let text = std::fs::read_to_string(&manifest).expect("read a manifest");
        if text.contains("[package]") {
            found.push(
                CratePublication::from_manifest(&manifest.display().to_string(), &text)
                    .expect("parse a manifest"),
            );
        }
    }
    for entry in std::fs::read_dir(dir).expect("read a directory").flatten() {
        let path = entry.path();
        let name = entry.file_name();
        if path.is_dir() && name != "target" && name != "src" && name != "tests" {
            packages_under(&path, found);
        }
    }
}

fn publishable() -> BTreeSet<String> {
    let mut found = Vec::new();
    for root in ["crates", "adapters", "apps", "examples"] {
        packages_under(&workspace_root().join(root), &mut found);
    }
    // An empty scan would pass every assertion below.
    assert!(found.len() >= 50, "found only {} packages", found.len());
    found
        .into_iter()
        .filter(|c| !c.unpublishable)
        .map(|c| c.name)
        .collect()
}

/// The names in `publishable` that ADR 0061 does not allow.
fn undecided<'a>(publishable: impl IntoIterator<Item = &'a String>) -> Vec<&'a str> {
    publishable
        .into_iter()
        .map(String::as_str)
        .filter(|name| !PUBLISHED.contains(name))
        .collect()
}

#[test]
fn no_new_name_can_be_published() {
    let publishable = publishable();
    let undecided = undecided(&publishable);
    assert!(
        undecided.is_empty(),
        "ADR 0061 publishes {PUBLISHED:?} and nothing else, and these can be published: \
         {undecided:?}.\nWrite `publish = false` in the crate's manifest. If it is a new \
         capability, it belongs in `seiva` as a module behind a feature."
    );
}

#[test]
fn the_four_can_be_published() {
    let publishable = publishable();
    let refused: Vec<_> = PUBLISHED
        .iter()
        .filter(|name| !publishable.contains(**name))
        .collect();
    assert!(
        refused.is_empty(),
        "ADR 0061 publishes these, and their manifests refuse it: {refused:?}"
    );
}

/// ADR 0062, decision 6: the folder says what is published.
#[test]
fn the_folder_says_what_is_published() {
    let names = |folder: &str| -> BTreeSet<String> {
        let mut found = Vec::new();
        packages_under(&workspace_root().join(folder), &mut found);
        found.into_iter().map(|c| c.name).collect()
    };
    assert_eq!(
        names("crates"),
        PUBLISHED.map(String::from).into(),
        "`crates/` holds the published crates and nothing else; the rest go in `adapters/`"
    );
    let adapters = names("adapters");
    assert!(
        adapters.contains("seiva-persistence"),
        "the scan of `adapters/` found {adapters:?}"
    );
    let published: Vec<_> = adapters.intersection(&publishable()).cloned().collect();
    assert!(
        published.is_empty(),
        "`adapters/` is what crates.io does not have, and these can be published: {published:?}"
    );
}

/// The gate names an offender, and only the offender.
#[test]
fn an_undecided_name_is_named() {
    let names = ["seiva", "seiva-core", "seiva-brand-new"].map(String::from);
    assert_eq!(undecided(&names), ["seiva-brand-new"]);
}
