//! No two crates of the workspace may write their rustdoc to the same directory.
//!
//! rustdoc names its output after the target, not the package. The library `seiva` and
//! the binary `seiva` of `seiva-cli` both wrote to `target/doc/seiva`, and
//! `cargo doc --workspace` runs them at once: on 2026-12-23 the `docs` job of `main`
//! failed with "No such file or directory" on the library's own pages. Cargo only warns
//! about it (rust-lang/cargo#6313), so the job passed or failed by timing.
//!
//! A binary named like the library of its OWN package is fine: cargo skips it.

use std::collections::BTreeMap;
use std::process::Command;

use serde_json::Value;

/// Output directory → the packages that write to it, where there is more than one.
fn shared_outputs(metadata: &Value) -> BTreeMap<String, Vec<String>> {
    let mut writers: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for package in metadata["packages"].as_array().expect("packages") {
        let name = package["name"].as_str().expect("a package name");
        for target in package["targets"].as_array().expect("targets") {
            // `doc` is already false for tests, examples and benches.
            if target["doc"] != true {
                continue;
            }
            let output = target["name"]
                .as_str()
                .expect("a target name")
                .replace('-', "_");
            let packages = writers.entry(output).or_default();
            if !packages.iter().any(|p| p == name) {
                packages.push(name.to_owned());
            }
        }
    }
    writers.retain(|_, packages| packages.len() > 1);
    writers
}

#[test]
fn every_documentation_directory_has_one_writer() {
    let out = Command::new(env!("CARGO"))
        .args(["metadata", "--no-deps", "--format-version", "1"])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .expect("cargo metadata runs");
    assert!(
        out.status.success(),
        "cargo metadata: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let metadata: Value = serde_json::from_slice(&out.stdout).expect("cargo metadata is JSON");
    let shared = shared_outputs(&metadata);
    assert!(
        shared.is_empty(),
        "these packages write rustdoc to the same `target/doc/<name>`, so `cargo doc \
         --workspace` fails at random; set `doc = false` on the binary and document it in \
         a step of its own (see the `docs` job): {shared:?}"
    );
}

#[test]
fn the_ci_still_documents_the_cli_binary() {
    // `doc = false` takes the binary out of the workspace build, and with it the check of
    // its intra-doc links. A step of its own keeps that check.
    let ci = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.github/workflows/ci.yml"),
    )
    .expect("ci.yml");
    assert!(
        ci.lines().map(str::trim).any(|line| !line.starts_with('#')
            && line.contains("cargo doc")
            && line.contains("-p seiva-cli --bin seiva")),
        "the `docs` job no longer documents the binary `seiva` of seiva-cli"
    );
}
