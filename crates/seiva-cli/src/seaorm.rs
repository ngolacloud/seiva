//! Making the crate `sea-orm-cli migrate init` writes usable inside a project.
//!
//! `sea-orm-cli` scaffolds `migration/` as a standalone package with its database
//! features commented out. Inside a Seiva project it lands under the root
//! `[workspace]`, so every later command fails: cargo refuses a package that is
//! neither a member nor excluded, and past that the migrator has no driver. Both
//! are edits the user has no way to guess from cargo's message.

use std::path::Path;

/// The crate directory `sea-orm-cli` uses.
const MIGRATION: &str = "migration";
/// The features the migrator needs for a Seiva project, whose SeaORM adapter speaks
/// Postgres: each is added only when the manifest names none with that prefix.
const FEATURES: [(&str, &str); 2] = [
    ("runtime-", "runtime-tokio-rustls"),
    ("sqlx-", "sqlx-postgres"),
];

/// Wires `<root>/migration` into the project, if it exists, and says what changed.
/// Idempotent; a choice already made (the crate is a member, another driver is
/// enabled) is left alone.
///
/// # Errors
///
/// A manifest that cannot be read, written, or edited with confidence. The message
/// says which line to add by hand.
pub fn wire_migration_crate(root: &Path) -> Result<Vec<String>, String> {
    let crate_manifest = root.join(MIGRATION).join("Cargo.toml");
    if !crate_manifest.is_file() {
        return Ok(Vec::new());
    }
    let mut changes = Vec::new();
    if edit(&root.join("Cargo.toml"), exclude_from_workspace)? {
        changes.push(format!("excluded `{MIGRATION}` from the workspace"));
    }
    if edit(&crate_manifest, enable_features)? {
        changes.push(format!(
            "enabled the Postgres driver in {MIGRATION}/Cargo.toml"
        ));
    }
    Ok(changes)
}

/// Applies `change` to the file; `true` when it was rewritten.
fn edit(
    path: &Path,
    change: impl Fn(&str) -> Result<Option<String>, String>,
) -> Result<bool, String> {
    let named = |error: String| format!("{}: {error}", path.display());
    let text = std::fs::read_to_string(path).map_err(|e| named(e.to_string()))?;
    match change(&text).map_err(named)? {
        Some(new) => std::fs::write(path, new)
            .map(|()| true)
            .map_err(|e| named(e.to_string())),
        None => Ok(false),
    }
}

fn parse(text: &str) -> Result<toml::Value, String> {
    toml::from_str(text).map_err(|error| error.to_string())
}

fn strings(value: Option<&toml::Value>) -> Vec<&str> {
    value
        .and_then(toml::Value::as_array)
        .map(|items| items.iter().filter_map(toml::Value::as_str).collect())
        .unwrap_or_default()
}

/// Whether cargo already knows what to do with `migration/`.
fn is_placed(workspace: &toml::Value) -> bool {
    ["members", "exclude"].iter().any(|key| {
        strings(workspace.get(key)).iter().any(|entry| {
            let entry = entry.trim_start_matches("./").trim_end_matches('/');
            entry == MIGRATION || entry == "*"
        })
    })
}

/// The root manifest with `migration` in `[workspace] exclude`, or `None` when it
/// needs no change.
fn exclude_from_workspace(text: &str) -> Result<Option<String>, String> {
    let by_hand = || format!("add `exclude = [\"{MIGRATION}\"]` under `[workspace]`");
    let manifest = parse(text)?;
    let Some(workspace) = manifest.get("workspace") else {
        return Ok(None);
    };
    if is_placed(workspace) {
        return Ok(None);
    }
    let table = text
        .lines()
        .find(|line| line.trim_end() == "[workspace]")
        .and_then(|line| Some(text.find(&format!("{line}\n"))? + line.len() + 1))
        .ok_or_else(by_hand)?;
    let (at, inserted) = if workspace.get("exclude").is_some() {
        let array = text[table..]
            .find("\nexclude = [")
            .map(|at| table + at + "\nexclude = [".len())
            .or_else(|| {
                text[table..]
                    .starts_with("exclude = [")
                    .then(|| table + "exclude = [".len())
            })
            .ok_or_else(by_hand)?;
        (array, format!("\"{MIGRATION}\", "))
    } else {
        let line = format!(
            "# `sea-orm-cli` builds this crate on its own, with its own lockfile.\n\
             exclude = [\"{MIGRATION}\"]\n"
        );
        (table, line)
    };
    let new = format!("{}{inserted}{}", &text[..at], &text[at..]);
    // Read the edit back: a manifest shape this did not foresee must not be saved.
    match parse(&new) {
        Ok(manifest) if manifest.get("workspace").is_some_and(is_placed) => Ok(Some(new)),
        _ => Err(by_hand()),
    }
}

