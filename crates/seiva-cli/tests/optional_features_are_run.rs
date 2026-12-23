//! A test behind an optional feature must be RUN by CI, not merely compiled.
//!
//! `cargo test --workspace` builds every member with its DEFAULT features. A
//! test behind a feature that is off by default is therefore compiled out, and
//! the suite reports green having never run it — the same shape of lie as a
//! pipe that swallows an exit code, arriving from the other direction.
//!
//! Measured in this repository on 2026-12-21, each against its own base:
//!
//! | crate             | default | `--all-features` | never run |
//! |-------------------|--------:|-----------------:|----------:|
//! | `seiva-messaging` |       2 |               10 |      **8** |
//! | `seiva-cli`       |      55 |               60 |      **5** |
//! | `seiva-grpc`      |       8 |               10 |      **2** |
//!
//! Fifteen tests that existed, passed, and that nothing in CI ran. `seiva-kms`
//! looked like a fourth until the workflow was read properly: it has a step of
//! its own with `--all-features`. `seiva-egress/resolve` looked like a fifth
//! until the two commands were run side by side: `tests/resolve.rs` runs its 23
//! tests under `--features testing,client` either way.

use std::path::Path;

use seiva_cli::lint::{check_optional_features_are_tested, feature_closure, non_default_features};

/// (crate name, manifest text) for every member of the default workspace.
fn members() -> Vec<(String, String)> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let workspace = std::fs::read_to_string(root.join("Cargo.toml")).expect("the root manifest");
    let excluded: Vec<String> = workspace
        .split("\nexclude = [")
        .nth(1)
        .map(|s| s.split(']').next().unwrap_or(""))
        .unwrap_or("")
        .split('"')
        .skip(1)
        .step_by(2)
        .map(str::to_owned)
        .collect();
    assert!(
        excluded.len() > 10,
        "the exclude list is read, not guessed: {excluded:?}"
    );

    let mut out = Vec::new();
    for parent in ["crates", "apps"] {
        let dir = root.join(parent);
        let mut entries: Vec<_> = std::fs::read_dir(&dir)
            .expect("the crate directory")
            .flatten()
            .map(|e| e.path())
            .collect();
        entries.sort();
        for path in entries {
            let name = path
                .file_name()
                .expect("a directory name")
                .to_string_lossy()
                .into_owned();
            if excluded.contains(&format!("{parent}/{name}")) {
                continue;
            }
            let manifest = path.join("Cargo.toml");
            if let Ok(text) = std::fs::read_to_string(&manifest) {
                out.push((name, text));
            }
        }
    }
    // ADR 0061 folds crates into `seiva`, so this floor falls with each slice.
    assert!(out.len() > 20, "the workspace has members: {}", out.len());
    out
}

fn ci() -> String {
    std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.github/workflows/ci.yml"),
    )
    .expect("ci.yml")
}

#[test]
fn every_optional_feature_of_a_workspace_member_is_enabled_by_some_ci_step() {
    let violations =
        check_optional_features_are_tested(".github/workflows/ci.yml", &ci(), &members());
    assert!(
        violations.is_empty(),
        "a test behind these features would be compiled out of the green suite:\n{}",
        violations
            .iter()
            .map(|v| format!("  - {}", v.message))
            .collect::<Vec<_>>()
            .join("\n")
    );
}

#[test]
fn the_rule_is_not_vacuous_and_the_three_measured_crates_are_in_the_list() {
    // If the gate's reading of the manifests ever collapses to "nothing is
    // optional", the test above passes while proving nothing. So assert the
    // subject exists: this workspace really does declare optional features.
    let members = members();
    let optional: usize = members
        .iter()
        .map(|(_, m)| non_default_features(m).len())
        .sum();
    assert!(
        optional >= 20,
        "the workspace declares non-default features: {optional}"
    );

    for (name, expected) in [
        ("seiva-messaging", "kafka"),
        ("seiva-grpc", "tonic"),
        ("seiva-cli", "demo"),
    ] {
        let (_, manifest) = members
            .iter()
            .find(|(n, _)| n == name)
            .unwrap_or_else(|| panic!("{name} is a workspace member"));
        assert!(
            non_default_features(manifest).iter().any(|f| f == expected),
            "{name} declares `{expected}` off by default"
        );
    }
}

