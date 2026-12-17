//! ADR 0056 D2 — **the core stays the nucleus.**
//!
//! > "a crate belongs to `seiva-core` only if its dependency tree reaches no
//! > runtime, no transport and no driver — no `tokio`, `axum`, `hyper`,
//! > `reqwest`, `sqlx` or database client — and it performs no I/O."
//!
//! The ADR said this gate "cannot be written yet: a fitness function over an
//! empty set is a no-op, and would be a worse one than no gate, because it
//! reports green." That objection is answered rather than waited out:
//!
//! - The set does not have to wait for an umbrella crate. A crate declares its
//!   own side of the line with `[package.metadata.seiva] layer = "core"`, so the
//!   nucleus exists as a *statement* before it exists as a directory.
//! - An empty set is itself a **violation**, so the no-op the ADR feared cannot
//!   happen quietly: the gate goes red until somebody declares a core.
//!
//! Membership is declared and not derived for a measured reason. Twenty-one
//! crates in this workspace satisfy the *rule* — among them `seiva-identity`,
//! `seiva-auth`, `seiva-oauth` and `seiva-scim` — while D2's own *taxonomy* puts
//! trust in the satellites and says of the core "Nothing else". The rule and the
//! taxonomy do not pick the same set, and only a maintainer can say where the
//! boundary is; the gate's job is to hold whatever boundary was declared.

use std::path::{Path, PathBuf};

use std::collections::BTreeMap;

use cargo_seiva::{check_core_layer, lock_graph, CrateLayer, CrateLayering, CORE_FORBIDDEN};

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Every workspace member's manifest, read from the root's `members` list.
fn members() -> Vec<CrateLayering> {
    let root = workspace_root();
    let text = std::fs::read_to_string(root.join("Cargo.toml")).expect("the root manifest");
    let value: toml::Value = toml::from_str(&text).expect("the root manifest parses");
    let members = value
        .get("workspace")
        .and_then(|w| w.get("members"))
        .and_then(toml::Value::as_array)
        .expect("the workspace members");

    let mut out = Vec::new();
    for member in members {
        let rel = member.as_str().expect("a member path");
        let manifest = format!("{rel}/Cargo.toml");
        let Ok(body) = std::fs::read_to_string(root.join(&manifest)) else {
            continue;
        };
        out.push(CrateLayering::from_manifest(&manifest, &body).expect("a member manifest parses"));
    }
    out
}

/// The real resolved graph, from the workspace lockfile.
fn resolved() -> BTreeMap<String, Vec<String>> {
    let path = workspace_root().join("Cargo.lock");
    let text = std::fs::read_to_string(&path).expect("the workspace lockfile");
    let graph = lock_graph("Cargo.lock", &text).expect("the lockfile parses");
    // A guard against a lockfile that parsed to nothing: the graph is what makes
    // this gate see past the manifests, so an empty one makes it blind.
    assert!(
        graph.len() >= 100,
        "the resolved graph has {} packages — the lockfile did not parse into \
         anything useful and the gate would only see direct dependencies",
        graph.len()
    );
    graph
}

/// No resolved graph: the fixtures walk what they declare.
fn declared_only() -> BTreeMap<String, Vec<String>> {
    BTreeMap::new()
}

#[test]
fn the_declared_core_reaches_no_runtime_transport_or_driver() {
    let crates = members();

    // A guard against reading nothing: this workspace has dozens of members, so
    // a handful means the members list moved and the gate is vacuous.
    assert!(
        crates.len() >= 30,
        "expected to read the workspace members, read {} — did the layout move? \
         This gate would otherwise pass over nothing",
        crates.len()
    );

    let violations = check_core_layer(&crates, &resolved(), CORE_FORBIDDEN);
    assert!(
        violations.is_empty(),
        "ADR 0056 D2 is broken:\n{}",
        violations
            .iter()
            .map(|v| format!("  [{}] {}", v.rule, v.message))
            .collect::<Vec<_>>()
            .join("\n")
    );
}

