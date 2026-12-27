//! The manifests of a project: what `seiva upgrade` moves to this version.

use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};

/// Every `Cargo.toml` of the project, the workspace's first, and the workspace members
/// this cannot resolve.
///
/// The members decide, as they do for cargo: a crate left on another version puts two
/// copies of the framework in one build. The folders `seiva` writes count even when they
/// are not members, and a path dependency inside the project is a member for cargo.
pub fn of_project(root: &Path) -> (Vec<PathBuf>, Vec<String>) {
    let mut unresolved = Vec::new();
    let mut dirs: BTreeSet<PathBuf> = ["apps/*", "modules/*", "modules/*/*", "shared/kernel"]
        .iter()
        .flat_map(|pattern| expand(root, pattern))
        .collect();

    let workspace = parse(&root.join("Cargo.toml"));
    let list = |key: &str| -> Vec<String> {
        workspace
            .as_ref()
            .and_then(|w| w.get("workspace")?.get(key)?.as_array())
            .into_iter()
            .flatten()
            .filter_map(|v| v.as_str().map(str::to_owned))
            .collect()
    };
    let excluded: Vec<PathBuf> = list("exclude")
        .iter()
        .filter_map(|e| inside(Path::new(e)))
        .collect();
    for member in list("members") {
        if member.contains(['?', '[']) || member.contains("**") {
            unresolved.push(member);
        } else if member.contains('*') {
            let found = expand(root, &member);
            dirs.extend(
                found
                    .into_iter()
                    .filter(|dir| !excluded.iter().any(|e| dir.starts_with(e))),
            );
        } else {
            dirs.extend(inside(Path::new(&member)));
        }
    }

    // Path dependencies, and theirs.
    let mut seen = BTreeSet::new();
    let mut queue: Vec<PathBuf> = dirs.into_iter().collect();
    queue.push(PathBuf::new());
    while let Some(dir) = queue.pop() {
        let manifest = root.join(&dir).join("Cargo.toml");
        if !manifest.is_file() || !seen.insert(dir.clone()) {
            continue;
        }
        if let Some(table) = parse(&manifest) {
            let mut paths = Vec::new();
            dependency_paths(&table, &mut paths);
            queue.extend(paths.iter().filter_map(|path| inside(&dir.join(path))));
        }
    }
    // The root is the empty path, so it sorts first.
    let manifests = seen
        .into_iter()
        .map(|dir| root.join(dir).join("Cargo.toml"))
        .collect();
    (manifests, unresolved)
}

fn parse(manifest: &Path) -> Option<toml::Table> {
    std::fs::read_to_string(manifest).ok()?.parse().ok()
}

/// The `path` of every dependency under `table`, in whichever section.
fn dependency_paths(table: &toml::Table, out: &mut Vec<String>) {
    for (key, value) in table {
        let Some(section) = value.as_table() else {
            continue;
        };
        if key.ends_with("dependencies") {
            let paths = section.values().filter_map(|dep| dep.get("path")?.as_str());
            out.extend(paths.map(str::to_owned));
        } else if matches!(key.as_str(), "workspace" | "target") || key.starts_with("cfg(") {
            dependency_paths(section, out);
        }
    }
}

/// `path` without `.` and `..`, or `None` when it leaves the project.
fn inside(path: &Path) -> Option<PathBuf> {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::Normal(name) => out.push(name),
            Component::CurDir => {}
            Component::ParentDir if out.pop() => {}
            _ => return None,
        }
    }
    Some(out)
}

/// The crates `pattern` names, where `*` is any text inside one folder name.
fn expand(root: &Path, pattern: &str) -> Vec<PathBuf> {
    let mut dirs = vec![PathBuf::new()];
    for part in pattern.split('/').filter(|p| !p.is_empty() && *p != ".") {
        dirs = dirs
            .into_iter()
            .flat_map(|dir| -> Vec<PathBuf> {
                if !part.contains('*') {
                    return vec![dir.join(part)];
                }
                std::fs::read_dir(root.join(&dir))
                    .into_iter()
                    .flatten()
                    .flatten()
                    .filter(|entry| matches(part, &entry.file_name().to_string_lossy()))
                    .map(|entry| dir.join(entry.file_name()))
                    .collect()
            })
            .collect();
    }
    dirs.retain(|dir| root.join(dir).join("Cargo.toml").is_file());
    dirs.iter().filter_map(|dir| inside(dir)).collect()
}

fn matches(pattern: &str, name: &str) -> bool {
    match pattern.split_once('*') {
        None => pattern == name,
        Some((before, after)) => name.strip_prefix(before).is_some_and(|rest| {
            rest.char_indices()
                .map(|(at, _)| at)
                .chain([rest.len()])
                .any(|at| matches(after, &rest[at..]))
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_star_is_any_text_inside_one_name() {
        assert!(matches("*", "mail"));
        assert!(matches("*-service", "mail-service"));
        assert!(matches("a*b*c", "a-b-b-c"));
        assert!(!matches("*-service", "mail"));
        assert!(!matches("mail", "mail-service"));
    }

    #[test]
    fn a_path_that_leaves_the_project_is_not_of_it() {
        assert_eq!(
            inside(Path::new("apps/api/../../shared/./x")),
            Some(PathBuf::from("shared/x"))
        );
        assert_eq!(inside(Path::new("../other")), None);
        assert_eq!(inside(Path::new("/opt/other")), None);
    }

    #[test]
    fn dependencies_are_found_in_every_section() {
        let table: toml::Table = "[package]\nname = \"x\"\n\
             [dependencies]\na = { path = \"a\" }\nz = \"1\"\n\
             [dev-dependencies]\nb = { path = \"b\" }\n\
             [workspace.dependencies]\nc = { path = \"c\" }\n\
             [target.'cfg(unix)'.dependencies]\nd = { path = \"d\" }\n\
             [[bin]]\nname = \"y\"\npath = \"src/y.rs\"\n"
            .parse()
            .unwrap();
        let mut paths = Vec::new();
        dependency_paths(&table, &mut paths);
        paths.sort();
        assert_eq!(paths, ["a", "b", "c", "d"]);
    }
}
