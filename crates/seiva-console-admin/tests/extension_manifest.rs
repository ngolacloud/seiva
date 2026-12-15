//! The declarative extension manifest (ADR 0010) is the integration contract a
//! tool reads to wire the console into a composition root. It names the framework
//! version twice, and nothing used to read either: the release that moved
//! `0.3 → 0.4` raised the dependency's `version` and left `requires_seiva` at
//! `"0.3"`, so the published crate asked for a framework older than the crate it
//! tells the tool to add.
//!
//! Both are pinned here to this crate's OWN version rather than to a literal, so
//! the next bump cannot leave either behind: the whole workspace versions and
//! releases together, which is exactly why one number can speak for all of them.

/// The manifest as it ships inside the `.crate`, read at compile time from the
/// crate root — the same bytes `seiva ext add` and the independent `dx` parse.
const MANIFEST: &str = include_str!("../seiva-extension.toml");

/// `major.minor` of this crate.
fn own_minor() -> String {
    let mut parts = env!("CARGO_PKG_VERSION").split('.');
    let major = parts.next().expect("a semver version has a major");
    let minor = parts.next().expect("a semver version has a minor");
    format!("{major}.{minor}")
}

/// The value of a `key = "value"` declaration, which each key has exactly one of.
fn value_of(key: &str) -> String {
    let mut found = MANIFEST
        .lines()
        .map(str::trim)
        .filter(|line| !line.starts_with('#'))
        .filter_map(|line| {
            let (lhs, rhs) = line.split_once('=')?;
            (lhs.trim() == key).then(|| rhs.trim().trim_matches('"').to_owned())
        });
    let value = found
        .next()
        .unwrap_or_else(|| panic!("the manifest declares `{key}`"));
    assert!(
        found.next().is_none(),
        "`{key}` is declared once, so reading the first is reading the only one"
    );
    value
}

#[test]
fn the_manifest_names_the_framework_version_this_crate_ships_with() {
    let own = own_minor();

    assert_eq!(
        value_of("requires_seiva"),
        own,
        "the minimum framework version the extension integrates against has to be \
         the one it ships with: a release that raises the crate and leaves this \
         behind publishes a manifest asking for a framework older than the \
         dependency it declares"
    );
    assert_eq!(
        value_of("version"),
        own,
        "the dependency a tool adds to the composition root is this crate, so the \
         requirement it writes is this crate's own minor"
    );
    assert_eq!(
        value_of("crate"),
        env!("CARGO_PKG_NAME"),
        "the manifest declares the crate it belongs to"
    );
}
