//! Architecture fitness functions. First rule: the zero-trust contract check.
//!
//! The brief's rule, verbatim: a consumer declares `[[uses]]` and a provider
//! declares `[[allow]]`; the two must coincide or the build is refused, and
//! everything is denied by default. This module turns that into a check over a
//! set of [`ModuleManifest`]s so `seiva lint` can enforce it before anything
//! else. The check is pure (no I/O), so it is fully testable with fixtures; the
//! file scanning lives in [`lint_project`].
//!
//! This is the library behind the `cargo-seiva` cargo subcommand (`cargo seiva
//! lint`) and the `seiva lint` CLI command.

use crate::manifest::{ManifestError, ModuleManifest};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub mod lite;
mod reach;

/// A single contract violation found by the check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Violation {
    /// A stable kebab-case rule id, for suppression and tooling.
    pub rule: &'static str,
    /// The module the violation is attributed to (the consumer).
    pub module: String,
    /// A human-readable explanation.
    pub message: String,
}

/// The outcome of a contract check.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Report {
    /// How many modules were checked.
    pub modules_checked: usize,
    /// Every violation found, in a stable order.
    pub violations: Vec<Violation>,
}

impl Report {
    /// Whether the check passed (no violations).
    pub fn is_clean(&self) -> bool {
        self.violations.is_empty()
    }
}

/// Checks that every `[[uses]]` is matched by a provider's `[[allow]]`, that the
/// facade versions agree, and that module names are unique. Pure over the given
/// manifests; deterministic order out.
pub fn check_contracts(manifests: &[ModuleManifest]) -> Report {
    let mut violations = Vec::new();

    // Index by module name, reporting duplicates rather than silently dropping.
    let mut by_name: BTreeMap<&str, &ModuleManifest> = BTreeMap::new();
    for manifest in manifests {
        let name = manifest.module.name.as_str();
        if by_name.insert(name, manifest).is_some() {
            violations.push(Violation {
                rule: "duplicate-module-name",
                module: name.to_owned(),
                message: format!("module name `{name}` is declared more than once"),
            });
        }
    }

    for consumer in manifests {
        let consumer_name = consumer.module.name.as_str();
        for used in &consumer.uses {
            let Some(provider) = by_name.get(used.module.as_str()) else {
                violations.push(Violation {
                    rule: "uses-unknown-module",
                    module: consumer_name.to_owned(),
                    message: format!(
                        "uses module `{}`, which is not declared in the project",
                        used.module
                    ),
                });
                continue;
            };

            if provider.module.facade != used.facade {
                violations.push(Violation {
                    rule: "facade-version-mismatch",
                    module: consumer_name.to_owned(),
                    message: format!(
                        "uses `{}` facade `{}`, but `{}` exposes facade `{}`",
                        used.module, used.facade, used.module, provider.module.facade
                    ),
                });
            }

            // Everything is denied by default: the provider must have an
            // `[[allow]]` naming this consumer, and that entry must list every
            // method the consumer calls.
            let allowed: Vec<&str> = provider
                .allow
                .iter()
                .filter(|a| a.caller == consumer_name)
                .flat_map(|a| a.methods.iter().map(String::as_str))
                .collect();

            let has_allow_entry = provider.allow.iter().any(|a| a.caller == consumer_name);
            if !has_allow_entry {
                violations.push(Violation {
                    rule: "uses-without-allow",
                    module: consumer_name.to_owned(),
                    message: format!(
                        "uses `{}`, but `{}` does not `[[allow]]` caller `{}`",
                        used.module, used.module, consumer_name
                    ),
                });
                continue;
            }

            for method in &used.methods {
                if !allowed.contains(&method.as_str()) {
                    violations.push(Violation {
                        rule: "method-not-allowed",
                        module: consumer_name.to_owned(),
                        message: format!(
                            "calls `{}::{}`, which `{}` does not allow `{}` to call",
                            used.module, method, used.module, consumer_name
                        ),
                    });
                }
            }
        }
    }

    Report {
        modules_checked: manifests.len(),
        violations,
    }
}

// --- fitness function 2: the layer dependency rule -------------------------

/// The five layer crate suffixes, outermost-last. A module's crates are named
/// `<module>-<layer>`, and the dependency rule between them is enforced by the
/// crate graph (the compiler); this fitness function catches a `Cargo.toml` that
/// declares a forbidden dependency before the compiler would even see the import.
pub const LAYERS: [&str; 5] = [
    "facade",
    "domain",
    "application",
    "infrastructure",
    "interface",
];

/// One module's layer crates and the dependency crate names each declares. Kept
/// separate from I/O so [`check_layers`] is testable with fixtures.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModuleLayers {
    pub module: String,
    /// Layer name (`"domain"`, …) → the dependency crate names in its Cargo.toml and,
    /// for a layer that may depend on `seiva`, the framework modules its source names
    /// (`seiva::http`), which the manifest cannot tell apart (ADR 0061, decision 5).
    pub layers: BTreeMap<String, Vec<String>>,
}

/// The layer `<module>-<layer>` a dependency crate belongs to, if any.
fn layer_suffix(dep: &str) -> Option<&'static str> {
    LAYERS.iter().copied().find(|l| {
        dep.len() > l.len() + 1
            && dep.ends_with(l)
            && dep.as_bytes()[dep.len() - l.len() - 1] == b'-'
    })
}

/// Whether a dependency is a DORM crate (the data layer).
fn is_dorm(dep: &str) -> bool {
    dep == "dorm" || dep.starts_with("dorm-")
}

/// Whether a dependency is a Seiva data-adapter crate: `seiva-persistence` (ADR 0062), or
/// one of the `seiva-data-*` it replaces, which a project may still have. They bind the
/// ports to a concrete backend and belong in `infrastructure`, never in
/// `application`/`domain`.
fn is_data_adapter(dep: &str) -> bool {
    dep == "seiva-persistence" || dep.starts_with("seiva-data-")
}

/// Whether a dependency is a known ORM or raw SQL-driver crate — a data-layer
/// concern the pure layers must never name (ADR 0030). Matched by crate name so it
/// works even when the adapter crate is excluded from the workspace (the reference
/// adapters are): the lint reads dependency *names*, not the resolved graph.
fn is_orm_crate(dep: &str) -> bool {
    // Exact ORM/driver crates plus their sub-crates (`sqlx-postgres`,
    // `sea-orm-migration`, `diesel_migrations`, …) via a prefix on the family.
    const ORM_FAMILIES: [&str; 11] = [
        "sqlx",
        "sea-orm",
        "sea_orm",
        "diesel",
        "tokio-postgres",
        "postgres",
        "rusqlite",
        "mysql",
        "mysql_async",
        "rbatis",
        "rbdc",
    ];
    ORM_FAMILIES.iter().any(|fam| {
        dep == *fam || dep.starts_with(&format!("{fam}-")) || dep.starts_with(&format!("{fam}_"))
    })
}

/// Whether a dependency is any data-layer crate the pure layers must not name:
/// DORM, a Seiva data adapter, or a third-party ORM/driver.
fn is_data_layer_dep(dep: &str) -> bool {
    is_dorm(dep) || is_data_adapter(dep) || is_orm_crate(dep)
}

/// Whether a dependency is a transport: a Seiva transport crate or the server
/// stack under one. `facade`, `domain` and `application` may name none of them.
fn is_transport_dep(dep: &str) -> bool {
    matches!(dep, "axum" | "axum-core" | "hyper" | "tonic" | "tower")
}

/// The modules of `seiva` that are the data layer: `infrastructure` binds them, and no
/// other layer names one (ADR 0061, decision 5). `seiva_modules_are_classified` fails
/// when `seiva` gains a module nobody has placed on one side or the other. `sqlx` is the
/// deprecated path of `persistence::sqlx`.
pub const DATA_MODULES: [&str; 4] = ["persistence", "sqlx", "ambient_tx", "orm"];

/// The layers that depend on `seiva`, so that only their source says which part of it
/// they use.
const FRAMEWORK_LAYERS: [&str; 2] = ["infrastructure", "interface"];

/// The reason, if any, that `layer` of `module` may not depend on `dep`
/// (Clean-Architecture dependency rule; ADR 0003 of the Seiva repo).
fn forbidden_layer_dep(module: &str, layer: &str, dep: &str) -> Option<String> {
    let suffix = layer_suffix(dep);
    match layer {
        // Depends only on shared kernel types.
        "domain" => (dep == "seiva"
            || dep == "seiva-core"
            || is_dorm(dep)
            || is_transport_dep(dep)
            || suffix.is_some())
        .then(|| format!("`domain` depends only on shared kernel types, not `{dep}`")),
        // The public contract: shared kernel + `seiva-core` only, and no
        // transport — the same contract drives HTTP, gRPC and MCP, so naming one
        // of them would drag it into every caller. The request context `Ctx`,
        // `Problem` and `Validate` live in `seiva-core` (ADR 0003, amended
        // 2026-12-22), so a facade never needs the HTTP crate to name them.
        "facade" => {
            if dep == "seiva" {
                Some(
                    "`facade` is the public contract and must not depend on `seiva`: \
                     `#[facade]`, `WireSchema`, `Ctx` and `Problem` are in `seiva-core`"
                        .to_owned(),
                )
            } else if is_transport_dep(dep) {
                Some(format!(
                    "`facade` is the public contract and must name no transport, not `{dep}`: \
                     take `Ctx`, `Problem` and `Validate` from `seiva-core`"
                ))
            } else {
                (is_dorm(dep)
                    || matches!(
                        suffix,
                        Some("domain" | "application" | "infrastructure" | "interface")
                    ))
                .then(|| format!("`facade` is the public contract and must not depend on `{dep}`"))
            }
        }
        // Use cases + ports: its own domain/facade and `seiva-core`; never the
        // framework runtime, the data layer, lower layers, or another module.
        "application" => {
            if dep == "seiva" || is_dorm(dep) {
                Some(format!(
                    "`application` stays free of the framework runtime and the data layer, not `{dep}`"
                ))
            } else if is_transport_dep(dep) {
                Some(format!(
                    "`application` stays free of the transport, not `{dep}`: a use case does not \
                     know who calls it, so HTTP belongs in `interface`"
                ))
            } else if matches!(suffix, Some("infrastructure" | "interface")) {
                Some(format!(
                    "`application` must not depend on the lower layer `{dep}`"
                ))
            } else if matches!(suffix, Some("domain" | "facade"))
                && dep != format!("{module}-domain")
                && dep != format!("{module}-facade")
            {
                Some(format!(
                    "`application` may use only its own domain and facade, not another module's `{dep}`"
                ))
            } else {
                None
            }
        }
        // Adapters: may reach application/domain, the data layer and other
        // modules' facades, but never the interface layer.
        "infrastructure" => matches!(suffix, Some("interface")).then(|| {
            format!("`infrastructure` must not depend on the `interface` layer (`{dep}`)")
        }),
        // Transport: application + facade; never infrastructure or domain, nor the
        // data layer inside the framework crate.
        "interface" => match suffix {
            Some(lower @ ("infrastructure" | "domain")) => Some(format!(
                "`interface` must not depend on `{dep}` (the {lower} layer)"
            )),
            _ => dep
                .strip_prefix("seiva::")
                .is_some_and(|m| DATA_MODULES.contains(&m))
                .then(|| {
                    format!(
                        "`interface` must not name the data layer (`{dep}`): bind it in \
                         `infrastructure` and reach it through `application`"
                    )
                }),
        },
        _ => None,
    }
}