#[test]
fn the_core_is_declared_and_is_what_the_adr_describes() {
    let crates = members();
    let mut core: Vec<&str> = crates
        .iter()
        .filter(|c| c.layer == CrateLayer::Core)
        .map(|c| c.name.as_str())
        .collect();
    core.sort_unstable();

    // Named here on purpose. A gate that only checked "whatever is declared" would
    // pass a pull request that quietly *undeclared* a crate to make it green, and
    // that is the likelier failure than a crate growing a `tokio`.
    assert_eq!(
        core,
        vec!["seiva-contract", "seiva-git", "seiva-ports"],
        "the declared core changed. If a crate should join or leave the nucleus \
         that is an ADR 0056 D2 decision, not a manifest edit: change the ADR and \
         this list together."
    );
}

#[test]
fn a_crate_that_reaches_a_runtime_is_caught_and_the_path_is_shown() {
    // The fixture that distinguishes: without it this gate proves only that
    // today's manifests are clean, which a gate that always returns `vec![]`
    // also proves.
    let crates = vec![
        CrateLayering {
            name: "fake-core".into(),
            manifest: "crates/fake-core/Cargo.toml".into(),
            layer: CrateLayer::Core,
            deps: vec!["fake-middle".into()],
        },
        CrateLayering {
            name: "fake-middle".into(),
            manifest: "crates/fake-middle/Cargo.toml".into(),
            layer: CrateLayer::Undeclared,
            deps: vec!["tokio".into()],
        },
    ];
    let violations = check_core_layer(&crates, &declared_only(), CORE_FORBIDDEN);
    assert_eq!(violations.len(), 1, "{violations:?}");
    assert_eq!(violations[0].rule, "core-layer-reaches-the-world");
    assert!(
        violations[0]
            .message
            .contains("fake-core → fake-middle → tokio"),
        "the whole path must be shown, or a maintainer has to find the \
         transitive edge themselves: {}",
        violations[0].message
    );
}

#[test]
fn a_core_crate_may_not_depend_on_a_satellite() {
    // D2's other sentence: "A satellite may depend on the core; the core may
    // depend on no satellite." It holds even when the satellite is itself pure —
    // the direction is the rule, not the purity.
    let crates = vec![
        CrateLayering {
            name: "fake-core".into(),
            manifest: "a".into(),
            layer: CrateLayer::Core,
            deps: vec!["fake-satellite".into()],
        },
        CrateLayering {
            name: "fake-satellite".into(),
            manifest: "b".into(),
            layer: CrateLayer::Satellite,
            deps: vec![],
        },
    ];
    let violations = check_core_layer(&crates, &declared_only(), CORE_FORBIDDEN);
    assert_eq!(violations.len(), 1, "{violations:?}");
    assert_eq!(violations[0].rule, "core-layer-depends-on-a-satellite");

    // And the other direction is fine.
    let reversed = vec![
        CrateLayering {
            name: "fake-core".into(),
            manifest: "a".into(),
            layer: CrateLayer::Core,
            deps: vec![],
        },
        CrateLayering {
            name: "fake-satellite".into(),
            manifest: "b".into(),
            layer: CrateLayer::Satellite,
            deps: vec!["fake-core".into()],
        },
    ];
    assert!(check_core_layer(&reversed, &declared_only(), CORE_FORBIDDEN).is_empty());
}

#[test]
fn an_empty_core_is_a_violation_and_not_a_green_report() {
    // The ADR's own objection, turned into an assertion.
    let crates = vec![CrateLayering {
        name: "anything".into(),
        manifest: "a".into(),
        layer: CrateLayer::Undeclared,
        deps: vec!["tokio".into()],
    }];
    let violations = check_core_layer(&crates, &declared_only(), CORE_FORBIDDEN);
    assert_eq!(violations.len(), 1, "{violations:?}");
    assert_eq!(violations[0].rule, "core-layer-empty");
    assert!(
        check_core_layer(&[], &declared_only(), CORE_FORBIDDEN)
            .iter()
            .any(|v| v.rule == "core-layer-empty"),
        "and the truly empty workspace too"
    );
}

