//! CI gate for ADR 0056 D3: the two publication rules.
//!
//! > *Two publication rules, both gateable: a published crate may not depend on a
//! > path that is `publish = false`, and may not depend on a git revision.
//! > `seiva-data-dorm` broke neither and was still marked unpublishable by hand —
//! > which is exactly why the rule has to be a gate and not a habit.*
//!
//! A habit marks the wrong crates and misses the right ones. `cargo publish`
//! catches both of these at the registry, but only once somebody tries, which is
//! months after the dependency was added and usually on release day.

use std::path::{Path, PathBuf};

use seiva_cli::lint::{check_publication_rules, scan_crate_publication, CratePublication};

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Every crate an application can depend on at compile time. `apps/` and
/// `examples/` are deliberately out: ADR 0056 D3 says a binary, a fixture and an
/// example are **not** crates, and keeping them out of `crates/` is the accident
/// this ADR corrects.
const CRATE_ROOTS: &[&str] = &["crates", "adapters"];

#[test]
fn no_published_crate_depends_on_something_unpublishable() {
    let crates = scan_crate_publication(&workspace_root(), CRATE_ROOTS).expect("scan crates/");

    // A silently-empty scan — a renamed directory, a path typo — would make this
    // gate vacuously pass, so the absurd result is refused first.
    assert!(
        crates.len() >= 9,
        "expected to discover the workspace's crates, found {}: {:?}",
        crates.len(),
        crates.iter().map(|c| &c.name).collect::<Vec<_>>()
    );
    assert!(
        crates.iter().any(|c| c.unpublishable),
        "expected at least one `publish = false` crate; if none is found the \
         unpublishable-path half of this gate is measuring nothing"
    );
    assert!(
        crates.iter().any(|c| !c.git_deps.is_empty()),
        "expected at least one git dependency somewhere in crates/; if none is \
         found the git half of this gate is measuring nothing"
    );

    let violations = check_publication_rules(&crates);
    assert!(
        violations.is_empty(),
        "ADR 0056 D3 publication-rule violations — each of these is a crate that \
         `cargo publish` will refuse, discovered now instead of on release day:\n{violations:#?}"
    );
}

/// The gate's own fixture: a hand-built workspace carrying exactly the two
/// violations the rules name, plus the two shapes that must **not** be flagged.
///
/// Without this, the test above proves only that today's tree is clean — which a
/// gate that always returns an empty list also proves.
#[test]
fn the_gate_detects_each_violation_and_flags_neither_innocent_shape() {
    let manifest = |name: &str, body: &str| {
        CratePublication::from_manifest(
            &format!("crates/{name}/Cargo.toml"),
            &format!("[package]\nname = \"{name}\"\n{body}"),
        )
        .expect("a manifest")
    };

    let crates = vec![
        // Innocent: unpublishable itself, so it may depend on anything.
        manifest(
            "tool",
            "publish = false\n\n[dependencies]\nhelper = { path = \"../helper\" }\n\
             far = { git = \"https://example.invalid/far\", rev = \"abc\" }\n",
        ),
        // Innocent: a published crate whose *dev*-dependency is unpublishable.
        // `cargo publish` does not care, so flagging it would be a false positive
        // — and a gate that cries wolf is a gate someone switches off.
        manifest(
            "innocent",
            "\n[dependencies]\ncore = { path = \"../core\" }\n\n\
             [dev-dependencies]\nhelper = { path = \"../helper\" }\n",
        ),
        // Guilty: published, depends on a `publish = false` path.
        manifest(
            "leaky",
            "\n[dependencies]\nhelper = { path = \"../helper\" }\n",
        ),
        // Guilty: published, depends on a git revision.
        manifest(
            "pinned",
            "\n[dependencies]\nfar = { git = \"https://example.invalid/far\", rev = \"abc\" }\n",
        ),
        manifest("helper", "publish = false\n"),
        manifest("core", "\n"),
    ];

    let violations = check_publication_rules(&crates);
    let offenders: Vec<&str> = violations.iter().map(|v| v.module.as_str()).collect();

    assert!(
        offenders.contains(&"leaky"),
        "a published crate depending on a `publish = false` path must be caught: {violations:#?}"
    );
    assert!(
        offenders.contains(&"pinned"),
        "a published crate depending on a git revision must be caught: {violations:#?}"
    );
    assert!(
        !offenders.contains(&"tool"),
        "an unpublishable crate may depend on anything: {violations:#?}"
    );
    assert!(
        !offenders.contains(&"innocent"),
        "a dev-dependency is not part of what an application compiles against, and \
         `cargo publish` does not require it to be published. Measured: including \
         dev-dependencies makes the real tree report seven violations, every one of \
         them a test fixture under examples/: {violations:#?}"
    );
    assert_eq!(
        violations.len(),
        2,
        "exactly the two guilty crates, and nothing else: {violations:#?}"
    );
}

/// A path that resolves to no crate is **reported**, not skipped.
///
/// A gate that silently ignores what it cannot resolve stops working the first
/// time someone reorganises a directory, and nobody finds out.
#[test]
fn an_unresolvable_path_dependency_is_reported_rather_than_ignored() {
    let subject = CratePublication::from_manifest(
        "crates/orphan/Cargo.toml",
        "[package]\nname = \"orphan\"\n\n[dependencies]\nghost = { path = \"../ghost\" }\n",
    )
    .expect("a manifest");

    let violations = check_publication_rules(&[subject]);

    assert_eq!(violations.len(), 1);
    assert_eq!(violations[0].rule, "publication-unresolved-path");
    assert!(
        violations[0].message.contains("matches no crate"),
        "{:?}",
        violations[0]
    );
}

/// `publish = false` is read from the `[package]` table and nowhere else.
///
/// Measured while writing this gate: a naive `grep 'publish = false'` over
/// `crates/*/Cargo.toml` reported eight crates, two of which merely **mention**
/// the phrase in a comment. The gate parses TOML for exactly that reason.
#[test]
fn the_phrase_in_a_comment_is_not_a_publish_key() {
    let commented = CratePublication::from_manifest(
        "crates/documented/Cargo.toml",
        "# The sibling app is `publish = false` and excluded from this workspace.\n\
         [package]\nname = \"documented\"\n",
    )
    .expect("a manifest");

    assert!(
        !commented.unpublishable,
        "a prose mention of `publish = false` is documentation, not a key"
    );
}
