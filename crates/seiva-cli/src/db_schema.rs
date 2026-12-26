//! `seiva db dev <name> --from-schema` (ADR 0063): the next sqlx migration, and the models
//! of `seiva::orm`, from what changed in `schema/<project>.schema`.
//!
//! It only writes files. `sqlx migrate` applies them, so a schema and the SQL of
//! `seiva db dev <name>` share one history, one checksum for each file and one lock.

use crate::staged::Staged;
use crate::{format_rust, next_migration, project_layer, require_project};
use seiva_cli::scaffold::{self, DataLayer, ModuleShape};
use seiva_cli::schema::migration::{diff, Migration, Rename, Snapshot};
use seiva_cli::schema::{parse, rust};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

/// Runs the command in the current directory.
pub fn dev(name: &str, renames: &[String], baseline: bool) -> ExitCode {
    let Some(project) = require_project() else {
        return ExitCode::FAILURE;
    };
    if project_layer() != DataLayer::Sqlx {
        eprintln!(
            "seiva: `--from-schema` writes migrations for sqlx, and this project's data layer is \
             `{}`.",
            project_layer().as_str()
        );
        return ExitCode::from(64);
    }
    match write(Path::new("."), &project, name, renames, baseline) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("seiva: {message}\n\x20 nothing was changed");
            ExitCode::from(64)
        }
    }
}

fn write(
    root: &Path,
    project: &str,
    name: &str,
    renames: &[String],
    baseline: bool,
) -> Result<(), String> {
    let plain = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '-';
    if name.is_empty() || !name.chars().all(plain) {
        return Err(format!(
            "`{name}` cannot be the name of a file: use letters, digits and `_`"
        ));
    }
    let renames: Vec<Rename> = renames
        .iter()
        .map(|r| r.parse().map_err(|e| format!("--rename: {e}")))
        .collect::<Result<_, String>>()?;
    let file = format!("schema/{project}.schema");
    let source =
        std::fs::read_to_string(root.join(&file)).map_err(|e| format!("reading {file}: {e}"))?;
    let schema = parse(&source).map_err(|e| format!("{file}: {e}"))?;
    let record = root.join(format!("schema/{project}.snapshot.json"));
    let old = match std::fs::read_to_string(&record) {
        Ok(text) => serde_json::from_str(&text)
            .map_err(|e| format!("{} is not as it was written: {e}", record.display()))?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Snapshot::default(),
        Err(e) => return Err(format!("reading {}: {e}", record.display())),
    };
    let new = Snapshot::of(&schema);
    let migration = if baseline {
        Migration::default()
    } else {
        diff(&old, &new, &renames)?
    };
    refuse_what_exists(root, &migration)?;

    let mut changes = Staged::default();
    let (models, without_orm) = stage_models(&mut changes, root, &schema)?;
    let mut created = Vec::new();
    if old != new {
        let json = serde_json::to_string_pretty(&new).map_err(|e| e.to_string())?;
        changes.write(record, json + "\n");
    }
    if !migration.is_empty() {
        let (version, _) = next_migration(root);
        let (up, down) = migration.files();
        for (direction, text) in [("up", up), ("down", down)] {
            let path = format!("migrations/{version}_{name}.{direction}.sql");
            changes.write(root.join(&path), text);
            created.push(path);
        }
    }
    changes.commit()?;
    format_rust(root, models.iter().cloned());

    for path in created.iter().chain(&models) {
        println!("wrote {path}");
    }
    for loss in &migration.losses {
        eprintln!("seiva: this migration LOSES DATA: {loss}.");
    }
    for step in &migration.one_way {
        eprintln!("seiva: there is no way back from this migration: {step}.");
    }
    for warning in &migration.warnings {
        eprintln!("seiva: note: {warning}.");
    }
    if !created.is_empty() {
        eprintln!("seiva: read the migration, then apply it with `seiva db migrate`.");
    } else if old == new {
        eprintln!("seiva: the schema has not changed since the last migration.");
    } else {
        eprintln!("seiva: recorded the schema as what the database already has; no SQL.");
    }
    if !without_orm.is_empty() {
        eprintln!(
            "seiva: no structs for {}: to use `seiva::orm` there, add `orm` to the features of \
             `seiva` in the manifest of the module, and run this again.",
            without_orm.join(", ")
        );
    }
    Ok(())
}