#[test]
fn a_feature_nobody_tests_is_named_with_its_crate_and_its_way_out() {
    let manifest = "[package]\nname = \"thing\"\n\n[features]\ndefault = [\"std\"]\nstd = []\namqp = [\"dep:lapin\"]\n";
    let members = vec![("thing".to_owned(), manifest.to_owned())];

    let v = check_optional_features_are_tested(
        "ci.yml",
        "      - run: cargo test --workspace\n",
        &members,
    );
    assert_eq!(v.len(), 1, "`amqp` is the only one off by default: {v:?}");
    assert_eq!(v[0].rule, "optional-feature-never-tested");
    assert_eq!(v[0].module, "thing");
    assert!(
        v[0].message.contains("`amqp`") && v[0].message.contains("thing"),
        "the violation names the feature and the crate: {}",
        v[0].message
    );
    assert!(
        v[0].message.contains("--features"),
        "and the way out: {}",
        v[0].message
    );

    // A feature that is reached from `default` is not optional.
    assert_eq!(non_default_features(manifest), vec!["amqp".to_owned()]);
}

#[test]
fn each_of_the_three_coverings_is_accepted() {
    let manifest = "[package]\nname = \"thing\"\n\n[features]\namqp = []\n";
    let members = vec![("thing".to_owned(), manifest.to_owned())];

    for ci in [
        // Named outright with every feature.
        "      - run: cargo test -p thing --all-features\n",
        // The feature named bare.
        "      - run: cargo test -p thing --features amqp\n",
        // And qualified, which is how a multi-crate step has to spell it.
        "      - run: cargo test -p other -p thing --features thing/amqp,other/x\n",
        // The loop form, where the crate name is a list item and the command
        // only ever says `$crate`.
        "        run: |\n          for crate in alpha thing; do\n            cargo test -p \"$crate\" --all-features\n          done\n",
    ] {
        assert!(
            check_optional_features_are_tested("ci.yml", ci, &members).is_empty(),
            "this covers `thing/amqp`:\n{ci}"
        );
    }
}

#[test]
fn a_loop_over_other_crates_does_not_cover_this_one() {
    let manifest = "[package]\nname = \"thing\"\n\n[features]\namqp = []\n";
    let members = vec![("thing".to_owned(), manifest.to_owned())];
    let ci = "        run: |\n          for crate in alpha beta; do\n            cargo test -p \"$crate\" --all-features\n          done\n";
    assert_eq!(
        check_optional_features_are_tested("ci.yml", ci, &members).len(),
        1,
        "`thing` is not in that list"
    );
}

#[test]
fn clippy_and_build_steps_do_not_count_as_running_a_test() {
    // The whole point: `--all-features` on clippy COMPILES the test, which is
    // exactly the half that was never the problem. Only `cargo test` counts.
    let manifest = "[package]\nname = \"thing\"\n\n[features]\namqp = []\n";
    let members = vec![("thing".to_owned(), manifest.to_owned())];
    for ci in [
        "      - run: cargo clippy -p thing --all-targets --all-features\n",
        "      - run: cargo build -p thing --all-features\n",
        "      - run: cargo doc -p thing --all-features\n",
    ] {
        assert_eq!(
            check_optional_features_are_tested("ci.yml", ci, &members).len(),
            1,
            "compiling is not running:\n{ci}"
        );
    }
}

#[test]
fn a_commented_out_step_covers_nothing() {
    let manifest = "[package]\nname = \"thing\"\n\n[features]\namqp = []\n";
    let members = vec![("thing".to_owned(), manifest.to_owned())];
    let ci = "      # - run: cargo test -p thing --all-features\n";
    assert_eq!(
        check_optional_features_are_tested("ci.yml", ci, &members).len(),
        1,
        "a comment is prose, not a step"
    );
}

#[test]
fn a_crate_with_no_optional_feature_is_never_flagged() {
    let members = vec![
        (
            "plain".to_owned(),
            "[package]\nname = \"plain\"\n".to_owned(),
        ),
        (
            "only-default".to_owned(),
            "[package]\nname = \"x\"\n\n[features]\ndefault = [\"std\"]\nstd = []\n".to_owned(),
        ),
    ];
    assert!(
        check_optional_features_are_tested("ci.yml", "", &members).is_empty(),
        "nothing optional means nothing to run"
    );
}