/// Checks the layer dependency rule over a set of modules. Pure; deterministic.
pub fn check_layers(modules: &[ModuleLayers]) -> Vec<Violation> {
    let mut violations = Vec::new();
    for m in modules {
        for (layer, deps) in &m.layers {
            for dep in deps {
                if let Some(message) = forbidden_layer_dep(&m.module, layer, dep) {
                    violations.push(Violation {
                        rule: "layer-dependency",
                        module: format!("{}::{layer}", m.module),
                        message,
                    });
                }
            }
        }
    }
    violations
}

/// The layers the data-layer-neutrality rule reads. `application` and `domain` are
/// the Clean-Architecture core — coding against a concrete backend there is the sin
/// the ports exist to prevent. `facade` is included as the published contract /
/// inbound port (the single source of OpenAPI + proto + routes): the wire DTOs are
/// already kept ORM-free by `WireSchema` (which rejects generics and demands each
/// field be `WireSchema`), so this is defence-in-depth — it makes the boundary's
/// ORM-freedom an explicit gate rather than an emergent property, catching a facade
/// that `depend`s on an ORM crate before a hand-written `impl WireSchema` could ever
/// leak a backend type onto the wire. `infrastructure` and `interface` are exempt:
/// the adapter layer legitimately binds the backend, and the transport shell only
/// maps it.
const NEUTRALITY_SCANNED_LAYERS: [&str; 3] = ["application", "domain", "facade"];

/// Checks the data-layer neutrality rule (ADR 0030): an `application`, `domain` or
/// `facade` crate must name no data-layer crate — not a Seiva data adapter
/// (`seiva-persistence`) and not an ORM/driver (`sqlx`, `sea-orm`, `diesel`,
/// `tokio-postgres`, …). The pure layers code against the ports in `seiva-core` and
/// their own repository port, and the contract is expressed in wire DTOs — never a
/// concrete backend. Pure; deterministic. The DORM-specific edge is also caught by
/// [`check_layers`]; this check is the broader neutrality gate that turns "don't
/// name an ORM" from a convention into a fitness function.
pub fn check_data_layer_neutrality(modules: &[ModuleLayers]) -> Vec<Violation> {
    let mut violations = Vec::new();
    for m in modules {
        for layer in NEUTRALITY_SCANNED_LAYERS {
            let Some(deps) = m.layers.get(layer) else {
                continue;
            };
            for dep in deps {
                if is_data_layer_dep(dep) {
                    violations.push(Violation {
                        rule: "data-layer-neutrality",
                        module: format!("{}::{layer}", m.module),
                        message: format!(
                            "`{layer}` must stay ORM-free and name no data-layer crate, not `{dep}` \
                             (ADR 0030): code against `seiva-core` and the module's repository port, \
                             and bind the backend in `infrastructure`"
                        ),
                    });
                }
            }
        }
    }
    violations
}

// --- fitness function 4: the tenant-scope policy (ADR 0029 BOLA) -----------

/// The audited opt-out marker that turns a deliberate, cross-tenant
/// `Scope::Global` from a lint error into a reviewable exception. A `Scope::Global`
/// on a line carrying this marker (or on the line directly below it) passes; the
/// set of marked sites **is** the maintenance allowlist, greppable with
/// `grep -rn 'seiva:allow-global'`.
pub const ALLOW_GLOBAL_MARKER: &str = "seiva:allow-global";

/// The literal a module's `application`/`domain` code must not pass unmarked — the
/// audited cross-tenant escape (SG1). Writing it into a tenant-owning use case is
/// the tenant-scope bypass BOLA is about.
const SCOPE_GLOBAL: &str = "Scope::Global";

/// The layers the scope-policy rule reads: `application` chooses the `Scope` it
/// hands `UnitOfWork::transaction`, `domain` must never name a scope at all, and
/// `interface` derives the scope from `&Ctx` — where a hand-written `Scope::Global`
/// (or a `ctx.scope().unwrap_or(Scope::Global)` fallback) is exactly the BOLA
/// fail-open the audit found, so it is scanned too. A doc or trailing-comment
/// mention is still ignored ([`line_uses_scope_global`] reads only the code slice).
/// `infrastructure` only maps the scope and stays exempt.
const SCOPE_SCANNED_LAYERS: [&str; 3] = ["application", "domain", "interface"];

/// One scanned source file of a module layer, kept separate from I/O so
/// [`check_scope_policy`] is testable with fixtures.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopeSource {
    /// The owning module's identity (its crate-name prefix).
    pub module: String,
    /// The layer the file belongs to (`"application"` / `"domain"`).
    pub layer: String,
    /// A path shown in the diagnostic.
    pub file: String,
    /// The file's text.
    pub text: String,
}

/// Whether `line` uses the `Scope::Global` literal in CODE, not in a comment or
/// doc-string. Only the slice before the first `//` is considered, so a `///` doc
/// reference to `` [`Scope::Global`] `` or a trailing `// … Scope::Global` comment
/// does not count — the deliberate heuristic ADR 0029 records.
fn line_uses_scope_global(line: &str) -> bool {
    let code = match line.find("//") {
        Some(i) => &line[..i],
        None => line,
    };
    code.contains(SCOPE_GLOBAL)
}

/// Whether the audited opt-out marker is present on `lines[idx]` or the line
/// directly above it, making a deliberate cross-tenant `Scope::Global` a reviewable
/// exception rather than a build error.
fn allowed_by_marker(lines: &[&str], idx: usize) -> bool {
    lines[idx].contains(ALLOW_GLOBAL_MARKER)
        || (idx > 0 && lines[idx - 1].contains(ALLOW_GLOBAL_MARKER))
}

/// Checks the tenant-scope policy (ADR 0029): a literal `Scope::Global` in a
/// module's `application`/`domain` layer is a violation unless it carries an
/// [`ALLOW_GLOBAL_MARKER`] opt-out. Pure; deterministic. **Fail-closed**: the
/// default for an unmarked `Scope::Global` is an error, not a pass, so a use case
/// that bypasses tenant isolation cannot sail past the gate on the honour system.
pub fn check_scope_policy(sources: &[ScopeSource]) -> Vec<Violation> {
    let mut violations = Vec::new();
    for src in sources {
        let lines: Vec<&str> = src.text.lines().collect();
        for (i, line) in lines.iter().enumerate() {
            if line_uses_scope_global(line) && !allowed_by_marker(&lines, i) {
                violations.push(Violation {
                    rule: "scope-policy",
                    module: format!("{}::{}", src.module, src.layer),
                    message: format!(
                        "{}:{}: a literal `Scope::Global` bypasses tenant isolation (ADR 0029 \
                         BOLA); derive the tenant `Scope` from `&Ctx` server-side (the `accounts` \
                         pattern), or, for a deliberate cross-tenant read, mark it with a \
                         `{ALLOW_GLOBAL_MARKER}` comment stating the reason",
                        src.file,
                        i + 1,
                    ),
                });
            }
        }
    }
    violations
}

/// Failure while scanning a project for module manifests.
#[derive(Debug, thiserror::Error)]
pub enum LintError {
    #[error("reading {path}: {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error(transparent)]
    Manifest(#[from] ManifestError),
}

/// Loads every `modules/<name>/module.toml` under `root` and runs the contract
/// check. A project with no `modules/` directory, or no manifests in it, yields
/// an empty clean report (0 modules checked) rather than an error.
pub fn lint_project(root: &Path) -> Result<Report, LintError> {
    let modules_dir = root.join("modules");
    let registered = std::fs::read_to_string(root.join("seiva.toml"))
        .ok()
        .map(|project| crate::scaffold::registered_modules(&project));
    // A registered module the scan below cannot find would leave every rule unread, which
    // must not look like passing them.
    let missing: Vec<Violation> = registered
        .iter()
        .flatten()
        .filter(|name| !modules_dir.join(name).join("module.toml").is_file())
        .map(|name| Violation {
            rule: "missing-manifest",
            module: name.clone(),
            message: format!(
                "seiva.toml registers [modules.{name}], but modules/{name}/module.toml does not \
                 exist, so its contract cannot be checked: write the manifest, or remove the \
                 registration"
            ),
        })
        .collect();
    if !modules_dir.is_dir() {
        return Ok(Report {
            violations: missing,
            ..Report::default()
        });
    }

    let mut manifests = Vec::new();
    let entries = std::fs::read_dir(&modules_dir).map_err(|source| LintError::Io {
        path: modules_dir.display().to_string(),
        source,
    })?;
    // Collect and sort for deterministic order regardless of filesystem order.
    let mut paths: Vec<_> = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|source| LintError::Io {
            path: modules_dir.display().to_string(),
            source,
        })?;
        let manifest_path = entry.path().join("module.toml");
        if manifest_path.is_file() {
            paths.push(manifest_path);
        }
    }
    paths.sort();
    let mut module_dirs = Vec::new();
    for path in paths {
        manifests.push(ModuleManifest::from_path(&path)?);
        // The manifest sits at modules/<dir>/module.toml; keep <dir> for the
        // layer scan, which reads modules/<dir>/<layer>/Cargo.toml.
        if let Some(dir) = path.parent().map(Path::to_path_buf) {
            module_dirs.push(dir);
        }
    }

    let mut report = check_contracts(&manifests);
    // Their layers are still there to read.
    let without_manifest = missing.iter().map(|v| modules_dir.join(&v.module));
    module_dirs.extend(without_manifest.filter(|dir| dir.is_dir()));
    report.violations.extend(missing);

    // A module on disk that seiva.toml does not register is served by nothing: it is
    // what a generator that stopped half-way leaves behind.
    if let Some(registered) = &registered {
        for dir in &module_dirs {
            let name = dir.file_name().unwrap_or_default().to_string_lossy();
            if !registered.iter().any(|m| *m == name) {
                report.violations.push(Violation {
                    rule: "unregistered-module",
                    module: name.clone().into_owned(),
                    message: format!(
                        "modules/{name} exists, but seiva.toml has no [modules.{name}], so \
                         nothing serves it: delete the directory and generate it again, or \
                         register it"
                    ),
                });
            }
        }
    }

    // Fitness function 2: the layer dependency rule, read from each module's
    // five layer-crate Cargo.toml files.
    let mut module_layers = Vec::new();
    let mut reached = Vec::new();
    for dir in &module_dirs {
        if let Some(scanned) = scan_one_module(dir)? {
            let layered = identity_is_layered(dir);
            for layer in reach::LAYERS_FOLLOWED {
                let Some(names) = scanned.layers.get(layer) else {
                    continue;
                };
                let (manifest_dir, only) = if layered {
                    (dir.join(layer), None)
                } else {
                    (dir.clone(), Some(names.as_slice()))
                };
                reached.extend(reach::check(
                    root,
                    &scanned.module,
                    layer,
                    &manifest_dir,
                    only,
                ));
            }
            module_layers.push(scanned);
        }
        // A lite module's code outside its five layers escapes the rule: report it.
        if !identity_is_layered(dir) {
            if let Some(lite) = lite::read_lite_module(dir)? {
                report.violations.extend(lite::check_lite_unlayered(&lite));
            }
        }
    }
    report.violations.extend(check_layers(&module_layers));
    report.violations.extend(reached);
    // Fitness function 3: data-layer neutrality (ADR 0030) — no ORM/adapter crate
    // named by `application`/`domain`.
    report
        .violations
        .extend(check_data_layer_neutrality(&module_layers));
    // Fitness function 4: the tenant-scope policy (ADR 0029) — no unmarked literal
    // `Scope::Global` in a module's `application`/`domain` layer.
    let scope_sources = scan_scope_sources(&modules_dir)?;
    report.violations.extend(check_scope_policy(&scope_sources));

    Ok(report)
}

