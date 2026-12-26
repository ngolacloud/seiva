//! Project and module scaffolding.
//!
//! Generation is pure: [`project_files`] and [`module_files`] return the files
//! to write (path + contents) without touching the filesystem, so they are
//! fully testable. The CLI performs the I/O and the registration edits, which
//! are themselves pure string transforms ([`add_members_to_workspace`],
//! [`register_module_in_seiva_toml`], [`append_namespace_block`]).
//!
//! The generated module is wired to the REAL framework transports, not a
//! hand-rolled controller. Its five layers mirror [`examples/notes`] and follow
//! the dependency rule enforced by the crate graph (the point of "one layer per
//! crate"):
//!
//! - `facade` — a `#[seiva_core::facade(version = "v1")]` trait plus serde wire DTOs,
//!   the `Validate` impl and the error→`Problem` mapping. The facade's own DTOs
//!   are the wire types, so this layer depends on `seiva`, `serde` and
//!   `seiva::http`.
//! - `domain` — entities and rules; depends on nothing but `shared/kernel`.
//! - `application` — the service implementing the facade over an outbound
//!   repository port and the `seiva-core` cross-cutting ports. Transport-free:
//!   it names no `seiva` or `axum` item.
//! - `infrastructure` — an in-memory repository adapter (a DORM-backed one
//!   arrives via the `dorm` feature); depends on `application` + `domain` +
//!   `seiva-core`.
//! - `interface` — the transport. It holds the `#[seiva::controller]` adapter
//!   that yields `<trait>_router`, and generates the module's OpenAPI document
//!   from the facade descriptor via `seiva::openapi`. (Proto generation is a CLI
//!   tool, not a per-module dependency, so the module crate stays gRPC-free.)
//!
//! The controller is placed in `interface` (not `application`) by deliberate
//! layering choice, so the application layer stays transport-free; the decision
//! is documented in the generated `interface` crate itself.
//!
//! [`examples/notes`]: https://docs.rs/seiva

/// A file to be written, with a path relative to the project root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GeneratedFile {
    pub path: String,
    pub contents: String,
}

/// A name was not a valid snake_case ASCII identifier, or a registration edit
/// could not find its anchor.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ScaffoldError {
    /// Misspelt, or well spelt but the generated code would not compile under it; the
    /// message says which.
    #[error("{}", names::invalid_name_message(.0))]
    InvalidName(String),
    #[error("already present: {0}")]
    AlreadyPresent(String),
    #[error("could not find `{anchor}` in {what}")]
    MissingAnchor { anchor: String, what: String },
}

mod former;
pub use former::{former, Former, Home, FORMER_CRATES};
mod fields;
pub use fields::{parse_fields, schema_with_fields, with_fields, Field};
mod manifest_check;
pub use manifest_check::{check_manifest, find_project_root};
mod persist;
pub use persist::{
    check_columns, is_persisted, persist_in_app_manifest, persist_in_main, persist_in_schema,
    persist_module, persist_service, persisted_service_note, persistence_migrations,
    FRAMEWORK_TABLES,
};
mod seaorm_service;
pub use seaorm_service::{record_fields, retarget_adapter, seaorm_service, AdapterSource};
mod names;
pub use names::{validate_new_module_name, validate_operation_name};
pub mod operation;
pub use operation::{
    add_operation, add_operation_for_shape, operation_paths, operation_paths_for_shape,
    OperationFiles,
};

/// The marker line in the workspace `Cargo.toml` members array before which new
/// module crate members are inserted.
const MEMBERS_ANCHOR: &str = "# seiva:module-members (managed by the seiva CLI)";

/// The marker line in the composition root's `main.rs` before which `seiva module
/// new` inserts each module's router merge (so the facades link into the binary
/// and `seiva openapi` documents them).
const MODULE_MERGES_ANCHOR: &str = "// seiva:module-merges (managed by the seiva CLI)";

/// The marker line in the app crate's `Cargo.toml` `[dependencies]` before which
/// `seiva module new` inserts the module's `interface`/`infrastructure` path deps.
const APP_MODULE_DEPS_ANCHOR: &str = "# seiva:module-deps (managed by the seiva CLI)";

/// The marker line in the app crate's `Cargo.toml` `[dependencies]` before which
/// the crate of a third-party extension goes (ADR 0010).
const APP_EXTENSION_DEPS_ANCHOR: &str = "# seiva:extension-deps (managed by the seiva CLI)";

/// The marker line in the composition root's `main.rs` — the managed composition
/// point — before which `seiva ext add` inserts each extension's mount statement
/// (shadowing `app`), after the framework router is built (ADR 0010).
const EXTENSIONS_ANCHOR: &str = "// seiva:extensions (managed by the seiva CLI)";

/// Validates a project or module name: lowercase ASCII, starts with a letter,
/// then letters/digits/underscores, no trailing or doubled underscore.
pub fn validate_name(name: &str) -> Result<(), ScaffoldError> {
    let invalid = || ScaffoldError::InvalidName(name.to_owned());
    let mut chars = name.chars();
    match chars.next() {
        Some(c) if c.is_ascii_lowercase() => {}
        _ => return Err(invalid()),
    }
    if !name
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
    {
        return Err(invalid());
    }
    if name.ends_with('_') || name.contains("__") {
        return Err(invalid());
    }
    Ok(())
}

/// The crate names of a module's five layers, in dependency order.
pub fn layer_crates(module: &str) -> [String; 5] {
    [
        format!("{module}-facade"),
        format!("{module}-domain"),
        format!("{module}-application"),
        format!("{module}-infrastructure"),
        format!("{module}-interface"),
    ]
}

/// The workspace member paths of a module's five layer crates.
pub fn module_member_paths(module: &str) -> Vec<String> {
    [
        "facade",
        "domain",
        "application",
        "infrastructure",
        "interface",
    ]
    .iter()
    .map(|layer| format!("modules/{module}/{layer}"))
    .collect()
}

/// How a module's five layers are laid out on disk (ADR 0058).
///
/// - [`ModuleShape::Layered`] — the default: five crates, one per layer, so the
///   dependency rule is enforced by the **crate graph** (the compiler refuses a
///   forbidden edge) and `seiva lint` checks the manifests.
/// - [`ModuleShape::Lite`] — one crate, `modules/<m>/`, whose five layers are
///   Rust modules (`src/facade.rs`, `src/domain.rs`, …). The same layers and the
///   same rule, enforced only by `seiva lint` reading each layer file's paths: a
///   lighter start for a small module, with a weaker guarantee.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ModuleShape {
    /// Five crates, one per layer (the crate graph enforces the rule).
    #[default]
    Layered,
    /// One crate with the five layers as modules (`seiva lint` enforces the rule).
    Lite,
}

impl ModuleShape {
    /// Parses `layered` or `lite`.
    ///
    /// # Errors
    ///
    /// [`UnknownShape`] for anything else.
    pub fn parse(raw: &str) -> Result<Self, UnknownShape> {
        match raw {
            "layered" => Ok(Self::Layered),
            "lite" => Ok(Self::Lite),
            other => Err(UnknownShape(other.to_owned())),
        }
    }

    /// The spelling `module.toml` records and `--shape` accepts.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Layered => "layered",
            Self::Lite => "lite",
        }
    }
}

/// A `--shape` that is neither `layered` nor `lite`. Its own type, not a
/// [`ScaffoldError`] variant: that enum is exhaustive, so a new variant would be a
/// breaking change for every `match` on it.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("unknown module shape `{0}`: expected `layered` (five crates) or `lite` (one crate)")]
pub struct UnknownShape(pub String);

/// The shape a `module.toml` records (`shape = "lite"`), [`ModuleShape::Layered`]
/// when the key is absent — every module generated before ADR 0058. Pure.
#[must_use]
pub fn module_shape(module_toml: &str) -> ModuleShape {
    module_toml
        .lines()
        .find_map(|line| line.trim().strip_prefix("shape"))
        .and_then(|rest| rest.trim_start().strip_prefix('='))
        .map(|value| value.trim().trim_matches('"'))
        .and_then(|value| ModuleShape::parse(value).ok())
        .unwrap_or_default()
}

/// Rewrites composition-root text written for a layered module so it names a
/// lite one: the two layer crates a root links become paths into the single
/// crate (`notes_interface::` → `notes::interface::`), and the two path
/// dependencies become one. Pure; a no-op for a layered module.
fn for_shape(text: &str, module: &str, shape: ModuleShape) -> String {
    if shape == ModuleShape::Layered {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    let mut deps_done = false;
    for line in text.split_inclusive('\n') {
        let trimmed = line.trim_start();
        let indent = &line[..line.len() - trimmed.len()];
        if trimmed.starts_with(&format!("{module}-interface = {{ path"))
            || trimmed.starts_with(&format!("{module}-infrastructure = {{ path"))
        {
            if !deps_done {
                let base = trimmed
                    .split('"')
                    .nth(1)
                    .and_then(|path| path.rsplit_once('/'))
                    .map_or_else(
                        || format!("../../modules/{module}"),
                        |(base, _)| base.to_owned(),
                    );
                out.push_str(&format!("{indent}{module} = {{ path = \"{base}\" }}\n"));
                deps_done = true;
            }
            continue;
        }
        out.push_str(line);
    }
    out.replace(
        &format!("{module}_interface::"),
        &format!("{module}::interface::"),
    )
    .replace(
        &format!("{module}_infrastructure::"),
        &format!("{module}::infrastructure::"),
    )
}

/// The project name read from a `seiva.toml` manifest's `[project].name`, or
/// `None` when the manifest is unparseable or lacks it. Pure, so the CLI's
/// `start` can resolve the app crate (`<name>-api`) deterministically.
#[must_use]
pub fn project_name(manifest: &str) -> Option<String> {
    let value: toml::Value = toml::from_str(manifest).ok()?;
    value
        .get("project")?
        .get("name")?
        .as_str()
        .map(ToOwned::to_owned)
}

/// The nature of a generated project — it shapes the composition root the
/// scaffold emits (ADR 0024). Every kind is cloud-native (distroless, non-root,
/// 12-factor, graceful shutdown); they differ in the runtime shape, each reusing
/// a framework piece the project already ships.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ProjectKind {
    /// An HTTP+gRPC API server that hosts the project's modules (the default).
    #[default]
    Api,
    /// A background worker over the worker host (no business HTTP surface).
    Worker,
    /// An HTTP edge/gateway (BFF) shell that aggregates upstreams; hosts no
    /// modules of its own.
    Gateway,
    /// An event-processor: a worker that drains the in-process event bus and
    /// reacts (a choreography consumer).
    Event,
}

impl ProjectKind {
    /// Parses a `--kind` value (case-insensitive; empty or `api` is the default).
    /// Returns a human-readable message listing the valid kinds on error.
    pub fn parse(value: &str) -> Result<Self, String> {
        match value.trim().to_ascii_lowercase().as_str() {
            "" | "api" => Ok(Self::Api),
            "worker" => Ok(Self::Worker),
            "gateway" => Ok(Self::Gateway),
            "event" => Ok(Self::Event),
            other => Err(format!(
                "unknown kind `{other}` — expected one of: api, worker, gateway, event"
            )),
        }
    }

    /// The manifest token written to `seiva.toml` (`[project] kind = "..."`).
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Api => "api",
            Self::Worker => "worker",
            Self::Gateway => "gateway",
            Self::Event => "event",
        }
    }

    /// Whether this kind hosts the project's modules (only `api`): it alone emits
    /// `schema/`, `modules/` and the module/extension composition anchors.
    #[must_use]
    pub fn hosts_modules(self) -> bool {
        matches!(self, Self::Api)
    }

    /// Whether this kind serves an HTTP port (api, gateway): drives the
    /// Delonixfile `EXPOSE`/`SEIVA_HTTP_ADDR` and the compose port mapping.
    #[must_use]
    pub fn serves_http(self) -> bool {
        matches!(self, Self::Api | Self::Gateway)
    }
}

/// The data layer a module (and, by default, its project) binds to (ADR 0030).
/// `sqlx` is the default: the production-proven path. DORM is the
/// batteries-included option (migrations, outbox, studio, admin) and is
/// experimental; `seaorm` is the other reference adapter; `external` means the
/// project owns its persistence and the framework ships no migration tooling
/// for it. The CLI never scaffolds an ORM
/// type into `application`/`domain` — the choice only steers the composition root
/// and which native tool `seiva db` delegates to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DataLayer {
    /// The Delonix ORM (feature `dorm`): migrations, outbox, studio, admin.
    /// Experimental.
    Dorm,
    /// A bare `sqlx` query layer (feature `sqlx`); migrate with `sqlx-cli`. The
    /// default.
    #[default]
    Sqlx,
    /// SeaORM (feature `seaorm`); migrate with `sea-orm-cli`.
    SeaOrm,
    /// The project owns persistence itself — no framework migration tooling.
    External,
}

impl DataLayer {
    /// Parses a `--data` value (case-insensitive; empty means the default, `sqlx`).
    /// Returns a human-readable message listing the valid layers on error.
    pub fn parse(value: &str) -> Result<Self, String> {
        match value.trim().to_ascii_lowercase().as_str() {
            "dorm" => Ok(Self::Dorm),
            "" | "sqlx" => Ok(Self::Sqlx),
            "seaorm" | "sea-orm" | "sea_orm" => Ok(Self::SeaOrm),
            "external" => Ok(Self::External),
            other => Err(format!(
                "unknown data layer `{other}` — expected one of: sqlx, seaorm, dorm, external"
            )),
        }
    }

    /// The manifest token written to `seiva.toml` (`[data] layer`, `[modules.x] data`).
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Dorm => "dorm",
            Self::Sqlx => "sqlx",
            Self::SeaOrm => "seaorm",
            Self::External => "external",
        }
    }
}

/// The data layer recorded in a `seiva.toml` manifest's `[data].layer`. Falls back
/// to [`DataLayer::Dorm`] when the manifest is unparseable, lacks the field, or
/// names an unknown layer: a manifest without the field predates the `sqlx`
/// default and was generated for DORM, so an old project never switches tools
/// silently. Pure, so the CLI can resolve which native tool `seiva db`
/// delegates to deterministically.
#[must_use]
pub fn project_data_layer(manifest: &str) -> DataLayer {
    toml::from_str::<toml::Value>(manifest)
        .ok()
        .and_then(|v| v.get("data")?.get("layer")?.as_str().map(ToOwned::to_owned))
        .and_then(|s| DataLayer::parse(&s).ok())
        .unwrap_or(DataLayer::Dorm)
}

/// The port a project serves on when nothing else is said: `[server] port` in a
/// new `seiva.toml`, and what the server binds without `SEIVA_HTTP_ADDR`/`PORT`.
pub const DEFAULT_HTTP_PORT: u16 = 8080;

/// The monolith's port from `seiva.toml` (`[server] port`), or
/// [`DEFAULT_HTTP_PORT`] when the key is absent (a manifest from before it
/// existed) or not a valid port.
#[must_use]
pub fn project_port(manifest: &str) -> u16 {
    toml::from_str::<toml::Value>(manifest)
        .ok()
        .and_then(|v| v.get("server")?.get("port")?.as_integer())
        .and_then(|n| u16::try_from(n).ok())
        .filter(|&n| n != 0)
        .unwrap_or(DEFAULT_HTTP_PORT)
}

/// A split module's port from its `module.toml` (`[module] port`), or `None`
/// when it has none (a library module, or one split before ports existed).
#[must_use]
pub fn module_port(module_toml: &str) -> Option<u16> {
    toml::from_str::<toml::Value>(module_toml)
        .ok()
        .and_then(|v| v.get("module")?.get("port")?.as_integer())
        .and_then(|n| u16::try_from(n).ok())
        .filter(|&n| n != 0)
}

/// The data layer a module's service was created with, when `seiva service add` was given
/// one (`service_data` in `module.toml`, ADR 0062). Pure.
#[must_use]
pub fn service_data_layer(module_toml: &str) -> Option<DataLayer> {
    let toml = toml::from_str::<toml::Value>(module_toml).ok()?;
    DataLayer::parse(toml.get("module")?.get("service_data")?.as_str()?).ok()
}

/// Records it, or removes the record. Pure.
///
/// # Errors
///
/// [`ScaffoldError::MissingAnchor`] when there is no `[module]` table to hold it.
pub fn set_service_data_layer(
    module_toml: &str,
    layer: Option<DataLayer>,
) -> Result<String, ScaffoldError> {
    const COMMENT: &str =
        "# The data layer of this module's service; the monolith keeps the project's.";
    let without: String = module_toml
        .lines()
        .filter(|l| !l.trim_start().starts_with("service_data =") && l.trim() != COMMENT)
        .map(|l| format!("{l}\n"))
        .collect();
    let Some(layer) = layer else {
        return Ok(without);
    };
    if !without.lines().any(|l| l == "[module]") {
        return Err(ScaffoldError::MissingAnchor {
            anchor: "[module]".to_owned(),
            what: "module.toml".to_owned(),
        });
    }
    let line = format!(
        "[module]\n{COMMENT}\nservice_data = \"{}\"\n",
        layer.as_str()
    );
    Ok(without.replacen("[module]\n", &line, 1))
}

/// Sets (`Some`) or removes (`None`) the `port = N` line under `[module]` in a
/// `module.toml`. Pure.
pub fn set_module_port(module_toml: &str, port: Option<u16>) -> Result<String, ScaffoldError> {
    const COMMENT: &str = "# The port this module's split service listens on.";
    let is_port = |l: &str| {
        let l = l.trim_start();
        l.starts_with("port =") || l.starts_with("port=") || l == COMMENT
    };
    let without: String = module_toml
        .lines()
        .filter(|l| !is_port(l))
        .map(|l| format!("{l}\n"))
        .collect();
    let Some(port) = port else {
        return Ok(without);
    };
    let anchor = without
        .lines()
        .find(|l| l.trim() == "[module]")
        .ok_or_else(|| ScaffoldError::MissingAnchor {
            anchor: "[module]".to_owned(),
            what: "module.toml".to_owned(),
        })?
        .to_owned();
    Ok(without.replacen(&anchor, &format!("{anchor}\n{COMMENT}\nport = {port}"), 1))
}

/// The project's own tasks, from `[tasks]` in `seiva.toml`: name → shell
/// command, sorted by name. A value that is not a string is skipped. Pure.
#[must_use]
pub fn project_tasks(manifest: &str) -> Vec<(String, String)> {
    let mut tasks: Vec<(String, String)> = toml::from_str::<toml::Value>(manifest)
        .ok()
        .and_then(|v| v.get("tasks")?.as_table().cloned())
        .map(|t| {
            t.into_iter()
                .filter_map(|(k, v)| v.as_str().map(|c| (k, c.to_owned())))
                .collect()
        })
        .unwrap_or_default();
    tasks.sort();
    tasks
}

/// Brings a `seiva.toml` written by an older seiva up to the current keys,
/// without changing what the project does. Returns the new text and one line per
/// change (empty when already current). Pure.
///
/// - No `[data] layer`: an older manifest meant DORM, so `layer = "dorm"` is
///   written explicitly (the default for NEW projects is sqlx).
/// - No `[server] port`: `port = 8080`, what the server already bound.
#[must_use]
pub fn upgrade_seiva_toml(manifest: &str) -> (String, Vec<String>) {
    let value = toml::from_str::<toml::Value>(manifest).ok();
    let has = |table: &str, key: &str| {
        value
            .as_ref()
            .and_then(|v| v.get(table)?.get(key))
            .is_some()
    };
    let mut out = manifest.to_owned();
    let mut changes = Vec::new();
    if !out.ends_with('\n') {
        out.push('\n');
    }
    if !has("data", "layer") {
        if value.as_ref().and_then(|v| v.get("data")).is_some() {
            // A `[data]` table without the key: add it under the header.
            out = out.replacen("[data]\n", "[data]\nlayer = \"dorm\"\n", 1);
        } else {
            out.push_str(
                "\n[data]\n\
                 # Written by `seiva upgrade`: a manifest from before this key meant DORM.\n\
                 # sqlx (default for new projects) | seaorm | dorm (experimental) | external.\n\
                 layer = \"dorm\"\n",
            );
        }
        changes.push(
            "seiva.toml: `[data] layer = \"dorm\"` made explicit (what it already meant)"
                .to_owned(),
        );
    }
    if !has("server", "port") {
        if value.as_ref().and_then(|v| v.get("server")).is_some() {
            out = out.replacen(
                "[server]\n",
                &format!("[server]\nport = {DEFAULT_HTTP_PORT}\n"),
                1,
            );
        } else {
            out.push_str(&format!(
                "\n[server]\n\
                 # The port `seiva start` serves the monolith on (bound to 127.0.0.1).\n\
                 port = {DEFAULT_HTTP_PORT}\n"
            ));
        }
        changes.push(format!(
            "seiva.toml: `[server] port = {DEFAULT_HTTP_PORT}` added"
        ));
    }
    (out, changes)
}

/// Rewrites the version requirement of every [`FRAMEWORK_CRATES`] dependency in
/// a `Cargo.toml` to [`FRAMEWORK_VERSION`], in both the `seiva = "0.1"` and the
/// `seiva = { version = "0.1", … }` forms. Path-only entries are left alone.
/// Returns the new text and how many requirements changed. Pure.
#[must_use]
pub fn upgrade_framework_requirements(cargo_toml: &str) -> (String, usize) {
    let mut changed = 0;
    let mut out = String::with_capacity(cargo_toml.len());
    for line in cargo_toml.split_inclusive('\n') {
        let trimmed = line.trim_start();
        let krate = FRAMEWORK_CRATES.iter().find(|k| {
            trimmed
                .strip_prefix(**k)
                .is_some_and(|rest| rest.trim_start().starts_with('='))
        });
        let Some(_) = krate else {
            out.push_str(line);
            continue;
        };
        let value_at = line.find('=').map_or(0, |i| i + 1);
        let (head, rest) = line.split_at(value_at);
        let quote_at = if rest.trim_start().starts_with('{') {
            rest.find("version")
                .and_then(|v| rest[v..].find('"').map(|q| v + q))
        } else {
            rest.find('"')
        };
        let replaced = quote_at.and_then(|open| {
            let close = open + 1 + rest[open + 1..].find('"')?;
            let current = &rest[open + 1..close];
            (current != FRAMEWORK_VERSION).then(|| {
                format!(
                    "{head}{}\"{FRAMEWORK_VERSION}\"{}",
                    &rest[..open],
                    &rest[close + 1..]
                )
            })
        });
        match replaced {
            Some(new_line) => {
                changed += 1;
                out.push_str(&new_line);
            }
            None => out.push_str(line),
        }
    }
    (out, changed)
}

/// Moves a split service's generated `compose.yaml` / `Delonixfile` from port
/// `from` to `to`: the host mapping, `SEIVA_HTTP_ADDR` and `EXPOSE`. Pure.
#[must_use]
pub fn retarget_service_port(text: &str, from: u16, to: u16) -> String {
    text.replace(&format!("\"{from}:{from}\""), &format!("\"{to}:{to}\""))
        .replace(&format!("0.0.0.0:{from}"), &format!("0.0.0.0:{to}"))
        .replace(&format!("EXPOSE {from}"), &format!("EXPOSE {to}"))
}

/// The port a newly split service gets: the first one above the monolith's that
/// no other split service holds. Gaps left by `seiva module merge` are reused.
#[must_use]
pub fn next_service_port(project_port: u16, taken: &[u16]) -> Option<u16> {
    (project_port.checked_add(1)?..=u16::MAX).find(|p| !taken.contains(p))
}

/// Rewrites the `[data] layer = "..."` line in a `seiva.toml` manifest to `layer`.
/// Pure. If no `layer =` line is present (a hand-edited manifest), the manifest is
/// returned unchanged — the reader defaults to DORM, so the result stays coherent.
#[must_use]
pub fn set_project_data_layer(seiva: &str, layer: DataLayer) -> String {
    let mut in_data = false;
    let mut out = String::with_capacity(seiva.len());
    for line in seiva.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with('[') {
            in_data = trimmed.starts_with("[data]");
        }
        if in_data && trimmed.starts_with("layer") && trimmed.contains('=') {
            out.push_str(&format!("layer = \"{}\"\n", layer.as_str()));
        } else {
            out.push_str(line);
            out.push('\n');
        }
    }
    // Preserve the absence of a trailing newline only if the input lacked one.
    if !seiva.ends_with('\n') {
        out.pop();
    }
    out
}

/// Files for a new project `name` of the given [`ProjectKind`]. Paths are relative
/// to the new `name/` dir.
pub fn project_files(name: &str, kind: ProjectKind) -> Result<Vec<GeneratedFile>, ScaffoldError> {
    project_files_with_data(name, kind, DataLayer::default())
}

/// [`project_files`] for a chosen data layer (`seiva project new --data`): the
/// layer is recorded in `seiva.toml`'s `[data] layer`, which `seiva module new`
/// inherits and `seiva db` follows.
pub fn project_files_with_data(
    name: &str,
    kind: ProjectKind,
    data: DataLayer,
) -> Result<Vec<GeneratedFile>, ScaffoldError> {
    validate_name(name)?;
    let app = format!("{name}-api");
    let file = |path: &str, contents: String| GeneratedFile {
        path: path.to_owned(),
        contents,
    };

    // The composition root is always `apps/<name>-api` (the application entrypoint,
    // regardless of kind) so the `start`/`openapi`/`db seed`/`module` tooling that
    // resolves `<name>-api` keeps working; the `kind` lives in `seiva.toml` and the
    // `main.rs` shape varies (ADR 0024).
    let mut files = vec![
        file("seiva.toml", seiva_toml_with_data(name, kind, data)),
        file("Cargo.toml", workspace_cargo_toml(&app)),
        file(".gitignore", "/target\n**/*.rs.bk\n.env\n".to_owned()),
        file("README.md", project_readme(name, kind)),
        file(&format!("apps/{app}/Cargo.toml"), bin_cargo_toml(&app, kind)),
        file(&format!("apps/{app}/src/main.rs"), main_rs_for(name, kind)),
        // Cloud-native packaging: a distroless multi-stage image and a compose
        // file that `delonix stack up` (or `docker compose`) runs.
        file("Delonixfile", delonixfile(&app, kind, DEFAULT_HTTP_PORT)),
        file("compose.yaml", compose_yaml(name, kind)),
        file(".dockerignore", dockerignore()),
        // shared/kernel: shared value types, no business rules.
        file("shared/kernel/Cargo.toml", lib_cargo_toml("kernel", &[])),
        file(
            "shared/kernel/src/lib.rs",
            "//! Shared value types across modules. No business rules live here.\n\n/// A tenant identifier, shared by every module's scope.\n#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]\npub struct TenantId(pub u128);\n".to_owned(),
        ),
    ];
    // Only the module-hosting `api` kind ships the project schema and the
    // `modules/` dir; worker/gateway/event do not host business modules.
    if kind.hosts_modules() {
        files.push(file(&format!("schema/{name}.schema"), project_schema()));
        files.push(file("modules/.keep", String::new()));
    }
    Ok(files)
}

/// Dispatches to the composition-root `main.rs` template for the kind.
fn main_rs_for(name: &str, kind: ProjectKind) -> String {
    match kind {
        ProjectKind::Api => app_main_rs(name),
        ProjectKind::Worker => worker_main_rs(name),
        ProjectKind::Gateway => gateway_main_rs(name),
        ProjectKind::Event => event_main_rs(name),
    }
}

/// The project README, which names the kind and its run shape.
fn project_readme(name: &str, kind: ProjectKind) -> String {
    let (nature, next) = match kind {
        ProjectKind::Api => (
            "an HTTP+gRPC API server that hosts your modules",
            "Add a module with `seiva module new <name>`, then run `seiva start`.",
        ),
        ProjectKind::Worker => (
            "a background worker service (no business HTTP surface)",
            "Edit the worker pass in `apps/{name}-api/src/main.rs`, then run `seiva start`.",
        ),
        ProjectKind::Gateway => (
            "an HTTP edge/gateway (BFF) shell that aggregates upstream services",
            "Add your upstream calls where the composition root marks them, then `seiva start`.",
        ),
        ProjectKind::Event => (
            "an event-processor that drains the event bus and reacts (choreography)",
            "Register your subscribers in `apps/{name}-api/src/main.rs`, then run `seiva start`.",
        ),
    };
    let next = next.replace("{name}", name);
    format!(
        "# {name}\n\nA Delonix Seiva project (kind: `{kind}`) — {nature}.\n\n{next}\n\n\
         Build a distroless, non-root image with `delonix stack up` (see the `Delonixfile`\n\
         and `compose.yaml`).\n",
        kind = kind.as_str(),
    )
}

/// Files for a new module `module`, relative to the project root.
///
/// The emitted crates are wired to the real framework transports: the `facade`
/// carries a `#[seiva::facade]` trait, the `interface` a `#[seiva::controller]`
/// adapter that yields `<trait>_router` plus the OpenAPI/proto generation, and
/// the `application` implements the facade over `seiva-core`. See the module
/// docs for the full shape and the layering decision.
///
/// The infrastructure crate starts on the in-memory adapter, so a generated
/// project compiles and runs with **no database and no ORM**; see
/// [`module_files_with_dorm_adapter`] for the typed DORM repository.
pub fn module_files(module: &str, admin: bool) -> Result<Vec<GeneratedFile>, ScaffoldError> {
    module_files_with(module, admin, false)
}

/// Files for a new module, like [`module_files`], whose infrastructure crate also
/// gains, **behind its `dorm` feature**, a typed DORM-backed repository
/// (`dorm_adapter::DormRecordRepository`) over a `#[derive(Model)]` row — the paved
/// typed path, modelled on the compile-proven `apps/dorm-e2e`. The in-memory adapter
/// the composition root wires by default is left untouched, so the generated project
/// still builds DORM-free. `seiva module new --data dorm` (asked for explicitly)
/// emits this shape.
pub fn module_files_with_dorm_adapter(
    module: &str,
    admin: bool,
) -> Result<Vec<GeneratedFile>, ScaffoldError> {
    module_files_with(module, admin, true)
}

fn module_files_with(
    module: &str,
    admin: bool,
    dorm_adapter: bool,
) -> Result<Vec<GeneratedFile>, ScaffoldError> {
    validate_new_module_name(module)?;
    // A validated name is already lowercase snake_case, so `snake == module`;
    // we keep the name explicit for the crate-import spellings (`<snake>_facade`).
    let snake = module.replace('-', "_");
    // The facade trait (and its `<Trait>Facade` descriptor, router name and
    // resource path) is named after the module in PascalCase: `order_items`
    // yields the trait `OrderItems` and the builder `order_items_router`.
    let pascal = to_pascal_case(&snake);
    let base = format!("modules/{module}");
    let file = |path: String, contents: String| GeneratedFile { path, contents };

    // Infrastructure: in-memory by default; `--data dorm` appends a feature-gated
    // typed DORM adapter to the crate (and the optional ORM deps to its manifest), so
    // the ORM enters only when the `dorm` feature is on — the gateway boundary.
    let mut infra_lib = infrastructure_lib(&snake);
    let mut infra_cargo = infrastructure_cargo_toml(module);
    if dorm_adapter {
        infra_lib.push_str(&infrastructure_dorm_adapter(&snake));
        infra_cargo.push_str(&infrastructure_dorm_features());
    }

    Ok(vec![
        file(format!("{base}/module.toml"), module_toml(module)),
        // facade: the versioned contract + wire DTOs (serde + Validate + Problem).
        file(
            format!("{base}/facade/Cargo.toml"),
            facade_cargo_toml(module),
        ),
        file(
            format!("{base}/facade/src/lib.rs"),
            facade_lib(module, &pascal),
        ),
        // domain: entities and rules; depends only on shared/kernel.
        file(
            format!("{base}/domain/Cargo.toml"),
            domain_cargo_toml(module),
        ),
        file(format!("{base}/domain/src/lib.rs"), domain_lib()),
        // application: facade impl over the repository port + seiva-core. No
        // transport, no framework runtime, no DORM.
        file(
            format!("{base}/application/Cargo.toml"),
            application_cargo_toml(module),
        ),
        file(
            format!("{base}/application/src/lib.rs"),
            application_lib(&snake, &pascal),
        ),
        // infrastructure: the in-memory repository adapter, plus a feature-gated
        // typed DORM adapter when `--data dorm` was chosen.
        file(format!("{base}/infrastructure/Cargo.toml"), infra_cargo),
        file(format!("{base}/infrastructure/src/lib.rs"), infra_lib),
        // interface: the transport — the #[seiva::controller] adapter and the
        // OpenAPI/proto generation from the facade descriptor.
        file(
            format!("{base}/interface/Cargo.toml"),
            interface_cargo_toml(module),
        ),
        file(
            format!("{base}/interface/src/lib.rs"),
            interface_lib(&snake, &pascal, admin),
        ),
        // seed/: reference data, loaded on every boot through the data layer with
        // an idempotent upsert (ADR 0022). The first column `id` is a stable
        // textual key hashed to a deterministic id, so a reseed overwrites.
        file(format!("{base}/seed/record.csv"), seed_csv()),
        // demo/: demonstration data, loaded only in dev through the facade (so it
        // exercises the domain invariants). Safe to be rich — it never ships to prod.
        file(format!("{base}/demo/record.csv"), demo_csv()),
    ])
}