/// The features `migration/Cargo.toml` enables on `sea-orm-migration`.
fn migration_features(manifest: &toml::Value) -> Vec<&str> {
    strings(
        manifest
            .get("dependencies")
            .and_then(|deps| deps.get("sea-orm-migration"))
            .and_then(|dep| dep.get("features")),
    )
}

/// The migration crate's manifest with an async runtime and a database driver
/// enabled, or `None` when it already has both.
fn enable_features(text: &str) -> Result<Option<String>, String> {
    let manifest = parse(text)?;
    let enabled = migration_features(&manifest);
    let missing: Vec<&str> = FEATURES
        .into_iter()
        .filter(|(prefix, _)| !enabled.iter().any(|feature| feature.starts_with(prefix)))
        .map(|(_, feature)| feature)
        .collect();
    if missing.is_empty() {
        return Ok(None);
    }
    let by_hand = || {
        format!(
            "enable the features {} on `sea-orm-migration`",
            missing.join(", ")
        )
    };
    let open = "features = [";
    let at = text
        .find("sea-orm-migration")
        .and_then(|dep| Some(dep + text[dep..].find(open)? + open.len()))
        .ok_or_else(by_hand)?;
    let inserted: String = missing.iter().map(|f| format!("\"{f}\", ")).collect();
    let new = format!("{}{inserted}{}", &text[..at], &text[at..]);
    match parse(&new) {
        Ok(manifest)
            if missing
                .iter()
                .all(|feature| migration_features(&manifest).contains(feature)) =>
        {
            Ok(Some(new))
        }
        _ => Err(by_hand()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What `sea-orm-cli` 2.0 writes, verbatim where it matters.
    const TEMPLATE: &str = "[package]\nname = \"migration\"\n\n[dependencies]\n\
        tokio = { version = \"1\", features = [\"macros\"] }\n\n\
        [dependencies.sea-orm-migration]\nfeatures = [\n    # e.g.\n    \
        # \"runtime-tokio-rustls\",  # `ASYNC_RUNTIME` feature\n    \
        # \"sqlx-postgres\",         # `DATABASE_DRIVER` feature\n]\nversion = \"2.0.0\"\n";

    #[test]
    fn a_generated_project_excludes_the_migration_crate_once() {
        let kind = seiva_cli::scaffold::ProjectKind::Api;
        let files = seiva_cli::scaffold::project_files("loja", kind).expect("a project");
        let root = files
            .iter()
            .find(|file| file.contents.contains("\n[workspace]\n"))
            .expect("the root manifest");
        let new = exclude_from_workspace(&root.contents)
            .unwrap()
            .expect("an edit");
        assert_eq!(
            strings(parse(&new).unwrap()["workspace"].get("exclude")),
            [MIGRATION]
        );
        assert_eq!(exclude_from_workspace(&new).unwrap(), None, "idempotent");
    }

    #[test]
    fn an_existing_choice_about_the_workspace_is_respected() {
        let has_exclude = "[workspace]\nmembers = [\"a\"]\nexclude = [\"data\"]\n";
        let new = exclude_from_workspace(has_exclude).unwrap().unwrap();
        assert_eq!(
            strings(parse(&new).unwrap()["workspace"].get("exclude")),
            [MIGRATION, "data"]
        );
        let member = "[workspace]\nmembers = [\"a\", \"./migration\"]\n";
        assert_eq!(exclude_from_workspace(member).unwrap(), None);
        assert_eq!(
            exclude_from_workspace("[package]\nname = \"x\"\n"),
            Ok(None)
        );
    }

    #[test]
    fn the_commented_driver_is_enabled_and_another_driver_is_kept() {
        let new = enable_features(TEMPLATE).unwrap().expect("an edit");
        assert_eq!(
            migration_features(&parse(&new).unwrap()),
            ["runtime-tokio-rustls", "sqlx-postgres"]
        );
        assert_eq!(enable_features(&new).unwrap(), None, "idempotent");
        let mysql = "[dependencies]\nsea-orm-migration = { version = \"2\", features = \
                     [\"runtime-tokio-rustls\", \"sqlx-mysql\"] }\n";
        assert_eq!(enable_features(mysql).unwrap(), None);
        // No feature list to extend: say what to do, do not guess where.
        let bare = "[dependencies]\nsea-orm-migration = \"2\"\n";
        assert!(enable_features(bare).unwrap_err().contains("sqlx-postgres"));
    }
}
