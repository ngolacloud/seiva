//! The layer rule through the project's own crates.
//!
//! A layer's manifest names its direct dependencies. A crate of the project between the
//! layer and a forbidden one hides it: `note-application -> shared -> seiva` links the
//! framework as surely as naming it. This follows the `path` dependencies and hands every
//! name they reach to the same rule. It reads manifests only, so a crate from a registry is
//! where it stops.

use std::collections::{BTreeSet, VecDeque};
use std::path::{Path, PathBuf};

use super::{forbidden_layer_dep, is_data_layer_dep, layer_suffix, Violation};

/// The layers held to the rule. `infrastructure` and `interface` may use the framework, so
/// what a shared crate brings them is allowed.
pub(super) const LAYERS_FOLLOWED: [&str; 3] = ["domain", "application", "facade"];

/// One dependency, as an edge to follow.
struct Edge {
    /// The package it names, whatever the key it was given.
    package: String,
    /// Its directory, when it is a `path` dependency.
    dir: Option<PathBuf>,
    features: BTreeSet<String>,
    default_features: bool,
}

/// The violations of `layer` that are reached through a crate of the project.
///
/// `manifest_dir` is where the layer's manifest is, and `only` limits the first step to
/// the dependencies the layer names: a lite module has one manifest for its five layers.
/// What the layer names itself is not reported again.
pub(super) fn check(
    root: &Path,
    module: &str,
    layer: &str,
    manifest_dir: &Path,
    only: Option<&[String]>,
) -> Vec<Violation> {
    let workspace = parse(&root.join("Cargo.toml")).unwrap_or_default();
    let start = format!("{module}::{layer}");
    let all = BTreeSet::new();
    let mut queue: VecDeque<(Edge, Vec<String>)> =
        edges(&workspace, root, manifest_dir, &all, true)
            .into_iter()
            .filter(|e| only.is_none_or(|names| names.contains(&e.package.replace('_', "-"))))
            .map(|e| (e, vec![start.clone()]))
            .collect();

    let mut found: Vec<Violation> = Vec::new();
    let mut reported = BTreeSet::new();
    let mut visited = BTreeSet::new();
    while let Some((edge, mut path)) = queue.pop_front() {
        let dep = edge.package.as_str();
        path.push(dep.to_owned());
        if path.len() > 2 {
            let reason = forbidden_layer_dep(module, layer, dep);
            let rule = if reason.is_some() {
                "layer-dependency"
            } else {
                "data-layer-neutrality"
            };
            let reason = reason.or_else(|| {
                is_data_layer_dep(dep)
                    .then(|| format!("`{layer}` must name no data-layer crate, not `{dep}`"))
            });
            if let Some(reason) = reason {
                if reported.insert(dep.to_owned()) {
                    found.push(Violation {
                        rule,
                        module: start.clone(),
                        message: format!("{reason} (reached by {})", path.join(" -> ")),
                    });
                }
                continue;
            }
        }
        // A layer crate is held to its own rule, and the framework is not the project's.
        let Some(dir) = edge.dir else { continue };
        if layer_suffix(dep).is_some() || dep == "seiva" || dep.starts_with("seiva-") {
            continue;
        }
        if visited.insert((
            dir.canonicalize().unwrap_or_else(|_| dir.clone()),
            edge.features.clone(),
            edge.default_features,
        )) {
            for next in edges(
                &workspace,
                root,
                &dir,
                &edge.features,
                edge.default_features,
            ) {
                queue.push_back((next, path.clone()));
            }
        }
    }
    found
}

fn parse(manifest: &Path) -> Option<toml::Table> {
    toml::from_str(&std::fs::read_to_string(manifest).ok()?).ok()
}

/// The dependencies of the crate in `dir` that are on with these features.
fn edges(
    workspace: &toml::Table,
    root: &Path,
    dir: &Path,
    features: &BTreeSet<String>,
    default_features: bool,
) -> Vec<Edge> {
    let Some(manifest) = parse(&dir.join("Cargo.toml")) else {
        return Vec::new();
    };
    let on = Enabled::of(&manifest, features, default_features);
    let targets = manifest
        .get("target")
        .and_then(toml::Value::as_table)
        .into_iter()
        .flat_map(|t| t.values().filter_map(toml::Value::as_table));
    let empty = toml::Value::Table(toml::Table::new());
    let shared = workspace
        .get("workspace")
        .and_then(|w| w.get("dependencies"))
        .unwrap_or(&empty);

    let mut out = Vec::new();
    for section in std::iter::once(&manifest).chain(targets) {
        let Some(deps) = section.get("dependencies").and_then(toml::Value::as_table) else {
            continue;
        };
        for (key, spec) in deps {
            if spec.get("optional").and_then(toml::Value::as_bool) == Some(true)
                && !on.deps.contains(key)
            {
                continue;
            }
            // `workspace = true` takes the path and the package from the root manifest.
            let inherits = spec.get("workspace").and_then(toml::Value::as_bool) == Some(true);
            let (source, base) = if inherits {
                (shared.get(key).unwrap_or(&empty), root)
            } else {
                (spec, dir)
            };
            let text = |name: &str| source.get(name).and_then(toml::Value::as_str);
            let mut wanted: BTreeSet<String> = [spec, source]
                .iter()
                .filter_map(|s| s.get("features")?.as_array())
                .flatten()
                .filter_map(|f| f.as_str().map(str::to_owned))
                .collect();
            wanted.extend(
                on.dep_features
                    .iter()
                    .filter(|(dep, _)| dep == key)
                    .map(|(_, feature)| feature.clone()),
            );
            out.push(Edge {
                package: text("package").unwrap_or(key).to_owned(),
                dir: text("path").map(|path| base.join(path)),
                features: wanted,
                default_features: source
                    .get("default-features")
                    .and_then(toml::Value::as_bool)
                    != Some(false),
            });
        }
    }
    out
}

/// What a crate's features turn on, as cargo reads them.
#[derive(Default)]
struct Enabled {
    /// Optional dependencies.
    deps: BTreeSet<String>,
    /// `(dependency, feature)` from `dep/feature`.
    dep_features: BTreeSet<(String, String)>,
}

impl Enabled {
    fn of(manifest: &toml::Table, asked: &BTreeSet<String>, default: bool) -> Self {
        let declared = manifest.get("features").and_then(toml::Value::as_table);
        let mut on = Self::default();
        let mut seen = BTreeSet::new();
        let mut queue: Vec<String> = asked.iter().cloned().collect();
        if default {
            queue.push("default".to_owned());
        }
        while let Some(name) = queue.pop() {
            if !seen.insert(name.clone()) {
                continue;
            }
            if let Some(dep) = name.strip_prefix("dep:") {
                on.deps.insert(dep.to_owned());
            } else if let Some((dep, feature)) = name.split_once('/') {
                // `dep?/feature` does not turn the dependency on.
                if !dep.ends_with('?') {
                    on.deps.insert(dep.to_owned());
                }
                on.dep_features
                    .insert((dep.trim_end_matches('?').to_owned(), feature.to_owned()));
            } else if let Some(list) = declared.and_then(|f| f.get(&name)?.as_array()) {
                queue.extend(list.iter().filter_map(|v| v.as_str().map(str::to_owned)));
            } else {
                // An optional dependency is a feature of its own name.
                on.deps.insert(name);
            }
        }
        on
    }
}