/// Stages `models.rs` of each module that takes the ORM. Returns the files, and the modules
/// that have models and do not take it.
fn stage_models(
    changes: &mut Staged,
    root: &Path,
    schema: &seiva_cli::schema::Schema,
) -> Result<(Vec<String>, Vec<String>), String> {
    let with_models = rust::namespaces(schema);
    let (mut written, mut without) = (Vec::new(), Vec::new());
    for module in &with_models {
        if !root.join("modules").join(module).is_dir() {
            return Err(format!(
                "the schema has a `namespace {module}` with models and there is no \
                 `modules/{module}`: create it with `seiva module new {module}`"
            ));
        }
    }
    let mut modules: Vec<String> = std::fs::read_dir(root.join("modules"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    modules.sort();
    for module in modules {
        let dir = PathBuf::from("modules").join(&module);
        let shape = std::fs::read_to_string(root.join(&dir).join("module.toml"))
            .map_or(ModuleShape::Layered, |toml| scaffold::module_shape(&toml));
        let (manifest, file) = match shape {
            ModuleShape::Layered => ("infrastructure/Cargo.toml", "infrastructure/src/models.rs"),
            ModuleShape::Lite => ("Cargo.toml", "src/infrastructure/models.rs"),
        };
        let file = dir.join(file);
        let has_models = with_models.contains(&module.as_str());
        if !takes_orm(&root.join(&dir).join(manifest)) {
            if has_models {
                without.push(format!("`{module}`"));
            }
        } else if has_models || root.join(&file).exists() {
            changes.write(root.join(&file), rust::models(schema, &module));
            written.push(file.to_string_lossy().into_owned());
        }
    }
    Ok((written, without))
}

/// Whether a manifest turns on the feature `orm` of `seiva`.
fn takes_orm(manifest: &Path) -> bool {
    std::fs::read_to_string(manifest)
        .ok()
        .and_then(|text| text.parse::<toml::Table>().ok())
        .and_then(|table| {
            let features = table
                .get("dependencies")?
                .get("seiva")?
                .get("features")?
                .as_array()?;
            Some(features.iter().any(|f| f.as_str() == Some("orm")))
        })
        .unwrap_or(false)
}

/// A table that a migration of the project already creates is one the schema describes and
/// did not make, as after `module new --persist`.
fn refuse_what_exists(root: &Path, migration: &Migration) -> Result<(), String> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(root.join("migrations"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            let name = path.to_string_lossy();
            name.ends_with(".sql") && !name.ends_with(".down.sql")
        })
        .collect();
    files.sort();
    let mut tables = BTreeSet::new();
    for file in &files {
        let sql = std::fs::read_to_string(file)
            .map_err(|e| format!("reading {}: {e}", file.display()))?;
        follow_tables(&sql, &mut tables);
    }
    let twice: Vec<String> = migration
        .creates
        .iter()
        .filter(|table| tables.contains(*table))
        .map(|table| format!("`{table}`"))
        .collect();
    if twice.is_empty() {
        return Ok(());
    }
    Err(format!(
        "the migrations of the project already create {}. If the schema describes the database \
         as it is now, record that first: `seiva db dev --from-schema --baseline`. Then change \
         the schema",
        twice.join(", ")
    ))
}

/// The tables there are after `sql`, of the ones there were before.
fn follow_tables(sql: &str, tables: &mut BTreeSet<String>) {
    let code: String = sql
        .lines()
        .map(|line| line.split("--").next().unwrap_or_default())
        .collect::<Vec<_>>()
        .join("\n");
    for statement in code.split(';') {
        let lower = statement.to_lowercase();
        let words: Vec<&str> = lower
            .split(|c: char| c.is_whitespace() || c == ',' || c == '(')
            .map(|w| {
                w.trim_matches('"')
                    .trim_start_matches("public.")
                    .trim_matches('"')
            })
            .filter(|w| !matches!(*w, "" | "if" | "not" | "exists" | "only"))
            .collect();
        match words.as_slice() {
            ["create", "table", name, ..] | ["create", "unlogged", "table", name, ..] => {
                tables.insert((*name).to_owned());
            }
            ["drop", "table", names @ ..] => {
                for name in names {
                    tables.remove(*name);
                }
            }
            ["alter", "table", from, "rename", "to", to, ..] if tables.remove(*from) => {
                tables.insert((*to).to_owned());
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tables_of_a_history_are_followed() {
        let mut tables = BTreeSet::new();
        follow_tables(
            "-- CREATE TABLE no (x int);\nCREATE TABLE IF NOT EXISTS a(id int);\n\
             create table \"b\" (id int); CREATE TABLE public.c (id int); CREATE TABLE d ();\n\
             CREATE INDEX i ON a (id); ALTER TABLE a RENAME TO z; ALTER TABLE b ADD x int;",
            &mut tables,
        );
        follow_tables("DROP TABLE \"c\", \"d\"", &mut tables);
        assert_eq!(tables.into_iter().collect::<Vec<_>>(), ["b", "z"]);
    }
}