/// Scans a directory whose immediate children are modules — each laid out as
/// `<module>/<layer>/Cargo.toml` — and returns the [`ModuleLayers`] for the layer
/// dependency rule, WITHOUT requiring a `module.toml` contract manifest.
///
/// This is what lets a CI gate run the layer rule over `examples/**` (SG2): the
/// canonical reference modules live there, not in a project's `modules/`, so
/// [`lint_project`] — which keys off `module.toml` — never saw them, and a layer
/// regression in an example passed green. A child directory with no layer crate
/// is skipped (e.g. a `shop/` grouping dir, scanned one level down by the caller).
///
/// # Errors
/// Returns [`LintError::Io`] if `modules_root` or a layer `Cargo.toml` cannot be read.
pub fn scan_module_layers(modules_root: &Path) -> Result<Vec<ModuleLayers>, LintError> {
    let read_err = |path: &Path| {
        let path = path.display().to_string();
        move |source| LintError::Io { path, source }
    };
    let mut dirs: Vec<PathBuf> = Vec::new();
    for entry in std::fs::read_dir(modules_root).map_err(read_err(modules_root))? {
        let entry = entry.map_err(read_err(modules_root))?;
        if entry.path().is_dir() {
            dirs.push(entry.path());
        }
    }
    dirs.sort(); // deterministic regardless of filesystem order

    let mut out = Vec::new();
    for dir in &dirs {
        if let Some(scanned) = scan_one_module(dir)? {
            out.push(scanned);
        }
    }
    Ok(out)
}

/// Scans one module directory (`<dir>/<layer>/Cargo.toml` for the five layers) into
/// a [`ModuleLayers`], or `None` when the directory holds no layer crate (a
/// grouping dir like `shop/`, scanned one level down by the caller).
///
/// The module's identity is taken from its crate PACKAGE NAMES, not the directory:
/// a grouped module in `examples/shop/orders/` has crates `shop-orders-<layer>`, so
/// keying off the directory (`orders`) would make the layer rule read its own
/// `shop-orders-domain` as "another module's" and false-positive. The identity is
/// the shared `<prefix>` of `<prefix>-<layer>`; the directory name is the fallback.
fn scan_one_module(dir: &Path) -> Result<Option<ModuleLayers>, LintError> {
    let read_err = |path: &Path| {
        let path = path.display().to_string();
        move |source| LintError::Io { path, source }
    };
    let mut layers = BTreeMap::new();
    let mut identity: Option<String> = None;
    for layer in LAYERS {
        let cargo = dir.join(layer).join("Cargo.toml");
        if cargo.is_file() {
            let text = std::fs::read_to_string(&cargo).map_err(read_err(&cargo))?;
            // The first layer that names itself `<prefix>-<layer>` fixes the module
            // identity for all five (they share the prefix).
            if identity.is_none() {
                identity = crate_name_prefix(&text, layer);
            }
            let mut names = cargo_dependency_names(&text);
            let src = dir.join(layer).join("src");
            if FRAMEWORK_LAYERS.contains(&layer) && src.is_dir() {
                let mut modules = std::collections::BTreeSet::new();
                for file in lite::rust_files(&src)? {
                    let source = std::fs::read_to_string(&file).map_err(read_err(&file))?;
                    modules.extend(lite::framework_modules(&source));
                }
                names.extend(modules);
            }
            layers.insert(layer.to_owned(), names);
        }
    }
    if layers.is_empty() {
        // No layer crate: a lite module (ADR 0058) keeps its five layers as Rust
        // modules of one crate, read from their source.
        return Ok(lite::read_lite_module(dir)?.map(|m| m.layers()));
    }
    let module = identity.unwrap_or_else(|| {
        dir.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default()
            .to_owned()
    });
    Ok(Some(ModuleLayers { module, layers }))
}

/// The `<prefix>` of a layer crate whose `package.name` is `<prefix>-<layer>` (e.g.
/// `shop-orders-domain` at layer `domain` → `shop-orders`). `None` if the manifest
/// is unparseable, has no `package.name`, or the name does not end in `-<layer>`.
fn crate_name_prefix(cargo_text: &str, layer: &str) -> Option<String> {
    let name = toml::from_str::<toml::Table>(cargo_text)
        .ok()?
        .get("package")?
        .get("name")?
        .as_str()?
        .to_owned();
    name.strip_suffix(&format!("-{layer}"))
        .map(ToOwned::to_owned)
}

/// The dependency crate names declared in a `Cargo.toml`'s `[dependencies]`
/// table (dev-/build-dependencies are not part of the layer rule). Best-effort:
/// an unparseable manifest yields no names rather than failing the whole lint —
/// the build would reject it anyway.
fn cargo_dependency_names(text: &str) -> Vec<String> {
    // Parse with serde (`toml::from_str`), NOT `str::parse::<toml::Value>()`:
    // in toml 0.9 `Value`'s `FromStr` no longer parses a document, so `.parse()`
    // silently yielded `Err` here and this scan returned no names at all — making
    // the layer rule and the data-layer-neutrality gate vacuous no-ops over real
    // files (the toml-0.9 trap recorded for `check_layers`). `from_str` parses.
    let Ok(root) = toml::from_str::<toml::Table>(text) else {
        return Vec::new();
    };
    match root.get("dependencies") {
        Some(toml::Value::Table(deps)) => deps.keys().cloned().collect(),
        _ => Vec::new(),
    }
}

/// Scans a directory whose immediate children are modules for the tenant-scope
/// policy (ADR 0029): reads the `application` and `domain` layer sources of each
/// module under `modules_root` into [`ScopeSource`]s. Mirrors [`scan_module_layers`]
/// (same traversal, same crate-name-prefix identity rule), so the caller scans
/// `examples/` and `examples/shop/` the same way it does for the layer rule. A
/// child directory with no scanned layer is skipped (a grouping dir like `shop/`).
///
/// # Errors
/// Returns [`LintError::Io`] if `modules_root` or a layer source cannot be read.
pub fn scan_scope_sources(modules_root: &Path) -> Result<Vec<ScopeSource>, LintError> {
    let read_err = |path: &Path| {
        let path = path.display().to_string();
        move |source| LintError::Io { path, source }
    };
    let mut dirs: Vec<PathBuf> = Vec::new();
    for entry in std::fs::read_dir(modules_root).map_err(read_err(modules_root))? {
        let entry = entry.map_err(read_err(modules_root))?;
        if entry.path().is_dir() {
            dirs.push(entry.path());
        }
    }
    dirs.sort(); // deterministic regardless of filesystem order

    let mut out = Vec::new();
    for dir in &dirs {
        out.extend(scan_one_module_scope(dir)?);
    }
    Ok(out)
}

/// Reads the `application`/`domain` sources of one module directory into
/// [`ScopeSource`]s. The module identity is its crate-name prefix (the same rule as
/// [`scan_one_module`], so a grouped `shop-orders` module is attributed to itself,
/// not to another module). A directory with no scanned layer yields no sources.
fn scan_one_module_scope(dir: &Path) -> Result<Vec<ScopeSource>, LintError> {
    let read_err = |path: &Path| {
        let path = path.display().to_string();
        move |source| LintError::Io { path, source }
    };
    // Module identity from the first layer manifest that names itself `<prefix>-<layer>`.
    let mut identity: Option<String> = None;
    for layer in LAYERS {
        let cargo = dir.join(layer).join("Cargo.toml");
        if cargo.is_file() && identity.is_none() {
            let text = std::fs::read_to_string(&cargo).map_err(read_err(&cargo))?;
            identity = crate_name_prefix(&text, layer);
        }
    }
    let module = identity.unwrap_or_else(|| {
        dir.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default()
            .to_owned()
    });

    let mut out = Vec::new();
    for layer in SCOPE_SCANNED_LAYERS {
        let src = dir.join(layer).join("src");
        if src.is_dir() {
            collect_rust_sources(&src, &module, layer, &mut out)?;
        }
    }
    if identity_is_layered(dir) {
        return Ok(out);
    }
    // A lite module (ADR 0058): the same layers, as `src/<layer>.rs` + `src/<layer>/`.
    if let Some(lite) = lite::read_lite_module(dir)? {
        for (layer, file, _, text) in lite.sources {
            if SCOPE_SCANNED_LAYERS.contains(&layer.as_str()) {
                out.push(ScopeSource {
                    module: lite.module.clone(),
                    layer,
                    file: file.display().to_string(),
                    text,
                });
            }
        }
    }
    Ok(out)
}