/// The five layers, in the order a lite module's `lib.rs` declares them.
const LITE_LAYERS: [&str; 5] = [
    "facade",
    "domain",
    "application",
    "infrastructure",
    "interface",
];

/// Files for a new **lite** module (ADR 0058): one crate, `modules/<m>/`, whose
/// five layers are the Rust modules `src/facade.rs` … `src/interface.rs`.
///
/// The layer sources are exactly the ones [`module_files`] generates, with each
/// cross-layer crate path (`notes_facade::`) rewritten to the sibling module
/// (`crate::facade::`), so the two shapes cannot drift apart: a fix to a layer
/// generator reaches both. The manifest is the union of the five layer manifests'
/// dependencies minus the module's own layer crates. `module.toml` records
/// `shape = "lite"`, which is how `seiva lint`, `service add` and the
/// composition root tell the shapes apart.
///
/// # Errors
///
/// [`ScaffoldError::InvalidName`] for a name that is not snake_case.
pub fn lite_module_files(module: &str, admin: bool) -> Result<Vec<GeneratedFile>, ScaffoldError> {
    lite_module_files_with(module, admin, false)
}

/// [`lite_module_files`] plus the typed DORM repository (`seiva module new <m>
/// --shape lite --data dorm`): the same `dorm_adapter` a layered module gets in
/// its `infrastructure` crate, appended to `src/infrastructure.rs`, and the same
/// optional `dorm-core`/`dorm-derive` behind a `dorm` feature — now the lite
/// crate's feature, because the crate is the whole module. With the feature off
/// (the default) the crate names no ORM, as before.
///
/// # Errors
///
/// [`ScaffoldError::InvalidName`] for a name that is not snake_case.
pub fn lite_module_files_with_dorm_adapter(
    module: &str,
    admin: bool,
) -> Result<Vec<GeneratedFile>, ScaffoldError> {
    lite_module_files_with(module, admin, true)
}

fn lite_module_files_with(
    module: &str,
    admin: bool,
    dorm_adapter: bool,
) -> Result<Vec<GeneratedFile>, ScaffoldError> {
    let layered = module_files_with(module, admin, dorm_adapter)?;
    let snake = module.replace('-', "_");
    let base = format!("modules/{module}");
    let find = |path: String| {
        layered
            .iter()
            .find(|f| f.path == path)
            .map(|f| f.contents.clone())
            .unwrap_or_default()
    };
    let mut out = Vec::new();
    let mut manifests = Vec::new();
    for layer in LITE_LAYERS {
        manifests.push(find(format!("{base}/{layer}/Cargo.toml")));
        let mut source = find(format!("{base}/{layer}/src/lib.rs"));
        for target in LITE_LAYERS {
            source = source.replace(&format!("{snake}_{target}"), &format!("crate::{target}"));
        }
        // A layer file sits one directory higher than a layer crate's `src/lib.rs`.
        source = source
            .replace("\"../../seed/", "\"../seed/")
            .replace("\"../../demo/", "\"../demo/");
        out.push(GeneratedFile {
            path: format!("{base}/src/{layer}.rs"),
            contents: source,
        });
    }
    out.insert(
        0,
        GeneratedFile {
            path: format!("{base}/src/lib.rs"),
            contents: lite_lib_rs(module),
        },
    );
    out.insert(
        0,
        GeneratedFile {
            path: format!("{base}/Cargo.toml"),
            contents: lite_cargo_toml(module, &manifests),
        },
    );
    for file in layered {
        if file.path.ends_with("/module.toml") {
            out.insert(
                0,
                GeneratedFile {
                    path: file.path,
                    contents: file.contents.replacen(
                        "facade = \"v1\"\n",
                        "facade = \"v1\"\n\
                         # Layout (ADR 0058): \"lite\" = one crate, the five layers as modules,\n\
                         # the dependency rule checked by `seiva lint`; \"layered\" = five crates.\n\
                         shape = \"lite\"\n",
                        1,
                    ),
                },
            );
        } else if file.path.contains("/seed/") || file.path.contains("/demo/") {
            out.push(file);
        }
    }
    Ok(out)
}

/// A lite module's `src/lib.rs`: the five layer modules, in dependency order.
/// Public so `seiva module reshape --to lite` writes the very file `seiva module
/// new --shape lite` does.
#[must_use]
pub fn lite_lib_rs(module: &str) -> String {
    let pascal = to_pascal_case(module);
    format!(
        "//! The `{module}` module, in the **lite** shape (ADR 0058): one crate, the\n\
         //! five layers as modules. The layers and their dependency rule are the same\n\
         //! as a layered module's — `facade` is the contract (`{pascal}`), `domain` the\n\
         //! rules, `application` the use cases over ports, `infrastructure` the\n\
         //! adapters, `interface` the transport — but here the compiler does not refuse\n\
         //! a forbidden edge: `seiva lint` does, by reading the paths each layer names.\n\
         //! Run it in CI. When the module outgrows one crate, move to the layered shape.\n\n\
         pub mod facade;\n\
         pub mod domain;\n\
         pub mod application;\n\
         pub mod infrastructure;\n\
         pub mod interface;\n"
    )
}

/// A lite module's `Cargo.toml`: the union of the five layer manifests'
/// `[dependencies]` and `[dev-dependencies]`, first spelling wins, without the
/// module's own layer crates (they are modules of this crate now).
fn lite_cargo_toml(module: &str, manifests: &[String]) -> String {
    // `[features]` too: `--data dorm` gives `infrastructure` a `dorm` feature, and
    // in a lite module that feature is the crate's.
    let mut sections: Vec<(&str, Vec<String>)> = vec![
        ("dependencies", Vec::new()),
        ("dev-dependencies", Vec::new()),
        ("features", Vec::new()),
    ];
    for manifest in manifests {
        let mut current: Option<usize> = None;
        for line in manifest.lines() {
            let trimmed = line.trim();
            if let Some(name) = trimmed.strip_prefix('[').and_then(|t| t.strip_suffix(']')) {
                current = sections.iter().position(|(section, _)| *section == name);
                continue;
            }
            let Some(index) = current else { continue };
            let Some((name, _)) = trimmed.split_once(" = ") else {
                continue;
            };
            if trimmed.starts_with('#') || name.starts_with(&format!("{module}-")) {
                continue;
            }
            let lines = &mut sections[index].1;
            match lines
                .iter_mut()
                .find(|l| l.split_once(" = ").map(|(n, _)| n) == Some(name))
            {
                None => lines.push(trimmed.to_owned()),
                // The same dependency with features on top: `interface` asks `seiva`
                // for `http`, and the layer before it asked for none.
                Some(line) if trimmed.starts_with(line.trim_end_matches(" }")) => {
                    trimmed.clone_into(line);
                }
                Some(_) => {}
            }
        }
    }
    let mut out = format!(
        "[package]\nname = \"{module}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n\
         # A lite module (ADR 0058): one crate, so its dependencies are the union of\n\
         # what its five layers need. Which layer may name which crate is checked by\n\
         # `seiva lint` from the source, not by this manifest.\n"
    );
    for (section, lines) in sections {
        if lines.is_empty() {
            continue;
        }
        if section == "features" {
            out.push_str(
                "\n# `dorm` turns on `infrastructure::dorm_adapter`, the typed DORM repository;\n\
                 # off by default, so the module names no ORM.",
            );
        }
        out.push_str(&format!("\n[{section}]\n"));
        for line in lines {
            out.push_str(&line);
            out.push('\n');
        }
    }
    out
}

/// Inserts a module into the workspace `Cargo.toml` members, in its shape: five
/// layer crates, or the one lite crate. Pure.
pub fn add_module_to_workspace(
    cargo: &str,
    module: &str,
    shape: ModuleShape,
) -> Result<String, ScaffoldError> {
    match shape {
        ModuleShape::Layered => add_members_to_workspace(cargo, module),
        ModuleShape::Lite => {
            if cargo.contains(&format!("\"modules/{module}\""))
                || cargo.contains(&format!("\"modules/{module}/facade\""))
            {
                return Err(ScaffoldError::AlreadyPresent(format!("module `{module}`")));
            }
            let anchor_line = cargo
                .lines()
                .find(|line| line.trim() == MEMBERS_ANCHOR)
                .ok_or_else(|| ScaffoldError::MissingAnchor {
                    anchor: MEMBERS_ANCHOR.to_owned(),
                    what: "Cargo.toml".to_owned(),
                })?;
            let indent: String = anchor_line
                .chars()
                .take_while(|c| c.is_whitespace())
                .collect();
            Ok(cargo.replacen(
                anchor_line,
                &format!("{indent}\"modules/{module}\",\n{anchor_line}"),
                1,
            ))
        }
    }
}

/// [`add_module_to_app_manifest`] for a module in `shape`: a lite module is one
/// path dependency instead of two. Pure.
pub fn add_shaped_module_to_app_manifest(
    cargo: &str,
    module: &str,
    shape: ModuleShape,
) -> Result<String, ScaffoldError> {
    if shape == ModuleShape::Lite && cargo.contains(&format!("{module} = {{ path")) {
        return Err(ScaffoldError::AlreadyPresent(format!("module `{module}`")));
    }
    add_module_to_app_manifest(cargo, module).map(|out| for_shape(&out, module, shape))
}

/// [`wire_module_in_main`] for a module in `shape`: a lite module's controller and
/// adapters are reached as `<m>::interface::…` / `<m>::infrastructure::…`. Pure.
pub fn wire_shaped_module_in_main(
    main_rs: &str,
    module: &str,
    shape: ModuleShape,
) -> Result<String, ScaffoldError> {
    if shape == ModuleShape::Lite
        && main_rs.contains(&format!("{module}::interface::{module}_router("))
    {
        return Err(ScaffoldError::AlreadyPresent(format!("module `{module}`")));
    }
    wire_module_in_main(main_rs, module).map(|out| for_shape(&out, module, shape))
}

/// Inserts a module's layer crates into the workspace `Cargo.toml` members,
/// before the managed anchor. Pure.
pub fn add_members_to_workspace(cargo: &str, module: &str) -> Result<String, ScaffoldError> {
    let anchor_line = cargo
        .lines()
        .find(|line| line.trim() == MEMBERS_ANCHOR)
        .ok_or_else(|| ScaffoldError::MissingAnchor {
            anchor: MEMBERS_ANCHOR.to_owned(),
            what: "Cargo.toml".to_owned(),
        })?;
    let indent: String = anchor_line
        .chars()
        .take_while(|c| c.is_whitespace())
        .collect();

    let additions: String = module_member_paths(module)
        .iter()
        .map(|path| format!("{indent}\"{path}\",\n"))
        .collect();
    if cargo.contains(&format!("\"modules/{module}/facade\"")) {
        return Err(ScaffoldError::AlreadyPresent(format!("module `{module}`")));
    }
    Ok(cargo.replacen(anchor_line, &format!("{additions}{anchor_line}"), 1))
}

/// Inserts the module's `interface`/`infrastructure` path dependencies into the
/// app crate's `Cargo.toml`, before the managed anchor — so the composition root
/// links the module (and its facade registers for `seiva openapi`). Pure.
pub fn add_module_to_app_manifest(cargo: &str, module: &str) -> Result<String, ScaffoldError> {
    let anchor_line = cargo
        .lines()
        .find(|line| line.trim() == APP_MODULE_DEPS_ANCHOR)
        .ok_or_else(|| ScaffoldError::MissingAnchor {
            anchor: APP_MODULE_DEPS_ANCHOR.to_owned(),
            what: "apps/<name>-api/Cargo.toml".to_owned(),
        })?;
    if cargo.contains(&format!("{module}-interface = {{ path")) {
        return Err(ScaffoldError::AlreadyPresent(format!("module `{module}`")));
    }
    let indent: String = anchor_line
        .chars()
        .take_while(|c| c.is_whitespace())
        .collect();
    let additions = format!(
        "{indent}{module}-interface = {{ path = \"../../modules/{module}/interface\" }}\n\
         {indent}{module}-infrastructure = {{ path = \"../../modules/{module}/infrastructure\" }}\n"
    );
    Ok(cargo.replacen(anchor_line, &format!("{additions}{anchor_line}"), 1))
}

/// Inserts the module's router merge into the composition root's `main.rs`, before
/// the managed anchor, picking the in-memory adapters. Shadows `modules` so each
/// merge composes. Pure; the controller/router/adapter names follow the generated
/// module's shape (`<m>_router`, `<Pascal>Controller`, the in-memory adapters).
pub fn wire_module_in_main(main_rs: &str, module: &str) -> Result<String, ScaffoldError> {
    let anchor_line = main_rs
        .lines()
        .find(|line| line.trim() == MODULE_MERGES_ANCHOR)
        .ok_or_else(|| ScaffoldError::MissingAnchor {
            anchor: MODULE_MERGES_ANCHOR.to_owned(),
            what: "apps/<name>-api/src/main.rs".to_owned(),
        })?;
    if main_rs.contains(&format!("{module}_interface::{module}_router(")) {
        return Err(ScaffoldError::AlreadyPresent(format!("module `{module}`")));
    }
    let pascal = to_pascal_case(module);
    let indent: String = anchor_line
        .chars()
        .take_while(|c| c.is_whitespace())
        .collect();
    // The dev gate for demo data is declared once, with the first module wired —
    // so a freshly generated project (no modules yet) stays warning-clean (ADR 0022).
    let gate = if main_rs.contains("let load_demo =") {
        String::new()
    } else {
        format!(
            "{indent}// Seed + demo data (ADR 0022): each module loads its `seed/` data on\n\
             {indent}// every boot (idempotent upsert); `demo/` loads only when this gate is\n\
             {indent}// set — dev, or an explicit SEIVA_LOAD_DEMO.\n\
             {indent}let load_demo = config.env.is_development() || std::env::var(\"SEIVA_LOAD_DEMO\").is_ok();\n"
        )
    };
    let merge = format!(
        "{gate}{indent}// `{module}`: build the repo, load its seed (idempotent, always), then\n\
         {indent}// build the controller over it; load demo through the facade in dev.\n\
         {indent}let {module}_repo = {module}_infrastructure::InMemoryRecordRepository::new();\n\
         {indent}let _ = {module}_infrastructure::load_seed(&{module}_repo).await;\n\
         {indent}let {module}_controller = {module}_interface::{pascal}Controller::new(\n\
         {indent}    {module}_repo.clone(),\n\
         {indent}    {module}_infrastructure::CounterIdGenerator::default(),\n\
         {indent}    {module}_infrastructure::DirectUnitOfWork,\n\
         {indent}    {module}_infrastructure::LoggingEventPublisher,\n\
         {indent});\n\
         {indent}if load_demo {{\n\
         {indent}    let _ = {module}_interface::load_demo(&{module}_controller).await;\n\
         {indent}}}\n\
         {indent}let modules = modules.merge({module}_interface::{module}_router({module}_controller));\n"
    );
    Ok(main_rs.replacen(anchor_line, &format!("{merge}{anchor_line}"), 1))
}

// =============================================================================
// Module split / merge — promoting a module to its own microservice and back.
//
// A module is already five independent crates; "splitting" it does not move any
// code, it adds a *second* composition root — a standalone binary that mounts
// only that module — so the same module runs both inside the monolith
// (`apps/<project>-api`) and on its own (`apps/<module>-service`). `module.toml`
// records the chosen mode. Merging removes the service binary and resets the mode.
// This is the deployment knob behind "one codebase, monolith or microservices".
// =============================================================================

/// The workspace member path of a module's standalone service binary.
#[must_use]
pub fn service_member_path(module: &str) -> String {
    format!("apps/{module}-service")
}

/// Files for a module's standalone service binary, relative to the project root.
///
/// Emits `apps/<module>-service/` — a composition root over the runtime serve
/// loop that mounts **only** this module's generated router (the same in-memory
/// adapters the monolith wires by default), plus the framework routes
/// (`/health`, `/openapi.json`, `/docs`, `/redoc`, `/scalar`) and a distroless
/// `Delonixfile`. It links the module by path, so `seiva openapi` run against the
/// service documents exactly this module's contract.
///
/// The service also **owns its own data** (F5 / microservices decentralized data):
/// its `compose.yaml` brings up a database the service alone connects to, read
/// from `<MODULE>_DATABASE_URL` ([`module_database_env`]) — the variable the
/// project schema's `datasource <module>` names (ADR 0055) — and a README
/// spelling out the ownership. The module's `seed/` (ADR 0022) loads into THIS
/// service's store on boot.
pub fn service_files(module: &str) -> Result<Vec<GeneratedFile>, ScaffoldError> {
    service_files_with_port(module, DEFAULT_HTTP_PORT + 1)
}

/// [`service_files`] for a service that listens on `port`: its `Delonixfile`
/// exposes it and its `compose.yaml` maps and binds it. `seiva module split`
/// picks the port with [`next_service_port`], so every split service gets its
/// own and none clashes with the monolith's. The data layer is the default
/// ([`DataLayer::Sqlx`]); [`service_files_for_layer`] takes the project's.
pub fn service_files_with_port(
    module: &str,
    port: u16,
) -> Result<Vec<GeneratedFile>, ScaffoldError> {
    service_files_for_layer(module, port, DataLayer::default())
}

/// [`service_files_with_port`] for a project on the data layer `layer` (its
/// `seiva.toml` `[data] layer`). The layer only shapes what the service is told
/// about its database: every layer reads it from the schema's
/// `<MODULE>_DATABASE_URL`; a DORM service also gets `DELONIX_ORM_DSN`, the
/// only name DORM's runtime reads, set to the same database.
pub fn service_files_for_layer(
    module: &str,
    port: u16,
    layer: DataLayer,
) -> Result<Vec<GeneratedFile>, ScaffoldError> {
    service_files_for_shape(module, port, layer, ModuleShape::Layered)
}

/// [`service_files_for_layer`] for a module in `shape`: a lite module's service
/// links its one crate and names `<m>::interface::…` (ADR 0058), so a lite module
/// runs as a microservice exactly as a layered one does.
pub fn service_files_for_shape(
    module: &str,
    port: u16,
    layer: DataLayer,
    shape: ModuleShape,
) -> Result<Vec<GeneratedFile>, ScaffoldError> {
    validate_name(module)?;
    let app = format!("{module}-service");
    let base = format!("apps/{app}");
    let file = |path: String, contents: String| GeneratedFile { path, contents };
    Ok(vec![
        file(
            format!("{base}/Cargo.toml"),
            for_shape(&service_cargo_toml(module), module, shape),
        ),
        file(
            format!("{base}/src/main.rs"),
            for_shape(&service_main_rs(module), module, shape),
        ),
        // A split service is an HTTP server (it serves the module's router).
        file(
            format!("{base}/Delonixfile"),
            delonixfile(&app, ProjectKind::Api, port),
        ),
        // Database-per-service: this service owns its data, never the monolith's.
        file(
            format!("{base}/compose.yaml"),
            service_compose_yaml(module, port, layer),
        ),
        file(format!("{base}/README.md"), service_readme(module, layer)),
    ])
}

/// How a split service of a project on `layer` persists to its own database:
/// one paragraph, shared by the service README and `seiva module split`'s
/// output, so neither tells a sqlx project to turn on DORM. Pure.
#[must_use]
pub fn service_data_note(module: &str, layer: DataLayer) -> String {
    let env = module_database_env(module);
    match layer {
        DataLayer::Sqlx => format!(
            "The generated code starts on the in-memory adapter; to persist, connect a sqlx \
             pool to `{env}` and swap the adapter in the service's composition root \
             (migrate with `sqlx migrate`)."
        ),
        DataLayer::SeaOrm => format!(
            "The generated code starts on the in-memory adapter; to persist, connect SeaORM \
             to `{env}` and swap the adapter in the service's composition root (migrate with \
             `sea-orm-cli`)."
        ),
        DataLayer::Dorm => format!(
            "The generated code starts on the in-memory adapter; enable the `dorm` feature \
             to persist through DORM. DORM's runtime reads `{DORM_DSN_ENV}`, which the \
             compose file sets to the same database as `{env}`."
        ),
        DataLayer::External => {
            format!("The project owns persistence (`external`): point your own adapter at `{env}`.")
        }
    }
}

/// The split service's `compose.yaml`: the service plus the database **it alone
/// owns** (F5 — microservices decentralized data management). The service reads
/// it from `<MODULE>_DATABASE_URL`, the name the project schema's
/// `datasource <module>` gives it; a DORM service gets `DELONIX_ORM_DSN` too.
fn service_compose_yaml(module: &str, port: u16, layer: DataLayer) -> String {
    let env = module_database_env(module);
    let dsn = format!("postgres://{module}:{module}@{module}-db:5432/{module}");
    let dorm = if layer == DataLayer::Dorm {
        format!(
            "\x20     # DORM's runtime reads only DELONIX_ORM_DSN: the same database.\n\
             \x20     {DORM_DSN_ENV}: {dsn}\n"
        )
    } else {
        String::new()
    };
    format!(
        "# `{module}` service — run with `delonix stack up` (or `docker compose up`)\n\
         # from this directory. This service OWNS its data: its OWN database, never\n\
         # the monolith's and never another service's (decentralized data).\n\
         services:\n\
         \x20 {module}-service:\n\
         \x20   build:\n\
         \x20     # The service crate depends on the module crates by path, so the\n\
         \x20     # build context is the project root (two levels up).\n\
         \x20     context: ../..\n\
         \x20     dockerfile: apps/{module}-service/Delonixfile\n\
         \x20   image: {module}-service:dev\n\
         \x20   ports:\n\
         \x20     # Its own port (`port` in modules/{module}/module.toml), so it runs\n\
         \x20     # next to the monolith and the other services without a clash.\n\
         \x20     - \"{port}:{port}\"\n\
         \x20   environment:\n\
         \x20     APP_ENV: production\n\
         \x20     SEIVA_HTTP_ADDR: 0.0.0.0:{port}\n\
         \x20     # The service's OWN database — `datasource {module}` in the project\n\
         \x20     # schema names it {env}. A separate database from every other\n\
         \x20     # service; the default in-memory adapter ignores it.\n\
         \x20     {env}: {dsn}\n\
         {dorm}\
         \x20   depends_on:\n\
         \x20     - {module}-db\n\
         \x20   restart: unless-stopped\n\
         \x20 # The database this service alone owns. No other service connects here.\n\
         \x20 {module}-db:\n\
         \x20   image: postgres:17\n\
         \x20   environment:\n\
         \x20     POSTGRES_USER: {module}\n\
         \x20     POSTGRES_PASSWORD: {module}\n\
         \x20     POSTGRES_DB: {module}\n\
         \x20   restart: unless-stopped\n"
    )
}

/// The split service's README, spelling out that it owns its own data.
fn service_readme(module: &str, layer: DataLayer) -> String {
    let env = module_database_env(module);
    let note = service_data_note(module, layer);
    format!(
        "# {module} service\n\n\
         A standalone Delonix Seiva service produced by `seiva module split {module}`.\n\
         It mounts ONLY the `{module}` module and **owns its own data** — a separate\n\
         database from the monolith and from every other service (microservices\n\
         decentralized data management). The project schema records it as\n\
         `datasource {module}`, read from `{env}`, and the `compose.yaml` here brings\n\
         this service up with its own `{module}-db`.\n\n\
         {note}\n\n\
         Run with `delonix stack up` from this directory. The module's `seed/`\n\
         reference data loads into THIS service's store on boot, and `demo/` in dev\n\
         (ADR 0022).\n\n\
         `seiva module merge {module}` removes this service, and its datasource from\n\
         the project schema, and returns the module to running inside the monolith.\n"
    )
}

/// The service binary's `Cargo.toml`: the framework crates plus this one module's
/// `interface`/`infrastructure` crates, linked by path. No managed anchors — a
/// single-module service mounts exactly one module, baked in.
fn service_cargo_toml(module: &str) -> String {
    format!(
        "[package]\nname = \"{module}-service\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n\
         [dependencies]\n\
         # The service runtime: the serve loop, 12-factor config, structured logging\n\
         # and the shutdown signal — shared with the monolith composition root.\n\
         seiva = \"{FRAMEWORK_VERSION}\"\n\
         axum = \"0.8\"\n\
         serde_json = \"1\"\n\
         tokio = {{ version = \"1\", features = [\"rt-multi-thread\", \"macros\"] }}\n\
         tracing = \"0.1\"\n\
         # The one module this service owns, linked by path:\n\
         {module}-interface = {{ path = \"../../modules/{module}/interface\" }}\n\
         {module}-infrastructure = {{ path = \"../../modules/{module}/infrastructure\" }}\n"
    )
}

/// The service binary's `main.rs`: a real Seiva server that mounts only this
/// module. Mirrors the monolith's composition root but with a single, baked-in
/// module merge instead of the managed anchor.
fn service_main_rs(module: &str) -> String {
    let pascal = to_pascal_case(module);
    let app = format!("{module}-service");
    format!(
        "//! Standalone service for the `{module}` module — its own composition root\n\
         //! and `main`. Produced by `seiva module split {module}`. It mounts only the\n\
         //! `{module}` module; the same module still runs inside the monolith\n\
         //! (`apps/<project>-api`). Keep business logic out of here.\n\n\
         use axum::Router;\n\
         use seiva::http::{{router_with_modules, Health}};\n\
         use seiva::server::{{\n\
         \x20   auth_from_config, observability, serve_router_with_drain, shutdown_signal, ServerConfig,\n\
         }};\n\
         use std::process::ExitCode;\n\n\
         #[tokio::main(flavor = \"multi_thread\")]\n\
         async fn main() -> ExitCode {{\n\
         \x20   // `seiva openapi` / `seiva proto` run this binary with SEIVA_EMIT set to\n\
         \x20   // print this service's contract (just the `{module}` facade) and exit.\n\
         \x20   if let Ok(kind) = std::env::var(\"SEIVA_EMIT\") {{\n\
         \x20       return emit_contract(&kind);\n\
         \x20   }}\n\n\
         \x20   observability::init();\n\n\
         \x20   let config = match ServerConfig::from_process_env() {{\n\
         \x20       Ok(config) => config,\n\
         \x20       Err(error) => {{\n\
         \x20           tracing::error!(%error, \"invalid configuration\");\n\
         \x20           return ExitCode::FAILURE;\n\
         \x20       }}\n\
         \x20   }};\n\n\
         \x20   let health = Health::starting();\n\
         \x20   // Transport security (CORS, trusted proxy, docs, rate limit) from SEIVA_*,\n\
         \x20   // and bearer JWTs from SEIVA_OIDC_* when set (a bad JWKS file fails the boot).\n\
         \x20   let security = config.security.clone();\n\
         \x20   let auth = match auth_from_config(&config) {{\n\
         \x20       Ok(auth) => auth,\n\
         \x20       Err(error) => {{\n\
         \x20           tracing::error!(%error, \"invalid authentication configuration\");\n\
         \x20           return ExitCode::FAILURE;\n\
         \x20       }}\n\
         \x20   }};\n\
         \x20   // Seed + demo (ADR 0022): load `{module}`'s seed (idempotent upsert)\n\
         \x20   // on every boot, and its demo through the facade only in dev.\n\
         \x20   let load_demo = config.env.is_development() || std::env::var(\"SEIVA_LOAD_DEMO\").is_ok();\n\
         \x20   let {module}_repo = {module}_infrastructure::InMemoryRecordRepository::new();\n\
         \x20   let _ = {module}_infrastructure::load_seed(&{module}_repo).await;\n\
         \x20   let {module}_controller = {module}_interface::{pascal}Controller::new(\n\
         \x20       {module}_repo.clone(),\n\
         \x20       {module}_infrastructure::CounterIdGenerator::default(),\n\
         \x20       {module}_infrastructure::DirectUnitOfWork,\n\
         \x20       {module}_infrastructure::LoggingEventPublisher,\n\
         \x20   );\n\
         \x20   if load_demo {{\n\
         \x20       let _ = {module}_interface::load_demo(&{module}_controller).await;\n\
         \x20   }}\n\
         \x20   // This service mounts ONLY the `{module}` module (in-memory adapters).\n\
         \x20   let modules = Router::new().merge({module}_interface::{module}_router({module}_controller));\n\
         \x20   if std::env::var(\"SEIVA_SEED\").is_ok() {{\n\
         \x20       tracing::info!(sources = seiva::seed::registered_seeds().len(), \"seed/demo applied\");\n\
         \x20       return ExitCode::SUCCESS;\n\
         \x20   }}\n\
         \x20   let app = router_with_modules(health.clone(), &security, auth, modules);\n\n\
         \x20   tracing::info!(env = %config.env, http = %config.http_addr, \"{app} starting\");\n\
         \x20   // On SIGTERM `/health/ready` turns 503 at once, but the listener keeps\n\
         \x20   // serving for SEIVA_SHUTDOWN_DRAIN_SECS (5s outside development) while the\n\
         \x20   // orchestrator takes the pod out of rotation; then in-flight requests finish.\n\
         \x20   let served = serve_router_with_drain(\n\
         \x20       config.http_addr,\n\
         \x20       app,\n\
         \x20       health,\n\
         \x20       config.shutdown_drain,\n\
         \x20       shutdown_signal(),\n\
         \x20   )\n\
         \x20   .await;\n\
         \x20   match served {{\n\
         \x20       Ok(()) => ExitCode::SUCCESS,\n\
         \x20       Err(error) => {{\n\
         \x20           tracing::error!(%error, \"serve failed\");\n\
         \x20           ExitCode::FAILURE\n\
         \x20       }}\n\
         \x20   }}\n\
         }}\n\n\
         /// Emits this service's contract from the `{module}` facade, then exits.\n\
         fn emit_contract(kind: &str) -> ExitCode {{\n\
         \x20   let facades = seiva::contract::registered_facades();\n\
         \x20   match kind {{\n\
         \x20       \"openapi\" => {{\n\
         \x20           let doc = seiva::openapi::openapi_document(\n\
         \x20               seiva::openapi::ApiInfo {{\n\
         \x20                   title: \"{module} service API\".to_string(),\n\
         \x20                   version: \"0.1.0\".to_string(),\n\
         \x20               }},\n\
         \x20               &facades,\n\
         \x20           );\n\
         \x20           match serde_json::to_string_pretty(&doc) {{\n\
         \x20               Ok(json) => {{\n\
         \x20                   println!(\"{{json}}\");\n\
         \x20                   ExitCode::SUCCESS\n\
         \x20               }}\n\
         \x20               Err(error) => {{\n\
         \x20                   eprintln!(\"seiva: {{error}}\");\n\
         \x20                   ExitCode::FAILURE\n\
         \x20               }}\n\
         \x20           }}\n\
         \x20       }}\n\
         \x20       \"proto\" => {{\n\
         \x20           for facade in &facades {{\n\
         \x20               println!(\"{{}}\", seiva::grpc::proto_document(facade));\n\
         \x20           }}\n\
         \x20           ExitCode::SUCCESS\n\
         \x20       }}\n\
         \x20       other => {{\n\
         \x20           eprintln!(\"seiva: unknown SEIVA_EMIT kind `{{other}}`\");\n\
         \x20           ExitCode::FAILURE\n\
         \x20       }}\n\
         \x20   }}\n\
         }}\n"
    )
}

/// Adds a single workspace member `path` before the managed members anchor,
/// idempotently (a no-op if already listed). Pure.
pub fn add_app_member(cargo: &str, path: &str) -> Result<String, ScaffoldError> {
    if cargo.contains(&format!("\"{path}\"")) {
        return Err(ScaffoldError::AlreadyPresent(format!("member `{path}`")));
    }
    let anchor_line = cargo
        .lines()
        .find(|line| line.trim() == MEMBERS_ANCHOR)
        .ok_or_else(|| ScaffoldError::MissingAnchor {
            anchor: MEMBERS_ANCHOR.to_owned(),
            what: "Cargo.toml".to_owned(),
        })?;
    let indent: String = anchor_line
        .chars()
        .take_while(|c| c.is_whitespace())
        .collect();
    Ok(cargo.replacen(
        anchor_line,
        &format!("{indent}\"{path}\",\n{anchor_line}"),
        1,
    ))
}

/// Removes a single workspace member line for `path` (the inverse of
/// [`add_app_member`]). Pure; a no-op if the member is absent.
pub fn remove_app_member(cargo: &str, path: &str) -> String {
    cargo
        .lines()
        .filter(|line| line.trim().trim_end_matches(',').trim_matches('"') != path)
        .map(|l| format!("{l}\n"))
        .collect()
}

/// Sets the module's deployment mode in its `module.toml`, inserting a
/// `mode = "<mode>"` line under `[module]` or replacing the existing one. Pure.
pub fn set_module_mode(module_toml: &str, mode: &str) -> Result<String, ScaffoldError> {
    let line = format!("mode = \"{mode}\"");
    if module_toml
        .lines()
        .any(|l| l.trim_start().starts_with("mode ="))
    {
        return Ok(module_toml
            .lines()
            .map(|l| {
                if l.trim_start().starts_with("mode =") {
                    let indent: String = l.chars().take_while(|c| c.is_whitespace()).collect();
                    format!("{indent}{line}\n")
                } else {
                    format!("{l}\n")
                }
            })
            .collect());
    }
    let anchor = module_toml
        .lines()
        .find(|l| l.trim() == "[module]")
        .ok_or_else(|| ScaffoldError::MissingAnchor {
            anchor: "[module]".to_owned(),
            what: "module.toml".to_owned(),
        })?;
    Ok(module_toml.replacen(anchor, &format!("{anchor}\n{line}"), 1))
}