#[test]
fn a_feature_turned_on_through_another_counts_as_covered() {
    // `seiva-egress`'s real shape, which is why this rule exists: the step names
    // `testing,client`, and both of those list `resolve`. Measured side by side
    // before trusting it — `cargo test -p seiva-egress --features testing,client`
    // and the same with `,resolve` appended both run the 23 tests of
    // `tests/resolve.rs`. A gate that did not follow the arrow would report a
    // hole where there is none, and a reported hole that is not one teaches
    // people to ignore the gate.
    let manifest = "[package]\nname = \"egress\"\n\n[features]\nresolve = [\"dep:tokio\"]\ntesting = [\"resolve\"]\nclient = [\"resolve\", \"dep:reqwest\"]\n";
    let members = vec![("egress".to_owned(), manifest.to_owned())];

    assert_eq!(
        feature_closure(manifest, &["testing".to_owned()]),
        vec!["resolve".to_owned(), "testing".to_owned()],
        "`testing` turns `resolve` on"
    );
    assert!(
        check_optional_features_are_tested(
            "ci.yml",
            "      - run: cargo test -p egress --features testing,client\n",
            &members,
        )
        .is_empty(),
        "naming `testing` covers `resolve`"
    );

    // The arrow points one way. Naming `resolve` does not cover `testing`.
    let v = check_optional_features_are_tested(
        "ci.yml",
        "      - run: cargo test -p egress --features resolve\n",
        &members,
    );
    assert_eq!(
        v.len(),
        2,
        "`testing` and `client` are still untested: {v:?}"
    );

    // A `dep:` entry is a dependency, not a feature of this crate, and must not
    // be mistaken for one.
    assert!(
        !feature_closure(manifest, &["resolve".to_owned()]).contains(&"dep:tokio".to_owned()),
        "`dep:tokio` is not a feature"
    );
}

#[test]
fn a_multi_line_default_still_marks_what_it_turns_on() {
    // Cargo lets the array span lines. A reader that works line by line sees
    // `default = [` with no items, concludes that nothing is on by default, and
    // reports every feature as untested — a gate crying wolf about a manifest
    // that is perfectly fine. No member of this workspace is written this way
    // today, which is why it is pinned here rather than discovered later.
    let manifest = "[package]\nname = \"thing\"\n\n[features]\ndefault = [\n  \"std\",\n  \"json\",\n]\nstd = []\njson = []\namqp = [\"dep:lapin\"]\n";
    assert_eq!(
        non_default_features(manifest),
        vec!["amqp".to_owned()],
        "`std` and `json` are reached from `default`, however the array is written"
    );

    let members = vec![("thing".to_owned(), manifest.to_owned())];
    let v = check_optional_features_are_tested(
        "ci.yml",
        "      - run: cargo test --workspace\n",
        &members,
    );
    assert_eq!(v.len(), 1, "only `amqp` is optional here: {v:?}");
}

#[test]
fn a_multi_line_arrow_still_covers_what_it_points_at() {
    // The same shape on the other side: `--features testing` turns `resolve` on,
    // and losing that arrow would report a hole where the step already covers it.
    let manifest = "[package]\nname = \"egress\"\n\n[features]\nresolve = [\"dep:tokio\"]\ntesting = [\n  \"resolve\",\n]\n";
    assert_eq!(
        feature_closure(manifest, &["testing".to_owned()]),
        vec!["resolve".to_owned(), "testing".to_owned()]
    );
    let members = vec![("egress".to_owned(), manifest.to_owned())];
    assert!(
        check_optional_features_are_tested(
            "ci.yml",
            "      - run: cargo test -p egress --features testing\n",
            &members,
        )
        .is_empty(),
        "naming `testing` covers `resolve` across the line break too"
    );
}

#[test]
fn a_comment_inside_the_features_table_is_not_a_feature() {
    // `seiva-scim` and `seiva-duckdb` document each feature with a comment above
    // it, some of them several lines long and carrying `=` and quotes.
    let manifest = "[package]\nname = \"thing\"\n\n[features]\n# The bulk engine: `COPY TO` = the write half, \"and\" the read one.\nbulk = [\"dep:duckdb\"]\n";
    assert_eq!(non_default_features(manifest), vec!["bulk".to_owned()]);
}
