//! The API documentation people actually read must not omit the optional half.
//!
//! `pages.yml` builds the rustdoc that is folded into the site under `/api/`.
//! `cargo doc --no-deps --workspace` documents each member with its DEFAULT
//! features, so every item behind an optional feature is simply absent from the
//! published site — no warning, no broken link, nothing to notice.
//!
//! Measured on 2026-12-21 by building both trees and comparing them file by
//! file: **1818 HTML pages against 2027, so 209 were missing**, and none existed
//! only in the published tree (a strict subset, so the comparison was not
//! measuring two different things). What a reader could not find:
//!
//! | crate | pages missing | among them |
//! |-------|--------------:|------------|
//! | `seiva_kms` | 40 | `AwsKms`, `AzureKms`, `AzureAuth`, `AwsKmsConfig` |
//! | `seiva_egress` | 21 | the guarded client |
//! | `seiva::http` | 18 | |
//! | `seiva_ai_gateway` | 12 | |
//! | `seiva_scim` | 11 | the whole `http` module: `users_router`, `groups_router` |
//! | `seiva_messaging` | 7 | `AmqpPublisher`, `KafkaPublisher`, `NatsPublisher` |
//! | `seiva_grpc` | 4 | `seiva_grpc::status`, the whole error mapping |
//!
//! This is not a gate that cannot fail: nothing here was ever red. It is
//! documentation that was missing from the product.
//!
//! The rule is deliberately only about `--all-features`, not about
//! `-D warnings`: a publish step that refuses to publish over a rustdoc warning
//! would take the site down for a cosmetic reason, which is a different trade
//! and not this one.

use std::path::Path;

fn pages_yml() -> String {
    std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.github/workflows/pages.yml"),
    )
    .expect("pages.yml")
}

/// The `cargo doc` command lines of a workflow, comments left out.
fn doc_commands(text: &str) -> Vec<String> {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.starts_with('#') && line.contains("cargo doc"))
        .map(str::to_owned)
        .collect()
}

#[test]
fn the_published_rustdoc_is_built_with_every_feature() {
    let text = pages_yml();
    let commands = doc_commands(&text);
    assert_eq!(
        commands.len(),
        1,
        "pages.yml builds the published rustdoc exactly once: {commands:?}"
    );
    assert!(
        commands[0].contains("--all-features"),
        "the docs at /api/ are built without `--all-features`, so every item \
         behind an optional feature is absent from the published site \
         (209 pages when this was measured): {}",
        commands[0]
    );
    assert!(
        commands[0].contains("--workspace"),
        "and over the whole workspace: {}",
        commands[0]
    );
}

#[test]
fn a_comment_about_the_command_is_not_the_command() {
    // The rule reads commands, and the reason for this one is written in a
    // comment right above it — which must not be mistaken for a second build.
    assert!(
        pages_yml().contains("# `--all-features` because this build is what readers get"),
        "the reason stays next to the line it explains"
    );
    assert!(
        doc_commands("      # run: cargo doc --no-deps --workspace --all-features\n").is_empty(),
        "a commented-out build publishes nothing"
    );
}

#[test]
fn the_crates_whose_pages_were_missing_really_do_gate_them() {
    // The subject, so this file cannot pass by reading a workspace where
    // nothing is optional. Each of these declares the feature whose items were
    // absent from the published site.
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for (krate, feature) in [
        ("seiva-kms", "aws"),
        ("seiva-kms", "azure"),
        ("seiva-scim", "http"),
        ("seiva-messaging", "kafka"),
        ("seiva-grpc", "tonic"),
    ] {
        let manifest = std::fs::read_to_string(root.join("crates").join(krate).join("Cargo.toml"))
            .unwrap_or_else(|_| panic!("{krate}'s manifest"));
        let features = manifest
            .split("\n[features]")
            .nth(1)
            .unwrap_or_else(|| panic!("{krate} declares features"));
        let features = features.split("\n[").next().unwrap_or(features);
        assert!(
            features
                .lines()
                .any(|line| line.trim_start().starts_with(&format!("{feature} ="))),
            "{krate} declares `{feature}`, whose items the site was missing"
        );
        let default = features
            .lines()
            .find(|line| line.trim_start().starts_with("default ="))
            .unwrap_or("default = []");
        assert!(
            !default.contains(&format!("\"{feature}\"")),
            "{krate}/{feature} is off by default, which is why it went missing"
        );
    }
}