/// The declarative integration contract for an optional Seiva extension (ADR
/// 0010): pure data describing how a composition root wires the extension in — a
/// feature of `seiva` to turn on (ADR 0061) and a mount statement to insert at the
/// managed composition point. `seiva ext add` reads this and applies the edits; it is
/// **never** a `build.rs` or an install script, and the feature alone never mounts
/// routes — the mount is explicit and recompiled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExtensionManifest {
    /// The argument of `seiva ext add`, which is also the feature of `seiva`.
    pub feature: &'static str,
    /// The crate it was before ADR 0061; `seiva ext add` still takes that name.
    pub former_crate: &'static str,
    /// The statement inserted at the managed composition point, shadowing `app`.
    pub mount_stmt: &'static str,
    /// A one-line human description for the CLI.
    pub summary: &'static str,
}

/// The first-party admin console's integration contract.
pub const CONSOLE_ADMIN_EXTENSION: ExtensionManifest = ExtensionManifest {
    feature: "console-admin",
    former_crate: "seiva-console-admin",
    // Mounts into `modules` BEFORE `router_with_modules` layers them, so /admin is
    // covered by authn/security-headers/rate-limit (see the composition point).
    mount_stmt: "let modules = seiva::console_admin::mount(modules);",
    summary: "The optional admin console at /admin (ADR 0008/0009).",
};

/// The first-party extensions `seiva ext add` knows how to wire, by name.
/// Kept tiny and first-party on purpose: `seiva` fetches and executes **nothing**
/// to discover how to install an extension. A third-party extension ships the
/// same shape as a `seiva-extension.toml`, which the independent DX reads.
#[must_use]
pub fn extension_manifest(name: &str) -> Option<ExtensionManifest> {
    EXTENSIONS
        .iter()
        .copied()
        .find(|e| e.feature == name || e.former_crate == name)
}

/// Every first-party extension [`extension_manifest`] resolves — the list the
/// CLI completes `seiva ext add <TAB>` from.
pub const EXTENSIONS: &[ExtensionManifest] = &[CONSOLE_ADMIN_EXTENSION];

/// Turns on `ext`'s feature in the app crate's `seiva` dependency, on the line `seiva
/// project new` wrote or one of the same shape. **Idempotent**: with the feature already
/// on, the text is returned unchanged. Returns [`ScaffoldError::MissingAnchor`] when
/// there is no such line (so the caller can print the edit for the user instead). Pure.
pub fn add_extension_to_app_manifest(
    cargo: &str,
    ext: &ExtensionManifest,
) -> Result<String, ScaffoldError> {
    turn_on_seiva_feature(cargo, ext.feature, "apps/<name>-api/Cargo.toml")
}

/// Turns on `feature` in the `seiva` dependency of the manifest `what`: see
/// [`add_extension_to_app_manifest`], which is this for the app crate. Pure.
fn turn_on_seiva_feature(cargo: &str, feature: &str, what: &str) -> Result<String, ScaffoldError> {
    let missing = || ScaffoldError::MissingAnchor {
        anchor: "seiva = \"..\"".to_owned(),
        what: what.to_owned(),
    };
    let feature = format!("\"{feature}\"");
    let line = cargo
        .lines()
        .find(|line| {
            line.strip_prefix("seiva")
                .is_some_and(|rest| rest.trim_start().starts_with('='))
        })
        .ok_or_else(missing)?;
    if line.contains(&feature) {
        return Ok(cargo.to_owned());
    }
    let value = line.split_once('=').map_or("", |(_, value)| value.trim());
    let edited = if let Some(rest) = value.strip_prefix('"') {
        let (version, tail) = rest.split_once('"').ok_or_else(missing)?;
        format!("seiva = {{ version = \"{version}\", features = [{feature}] }}{tail}")
    } else if let Some(at) = line.find("features = [") {
        let open = at + "features = [".len();
        let close = open + line[open..].find(']').ok_or_else(missing)?;
        let sep = if line[open..close].trim().is_empty() {
            ""
        } else {
            ", "
        };
        format!("{}{sep}{feature}{}", &line[..close], &line[close..])
    } else {
        let close = line.rfind('}').ok_or_else(missing)?;
        format!(
            "{}, features = [{feature}] }}{}",
            line[..close].trim_end(),
            &line[close + 1..]
        )
    };
    Ok(cargo.replacen(&format!("\n{line}\n"), &format!("\n{edited}\n"), 1))
}

/// Inserts `ext`'s mount statement at the managed composition point in `main.rs`.
/// **Idempotent**: if the mount is already present the text is returned
/// unchanged. Returns [`ScaffoldError::MissingAnchor`] on an unrecognised project.
/// Pure.
pub fn mount_extension_in_main(
    main_rs: &str,
    ext: &ExtensionManifest,
) -> Result<String, ScaffoldError> {
    if main_rs.contains(ext.mount_stmt) {
        return Ok(main_rs.to_owned()); // already mounted — idempotent no-op
    }
    let anchor_line = main_rs
        .lines()
        .find(|line| line.trim() == EXTENSIONS_ANCHOR)
        .ok_or_else(|| ScaffoldError::MissingAnchor {
            anchor: EXTENSIONS_ANCHOR.to_owned(),
            what: "apps/<name>-api/src/main.rs".to_owned(),
        })?;
    let indent: String = anchor_line
        .chars()
        .take_while(|c| c.is_whitespace())
        .collect();
    let addition = format!("{indent}{}\n", ext.mount_stmt);
    Ok(main_rs.replacen(anchor_line, &format!("{addition}{anchor_line}"), 1))
}

/// Registers a module in `seiva.toml` by appending a `[modules.<name>]` section
/// that records the module's chosen data layer (ADR 0030). Pure.
pub fn register_module_in_seiva_toml(
    seiva: &str,
    module: &str,
    data: DataLayer,
) -> Result<String, ScaffoldError> {
    if seiva.contains(&format!("[modules.{module}]")) {
        return Err(ScaffoldError::AlreadyPresent(format!("module `{module}`")));
    }
    let sep = if seiva.ends_with('\n') { "" } else { "\n" };
    Ok(format!(
        "{seiva}{sep}\n[modules.{module}]\ndata = \"{}\"\n",
        data.as_str()
    ))
}

/// Appends a `namespace <module> {{ }}` block to the project schema. Pure.
pub fn append_namespace_block(schema: &str, module: &str) -> Result<String, ScaffoldError> {
    if schema.contains(&format!("namespace {module} "))
        || schema.contains(&format!("namespace {module}{{"))
    {
        return Err(ScaffoldError::AlreadyPresent(format!(
            "namespace `{module}`"
        )));
    }
    let sep = if schema.ends_with('\n') { "" } else { "\n" };
    Ok(format!(
        "{schema}{sep}\nnamespace {module} {{\n  // Models owned by the `{module}` module. Only identifiers cross module\n  // boundaries: no relation to another namespace's models.\n  model {}Record {{\n    id      Uuid   @id\n    title   String\n    version Int    @version\n\n    @@map(\"{module}_records\")\n  }}\n}}\n",
        to_pascal_case(module)
    ))
}

// =============================================================================
// The project schema — Seiva's descriptor of the project's databases (ADR 0055)
//
// `schema/<project>.schema` describes, for EVERY data layer, the databases the
// project reads (`datasource` blocks: `db` is the monolith's, one named like a
// module is that module's own database once split) and the module namespaces.
// The ORM consumes it — DORM gets a derived `data/dorm.schema` — but the ORM
// does not define it, and `[data] layer` only says which tool `seiva db`
// delegates to. Every transform below is pure and idempotent.
// =============================================================================

/// The environment variable the monolith's database is read from: the `url` of
/// the `datasource db` a new project schema declares. ORM-neutral — the name
/// sqlx, SeaORM and most database tooling already read.
pub const PROJECT_DATABASE_ENV: &str = "DATABASE_URL";

/// The only name DORM's runtime and CLI read their DSN from
/// (`dorm_core::db::DSN_ENV`). A project schema written before ADR 0055 has no
/// `url`; for a DORM project that absence meant this variable, so it stays the
/// fallback: [`dorm_schema_from_project`] injects it, and `seiva upgrade` makes
/// it explicit.
pub const DORM_DSN_ENV: &str = "DELONIX_ORM_DSN";

/// The environment variable a split module's own database is read from, as
/// its `datasource <module>` names it: `<MODULE>_DATABASE_URL`
/// (`order_items` → `ORDER_ITEMS_DATABASE_URL`). Pure.
#[must_use]
pub fn module_database_env(module: &str) -> String {
    format!("{}_DATABASE_URL", module.to_ascii_uppercase())
}

/// A top-level `keyword name { … }` block of a schema file.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SchemaBlock {
    keyword: String,
    name: String,
    /// Where the block's first line starts (its indentation included).
    start: usize,
    /// Just past the closing `}` and the line break that ends it.
    end: usize,
    /// Just past the opening `{`.
    body_start: usize,
    /// At the closing `}`.
    body_end: usize,
}

/// Byte offset just past the identifier starting at `i` (`i` itself if none).
fn ident_end(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
        i += 1;
    }
    i
}

/// Byte offset of the first non-whitespace byte at or after `i`.
fn skip_ws(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    i
}

/// If a comment starts at `i`, the offset just past it.
fn skip_comment(bytes: &[u8], i: usize) -> Option<usize> {
    match (bytes.get(i), bytes.get(i + 1)) {
        (Some(b'/'), Some(b'/')) => Some(
            bytes[i..]
                .iter()
                .position(|&b| b == b'\n')
                .map_or(bytes.len(), |p| i + p),
        ),
        (Some(b'/'), Some(b'*')) => Some(
            bytes[i + 2..]
                .windows(2)
                .position(|w| w == b"*/")
                .map_or(bytes.len(), |p| i + 2 + p + 2),
        ),
        _ => None,
    }
}

/// The offset of the `}` matching the `{` at `open`, skipping comments and
/// string literals (a brace inside either does not count).
fn matching_brace(bytes: &[u8], open: usize) -> Option<usize> {
    let mut depth = 0usize;
    let mut i = open;
    while i < bytes.len() {
        if let Some(next) = skip_comment(bytes, i) {
            i = next;
            continue;
        }
        match bytes[i] {
            b'"' => {
                i += 1;
                while i < bytes.len() && bytes[i] != b'"' {
                    i += if bytes[i] == b'\\' { 2 } else { 1 };
                }
            }
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// The top-level blocks of a schema, in order. Comments and anything that is
/// not `keyword name { … }` are skipped, so a hand-edited schema (leading
/// comments, empty namespaces, one-line blocks) is read as DORM reads it.
fn schema_blocks(schema: &str) -> Vec<SchemaBlock> {
    let bytes = schema.as_bytes();
    let mut blocks = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if let Some(next) = skip_comment(bytes, i) {
            i = next;
            continue;
        }
        if !(bytes[i].is_ascii_alphabetic() || bytes[i] == b'_') {
            i += 1;
            continue;
        }
        let keyword_end = ident_end(bytes, i);
        let name_start = skip_ws(bytes, keyword_end);
        let name_end = ident_end(bytes, name_start);
        let open = skip_ws(bytes, name_end);
        let close = (name_end > name_start && bytes.get(open) == Some(&b'{'))
            .then(|| matching_brace(bytes, open))
            .flatten();
        let Some(close) = close else {
            i = keyword_end;
            continue;
        };
        // The block owns its whole first line when only indentation precedes it.
        let line_start = schema[..i].rfind('\n').map_or(0, |p| p + 1);
        let start = if schema[line_start..i].trim().is_empty() {
            line_start
        } else {
            i
        };
        let after = &schema[close + 1..];
        let trailing = after.len() - after.trim_start_matches([' ', '\t', '\r']).len();
        let end = if after[trailing..].starts_with('\n') {
            close + 1 + trailing + 1
        } else {
            close + 1
        };
        blocks.push(SchemaBlock {
            keyword: schema[i..keyword_end].to_owned(),
            name: schema[name_start..name_end].to_owned(),
            start,
            end,
            body_start: open + 1,
            body_end: close,
        });
        i = close + 1;
    }
    blocks
}

fn find_block<'a>(blocks: &'a [SchemaBlock], keyword: &str, name: &str) -> Option<&'a SchemaBlock> {
    blocks
        .iter()
        .find(|b| b.keyword == keyword && b.name == name)
}

/// The value of a `url = …` line, if `line` is one.
fn url_value(line: &str) -> Option<&str> {
    let rest = line.trim_start().strip_prefix("url")?;
    if !rest.starts_with([' ', '\t', '=']) {
        return None;
    }
    Some(rest.trim_start().strip_prefix('=')?.trim_start())
}

/// Removes `block` from `schema` with the blank line that separated it from what
/// precedes it, so removing a block appended after a blank line restores the
/// schema byte for byte.
fn remove_block(schema: &str, block: &SchemaBlock) -> String {
    let mut start = block.start;
    if schema[..start].ends_with("\n\n") {
        start -= 1;
    }
    format!("{}{}", &schema[..start], &schema[block.end..])
}

/// Inserts `line` (which ends in `\n`) as the last line of `block`'s body, just
/// before its closing `}`.
fn insert_in_block(schema: &str, block: &SchemaBlock, line: &str) -> String {
    let line_start = schema[..block.body_end].rfind('\n').map_or(0, |p| p + 1);
    let (at, lead) =
        if line_start > block.body_start && schema[line_start..block.body_end].trim().is_empty() {
            (line_start, "")
        } else {
            (block.body_end, "\n")
        };
    format!("{}{lead}{line}{}", &schema[..at], &schema[at..])
}

/// The environment variable a schema's `datasource <datasource>` reads its URL
/// from (`url = env("VAR")`), or `None` when the block is absent, has no `url`
/// (a schema from before ADR 0055) or gives the URL inline. Pure.
#[must_use]
pub fn schema_datasource_env(schema: &str, datasource: &str) -> Option<String> {
    let blocks = schema_blocks(schema);
    let block = find_block(&blocks, "datasource", datasource)?;
    schema[block.body_start..block.body_end]
        .lines()
        .filter_map(url_value)
        .find_map(|value| {
            let name = value.strip_prefix("env(")?.trim_start().strip_prefix('"')?;
            Some(name[..name.find('"')?].to_owned())
        })
}

/// The `datasource db` block: the monolith's database, read from `env`.
fn db_datasource_block(env: &str) -> String {
    format!("datasource db {{\n  provider = \"postgresql\"\n  url      = env(\"{env}\")\n}}\n")
}

/// The `datasource <module>` block: the module's own database once split.
fn service_datasource_block(module: &str) -> String {
    format!(
        "datasource {module} {{\n  \
         // The `{module}` module's own database, since `seiva module split {module}`.\n  \
         provider = \"postgresql\"\n  \
         url      = env(\"{env}\")\n}}\n",
        env = module_database_env(module),
    )
}

/// Records a split module's own database in the project schema: appends
/// `datasource <module> { provider = "postgresql"  url = env("<MODULE>_DATABASE_URL") }`
/// after the last datasource (ADR 0055). Idempotent: a schema that already has
/// the datasource comes back unchanged. A module named `db` is refused, as that
/// datasource is the monolith's. Pure; [`remove_service_datasource`] undoes it.
pub fn add_service_datasource(schema: &str, module: &str) -> Result<String, ScaffoldError> {
    if module == "db" {
        return Err(ScaffoldError::AlreadyPresent(
            "datasource `db` (the monolith's database; a module named `db` cannot own one)"
                .to_owned(),
        ));
    }
    let blocks = schema_blocks(schema);
    if find_block(&blocks, "datasource", module).is_some() {
        return Ok(schema.to_owned());
    }
    let block = service_datasource_block(module);
    let last = blocks
        .iter()
        .filter(|b| b.keyword == "datasource")
        .map(|b| b.end)
        .max();
    Ok(match last {
        Some(at) => {
            let mut out = schema[..at].to_owned();
            if !out.ends_with('\n') {
                out.push('\n');
            }
            format!("{out}\n{block}{}", &schema[at..])
        }
        None => {
            let sep = if schema.is_empty() || schema.ends_with('\n') {
                ""
            } else {
                "\n"
            };
            format!("{schema}{sep}\n{block}")
        }
    })
}

/// Removes a merged module's `datasource <module>` from the project schema (the
/// inverse of [`add_service_datasource`]). Idempotent: a schema without it, and
/// the monolith's `datasource db`, are left alone. Pure.
#[must_use]
pub fn remove_service_datasource(schema: &str, module: &str) -> String {
    if module == "db" {
        return schema.to_owned();
    }
    match find_block(&schema_blocks(schema), "datasource", module) {
        Some(block) => remove_block(schema, block),
        None => schema.to_owned(),
    }
}

/// The modules a `seiva.toml` registers (its `[modules.<name>]` tables), sorted.
/// Empty when the manifest is unparseable or has none. Pure.
#[must_use]
pub fn registered_modules(manifest: &str) -> Vec<String> {
    toml::from_str::<toml::Value>(manifest)
        .ok()
        .and_then(|v| {
            v.get("modules")?
                .as_table()
                .map(|t| t.keys().cloned().collect())
        })
        .unwrap_or_default()
}

/// Whether a module's `module.toml` says it is split (`mode = "service"`). Pure.
#[must_use]
pub fn module_is_split(module_toml: &str) -> bool {
    toml::from_str::<toml::Value>(module_toml)
        .ok()
        .and_then(|v| {
            v.get("module")?
                .get("mode")?
                .as_str()
                .map(|m| m == "service")
        })
        .unwrap_or(false)
}

/// The project's kind from `seiva.toml`'s `[project] kind`. A manifest without
/// the key predates the other kinds and is an `api` project; an unknown value
/// reads as `api` too. Pure.
#[must_use]
pub fn project_kind(manifest: &str) -> ProjectKind {
    toml::from_str::<toml::Value>(manifest)
        .ok()
        .and_then(|v| {
            v.get("project")?
                .get("kind")?
                .as_str()
                .map(ToOwned::to_owned)
        })
        .and_then(|kind| ProjectKind::parse(&kind).ok())
        .unwrap_or_default()
}

/// Brings a project schema up to ADR 0055, or creates it, from what the
/// manifests say. Returns the new schema and one line per change (empty when it
/// was already current). Pure and idempotent: its own output comes back
/// unchanged.
///
/// - `existing = None` (the file is missing — real sqlx projects never had one):
///   the template `seiva project new` writes is the starting point.
/// - `datasource db` without a `url` gets one: `DELONIX_ORM_DSN` for a DORM
///   project (what the absence meant, [`DORM_DSN_ENV`]) and `DATABASE_URL`
///   otherwise. A schema with no `datasource db` gets the full block.
/// - Each module in `modules` (the `[modules.*]` of seiva.toml, plus the split
///   ones) without a `namespace` gets an empty one — no placeholder model, as
///   its real models are unknown.
/// - Each module in `split` (`mode = "service"` in its module.toml) without a
///   datasource gets `datasource <module>` ([`add_service_datasource`]).
///
/// Nothing is removed: a namespace or datasource the manifests do not explain
/// is the project's own.
#[must_use]
pub fn repair_project_schema(
    existing: Option<&str>,
    layer: DataLayer,
    modules: &[String],
    split: &[String],
) -> (String, Vec<String>) {
    let mut changes = Vec::new();
    let mut out = match existing {
        Some(schema) => schema.to_owned(),
        None => {
            changes.push("created (it was missing)".to_owned());
            project_schema()
        }
    };

    let blocks = schema_blocks(&out);
    match find_block(&blocks, "datasource", "db") {
        None => {
            let block = db_datasource_block(PROJECT_DATABASE_ENV);
            out = match blocks.first() {
                Some(first) => format!("{}{block}\n{}", &out[..first.start], &out[first.start..]),
                None => {
                    let sep = if out.is_empty() || out.ends_with('\n') {
                        ""
                    } else {
                        "\n"
                    };
                    format!("{out}{sep}{block}")
                }
            };
            changes.push(format!(
                "`datasource db` added, read from {PROJECT_DATABASE_ENV}"
            ));
        }
        Some(db)
            if !out[db.body_start..db.body_end]
                .lines()
                .any(|l| url_value(l).is_some()) =>
        {
            let env = if layer == DataLayer::Dorm {
                DORM_DSN_ENV
            } else {
                PROJECT_DATABASE_ENV
            };
            out = insert_in_block(&out, db, &format!("  url      = env(\"{env}\")\n"));
            changes.push(format!(
                "`datasource db` names its database: url = env(\"{env}\")"
            ));
        }
        Some(_) => {}
    }

    for module in modules {
        if find_block(&schema_blocks(&out), "namespace", module).is_none() {
            let sep = if out.ends_with('\n') { "" } else { "\n" };
            out = format!(
                "{out}{sep}\nnamespace {module} {{\n  // Models owned by the `{module}` module. Only identifiers cross module\n  // boundaries: no relation to another namespace's models.\n}}\n"
            );
            changes.push(format!("`namespace {module}` added (empty)"));
        }
    }

    for module in split {
        if let Ok(next) = add_service_datasource(&out, module) {
            if next != out {
                out = next;
                changes.push(format!(
                    "`datasource {module}` added, read from {}",
                    module_database_env(module)
                ));
            }
        }
    }
    (out, changes)
}

/// The DSN to export as `DELONIX_ORM_DSN` to a DORM tool Seiva spawns, so DORM
/// reaches the database the project schema names (ADR 0055). DORM reads only
/// `DELONIX_ORM_DSN`; the schema's `datasource db` says which variable holds the
/// project's database. When it names another variable and that variable is
/// set, its value is the DSN — the schema decides. `None` leaves DORM to its
/// own lookup: no schema, a schema without a `url` (before ADR 0055: DORM's
/// `DELONIX_ORM_DSN` is the fallback), one that names `DELONIX_ORM_DSN` itself,
/// or a named variable that is unset. `var` reads the environment. Pure.
pub fn dorm_dsn_bridge(
    project_schema: Option<&str>,
    var: impl Fn(&str) -> Option<String>,
) -> Option<String> {
    let name = schema_datasource_env(project_schema?, "db")?;
    if name == DORM_DSN_ENV {
        return None;
    }
    var(&name)
}

/// Adapts the Seiva project schema (`schema/<project>.schema`) into a schema the
/// DORM data layer migrates from (`data/dorm.schema`). The two share a DSL — DORM
/// supports `namespace` blocks natively (that is how it imposes the module
/// boundary) — so the module `namespace`s and their models pass through verbatim.
/// The adjustments that make it a valid DORM schema for the monolith:
///
/// 1. **One datasource: `db`.** The project schema also describes each split
///    module's own database (`datasource <module>`, ADR 0055); DORM's parser
///    keeps a single datasource (the last one wins), and the monolith's data
///    layer is `db`, so every other datasource is dropped. (A split service has
///    no DORM sync of its own yet; when it does, it takes its `datasource
///    <module>` and its namespace only.)
/// 2. **The datasource URL.** A schema written before ADR 0055 has no `url`; for
///    it `url = env("DELONIX_ORM_DSN")` is injected, what the absence meant. A
///    `url` the schema gives is kept. (DORM itself reads its DSN only from
///    `DELONIX_ORM_DSN`; `seiva db` exports it from the variable the schema
///    names — see [`dorm_dsn_bridge`].)
/// 3. **`@version`.** The scaffold marks the optimistic-concurrency column with
///    `@version`, which this DORM's schema parser does not accept yet; it is
///    dropped so the schema parses. The `version` column itself stays — only the
///    attribute is removed (the concurrency enforcement is a runtime concern).
/// 4. **The datasource provider.** Set to `provider` (`"postgresql"`, `"mysql"`,
///    `"sqlite"`) so DORM compiles the right dialect for the chosen backend.
///
/// Pure, so `seiva db init`/`dev` can write the result and the transform is tested
/// without a database.
#[must_use]
pub fn dorm_schema_from_project(project_schema: &str, provider: &str) -> String {
    let mut out = project_schema.to_owned();
    while let Some(other) = schema_blocks(&out)
        .into_iter()
        .find(|b| b.keyword == "datasource" && b.name != "db")
    {
        out = remove_block(&out, &other);
    }
    // The project schema is authored for `postgresql`; retarget the datasource.
    out = out.replace(
        "provider = \"postgresql\"",
        &format!("provider = \"{provider}\""),
    );
    if let Some(db) = find_block(&schema_blocks(&out), "datasource", "db") {
        if !out[db.body_start..db.body_end]
            .lines()
            .any(|l| url_value(l).is_some())
        {
            out = insert_in_block(&out, db, &format!("  url      = env(\"{DORM_DSN_ENV}\")\n"));
        }
    }
    out.replace("@version", "")
}

// --- templates ---------------------------------------------------------------

#[cfg(test)]
fn seiva_toml(name: &str, kind: ProjectKind) -> String {
    seiva_toml_with_data(name, kind, DataLayer::default())
}

fn seiva_toml_with_data(name: &str, kind: ProjectKind, data: DataLayer) -> String {
    format!(
        "# Delonix Seiva project manifest. Managed partly by the seiva CLI.\n\
         [project]\n\
         name = \"{name}\"\n\
         # The project's nature, chosen at `seiva project new --kind` (ADR 0024):\n\
         # api | worker | gateway | event. It shaped the composition root in\n\
         # apps/{name}-api/src/main.rs.\n\
         kind = \"{kind}\"\n\n\
         [data]\n\
         # The data layer `seiva module new` inherits and `seiva db` drives (ADR 0030):\n\
         # sqlx (default) | seaorm | dorm (experimental) | external (you own it).\n\
         layer = \"{layer}\"\n\n\
         [server]\n\
         # The port `seiva start` serves the monolith on (bound to 127.0.0.1).\n\
         # A split service takes its own from modules/<name>/module.toml.\n\
         port = {DEFAULT_HTTP_PORT}\n\n\
         [tasks]\n\
         # The project's own commands: `seiva task` lists them, `seiva task <name>`\n\
         # runs one (through `sh -c`, from the project root; arguments after `--`\n\
         # are appended).\n\
         check-all = \"seiva check\"\n\
         openapi = \"seiva openapi > openapi.json\"\n\n\
         # Modules are registered below by `seiva module new`.\n",
        kind = kind.as_str(),
        layer = data.as_str(),
    )
}

fn workspace_cargo_toml(app: &str) -> String {
    format!(
        "# Workspace managed by the seiva CLI. Module crates are added below the\n\
         # managed anchor by `seiva module new`.\n\
         [workspace]\n\
         resolver = \"2\"\n\
         members = [\n\
         \x20   \"apps/{app}\",\n\
         \x20   \"shared/kernel\",\n\
         \x20   {MEMBERS_ANCHOR}\n\
         ]\n"
    )
}

/// The composition-root `Cargo.toml` for the kind. The `api` kind carries the
/// HTTP/contract stack and the managed anchors; the others pull only what their
/// runtime shape needs, so a worker/event image takes on no axum surface.
fn bin_cargo_toml(app: &str, kind: ProjectKind) -> String {
    let header = format!(
        "[package]\nname = \"{app}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\n"
    );
    let body = match kind {
        ProjectKind::Api => format!(
            "# The framework. Its default features are the HTTP server: the serve loop,\n\
             # 12-factor config, logging, shutdown, and `/openapi.json`. Everything\n\
             # else is a feature you add here.\n\
             seiva = \"{FRAMEWORK_VERSION}\"\n\
             # The composition root holds the merged module routes as an `axum::Router`.\n\
             axum = \"0.8\"\n\
             serde_json = \"1\"\n\
             tokio = {{ version = \"1\", features = [\"rt-multi-thread\", \"macros\"] }}\n\
             tracing = \"0.1\"\n\
             # The crates of extensions. `seiva ext add` turns on a feature of `seiva` instead:\n\
             {APP_EXTENSION_DEPS_ANCHOR}\n\
             # Module crates `seiva module new` wires into the composition root:\n\
             {APP_MODULE_DEPS_ANCHOR}\n"
        ),
        ProjectKind::Worker => format!(
            "# A background worker: the worker-host loop + the shutdown signal from\n\
             # the runtime, 12-factor `AppEnv` from `seiva::config`. No HTTP surface.\n\
             seiva = \"{FRAMEWORK_VERSION}\"\n\
             tokio = {{ version = \"1\", features = [\"rt-multi-thread\", \"macros\"] }}\n\
             tracing = \"0.1\"\n"
        ),
        ProjectKind::Event => format!(
            "# An event-processor: the worker-host loop drains the in-process event\n\
             # bus each pass. No HTTP surface. Wire real brokers via the DORM outbox.\n\
             # `testing` is the DEV-ONLY in-memory outbox: drop it with the outbox.\n\
             seiva = {{ version = \"{FRAMEWORK_VERSION}\", features = [\"events\", \"testing\"] }}\n\
             # DEV-ONLY in-memory consume-once dedup (the inbox). Replace with the\n\
             # DORM-backed durable inbox in production so a restart does not replay.\n\
             # The `testing` feature goes with it.\n\
             seiva-core = {{ version = \"{FRAMEWORK_VERSION}\", features = [\"testing\"] }}\n\
             async-trait = \"0.1\"\n\
             serde_json = \"1\"\n\
             tokio = {{ version = \"1\", features = [\"rt-multi-thread\", \"macros\"] }}\n\
             tracing = \"0.1\"\n"
        ),
        ProjectKind::Gateway => format!(
            "# An HTTP edge/gateway shell: the serve loop + the HTTP application\n\
             # builder (health, security headers, authn), with NO modules of its own.\n\
             # Add an HTTP client (reqwest/hyper) yourself to call upstream services.\n\
             seiva = \"{FRAMEWORK_VERSION}\"\n\
             axum = \"0.8\"\n\
             tokio = {{ version = \"1\", features = [\"rt-multi-thread\", \"macros\"] }}\n\
             tracing = \"0.1\"\n"
        ),
    };
    format!("{header}{body}")
}