#[test]
fn a_misspelled_layer_is_an_offence_and_not_silently_undeclared() {
    let crates = vec![
        CrateLayering {
            name: "typo".into(),
            manifest: "a".into(),
            layer: CrateLayer::Unknown("layer"),
            deps: vec![],
        },
        CrateLayering {
            name: "real-core".into(),
            manifest: "b".into(),
            layer: CrateLayer::Core,
            deps: vec![],
        },
    ];
    let violations = check_core_layer(&crates, &declared_only(), CORE_FORBIDDEN);
    assert_eq!(violations.len(), 1, "{violations:?}");
    assert_eq!(violations[0].rule, "core-layer-unknown-value");
}

#[test]
fn the_declaration_is_read_from_the_manifest_exactly_as_written() {
    let core = CrateLayering::from_manifest(
        "x/Cargo.toml",
        r#"
[package]
name = "x"
[package.metadata.seiva]
layer = "core"
[dependencies]
serde = "1"
tokio = { version = "1", optional = true }
[dev-dependencies]
axum = "0.7"
"#,
    )
    .expect("parses");
    assert_eq!(core.layer, CrateLayer::Core);
    // An optional dependency counts: "core unless you enable this feature" is
    // not core. A dev-dependency does not: a `#[tokio::test]` links nothing into
    // a product, and counting it would disqualify every crate here.
    assert_eq!(core.deps, vec!["serde".to_owned(), "tokio".to_owned()]);

    let renamed = CrateLayering::from_manifest(
        "y/Cargo.toml",
        r#"
[package]
name = "y"
[dependencies]
rt = { package = "tokio", version = "1" }
"#,
    )
    .expect("parses");
    assert_eq!(
        renamed.deps,
        vec!["tokio".to_owned()],
        "a renamed dependency links the real crate, and the rule names real crates"
    );
    assert_eq!(renamed.layer, CrateLayer::Undeclared);

    for bad in ["nucleus", "Core", ""] {
        let v = CrateLayering::from_manifest(
            "z/Cargo.toml",
            &format!("[package]\nname = \"z\"\n[package.metadata.seiva]\nlayer = \"{bad}\"\n"),
        )
        .expect("parses");
        assert_eq!(v.layer, CrateLayer::Unknown("layer"), "for {bad:?}");
    }
}

#[test]
fn the_walk_crosses_into_the_resolved_graph_and_reads_a_versioned_entry() {
    // Two holes this closes, both found by mutation and neither visible from the
    // fixtures above: they walk workspace members only, so nothing proved the
    // gate ever *consults the lockfile*, and nothing proved it strips the
    // version off a lock entry. A lock records a dependency as `name`,
    // `name version` or `name version (source)`, and 224 of this workspace's
    // entries carry a version — a gate that compared the whole string against
    // `tokio` would walk off the end of the graph in silence and report green.
    let lock = r#"
version = 4

[[package]]
name = "middle-ext"
version = "0.3.1"
dependencies = [
 "tokio 1.49.0",
]

[[package]]
name = "tokio"
version = "1.49.0"
dependencies = []
"#;
    let graph = lock_graph("Cargo.lock", lock).expect("the fixture lockfile parses");
    assert_eq!(
        graph.get("middle-ext").map(Vec::as_slice),
        Some(&["tokio".to_owned()][..]),
        "the version must be stripped off a lock entry, or no edge matches"
    );

    // `middle-ext` is not a workspace member: the only way from here to `tokio`
    // is through the resolved graph.
    let crates = vec![CrateLayering {
        name: "fake-core".into(),
        manifest: "crates/fake-core/Cargo.toml".into(),
        layer: CrateLayer::Core,
        deps: vec!["middle-ext".into()],
    }];

    let violations = check_core_layer(&crates, &graph, CORE_FORBIDDEN);
    assert_eq!(violations.len(), 1, "{violations:?}");
    assert_eq!(violations[0].rule, "core-layer-reaches-the-world");
    assert!(
        violations[0]
            .message
            .contains("fake-core → middle-ext → tokio"),
        "the path has to name the hop through the lockfile, got: {}",
        violations[0].message
    );
}