/// Whether `dir` holds at least one layer crate (`<dir>/<layer>/Cargo.toml`).
fn identity_is_layered(dir: &Path) -> bool {
    LAYERS
        .iter()
        .any(|layer| dir.join(layer).join("Cargo.toml").is_file())
}

/// Recursively collects every `.rs` file under `dir` into `out` as a [`ScopeSource`]
/// for the given module/layer. Deterministic order (entries sorted).
fn collect_rust_sources(
    dir: &Path,
    module: &str,
    layer: &str,
    out: &mut Vec<ScopeSource>,
) -> Result<(), LintError> {
    let read_err = |path: &Path| {
        let path = path.display().to_string();
        move |source| LintError::Io { path, source }
    };
    let mut entries: Vec<PathBuf> = Vec::new();
    for entry in std::fs::read_dir(dir).map_err(read_err(dir))? {
        entries.push(entry.map_err(read_err(dir))?.path());
    }
    entries.sort();
    for path in &entries {
        if path.is_dir() {
            collect_rust_sources(path, module, layer, out)?;
        } else if path.extension().and_then(|e| e.to_str()) == Some("rs") {
            let text = std::fs::read_to_string(path).map_err(read_err(path))?;
            out.push(ScopeSource {
                module: module.to_owned(),
                layer: layer.to_owned(),
                file: path.display().to_string(),
                text,
            });
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// ADR 0056 D3 — the two publication rules, as a gate rather than a habit.
// ---------------------------------------------------------------------------

/// One crate of the workspace, as the publication rules need to see it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CratePublication {
    /// The package name.
    pub name: String,
    /// Its manifest, relative to the workspace root, for an error message a
    /// reader can act on.
    pub manifest: String,
    /// Whether `publish = false` is set.
    pub unpublishable: bool,
    /// Path dependencies, as `(dependency name, path as written)`.
    pub path_deps: Vec<(String, String)>,
    /// Dependency names declared against a git revision.
    pub git_deps: Vec<String>,
}

impl CratePublication {
    /// Reads a manifest's publication facts from its TOML text.
    ///
    /// Dev-dependencies are **excluded on purpose**: they are not part of what an
    /// application depends on at compile time, and `cargo publish` does not
    /// require them to be published. A crate whose *dev*-dependency is a
    /// `publish = false` path publishes perfectly well, so flagging it would be a
    /// false positive — which is how a gate gets switched off.
    ///
    /// Measured, because the reason turned out to be sharper than the principle:
    /// adding `dev-dependencies` to this list makes the gate report seven
    /// violations across `seiva-data-sqlx`, `seiva-grpc`, `seiva-openapi` and
    /// `seiva-server` — all of them dev-dependencies on `examples/notes/*` and
    /// `examples/accounts/*`, which are module crates outside `crates/` and so
    /// resolve to nothing. Those are correct test fixtures and a published crate
    /// is none the worse for them.
    ///
    /// # Errors
    ///
    /// [`LintError`] when the TOML does not parse.
    pub fn from_manifest(manifest: &str, text: &str) -> Result<Self, LintError> {
        let value: toml::Value = toml::from_str(text).map_err(|source| ManifestError::Parse {
            path: manifest.to_owned(),
            source,
        })?;

        let package = value.get("package");
        let name = package
            .and_then(|p| p.get("name"))
            .and_then(toml::Value::as_str)
            .unwrap_or_default()
            .to_string();
        let unpublishable = package
            .and_then(|p| p.get("publish"))
            .and_then(toml::Value::as_bool)
            .is_some_and(|publish| !publish);

        let mut path_deps = Vec::new();
        let mut git_deps = Vec::new();
        for table in ["dependencies", "build-dependencies"] {
            let Some(deps) = value.get(table).and_then(toml::Value::as_table) else {
                continue;
            };
            for (dep, spec) in deps {
                let Some(spec) = spec.as_table() else {
                    continue;
                };
                if let Some(path) = spec.get("path").and_then(toml::Value::as_str) {
                    path_deps.push((dep.clone(), path.to_string()));
                }
                if spec.contains_key("git") {
                    git_deps.push(dep.clone());
                }
            }
        }
        path_deps.sort();
        git_deps.sort();

        Ok(Self {
            name,
            manifest: manifest.to_string(),
            unpublishable,
            path_deps,
            git_deps,
        })
    }
}

/// Checks ADR 0056's two publication rules over `crates`.
///
/// 1. **A published crate may not depend on a path that is `publish = false`.**
///    `cargo publish` would fail at the registry, but only once someone tried —
///    which is months after the dependency was added.
/// 2. **A published crate may not depend on a git revision.** crates.io refuses
///    a git dependency outright, so such a crate is unpublishable whatever its
///    own `publish` key says.
///
/// Both are stated in the ADR as gateable, and the ADR says why: `seiva-data-dorm`
/// broke neither and was still marked unpublishable by hand. A habit marks the
/// wrong crates and misses the right ones.
///
/// A path dependency is resolved by matching its trailing component against the
/// other crates' names, which is what this workspace's layout guarantees
/// (`crates/<name>`, `adapters/<name>`); an unresolvable path is reported rather than ignored, since
/// a gate that silently skips what it cannot resolve is a gate that stops working
/// the first time someone reorganises a directory.
#[must_use]
pub fn check_publication_rules(crates: &[CratePublication]) -> Vec<Violation> {
    let mut violations = Vec::new();

    for subject in crates.iter().filter(|c| !c.unpublishable) {
        for dep in &subject.git_deps {
            violations.push(Violation {
                rule: "publication-git-dependency",
                module: subject.name.clone(),
                message: format!(
                    "{} is published but depends on `{dep}` by git revision; \
                     crates.io refuses a git dependency, so this crate cannot be \
                     published at all ({})",
                    subject.name, subject.manifest
                ),
            });
        }

        for (dep, path) in &subject.path_deps {
            let Some(target) = crates.iter().find(|c| c.name == *dep) else {
                violations.push(Violation {
                    rule: "publication-unresolved-path",
                    module: subject.name.clone(),
                    message: format!(
                        "{} depends on `{dep}` at path `{path}`, which matches no crate \
                         in this workspace; the gate cannot tell whether that crate is \
                         publishable ({})",
                        subject.name, subject.manifest
                    ),
                });
                continue;
            };
            if target.unpublishable {
                violations.push(Violation {
                    rule: "publication-unpublishable-path",
                    module: subject.name.clone(),
                    message: format!(
                        "{} is published but depends on `{dep}`, which is `publish = false` \
                         ({})",
                        subject.name, subject.manifest
                    ),
                });
            }
        }
    }

    violations
}

/// Reads every `*/Cargo.toml` under `roots`, relative to the workspace root.
///
/// # Errors
///
/// [`LintError`] on an unreadable directory or a manifest that does not parse.
pub fn scan_crate_publication(
    workspace_root: &Path,
    roots: &[&str],
) -> Result<Vec<CratePublication>, LintError> {
    let mut found = Vec::new();
    for root in roots {
        let dir = workspace_root.join(root);
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let manifest = entry.path().join("Cargo.toml");
            if !manifest.is_file() {
                continue;
            }
            let text = std::fs::read_to_string(&manifest).map_err(|source| LintError::Io {
                path: manifest.display().to_string(),
                source,
            })?;
            let relative = format!("{root}/{}/Cargo.toml", entry.file_name().to_string_lossy());
            found.push(CratePublication::from_manifest(&relative, &text)?);
        }
    }
    found.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(found)
}

// ---------------------------------------------------------------------------
// ADR 0056 D2 — the core layer stays pure.
// ---------------------------------------------------------------------------

/// Which side of ADR 0056 D2's line a crate declares itself on.
///
/// Declared, not derived: the *rule* ("reaches no runtime, transport or driver")
/// is satisfied by far more crates than the *taxonomy* ("the ports, the
/// wire-contract types, and the cross-cutting values … Nothing else") admits, so
/// membership is a statement a maintainer makes and this gate checks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CrateLayer {
    /// `[package.metadata.seiva] layer = "core"`.
    Core,
    /// `layer = "satellite"`: it may touch the world, and the core may not
    /// depend on it.
    Satellite,
    /// No declaration. Not an offence: most crates have not been classified, and
    /// a gate that demanded a key on every manifest would be a gate somebody
    /// turns off.
    Undeclared,
    /// A `layer` key with a value that is neither. An offence: a typo silently
    /// means "undeclared", which is how a crate leaves the core without anybody
    /// deciding that it should.
    Unknown(&'static str),
}

/// A crate's D2 declaration and the dependencies that decide whether it holds.
#[derive(Clone, Debug)]
pub struct CrateLayering {
    /// The package name.
    pub name: String,
    /// Its manifest, relative to the workspace root.
    pub manifest: String,
    /// What it declares itself to be.
    pub layer: CrateLayer,
    /// Every normal and build dependency, **including optional ones**, by name.
    ///
    /// Optional dependencies count: "core unless you enable this feature" is not
    /// core, and a gate that measured only the default features would pass a
    /// crate that reaches `tokio` the moment a product turns a feature on.
    ///
    /// Dev-dependencies do **not** count. A crate whose tests drive an async
    /// runtime links none of it into a product, and counting them would
    /// disqualify every crate with a `#[tokio::test]` — which is every crate
    /// here, making the gate useless on its first run.
    pub deps: Vec<String>,
}

impl CrateLayering {
    /// Reads a manifest's D2 facts.
    ///
    /// `workspace_deps` maps a name in the root's `[workspace.dependencies]` to
    /// itself; a member writing `seiva-core = { workspace = true }` names no
    /// path of its own, so without this the dependency would be invisible.
    ///
    /// # Errors
    ///
    /// [`LintError`] when the TOML does not parse.
    pub fn from_manifest(manifest: &str, text: &str) -> Result<Self, LintError> {
        let value: toml::Value = toml::from_str(text).map_err(|source| ManifestError::Parse {
            path: manifest.to_owned(),
            source,
        })?;

        let package = value.get("package");
        let name = package
            .and_then(|p| p.get("name"))
            .and_then(toml::Value::as_str)
            .unwrap_or_default()
            .to_string();

        let layer = match package
            .and_then(|p| p.get("metadata"))
            .and_then(|m| m.get("seiva"))
            .and_then(|s| s.get("layer"))
            .and_then(toml::Value::as_str)
        {
            None => CrateLayer::Undeclared,
            Some("core") => CrateLayer::Core,
            Some("satellite") => CrateLayer::Satellite,
            Some(_) => CrateLayer::Unknown("layer"),
        };

        let mut deps = Vec::new();
        for table in ["dependencies", "build-dependencies"] {
            let Some(table) = value.get(table).and_then(toml::Value::as_table) else {
                continue;
            };
            for (dep, spec) in table {
                // `{ package = "x" }` renames: the crate that is linked is `x`,
                // and the forbidden list names real crates.
                let real = spec
                    .as_table()
                    .and_then(|t| t.get("package"))
                    .and_then(toml::Value::as_str)
                    .unwrap_or(dep.as_str());
                deps.push(real.to_owned());
            }
        }
        deps.sort();
        deps.dedup();

        Ok(Self {
            name,
            manifest: manifest.to_string(),
            layer,
            deps,
        })
    }
}

/// The `[features]` table of a manifest, as `(name, items)`.
///
/// Cargo lets an array span lines, and a reader that works line by line gets
/// both halves of this gate wrong: a multi-line `default = [...]` makes every
/// feature it turns on look optional, and a multi-line `testing = ["resolve"]`
/// loses the arrow that covers `resolve`. Neither shape was in this workspace
/// when the rule was written — `seiva::observability`'s `tracing` is multi-line
/// but implies nothing — which is exactly why it is read properly here instead
/// of waiting for the first false positive to teach somebody to ignore the gate.
fn features_table(manifest: &str) -> Vec<(String, Vec<String>)> {
    let Some(section) = manifest.split("\n[features]").nth(1) else {
        return Vec::new();
    };
    // A `[` at the start of a line opens the next table; one inside an array does not.
    let section: String = section
        .lines()
        .take_while(|line| !line.starts_with('['))
        .collect::<Vec<_>>()
        .join("\n");

    let mut table = Vec::new();
    let mut pending: Option<(String, String)> = None;
    for line in section.lines() {
        let trimmed = line.trim();
        if let Some((name, text)) = pending.as_mut() {
            text.push_str(trimmed);
            if trimmed.contains(']') {
                let items = text
                    .split('"')
                    .skip(1)
                    .step_by(2)
                    .map(str::to_owned)
                    .collect();
                table.push((name.clone(), items));
                pending = None;
            }
            continue;
        }
        if trimmed.starts_with('#') {
            continue;
        }
        let Some((name, value)) = trimmed.split_once('=') else {
            continue;
        };
        let name = name.trim();
        if name.is_empty()
            || !name
                .chars()
                .all(|c| c.is_alphanumeric() || c == '-' || c == '_')
        {
            continue;
        }
        if value.contains(']') {
            let items = value
                .split('"')
                .skip(1)
                .step_by(2)
                .map(str::to_owned)
                .collect();
            table.push((name.to_owned(), items));
        } else {
            pending = Some((name.to_owned(), value.to_owned()));
        }
    }
    table
}

/// Reads the non-default features a manifest declares.
///
/// A feature is non-default when it is declared in `[features]`, is not
/// `default` itself, and is not reached from `default`'s own list.
#[must_use]
pub fn non_default_features(manifest: &str) -> Vec<String> {
    let table = features_table(manifest);
    let default: Vec<String> = table
        .iter()
        .find(|(name, _)| name == "default")
        .map(|(_, items)| items.clone())
        .unwrap_or_default();
    let mut declared: Vec<String> = table
        .into_iter()
        .map(|(name, _)| name)
        .filter(|name| name != "default" && !default.contains(name))
        .collect();
    declared.sort();
    declared
}

/// The features each feature of a manifest turns on in its own crate.
///
/// `--features testing` on a crate whose `testing = ["resolve"]` enables
/// `resolve` too, and a gate that does not follow that calls a covered feature
/// a hole. Entries naming another crate (`dep:…`, `other/feat`) are not this
/// crate's features and are left out.
#[must_use]
pub fn feature_implications(manifest: &str) -> Vec<(String, Vec<String>)> {
    features_table(manifest)
        .into_iter()
        .map(|(name, items)| {
            let implied = items
                .into_iter()
                .filter(|item| !item.contains(':') && !item.contains('/'))
                .collect();
            (name, implied)
        })
        .collect()
}

/// Everything `seeds` turns on in this crate, the seeds included.
#[must_use]
pub fn feature_closure(manifest: &str, seeds: &[String]) -> Vec<String> {
    let implications = feature_implications(manifest);
    let mut reached: Vec<String> = seeds.to_vec();
    let mut index = 0;
    while index < reached.len() {
        let current = reached[index].clone();
        index += 1;
        if let Some((_, implied)) = implications.iter().find(|(name, _)| *name == current) {
            for next in implied {
                if !reached.contains(next) {
                    reached.push(next.clone());
                }
            }
        }
    }
    reached.sort();
    reached.dedup();
    reached
}

/// Every workspace member that declares a non-default feature must be tested
/// with it somewhere in the workflow.
///
/// `cargo test --workspace` builds each member with its DEFAULT features, so a
/// test behind an optional feature is compiled out and the suite reports green
/// having never run it. Measured in this repository before the rule existed:
/// `seiva-messaging` ran 2 of its 10 tests, `seiva-cli` 55 of 60 and
/// `seiva-grpc` 8 of 10 — fifteen tests that existed, passed, and that nothing
/// in CI ran.
///
/// A crate counts as covered when some `cargo test` line names it with
/// `--all-features`, when a `--features` argument names the feature (bare or as
/// `crate/feature`), or when the crate appears in a `for crate in …` list of a
/// step whose body runs `cargo test -p "$crate" --all-features`. That last form
/// matters: a gate that only reads literal paths cannot see a loop variable, and
/// would call a covered crate a hole.
#[must_use]
pub fn check_optional_features_are_tested(
    workflow: &str,
    ci: &str,
    members: &[(String, String)],
) -> Vec<Violation> {
    let test_lines: Vec<&str> = ci
        .lines()
        .map(str::trim)
        .filter(|l| !l.starts_with('#') && l.contains("cargo test"))
        .collect();

    // Crates tested with every feature, named outright on a `cargo test` line.
    let mut all_features: Vec<String> = Vec::new();
    for line in &test_lines {
        if !line.contains("--all-features") {
            continue;
        }
        let mut rest = *line;
        while let Some(at) = rest.find("-p ") {
            rest = &rest[at + 3..];
            let name = rest
                .split_whitespace()
                .next()
                .unwrap_or("")
                .trim_matches('"');
            if !name.is_empty() {
                all_features.push(name.to_owned());
            }
        }
    }

    // The loop form: `for crate in a b c; do … cargo test -p "$crate" --all-features`.
    if ci.contains(r#"cargo test -p "$crate" --all-features"#) {
        for block in ci.split("for crate in ").skip(1) {
            let list = block.split("; do").next().unwrap_or("");
            for word in list.split_whitespace() {
                let word = word.trim_end_matches('\\');
                if !word.is_empty() && word != "do" {
                    all_features.push(word.to_owned());
                }
            }
        }
    }

    // Features named one by one.
    let mut named: Vec<String> = Vec::new();
    for line in &test_lines {
        let mut rest = *line;
        while let Some(at) = rest.find("--features") {
            rest = &rest[at + "--features".len()..];
            let arg = rest
                .trim_start_matches([' ', '='])
                .split_whitespace()
                .next()
                .unwrap_or("");
            for item in arg.split(',') {
                if !item.is_empty() {
                    named.push(item.to_owned());
                }
            }
        }
    }

    let mut violations = Vec::new();
    for (crate_name, manifest) in members {
        if all_features.contains(crate_name) {
            continue;
        }
        // What the `--features` arguments turn on in THIS crate, including what
        // those features turn on in turn.
        let prefix = format!("{crate_name}/");
        let seeds: Vec<String> = named
            .iter()
            .filter(|item| !item.contains('/') || item.starts_with(&prefix))
            .map(|item| item.trim_start_matches(&prefix).to_owned())
            .collect();
        let enabled = feature_closure(manifest, &seeds);
        for feature in non_default_features(manifest) {
            if enabled.contains(&feature) {
                continue;
            }
            violations.push(Violation {
                rule: "optional-feature-never-tested",
                module: crate_name.clone(),
                message: format!(
                    "{crate_name} declares the non-default feature `{feature}`, and no                      `cargo test` step of {workflow} enables it: `cargo test --workspace`                      builds this crate with its default features, so any test behind                      `{feature}` is compiled out and the green suite never ran it. Add                      `{crate_name}` to the all-features step, or name                      `{crate_name}/{feature}` in a `--features` argument."
                ),
            });
        }
    }

    violations
        .sort_by(|a, b| (a.rule, &a.module, &a.message).cmp(&(b.rule, &b.module, &b.message)));
    violations
}

/// Finds `run:` steps whose shell pipes a command whose failure would be lost.
///
/// `workflow` is the file's path, for the message, and `text` its contents.
///
/// # The defect this exists for
///
/// GitHub's default shell for a `run:` step on Linux is `bash -e`, **without**
/// `pipefail`. So `cargo test … | tee out.log` exits with `tee`'s status, which
/// is zero whatever the tests did, and a step that greps the log afterwards
/// covers only the test names it happens to name. Measured on this machine:
/// `bash -e -c 'false | tee /dev/null'` gives 0; the same with `-o pipefail`
/// gives 1.
///
/// A step is clean if its block says `pipefail` anywhere, or if it declares
/// `shell: bash`, which GitHub runs as `bash --noprofile --norc -eo pipefail`.
///
/// # What it reads
///
/// Steps are split on the `- name:` / `- uses:` lines at the file's step
/// indentation, and a pipe is a `|` with a space on each side — not `||`, and
/// not the block scalar `run: |`, which is YAML and not a shell at all.
#[must_use]
pub fn check_workflow_pipes(workflow: &str, text: &str) -> Vec<Violation> {
    let mut violations = Vec::new();
    let mut step: Vec<(usize, &str)> = Vec::new();

    let flush = |step: &Vec<(usize, &str)>, violations: &mut Vec<Violation>| {
        if step.is_empty() {
            return;
        }
        let body: String = step.iter().map(|(_, l)| *l).collect::<Vec<_>>().join("\n");
        if body.contains("pipefail") || body.contains("shell: bash") {
            return;
        }
        for (number, line) in step {
            // A comment is prose, and prose about a pipe is how this rule gets
            // explained in the file it governs.
            let code = line.trim_start();
            if code.starts_with('#') {
                continue;
            }
            // `run: |` and `run: |-` introduce a YAML block scalar: that bar is
            // not a shell pipe, and treating it as one would flag every
            // multi-line step in the file.
            // A pipeline that ends in `|| true` has SAID it tolerates failure, and
            // the exemption is deliberately that narrow: the words have to be on
            // the pipeline's own line, so tolerating a failure stays a decision
            // somebody writes in the diff. The repository's one use of it is the
            // adoption canary, where `seiva doctor` is expected to exit non-zero
            // on a bare runner and the log is then inspected properly with awk.
            if code.ends_with("|| true") {
                continue;
            }
            let piped = line.split("||").collect::<Vec<_>>().join("__OR__");
            if piped.contains(" | ") && !code.ends_with(": |") && !code.ends_with(": |-") {
                violations.push(Violation {
                    rule: "ci-pipe-swallows-the-exit-code",
                    module: workflow.to_owned(),
                    message: format!(
                        "{workflow}:{number} pipes a command and the step sets no \
                         `pipefail`: GitHub runs a `run:` as `bash -e`, so this step's \
                         exit code is the LAST command's and a failure upstream of the \
                         pipe reports green — `{}`. Add `set -o pipefail` to the block, \
                         or `shell: bash` to the step.",
                        code.trim()
                    ),
                });
            }
        }
    };

    for (index, line) in text.lines().enumerate() {
        let trimmed = line.trim_start();
        let is_step_start = (trimmed.starts_with("- name:") || trimmed.starts_with("- uses:"))
            && line.len() - trimmed.len() >= 6;
        if is_step_start {
            flush(&step, &mut violations);
            step.clear();
        }
        step.push((index + 1, line));
    }
    flush(&step, &mut violations);

    violations
        .sort_by(|a, b| (a.rule, &a.module, &a.message).cmp(&(b.rule, &b.module, &b.message)));
    violations
}

/// What a `core` crate's dependency tree may not reach: a runtime, a transport
/// or a driver, in ADR 0056 D2's own words.
///
/// Names rather than categories, because the rule has to be checkable: a reader
/// who wonders whether their crate is core can read this list and know.
pub const CORE_FORBIDDEN: &[&str] = &[
    // Runtimes and their reactor.
    "tokio",
    "async-std",
    "smol",
    "mio",
    // Transports.
    "axum",
    "hyper",
    "tonic",
    "reqwest",
    "tungstenite",
    "tokio-tungstenite",
    // Drivers.
    "sqlx",
    "sea-orm",
    "tokio-postgres",
    "postgres",
    "rusqlite",
    "redis",
    "mongodb",
];

/// What a `core` crate's dependency tree **may** reach: the vetted set, and
/// nothing else.
///
/// [`CORE_FORBIDDEN`] names what is out. It is a good list and it stays, because
/// it says *why* in categories a reader recognises — but on its own it answers
/// the wrong question. ADR 0056 D2's own status entry says so: "the gate's
/// forbidden set is a list of names rather than a property: a crate that
/// performs I/O through something not on the list passes." A denylist is green
/// by default, so every crate nobody has thought about is admitted in silence,
/// and the list has to grow to keep up with crates.io.
///
/// This flips the default. A dependency that is not here is a **violation**, so
/// a new arrival in the core's tree is a decision somebody makes in a diff
/// rather than a thing that happens. What belongs here is a crate that carries
/// data, derives code or describes a type: no reactor, no socket, no file, no
/// driver.
///
/// Workspace members are not listed. A member declares its own side of the line
/// with `layer = "core"`, and a member declared `satellite` is already an
/// offence by its own rule; listing members here would mean saying the same
/// thing twice in two places that can disagree.
pub const CORE_ALLOWED: &[&str] = &[
    // The async-fn-in-trait shim and the proc-macro toolchain every derive in
    // this workspace is built on. They run at compile time and link nothing.
    "async-trait",
    "proc-macro2",
    "quote",
    "syn",
    "unicode-ident",
    // Serialisation: data in, data out. `serde_core` is the trait half,
    // `itoa`, `ryu`, `memchr` and `zmij` are its number and scan primitives.
    "serde",
    "serde_core",
    "serde_derive",
    "serde_json",
    "itoa",
    "ryu",
    "memchr",
    "zmij",
    // The link-time registry behind `registered_facades()` and its siblings: each
    // entry is a static that joins an in-memory list before `main`. `rustversion`
    // is its compile-time `cfg` on the compiler's version and links nothing.
    "inventory",
    "rustversion",
    // Types, not transports. `http` is the request/response *vocabulary* — a
    // status code and a header map — and opens no connection; `bytes` is a
    // buffer. The crate that would carry a socket is `hyper`, and it is on
    // CORE_FORBIDDEN.
    "http",
    "bytes",
    "pin-project-lite",
    "once_cell",
    // Observability as a façade. `tracing` records spans into whatever
    // subscriber the binary installed; it writes nothing itself, and the crate
    // that owns a writer is `tracing-subscriber`, which is not here. `log` is
    // the same shape one generation earlier — a record goes to whatever logger
    // the binary installed, and `env_logger` is the one that writes.
    "tracing",
    "tracing-attributes",
    "tracing-core",
    "log",
    // These four arrive only through `tracing`, and only because this gate is
    // deliberately feature-agnostic: the lockfile lists what *could* be linked,
    // so an optional edge counts. Each is a primitive, and the reason it is here
    // is that none of them can reach a file, a socket or a process.
    //   `valuable`        — an object-safe reflection trait for a recorded value.
    //   `portable-atomic` — atomics for targets whose `std` lacks them.
    //   `critical-section`— "do not interrupt me", for no_std; the platform
    //                       supplies the implementation, this crate is the hole.
    "valuable",
    "portable-atomic",
    "critical-section",
];

/// What a crate's own source may not name, for the hole an allowlist cannot see.
///
/// [`CORE_ALLOWED`] judges the dependency graph, and `std` appears in no
/// dependency graph ever written. A crate with an empty `[dependencies]` can
/// still open a file, dial a socket and fork a process, and every allowlist in
/// the world reports it green. These are the paths into `std`'s own I/O, so the
/// rule covers the one gap by construction rather than by hoping nobody uses
/// it.
pub const CORE_FORBIDDEN_IN_SOURCE: &[&str] = &[
    "std::fs",
    "std::net",
    "std::process",
    "std::os::",
    "std::io::Read",
    "std::io::Write",
    "std::io::BufRead",
    "std::io::stdin",
    "std::io::stdout",
    "std::io::stderr",
];

/// The resolved dependency graph, as `Cargo.lock` records it: package name →
/// the names it depends on.
///
/// The manifests are not enough. A crate's *manifest* names its direct
/// dependencies; the rule in D2 is about its dependency **tree**, and an
/// innocent-looking direct dependency can pull a runtime two levels down where
/// no manifest in this workspace mentions it. The lockfile is the only place
/// the whole resolved graph is written down without compiling anything, and it
/// is feature-agnostic — it lists what *could* be linked, which is the same
/// strict reading that counts optional dependencies.
///
/// # Errors
///
/// [`LintError`] when the lockfile does not parse.
pub fn lock_graph(
    path: &str,
    text: &str,
) -> Result<std::collections::BTreeMap<String, Vec<String>>, LintError> {
    let value: toml::Value = toml::from_str(text).map_err(|source| ManifestError::Parse {
        path: path.to_owned(),
        source,
    })?;
    let mut graph: std::collections::BTreeMap<String, Vec<String>> =
        std::collections::BTreeMap::new();
    let Some(packages) = value.get("package").and_then(toml::Value::as_array) else {
        return Ok(graph);
    };
    for package in packages {
        let Some(name) = package.get("name").and_then(toml::Value::as_str) else {
            continue;
        };
        let deps = package
            .get("dependencies")
            .and_then(toml::Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(toml::Value::as_str)
                    // A lock entry is `name` or `name version` or
                    // `name version (source)`; the rule needs the name.
                    .filter_map(|d| d.split_whitespace().next())
                    .map(str::to_owned)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        // Two versions of one package are two entries under the same name: their
        // edges are unioned, which is the strict reading again.
        graph.entry(name.to_owned()).or_default().extend(deps);
    }
    for deps in graph.values_mut() {
        deps.sort();
        deps.dedup();
    }
    Ok(graph)
}

/// Checks ADR 0056 D2 over `crates`: a crate declared `core` reaches no runtime,
/// no transport and no driver, and depends on no crate declared `satellite`.
///
/// The ADR says the gate "cannot be written yet: a fitness function over an
/// empty set is a no-op, and would be a worse one than no gate, because it
/// reports green". That objection is answered rather than waited out: the empty
/// set is itself a **violation** here, so the gate reports red until somebody
/// declares a core, and the set does not have to wait for an umbrella crate to
/// exist — a crate declares its own side of the line.
#[must_use]
pub fn check_core_layer(
    crates: &[CrateLayering],
    graph: &std::collections::BTreeMap<String, Vec<String>>,
    forbidden: &[&str],
) -> Vec<Violation> {
    let mut violations = Vec::new();

    for subject in crates {
        if let CrateLayer::Unknown(key) = subject.layer {
            violations.push(Violation {
                rule: "core-layer-unknown-value",
                module: subject.name.clone(),
                message: format!(
                    "{} declares `{key}` with a value that is neither `core` nor \
                     `satellite` ({}); a typo there silently means \"undeclared\", \
                     which is how a crate leaves the core without anybody deciding it",
                    subject.name, subject.manifest
                ),
            });
        }
    }

    let core: Vec<&CrateLayering> = crates
        .iter()
        .filter(|c| c.layer == CrateLayer::Core)
        .collect();
    if core.is_empty() {
        violations.push(Violation {
            rule: "core-layer-empty",
            module: String::from("<workspace>"),
            message: String::from(
                "no crate declares `[package.metadata.seiva] layer = \"core\"`, so this \
                 gate would pass over every crate in silence — the no-op ADR 0056 D2 \
                 names. Declare the core, or delete the gate; a green report over an \
                 empty set is the worst of the three.",
            ),
        });
        return violations;
    }

    for subject in core {
        walk_core_tree(subject, crates, graph, &mut |dep, path| {
            if forbidden.contains(&dep) {
                violations.push(Violation {
                    rule: "core-layer-reaches-the-world",
                    module: subject.name.clone(),
                    message: format!(
                        "{} is declared `core` but its dependency tree reaches `{dep}` \
                         via {} ({}); ADR 0056 D2: a core crate reaches no runtime, no \
                         transport and no driver",
                        subject.name,
                        path.join(" → "),
                        subject.manifest
                    ),
                });
                return Walk::Stop;
            }

            if let Some(target) = crates.iter().find(|c| c.name == dep) {
                if target.layer == CrateLayer::Satellite {
                    violations.push(Violation {
                        rule: "core-layer-depends-on-a-satellite",
                        module: subject.name.clone(),
                        message: format!(
                            "{} is declared `core` but depends on `{dep}`, declared \
                             `satellite`, via {} ({}); ADR 0056 D2: \"a satellite may \
                             depend on the core; the core may depend on no satellite\"",
                            subject.name,
                            path.join(" → "),
                            subject.manifest
                        ),
                    });
                    return Walk::Stop;
                }
            }
            Walk::Descend
        });
    }

    violations.sort_by(|a, b| (a.rule, &a.module).cmp(&(b.rule, &b.module)));
    violations
}

/// Whether [`walk_core_tree`] goes on past the dependency it just offered.
///
/// A rule that has already reported a dependency has no use for its subtree:
/// one unvetted crate would otherwise report its own forty transitive
/// dependencies as forty more offences, and the one line a reader needs would
/// be buried under them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Walk {
    /// Go on into this dependency's own dependencies.
    Descend,
    /// Report made; do not descend.
    Stop,
}

/// Breadth-first over everything `subject`'s dependency tree can reach, calling
/// `visit` once per distinct dependency with the path that led to it.
///
/// One walk, shared by every rule about the core, so that two rules cannot
/// quietly disagree about what "its dependency tree" means. Two things about it
/// are decisions and not details:
///
/// - **It starts from the MANIFEST, not the lockfile.** `Cargo.lock` records a
///   workspace member's dev-dependencies alongside its real ones — it has no
///   column for the difference — so starting there would disqualify every crate
///   whose tests use `#[tokio::test]`, which is the false positive that gets a
///   gate switched off. Measured: it reported `seiva-core → tokio` on the first
///   run, through a dev-dependency.
/// - **A crate of this workspace is walked through its manifest; everything else
///   through the resolved graph**, which is the only place a transitive runtime
///   two levels down is written without compiling anything — and for a crate
///   that is not a workspace member the lockfile carries no dev-dependencies at
///   all, so there is nothing to subtract.
pub fn walk_core_tree(
    subject: &CrateLayering,
    crates: &[CrateLayering],
    graph: &std::collections::BTreeMap<String, Vec<String>>,
    visit: &mut dyn FnMut(&str, &[String]) -> Walk,
) {
    let mut seen: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    let mut queue: Vec<(String, Vec<String>)> = subject
        .deps
        .iter()
        .map(|d| (d.clone(), vec![subject.name.clone()]))
        .collect();

    while let Some((dep, via)) = queue.pop() {
        if !seen.insert(dep.clone()) {
            continue;
        }
        let mut path = via.clone();
        path.push(dep.clone());

        if visit(&dep, &path) == Walk::Stop {
            continue;
        }

        let next_hops = crates
            .iter()
            .find(|c| c.name == dep)
            .map(|t| t.deps.clone())
            .or_else(|| graph.get(&dep).cloned())
            .unwrap_or_default();
        for next in next_hops {
            queue.push((next, path.clone()));
        }
    }
}

/// Checks ADR 0056 D2 the other way round: a crate declared `core` reaches
/// **only** what `allowed` names.
///
/// [`check_core_layer`] asks "does it reach anything on the forbidden list?" and
/// is green by default, which is the weakness D2's own status entry names. This
/// asks "is everything it reaches vetted?" and is red by default, so a crate
/// that performs I/O through something nobody thought to forbid does not pass.
/// Both run: the denylist still gives the better message when the answer is a
/// runtime, because it says which category the crate fell into.
///
/// Workspace members are never unvetted here. A member declares its own layer,
/// and a `satellite` in the core's tree is already [`check_core_layer`]'s
/// offence; reporting it twice would make one mistake look like two.
#[must_use]
pub fn check_core_dependencies_are_vetted(
    crates: &[CrateLayering],
    graph: &std::collections::BTreeMap<String, Vec<String>>,
    allowed: &[&str],
) -> Vec<Violation> {
    let mut violations = Vec::new();
    let core: Vec<&CrateLayering> = crates
        .iter()
        .filter(|c| c.layer == CrateLayer::Core)
        .collect();

    for subject in core {
        walk_core_tree(subject, crates, graph, &mut |dep, path| {
            if crates.iter().any(|c| c.name == dep) || allowed.contains(&dep) {
                return Walk::Descend;
            }
            violations.push(Violation {
                rule: "core-layer-reaches-an-unvetted-crate",
                module: subject.name.clone(),
                message: format!(
                    "{} is declared `core` and its dependency tree reaches `{dep}`, \
                     which is on no vetted list, via {} ({}); ADR 0056 D2 is a \
                     property and not a denylist — add `{dep}` to CORE_ALLOWED with \
                     the reason it carries no runtime, no transport and no driver, or \
                     take it out of the core's tree",
                    subject.name,
                    path.join(" → "),
                    subject.manifest
                ),
            });
            Walk::Stop
        });
    }

    violations.sort_by(|a, b| (a.rule, &a.module).cmp(&(b.rule, &b.module)));
    violations
}

/// Checks that a crate declared `core` performs no I/O in its own source.
///
/// `sources` is one entry per file: the crate's name, the file's path as it
/// should be reported, and its text.
///
/// This exists because [`check_core_dependencies_are_vetted`] structurally
/// cannot see it. `std` is in no dependency graph, so a crate with no
/// dependencies at all can open a file and every graph rule reports it green.
/// D2 says "and it performs no I/O" as a separate clause from the tree, and this
/// is that clause.
///
/// It reads text, so it is honest about what it is: a crate determined to hide
/// an `std::fs` behind an alias can. It catches the way a file actually gets
/// opened by somebody who was not hiding anything, which is how this rule will
/// be broken.
#[must_use]
pub fn check_core_performs_no_io(
    crates: &[CrateLayering],
    sources: &[(String, String, String)],
    forbidden: &[&str],
) -> Vec<Violation> {
    let mut violations = Vec::new();
    for (name, path, text) in sources {
        let Some(subject) = crates.iter().find(|c| &c.name == name) else {
            continue;
        };
        if subject.layer != CrateLayer::Core {
            continue;
        }
        for (number, line) in text.lines().enumerate() {
            // A doc comment may name `std::fs` to say the crate does not use it,
            // which is the sentence this rule most wants written.
            let trimmed = line.trim_start();
            if trimmed.starts_with("//") {
                continue;
            }
            for needle in forbidden {
                if line.contains(needle) {
                    violations.push(Violation {
                        rule: "core-layer-performs-io",
                        module: name.clone(),
                        message: format!(
                            "{name} is declared `core` but {path}:{} names `{needle}` \
                             ({}); ADR 0056 D2: \"and it performs no I/O\" — a core \
                             crate describes the work, a satellite does it",
                            number + 1,
                            line.trim()
                        ),
                    });
                }
            }
        }
    }
    violations.sort_by(|a, b| (a.rule, &a.module).cmp(&(b.rule, &b.module)));
    violations
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::{Allow, ModuleSection, Uses};

    fn module(name: &str, facade: &str) -> ModuleManifest {
        ModuleManifest {
            module: ModuleSection {
                name: name.to_owned(),
                facade: facade.to_owned(),
                owners: vec![],
            },
            uses: vec![],
            allow: vec![],
        }
    }

    fn layers(module: &str, pairs: &[(&str, &[&str])]) -> ModuleLayers {
        ModuleLayers {
            module: module.to_owned(),
            layers: pairs
                .iter()
                .map(|(l, deps)| (l.to_string(), deps.iter().map(|d| d.to_string()).collect()))
                .collect(),
        }
    }

    #[test]
    fn a_well_layered_module_passes() {
        let m = layers(
            "notes",
            &[
                ("facade", &["seiva-core"]),
                ("domain", &["kernel"]),
                (
                    "application",
                    &["notes-domain", "notes-facade", "seiva-core"],
                ),
                (
                    "infrastructure",
                    &[
                        "notes-application",
                        "notes-domain",
                        "dorm-core",
                        "identity-facade",
                    ],
                ),
                ("interface", &["notes-application", "notes-facade", "seiva"]),
            ],
        );
        assert!(check_layers(&[m]).is_empty());
    }

    #[test]
    fn a_facade_naming_a_transport_is_flagged_and_the_contract_crate_is_not() {
        let m = layers(
            "notes",
            &[("facade", &["seiva", "seiva-core", "tonic", "axum", "http"])],
        );
        let violations = check_layers(&[m]);
        let flagged: Vec<&str> = violations
            .iter()
            .map(|v| {
                v.message
                    .split('`')
                    .nth(3)
                    .expect("the message names the dependency")
            })
            .collect();
        assert_eq!(flagged, ["seiva", "tonic", "axum"], "{violations:?}");
        assert!(violations.iter().all(|v| v.message.contains("seiva-core")));
    }

    /// ADR 0061, decision 5: with one framework crate the manifest of an `interface`
    /// reads the same whether it serves HTTP or opens a database, so the source decides.
    #[test]
    fn an_interface_that_names_the_data_layer_is_refused_by_its_source() {
        let root = std::env::temp_dir().join(format!("seiva-lint-paths-{}", std::process::id()));
        let write = |path: &str, text: &str| {
            let path = root.join(path);
            std::fs::create_dir_all(path.parent().expect("a parent")).expect("mkdir");
            std::fs::write(path, text).expect("write");
        };
        let manifest = |layer: &str| {
            format!("[package]\nname = \"notes-{layer}\"\n[dependencies]\nseiva = \"0.6\"\n")
        };
        let flagged = || -> Vec<(String, String)> {
            check_layers(&scan_module_layers(&root).expect("scan"))
                .into_iter()
                .map(|v| (v.module, v.message))
                .collect()
        };
        write("notes/interface/Cargo.toml", &manifest("interface"));
        write(
            "notes/infrastructure/Cargo.toml",
            &manifest("infrastructure"),
        );
        write("notes/interface/src/lib.rs", "use seiva::http::Valid;\n");
        write(
            "notes/infrastructure/src/lib.rs",
            "use seiva::sqlx::Pool;\n",
        );
        assert_eq!(
            flagged(),
            [],
            "HTTP in one and data in the other is the rule"
        );

        write(
            "notes/interface/src/routes/list.rs",
            "use seiva::{http::Valid, sqlx::Pool};\n",
        );
        let found = flagged();
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].0, "notes::interface");
        assert!(found[0].1.contains("`seiva::sqlx`"), "{found:?}");

        write(
            "notes/interface/src/routes/list.rs",
            "use seiva::{http::Valid, persistence::sqlx::PgPool};\n",
        );
        let found = flagged();
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].1.contains("`seiva::persistence`"), "{found:?}");
        std::fs::remove_dir_all(&root).expect("clean up");
    }

    #[test]
    fn neutrality_passes_for_a_pure_module() {
        // A well-layered module names only ports + its own repository port in the
        // pure layers; the ORM lives in infrastructure. No neutrality violation.
        let m = layers(
            "notes",
            &[
                ("domain", &["kernel"]),
                (
                    "application",
                    &["notes-domain", "notes-facade", "seiva-core"],
                ),
                (
                    "infrastructure",
                    &["notes-application", "sqlx", "seiva-data-sqlx"],
                ),
            ],
        );
        assert!(
            check_data_layer_neutrality(&[m]).is_empty(),
            "an ORM in `infrastructure` is allowed"
        );
    }

    #[test]
    fn neutrality_flags_an_orm_or_adapter_in_the_pure_layers() {
        // The infractor: application names sqlx AND a Seiva adapter; domain names
        // tokio-postgres. Each is a data-layer crate forbidden in a pure layer.
        let m = layers(
            "orders",
            &[
                ("domain", &["kernel", "tokio-postgres"]),
                (
                    "application",
                    &[
                        "orders-domain",
                        "orders-facade",
                        "sqlx",
                        "seiva-persistence",
                    ],
                ),
            ],
        );
        let v = check_data_layer_neutrality(&[m]);
        assert_eq!(v.len(), 3, "{v:?}");
        assert!(v.iter().all(|x| x.rule == "data-layer-neutrality"));
        assert!(v.iter().any(|x| x.module == "orders::domain"));
        assert!(v.iter().any(|x| x.module == "orders::application"));
    }

    #[test]
    fn is_orm_crate_matches_families_and_subcrates_only() {
        assert!(super::is_orm_crate("sqlx"));
        assert!(super::is_orm_crate("sqlx-postgres"));
        assert!(super::is_orm_crate("sea-orm"));
        assert!(super::is_orm_crate("sea-orm-migration"));
        assert!(super::is_orm_crate("diesel_migrations"));
        assert!(super::is_data_adapter("seiva-persistence"));
        assert!(super::is_data_adapter("seiva-data-dorm"));
        // Not ORMs: a lookalike name that is not part of a known family.
        assert!(!super::is_orm_crate("my-sql-builder")); // not the `mysql` family
        assert!(!super::is_orm_crate("seiva-core"));
        assert!(!super::is_orm_crate("serde"));
    }

    #[test]
    fn domain_may_not_depend_on_the_framework_or_the_data_layer() {
        let m = layers(
            "notes",
            &[("domain", &["seiva", "dorm-core", "notes-application"])],
        );
        let v = check_layers(&[m]);
        assert_eq!(v.len(), 3, "{v:?}");
        assert!(v
            .iter()
            .all(|x| x.rule == "layer-dependency" && x.module == "notes::domain"));
    }

    #[test]
    fn application_may_not_reach_a_lower_layer_or_another_modules_internals() {
        let m = layers(
            "notes",
            &[(
                "application",
                &[
                    "notes-infrastructure", // lower layer
                    "identity-domain",      // another module's domain
                    "seiva",                // the framework runtime
                    "notes-domain",         // OK: own domain
                    "seiva-core",           // OK
                ],
            )],
        );
        let v = check_layers(&[m]);
        assert_eq!(v.len(), 3, "{v:?}");
    }

    #[test]
    fn interface_may_not_depend_on_infrastructure_or_domain() {
        let m = layers(
            "notes",
            &[(
                "interface",
                &[
                    "notes-infrastructure",
                    "notes-domain",
                    "notes-application",
                    "notes-facade",
                ],
            )],
        );
        let v = check_layers(&[m]);
        assert_eq!(
            v.len(),
            2,
            "only the infrastructure and domain deps are refused: {v:?}"
        );
    }

    #[test]
    fn matching_uses_and_allow_pass() {
        let mut notes = module("notes", "v1");
        notes.uses.push(Uses {
            module: "identity".into(),
            facade: "v1".into(),
            methods: vec!["user_exists".into()],
        });
        let mut identity = module("identity", "v1");
        identity.allow.push(Allow {
            caller: "notes".into(),
            methods: vec!["user_exists".into()],
        });

        let report = check_contracts(&[notes, identity]);
        assert!(report.is_clean(), "{:?}", report.violations);
        assert_eq!(report.modules_checked, 2);
    }

    #[test]
    fn uses_without_allow_is_denied_by_default() {
        let mut notes = module("notes", "v1");
        notes.uses.push(Uses {
            module: "identity".into(),
            facade: "v1".into(),
            methods: vec!["user_exists".into()],
        });
        let identity = module("identity", "v1"); // no [[allow]]

        let report = check_contracts(&[notes, identity]);
        assert_eq!(report.violations.len(), 1);
        assert_eq!(report.violations[0].rule, "uses-without-allow");
        assert_eq!(report.violations[0].module, "notes");
    }

    #[test]
    fn calling_an_unallowed_method_fails() {
        let mut notes = module("notes", "v1");
        notes.uses.push(Uses {
            module: "identity".into(),
            facade: "v1".into(),
            methods: vec!["user_exists".into(), "delete_user".into()],
        });
        let mut identity = module("identity", "v1");
        identity.allow.push(Allow {
            caller: "notes".into(),
            methods: vec!["user_exists".into()], // delete_user NOT allowed
        });

        let report = check_contracts(&[notes, identity]);
        assert_eq!(report.violations.len(), 1);
        assert_eq!(report.violations[0].rule, "method-not-allowed");
        assert!(report.violations[0].message.contains("delete_user"));
    }

    #[test]
    fn using_an_unknown_module_fails() {
        let mut notes = module("notes", "v1");
        notes.uses.push(Uses {
            module: "ghost".into(),
            facade: "v1".into(),
            methods: vec![],
        });
        let report = check_contracts(&[notes]);
        assert_eq!(report.violations[0].rule, "uses-unknown-module");
    }

    #[test]
    fn facade_version_must_match() {
        let mut notes = module("notes", "v1");
        notes.uses.push(Uses {
            module: "identity".into(),
            facade: "v2".into(), // identity exposes v1
            methods: vec![],
        });
        let mut identity = module("identity", "v1");
        identity.allow.push(Allow {
            caller: "notes".into(),
            methods: vec![],
        });
        let report = check_contracts(&[notes, identity]);
        assert!(report
            .violations
            .iter()
            .any(|v| v.rule == "facade-version-mismatch"));
    }

    #[test]
    fn duplicate_module_names_are_reported() {
        let report = check_contracts(&[module("notes", "v1"), module("notes", "v1")]);
        assert!(report
            .violations
            .iter()
            .any(|v| v.rule == "duplicate-module-name"));
    }

    // --- fitness function 4: the tenant-scope policy (ADR 0029) --------------

    fn scope_source(layer: &str, text: &str) -> ScopeSource {
        ScopeSource {
            module: "notes".to_owned(),
            layer: layer.to_owned(),
            file: format!("examples/notes/{layer}/src/lib.rs"),
            text: text.to_owned(),
        }
    }

    #[test]
    fn an_unmarked_scope_global_in_application_is_a_violation() {
        let src = scope_source(
            "application",
            "async fn create(&self) {\n    self.uow.transaction(Scope::Global, || async {}).await\n}\n",
        );
        let v = check_scope_policy(&[src]);
        assert_eq!(v.len(), 1, "{v:?}");
        assert_eq!(v[0].rule, "scope-policy");
        assert_eq!(v[0].module, "notes::application");
        assert!(
            v[0].message.contains(":2:"),
            "names the line: {}",
            v[0].message
        );
    }

    #[test]
    fn a_tenant_scoped_use_case_passes() {
        // The `accounts` shape: the application takes a `Scope` parameter and names
        // no `Scope::Global` literal at all.
        let src = scope_source(
            "application",
            "async fn create(&self, scope: Scope) {\n    self.uow.transaction(scope, || async {}).await\n}\n",
        );
        assert!(check_scope_policy(&[src]).is_empty());
    }

    #[test]
    fn a_marked_scope_global_is_an_audited_exception() {
        // Marker on the line above, and marker on the same line — both pass.
        let above = scope_source(
            "application",
            "// seiva:allow-global — cross-tenant reporting read, admin only\n    .transaction(Scope::Global, || async {})\n",
        );
        let same = scope_source(
            "application",
            "    .transaction(Scope::Global, || async {}) // seiva:allow-global — admin seed\n",
        );
        assert!(
            check_scope_policy(&[above]).is_empty(),
            "marker above passes"
        );
        assert!(
            check_scope_policy(&[same]).is_empty(),
            "marker same-line passes"
        );
    }

    #[test]
    fn scope_global_in_a_comment_or_docstring_is_ignored() {
        // A doc reference and a trailing comment are documentation, not a bypass.
        let doc = scope_source(
            "application",
            "/// The rare cross-tenant case is [`Scope::Global`], audited at the gateway.\n    let scope = ctx.scope();\n",
        );
        let trailing = scope_source(
            "application",
            "    let scope = ctx.scope(); // never a fixed Scope::Global here\n",
        );
        assert!(check_scope_policy(&[doc]).is_empty(), "doc mention ignored");
        assert!(
            check_scope_policy(&[trailing]).is_empty(),
            "trailing comment ignored"
        );
    }

    #[test]
    fn interface_is_scanned_so_a_global_fallback_cannot_hide_there() {
        // Regression (audit BOLA-2): the fail-open the audit found lived in the
        // `interface` layer, which the rule used to exempt. A hand-written
        // `Scope::Global` fallback there is now a violation like anywhere else.
        assert!(
            SCOPE_SCANNED_LAYERS.contains(&"interface"),
            "the interface layer must be scanned"
        );
        let src = ScopeSource {
            module: "orders".to_owned(),
            layer: "interface".to_owned(),
            file: "examples/shop/orders/interface/src/lib.rs".to_owned(),
            text: "    let scope = ctx.scope().unwrap_or(Scope::Global);\n".to_owned(),
        };
        let v = check_scope_policy(&[src]);
        assert_eq!(
            v.len(),
            1,
            "a Global fallback in interface is flagged: {v:?}"
        );
        assert_eq!(v[0].rule, "scope-policy");
        assert_eq!(v[0].module, "orders::interface");

        // …and the audited `seiva:allow-global` marker still turns a deliberate
        // cross-tenant read in interface into a reviewable exception.
        let marked = ScopeSource {
            module: "orders".to_owned(),
            layer: "interface".to_owned(),
            file: "examples/shop/orders/interface/src/lib.rs".to_owned(),
            text:
                "    let scope = Scope::Global; // seiva:allow-global — admin cross-tenant list\n"
                    .to_owned(),
        };
        assert!(
            check_scope_policy(&[marked]).is_empty(),
            "the marker exempts interface too"
        );
    }
}