/// The composition root `main.rs`: a real Seiva server over the runtime's serve
/// loop. It reads 12-factor config, installs JSON logging, builds the HTTP
/// application (health, `/openapi.json`, `/docs`) and drains gracefully on
/// SIGTERM. A new module's router is merged into `app` at the marked line.
fn app_main_rs(name: &str) -> String {
    let app = format!("{name}-api");
    format!(
        "//! Composition root for `{name}`: the service's `main`. `seiva module new`\n\
         //! wires each module's router in at the managed anchor below; keep business\n\
         //! logic out.\n\n\
         use axum::Router;\n\
         use seiva::http::{{router_with_modules, Health}};\n\
         use seiva::server::{{\n\
         \x20   auth_from_config, observability, serve_router_with_drain, shutdown_signal, ServerConfig,\n\
         }};\n\
         use std::process::ExitCode;\n\n\
         #[tokio::main(flavor = \"multi_thread\")]\n\
         async fn main() -> ExitCode {{\n\
         \x20   // `seiva openapi` / `seiva proto` run this binary with SEIVA_EMIT set to\n\
         \x20   // print THIS project's generated contract — from the facades its modules\n\
         \x20   // register at link time — and exit, instead of serving. Done before\n\
         \x20   // logging so stdout carries only the document.\n\
         \x20   if let Ok(kind) = std::env::var(\"SEIVA_EMIT\") {{\n\
         \x20       return emit_contract(&kind);\n\
         \x20   }}\n\n\
         \x20   // Structured JSON logs to stdout before anything else.\n\
         \x20   observability::init();\n\n\
         \x20   let config = match ServerConfig::from_process_env() {{\n\
         \x20       Ok(config) => config,\n\
         \x20       Err(error) => {{\n\
         \x20           tracing::error!(%error, \"invalid configuration\");\n\
         \x20           return ExitCode::FAILURE;\n\
         \x20       }}\n\
         \x20   }};\n\n\
         \x20   let health = Health::starting();\n\
         \x20   // Transport security posture from the environment: secure response\n\
         \x20   // headers on, same-origin only (no CORS) until SEIVA_CORS_ALLOWED_ORIGINS\n\
         \x20   // lists origins; rate limit, trusted proxy and docs from their SEIVA_* vars.\n\
         \x20   let security = config.security.clone();\n\
         \x20   // Bearer JWTs are verified when SEIVA_OIDC_JWKS_FILE / _ISSUER / _AUDIENCE\n\
         \x20   // are set (a missing or malformed key set fails the boot). Unset, no caller\n\
         \x20   // is authenticated: guarded routes answer 401, public routes still serve.\n\
         \x20   // Chain `.with_api_key(..)` (see `seiva::identity`) to admit API keys too.\n\
         \x20   let auth = match auth_from_config(&config) {{\n\
         \x20       Ok(auth) => auth,\n\
         \x20       Err(error) => {{\n\
         \x20           tracing::error!(%error, \"invalid authentication configuration\");\n\
         \x20           return ExitCode::FAILURE;\n\
         \x20       }}\n\
         \x20   }};\n\
         \x20   // Two facades that mount on the same `(version, resource)` make the\n\
         \x20   // `Router::merge` calls below panic as the modules go in — before any\n\
         \x20   // serve function sees the router — so the check belongs HERE, ahead of\n\
         \x20   // the merges, and it names the facades that collide.\n\
         \x20   if let Some(report) = seiva::http::route_collision_report() {{\n\
         \x20       tracing::error!(\"seiva: {{report}}\");\n\
         \x20       return ExitCode::FAILURE;\n\
         \x20   }}\n\
         \x20   // Module routers are merged here, BEFORE the framework layers wrap them —\n\
         \x20   // `router_with_modules` merges then layers, so authn, security headers\n\
         \x20   // and the rate limit apply to module routes too. `seiva module new`\n\
         \x20   // inserts each module's merge at the anchor below.\n\
         \x20   let modules = Router::new();\n\
         \x20   {MODULE_MERGES_ANCHOR}\n\
         \x20   // Optional extensions merge into `modules` HERE — the managed\n\
         \x20   // composition point — BEFORE `router_with_modules` wraps everything,\n\
         \x20   // so an extension's routes (e.g. the admin console's /admin) get\n\
         \x20   // authn (the `Principal` populated), the security headers and the\n\
         \x20   // rate limit like any module route. `seiva ext add <name>` inserts\n\
         \x20   // each extension's mount at the anchor below — explicit and\n\
         \x20   // recompiled, never a silent hook. (Admin console: ADR 0008/0009/0010.)\n\
         \x20   {EXTENSIONS_ANCHOR}\n\
         \x20   // `seiva db seed` runs this binary with SEIVA_SEED set: the modules above\n\
         \x20   // have already applied their seed (and demo, in dev); report and exit\n\
         \x20   // before serving, so seeding is a one-shot that never starts the server.\n\
         \x20   if std::env::var(\"SEIVA_SEED\").is_ok() {{\n\
         \x20       let sources = seiva::seed::registered_seeds();\n\
         \x20       tracing::info!(sources = sources.len(), \"seed/demo sources applied\");\n\
         \x20       return ExitCode::SUCCESS;\n\
         \x20   }}\n\
         \x20   let app = router_with_modules(health.clone(), &security, auth, modules);\n\n\
         \x20   tracing::info!(env = %config.env, http = %config.http_addr, \"{app} starting\");\n\
         \x20   // On SIGTERM `/health/ready` turns 503 at once, but the listener keeps\n\
         \x20   // serving for SEIVA_SHUTDOWN_DRAIN_SECS (5s outside development) while the\n\
         \x20   // orchestrator takes the pod out of rotation; then in-flight requests finish.\n\
         \x20   let served = serve_router_with_drain(\n\
         \x20       config.http_addr,\n\
         \x20       app,\n\
         \x20       health,\n\
         \x20       config.shutdown_drain,\n\
         \x20       shutdown_signal(),\n\
         \x20   )\n\
         \x20   .await;\n\
         \x20   match served {{\n\
         \x20       Ok(()) => ExitCode::SUCCESS,\n\
         \x20       Err(error) => {{\n\
         \x20           tracing::error!(%error, \"serve failed\");\n\
         \x20           ExitCode::FAILURE\n\
         \x20       }}\n\
         \x20   }}\n\
         }}\n\n\
         /// Emits this project's generated contract from the facades linked into this\n\
         /// binary (the modules merged above), then exits. Driven by `seiva openapi`.\n\
         fn emit_contract(kind: &str) -> ExitCode {{\n\
         \x20   let facades = seiva::contract::registered_facades();\n\
         \x20   match kind {{\n\
         \x20       \"openapi\" => {{\n\
         \x20           let doc = seiva::openapi::openapi_document(\n\
         \x20               seiva::openapi::ApiInfo {{\n\
         \x20                   title: \"{name} API\".to_string(),\n\
         \x20                   version: \"0.1.0\".to_string(),\n\
         \x20               }},\n\
         \x20               &facades,\n\
         \x20           );\n\
         \x20           match serde_json::to_string_pretty(&doc) {{\n\
         \x20               Ok(json) => {{\n\
         \x20                   println!(\"{{json}}\");\n\
         \x20                   ExitCode::SUCCESS\n\
         \x20               }}\n\
         \x20               Err(error) => {{\n\
         \x20                   eprintln!(\"seiva: {{error}}\");\n\
         \x20                   ExitCode::FAILURE\n\
         \x20               }}\n\
         \x20           }}\n\
         \x20       }}\n\
         \x20       \"proto\" => {{\n\
         \x20           for facade in &facades {{\n\
         \x20               println!(\"{{}}\", seiva::grpc::proto_document(facade));\n\
         \x20           }}\n\
         \x20           ExitCode::SUCCESS\n\
         \x20       }}\n\
         \x20       other => {{\n\
         \x20           eprintln!(\"seiva: unknown SEIVA_EMIT value `{{other}}` (expected `openapi` or `proto`)\");\n\
         \x20           ExitCode::FAILURE\n\
         \x20       }}\n\
         \x20   }}\n\
         }}\n"
    )
}

/// The `worker` composition root: a background service over the framework's
/// worker host (ADR 0024). No HTTP surface — a work loop that drains gracefully
/// on SIGTERM. The `pass` body is a stub the developer replaces with the job.
fn worker_main_rs(name: &str) -> String {
    format!(
        "//! Composition root for `{name}`: a background WORKER (kind `worker`, ADR 0024).\n\
         //! It runs a work loop on the framework's worker host and drains gracefully\n\
         //! on SIGTERM. No HTTP surface — replace the `pass` body with the real job.\n\n\
         use std::process::ExitCode;\n\
         use std::time::Duration;\n\n\
         use seiva::worker::{{run_worker, WorkerConfig}};\n\
         use seiva::config::AppEnv;\n\
         use seiva::server::{{observability, shutdown_signal}};\n\n\
         #[tokio::main(flavor = \"multi_thread\")]\n\
         async fn main() -> ExitCode {{\n\
         \x20   observability::init();\n\
         \x20   let env = match AppEnv::from_process_env() {{\n\
         \x20       Ok(env) => env,\n\
         \x20       Err(error) => {{\n\
         \x20           tracing::error!(%error, \"invalid configuration\");\n\
         \x20           return ExitCode::FAILURE;\n\
         \x20       }}\n\
         \x20   }};\n\
         \x20   tracing::info!(env = %env.as_str(), \"{name} worker starting\");\n\n\
         \x20   // One pass every 30s. It returns how many items it processed; an Err is\n\
         \x20   // logged and NEVER fatal — the worker outlives a transient failure.\n\
         \x20   let config = WorkerConfig::new(\"{name}\", Duration::from_secs(30));\n\
         \x20   let report = run_worker(config, shutdown_signal(), || async {{\n\
         \x20       // TODO: one unit of background work (poll a queue, run a job, ...).\n\
         \x20       tracing::info!(\"worker pass: nothing to do yet\");\n\
         \x20       Ok::<u64, Box<dyn std::error::Error + Send + Sync + 'static>>(0)\n\
         \x20   }})\n\
         \x20   .await;\n\n\
         \x20   tracing::info!(\n\
         \x20       passes = report.passes,\n\
         \x20       processed = report.processed,\n\
         \x20       errors = report.errors,\n\
         \x20       \"{name} worker stopped\",\n\
         \x20   );\n\
         \x20   ExitCode::SUCCESS\n\
         }}\n"
    )
}

/// The `gateway` composition root: an HTTP edge/BFF shell (ADR 0024). It serves
/// the framework surface (health, security headers, authn) with NO modules of its
/// own; the developer adds upstream-aggregation routes where marked.
fn gateway_main_rs(name: &str) -> String {
    format!(
        "//! Composition root for `{name}`: an HTTP edge/GATEWAY shell (kind `gateway`,\n\
         //! ADR 0024). It serves the framework surface (/health, security headers,\n\
         //! authn) with NO modules of its own. Add your upstream-aggregation routes\n\
         //! where marked (bring an HTTP client such as reqwest/hyper). Keep business\n\
         //! logic in the services behind the gateway, not here.\n\n\
         use axum::Router;\n\
         use seiva::http::{{router_with_modules, Health}};\n\
         use seiva::server::{{\n\
         \x20   auth_from_config, observability, serve_router_with_drain, shutdown_signal, ServerConfig,\n\
         }};\n\
         use std::process::ExitCode;\n\n\
         #[tokio::main(flavor = \"multi_thread\")]\n\
         async fn main() -> ExitCode {{\n\
         \x20   observability::init();\n\
         \x20   let config = match ServerConfig::from_process_env() {{\n\
         \x20       Ok(config) => config,\n\
         \x20       Err(error) => {{\n\
         \x20           tracing::error!(%error, \"invalid configuration\");\n\
         \x20           return ExitCode::FAILURE;\n\
         \x20       }}\n\
         \x20   }};\n\
         \x20   let health = Health::starting();\n\
         \x20   // Transport security (CORS, trusted proxy, docs, rate limit) from SEIVA_*,\n\
         \x20   // and bearer JWTs from SEIVA_OIDC_* when set (a bad JWKS file fails the boot).\n\
         \x20   let security = config.security.clone();\n\
         \x20   let auth = match auth_from_config(&config) {{\n\
         \x20       Ok(auth) => auth,\n\
         \x20       Err(error) => {{\n\
         \x20           tracing::error!(%error, \"invalid authentication configuration\");\n\
         \x20           return ExitCode::FAILURE;\n\
         \x20       }}\n\
         \x20   }};\n\
         \x20   // A gateway hosts NO modules of its own. Build your upstream-aggregation\n\
         \x20   // routes here and merge them into `routes` BEFORE `router_with_modules`\n\
         \x20   // layers authn, security headers and the rate limit over them.\n\
         \x20   let routes = Router::new();\n\
         \x20   let app = router_with_modules(health.clone(), &security, auth, routes);\n\n\
         \x20   tracing::info!(env = %config.env, http = %config.http_addr, \"{name} gateway starting\");\n\
         \x20   // On SIGTERM `/health/ready` turns 503 at once, but the listener keeps\n\
         \x20   // serving for SEIVA_SHUTDOWN_DRAIN_SECS (5s outside development) while the\n\
         \x20   // orchestrator takes the pod out of rotation; then in-flight requests finish.\n\
         \x20   let served = serve_router_with_drain(\n\
         \x20       config.http_addr,\n\
         \x20       app,\n\
         \x20       health,\n\
         \x20       config.shutdown_drain,\n\
         \x20       shutdown_signal(),\n\
         \x20   )\n\
         \x20   .await;\n\
         \x20   match served {{\n\
         \x20       Ok(()) => ExitCode::SUCCESS,\n\
         \x20       Err(error) => {{\n\
         \x20           tracing::error!(%error, \"serve failed\");\n\
         \x20           ExitCode::FAILURE\n\
         \x20       }}\n\
         \x20   }}\n\
         }}\n"
    )
}

/// The `event` composition root: an event-processor (ADR 0024). A worker that
/// drains the in-process event bus each pass and dispatches to registered
/// subscribers (choreography). The in-memory outbox/inbox are the dev default;
/// swap them for the DORM transactional outbox + a durable inbox in production.
fn event_main_rs(name: &str) -> String {
    format!(
        "//! Composition root for `{name}`: an EVENT-PROCESSOR (kind `event`, ADR 0024).\n\
         //! A worker that drains the in-process event bus each pass and dispatches to\n\
         //! the registered subscribers — the same choreography a monolith runs. The\n\
         //! in-memory outbox/inbox are the DEV default; in production swap them for\n\
         //! the DORM transactional outbox and a durable inbox.\n\n\
         use std::process::ExitCode;\n\
         use std::sync::Arc;\n\
         use std::time::Duration;\n\n\
         use async_trait::async_trait;\n\
         use seiva::worker::{{run_worker, WorkerConfig}};\n\
         use seiva::config::AppEnv;\n\
         use seiva::events::{{drain_in_process, EventSubscriber, InMemoryOutbox, SubscriberRegistry}};\n\
         use seiva::messaging::CloudEvent;\n\
         use seiva_core::ports::PortResult;\n\
         use seiva::server::{{observability, shutdown_signal}};\n\
         // DEV-ONLY in-memory consume-once dedup. Replace with the DORM-backed inbox\n\
         // (a durable `IdempotencyStore`) in production so a restart does not replay.\n\
         use seiva_core::testing::InMemoryIdempotencyStore;\n\n\
         /// An example subscriber: it reacts to one event type. Register one per\n\
         /// `(event type, reaction)`; the `subscriber_id` is the stable half of the\n\
         /// consume-once key, so keep it unique and stable across restarts.\n\
         struct ExampleSubscriber;\n\n\
         #[async_trait]\n\
         impl EventSubscriber for ExampleSubscriber {{\n\
         \x20   fn subscriber_id(&self) -> &str {{\n\
         \x20       \"{name}.example\"\n\
         \x20   }}\n\n\
         \x20   async fn handle(&self, event: &CloudEvent) -> PortResult<()> {{\n\
         \x20       // TODO: react to the event (call a use case, update state, ...).\n\
         \x20       tracing::info!(ty = %event.ty, id = %event.id, \"handling event\");\n\
         \x20       Ok(())\n\
         \x20   }}\n\
         }}\n\n\
         #[tokio::main(flavor = \"multi_thread\")]\n\
         async fn main() -> ExitCode {{\n\
         \x20   observability::init();\n\
         \x20   let env = match AppEnv::from_process_env() {{\n\
         \x20       Ok(env) => env,\n\
         \x20       Err(error) => {{\n\
         \x20           tracing::error!(%error, \"invalid configuration\");\n\
         \x20           return ExitCode::FAILURE;\n\
         \x20       }}\n\
         \x20   }};\n\
         \x20   tracing::info!(env = %env.as_str(), \"{name} event-processor starting\");\n\n\
         \x20   // The event bus: an outbox to read from, an inbox to dedup, and the\n\
         \x20   // routing table of subscribers. Your ingestion publishes into `outbox`\n\
         \x20   // (or, with DORM, a use case writes it transactionally); each pass drains.\n\
         \x20   let outbox = Arc::new(InMemoryOutbox::new());\n\
         \x20   let inbox = Arc::new(InMemoryIdempotencyStore::new());\n\
         \x20   let mut registry = SubscriberRegistry::new();\n\
         \x20   registry.register(\"{name}.example\", Arc::new(ExampleSubscriber));\n\
         \x20   let registry = Arc::new(registry);\n\n\
         \x20   // Each pass drains pending events through the subscribers. Cloning the\n\
         \x20   // Arcs per pass keeps the worker's `FnMut` free of borrow conflicts.\n\
         \x20   let config = WorkerConfig::new(\"{name}\", Duration::from_secs(5));\n\
         \x20   let report = run_worker(config, shutdown_signal(), || {{\n\
         \x20       let outbox = Arc::clone(&outbox);\n\
         \x20       let inbox = Arc::clone(&inbox);\n\
         \x20       let registry = Arc::clone(&registry);\n\
         \x20       async move {{\n\
         \x20           let drained = drain_in_process(&*outbox, &registry, &*inbox).await?;\n\
         \x20           Ok::<u64, Box<dyn std::error::Error + Send + Sync + 'static>>(drained as u64)\n\
         \x20       }}\n\
         \x20   }})\n\
         \x20   .await;\n\n\
         \x20   tracing::info!(\n\
         \x20       passes = report.passes,\n\
         \x20       processed = report.processed,\n\
         \x20       errors = report.errors,\n\
         \x20       \"{name} event-processor stopped\",\n\
         \x20   );\n\
         \x20   ExitCode::SUCCESS\n\
         }}\n"
    )
}

/// A distroless, multi-stage build recipe for the app binary. The final image
/// carries only the binary and its runtime libraries — no shell, no package
/// manager — and runs as a non-root user. Dockerfile-compatible, so `delonix`,
/// `docker` or `podman` all build it.
fn delonixfile(app: &str, kind: ProjectKind, port: u16) -> String {
    // HTTP kinds (api, gateway) bind a port and expose it; worker/event run
    // headless, so they carry no `SEIVA_HTTP_ADDR`/`EXPOSE`.
    let http_env = if kind.serves_http() {
        format!(
            "# Bind on all interfaces inside the container; the platform maps the port.\n\
             ENV SEIVA_HTTP_ADDR=0.0.0.0:{port}\n"
        )
    } else {
        String::new()
    };
    let expose = if kind.serves_http() {
        format!(
            "EXPOSE {port}\n\
             # `:nonroot` already runs as uid 65532. Distroless has no shell for a CMD\n\
             # healthcheck; Kubernetes uses an httpGet readiness probe on /health/ready.\n"
        )
    } else {
        "# A headless worker: no port. `:nonroot` already runs as uid 65532;\n\
         # Kubernetes uses a liveness probe (process-based) rather than httpGet.\n"
            .to_owned()
    };
    format!(
        "# syntax=docker/dockerfile:1\n\
         # Multi-stage build producing a distroless, non-root image for `{app}`.\n\n\
         # The same Debian as the runtime below: a newer one links a glibc it lacks.\n\
         FROM rust:1-slim-bookworm AS builder\n\
         WORKDIR /build\n\
         COPY . .\n\
         RUN cargo build --release --bin {app}\n\n\
         # Distroless: only the binary and its runtime libs; no shell, no apt.\n\
         FROM gcr.io/distroless/cc-debian12:nonroot AS runtime\n\
         WORKDIR /app\n\
         COPY --from=builder /build/target/release/{app} /app/{app}\n\
         {http_env}\
         ENV APP_ENV=production\n\
         {expose}\
         USER nonroot\n\
         ENTRYPOINT [\"/app/{app}\"]\n"
    )
}

/// A `compose.yaml` that builds and runs the service with `delonix stack up`
/// (or `docker compose up`). Optional backing services (brokers, identity) live
/// in `compose/*.yaml` and are opted in explicitly, never on by default.
fn compose_yaml(name: &str, kind: ProjectKind) -> String {
    // HTTP kinds map a port and set SEIVA_HTTP_ADDR; worker/event run headless.
    let ports_env = if kind.serves_http() {
        "\x20   ports:\n\
         \x20     - \"8080:8080\"\n\
         \x20   environment:\n\
         \x20     APP_ENV: production\n\
         \x20     SEIVA_HTTP_ADDR: 0.0.0.0:8080\n\
         \x20   # Distroless carries no shell for a CMD healthcheck; readiness is an\n\
         \x20   # httpGet on /health/ready (Kubernetes) — see docs/first-day.md.\n"
    } else {
        "\x20   environment:\n\
         \x20     APP_ENV: production\n\
         \x20   # A headless worker: no port. Liveness is process-based in Kubernetes.\n"
    };
    format!(
        "# Run with `delonix stack up` (or `docker compose up`).\n\
         # Optional backing services live in `compose/*.yaml`; opt in explicitly,\n\
         # e.g. `delonix stack up -f compose.yaml -f compose/postgres.yaml`.\n\
         services:\n\
         \x20 {name}:\n\
         \x20   build:\n\
         \x20     context: .\n\
         \x20     dockerfile: Delonixfile\n\
         \x20   image: {name}:dev\n\
         {ports_env}\
         \x20   restart: unless-stopped\n\
         # Placeholder for opt-in backing services; nothing is enabled by default.\n\
         # To add one: create compose/<service>.yaml and pass it with -f.\n"
    )
}

/// The build-context excludes: never ship build output, VCS or secrets into the
/// image layer.
fn dockerignore() -> String {
    "/target\n**/*.rs.bk\n.git\n.env\n".to_owned()
}

/// A library crate manifest with path dependencies `(package_name, rel_path)`.
fn lib_cargo_toml(pkg: &str, deps: &[&(String, String)]) -> String {
    let mut out = format!(
        "[package]\nname = \"{pkg}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\n"
    );
    for (name, path) in deps {
        out.push_str(&format!("{name} = {{ path = \"{path}\" }}\n"));
    }
    out
}

fn module_toml(module: &str) -> String {
    format!(
        "[module]\nname = \"{module}\"\nfacade = \"v1\"\nowners = []\n\
         # Deployment mode: \"library\" (runs inside the monolith) or \"service\"\n\
         # (also runs standalone as apps/{module}-service). Toggled by\n\
         # `seiva module split {module}` / `seiva module merge {module}`.\n\
         mode = \"library\"\n\n\
         # Facades this module calls. Each needs a matching [[allow]] on the provider.\n\
         # [[uses]]\n# module = \"identity\"\n# facade = \"v1\"\n# methods = [\"user_exists\"]\n\n\
         # Callers this module permits. Anything not listed is denied.\n\
         # [[allow]]\n# caller = \"notes\"\n# methods = [\"...\"]\n"
    )
}

/// The crates.io version requirement a generated project uses for the framework
/// crates (`seiva = "0.3"`, …). Generated manifests depend on the
/// framework by version, so a project compiles standalone once the crates are
/// published; it is not tied to a local framework checkout. Public so the CLI's
/// `--version` card can say what a scaffold emits.
pub const FRAMEWORK_VERSION: &str = "0.6";

/// The framework crates a generated project names as dependencies
/// (`seiva = "0.3"`, …). Every other framework crate they pull in is
/// reached transitively, through these crates' own `path`/`workspace`
/// dependencies, so redirecting just these to a local checkout resolves the
/// whole graph (see [`workspace_patch_section`]). A crate
/// missing here is resolved from crates.io instead, beside the local one.
pub const FRAMEWORK_CRATES: [&str; 2] = ["seiva", "seiva-core"];

/// The framework's repository, as [`workspace_git_patch_section`] writes it.
pub const FRAMEWORK_REPOSITORY: &str = env!("CARGO_PKG_REPOSITORY");

/// A `[patch.crates-io]` section redirecting every [`FRAMEWORK_CRATES`] entry to
/// its directory under `<framework_root>/crates`, so a generated project compiles
/// against a **local framework checkout** instead of the published crates. The
/// manifests always keep the published contract (`seiva = "0.3"`); this one
/// section points those versions at the checkout.
///
/// It is written only when there is a checkout to point at — a framework
/// developer running `cargo run -p seiva-cli`, or `SEIVA_FRAMEWORK_DIR`. A CLI
/// installed from crates.io writes no patch at all and the generated project
/// resolves the framework from crates.io, so never make this unconditional: a
/// patch naming a path that does not exist fails `cargo build` on the generated
/// project before it compiles a line.
///
/// `framework_root` is written verbatim into the manifest; pass an absolute path
/// (forward slashes, which Cargo accepts on every platform) so the project builds
/// regardless of where it is generated. The CLI resolves it; a fitness test
/// resolves its own. Pure: the caller appends the returned text to the generated
/// workspace `Cargo.toml`.
#[must_use]
pub fn workspace_patch_section(framework_root: &str) -> String {
    let root = framework_root.replace('\\', "/");
    let mut out = String::from(
        "\n\
         # Local framework checkout. The manifests above depend on the framework by\n\
         # version, which resolves from crates.io; this section redirects\n\
         # those versions to a checkout, so a change to the framework is built here\n\
         # without publishing. Delete it to build against the published crates, or\n\
         # point it elsewhere with `SEIVA_FRAMEWORK_DIR=/path/to/seiva`.\n\
         [patch.crates-io]\n",
    );
    for krate in FRAMEWORK_CRATES {
        out.push_str(&format!(
            "{krate} = {{ path = \"{root}/crates/{krate}\" }}\n"
        ));
    }
    out
}

/// A `[patch.crates-io]` section that takes every [`FRAMEWORK_CRATES`] entry from
/// revision `rev` of [`FRAMEWORK_REPOSITORY`].
///
/// It is for a CLI installed with `cargo install --git`. The version it writes
/// (`seiva = "0.6"`) may not be on crates.io, and the checkout it was built from
/// is cargo's own cache, under the home directory of whoever ran the install: a
/// path there works on that machine and fails everywhere else. A git revision
/// resolves on every machine. Pure; append it like [`workspace_patch_section`].
#[must_use]
pub fn workspace_git_patch_section(rev: &str) -> String {
    let mut out = String::from(
        "\n\
         # The `seiva` that wrote this was installed from git, so the framework comes\n\
         # from the same revision. Delete this section to use the crates from\n\
         # crates.io, once the version the manifests ask for is there.\n\
         [patch.crates-io]\n",
    );
    for krate in FRAMEWORK_CRATES {
        out.push_str(&format!(
            "{krate} = {{ git = \"{FRAMEWORK_REPOSITORY}\", rev = \"{rev}\" }}\n"
        ));
    }
    out
}

/// The git revision a manifest's managed `[patch.crates-io]` takes the framework
/// from: the `rev` [`workspace_git_patch_section`] wrote. `None` when there is no
/// managed section or when it names a path. Pure.
#[must_use]
pub fn framework_patch_rev(manifest: &str) -> Option<String> {
    let (section, _) = managed_patch_section(manifest)?;
    section.iter().find_map(|line| match patch_entry(line)? {
        ("seiva", PatchSource::Git(rev)) => Some(rev.to_owned()),
        _ => None,
    })
}

/// The framework checkout a generated workspace's `[patch.crates-io]` points at,
/// read from its `seiva` entry: `/home/x/seiva/crates/seiva` yields
/// `/home/x/seiva`. `None` when the manifest has no such section, or when the
/// section is not the one [`workspace_patch_section`] writes (a hand-written
/// patch, or one carrying entries that are not framework crates, is left alone).
///
/// The caller decides what the root means: a path that is no longer a checkout
/// is a dead patch, and `cargo build` refuses the project before it compiles a
/// line. Pure.
#[must_use]
pub fn framework_patch_root(manifest: &str) -> Option<String> {
    let (section, _) = managed_patch_section(manifest)?;
    section.iter().find_map(|line| match patch_entry(line)? {
        ("seiva", PatchSource::Path(path)) => {
            Some(path.trim_end_matches("/crates/seiva").to_owned())
        }
        _ => None,
    })
}

/// Whether the managed `[patch.crates-io]` still names crates that became modules
/// ([`FORMER_CRATES`]). A checkout that no longer has them stops `cargo build`. Pure.
#[must_use]
pub fn framework_patch_is_former(manifest: &str) -> bool {
    managed_patch_section(manifest).is_some_and(|(section, _)| {
        section
            .iter()
            .filter_map(|line| patch_entry(line))
            .any(|(name, _)| former(name).is_some())
    })
}

/// The same manifest without its managed `[patch.crates-io]` section, comment
/// block included, or `None` when there is none to remove. Pure; pair it with
/// [`framework_patch_root`], which says what the section points at.
#[must_use]
pub fn strip_framework_patch(manifest: &str) -> Option<String> {
    let (_, span) = managed_patch_section(manifest)?;
    let lines: Vec<&str> = manifest.split_inclusive('\n').collect();
    let mut out = String::with_capacity(manifest.len());
    for (i, line) in lines.iter().enumerate() {
        if !span.contains(&i) {
            out.push_str(line);
        }
    }
    // The section was appended after a blank line; do not leave it dangling.
    while out.ends_with("\n\n") {
        out.pop();
    }
    Some(out)
}

/// The managed patch section as (its entry lines, the line span to remove: the
/// `[patch.crates-io]` header, its entries, and the comment block above it).
/// `None` unless every entry in the section is a [`FRAMEWORK_CRATES`] entry, or one an
/// earlier CLI wrote ([`FORMER_CRATES`]), of a shape the CLI writes (see [`patch_entry`]).
/// Anything else is somebody's own patch, which is not ours to touch.
fn managed_patch_section(manifest: &str) -> Option<(Vec<&str>, std::ops::Range<usize>)> {
    let lines: Vec<&str> = manifest.split_inclusive('\n').collect();
    let header = lines
        .iter()
        .position(|line| line.trim_end() == "[patch.crates-io]")?;
    let end = lines
        .iter()
        .enumerate()
        .skip(header + 1)
        .find(|(_, line)| line.starts_with('['))
        .map_or(lines.len(), |(i, _)| i);

    let mut entries = Vec::new();
    for line in &lines[header + 1..end] {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let (name, _) = patch_entry(line)?;
        if !FRAMEWORK_CRATES.contains(&name) && former(name).is_none() {
            return None;
        }
        entries.push(*line);
    }
    if entries.is_empty() {
        return None;
    }

    // Take the comment block that introduces the section with it.
    let mut start = header;
    while start > 0 && lines[start - 1].trim_start().starts_with('#') {
        start -= 1;
    }
    Some((entries, start..end))
}

