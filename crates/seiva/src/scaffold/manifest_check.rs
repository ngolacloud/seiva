//! The strict reading of `seiva.toml`, and where a project's root is.
//!
//! The readers in [`super`] (`project_kind`, `project_data_layer`, `project_port`) fall
//! back to what an ABSENT key means, because an older project lacks some keys. They
//! cannot tell absent from wrong: `layer = "sqlxx"` read as `dorm`, and the next
//! command wrote that guess back to the file. The CLI asks [`check_manifest`] first, so
//! a wrong value is an error and the fallbacks only ever see an absent one.

use super::{validate_name, DataLayer, ProjectKind};
use std::path::{Path, PathBuf};

/// Checks the text of a `seiva.toml`: valid TOML, a usable `[project] name` (it becomes
/// part of paths and crate names), and a known value in every key that has one. An
/// absent `kind`, `layer` or `port` is fine: older projects lack them.
///
/// # Errors
///
/// What is wrong and, for a closed set, what was expected.
pub fn check_manifest(manifest: &str) -> Result<(), String> {
    let value: toml::Value = toml::from_str(manifest)
        .map_err(|e| format!("not valid TOML: {}", e.to_string().trim()))?;
    let get = |table: &str, key: &str| value.get(table).and_then(|t| t.get(key));
    let text = |table: &str, key: &str| match get(table, key) {
        None => Ok(None),
        Some(v) => v
            .as_str()
            .map(Some)
            .ok_or_else(|| format!("[{table}] {key} must be a string, not `{v}`")),
    };

    let name = text("project", "name")?.ok_or("[project] name is missing")?;
    validate_name(name).map_err(|e| format!("[project] name: {e}"))?;
    if let Some(kind) = text("project", "kind")? {
        ProjectKind::parse(kind).map_err(|e| format!("[project] kind: {e}"))?;
    }
    if let Some(layer) = text("data", "layer")? {
        DataLayer::parse(layer).map_err(|e| format!("[data] layer: {e}"))?;
    }
    if let Some(port) = get("server", "port") {
        let valid = port
            .as_integer()
            .is_some_and(|n| u16::try_from(n).is_ok_and(|n| n != 0));
        if !valid {
            return Err(format!(
                "[server] port must be a number from 1 to 65535, not `{port}`"
            ));
        }
    }
    if let Some(tasks) = value.get("tasks") {
        let tasks = tasks.as_table().ok_or("[tasks] must be a table")?;
        if let Some((task, _)) = tasks.iter().find(|(_, v)| !v.is_str()) {
            return Err(format!("[tasks] {task} must be a string (a command line)"));
        }
    }
    if let Some(modules) = value.get("modules") {
        let modules = modules.as_table().ok_or("[modules] must be a table")?;
        for module in modules.keys() {
            validate_name(module).map_err(|e| format!("[modules.{module}]: {e}"))?;
        }
    }
    Ok(())
}

/// The root of the project that holds `start`: the nearest directory, from `start`
/// upwards, with a `seiva.toml` — as cargo finds its `Cargo.toml`.
#[must_use]
pub fn find_project_root(start: &Path) -> Option<PathBuf> {
    start
        .ancestors()
        .find(|dir| dir.join("seiva.toml").is_file())
        .map(Path::to_path_buf)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scaffold;

    #[test]
    fn every_generated_manifest_passes() {
        for kind in ["api", "worker", "gateway", "event"] {
            let kind = ProjectKind::parse(kind).expect("a kind");
            let files = scaffold::project_files("shop", kind).expect("files");
            let toml = files.iter().find(|f| f.path == "seiva.toml").expect("toml");
            assert_eq!(check_manifest(&toml.contents), Ok(()));
        }
    }

    #[test]
    fn an_older_manifest_without_the_newer_keys_passes() {
        assert_eq!(check_manifest("[project]\nname = \"shop\"\n"), Ok(()));
        assert_eq!(check_manifest("[project]\nname=\"shop\" # mine\n"), Ok(()));
    }

    #[test]
    fn a_wrong_value_is_named_instead_of_guessed() {
        let with = |rest: &str| format!("[project]\nname = \"shop\"\n{rest}");
        for (manifest, needle) in [
            ("[[[".to_owned(), "not valid TOML"),
            ("[data]\nlayer = \"sqlx\"\n".to_owned(), "name is missing"),
            ("[project]\nname = \"../../x\"\n".to_owned(), "../../x"),
            (with("kind = \"wroker\"\n"), "wroker"),
            (with("[data]\nlayer = \"sqlxx\"\n"), "sqlxx"),
            (with("[data]\nlayer = 3\n"), "must be a string"),
            (with("[server]\nport = 99999\n"), "65535"),
            (with("[server]\nport = 0\n"), "65535"),
            (with("[server]\nport = \"8080\"\n"), "65535"),
            (with("[tasks]\nx = 1\n"), "[tasks] x"),
            (with("[modules.\"../x\"]\n"), "../x"),
        ] {
            let error = check_manifest(&manifest).expect_err(&manifest);
            assert!(error.contains(needle), "{manifest}\n=> {error}");
        }
    }
}