/// Where an entry of the managed patch section takes its crate from.
enum PatchSource<'a> {
    /// `{ path = ".." }`: a checkout on this machine.
    Path(&'a str),
    /// `{ git = FRAMEWORK_REPOSITORY, rev = ".." }`: the revision.
    Git(&'a str),
}

/// One line of a patch section as its crate name and source. `None` for any
/// shape the CLI does not write, a git entry of another repository included.
fn patch_entry(line: &str) -> Option<(&str, PatchSource<'_>)> {
    let (name, rest) = line.split_once('=')?;
    let value = |key: &str| rest.split_once(key)?.1.split('"').next();
    let source = match value("path = \"") {
        Some(path) => PatchSource::Path(path),
        None => {
            (value("git = \"")? == FRAMEWORK_REPOSITORY).then_some(())?;
            PatchSource::Git(value("rev = \"")?)
        }
    };
    Some((name.trim(), source))
}

/// The facade trait (and type-name stem) for a snake_case name:
/// `order_items` → `OrderItems`.
#[must_use]
pub fn facade_trait_name(snake: &str) -> String {
    to_pascal_case(snake)
}

/// Converts a validated snake_case name to PascalCase for the facade trait and
/// its generated descriptor/router names (`order_items` → `OrderItems`).
fn to_pascal_case(snake: &str) -> String {
    snake
        .split('_')
        .filter(|segment| !segment.is_empty())
        .map(|segment| {
            let mut chars = segment.chars();
            match chars.next() {
                Some(first) => first.to_ascii_uppercase().to_string() + chars.as_str(),
                None => String::new(),
            }
        })
        .collect()
}

/// The REST resource segment the controller derives from a facade name, for the
/// route shown in a generated doc comment. Delegates to the SAME authoritative
/// rule the runtime uses ([`seiva::contract::resource_segment`]) instead of a
/// second, naive one — so the doc comment matches the real route exactly
/// (`Category` → `categories`, not `categorys`), with one source of truth (F6).
fn resource_of(pascal: &str) -> String {
    seiva::contract::resource_segment(pascal)
}

/// The route prefix segment a module named `module` (validated snake_case) will
/// mount on: its facade trait name, through the authoritative pluralisation rule.
/// `order_items` → `orderitems`, `category` → `categories`.
///
/// Public because the CLI has to answer "does this new module collide with one the
/// project already has?" **before** writing anything, and it must answer it with
/// the same rule the runtime applies — two facades on one `(version, resource)`
/// make `Router::merge` panic as the composition root mounts them.
#[must_use]
pub fn module_resource_segment(module: &str) -> String {
    resource_of(&to_pascal_case(module))
}

fn facade_lib(module: &str, pascal: &str) -> String {
    let resource = resource_of(pascal);
    format!(
        "//! Facade layer: the module's versioned public contract and wire DTOs.\n\
         //!\n\
         //! Naming note: this is the module's INBOUND PORT / Published Language, not\n\
         //! the GoF Facade pattern — \"facade\" is the project's term for the one\n\
         //! versioned, permission-guarded contract others see.\n\
         //!\n\
         //! This is what other modules and the HTTP/gRPC transports see. The\n\
         //! `#[seiva_core::facade]` macro (imported here as `facade`) keeps the trait as\n\
         //! the single source of truth and generates the `{pascal}Facade`\n\
         //! descriptor read by the OpenAPI/proto generators and the contract checks.\n\
         //!\n\
         //! The generated controller uses the facade's OWN DTOs as the wire types,\n\
         //! so the write DTO derives `serde` and implements `seiva_core::wire::Validate`,\n\
         //! the response DTO derives `serde::Serialize`, and the error maps to an\n\
         //! RFC 9457 `seiva_core::wire::Problem` — all transport-neutral contract types\n\
         //! (ADR 0003), so this layer depends on `serde` and\n\
         //! `seiva-core`, and NOT on any transport crate. The HTTP edge renders\n\
         //! the `Problem` as `application/problem+json`; another transport maps it\n\
         //! its own way.\n\
         #![allow(async_fn_in_trait)]\n\n\
         use seiva_core::{{facade, WireId, WireSchema}};\n\
         use seiva_core::wire::{{Problem, Validate, ValidationError}};\n\
         use serde::{{Deserialize, Serialize}};\n\n\
         /// Command DTO: the JSON body of `create`, validated by the controller's\n\
         /// `Valid<T>` extractor. Rename `Record`/`title` to the real shape.\n\
         /// `WireSchema` publishes its real fields to the OpenAPI document.\n\
         #[derive(Debug, Clone, Deserialize, Serialize, WireSchema)]\n\
         pub struct CreateRecord {{\n    /// The record's title; must be non-empty after trimming.\n    pub title: String,\n}}\n\n\
         impl Validate for CreateRecord {{\n    fn validate(&self) -> Result<(), ValidationError> {{\n        if self.title.trim().is_empty() {{\n            return Err(ValidationError::new(\"title must not be empty\"));\n        }}\n        Ok(())\n    }}\n}}\n\n\
         /// Response DTO: what `create` returns. Never a domain type — the\n\
         /// application layer maps the domain entity to this at the boundary.\n\
         #[derive(Debug, Clone, PartialEq, Eq, Serialize, WireSchema)]\n\
         pub struct RecordDto {{\n    /// The record's identifier. `WireId` travels as a string: a JSON number\n    /// loses digits above 2^53 in a browser (ADR 0018).\n    pub id: WireId,\n    /// The record's title.\n    pub title: String,\n}}\n\n\
         /// Response DTO: a list of records returned by `list`. A NAMED wrapper (not a\n\
         /// bare `Vec`) so the OpenAPI document and the gRPC proto name the list shape.\n\
         #[derive(Debug, Clone, PartialEq, Eq, Serialize, WireSchema)]\n\
         pub struct RecordList {{\n    /// The records in this response.\n    pub items: Vec<RecordDto>,\n}}\n\n\
         /// The facade's error type: one variant per way the contract can fail, so the\n\
         /// TYPE decides the HTTP status. The controller maps it to an RFC 9457 problem\n\
         /// via this `Into<Problem>`, so the module owns how failures surface. Add a\n\
         /// variant (and its status) for each new failure, e.g. `NotFound` → 404.\n\
         #[derive(Debug, Clone, PartialEq, Eq)]\n\
         pub enum RecordError {{\n    /// The command broke a domain rule (e.g. an empty title). `422`.\n    Invalid(String),\n    /// An infrastructure failure (repository, transaction). `500`, with a\n    /// generic detail: the application logs the cause, it is never sent\n    /// to the client (OWASP API8).\n    Internal,\n}}\n\n\
         impl std::fmt::Display for RecordError {{\n    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {{\n        match self {{\n            RecordError::Invalid(detail) => f.write_str(detail),\n            RecordError::Internal => f.write_str(\"an internal error occurred\"),\n        }}\n    }}\n}}\n\n\
         impl std::error::Error for RecordError {{}}\n\n\
         impl From<RecordError> for Problem {{\n    fn from(error: RecordError) -> Self {{\n        let detail = error.to_string();\n        match error {{\n            RecordError::Invalid(_) => Problem::unprocessable_entity(detail),\n            RecordError::Internal => Problem::internal(detail),\n        }}\n    }}\n}}\n\n\
         /// The `{module}` module's versioned public contract.\n\
         #[facade(version = \"v1\")]\n\
         pub trait {pascal} {{\n    /// Create a record (guarded; `POST /v1/{resource}`).\n    #[requires(\"{module}.create\")]\n    async fn create(&self, cmd: CreateRecord) -> Result<RecordDto, RecordError>;\n\n    /// List records (guarded; `GET /v1/{resource}`). The controller routes a\n    /// method named `list` to the resource's collection GET automatically.\n    #[requires(\"{module}.read\")]\n    async fn list(&self) -> Result<RecordList, RecordError>;\n}}\n"
    )
}

fn domain_lib() -> String {
    "//! Domain layer: entities, value objects, rules AND the repository port.\n\
     //!\n\
     //! Depends on nothing but `shared/kernel` and std. The rule — a record's title\n\
     //! must not be empty — lives here, and so does the REPOSITORY PORT: classic DDD\n\
     //! puts the repository interface in the domain (its ubiquitous language), framed\n\
     //! in a DOMAIN error, not the framework's (ADR 0003). The application adapts it\n\
     //! to the cross-cutting `seiva-core`. Must NOT depend on any other layer, the\n\
     //! framework or DORM.\n\n\
     use std::future::Future;\n\n\
     /// A record. Construct it through [`Record::new`] so the rule is enforced.\n\
     #[derive(Debug, Clone, PartialEq, Eq)]\n\
     pub struct Record {\n    /// The record's identifier.\n    pub id: u128,\n    /// The record's title.\n    pub title: String,\n}\n\n\
     impl Record {\n    /// Creates a record, rejecting an empty or whitespace-only title.\n    pub fn new(id: u128, title: impl Into<String>) -> Result<Self, DomainError> {\n        let title = title.into();\n        if title.trim().is_empty() {\n            return Err(DomainError::EmptyTitle);\n        }\n        Ok(Self { id, title })\n    }\n}\n\n\
     /// A domain rule was violated.\n\
     #[derive(Debug, Clone, PartialEq, Eq)]\n\
     pub enum DomainError {\n    /// The record's title was empty or whitespace only.\n    EmptyTitle,\n}\n\n\
     impl std::fmt::Display for DomainError {\n    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {\n        match self {\n            DomainError::EmptyTitle => write!(f, \"record title must not be empty\"),\n        }\n    }\n}\n\n\
     impl std::error::Error for DomainError {}\n\n\
     /// A repository operation failed. A DOMAIN-level error: the repository is part\n\
     /// of the domain's language, so it speaks in domain terms, not the framework's.\n\
     /// The application maps it to `seiva_core::ports::PortResult` at the use-case boundary.\n\
     #[derive(Debug, Clone, PartialEq, Eq)]\n\
     pub struct RepositoryError(pub String);\n\n\
     impl std::fmt::Display for RepositoryError {\n    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {\n        f.write_str(&self.0)\n    }\n}\n\n\
     impl std::error::Error for RepositoryError {}\n\n\
     /// Outbound repository port, in the domain's language (classic DDD — the\n\
     /// repository interface lives in the domain, ADR 0003). Implemented in\n\
     /// `infrastructure`; the application adapts its [`RepositoryError`] to the\n\
     /// framework's `PortResult`. The future is `Send` so the use case can `.await`\n\
     /// it inside a `UnitOfWork::transaction` on a multi-threaded runtime.\n\
     pub trait RecordRepository {\n    /// Persists a record.\n    fn save(&self, record: &Record) -> impl Future<Output = Result<(), RepositoryError>> + Send;\n\n    /// Lists all records, ordered by id. Pagination arrives in a later slice; the\n    /// read path exists now so the module exposes a `list` route.\n    fn list(&self) -> impl Future<Output = Result<Vec<Record>, RepositoryError>> + Send;\n}\n\n\
     #[cfg(test)]\n\
     mod tests {\n    use super::*;\n\n    #[test]\n    fn rejects_empty_title() {\n        assert_eq!(Record::new(1, \"   \"), Err(DomainError::EmptyTitle));\n        assert!(Record::new(1, \"hello\").is_ok());\n    }\n}\n"
        .to_owned()
}

fn application_lib(snake: &str, pascal: &str) -> String {
    format!(
        "//! Application layer: the service implementing the facade over an outbound\n\
         //! repository port and the framework's cross-cutting `seiva-core`\n\
         //! (`UnitOfWork`, `IdGenerator`, `EventPublisher`).\n\
         //!\n\
         //! Depends on `domain`, this module's `facade` (DTOs + trait) and\n\
         //! `seiva-core`. It names NO transport, framework-runtime or DORM item —\n\
         //! the HTTP coupling lives in `interface`, the persistence in\n\
         //! `infrastructure`. This is what keeps the use case independently testable.\n\
         //!\n\
         //! The write use case is ONE transaction (ADR 0021): the save AND the\n\
         //! domain-event publish run inside `UnitOfWork::transaction`, so with the\n\
         //! DORM gateway the event lands in the transactional outbox in the SAME\n\
         //! transaction as the business change — they commit together or not at all.\n\
         #![allow(async_fn_in_trait)]\n\n\
         use {snake}_domain::{{DomainError, Record}};\n\
         // Classic DDD (ADR 0003): the repository PORT is defined in the DOMAIN. It is\n\
         // re-exported here so `interface` imports it from `application` (never naming\n\
         // `domain`), keeping the layer rule intact. The application maps the domain\n\
         // `RepositoryError` to the framework's `PortResult` at the use-case boundary.\n\
         pub use {snake}_domain::{{RecordRepository, RepositoryError}};\n\
         use {snake}_facade::{{CreateRecord, RecordDto, RecordError, RecordList, {pascal}}};\n\
         use seiva_core::ports::{{BoxError, EventPublisher, IdGenerator, PortResult, Scope, UnitOfWork}};\n\n\
         /// The `{snake}.record.created` event payload. The id travels as a string: a\n\
         /// `u128` does not fit a JSON number every consumer reads exactly.\n\
         #[derive(serde::Serialize)]\n\
         struct RecordCreated<'a> {{\n    id: String,\n    title: &'a str,\n}}\n\n\
         /// The application service: it implements the [`{pascal}`] facade by running\n\
         /// the use case and mapping the domain entity to the DTO. Generic over the\n\
         /// repository port and the cross-cutting ports (`IdGenerator`, `UnitOfWork`,\n\
         /// `EventPublisher`), so it unit-tests with the `seiva-core` doubles.\n\
         pub struct RecordService<R, G, U, E> {{\n    /// The outbound persistence port.\n    pub repository: R,\n    /// The framework id generator.\n    pub ids: G,\n    /// The unit of work: one transaction per use case.\n    pub uow: U,\n    /// The domain-event publisher (the transactional outbox, with DORM).\n    pub events: E,\n}}\n\n\
         impl<R, G, U, E> RecordService<R, G, U, E>\n\
         where\n    R: RecordRepository + Sync,\n    G: IdGenerator,\n    U: UnitOfWork,\n    E: EventPublisher,\n{{\n    async fn create_record(&self, cmd: CreateRecord) -> PortResult<RecordDto> {{\n        // Validate in the domain first — no point opening a transaction for a\n        // command the rule will reject.\n        let id = u128::from_be_bytes(self.ids.new_id().0);\n        let record = Record::new(id, cmd.title).map_err(BoxError::from)?;\n\n        // The event payload is a JSON envelope — the DORM gateway's outbox\n        // publisher parses the bytes as JSON before persisting them, so a\n        // non-JSON payload would fail against the real data layer. A typed\n        // struct serialises straight to bytes, with no intermediate `json!` value.\n        let event = serde_json::to_vec(&RecordCreated {{\n            id: record.id.to_string(),\n            title: &record.title,\n        }})\n        .map_err(BoxError::from)?;\n\n        // One transaction per use case (ADR 0021): the save AND the event publish\n        // run inside it, so data and event commit atomically with the DORM gateway.\n        // A module reacts to another's event in the composition root, never by a\n        // direct call — which is what keeps `seiva module split` a composition change.\n        // A new module is single-tenant, so its records are global. Once it\n        // serves several tenants, take the tenant `Scope` from `&Ctx` instead\n        // (ADR 0029); `seiva lint` refuses a literal `Scope::Global` without the\n        // reviewed marker below.\n        self.uow\n            // seiva:allow-global — single-tenant scaffold default (see above)\n            .transaction(Scope::Global, || async {{\n                self.repository.save(&record).await?;\n                self.events.publish(\"{snake}.record.created\", &event).await\n            }})\n            .await?;\n\n        Ok(RecordDto {{\n            id: record.id.into(),\n            title: record.title,\n        }})\n    }}\n}}\n\n\
         impl<R, G, U, E> {pascal} for RecordService<R, G, U, E>\n\
         where\n    R: RecordRepository + Sync,\n    G: IdGenerator,\n    U: UnitOfWork,\n    E: EventPublisher,\n{{\n    async fn create(&self, cmd: CreateRecord) -> Result<RecordDto, RecordError> {{\n        // Map the internal error to the contract's error type BY TYPE: a broken\n        // domain rule keeps its message (422), anything else is logged and\n        // becomes a detail-free `Internal` (500), so no infrastructure detail\n        // crosses the module boundary.\n        self.create_record(cmd).await.map_err(to_record_error)\n    }}\n\n    async fn list(&self) -> Result<RecordList, RecordError> {{\n        // A read: no transaction needed. Map the domain entities to the wire DTO\n        // at the boundary, never leaking a domain type across it.\n        let records = self\n            .repository\n            .list()\n            .await\n            .map_err(|err| to_record_error(err.into()))?;\n        Ok(RecordList {{\n            items: records\n                .into_iter()\n                .map(|record| RecordDto {{ id: record.id.into(), title: record.title }})\n                .collect(),\n        }})\n    }}\n}}\n\n\
         /// Maps a use case's port error to the contract's [`RecordError`], by type:\n\
         /// a broken domain rule keeps the message the domain chose (`Invalid`, 422);\n\
         /// anything else (the repository, the transaction) is logged here and becomes\n\
         /// a detail-free `Internal` (500), so an infrastructure message never reaches\n\
         /// the client (OWASP API8).\n\
         fn to_record_error(err: BoxError) -> RecordError {{\n    if let Some(rule) = err.downcast_ref::<DomainError>() {{\n        return RecordError::Invalid(rule.to_string());\n    }}\n    tracing::error!(error = %err, \"{snake}: internal error mapped to 500\");\n    RecordError::Internal\n}}\n\n\
         #[cfg(test)]\n\
         mod tests {{\n    use super::*;\n    use seiva_core::testing::{{InMemoryUnitOfWork, RecordingEventPublisher, SequenceIdGenerator, TxOutcome}};\n    use std::sync::Mutex;\n\n    #[derive(Default)]\n    struct FakeRepo {{\n        saved: Mutex<Vec<Record>>,\n    }}\n\n    impl RecordRepository for FakeRepo {{\n        async fn save(&self, record: &Record) -> Result<(), RepositoryError> {{\n            self.saved.lock().unwrap().push(record.clone());\n            Ok(())\n        }}\n\n        async fn list(&self) -> Result<Vec<Record>, RepositoryError> {{\n            Ok(self.saved.lock().unwrap().clone())\n        }}\n    }}\n\n    fn service(\n    ) -> RecordService<FakeRepo, SequenceIdGenerator, InMemoryUnitOfWork, RecordingEventPublisher> {{\n        RecordService {{\n            repository: FakeRepo::default(),\n            ids: SequenceIdGenerator::new(),\n            uow: InMemoryUnitOfWork::new(),\n            events: RecordingEventPublisher::new(),\n        }}\n    }}\n\n    #[tokio::test]\n    async fn create_persists_commits_and_emits() {{\n        let service = service();\n        let dto = service\n            .create(CreateRecord {{ title: \"hello\".into() }})\n            .await\n            .unwrap();\n        assert_eq!(dto.id.get(), 1);\n        assert_eq!(dto.title, \"hello\");\n        assert_eq!(service.repository.saved.lock().unwrap().len(), 1);\n        // The use case committed exactly one transaction and emitted the event.\n        assert_eq!(service.uow.outcomes(), [TxOutcome::Committed]);\n        assert_eq!(service.events.topics(), [\"{snake}.record.created\"]);\n    }}\n\n    #[tokio::test]\n    async fn empty_title_is_rejected_before_any_transaction() {{\n        let service = service();\n        let result = service.create(CreateRecord {{ title: \"   \".into() }}).await;\n        assert!(result.is_err());\n        // Nothing committed or emitted when the domain rule rejected the command.\n        assert!(service.uow.outcomes().is_empty());\n        assert!(service.events.topics().is_empty());\n    }}\n\n    #[tokio::test]\n    async fn list_returns_the_saved_records() {{\n        let service = service();\n        service.create(CreateRecord {{ title: \"a\".into() }}).await.unwrap();\n        service.create(CreateRecord {{ title: \"b\".into() }}).await.unwrap();\n        let page = service.list().await.unwrap();\n        assert_eq!(page.items.len(), 2, \"both records are listed\");\n    }}\n}}\n"
    )
}

fn infrastructure_lib(snake: &str) -> String {
    format!(
        "//! Infrastructure layer: adapters implementing the application's outbound\n\
         //! ports. Depends on `application` + `domain` + `seiva-core` (and\n\
         //! `seiva` for the seed loader); never on `interface`.\n\
         //!\n\
         //! The default adapters are in-memory, so a scaffolded project compiles and\n\
         //! runs with NO database. A DORM-backed repository arrives via the `dorm`\n\
         //! feature (the `seiva-persistence` gateway) — swap this type for it in the\n\
         //! composition root when you turn the feature on. The adapters are `Clone`\n\
         //! (state behind an `Arc`) so the transport can hold the service as axum\n\
         //! state.\n\
         //!\n\
         //! The repository is keyed by id, so `save` is an **idempotent upsert** —\n\
         //! which is what makes the seed loader ([`load_seed`]) safe to run on every\n\
         //! boot without duplicating rows (ADR 0022).\n\n\
         use std::collections::HashMap;\n\
         use std::future::Future;\n\
         use std::pin::Pin;\n\
         use std::sync::atomic::{{AtomicU64, Ordering}};\n\
         use std::sync::{{Arc, Mutex}};\n\n\
         use async_trait::async_trait;\n\
         // The repository PORT is the domain's (classic DDD, ADR 0003); this adapter\n\
         // implements it and speaks its `RepositoryError`.\n\
         use {snake}_domain::{{Record, RecordRepository, RepositoryError}};\n\
         use seiva_core::ports::{{EventPublisher, Id, IdGenerator, PortResult, Scope, UnitOfWork}};\n\n\
         /// An in-memory [`RecordRepository`], keyed by id so a repeated `save` of\n\
         /// the same id overwrites (upsert). Replace with the DORM-backed adapter\n\
         /// (feature `dorm`) or an external one for production.\n\
         #[derive(Clone, Default)]\n\
         pub struct InMemoryRecordRepository {{\n    by_id: Arc<Mutex<HashMap<u128, Record>>>,\n}}\n\n\
         impl InMemoryRecordRepository {{\n    /// Creates an empty repository.\n    pub fn new() -> Self {{\n        Self::default()\n    }}\n\n    /// Every record saved so far, ordered by id — for composition-level assertions.\n    pub fn saved(&self) -> Vec<Record> {{\n        let guard = self.by_id.lock().expect(\"repository poisoned\");\n        let mut records: Vec<Record> = guard.values().cloned().collect();\n        records.sort_by_key(|record| record.id);\n        records\n    }}\n}}\n\n\
         impl RecordRepository for InMemoryRecordRepository {{\n    async fn save(&self, record: &Record) -> Result<(), RepositoryError> {{\n        // Upsert by id: idempotent, so seeding the same key twice is a no-op.\n        self.by_id\n            .lock()\n            .map_err(|_| RepositoryError(\"repository lock poisoned\".to_owned()))?\n            .insert(record.id, record.clone());\n        Ok(())\n    }}\n\n    async fn list(&self) -> Result<Vec<Record>, RepositoryError> {{\n        // `saved()` returns the records sorted by id — a stable list order.\n        Ok(self.saved())\n    }}\n}}\n\n\
         /// The `seed/` reference data, embedded at build time (ADR 0022). Declared\n\
         /// in the link-time seed registry so a fitness test and `seiva db seed` can\n\
         /// discover it; applied by [`load_seed`] in the composition root.\n\
         const SEED_CSV: &str = include_str!(\"../../seed/record.csv\");\n\n\
         seiva::register_seed!(seiva::seed::SeedSource {{\n    module: \"{snake}\",\n    resource: \"record\",\n    csv: SEED_CSV,\n    demo: false,\n}});\n\n\
         /// Loads the `seed/` reference data into `repo` through an idempotent upsert\n\
         /// (no domain events). The row's `id` column is a stable textual key hashed\n\
         /// to a deterministic entity id, so re-running overwrites rather than\n\
         /// duplicating. Returns the number of rows loaded.\n\
         pub async fn load_seed(repo: &InMemoryRecordRepository) -> usize {{\n    let mut loaded = 0;\n    for row in seiva::seed::parse_csv(SEED_CSV) {{\n        let (Some(key), Some(title)) = (row.get(\"id\"), row.get(\"title\")) else {{\n            continue;\n        }};\n        let id = seiva::seed::external_u128(\"{snake}.record\", key);\n        match Record::new(id, title.clone()) {{\n            Ok(record) => {{\n                if repo.save(&record).await.is_ok() {{\n                    loaded += 1;\n                }}\n            }}\n            Err(error) => eprintln!(\"seiva: skipping invalid seed row `{{key}}`: {{error}}\"),\n        }}\n    }}\n    loaded\n}}\n\n\
         /// A process-local monotonic [`IdGenerator`] adapter: it hands out\n\
         /// 1, 2, 3, … as 128-bit ids. Replace with a ULID/UUID generator in\n\
         /// production; this keeps the scaffold dependency-free and deterministic.\n\
         #[derive(Clone, Default)]\n\
         pub struct CounterIdGenerator {{\n    next: Arc<AtomicU64>,\n}}\n\n\
         impl IdGenerator for CounterIdGenerator {{\n    fn new_id(&self) -> Id {{\n        let value = self.next.fetch_add(1, Ordering::Relaxed) + 1;\n        let mut bytes = [0u8; 16];\n        bytes[8..].copy_from_slice(&value.to_be_bytes());\n        Id(bytes)\n    }}\n}}\n\n\
         /// A pass-through [`UnitOfWork`]: it runs the use-case body directly, with no\n\
         /// real transaction. The DORM gateway's unit of work (feature `dorm`) wraps\n\
         /// the body in a real database transaction and the transactional outbox, so\n\
         /// the save and the event commit atomically; this keeps the scaffold runnable\n\
         /// with no database while the use case already codes against the port.\n\
         #[derive(Clone, Default)]\n\
         pub struct DirectUnitOfWork;\n\n\
         impl UnitOfWork for DirectUnitOfWork {{\n    fn transaction<'a, T, F, Fut>(\n        &'a self,\n        _scope: Scope,\n        work: F,\n    ) -> Pin<Box<dyn Future<Output = PortResult<T>> + Send + 'a>>\n    where\n        F: FnOnce() -> Fut + Send + 'a,\n        Fut: Future<Output = PortResult<T>> + Send + 'a,\n        T: Send + 'a,\n    {{\n        Box::pin(async move {{ work().await }})\n    }}\n}}\n\n\
         /// An [`EventPublisher`] that logs the emitted event at `debug`, so a dev run\n\
         /// with `RUST_LOG=debug` shows the use case fired it. At `info` it would write\n\
         /// one line per request: the benchmark measured that at 10% of the create\n\
         /// route's throughput. The DORM gateway (feature `dorm`) writes it to the\n\
         /// transactional outbox instead, and the relay worker forwards it to the\n\
         /// broker; module choreography is wired in the composition root, not here.\n\
         #[derive(Clone, Default)]\n\
         pub struct LoggingEventPublisher;\n\n\
         #[async_trait]\n\
         impl EventPublisher for LoggingEventPublisher {{\n    async fn publish(&self, topic: &str, _payload: &[u8]) -> PortResult<()> {{\n        tracing::debug!(topic, \"domain event emitted\");\n        Ok(())\n    }}\n}}\n"
    )
}

fn interface_lib(snake: &str, pascal: &str, admin: bool) -> String {
    // When `seiva module new --admin` is used, the interface registers an admin
    // resource (ADR 0009) so the optional console surfaces it. This couples the
    // module only to the framework contract (`seiva`), NOT to the admin UI
    // crate; with the console unmounted it is inert link-time data. A module
    // scaffolded without `--admin` emits nothing here and stays private to the
    // console.
    let admin_block = if admin {
        format!(
            "use seiva::admin::{{AdminPermissions, AdminResource}};\n\
             use seiva::register_admin;\n\n\
             // Make this module visible to the optional admin console (ADR 0009).\n\
             // The resource id matches the module's route segment (`/v1/{snake}/...`)\n\
             // so the console pairs it with the operations in `/openapi.json`, and\n\
             // each permission matches the facade's `#[requires(..)]`. Grant\n\
             // `{snake}.read` to view the resource and `{snake}.create` to use the\n\
             // create form; add `change`/`delete` permissions as you add operations.\n\
             register_admin!(AdminResource {{\n    \
                 namespace: \"{snake}\",\n    \
                 resource: \"{snake}\",\n    \
                 label: \"{pascal}\",\n    \
                 facade: \"{pascal}\",\n    \
                 version: \"v1\",\n    \
                 list_fields: &[\"id\", \"title\"],\n    \
                 search_fields: &[\"title\"],\n    \
                 filters: &[],\n    \
                 ordering: &[\"id\"],\n    \
                 page_size: 25,\n    \
                 permissions: AdminPermissions {{\n        \
                     view: \"{snake}.read\",\n        \
                     create: \"{snake}.create\",\n        \
                     change: \"\",\n        \
                     delete: \"\",\n    \
                 }},\n\
             }});\n\n"
        )
    } else {
        String::new()
    };
    format!(
        "//! Interface layer: the HTTP/gRPC transport. It wires this module's facade\n\
         //! to the real framework transports.\n\
         //!\n\
         //! LAYERING DECISION: the `#[seiva::controller]` lives HERE, not in\n\
         //! `application`, so the application layer stays transport-free. The\n\
         //! controller [`{pascal}Controller<R, G, U, E>`] is GENERIC over the four\n\
         //! ports (repository, id generator, unit of work, event publisher), so this\n\
         //! layer depends only on `application` (the service and the `RecordRepository`\n\
         //! port) and NEVER on `infrastructure` — the layering rule forbids\n\
         //! `interface -> infrastructure`. A concrete self type is still what\n\
         //! `#[seiva::controller]` dispatches through, but `{pascal}Controller<R, G, U, E>`\n\
         //! is concrete once the ports are chosen, and the macro propagates the\n\
         //! generics + their bounds onto the generated router.\n\
         //!\n\
         //! The macro generates a `{snake}_router(service)` builder whose route\n\
         //! version and per-route permission come from the facade descriptor at run\n\
         //! time. The COMPOSITION ROOT in `apps/` picks the concrete adapters and\n\
         //! calls `{snake}_router({pascal}Controller::new(repo, ids, uow, events))`. The same\n\
         //! descriptor drives this module's OpenAPI document ([`openapi`]), so the\n\
         //! wire contract is generated, never hand-maintained.\n\n\
         use std::sync::Arc;\n\n\
         use seiva::contract::Facade;\n\
         use seiva::controller;\n\
         use seiva_core::ports::{{EventPublisher, IdGenerator, UnitOfWork}};\n\
         use {snake}_application::{{RecordRepository, RecordService}};\n\
         use {snake}_facade::{{CreateRecord, RecordDto, RecordError, RecordList, {pascal}, {pascal}Facade}};\n\n\
         {admin_block}\
         /// Transport adapter: a concrete `{pascal}` service exposed over HTTP,\n\
         /// generic over the repository port `R` and the id-generator port `G`.\n\
         /// Held behind an [`Arc`] so it is `Clone + Send + Sync + 'static` — the\n\
         /// bound the generated `{snake}_router` places on its axum state — without\n\
         /// requiring the service or its ports to be `Clone`.\n\
         pub struct {pascal}Controller<R, G, U, E>(Arc<RecordService<R, G, U, E>>);\n\n\
         // Manual `Clone` (not derived): the controller is `Clone` for ANY port set\n\
         // because it only holds an `Arc`; the derive would wrongly demand each port\n\
         // be `Clone`.\n\
         impl<R, G, U, E> Clone for {pascal}Controller<R, G, U, E> {{\n    fn clone(&self) -> Self {{\n        Self(Arc::clone(&self.0))\n    }}\n}}\n\n\
         impl<R, G, U, E> {pascal}Controller<R, G, U, E> {{\n    /// Builds the controller over the given ports (repository, id generator, unit\n    /// of work, event publisher). The composition root in `apps/` chooses them\n    /// (the in-memory adapters, or DORM-backed ones); the interface never names a\n    /// concrete adapter.\n    pub fn new(repository: R, ids: G, uow: U, events: E) -> Self {{\n        {pascal}Controller(Arc::new(RecordService {{\n            repository,\n            ids,\n            uow,\n            events,\n        }}))\n    }}\n}}\n\n\
         #[controller]\n\
         impl<R, G, U, E> {pascal} for {pascal}Controller<R, G, U, E>\n\
         where\n    R: RecordRepository + Send + Sync + 'static,\n    G: IdGenerator + Send + Sync + 'static,\n    U: UnitOfWork + Send + Sync + 'static,\n    E: EventPublisher + Send + Sync + 'static,\n{{\n    async fn create(&self, cmd: CreateRecord) -> Result<RecordDto, RecordError> {{\n        self.0.create(cmd).await\n    }}\n\n    async fn list(&self) -> Result<RecordList, RecordError> {{\n        self.0.list().await\n    }}\n}}\n\n\
         /// The module's OpenAPI 3.1 document, generated from the facade descriptor.\n\
         /// (A proto3 document is available from the same descriptor via\n\
         /// `seiva proto`; it is not generated per-module to keep this crate free\n\
         /// of the gRPC generator.)\n\
         pub fn openapi() -> serde_json::Value {{\n    seiva::openapi::openapi_document(\n        seiva::openapi::ApiInfo {{\n            title: \"{snake} API\".to_string(),\n            version: {pascal}Facade::DESCRIPTOR.version.to_string(),\n        }},\n        &[{pascal}Facade::DESCRIPTOR],\n    )\n}}\n\n\
         /// The `demo/` demonstration data, embedded at build time (ADR 0022).\n\
         /// Declared in the seed registry as a DEMO source and applied by\n\
         /// [`load_demo`] — in DEV ONLY — through the facade, so each row runs the\n\
         /// real use case (the domain invariants, and the event where the facade\n\
         /// publishes one). It never ships to production.\n\
         const DEMO_CSV: &str = include_str!(\"../../demo/record.csv\");\n\n\
         seiva::register_seed!(seiva::seed::SeedSource {{\n    module: \"{snake}\",\n    resource: \"record\",\n    csv: DEMO_CSV,\n    demo: true,\n}});\n\n\
         /// Loads the `demo/` data through the facade. The composition root calls\n\
         /// this only when `config.env.is_development()`, so demo data never reaches\n\
         /// production. Invalid rows are reported and skipped, never fatal; returns\n\
         /// the number of rows accepted.\n\
         pub async fn load_demo<R, G, U, E>(controller: &{pascal}Controller<R, G, U, E>) -> usize\n\
         where\n    R: RecordRepository + Send + Sync + 'static,\n    G: IdGenerator + Send + Sync + 'static,\n    U: UnitOfWork + Send + Sync + 'static,\n    E: EventPublisher + Send + Sync + 'static,\n{{\n    let mut loaded = 0;\n    for row in seiva::seed::parse_csv(DEMO_CSV) {{\n        let Some(title) = row.get(\"title\") else {{\n            continue;\n        }};\n        match controller.create(CreateRecord {{ title: title.clone() }}).await {{\n            Ok(_) => loaded += 1,\n            Err(error) => eprintln!(\"seiva: skipping demo row: {{error}}\"),\n        }}\n    }}\n    loaded\n}}\n"
    )
}

// --- module crate manifests --------------------------------------------------

fn facade_cargo_toml(module: &str) -> String {
    format!(
        "[package]\nname = \"{module}-facade\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n\
         [dependencies]\n\
         # The framework's core: the `#[facade]` and `WireSchema` macros, and the\n\
         # transport-neutral `Validate` and `Problem` (ADR 0003). It links no axum and\n\
         # performs no I/O. It resolves from crates.io; a local framework checkout,\n\
         # when there is one, is wired by the workspace root's `[patch.crates-io]`.\n\
         seiva-core = \"{FRAMEWORK_VERSION}\"\n\
         serde = {{ version = \"1\", features = [\"derive\"] }}\n"
    )
}

fn domain_cargo_toml(module: &str) -> String {
    format!(
        "[package]\nname = \"{module}-domain\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n\
         # The domain depends on nothing but the standard library (and, as the\n\
         # module grows, `shared/kernel`). No framework, no DORM.\n\
         [dependencies]\n"
    )
}

fn application_cargo_toml(module: &str) -> String {
    format!(
        "[package]\nname = \"{module}-application\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n\
         [dependencies]\n\
         {module}-domain = {{ path = \"../domain\" }}\n\
         {module}-facade = {{ path = \"../facade\" }}\n\
         # The trait-only cross-cutting ports. The application codes against these,\n\
         # NEVER against `seiva` or DORM — that is what keeps\n\
         # it transport- and data-layer-independent.\n\
         seiva-core = \"{FRAMEWORK_VERSION}\"\n\
         # The domain event is a JSON envelope the use case serialises inside the\n\
         # transaction (the DORM outbox parses it as JSON), from a typed payload.\n\
         serde = {{ version = \"1\", features = [\"derive\"] }}\n\
         serde_json = \"1\"\n\
         # An infrastructure failure is logged here and surfaces as a detail-free\n\
         # `RecordError::Internal` (OWASP API8).\n\
         tracing = \"0.1\"\n\n\
         [dev-dependencies]\n\
         tokio = {{ version = \"1\", features = [\"rt\", \"macros\"] }}\n\
         # The in-memory UnitOfWork/EventPublisher/IdGenerator doubles the use-case\n\
         # test asserts against (commit outcomes + emitted topics), no DB or broker.\n\
         seiva-core = {{ version = \"{FRAMEWORK_VERSION}\", features = [\"testing\"] }}\n"
    )
}

fn infrastructure_cargo_toml(module: &str) -> String {
    format!(
        "[package]\nname = \"{module}-infrastructure\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n\
         [dependencies]\n\
         {module}-application = {{ path = \"../application\" }}\n\
         {module}-domain = {{ path = \"../domain\" }}\n\
         seiva-core = \"{FRAMEWORK_VERSION}\"\n\
         # The seed loader: `register_seed!`, `parse_csv` and the deterministic\n\
         # external-id hashing (ADR 0022). The data layer stays off here.\n\
         seiva = {{ version = \"{FRAMEWORK_VERSION}\", default-features = false }}\n\
         # `#[async_trait]` for the in-memory EventPublisher adapter; `tracing` so a\n\
         # dev run shows the emitted event. Both drop out with the DORM gateway.\n\
         async-trait = \"0.1\"\n\
         tracing = \"0.1\"\n\
         # A DORM-backed repository arrives through the `seiva-persistence` gateway\n\
         # behind a `dorm` feature; the default in-memory adapter pulls in no ORM.\n"
    )
}

/// The typed DORM-backed repository adapter appended to a module's
/// `infrastructure/src/lib.rs` when `seiva module new --data dorm` is used.
///
/// Gated behind the crate's `dorm` feature, so it compiles ONLY when the ORM is
/// turned on; the default build keeps the in-memory adapter and pulls in no DORM.
/// The shape is the compile-proven one from `apps/dorm-e2e`: a `#[derive(Model)]`
/// row and a repository that persists through the **typed DORM QuerySet**
/// (`objects().create(...)`), never hand-written SQL. The composition root swaps
/// `InMemoryRecordRepository` for `dorm_adapter::DormRecordRepository` once it wires
/// a database (connect + `DormUnitOfWork`/`DormOutboxPublisher` from
/// `seiva-persistence`).
fn infrastructure_dorm_adapter(snake: &str) -> String {
    format!(
        "\n\
         // --- DORM data layer (`seiva module new --data dorm`) -------------------\n\
         // A typed, DORM-backed `RecordRepository` behind the `dorm` feature — the\n\
         // paved alternative to the in-memory adapter above, modelled on the\n\
         // compile-proven `apps/dorm-e2e`. It persists through the typed DORM\n\
         // QuerySet over a `#[derive(Model)]` row and holds no handle: it runs\n\
         // against the current session the gateway's `DormUnitOfWork::transaction`\n\
         // establishes. To use it, enable the `dorm` feature and swap\n\
         // `InMemoryRecordRepository` for `dorm_adapter::DormRecordRepository` in the\n\
         // composition root once a database is wired.\n\
         #[cfg(feature = \"dorm\")]\n\
         pub mod dorm_adapter {{\n    // `Model` brings the typed `objects()` entry point into scope (the same import\n    // `apps/dorm-e2e` uses); the derive generates `NewRecordRow` and the\n    // `record_row` field-handle module alongside `RecordRow`.\n    use dorm_core::model::Model;\n    use {snake}_domain::{{Record, RecordRepository, RepositoryError}};\n\n    /// The DORM row backing a `Record`: the `id` stored as its decimal 128-bit\n    /// form (a text primary key) plus the `title`. The table is `{snake}_record`.\n    #[derive(dorm_derive::Model, Debug, Clone)]\n    #[model(table = \"{snake}_record\")]\n    struct RecordRow {{\n        #[field(primary_key, max_length = 48)]\n        id: String,\n        title: String,\n    }}\n\n    /// The DDL that creates the `{snake}_record` table idempotently — applied by\n    /// the composition root (or a migration) before the repository runs.\n    #[must_use]\n    pub fn record_table_ddl() -> String {{\n        \"CREATE TABLE IF NOT EXISTS {snake}_record (id TEXT PRIMARY KEY, title TEXT NOT NULL)\"\n            .to_owned()\n    }}\n\n    /// A real `RecordRepository` persisting a `Record` through the typed DORM\n    /// QuerySet over `RecordRow` — no hand-written SQL.\n    pub struct DormRecordRepository;\n\n    impl RecordRepository for DormRecordRepository {{\n        async fn save(&self, record: &Record) -> Result<(), RepositoryError> {{\n            // Insert through the typed `create` terminal (the proven\n            // `apps/dorm-e2e` shape). A `tenant_scoped` model would have its\n            // tenant column forced on by `scope.rs` from the ambient scope.\n            RecordRow::objects()\n                .create(NewRecordRow {{\n                    id: record.id.to_string(),\n                    title: record.title.clone(),\n                }})\n                .await\n                .map(|_| ())\n                .map_err(|e| RepositoryError(e.to_string()))\n        }}\n\n        async fn list(&self) -> Result<Vec<Record>, RepositoryError> {{\n            // `objects().all()` opens a typed QuerySet over every row; the second\n            // `all()` is the async terminal that executes it (dorm-core 0.6). Each\n            // row is then lifted back into the domain `Record` (parse the text id,\n            // re-check the rule). Pagination arrives in a later slice.\n            let rows = RecordRow::objects()\n                .all()\n                .all()\n                .await\n                .map_err(|e| RepositoryError(e.to_string()))?;\n            rows.into_iter()\n                .map(|row| {{\n                    let id: u128 = row\n                        .id\n                        .parse()\n                        .map_err(|_| RepositoryError(format!(\"invalid record id: {{}}\", row.id)))?;\n                    Record::new(id, row.title).map_err(|e| RepositoryError(e.to_string()))\n                }})\n                .collect()\n        }}\n    }}\n}}\n"
    )
}

/// The manifest fragment appended to a module's `infrastructure/Cargo.toml` when
/// `seiva module new --data dorm` is used: the optional ORM deps the typed adapter
/// needs and the `dorm` feature that pulls them in.
///
/// The deps are `optional = true` and reached only through the feature, so the
/// default build pulls in no ORM — the gateway boundary, enforced by Cargo.
fn infrastructure_dorm_features() -> String {
    // A plain literal (no interpolation): the real `{`/`}` of the dep tables would
    // otherwise need escaping in a `format!`, and an unformatted `format!` is a lint.
    "\n\
     # --- DORM data layer (`seiva module new --data dorm`) -------------------\n\
     # Optional ORM deps, pulled in ONLY by the `dorm` feature below, so the\n\
     # default build stays in-memory and DORM-free (the gateway boundary). The\n\
     # typed adapter uses the DORM model derive and the QuerySet directly; the\n\
     # `seiva-persistence` gateway (UnitOfWork/outbox) is wired in the composition\n\
     # root, not here.\n\
     dorm-core = { version = \"0.6\", optional = true }\n\
     dorm-derive = { version = \"0.3\", optional = true }\n\n\
     [features]\n\
     # Turn on the typed DORM-backed repository adapter (`dorm_adapter`).\n\
     dorm = [\"dep:dorm-core\", \"dep:dorm-derive\"]\n"
        .to_owned()
}

fn interface_cargo_toml(module: &str) -> String {
    format!(
        "[package]\nname = \"{module}-interface\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n\
         [dependencies]\n\
         {module}-facade = {{ path = \"../facade\" }}\n\
         # The controller is generic over the repository and id-generator ports, so\n\
         # the interface depends on `application` (the service + the repository\n\
         # port) but NEVER on `infrastructure` — the layering rule forbids\n\
         # `interface -> infrastructure`. The composition root in `apps/` injects\n\
         # the concrete adapters.\n\
         {module}-application = {{ path = \"../application\" }}\n\
         # The controller macro, the HTTP primitives it emits, and the OpenAPI\n\
         # generator, all driven by the facade descriptor. No server: that is the\n\
         # composition root's.\n\
         seiva = {{ version = \"{FRAMEWORK_VERSION}\", default-features = false, features = [\"http\"] }}\n\
         seiva-core = \"{FRAMEWORK_VERSION}\"\n\
         axum = \"0.8\"\n\
         serde_json = \"1\"\n"
    )
}

/// The project schema a new `api` project starts with (ADR 0055): Seiva's
/// descriptor of the project's databases and module namespaces, whatever the
/// data layer. `datasource db` is the monolith's database, read from the
/// ORM-neutral [`PROJECT_DATABASE_ENV`].
fn project_schema() -> String {
    format!(
        "// Project schema: the project's databases and its module namespaces, for\n\
         // every data layer (ADR 0055). `datasource db` is the monolith's database;\n\
         // `seiva module split <m>` adds `datasource <m>`, that module's own. One\n\
         // `namespace` block per module, added by `seiva module new`; generated\n\
         // blocks are edited by their module owners only.\n\
         {}",
        db_datasource_block(PROJECT_DATABASE_ENV)
    )
}

/// The `seed/record.csv` reference-data fixture (ADR 0022). First column `id` is
/// the stable textual key hashed to a deterministic entity id, so the seed is
/// idempotent across reboots. Edit the columns to match the real wire shape.
fn seed_csv() -> String {
    "# Reference data for the `record` resource — loaded on every boot (idempotent).\n\
     # `id` is a stable textual key; same key => same row (upsert, no duplicates).\n\
     id,title\n\
     welcome,Welcome record\n"
        .to_owned()
}

/// The `demo/record.csv` demonstration fixture (ADR 0022). Loaded only in dev,
/// through the facade, so each row exercises the domain invariants.
fn demo_csv() -> String {
    "# Demonstration data — loaded ONLY in dev (APP_ENV=development), via the facade.\n\
     id,title\n\
     demo_first,First demo record\n\
     demo_second,Second demo record\n"
        .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The lite shape (ADR 0058) is the layered shape's own sources in one crate:
    /// every cross-layer crate path became a `crate::` path, the seed/demo paths
    /// moved one level, and `module.toml` records the shape.
    #[test]
    fn a_lite_module_is_the_layered_sources_in_one_crate() {
        let files = lite_module_files("notes", false).unwrap();
        let paths: Vec<&str> = files.iter().map(|f| f.path.as_str()).collect();
        for expected in [
            "modules/notes/module.toml",
            "modules/notes/Cargo.toml",
            "modules/notes/src/lib.rs",
            "modules/notes/src/facade.rs",
            "modules/notes/src/domain.rs",
            "modules/notes/src/application.rs",
            "modules/notes/src/infrastructure.rs",
            "modules/notes/src/interface.rs",
            "modules/notes/seed/record.csv",
            "modules/notes/demo/record.csv",
        ] {
            assert!(paths.contains(&expected), "missing {expected}: {paths:?}");
        }
        assert!(
            !paths.iter().any(|p| p.contains("/facade/")
                || p.ends_with("/lib.rs") && *p != "modules/notes/src/lib.rs"),
            "no layer crate may be generated: {paths:?}"
        );
        let get = |path: &str| {
            files
                .iter()
                .find(|f| f.path == path)
                .map(|f| f.contents.as_str())
                .unwrap()
        };
        for file in &files {
            for layer in LITE_LAYERS {
                assert!(
                    !file.contents.contains(&format!("notes_{layer}")),
                    "{} still names the layer crate `notes_{layer}`",
                    file.path
                );
            }
        }
        assert!(get("modules/notes/src/application.rs").contains("use crate::domain::"));
        assert!(get("modules/notes/src/infrastructure.rs")
            .contains("include_str!(\"../seed/record.csv\")"));
        assert!(
            get("modules/notes/src/interface.rs").contains("include_str!(\"../demo/record.csv\")")
        );
        assert_eq!(
            module_shape(get("modules/notes/module.toml")),
            ModuleShape::Lite
        );

        let cargo = get("modules/notes/Cargo.toml");
        assert!(cargo.contains("name = \"notes\""));
        assert!(
            !cargo.contains("notes-"),
            "the crate depends on none of its own layers:\n{cargo}"
        );
        // Each dependency once, even though several layers declared it.
        // `seiva-core` comes back as a dev-dependency, for its `testing` feature.
        let (deps, dev) = cargo.split_once("[dev-dependencies]").unwrap();
        assert_eq!(deps.matches("\nseiva-core = ").count(), 1, "{cargo}");
        assert_eq!(dev.matches("\nseiva-core = ").count(), 1, "{cargo}");
        assert!(cargo.contains("[dev-dependencies]\ntokio"));
    }

    /// `--shape lite --data dorm`: the layered shape's typed DORM adapter, in the
    /// lite crate's `src/infrastructure.rs` behind the lite crate's own `dorm`
    /// feature. Without `--data dorm` the lite crate has no feature and no ORM.
    #[test]
    fn a_lite_module_paves_the_dorm_adapter_behind_its_own_feature() {
        let get = |files: &[GeneratedFile], path: &str| {
            files
                .iter()
                .find(|f| f.path == path)
                .map(|f| f.contents.clone())
                .unwrap()
        };
        let files = lite_module_files_with_dorm_adapter("tags", false).unwrap();
        let infra = get(&files, "modules/tags/src/infrastructure.rs");
        let adapter = &infra[infra
            .find("#[cfg(feature = \"dorm\")]")
            .expect("the gated adapter")..];
        assert!(adapter.contains("pub mod dorm_adapter"));
        assert!(adapter.contains("use crate::domain::{Record, RecordRepository, RepositoryError};"));
        assert!(
            !infra.contains("tags_domain"),
            "no layer-crate path in a lite file"
        );

        let cargo = get(&files, "modules/tags/Cargo.toml");
        assert!(
            cargo.contains("dorm-core = { version = \"0.6\", optional = true }"),
            "{cargo}"
        );
        assert!(
            cargo.contains("dorm-derive = { version = \"0.3\", optional = true }"),
            "{cargo}"
        );
        assert!(
            cargo.contains("[features]\ndorm = [\"dep:dorm-core\", \"dep:dorm-derive\"]"),
            "{cargo}"
        );
        // The optional deps sit in `[dependencies]`, not after `[features]`.
        assert!(cargo.find("dorm-core").unwrap() < cargo.find("[dev-dependencies]").unwrap());

        let plain = get(
            &lite_module_files("tags", false).unwrap(),
            "modules/tags/Cargo.toml",
        );
        assert!(
            !plain.contains("dorm") && !plain.contains("[features]"),
            "{plain}"
        );
    }

    #[test]
    fn a_module_without_a_shape_key_is_layered() {
        assert_eq!(
            module_shape("[module]\nname = \"notes\"\n"),
            ModuleShape::Layered
        );
        assert_eq!(module_shape("shape = \"lite\""), ModuleShape::Lite);
        assert_eq!(module_shape("shape = \"layered\""), ModuleShape::Layered);
        assert!(ModuleShape::parse("thin").is_err());
    }

    /// The composition root names a lite module's one crate: one path dependency,
    /// `notes::interface::…` / `notes::infrastructure::…` in `main.rs`, and the
    /// workspace lists `modules/notes`, not five layer paths.
    #[test]
    fn a_lite_module_is_wired_through_its_one_crate() {
        let files = project_files("shop", ProjectKind::Api).unwrap();
        let get = |path: &str| {
            files
                .iter()
                .find(|f| f.path == path)
                .map(|f| f.contents.clone())
                .unwrap()
        };
        let workspace =
            add_module_to_workspace(&get("Cargo.toml"), "notes", ModuleShape::Lite).unwrap();
        assert!(workspace.contains("\"modules/notes\","));
        assert!(!workspace.contains("modules/notes/facade"));
        assert!(add_module_to_workspace(&workspace, "notes", ModuleShape::Lite).is_err());

        let app = add_shaped_module_to_app_manifest(
            &get("apps/shop-api/Cargo.toml"),
            "notes",
            ModuleShape::Lite,
        )
        .unwrap();
        assert!(
            app.contains("notes = { path = \"../../modules/notes\" }"),
            "{app}"
        );
        assert!(
            !app.contains("notes-interface") && !app.contains("notes-infrastructure"),
            "{app}"
        );

        let main = wire_shaped_module_in_main(
            &get("apps/shop-api/src/main.rs"),
            "notes",
            ModuleShape::Lite,
        )
        .unwrap();
        assert!(main.contains("notes::interface::notes_router("), "{main}");
        assert!(main.contains("notes::infrastructure::InMemoryRecordRepository::new()"));
        assert!(!main.contains("notes_interface::") && !main.contains("notes_infrastructure::"));
        assert!(wire_shaped_module_in_main(&main, "notes", ModuleShape::Lite).is_err());

        // The layered spelling is untouched by the shaped entry points.
        assert_eq!(
            wire_shaped_module_in_main(
                &get("apps/shop-api/src/main.rs"),
                "notes",
                ModuleShape::Layered
            ),
            wire_module_in_main(&get("apps/shop-api/src/main.rs"), "notes")
        );
    }

    #[test]
    fn a_lite_service_links_the_one_crate() {
        let files =
            service_files_for_shape("notes", 8081, DataLayer::Sqlx, ModuleShape::Lite).unwrap();
        let get = |suffix: &str| {
            files
                .iter()
                .find(|f| f.path.ends_with(suffix))
                .map(|f| f.contents.as_str())
                .unwrap()
        };
        let cargo = get("notes-service/Cargo.toml");
        assert!(
            cargo.contains("notes = { path = \"../../modules/notes\" }"),
            "{cargo}"
        );
        assert!(!cargo.contains("notes-interface"), "{cargo}");
        let main = get("notes-service/src/main.rs");
        assert!(main.contains("notes::interface::notes_router("));
        assert!(!main.contains("notes_interface"));
    }

    #[test]
    fn name_validation() {
        assert!(validate_name("notes").is_ok());
        assert!(validate_name("order_items").is_ok());
        assert!(validate_name("Notes").is_err());
        assert!(validate_name("1notes").is_err());
        assert!(validate_name("notes_").is_err());
        assert!(validate_name("order__items").is_err());
        assert!(validate_name("order-items").is_err());
    }

    #[test]
    fn project_files_cover_the_skeleton() {
        let files = project_files("shop", ProjectKind::Api).unwrap();
        let paths: Vec<&str> = files.iter().map(|f| f.path.as_str()).collect();
        assert!(paths.contains(&"seiva.toml"));
        assert!(paths.contains(&"Cargo.toml"));
        assert!(paths.contains(&"schema/shop.schema"));
        assert!(paths.contains(&"apps/shop-api/Cargo.toml"));
        assert!(paths.contains(&"shared/kernel/src/lib.rs"));
        // Cloud-native packaging is part of the skeleton.
        assert!(paths.contains(&"Delonixfile"));
        assert!(paths.contains(&"compose.yaml"));
        assert!(paths.contains(&".dockerignore"));
    }

    /// Every generated HTTP `main` (api, gateway, split service) takes its
    /// transport security and its authenticator from `ServerConfig`. Hard-coded
    /// defaults silently ignored SEIVA_CORS_ALLOWED_ORIGINS, the rate-limit and
    /// docs switches, and SEIVA_OIDC_*: OIDC configured, yet nobody authenticated.
    #[test]
    fn generated_http_mains_honour_the_security_and_oidc_config() {
        let main_of = |files: Vec<GeneratedFile>| {
            files
                .into_iter()
                .find(|f| f.path.ends_with("src/main.rs"))
                .expect("a main.rs")
                .contents
        };
        let mains = [
            (
                "api",
                main_of(project_files("shop", ProjectKind::Api).unwrap()),
            ),
            (
                "gateway",
                main_of(project_files("edge", ProjectKind::Gateway).unwrap()),
            ),
            ("service", main_of(service_files("orders").unwrap())),
        ];
        for (kind, main) in mains {
            assert!(
                main.contains("let security = config.security.clone();"),
                "{kind}: security must come from the config"
            );
            assert!(
                main.contains("auth_from_config(&config)"),
                "{kind}: auth must come from the OIDC config"
            );
            assert!(
                !main.contains("HttpSecurity::default()") && !main.contains("AuthConfig::none()"),
                "{kind}: no hard-coded security or auth"
            );
            assert!(
                main.contains("return ExitCode::FAILURE"),
                "{kind}: a bad JWKS file must fail the boot"
            );
        }
    }

    /// The generated project is cloud-native-ready: the composition root is a
    /// real server (not a stub), and the image recipe is a distroless,
    /// multi-stage, non-root build. This is the fitness function for Part D.
    #[test]
    fn project_is_cloud_native_ready() {
        let files = project_files("shop", ProjectKind::Api).unwrap();
        let get = |path: &str| {
            files
                .iter()
                .find(|f| f.path == path)
                .unwrap_or_else(|| panic!("missing {path}"))
                .contents
                .as_str()
        };

        // The app is a real Seiva server, not the old println! stub.
        let main = get("apps/shop-api/src/main.rs");
        assert!(main.contains("serve_router"), "app must run the serve loop");
        // RT-4: the generated loop drains for the configured delay on SIGTERM
        // (readiness 503 first, listener closed after), not the zero-drain one.
        assert!(
            main.contains("serve_router_with_drain(") && main.contains("config.shutdown_drain"),
            "the composition root must serve with the configured shutdown drain"
        );
        assert!(
            main.contains("observability::init"),
            "app must log structured"
        );
        assert!(main.contains("Health::starting"), "app must expose health");
        // The old hello-world stub is gone: this is a real serve loop, not a
        // greeting. (`println!` legitimately appears now, in the SEIVA_EMIT path
        // that prints the OpenAPI document.)
        assert!(!main.contains("Hello"), "the hello-world stub must be gone");
        assert!(
            main.contains("serve_router") && main.contains("router_with_modules"),
            "the composition root runs the real serve loop"
        );

        // The composition root merges modules BEFORE the framework layers wrap
        // them, via `router_with_modules` — so authn/security/rate-limit apply to
        // module routes. The `router(health).merge(..)` shape (merge AFTER
        // layering, leaving module routes uncovered) must not appear, not even in
        // a comment that a developer would copy.
        assert!(
            main.contains("router_with_modules(health.clone(), &security, auth, modules)"),
            "app must compose through router_with_modules"
        );
        assert!(
            !main.contains("router(health).merge("),
            "the merge-after-layering shape must be gone"
        );

        // The Delonixfile is distroless, multi-stage and non-root.
        let dockerfile = get("Delonixfile");
        assert!(dockerfile.contains("AS builder"), "multi-stage");
        assert!(
            dockerfile.contains("distroless"),
            "final image must be distroless"
        );
        // Built on a newer Debian than it runs on, the binary asks for a glibc the
        // runtime lacks and the container never starts.
        assert!(
            dockerfile.contains("FROM rust:1-slim-bookworm AS builder")
                && dockerfile.contains("cc-debian12:nonroot AS runtime"),
            "builder and runtime must be the same Debian (12, bookworm)"
        );
        assert!(dockerfile.contains("USER nonroot"), "must not run as root");
        assert!(dockerfile.contains("cargo build --release --bin shop-api"));

        // Compose builds from the Delonixfile and maps the port.
        let compose = get("compose.yaml");
        assert!(compose.contains("dockerfile: Delonixfile"));
        assert!(compose.contains("8080:8080"));
    }

    /// The framework workspace root, resolved from this crate's manifest dir
    /// (`<root>/crates/seiva`). The fitness build points the generated
    /// project's `[patch.crates-io]` here.
    fn framework_root() -> std::path::PathBuf {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(std::path::Path::parent)
            .expect("manifest dir is <root>/crates/seiva")
            .to_path_buf()
    }

    /// Writes `files` (paths relative to `root`), creating parent directories.
    fn write_all(root: &std::path::Path, files: &[GeneratedFile]) {
        for file in files {
            let full = root.join(&file.path);
            if let Some(parent) = full.parent() {
                std::fs::create_dir_all(parent).expect("create parent dir");
            }
            std::fs::write(&full, &file.contents).expect("write generated file");
        }
    }

    /// The fitness function for the standalone-compile blocker: generate a
    /// project AND a module, redirect the framework crates to this checkout with
    /// the same `[patch.crates-io]` the CLI emits, and actually run `cargo build`.
    ///
    /// This COMPILES the generated code — it is not a string assertion on the
    /// manifests — so it catches drift between the templates and the real
    /// framework API (a renamed `router_with_modules`, a changed controller
    /// macro, a moved `seiva-core` item) that a manifest-text check cannot. It
    /// exercises both the app composition root and all five module layers.
    ///
    /// A persistent `CARGO_TARGET_DIR` keeps reruns fast; the project tree itself
    /// is a fresh temp dir removed on the way in and out.
    #[test]
    fn generated_project_compiles_standalone() {
        compile_generated_project(ModuleShape::Layered);
    }

    /// The same proof for the lite shape (ADR 0058): one crate whose layers are
    /// modules, wired through `notes::interface::…`, builds standalone with its
    /// unit test — so a `crate::` rewrite that misses a path, a seed path one level
    /// off or a dependency the union dropped fails here, not in a user's project.
    #[test]
    fn generated_lite_project_compiles_standalone() {
        compile_generated_project(ModuleShape::Lite);
    }

    fn compile_generated_project(shape: ModuleShape) {
        let root = framework_root();
        let work = std::env::temp_dir().join(format!(
            "seiva-scaffold-fitness-{}-{}",
            shape.as_str(),
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&work);
        std::fs::create_dir_all(&work).expect("create work dir");

        // Project skeleton, then a module, then the workspace registration edit
        // the CLI performs so the module crates are built too.
        let mut project = project_files("demo", ProjectKind::Api).expect("project files");
        let mut modules = match shape {
            ModuleShape::Layered => module_files("notes", false),
            ModuleShape::Lite => lite_module_files("notes", false),
        }
        .expect("module files");
        // `seiva generate operation notes archive` on top, so the operation the
        // generator inserts — facade method, stub use case, controller
        // delegation, its unit test — is compiled in this shape too, not only
        // asserted as text.
        {
            let paths = operation_paths_for_shape("notes", shape);
            let text = |path: &str| {
                modules
                    .iter()
                    .find(|f| f.path == path)
                    .map(|f| f.contents.clone())
                    .unwrap_or_else(|| panic!("missing {path}"))
            };
            let files = OperationFiles {
                facade: text(&paths[0]),
                application: text(&paths[1]),
                interface: text(&paths[2]),
            };
            let out = add_operation_for_shape("notes", "archive", &files, shape)
                .expect("add the operation");
            for (path, contents) in paths
                .iter()
                .zip([out.facade, out.application, out.interface])
            {
                modules
                    .iter_mut()
                    .find(|f| &f.path == path)
                    .expect("layer file")
                    .contents = contents;
            }
        }
        let cargo = project
            .iter()
            .find(|f| f.path == "Cargo.toml")
            .expect("workspace manifest")
            .contents
            .clone();
        let registered = add_module_to_workspace(&cargo, "notes", shape).expect("register module");
        // The interim patch redirecting `= "0.3"` to this checkout — exactly what
        // `seiva project new` appends.
        let with_patch = format!(
            "{registered}{}",
            workspace_patch_section(&root.to_string_lossy())
        );
        project
            .iter_mut()
            .find(|f| f.path == "Cargo.toml")
            .expect("workspace manifest")
            .contents = with_patch;

        // Wire the module into the composition root exactly as `seiva module new`
        // does — the app manifest deps and the main.rs seed+merge block — so the
        // boot-time seed/demo path (ADR 0022) is actually compiled, not just the
        // module crates in isolation.
        {
            let app_cargo = project
                .iter_mut()
                .find(|f| f.path == "apps/demo-api/Cargo.toml")
                .expect("app manifest");
            app_cargo.contents =
                add_shaped_module_to_app_manifest(&app_cargo.contents, "notes", shape)
                    .expect("app dep wire");
        }
        {
            let app_main = project
                .iter_mut()
                .find(|f| f.path == "apps/demo-api/src/main.rs")
                .expect("app main");
            app_main.contents =
                wire_shaped_module_in_main(&app_main.contents, "notes", shape).expect("main wire");
        }

        write_all(&work, &project);
        write_all(&work, &modules);

        let cargo_bin = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_owned());
        let target_dir = std::env::temp_dir().join("seiva-scaffold-fitness-target");
        // `--tests` compiles the module's unit test too (which asserts the use case
        // commits one transaction and emits the event via the `seiva-core`
        // doubles), so the test's dev-dependencies and the transaction/event shape
        // are verified to compile, not just the production code.
        let cargo = |args: &[&str]| {
            std::process::Command::new(&cargo_bin)
                .args(args)
                .current_dir(&work)
                .env("CARGO_TARGET_DIR", &target_dir)
                .status()
                .expect("run cargo on the generated project")
        };
        // The module alone first: in the project cargo unifies features, so the
        // composition root lends a module the ones its manifest forgot (ADR 0061).
        let alone = cargo(match shape {
            ModuleShape::Layered => &["check", "-p", "notes-interface"],
            ModuleShape::Lite => &["check", "-p", "notes"],
        });
        let status = cargo(&["build", "--tests"]);

        let _ = std::fs::remove_dir_all(&work);
        assert!(alone.success(), "the module must compile on its own");
        assert!(
            status.success(),
            "the generated project must compile standalone (rc {:?})",
            status.code()
        );
    }

    /// Fitness (ADR 0024): each non-api project kind (`worker`, `gateway`, `event`)
    /// compiles standalone against this checkout — so a renamed worker-host item, a
    /// changed `run_worker`/`drain_in_process` signature or a wrong per-kind
    /// dependency is caught, not just the `api` shape. Bare (no modules), since
    /// those kinds do not host business modules.
    #[test]
    fn generated_project_compiles_for_each_kind() {
        let root = framework_root();
        let cargo_bin = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_owned());
        let target_dir = std::env::temp_dir().join("seiva-scaffold-fitness-target");
        for (kind, name) in [
            (ProjectKind::Worker, "wrk"),
            (ProjectKind::Gateway, "gw"),
            (ProjectKind::Event, "evt"),
        ] {
            let work =
                std::env::temp_dir().join(format!("seiva-kind-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&work);
            std::fs::create_dir_all(&work).expect("create work dir");

            let mut project = project_files(name, kind).expect("project files");
            let cargo = project
                .iter()
                .find(|f| f.path == "Cargo.toml")
                .expect("workspace manifest")
                .contents
                .clone();
            let with_patch = format!(
                "{cargo}{}",
                workspace_patch_section(&root.to_string_lossy())
            );
            project
                .iter_mut()
                .find(|f| f.path == "Cargo.toml")
                .expect("workspace manifest")
                .contents = with_patch;
            write_all(&work, &project);

            let status = std::process::Command::new(&cargo_bin)
                .arg("build")
                .current_dir(&work)
                .env("CARGO_TARGET_DIR", &target_dir)
                .status()
                .expect("run cargo build on the generated project");
            let _ = std::fs::remove_dir_all(&work);
            assert!(
                status.success(),
                "the generated `{}` project must compile standalone (rc {:?})",
                kind.as_str(),
                status.code()
            );
        }
    }

    /// Looks up a generated file's contents by its exact path.
    fn contents<'a>(files: &'a [GeneratedFile], path: &str) -> &'a str {
        files
            .iter()
            .find(|f| f.path == path)
            .unwrap_or_else(|| panic!("missing generated file `{path}`"))
            .contents
            .as_str()
    }

    /// A cheap, context-free well-formedness check: the three bracket kinds each
    /// balance in count. `seiva` cannot depend on `syn` (that lives in
    /// the proc-macro crate, not a normal dependency of this crate), so the
    /// generated code is NOT parsed; this catches a truncated or unbalanced
    /// template without a parser. Angle brackets are intentionally not counted
    /// (they appear in generics and comparisons, not as delimiters here).
    fn brackets_balance(src: &str) -> bool {
        src.matches('{').count() == src.matches('}').count()
            && src.matches('(').count() == src.matches(')').count()
            && src.matches('[').count() == src.matches(']').count()
    }

    #[test]
    fn module_files_emit_manifest_and_five_layer_crates() {
        let files = module_files("notes", false).unwrap();
        // One module.toml, a Cargo.toml + src/lib.rs per layer (10), plus the
        // seed/ and demo/ CSV fixtures (ADR 0022) = 13.
        assert_eq!(
            files.len(),
            13,
            "expected 1 manifest + 5 crates * 2 files + seed/demo CSV"
        );
        assert!(files
            .iter()
            .any(|f| f.path == "modules/notes/seed/record.csv"));
        assert!(files
            .iter()
            .any(|f| f.path == "modules/notes/demo/record.csv"));
        for layer in [
            "facade",
            "domain",
            "application",
            "infrastructure",
            "interface",
        ] {
            assert!(
                files
                    .iter()
                    .any(|f| f.path == format!("modules/notes/{layer}/src/lib.rs")),
                "missing {layer}/src/lib.rs"
            );
            assert!(
                files
                    .iter()
                    .any(|f| f.path == format!("modules/notes/{layer}/Cargo.toml")),
                "missing {layer}/Cargo.toml"
            );
        }
        assert!(files.iter().any(|f| f.path == "modules/notes/module.toml"));
    }

    /// Fitness: the generated `interface` layer must NOT declare a production
    /// dependency on the module's `infrastructure` crate — the layering rule
    /// (`interface -> infrastructure` forbidden) that `seiva lint` enforces. The
    /// controller is generic over the ports, so `interface` names only
    /// `application`; the composition root injects the concrete adapters.
    #[test]
    fn generated_interface_does_not_depend_on_infrastructure() {
        let files = module_files("notes", false).unwrap();
        let cargo = contents(&files, "modules/notes/interface/Cargo.toml");
        let deps = cargo
            .split("[dev-dependencies]")
            .next()
            .expect("the [dependencies] section precedes any dev-dependencies");
        assert!(
            !deps.contains("notes-infrastructure"),
            "generated interface must not depend on infrastructure in production:\n{deps}"
        );
        assert!(
            deps.contains("notes-application"),
            "generated interface depends on application (allowed):\n{deps}"
        );
    }

    #[test]
    fn every_generated_lib_has_balanced_brackets() {
        let files = module_files("order_items", false).unwrap();
        for layer in [
            "facade",
            "domain",
            "application",
            "infrastructure",
            "interface",
        ] {
            let path = format!("modules/order_items/{layer}/src/lib.rs");
            assert!(
                brackets_balance(contents(&files, &path)),
                "unbalanced brackets in {path}"
            );
        }
    }

    #[test]
    fn generated_facade_is_framework_wired() {
        let files = module_files("notes", false).unwrap();
        let facade = contents(&files, "modules/notes/facade/src/lib.rs");
        // The macro is imported and applied with an explicit version.
        assert!(facade.contains("use seiva_core::{facade, WireId, WireSchema};"));
        // F1 (ADR 0003, fully closed): `Validate`/`ValidationError` AND the RFC 9457
        // `Problem` the error maps to are transport-neutral contract types from
        // `seiva-core`. The facade names NO transport crate at all.
        assert!(facade.contains("use seiva_core::wire::{Problem, Validate, ValidationError};"));
        assert!(
            !facade.contains("seiva::http") && !facade.contains("seiva-http"),
            "the facade must not name the HTTP transport (F1):\n{facade}"
        );
        assert!(facade.contains("#[facade(version = \"v1\")]"));
        // At least one method carries a `#[requires(..)]`, keyed to the module.
        assert!(facade.contains("#[requires(\"notes.create\")]"));
        // The trait is named after the module in PascalCase.
        assert!(facade.contains("pub trait Notes {"));
        assert!(facade.contains(
            "async fn create(&self, cmd: CreateRecord) -> Result<RecordDto, RecordError>;"
        ));
        // A2 slice 2: the facade also exposes a guarded `list` returning a named
        // `RecordList` DTO, auto-routed by the controller as GET /v1/{resource}.
        assert!(facade.contains("#[requires(\"notes.read\")]"));
        assert!(
            facade.contains("async fn list(&self) -> Result<RecordList, RecordError>;"),
            "the facade must expose a `list` method:\n{facade}"
        );
        assert!(facade.contains("pub struct RecordList"));
        // Wire DTOs: serde + Validate on the write DTO, Serialize on the response,
        // WireSchema so the OpenAPI document carries the real fields, error →
        // Problem mapping. This is the controller-test shape.
        assert!(facade.contains("#[derive(Debug, Clone, Deserialize, Serialize, WireSchema)]"));
        assert!(facade.contains("impl Validate for CreateRecord"));
        assert!(facade.contains("impl From<RecordError> for Problem"));
        // The error is TYPED: one variant per failure, each with its own status,
        // so an infrastructure failure is a detail-free 500, never a 422 that
        // carries the internal message.
        assert!(facade.contains("pub enum RecordError {"), "{facade}");
        assert!(facade.contains("RecordError::Invalid(_) => Problem::unprocessable_entity(detail)"));
        assert!(facade.contains("RecordError::Internal => Problem::internal(detail)"));
    }

    /// F6: the generated route doc uses the SAME pluralisation as the runtime
    /// route (`seiva::contract::resource_segment`), not a second naive rule — so
    /// `Category` → `categories`, never `categorys`.
    #[test]
    fn generated_facade_route_uses_the_shared_pluralisation() {
        assert_eq!(resource_of("Category"), "categories");
        assert_eq!(resource_of("Inventory"), "inventories");
        let files = module_files("category", false).unwrap();
        let facade = contents(&files, "modules/category/facade/src/lib.rs");
        assert!(
            facade.contains("POST /v1/categories"),
            "route doc must match the real pluralised route:\n{facade}"
        );
        assert!(
            !facade.contains("categorys"),
            "the naive plural must be gone"
        );
    }

    #[test]
    fn generated_application_implements_the_facade_over_ports() {
        let files = module_files("notes", false).unwrap();
        let app = contents(&files, "modules/notes/application/src/lib.rs");
        assert!(app.contains(
            "use seiva_core::ports::{BoxError, EventPublisher, IdGenerator, PortResult, Scope, UnitOfWork};"
        ));
        // F4 (ADR 0003, Evans): the repository PORT is DEFINED in the domain, and the
        // application RE-EXPORTS it (so `interface` imports it from `application`,
        // never naming `domain`). The application does not define the trait itself.
        let domain = contents(&files, "modules/notes/domain/src/lib.rs");
        assert!(
            domain.contains("pub trait RecordRepository {"),
            "the repository port lives in the domain (F4):\n{domain}"
        );
        assert!(domain.contains("pub struct RepositoryError(pub String);"));
        assert!(
            app.contains("pub use notes_domain::{RecordRepository, RepositoryError};"),
            "application re-exports the domain repository port:\n{app}"
        );
        assert!(
            !app.contains("pub trait RecordRepository"),
            "the application must NOT define the repository port (it is the domain's):\n{app}"
        );
        assert!(app.contains("impl<R, G, U, E> Notes for RecordService<R, G, U, E>"));
        // F2 (ADR 0021): the write use case is ONE transaction and publishes a
        // domain event INSIDE it — the save and the publish both run within
        // `UnitOfWork::transaction`. The generated seed must teach the correct shape.
        assert!(
            app.contains("            .transaction(Scope::Global, || async {"),
            "the use case must open a UnitOfWork transaction:\n{app}"
        );
        // ADR 0029: the single-tenant default carries the reviewed marker on the
        // line above, or `seiva lint` refuses the generated module.
        assert!(
            app.contains(
                "            // seiva:allow-global — single-tenant scaffold default (see above)\n            .transaction(Scope::Global,"
            ),
            "the scaffold's Scope::Global must carry the seiva:allow-global marker:\n{app}"
        );
        assert!(
            app.contains("self.events.publish(\"notes.record.created\""),
            "the use case must publish a domain event inside the transaction:\n{app}"
        );
        // The test asserts commit + emit via the seiva-core doubles.
        assert!(app.contains("TxOutcome::Committed") && app.contains(".topics()"));
        // The application layer is transport-free: no HTTP, axum or framework
        // runtime item leaks into it (ADR 0003).
        assert!(
            !app.contains("seiva::http"),
            "application must be transport-free"
        );
        assert!(!app.contains("axum"), "application must be transport-free");
        // The umbrella framework crate is named `seiva`; a path into it reads
        // `seiva::` — distinct from the allowed `seiva_core::ports`/`seiva_core::testing`
        // sibling crates (which never produce the `seiva::` substring).
        assert!(
            !app.contains("seiva::"),
            "application must not name a framework-runtime item"
        );
    }

    #[test]
    fn generated_infrastructure_is_in_memory_and_dorm_free() {
        let files = module_files("notes", false).unwrap();
        let infra = contents(&files, "modules/notes/infrastructure/src/lib.rs");
        assert!(infra.contains("pub struct InMemoryRecordRepository"));
        assert!(infra.contains("impl RecordRepository for InMemoryRecordRepository"));
        assert!(infra.contains("PortResult"));
        // DORM is mentioned only as the future feature-gated option, in a comment.
        assert!(
            infra.contains("`dorm`") && infra.contains("feature"),
            "the DORM-via-feature note must be present"
        );
        // The default module ships NO typed DORM adapter and NO ORM deps.
        assert!(
            !infra.contains("pub mod dorm_adapter"),
            "the default (in-memory) module must not emit the DORM adapter"
        );
        let cargo = contents(&files, "modules/notes/infrastructure/Cargo.toml");
        assert!(
            !cargo.contains("dorm-core") && !cargo.contains("[features]"),
            "the default manifest must pull in no ORM and declare no dorm feature"
        );
    }

    // B1 slice 1 (ADR roadmap): `--data dorm` paves a typed DORM-backed repository
    // behind the module's `dorm` feature, modelled on the compile-proven dorm-e2e,
    // WITHOUT disturbing the in-memory default the composition root wires.
    #[test]
    fn data_dorm_module_appends_a_feature_gated_typed_dorm_adapter() {
        let files = module_files_with_dorm_adapter("notes", false).unwrap();
        let infra = contents(&files, "modules/notes/infrastructure/src/lib.rs");

        // The in-memory adapter is still there (non-breaking: main.rs wiring unchanged).
        assert!(infra.contains("pub struct InMemoryRecordRepository"));
        // The typed DORM adapter is appended, behind the `dorm` feature.
        assert!(infra.contains("#[cfg(feature = \"dorm\")]"));
        assert!(infra.contains("pub mod dorm_adapter"));
        // It is TYPED — the DORM model derive and the QuerySet, not hand-written SQL.
        assert!(infra.contains("#[derive(dorm_derive::Model"));
        assert!(infra.contains("RecordRow::objects()"));
        assert!(infra.contains(".create(NewRecordRow"));
        assert!(infra.contains("impl RecordRepository for DormRecordRepository"));
        assert!(
            !infra.contains("db::sql") && !infra.contains("db::execute"),
            "the paved adapter must be typed, never raw SQL"
        );

        // The manifest pulls the ORM in ONLY through the `dorm` feature (optional deps).
        let cargo = contents(&files, "modules/notes/infrastructure/Cargo.toml");
        assert!(cargo.contains("[features]"));
        assert!(cargo.contains("dorm = [\"dep:dorm-core\", \"dep:dorm-derive\"]"));
        assert!(cargo.contains("dorm-core = { version = \"0.6\", optional = true }"));
        assert!(cargo.contains("dorm-derive = { version = \"0.3\", optional = true }"));

        // A2 slice 2: the DORM adapter also implements the new `list` port method
        // (via the typed `all()` terminal), so `--features dorm` still compiles.
        assert!(infra.contains("async fn list(&self) -> Result<Vec<Record>, RepositoryError>"));
        assert!(
            infra.contains("RecordRow::objects()\n                .all()\n                .all()")
        );
    }

    // A2 slice 2: the generated `list` read method runs through every layer — the
    // facade trait, the domain port, the application service and the in-memory
    // adapter — so a scaffolded module exposes a collection GET, not only `create`.
    #[test]
    fn generated_list_method_spans_the_whole_vertical() {
        let files = module_files("notes", false).unwrap();

        let domain = contents(&files, "modules/notes/domain/src/lib.rs");
        assert!(
            domain.contains(
                "fn list(&self) -> impl Future<Output = Result<Vec<Record>, RepositoryError>> + Send;"
            ),
            "the repository port must declare `list`:\n{domain}"
        );

        let app = contents(&files, "modules/notes/application/src/lib.rs");
        assert!(app.contains("async fn list(&self) -> Result<RecordList, RecordError>"));
        // Errors are mapped by type (domain rule → Invalid, else → logged Internal);
        // the old `RecordError(err.to_string())` leaked infrastructure text.
        assert!(
            app.contains("fn to_record_error(err: BoxError) -> RecordError"),
            "{app}"
        );
        assert!(
            !app.contains("err.to_string()"),
            "an internal message must not reach the contract:\n{app}"
        );
        assert!(
            app.contains(".repository")
                && app.contains(".list()")
                && app.contains("items: records"),
            "the service must read through the repository `list` and map to RecordList:\n{app}"
        );

        let infra = contents(&files, "modules/notes/infrastructure/src/lib.rs");
        assert!(
            infra.contains("async fn list(&self) -> Result<Vec<Record>, RepositoryError> {")
                && infra.contains("Ok(self.saved())"),
            "the in-memory adapter must implement `list`:\n{infra}"
        );
    }

    /// Fitness (ADR 0022): a generated module ships `seed/` + `demo/` CSV, the repo
    /// is idempotent (keyed by id), and both sources register in the seed inventory.
    #[test]
    fn generated_module_has_seed_and_demo() {
        let files = module_files("notes", false).unwrap();

        // The CSV fixtures exist and carry the external-id `id` column.
        let seed = contents(&files, "modules/notes/seed/record.csv");
        let demo = contents(&files, "modules/notes/demo/record.csv");
        assert!(seed.contains("id,title"), "seed CSV has an `id` column");
        assert!(demo.contains("id,title"), "demo CSV has an `id` column");

        // Infrastructure: idempotent upsert repo + embedded seed + registration +
        // the data-layer loader (no events).
        let infra = contents(&files, "modules/notes/infrastructure/src/lib.rs");
        assert!(
            infra.contains("HashMap<u128, Record>") && infra.contains(".insert(record.id"),
            "the repo must be keyed by id for an idempotent upsert:\n{infra}"
        );
        assert!(infra.contains("include_str!(\"../../seed/record.csv\")"));
        assert!(infra.contains("seiva::register_seed!"));
        assert!(infra.contains("pub async fn load_seed("));
        assert!(
            infra.contains("external_u128("),
            "seed derives a deterministic id from the row key"
        );

        // Interface: embedded demo + registration (demo: true) + facade loader.
        let interface = contents(&files, "modules/notes/interface/src/lib.rs");
        assert!(interface.contains("include_str!(\"../../demo/record.csv\")"));
        assert!(interface.contains("demo: true"));
        assert!(
            interface.contains("pub async fn load_demo<R, G, U, E>("),
            "demo loads through the facade (generic over the four ports)"
        );
        assert!(
            interface.contains("controller.create(CreateRecord"),
            "demo goes through the facade create, so invariants run:\n{interface}"
        );
        // Still no infrastructure dependency (the layering rule holds).
        assert!(!interface.contains("notes_infrastructure"));
    }

    /// Regression: two facades that pluralise to the same `(version, resource)`
    /// used to reach `Router::merge` and panic with axum's own
    /// "Overlapping method route" while the modules were being mounted. The
    /// composition root now reports the collision BEFORE the first merge, so the
    /// guard has to sit above the merge anchor — below it, it never runs.
    #[test]
    fn the_composition_root_reports_a_route_collision_before_it_merges() {
        let main = app_main_rs("shop");
        let guard = main
            .find("route_collision_report()")
            .expect("the generated root checks for route collisions");
        let anchor = main
            .find(MODULE_MERGES_ANCHOR)
            .expect("the generated root carries the module-merge anchor");
        assert!(
            guard < anchor,
            "the collision check must run before the merges, not after:\n{main}"
        );
        assert!(
            main[guard..].contains("return ExitCode::FAILURE"),
            "a collision fails the boot instead of only logging:\n{main}"
        );

        // And it stays above the merges once modules are wired in.
        let wired = wire_module_in_main(&main, "account").unwrap();
        let wired = wire_module_in_main(&wired, "accounts").unwrap();
        let guard = wired.find("route_collision_report()").unwrap();
        let first_merge = wired
            .find("modules.merge(")
            .expect("the wired root merges the module routers");
        assert!(
            guard < first_merge,
            "wiring modules must not push the check below the first merge:\n{wired}"
        );
    }

    /// Fitness (ADR 0022): wiring a module into the composition root inserts the
    /// boot-time seed step — seed always, demo gated on dev.
    #[test]
    fn composition_root_wires_seed_on_boot() {
        let main = app_main_rs("shop");
        // A freshly generated project (no modules yet) is warning-clean: the dev
        // gate is NOT present until the first module is wired.
        assert!(!main.contains("let load_demo ="));
        // The one-shot `seiva db seed` exit path is present from the start.
        assert!(main.contains("if std::env::var(\"SEIVA_SEED\").is_ok()"));

        // Wiring the first module inserts the gate exactly once.
        let wired = wire_module_in_main(&main, "notes").unwrap();
        assert!(wired.contains("let load_demo = config.env.is_development()"));
        assert!(
            wired.contains("notes_infrastructure::load_seed(&notes_repo)"),
            "the module's seed loads on boot:\n{wired}"
        );
        assert!(
            wired.contains("if load_demo {") && wired.contains("notes_interface::load_demo("),
            "demo loads only when the dev gate is set"
        );
        // The router merge still happens (and the idempotency guard still matches).
        assert!(wired.contains("notes_interface::notes_router(notes_controller)"));

        // A SECOND module does not re-declare the gate (no shadow/duplicate).
        let wired2 = wire_module_in_main(&wired, "polls").unwrap();
        assert_eq!(
            wired2.matches("let load_demo =").count(),
            1,
            "the dev gate is declared exactly once"
        );
    }

    #[test]
    fn generated_interface_holds_controller_and_transport_generation() {
        let files = module_files("notes", false).unwrap();
        let interface = contents(&files, "modules/notes/interface/src/lib.rs");
        // The controller macro is imported and applied to a GENERIC adapter impl:
        // generic over the repository/id-generator ports, so the interface never
        // names the infrastructure crate (the layering rule).
        assert!(interface.contains("use seiva::controller;"));
        assert!(interface.contains("#[controller]"));
        assert!(interface
            .contains("pub struct NotesController<R, G, U, E>(Arc<RecordService<R, G, U, E>>);"));
        assert!(interface.contains("impl<R, G, U, E> Notes for NotesController<R, G, U, E>"));
        // It depends on application (allowed), NOT infrastructure.
        assert!(interface.contains("use notes_application::{RecordRepository, RecordService};"));
        assert!(!interface.contains("notes_infrastructure"));
        // The four ports are injected via `new(repository, ids, uow, events)`; there
        // is no no-arg `router()` default that would need to name a concrete adapter.
        assert!(
            interface.contains("pub fn new(repository: R, ids: G, uow: U, events: E) -> Self {")
        );
        assert!(!interface.contains("pub fn router()"));
        // OpenAPI generation from the facade descriptor. Proto generation is NOT
        // per-module (it would pull the gRPC generator into every module crate);
        // it is available from the same descriptor via the `seiva proto` CLI.
        assert!(interface.contains("seiva::openapi::openapi_document("));
        assert!(!interface.contains("grpc::"));
        assert!(interface.contains("NotesFacade::DESCRIPTOR"));
        // The generated interface must NOT silence `result_large_err`: `Problem`
        // is small enough (see `seiva::http`) that handlers returning it by value
        // never trip the lint, so scaffolded projects keep the gate intact.
        assert!(!interface.contains("result_large_err"));
        // Without `--admin` the module registers NOTHING: it is private to the
        // console (ADR 0009).
        assert!(!interface.contains("register_admin!"));
        assert!(!interface.contains("AdminResource"));
    }

    #[test]
    fn module_new_admin_scaffolds_a_registration() {
        let files = module_files("notes", true).unwrap();
        let interface = contents(&files, "modules/notes/interface/src/lib.rs");
        // The `--admin` flag emits a registration coupling only to the framework
        // contract — not to the admin UI crate.
        assert!(interface.contains("use seiva::register_admin;"));
        assert!(interface.contains("register_admin!(AdminResource {"));
        assert!(!interface.contains("console_admin"));
        // The resource id matches the module's route segment, the permissions the
        // facade's `#[requires(..)]`.
        assert!(interface.contains("namespace: \"notes\""));
        assert!(interface.contains("resource: \"notes\""));
        assert!(interface.contains("view: \"notes.read\""));
        assert!(interface.contains("create: \"notes.create\""));
        // It still compiles as valid-looking Rust: the controller follows the
        // registration (the block was inserted, not appended past EOF).
        assert!(interface.contains("pub struct NotesController"));
    }

    #[test]
    fn scaffolded_app_has_the_extension_composition_points() {
        let files = project_files("shop", ProjectKind::Api).unwrap();
        let cargo = contents(&files, "apps/shop-api/Cargo.toml");
        let main = contents(&files, "apps/shop-api/src/main.rs");
        assert!(cargo.contains(APP_EXTENSION_DEPS_ANCHOR));
        assert!(main.contains(EXTENSIONS_ANCHOR));
    }

    #[test]
    fn ext_add_is_explicit_and_idempotent() {
        let files = project_files("shop", ProjectKind::Api).unwrap();
        let cargo0 = contents(&files, "apps/shop-api/Cargo.toml");
        let main0 = contents(&files, "apps/shop-api/src/main.rs");
        let ext = CONSOLE_ADMIN_EXTENSION;

        // The freshly scaffolded root must NOT already contain the mount — else
        // the idempotency `contains` check would wrongly treat an example in a
        // comment as "already mounted" and never insert the real statement.
        assert!(
            !main0.contains(ext.mount_stmt),
            "the template must not pre-contain the mount statement"
        );
        assert!(!cargo0.contains("console-admin"));

        // First application turns on the feature and inserts the mount.
        let cargo1 = add_extension_to_app_manifest(cargo0, &ext).unwrap();
        let main1 = mount_extension_in_main(main0, &ext).unwrap();
        assert!(
            cargo1.contains(&format!(
                "seiva = {{ version = \"{FRAMEWORK_VERSION}\", features = [\"console-admin\"] }}"
            )),
            "{cargo1}"
        );
        assert_eq!(
            main1.matches(ext.mount_stmt).count(),
            1,
            "exactly one mount statement after a single application"
        );

        // Second application is a no-op: nothing duplicated.
        let cargo2 = add_extension_to_app_manifest(&cargo1, &ext).unwrap();
        let main2 = mount_extension_in_main(&main1, &ext).unwrap();
        assert_eq!(cargo1, cargo2, "the feature must not be added twice");
        assert_eq!(main1, main2, "the mount must not be inserted twice");
        assert_eq!(main2.matches("seiva::console_admin::mount").count(), 1);
    }

    #[test]
    fn ext_add_on_an_unrecognised_project_is_a_missing_anchor() {
        let ext = CONSOLE_ADMIN_EXTENSION;
        // A hand-written manifest/main with no managed anchors.
        let err = add_extension_to_app_manifest("[dependencies]\naxum = \"0.8\"\n", &ext)
            .expect_err("no `seiva` dependency");
        assert!(matches!(err, ScaffoldError::MissingAnchor { .. }));
        let err = mount_extension_in_main("fn main() {}\n", &ext).expect_err("no mount anchor");
        assert!(matches!(err, ScaffoldError::MissingAnchor { .. }));
    }

    #[test]
    fn extension_manifest_resolves_only_known_extensions() {
        assert_eq!(
            extension_manifest("console-admin"),
            Some(CONSOLE_ADMIN_EXTENSION)
        );
        assert_eq!(
            extension_manifest("seiva-console-admin"),
            Some(CONSOLE_ADMIN_EXTENSION),
            "the name it had before ADR 0061"
        );
        assert!(extension_manifest("not-an-extension").is_none());
    }

    #[test]
    fn module_manifests_depend_on_the_right_framework_crates() {
        let files = module_files("notes", false).unwrap();

        // The framework crates are depended on by crates.io VERSION (so a
        // generated project compiles standalone once they are published); the
        // intra-project layer crates stay `path`.
        let facade = contents(&files, "modules/notes/facade/Cargo.toml");
        assert!(
            !facade.contains("\nseiva = "),
            "the facade depends on the core, not on the framework (ADR 0061)"
        );
        // F1 (ADR 0003): the facade depends on the transport-neutral `seiva-core`
        // (Validate + the RFC 9457 Problem), NOT on the HTTP transport.
        assert!(facade.contains(&format!("seiva-core = \"{FRAMEWORK_VERSION}\"")));
        assert!(
            !facade.contains("seiva-http"),
            "the facade must not depend on the HTTP transport (F1)"
        );
        assert!(facade.contains("serde = { version = \"1\", features = [\"derive\"] }"));

        // The application depends on the ports, never on the transport/framework.
        let app = contents(&files, "modules/notes/application/Cargo.toml");
        assert!(app.contains("notes-domain = { path = \"../domain\" }"));
        assert!(app.contains("notes-facade = { path = \"../facade\" }"));
        assert!(app.contains(&format!("seiva-core = \"{FRAMEWORK_VERSION}\"")));
        // No transport/framework DEPENDENCY entries (the prose may name them).
        assert!(
            !app.contains("seiva-http = {"),
            "application stays transport-free"
        );
        assert!(
            !app.contains("seiva = {"),
            "application stays framework-free"
        );

        let infra = contents(&files, "modules/notes/infrastructure/Cargo.toml");
        assert!(infra.contains("notes-application = { path = \"../application\" }"));
        assert!(infra.contains(&format!("seiva-core = \"{FRAMEWORK_VERSION}\"")));

        // The interface carries the transport crates + `application` (allowed),
        // but NOT `infrastructure` (the layering rule forbids it).
        let interface = contents(&files, "modules/notes/interface/Cargo.toml");
        assert!(interface.contains("notes-facade = { path = \"../facade\" }"));
        assert!(interface.contains("notes-application = { path = \"../application\" }"));
        assert!(
            !interface.contains("notes-infrastructure = {"),
            "interface must not depend on infrastructure (layering rule)"
        );
        assert!(interface.contains(&format!("seiva-core = \"{FRAMEWORK_VERSION}\"")));
        assert!(interface.contains(&format!(
            "seiva = {{ version = \"{FRAMEWORK_VERSION}\", default-features = false, features = [\"http\"] }}"
        )));
        assert!(interface.contains("axum = \"0.8\""));
        assert!(interface.contains("serde_json = \"1\""));
    }

    #[test]
    fn no_generated_file_pulls_in_dorm() {
        let files = module_files("notes", false).unwrap();
        for file in &files {
            assert!(
                !file.contents.contains("seiva-persistence = "),
                "`{}` must not depend on the DORM gateway",
                file.path
            );
        }
    }

    #[test]
    fn pascal_case_conversion_handles_snake_names() {
        assert_eq!(to_pascal_case("notes"), "Notes");
        assert_eq!(to_pascal_case("order_items"), "OrderItems");
        assert_eq!(to_pascal_case("a"), "A");
    }

    #[test]
    fn workspace_registration_inserts_members() {
        let cargo = workspace_cargo_toml("shop-api");
        let out = add_members_to_workspace(&cargo, "notes").unwrap();
        assert!(out.contains("\"modules/notes/facade\","));
        assert!(out.contains("\"modules/notes/interface\","));
        // Idempotence guard: a second insert of the same module is refused.
        assert!(add_members_to_workspace(&out, "notes").is_err());
    }

    #[test]
    fn app_manifest_wiring_inserts_module_deps() {
        let cargo = bin_cargo_toml("shop-api", ProjectKind::Api);
        let out = add_module_to_app_manifest(&cargo, "notes").unwrap();
        assert!(out.contains("notes-interface = { path = \"../../modules/notes/interface\" }"));
        assert!(out
            .contains("notes-infrastructure = { path = \"../../modules/notes/infrastructure\" }"));
        // The deps land before the managed anchor, which survives for the next module.
        assert!(out.contains(APP_MODULE_DEPS_ANCHOR));
        // Idempotence: a second insert of the same module is refused.
        assert!(add_module_to_app_manifest(&out, "notes").is_err());
    }

    #[test]
    fn main_wiring_inserts_router_merge() {
        let main = app_main_rs("shop");
        let out = wire_module_in_main(&main, "order_items").unwrap();
        // The merge uses the module's generated router + controller + in-memory
        // adapters, and the PascalCase controller name.
        assert!(out.contains("order_items_interface::order_items_router("));
        assert!(out.contains("order_items_interface::OrderItemsController::new("));
        assert!(out.contains("order_items_infrastructure::InMemoryRecordRepository::new()"));
        // The anchor remains for the next module, and `modules` is shadowed (merged).
        assert!(out.contains(MODULE_MERGES_ANCHOR));
        assert!(out.contains("let modules = modules.merge("));
        assert!(wire_module_in_main(&out, "order_items").is_err());
    }

    #[test]
    fn a_split_service_listens_on_its_own_port_everywhere() {
        let files = service_files_with_port("catalog", 8083).unwrap();
        let compose = contents(&files, "apps/catalog-service/compose.yaml");
        assert!(compose.contains("- \"8083:8083\""), "{compose}");
        assert!(
            compose.contains("SEIVA_HTTP_ADDR: 0.0.0.0:8083"),
            "{compose}"
        );
        assert!(
            !compose.contains("8080"),
            "no trace of the monolith's port:\n{compose}"
        );
        let delonixfile = contents(&files, "apps/catalog-service/Delonixfile");
        assert!(delonixfile.contains("ENV SEIVA_HTTP_ADDR=0.0.0.0:8083"));
        assert!(delonixfile.contains("EXPOSE 8083"));
        assert!(!delonixfile.contains("8080"));
    }

    #[test]
    fn ports_come_from_the_manifests_with_8080_for_the_monolith() {
        let fresh = seiva_toml_with_data("shop", ProjectKind::Api, DataLayer::Sqlx);
        assert_eq!(project_port(&fresh), DEFAULT_HTTP_PORT);
        assert!(fresh.contains("[server]\n"));
        let custom = fresh.replace("port = 8080", "port = 9000");
        assert_eq!(project_port(&custom), 9000);
        // A manifest from before `[server]` existed, or a nonsense value.
        assert_eq!(project_port("[project]\nname = \"shop\"\n"), 8080);
        assert_eq!(project_port("[server]\nport = 70000\n"), 8080);
        assert_eq!(project_port("[server]\nport = 0\n"), 8080);

        let library = module_toml("catalog");
        assert_eq!(module_port(&library), None);
        let split = set_module_port(&library, Some(8081)).unwrap();
        assert_eq!(module_port(&split), Some(8081));
        assert!(toml::from_str::<toml::Value>(&split).is_ok(), "{split}");
        let moved = set_module_port(&split, Some(8090)).unwrap();
        assert_eq!(module_port(&moved), Some(8090));
        assert_eq!(moved.matches("port =").count(), 1, "{moved}");
        let merged = set_module_port(&moved, None).unwrap();
        assert_eq!(module_port(&merged), None);
        assert_eq!(
            merged, library,
            "merge leaves module.toml as it was before split"
        );
    }

    #[test]
    fn tasks_come_from_the_manifest_sorted_and_strings_only() {
        let fresh = seiva_toml_with_data("shop", ProjectKind::Api, DataLayer::Sqlx);
        let names: Vec<String> = project_tasks(&fresh).into_iter().map(|(n, _)| n).collect();
        assert_eq!(names, ["check-all", "openapi"]);
        let m = "[tasks]\nseed = \"cargo run -- seed\"\nbad = 3\nlint = \"seiva lint\"\n";
        assert_eq!(
            project_tasks(m),
            [
                ("lint".to_owned(), "seiva lint".to_owned()),
                ("seed".to_owned(), "cargo run -- seed".to_owned()),
            ]
        );
        assert!(project_tasks("[project]\nname = \"x\"\n").is_empty());
    }

    #[test]
    fn upgrade_makes_old_manifests_explicit_and_leaves_current_ones_alone() {
        let old =
            "[project]\nname = \"shop\"\nkind = \"api\"\n\n[modules.notes]\nfacade = \"v1\"\n";
        let (new, changes) = upgrade_seiva_toml(old);
        assert_eq!(changes.len(), 2, "{changes:?}");
        assert_eq!(project_data_layer(&new), DataLayer::Dorm);
        assert!(new.contains("layer = \"dorm\""), "{new}");
        assert_eq!(project_port(&new), 8080);
        assert!(toml::from_str::<toml::Value>(&new).is_ok(), "{new}");
        assert_eq!(project_name(&new).as_deref(), Some("shop"));
        // Idempotent, and a current manifest is untouched.
        assert_eq!(upgrade_seiva_toml(&new), (new.clone(), Vec::new()));
        let fresh = seiva_toml_with_data("shop", ProjectKind::Api, DataLayer::Sqlx);
        assert_eq!(upgrade_seiva_toml(&fresh), (fresh.clone(), Vec::new()));
    }

    #[test]
    fn upgrade_rewrites_framework_requirements_only() {
        let cargo = "[dependencies]\nseiva = \"0.1\"\nseiva-core = { version = \"0.1\", default-features = false }\nseiva-cqrs-extra = \"0.1\"\nserde = \"1\"\nseiva-core = { path = \"../x\" }\n";
        let (out, n) = upgrade_framework_requirements(cargo);
        assert_eq!(n, 2, "{out}");
        assert!(
            out.contains(&format!("seiva = \"{FRAMEWORK_VERSION}\"")),
            "{out}"
        );
        assert!(
            out.contains(&format!(
                "seiva-core = {{ version = \"{FRAMEWORK_VERSION}\", default-features = false }}"
            )),
            "{out}"
        );
        assert!(
            out.contains("seiva-cqrs-extra = \"0.1\""),
            "not a framework crate:\n{out}"
        );
        assert!(out.contains("serde = \"1\""));
        assert!(out.contains("seiva-core = { path = \"../x\" }"));
        assert_eq!(upgrade_framework_requirements(&out), (out.clone(), 0));
    }

    #[test]
    fn retargeting_a_service_port_moves_mapping_bind_and_expose() {
        let old = service_files_with_port("catalog", 8080).unwrap();
        let new = service_files_with_port("catalog", 8082).unwrap();
        for name in [
            "apps/catalog-service/compose.yaml",
            "apps/catalog-service/Delonixfile",
        ] {
            let moved = retarget_service_port(contents(&old, name), 8080, 8082);
            assert_eq!(moved, contents(&new, name), "{name}");
        }
    }

    #[test]
    fn the_next_service_port_is_the_first_free_one_above_the_monolith() {
        assert_eq!(next_service_port(8080, &[]), Some(8081));
        assert_eq!(next_service_port(8080, &[8081, 8082]), Some(8083));
        // A gap left by `seiva module merge` is reused.
        assert_eq!(next_service_port(8080, &[8081, 8083]), Some(8082));
        assert_eq!(next_service_port(9000, &[8081]), Some(9001));
        assert_eq!(next_service_port(u16::MAX, &[]), None);
    }

    #[test]
    fn split_scaffolds_a_single_module_service_binary() {
        let files = service_files("catalog").expect("service files");
        let paths: Vec<&str> = files.iter().map(|f| f.path.as_str()).collect();
        assert!(paths.contains(&"apps/catalog-service/Cargo.toml"));
        assert!(paths.contains(&"apps/catalog-service/src/main.rs"));
        assert!(paths.contains(&"apps/catalog-service/Delonixfile"));
        // F5 — the split service owns its own data: a compose with a dedicated
        // database and a per-service DSN, plus a README spelling out the ownership.
        assert!(paths.contains(&"apps/catalog-service/compose.yaml"));
        assert!(paths.contains(&"apps/catalog-service/README.md"));
        let compose = contents(&files, "apps/catalog-service/compose.yaml");
        assert!(
            compose.contains("catalog-db:") && compose.contains("image: postgres"),
            "the service must bring up its OWN database:\n{compose}"
        );
        assert!(
            compose.contains(
                "CATALOG_DATABASE_URL: postgres://catalog:catalog@catalog-db:5432/catalog"
            ),
            "the service must point at its own database, not the monolith's:\n{compose}"
        );
        let readme = contents(&files, "apps/catalog-service/README.md");
        assert!(readme.contains("owns its own data"));

        let main = &files
            .iter()
            .find(|f| f.path.ends_with("src/main.rs"))
            .unwrap()
            .contents;
        // Mounts exactly this module, with the generated router/controller/adapters.
        assert!(main.contains("catalog_interface::catalog_router("));
        assert!(main.contains("catalog_interface::CatalogController::new("));
        assert!(main.contains("router_with_modules("));

        let cargo = &files
            .iter()
            .find(|f| f.path.ends_with("Cargo.toml"))
            .unwrap()
            .contents;
        assert!(cargo.contains("name = \"catalog-service\""));
        assert!(
            cargo.contains("catalog-interface = { path = \"../../modules/catalog/interface\" }")
        );
    }

    #[test]
    fn workspace_member_add_and_remove_round_trips() {
        let cargo = workspace_cargo_toml("shop-api");
        let added = add_app_member(&cargo, "apps/catalog-service").expect("add member");
        assert!(added.contains("\"apps/catalog-service\","));
        // Idempotence guard: a second add is refused.
        assert!(add_app_member(&added, "apps/catalog-service").is_err());
        // Removing it returns the member list to its prior shape.
        let removed = remove_app_member(&added, "apps/catalog-service");
        assert!(!removed.contains("apps/catalog-service"));
        assert!(removed.contains("\"apps/shop-api\","));
    }

    #[test]
    fn module_mode_is_inserted_then_replaced() {
        // A fresh module.toml carries mode = "library"; split flips it to service.
        let toml = module_toml("catalog");
        assert!(toml.contains("mode = \"library\""));
        let as_service = set_module_mode(&toml, "service").expect("set service");
        assert!(as_service.contains("mode = \"service\""));
        assert!(!as_service.contains("mode = \"library\""));
        // A legacy module.toml without a mode key gets one inserted under [module].
        let legacy = "[module]\nname = \"catalog\"\nfacade = \"v1\"\n";
        let fixed = set_module_mode(legacy, "service").expect("insert mode");
        assert!(fixed.contains("[module]"));
        assert!(fixed.contains("mode = \"service\""));
    }

    /// Fitness for P0-3 (runtime facade discovery): a scaffolded project, with a
    /// module auto-wired into its composition root exactly as `seiva module new`
    /// does, emits **its own** OpenAPI document — the module's route, resolved
    /// from the facade the binary links at run time (`SEIVA_EMIT=openapi`), not
    /// the CLI's built-in demo. Proves the whole discovery path by running it.
    #[test]
    fn generated_project_emits_its_own_openapi() {
        let root = framework_root();
        let work =
            std::env::temp_dir().join(format!("seiva-scaffold-openapi-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&work);
        std::fs::create_dir_all(&work).expect("create work dir");

        // A distinctly named module so its route could only come from the project.
        let module = "widgets";
        let mut project = project_files("shop", ProjectKind::Api).expect("project files");
        let modules = module_files(module, false).expect("module files");

        // Apply every edit `seiva module new` performs: workspace members + the
        // interim patch, the app crate's module deps, and the main.rs merge.
        let edit = |files: &mut Vec<GeneratedFile>, path: &str, f: &dyn Fn(&str) -> String| {
            let file = files.iter_mut().find(|g| g.path == path).expect(path);
            file.contents = f(&file.contents);
        };
        edit(&mut project, "Cargo.toml", &|s| {
            let members = add_members_to_workspace(s, module).expect("register module");
            format!(
                "{members}{}",
                workspace_patch_section(&root.to_string_lossy())
            )
        });
        edit(&mut project, "apps/shop-api/Cargo.toml", &|s| {
            add_module_to_app_manifest(s, module).expect("app manifest wiring")
        });
        edit(&mut project, "apps/shop-api/src/main.rs", &|s| {
            wire_module_in_main(s, module).expect("main wiring")
        });

        write_all(&work, &project);
        write_all(&work, &modules);

        let cargo_bin = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_owned());
        let target_dir = std::env::temp_dir().join("seiva-scaffold-fitness-target");
        let output = std::process::Command::new(cargo_bin)
            .args(["run", "--quiet", "--bin", "shop-api"])
            .current_dir(&work)
            .env("CARGO_TARGET_DIR", &target_dir)
            .env("SEIVA_EMIT", "openapi")
            .output()
            .expect("run the generated binary with SEIVA_EMIT=openapi");

        assert!(
            output.status.success(),
            "the generated binary must emit its OpenAPI (rc {:?}); stderr:\n{}",
            output.status.code(),
            String::from_utf8_lossy(&output.stderr)
        );
        let doc: serde_json::Value =
            serde_json::from_slice(&output.stdout).expect("the emitted document is JSON");
        assert!(
            doc["paths"]["/v1/widgets"].is_object(),
            "the project's own module route must be documented; got paths: {:?}",
            doc["paths"]
                .as_object()
                .map(|m| m.keys().collect::<Vec<_>>())
        );

        // The same binary also emits the project's proto3 (SEIVA_EMIT=proto),
        // from the same linked facade — the generated-contracts symmetry (P2-12).
        let proto = std::process::Command::new(
            std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_owned()),
        )
        .args(["run", "--quiet", "--bin", "shop-api"])
        .current_dir(&work)
        .env("CARGO_TARGET_DIR", &target_dir)
        .env("SEIVA_EMIT", "proto")
        .output()
        .expect("run the generated binary with SEIVA_EMIT=proto");

        let _ = std::fs::remove_dir_all(&work);
        assert!(
            proto.status.success(),
            "the generated binary must emit its proto (rc {:?}); stderr:\n{}",
            proto.status.code(),
            String::from_utf8_lossy(&proto.stderr)
        );
        let proto = String::from_utf8_lossy(&proto.stdout);
        assert!(
            proto.contains("service Widgets {") && proto.contains("syntax = \"proto3\";"),
            "the project's own module must be a proto service; got:\n{proto}"
        );
    }

    #[test]
    fn seiva_toml_registration_appends_section() {
        let seiva = seiva_toml("shop", ProjectKind::Api);
        let out = register_module_in_seiva_toml(&seiva, "notes", DataLayer::Dorm).unwrap();
        assert!(out.contains("[modules.notes]"));
        assert!(out.contains("data = \"dorm\""));
        assert!(register_module_in_seiva_toml(&out, "notes", DataLayer::Dorm).is_err());
        // A non-DORM module records its own adapter.
        let sqlx = register_module_in_seiva_toml(&seiva, "orders", DataLayer::Sqlx).unwrap();
        assert!(sqlx.contains("[modules.orders]") && sqlx.contains("data = \"sqlx\""));
    }

    #[test]
    fn data_layer_parses_and_round_trips() {
        assert_eq!(DataLayer::parse("").unwrap(), DataLayer::Sqlx);
        assert_eq!(DataLayer::default(), DataLayer::Sqlx);
        assert_eq!(DataLayer::parse("DORM").unwrap(), DataLayer::Dorm);
        assert_eq!(DataLayer::parse("sqlx").unwrap(), DataLayer::Sqlx);
        assert_eq!(DataLayer::parse("sea-orm").unwrap(), DataLayer::SeaOrm);
        assert_eq!(DataLayer::parse("seaorm").unwrap(), DataLayer::SeaOrm);
        assert_eq!(DataLayer::parse("external").unwrap(), DataLayer::External);
        assert!(DataLayer::parse("mongo").is_err());
    }

    #[test]
    fn project_data_layer_reads_and_set_rewrites() {
        // The scaffold default is sqlx; a chosen layer is written as given.
        let seiva = seiva_toml("shop", ProjectKind::Api);
        assert_eq!(project_data_layer(&seiva), DataLayer::Sqlx);
        let dorm = seiva_toml_with_data("shop", ProjectKind::Api, DataLayer::Dorm);
        assert_eq!(project_data_layer(&dorm), DataLayer::Dorm);
        // Setting it rewrites the `[data] layer` line, and the reader follows.
        let switched = set_project_data_layer(&dorm, DataLayer::Sqlx);
        assert!(switched.contains("layer = \"sqlx\""));
        assert!(!switched.contains("layer = \"dorm\""));
        assert_eq!(project_data_layer(&switched), DataLayer::Sqlx);
        // An unknown/absent layer is a pre-sqlx-default manifest: DORM, never a
        // silent switch, never a panic.
        assert_eq!(
            project_data_layer("[project]\nname = \"x\"\n"),
            DataLayer::Dorm
        );
    }

    #[test]
    fn project_name_reads_the_manifest() {
        assert_eq!(
            project_name(&seiva_toml("shop", ProjectKind::Api)).as_deref(),
            Some("shop")
        );
        assert_eq!(project_name("not = valid").as_deref(), None);
        assert_eq!(project_name("[other]\nname = \"x\"").as_deref(), None);
    }

    #[test]
    fn namespace_block_is_appended_once() {
        let schema = project_schema();
        let out = append_namespace_block(&schema, "notes").unwrap();
        assert!(out.contains("namespace notes {"));
        assert!(append_namespace_block(&out, "notes").is_err());
    }

    /// The project schema as `seiva project new` wrote it before ADR 0055: a
    /// `datasource db` without a `url`.
    const SCHEMA_BEFORE_0055: &str =
        "// Project schema: one `namespace` block per in-process module, added by\n\
         // `seiva module new`. Generated blocks are edited by their module owners only.\n\
         datasource db {\n  provider = \"postgresql\"\n}\n";

    /// The shape of a real consumer's schema (device-sentinel): leading
    /// comments, no `url`, namespaces with models and namespaces holding only
    /// comments — one of which mentions braces.
    const SENTINEL_LIKE: &str = "// Esquema do projecto: um bloco `namespace` por módulo.\n\
         //\n\
         // As migrações continuam em ../migrations.\n\
         datasource db {\n  provider = \"postgresql\"\n}\n\n\
         namespace devices {\n  model Device {\n    id       Uuid     @id\n    hostname String\n    platform String    // windows | linux\n  }\n}\n\n\
         namespace events {\n  // Lê a linha do tempo { telemetry, commands } das tabelas do backend.\n}\n";

    #[test]
    fn dorm_schema_adapts_the_project_schema() {
        // A schema from before ADR 0055 (no `url`), with a module namespace and
        // the scaffold's `@version`.
        let project = append_namespace_block(SCHEMA_BEFORE_0055, "notes").unwrap();
        let dorm = dorm_schema_from_project(&project, "postgresql");
        // The datasource gains the URL that absence meant: DORM's own variable.
        assert!(dorm.contains("url      = env(\"DELONIX_ORM_DSN\")"));
        // The module namespace and its model pass through (shared DSL).
        assert!(dorm.contains("namespace notes {"));
        assert!(dorm.contains("model NotesRecord {"));
        assert!(dorm.contains("id      Uuid   @id"));
        // `@version` is dropped (DORM's parser rejects it); the column remains.
        assert!(!dorm.contains("@version"));
        assert!(dorm.contains("version Int"));
        // Idempotent on the URL: running it again does not add a second one.
        let twice = dorm_schema_from_project(&dorm, "postgresql");
        assert_eq!(twice.matches("DELONIX_ORM_DSN").count(), 1);

        // A non-PG backend retargets the datasource provider.
        let my = dorm_schema_from_project(&project, "mysql");
        assert!(my.contains("provider = \"mysql\""));
        assert!(!my.contains("provider = \"postgresql\""));
    }

    #[test]
    fn dorm_schema_keeps_the_url_the_project_schema_gives() {
        let project = append_namespace_block(&project_schema(), "notes").unwrap();
        let dorm = dorm_schema_from_project(&project, "postgresql");
        assert!(dorm.contains("url      = env(\"DATABASE_URL\")"), "{dorm}");
        assert!(!dorm.contains("DELONIX_ORM_DSN"), "{dorm}");
        assert_eq!(dorm.matches("url ").count(), 1, "{dorm}");
    }

    #[test]
    fn dorm_schema_carries_exactly_the_monolith_datasource() {
        // Two split modules: the project schema describes three databases.
        let mut project = project_schema();
        for module in ["orders", "billing"] {
            project = append_namespace_block(&project, module).unwrap();
        }
        let project = add_service_datasource(&project, "orders").unwrap();
        let project = add_service_datasource(&project, "billing").unwrap();
        let count = |s: &str| {
            schema_blocks(s)
                .iter()
                .filter(|b| b.keyword == "datasource")
                .count()
        };
        assert_eq!(count(&project), 3, "{project}");

        let dorm = dorm_schema_from_project(&project, "sqlite");
        let datasources: Vec<String> = schema_blocks(&dorm)
            .into_iter()
            .filter(|b| b.keyword == "datasource")
            .map(|b| b.name)
            .collect();
        // DORM's parser keeps one datasource (the last wins): it must be `db`.
        assert_eq!(datasources, ["db"], "{dorm}");
        assert!(!dorm.contains("ORDERS_DATABASE_URL") && !dorm.contains("BILLING_DATABASE_URL"));
        assert!(dorm.contains("url      = env(\"DATABASE_URL\")"));
        assert!(dorm.contains("provider = \"sqlite\""));
        // The monolith still serves every module, split or not.
        assert!(dorm.contains("namespace orders {") && dorm.contains("namespace billing {"));
        assert!(!dorm.contains("@version"));
    }

    #[test]
    fn a_new_project_schema_names_its_database_whatever_the_layer() {
        for layer in [
            DataLayer::Sqlx,
            DataLayer::SeaOrm,
            DataLayer::Dorm,
            DataLayer::External,
        ] {
            let files = project_files_with_data("shop", ProjectKind::Api, layer).unwrap();
            let schema = contents(&files, "schema/shop.schema");
            assert_eq!(
                schema_datasource_env(schema, "db").as_deref(),
                Some(PROJECT_DATABASE_ENV),
                "{layer:?}:\n{schema}"
            );
            assert!(!schema.contains("DELONIX_ORM_DSN"), "{layer:?}");
        }
    }

    #[test]
    fn schema_blocks_skip_comments_and_strings() {
        let blocks = schema_blocks(SENTINEL_LIKE);
        let names: Vec<(&str, &str)> = blocks
            .iter()
            .map(|b| (b.keyword.as_str(), b.name.as_str()))
            .collect();
        assert_eq!(
            names,
            [
                ("datasource", "db"),
                ("namespace", "devices"),
                ("namespace", "events")
            ]
        );
        // The brace in the `events` comment does not end the block early.
        assert!(SENTINEL_LIKE[blocks[2].start..blocks[2].end].ends_with("}\n"));
        assert_eq!(blocks[2].end, SENTINEL_LIKE.len());

        let tricky = "datasource db {\n  provider = \"post}gres\" // }\n  url = \"postgres://h/{x}\"\n}\nnamespace a {}";
        let blocks = schema_blocks(tricky);
        assert_eq!(blocks.len(), 2);
        assert_eq!(blocks[1].name, "a");
        // The `}` in the comment and the ones in strings do not close `db` early.
        assert!(tricky[blocks[0].body_start..blocks[0].body_end].contains("url = "));
        // An unbalanced brace in a comment does not swallow the block either.
        let commented = "datasource db {\n  // see {the docs\n  url = env(\"A_URL\")\n}\n";
        assert_eq!(
            schema_datasource_env(commented, "db").as_deref(),
            Some("A_URL")
        );
        // An inline URL names no variable.
        assert_eq!(schema_datasource_env(tricky, "db"), None);
        assert_eq!(
            schema_datasource_env("datasource db { url=env( \"X_URL\" ) }", "db").as_deref(),
            Some("X_URL")
        );
        assert_eq!(schema_datasource_env(SENTINEL_LIKE, "db"), None);
        assert_eq!(schema_datasource_env(SENTINEL_LIKE, "missing"), None);
    }

    #[test]
    fn a_split_datasource_is_added_once_and_removed_exactly() {
        let schema = append_namespace_block(&project_schema(), "order_items").unwrap();
        let split = add_service_datasource(&schema, "order_items").unwrap();
        assert!(split.contains("datasource order_items {"), "{split}");
        assert_eq!(
            schema_datasource_env(&split, "order_items").as_deref(),
            Some("ORDER_ITEMS_DATABASE_URL")
        );
        // Grouped with the datasources, ahead of the namespaces.
        assert!(
            split.find("datasource order_items").unwrap()
                < split.find("namespace order_items").unwrap()
        );
        // The monolith's datasource is untouched.
        assert_eq!(
            schema_datasource_env(&split, "db").as_deref(),
            Some("DATABASE_URL")
        );
        // Idempotent both ways, and merge undoes split byte for byte.
        assert_eq!(
            add_service_datasource(&split, "order_items").unwrap(),
            split
        );
        assert_eq!(remove_service_datasource(&split, "order_items"), schema);
        assert_eq!(remove_service_datasource(&schema, "order_items"), schema);
        // `db` is the monolith's: never added for a module, never removed.
        assert!(add_service_datasource(&schema, "db").is_err());
        assert_eq!(remove_service_datasource(&schema, "db"), schema);

        // A schema with no datasource at all gets it appended.
        let bare = "namespace a {\n}\n";
        let added = add_service_datasource(bare, "a").unwrap();
        assert!(added.starts_with(bare) && added.contains("datasource a {"));
        assert_eq!(remove_service_datasource(&added, "a"), bare);

        // Several splits, merged in any order, restore the original.
        let two = add_service_datasource(&split, "billing").unwrap();
        assert_eq!(
            remove_service_datasource(&remove_service_datasource(&two, "order_items"), "billing"),
            schema
        );
    }

    #[test]
    fn repair_creates_the_missing_schema_from_the_manifests() {
        let modules = ["billing", "files", "tenancy"].map(str::to_owned);
        let split = ["billing", "files"].map(str::to_owned);
        let (schema, changes) = repair_project_schema(None, DataLayer::Sqlx, &modules, &split);
        assert_eq!(changes[0], "created (it was missing)");
        assert_eq!(changes.len(), 1 + 3 + 2, "{changes:?}");
        assert_eq!(
            schema_datasource_env(&schema, "db").as_deref(),
            Some("DATABASE_URL")
        );
        assert_eq!(
            schema_datasource_env(&schema, "billing").as_deref(),
            Some("BILLING_DATABASE_URL")
        );
        assert_eq!(
            schema_datasource_env(&schema, "files").as_deref(),
            Some("FILES_DATABASE_URL")
        );
        assert_eq!(schema_datasource_env(&schema, "tenancy"), None);
        for module in &modules {
            assert!(
                schema.contains(&format!("namespace {module} {{")),
                "{schema}"
            );
        }
        // No placeholder model: a repaired namespace's real models are unknown.
        assert!(!schema.contains("model "), "{schema}");
        // Idempotent: its own output is already current.
        let (again, none) = repair_project_schema(Some(&schema), DataLayer::Sqlx, &modules, &split);
        assert_eq!(again, schema);
        assert!(none.is_empty(), "{none:?}");
        // And DORM still gets a single, parseable datasource from it.
        let dorm = dorm_schema_from_project(&schema, "postgresql");
        let datasources = schema_blocks(&dorm)
            .into_iter()
            .filter(|b| b.keyword == "datasource")
            .count();
        assert_eq!(datasources, 1, "{dorm}");
    }

    #[test]
    fn repair_makes_an_old_schema_explicit_without_changing_what_it_meant() {
        // A DORM project's old schema meant DORM's variable.
        let (dorm, changes) =
            repair_project_schema(Some(SCHEMA_BEFORE_0055), DataLayer::Dorm, &[], &[]);
        assert_eq!(
            schema_datasource_env(&dorm, "db").as_deref(),
            Some("DELONIX_ORM_DSN")
        );
        assert_eq!(changes.len(), 1, "{changes:?}");
        // The DORM transform then leaves it alone: one url, the same variable.
        let derived = dorm_schema_from_project(&dorm, "postgresql");
        assert_eq!(derived.matches("DELONIX_ORM_DSN").count(), 1);

        // A sqlx project's (device-sentinel's shape): DATABASE_URL, and nothing
        // else moves — its comments and namespaces are kept byte for byte.
        let modules = ["devices", "events"].map(str::to_owned);
        let (sqlx, changes) =
            repair_project_schema(Some(SENTINEL_LIKE), DataLayer::Sqlx, &modules, &[]);
        assert_eq!(
            changes,
            ["`datasource db` names its database: url = env(\"DATABASE_URL\")"]
        );
        assert_eq!(
            sqlx,
            SENTINEL_LIKE.replace(
                "  provider = \"postgresql\"\n}",
                "  provider = \"postgresql\"\n  url      = env(\"DATABASE_URL\")\n}"
            )
        );
        // A module the schema lacks gets an empty namespace; nothing is removed.
        let more = ["devices", "events", "network"].map(str::to_owned);
        let (with_network, changes) =
            repair_project_schema(Some(&sqlx), DataLayer::Sqlx, &more, &[]);
        assert_eq!(changes, ["`namespace network` added (empty)"]);
        assert!(with_network.starts_with(&sqlx));

        // No `datasource db` at all: the block is added ahead of the namespaces.
        let (added, _) =
            repair_project_schema(Some("namespace a {\n}\n"), DataLayer::Sqlx, &[], &[]);
        assert!(added.starts_with("datasource db {"), "{added}");
        assert!(added.ends_with("namespace a {\n}\n"));
    }

    #[test]
    fn the_manifests_say_which_modules_exist_and_which_are_split() {
        let manifest = "[project]\nname = \"p\"\n\n[data]\nlayer = \"sqlx\"\n\n\
                        [modules.tenancy]\ndata = \"sqlx\"\n\n[modules.billing]\ndata = \"sqlx\"\n";
        assert_eq!(registered_modules(manifest), ["billing", "tenancy"]);
        assert!(registered_modules("[project]\nname = \"p\"\n").is_empty());
        assert!(registered_modules("not toml [").is_empty());

        assert!(module_is_split(
            "[module]\nname = \"a\"\nmode = \"service\"\n"
        ));
        assert!(module_is_split(
            "[module]\nport = 8081\nname = \"a\"\nmode = \"service\"\n"
        ));
        assert!(!module_is_split(&module_toml("a")));
        assert!(!module_is_split("[module]\nname = \"a\"\n"));

        assert_eq!(project_kind(manifest), ProjectKind::Api);
        assert_eq!(
            project_kind(&seiva_toml("w", ProjectKind::Worker)),
            ProjectKind::Worker
        );
    }

    #[test]
    fn dorm_is_handed_the_database_the_schema_names() {
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |name: &str| {
                pairs
                    .iter()
                    .find(|(k, _)| *k == name)
                    .map(|(_, v)| (*v).to_owned())
            }
        };
        let schema = project_schema();
        // The schema names DATABASE_URL: DORM gets it as DELONIX_ORM_DSN...
        assert_eq!(
            dorm_dsn_bridge(Some(&schema), env(&[("DATABASE_URL", "postgres://a")])).as_deref(),
            Some("postgres://a")
        );
        // ...even over a stale DELONIX_ORM_DSN: the schema decides.
        assert_eq!(
            dorm_dsn_bridge(
                Some(&schema),
                env(&[
                    ("DATABASE_URL", "postgres://a"),
                    ("DELONIX_ORM_DSN", "postgres://old")
                ])
            )
            .as_deref(),
            Some("postgres://a")
        );
        // Unset, or an old schema with no url, or no schema: DORM's own lookup.
        assert_eq!(dorm_dsn_bridge(Some(&schema), env(&[])), None);
        assert_eq!(
            dorm_dsn_bridge(Some(SCHEMA_BEFORE_0055), env(&[("DATABASE_URL", "x")])),
            None
        );
        assert_eq!(dorm_dsn_bridge(None, env(&[("DATABASE_URL", "x")])), None);
        let explicit = "datasource db {\n  url = env(\"DELONIX_ORM_DSN\")\n}\n";
        assert_eq!(
            dorm_dsn_bridge(Some(explicit), env(&[("DELONIX_ORM_DSN", "x")])),
            None
        );
    }

    #[test]
    fn a_split_service_reads_its_database_by_the_schema_name_for_every_layer() {
        for layer in [
            DataLayer::Sqlx,
            DataLayer::SeaOrm,
            DataLayer::Dorm,
            DataLayer::External,
        ] {
            let files = service_files_for_layer("catalog", 8081, layer).unwrap();
            let compose = contents(&files, "apps/catalog-service/compose.yaml");
            let readme = contents(&files, "apps/catalog-service/README.md");
            let dsn = "postgres://catalog:catalog@catalog-db:5432/catalog";
            assert!(
                compose.contains(&format!("      CATALOG_DATABASE_URL: {dsn}\n")),
                "{layer:?}:\n{compose}"
            );
            assert!(readme.contains("`CATALOG_DATABASE_URL`"), "{layer:?}");
            assert!(readme.contains("datasource catalog"), "{layer:?}");
            if layer == DataLayer::Dorm {
                // DORM's runtime reads only DELONIX_ORM_DSN: kept, same database.
                assert!(compose.contains(&format!("      DELONIX_ORM_DSN: {dsn}\n")));
                assert!(readme.contains("`dorm` feature"));
            } else {
                assert!(
                    !compose.contains("DELONIX_ORM_DSN"),
                    "{layer:?}:\n{compose}"
                );
                assert!(!readme.contains("dorm"), "{layer:?}:\n{readme}");
                assert!(!service_data_note("catalog", layer).contains("dorm"));
            }
        }
        // The default (and `service_files`) is the default layer, sqlx.
        assert_eq!(
            service_files_with_port("catalog", 8081).unwrap(),
            service_files_for_layer("catalog", 8081, DataLayer::Sqlx).unwrap()
        );
    }

    /// The patch section a generated workspace carries can be read back and
    /// removed, and only the one the CLI writes is ours to remove.
    ///
    /// Why it matters: a CLI installed from crates.io used to write this section
    /// pointing INTO the registry, where no checkout exists, and `cargo build`
    /// then refuses the project outright. `seiva upgrade` repairs such a project,
    /// which it can only do if it can tell the section apart from a patch the
    /// user wrote.
    #[test]
    fn the_managed_patch_section_is_read_back_and_removed() {
        let base = "[workspace]\nresolver = \"2\"\nmembers = [\"apps/demo-api\"]\n";
        let manifest = format!("{base}{}", workspace_patch_section("/home/x/seiva"));

        assert_eq!(
            framework_patch_root(&manifest).as_deref(),
            Some("/home/x/seiva"),
            "the root is read from the `seiva` entry, without its `/crates/seiva`"
        );
        let stripped = strip_framework_patch(&manifest).expect("the section is removable");
        assert_eq!(
            stripped, base,
            "nothing but the section and its comment goes"
        );
        assert!(
            framework_patch_root(&stripped).is_none() && strip_framework_patch(&stripped).is_none(),
            "a manifest without the section has nothing to read or remove"
        );

        // A patch of the user's own: not ours, in whole or in part.
        let mine = format!("{base}\n[patch.crates-io]\nserde = {{ path = \"/home/x/serde\" }}\n");
        assert!(
            framework_patch_root(&mine).is_none() && strip_framework_patch(&mine).is_none(),
            "a patch naming a crate that is not the framework's is left alone"
        );
        let mixed = format!("{manifest}serde = {{ path = \"/home/x/serde\" }}\n");
        assert!(
            strip_framework_patch(&mixed).is_none(),
            "one foreign entry in the section is enough to leave the whole of it alone"
        );

        // A table after the section: only the section goes.
        let after = format!("{manifest}\n[profile.release]\nlto = true\n");
        let stripped = strip_framework_patch(&after).expect("the section is removable");
        assert!(
            stripped.contains("[profile.release]") && !stripped.contains("[patch.crates-io]"),
            "{stripped}"
        );
    }

    /// The git section is managed like the path one: read back, removed whole,
    /// and never confused with a patch of the user's own.
    #[test]
    fn the_git_patch_section_is_read_back_and_removed() {
        let base = "[workspace]\nresolver = \"2\"\n";
        let section = workspace_git_patch_section("319688a");
        let manifest = format!("{base}{section}");
        for krate in FRAMEWORK_CRATES {
            assert!(
                section.contains(&format!(
                    "\n{krate} = {{ git = \"{FRAMEWORK_REPOSITORY}\", rev = \"319688a\" }}\n"
                )),
                "{section}"
            );
        }
        assert_eq!(framework_patch_rev(&manifest).as_deref(), Some("319688a"));
        assert!(
            framework_patch_root(&manifest).is_none(),
            "it names no path"
        );
        assert_eq!(strip_framework_patch(&manifest).as_deref(), Some(base));

        let path = format!("{base}{}", workspace_patch_section("/home/x/seiva"));
        assert!(
            framework_patch_rev(&path).is_none(),
            "a path has no revision"
        );

        let fork = manifest.replace(FRAMEWORK_REPOSITORY, "https://example.com/fork");
        assert!(
            framework_patch_rev(&fork).is_none() && strip_framework_patch(&fork).is_none(),
            "a patch to another repository is the user's own"
        );
    }

    /// The feature an extension names is one `seiva` has, and its mount is a function of
    /// that module: a rename in the framework would leave `seiva ext add` writing a
    /// project that does not build.
    #[test]
    fn every_extension_is_a_feature_of_the_framework() {
        let seiva = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../seiva");
        let manifest: toml::Value =
            toml::from_str(&std::fs::read_to_string(seiva.join("Cargo.toml")).unwrap()).unwrap();
        for ext in EXTENSIONS {
            assert!(manifest["features"].get(ext.feature).is_some(), "{ext:?}");
            let module = ext.feature.replace('-', "_");
            assert!(ext.mount_stmt.contains(&format!("seiva::{module}::mount(")));
            let source = std::fs::read_to_string(seiva.join("src").join(&module).join("mod.rs"));
            assert!(source.unwrap().contains("pub fn mount("), "{ext:?}");
        }
    }

    #[test]
    fn a_feature_is_added_to_whatever_shape_the_dependency_has() {
        let add = |dep: &str| {
            let cargo = format!("[dependencies]\nseiva-core = \"0.5\"\n{dep}\naxum = \"0.8\"\n");
            add_extension_to_app_manifest(&cargo, &CONSOLE_ADMIN_EXTENSION)
        };
        for (before, after) in [
            (
                "seiva = \"0.5\"",
                "seiva = { version = \"0.5\", features = [\"console-admin\"] }",
            ),
            (
                "seiva = \"0.5\" # the framework",
                "seiva = { version = \"0.5\", features = [\"console-admin\"] } # the framework",
            ),
            (
                "seiva = { version = \"0.5\" }",
                "seiva = { version = \"0.5\", features = [\"console-admin\"] }",
            ),
            (
                "seiva = { version = \"0.5\", features = [\"events\"], optional = false }",
                "seiva = { version = \"0.5\", features = [\"events\", \"console-admin\"], optional = false }",
            ),
            (
                "seiva = { version = \"0.5\", features = [] }",
                "seiva = { version = \"0.5\", features = [\"console-admin\"] }",
            ),
        ] {
            let out = add(before).unwrap();
            assert!(out.contains(&format!("\n{after}\naxum")), "{out}");
            toml::from_str::<toml::Value>(&out).expect("valid TOML");
            assert_eq!(
                add_extension_to_app_manifest(&out, &CONSOLE_ADMIN_EXTENSION).unwrap(),
                out
            );
        }
        // A list over several lines, a table of its own: the caller prints the patch.
        for unknown in [
            "seiva = { version = \"0.5\", features = [\n  \"events\",\n] }",
            "[dependencies.seiva]\nversion = \"0.5\"",
            "seiva.workspace = true",
        ] {
            assert!(add(unknown).is_err(), "{unknown}");
        }
    }
}
