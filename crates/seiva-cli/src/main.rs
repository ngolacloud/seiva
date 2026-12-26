//! The `seiva` binary: reads arguments and environment, then calls the library.
//!
//! Every command in the tree below does real work. A command that delegates to
//! another tool (`cargo watch`, `cargo expand`, the DORM CLI) names how to
//! install it when it is missing, rather than failing inside that tool. Command
//! bodies stay thin calls into public `seiva` functions with typed results (the
//! "CLI as a library" rule, mirrored from DORM).

use clap::{FromArgMatches, Parser, Subcommand};
use clap_complete::engine::ArgValueCandidates;
use seiva_cli::scaffold::{self, GeneratedFile};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};

// First: its macros replace the standard ones in everything below.
#[macro_use]
mod out;

/// `-q`: seiva's own progress notes are not printed (errors still are).
static QUIET: AtomicBool = AtomicBool::new(false);
/// `-v`: every external command is echoed (`+ cargo run ...`) before it runs.
static VERBOSE: AtomicBool = AtomicBool::new(false);

/// A progress note on stderr, silenced by `-q`.
macro_rules! note {
    ($($arg:tt)*) => {
        if !QUIET.load(Ordering::Relaxed) {
            eprintln!($($arg)*);
        }
    };
}

/// A progress line on stdout, silenced by `-q`.
macro_rules! say {
    ($($arg:tt)*) => {
        if !QUIET.load(Ordering::Relaxed) {
            println!($($arg)*);
        }
    };
}

/// `+ program arg ...`, shell-quoted: how `-v` shows a command it is about to run.
/// A password in an argument is never shown.
fn trace_line(command: &std::process::Command) -> String {
    let line = std::iter::once(command.get_program())
        .chain(command.get_args())
        .map(|part| sh_quote(&part.to_string_lossy()))
        .collect::<Vec<_>>()
        .join(" ");
    dsn::redact(&line)
}

/// Echoes a command under `-v`; chain it just before `.status()` / `.output()`.
trait Traced {
    fn traced(&mut self) -> &mut Self;
}

impl Traced for std::process::Command {
    fn traced(&mut self) -> &mut Self {
        if VERBOSE.load(Ordering::Relaxed) {
            eprintln!("+ {}", trace_line(self));
        }
        self
    }
}

/// Ends this command by becoming `command`, for a program that runs until it is stopped.
/// As a parent, seiva would take the SIGTERM of a supervisor (or of `docker stop`) for
/// itself and leave the server running, holding its port. Returns only when `command`
/// cannot start.
#[cfg(unix)]
fn hand_over(command: &mut std::process::Command) -> std::io::Result<ExitCode> {
    use std::io::Write;
    use std::os::unix::process::CommandExt;
    let _ = std::io::stdout().flush();
    Err(command.exec())
}

/// Without `exec`, wait for `command` and answer with its status.
#[cfg(not(unix))]
fn hand_over(command: &mut std::process::Command) -> std::io::Result<ExitCode> {
    let status = command.status()?;
    Ok(ExitCode::from(
        u8::try_from(status.code().unwrap_or(1)).unwrap_or(1),
    ))
}

/// The self-contained demonstration facade and user-create, compiled only when
/// the `demo` feature is on (default off). A publishable binary cannot link the
/// `examples/` crates — see [`demo`].
#[cfg(feature = "demo")]
mod demo;

mod client_ts;
mod complete;
mod db_schema;
mod dev_token;
mod dsn;
mod help;
mod manual;
mod migrate;
mod proto;
mod reshape;
mod schema_sync;
mod seaorm;
mod staged;

/// The facades this `seiva` binary can render, discovered through the link-time
/// inventory ([`seiva::contract::registered_facades`]) rather than a
/// hard-coded list.
///
/// A standalone CLI only links the built-in demonstration facade ([`demo::Notes`]),
/// so that is what `seiva openapi` documents here — the CLI is not compiled
/// against a user's project crates. The *runtime* binary that mounts a project's
/// modules links their facades, so its `/openapi.json` is the complete, discovered
/// document. Referencing the descriptor below anchors the demo facade into this
/// binary so its `#[seiva::facade]` registration runs.
#[cfg(feature = "demo")]
fn cli_facades() -> Vec<seiva::contract::FacadeDescriptor> {
    use seiva::contract::Facade;
    let _anchor = demo::NotesFacade::DESCRIPTOR;
    seiva::contract::registered_facades()
}

#[derive(Parser)]
#[command(
    name = "seiva",
    version,
    about = "Delonix Seiva — a Rust backend framework for robust, high-criticality systems.",
    long_about = "Delonix Seiva — a Rust backend framework for robust, high-criticality systems.\n\n\
                  A project is built from modules that own their data. Each module is five \
                  crates — facade (the versioned contract), domain, application, infrastructure \
                  and interface — and one facade contract drives the HTTP routes, the OpenAPI 3.1 \
                  document and the gRPC proto at compile time. The same modules run as a modular \
                  monolith or as microservices, by composition alone."
)]
struct Cli {
    /// Run as if seiva was started in DIR (like `git -C` and `make -C`).
    #[arg(short = 'C', long = "directory", value_name = "DIR", global = true)]
    directory: Option<PathBuf>,
    /// Print no progress notes (errors still print).
    #[arg(short = 'q', long, global = true, conflicts_with = "verbose")]
    quiet: bool,
    /// Echo every external command (`+ cargo run ...`) before running it.
    #[arg(short = 'v', long, global = true)]
    verbose: bool,
    #[command(subcommand)]
    command: Command,
}

/// The variants are declared in workflow order: the order clap lists them in,
/// and so the order inside each help section (see `help.rs`).
#[derive(Subcommand)]
enum Command {
    // --- Project ---
    /// Create a new Seiva project.
    Project {
        #[command(subcommand)]
        action: ProjectAction,
    },
    /// Create a new Seiva project (short for `seiva project new`).
    New {
        /// The project name (also the workspace and `apps/<name>-api` name).
        name: String,
        /// The project's nature: `api` (default), `worker`, `gateway` or `event`.
        #[arg(long, add = ArgValueCandidates::new(complete::kinds))]
        kind: Option<String>,
        /// The data layer: `sqlx` (default), `seaorm`, `dorm` (experimental) or
        /// `external`.
        #[arg(long, add = ArgValueCandidates::new(complete::data_layers))]
        data: Option<String>,
        /// Print the files it would create and edit, and write nothing.
        #[arg(long)]
        dry_run: bool,
    },
    /// Generate code into the project: a module, an operation, a service, a migration.
    ///
    /// The Rails/Nest-style entry point over the same generators as `seiva module
    /// new`, `seiva service add` and `seiva db dev`. `--dry-run` lists what a
    /// generator would write without writing it.
    #[command(visible_alias = "g")]
    Generate {
        #[command(subcommand)]
        what: GenerateWhat,
    },
    /// Add and remove a module's standalone service (ADR 0056 D4).
    ///
    /// A noun for the thing created and verbs that match what happens on disk:
    /// `seiva service add <module>` writes `apps/<module>-service`, `seiva
    /// service remove <module>` deletes it. The module keeps running inside the
    /// monolith either way — modular monolith first, services by composition.
    Service {
        #[command(subcommand)]
        action: ServiceAction,
    },
    /// Add the project's modules. `split`/`merge` are deprecated (ADR 0056 D4).
    Module {
        #[command(subcommand)]
        action: ModuleAction,
    },
    /// Bring an existing project up to this seiva's conventions.
    ///
    /// Makes an older `seiva.toml` explicit (`[data] layer = "dorm"` where the
    /// key was missing, which is what it meant; `[server] port = 8080`), gives a
    /// port to every service split before ports existed and moves its
    /// `compose.yaml`/`Delonixfile` to it, and aligns the framework crates'
    /// version requirements with this CLI's. It also repairs the project schema
    /// (ADR 0055): writes `schema/<project>.schema` when an `api` project lacks
    /// it, gives an old `datasource db` its `url` (`DELONIX_ORM_DSN` for DORM,
    /// what it meant; `DATABASE_URL` otherwise), and adds the namespaces and the
    /// split modules' datasources the manifests say exist.
    ///
    /// A project from before 0.6 names crates that are now modules of `seiva` and
    /// `seiva-core` (ADR 0061). It rewrites those dependencies as features, moves the
    /// paths in the sources, and lists what it leaves for you. Nothing changes what
    /// the project does; `--dry-run` lists the changes without writing them.
    Upgrade {
        /// List the changes and write nothing.
        #[arg(long)]
        dry_run: bool,
    },
    /// Add optional extensions (e.g. the admin console).
    Ext {
        #[command(subcommand)]
        action: ExtAction,
    },
    // --- Development ---
    /// Run the project locally, with hot-reload.
    ///
    /// Rebuilds and restarts on change when `cargo watch` is available (the
    /// FastAPI `--reload` equivalent). `--watch` requires it (and errors if it is
    /// missing); `--no-watch` forces a plain `cargo run`; with neither, hot-reload
    /// is auto-detected.
    ///
    /// Serves on 127.0.0.1 at `[server] port` from seiva.toml (8080 by default),
    /// or at a split service's own port with `--service`. `--port` overrides
    /// both; a `SEIVA_HTTP_ADDR` or `PORT` already in the environment is left
    /// alone unless `--port` is given.
    #[command(visible_alias = "run")]
    Start {
        /// Force hot-reload; error if `cargo watch` is not installed.
        #[arg(long, conflicts_with = "no_watch")]
        watch: bool,
        /// Disable hot-reload (a plain `cargo run`).
        #[arg(long)]
        no_watch: bool,
        /// Serve on this port instead of the configured one.
        #[arg(long, short = 'p', value_parser = clap::value_parser!(u16).range(1..))]
        port: Option<u16>,
        /// Run a split module's service (`apps/<module>-service`) instead of the
        /// monolith, on the port `seiva service add` gave it.
        #[arg(long, value_name = "MODULE")]
        service: Option<String>,
    },
    /// Print a token to call the routes of a server run by `seiva start`.
    ///
    /// Every guarded route refuses a caller without credentials, and a new project has no
    /// identity provider. `seiva start` trusts a key kept in this project's `target/`, and
    /// this signs with it, for 8 hours. Only the token goes to standard output. Without
    /// `--permission` it holds every permission the project's routes require, which takes
    /// a build to read. No other server accepts it: configure your provider with the
    /// `SEIVA_OIDC_*` variables, and `seiva start` uses that instead.
    Token {
        /// A permission to grant (repeatable); default: all the project declares.
        #[arg(long = "permission", value_name = "NAME")]
        permissions: Vec<String>,
        /// Who the token says the caller is.
        #[arg(long, default_value = "dev")]
        subject: String,
        /// The tenant the caller belongs to.
        #[arg(long)]
        tenant: Option<String>,
        /// Read the permissions of a split module's service (`apps/<module>-service`)
        /// instead of the monolith's.
        #[arg(long, value_name = "MODULE", conflicts_with = "permissions")]
        service: Option<String>,
    },
    /// Run one of the project's own tasks (`[tasks]` in seiva.toml), or list them.
    ///
    /// A task is a shell command run with `sh -c` from the project root, so it
    /// can chain and redirect. Arguments after `--` are appended, quoted. The
    /// task's exit code is seiva's.
    Task {
        /// The task to run; without it, the tasks are listed.
        name: Option<String>,
        /// Arguments appended to the task's command (after `--`).
        #[arg(last = true)]
        args: Vec<String>,
    },
    /// The data layer: setup, migrations, seed data, studio.
    Db {
        #[command(subcommand)]
        action: DbAction,
    },
    /// The structure of the tables: the schema, the Rust rows and the migrations as one.
    Schema {
        #[command(subcommand)]
        action: SchemaAction,
    },
    /// Manage user credential records.
    User {
        #[command(subcommand)]
        action: UserAction,
    },
    // --- Contract ---
    /// Print the OpenAPI 3.1 document.
    ///
    /// Inside a project (a `seiva.toml` is present) this documents THAT project's
    /// facades: it builds and runs the composition root with `SEIVA_EMIT=openapi`,
    /// which emits the document from the modules linked into the binary. Outside a
    /// project it falls back to the framework's built-in demonstration facade.
    Openapi {
        /// Pretty-print the JSON (the default when no style flag is given).
        #[arg(long, conflicts_with = "compact")]
        pretty: bool,
        /// Emit compact, single-line JSON instead of the pretty default.
        #[arg(long)]
        compact: bool,
    },
    /// List every route the project serves, with the permission it requires.
    ///
    /// Builds and runs the composition root with `SEIVA_EMIT=openapi` (as
    /// `seiva openapi` does) and reads each operation's method, path, operation
    /// id and `x-seiva-requires`; an operation without one is public. The
    /// framework's own routes (health probes, contract and docs pages) are listed
    /// too. `--json` prints the same rows as a JSON array for scripts.
    Routes {
        /// Print the rows as a JSON array instead of a table.
        #[arg(long)]
        json: bool,
        /// List a split module's service (`apps/<module>-service`) instead of
        /// the monolith.
        #[arg(long, value_name = "MODULE")]
        service: Option<String>,
    },
    /// Generate a typed client for this project's API.
    Client {
        #[command(subcommand)]
        action: ClientAction,
    },
    /// Print or write the proto3 service documents.
    ///
    /// Documents this project's facades via `SEIVA_EMIT=proto` on the composition
    /// root. A .proto file holds one package, and each facade has its own: with one
    /// facade the document goes to standard output; with several, write one file
    /// each with `--out <DIR>` (`<DIR>/seiva/<facade>/<version>/<facade>.proto`) or
    /// print one with `--facade <NAME>`.
    Proto {
        /// Write one file per facade under this directory instead of printing.
        #[arg(long, short = 'o', value_name = "DIR")]
        out: Option<PathBuf>,
        /// Only this facade (e.g. `Notes`; case does not matter).
        #[arg(long, value_name = "NAME")]
        facade: Option<String>,
    },
    /// Show what the Seiva macros expand to, through `cargo expand`.
    ///
    /// The arguments pass through to `cargo expand`, e.g.
    /// `seiva expand -p notes-facade` (the `#[facade]` trait and its registry
    /// entry) or `seiva expand -p notes-interface` (the `#[seiva::controller]`
    /// router). Needs `cargo-expand` (`cargo install cargo-expand`).
    Expand {
        /// Arguments for `cargo expand`: a package (`-p <crate>`), an item path, ...
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
    // --- Quality ---
    /// Check the architecture rules (the fitness functions).
    ///
    /// Scans `./modules` for the five-layer dependency rule and the other
    /// fitness functions (ADR 0003). Also available as `cargo seiva lint`.
    Lint,
    /// Run every gate a pull request should pass, and report them all.
    ///
    /// In order: `cargo fmt --check`, `cargo clippy --all-targets -- -D
    /// warnings`, the architecture lint (`seiva lint`), the OpenAPI drift check
    /// when the project commits an `openapi.json`, and `cargo test`. Every step
    /// runs even after one fails, so one pass shows everything to fix; the exit
    /// code is non-zero if any failed.
    Check {
        /// Skip `cargo test`, the slowest step.
        #[arg(long)]
        no_test: bool,
        /// Format the code (`cargo fmt`) instead of only checking it.
        #[arg(long)]
        fix: bool,
    },
    /// Check the environment: toolchain, the tools the project needs, the project.
    ///
    /// Reports the Rust toolchain against the MSRV, rustfmt and clippy, the
    /// data-layer tool the project's `[data] layer` needs (sqlx-cli,
    /// sea-orm-cli or dorm), the optional tools (cargo-watch, cargo-expand, a
    /// container runtime), the project itself (kind, layer, port, modules, split
    /// services and their ports) and which server variables are set (never their
    /// values). Exits 1 when something required is missing.
    Doctor {
        /// Print the checks as a JSON array instead of a report.
        #[arg(long)]
        json: bool,
    },
    // --- Tooling ---
    /// Print the shell completion script (bash, zsh, fish, elvish, powershell).
    ///
    /// Completion is dynamic: the script calls back into `seiva` on every TAB, so
    /// it completes commands and flags AND values — `--kind`, `--data`,
    /// `--backend`, the known extensions, and the modules of the project in the
    /// current directory (`seiva service add <TAB>`). Load it once per shell (see
    /// the examples); it stays correct when `seiva` is upgraded.
    Completion {
        /// The shell to register completion for.
        #[arg(value_enum)]
        shell: complete::Shell,
    },
    /// Print the version, build and how to start (= `--version`).
    Version {
        /// Only `seiva <version>` (= `-V`), for scripts.
        #[arg(long, conflicts_with = "json")]
        short: bool,
        /// The build identity as one JSON object, for scripts and agents.
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
enum UserAction {
    /// Create a user credential record (password from STDIN).
    ///
    /// The password is read as one line from STDIN (never from an argv flag,
    /// which would leak into shell history); pipe it in to run non-interactively.
    /// The record is printed as JSON to stdout with the Argon2id PHC hash of the
    /// password. A later phase persists the record; this cut proves the hashing
    /// path from the CLI.
    Create {
        /// The username for the new credential record.
        #[arg(long)]
        username: String,
    },
}

#[derive(Subcommand)]
enum ProjectAction {
    /// Scaffold a new project.
    New {
        /// The project name (also the workspace and `apps/<name>-api` name).
        name: String,
        /// The project's nature (ADR 0024): `api` (default — HTTP+gRPC server that
        /// hosts modules), `worker` (background jobs), `gateway` (HTTP edge/BFF) or
        /// `event` (event-processor). It shapes the generated composition root.
        #[arg(long, add = ArgValueCandidates::new(complete::kinds))]
        kind: Option<String>,
        /// The project's data layer (ADR 0030): `sqlx` (default, the
        /// production-proven path), `seaorm`, `dorm` (experimental) or `external`
        /// (you own persistence). Recorded in seiva.toml; `seiva module new`
        /// inherits it and `seiva db` drives its native tool.
        #[arg(long, add = ArgValueCandidates::new(complete::data_layers))]
        data: Option<String>,
        /// Print the files it would create and edit, and write nothing.
        #[arg(long)]
        dry_run: bool,
    },
}

#[derive(Subcommand)]
enum GenerateWhat {
    /// A five-layer module that owns its data (= `seiva module new`).
    Module {
        /// The module name.
        name: String,
        /// The data layer; without it the module inherits the project's.
        #[arg(long, add = ArgValueCandidates::new(complete::data_layers))]
        data: Option<String>,
        /// Also register an admin resource for the console.
        #[arg(long)]
        admin: bool,
        /// The module's layout (ADR 0058): `layered` (default — five crates, one per
        /// layer, the dependency rule enforced by the crate graph) or `lite` (one
        /// crate, the five layers as modules, the rule checked by `seiva lint`). A
        /// lighter start for a small module, with a weaker guarantee.
        #[arg(long, value_parser = ["layered", "lite"])]
        shape: Option<String>,
        /// A field of the record, as `name:type` (repeatable), in place of the sample
        /// `title`. Types: string, bool, i32, i64, u32, u64; add
        /// `:optional` when it may be absent (`note:string:optional`).
        #[arg(long = "field", value_name = "NAME:TYPE")]
        fields: Vec<String>,
        /// Keep the records in PostgreSQL (ADR 0060): also writes the migration, the
        /// sqlx repository and its wiring. The service then needs `DATABASE_URL`.
        #[arg(long)]
        persist: bool,
        /// Print the files it would create and edit, and write nothing.
        #[arg(long)]
        dry_run: bool,
    },
    /// A module's standalone microservice (= `seiva service add`).
    Service {
        /// The module to split out.
        #[arg(add = ArgValueCandidates::new(complete::splittable_modules))]
        name: String,
        /// The data layer of this service (ADR 0062): `sqlx`, `seaorm`, `dorm` or
        /// `external`; without it, the project's. The monolith keeps its own. For a module
        /// created with `--persist`, `seaorm` writes the service's repository, and `dorm`
        /// is refused for now.
        #[arg(long, add = ArgValueCandidates::new(complete::data_layers))]
        data: Option<String>,
        /// Print the files it would create and edit, and write nothing.
        #[arg(long)]
        dry_run: bool,
    },
    /// One more operation on a module: a facade method, served as
    /// `POST /v1/<resource>/<name>`, carried through the layers.
    ///
    /// Adds to the facade a validated `<Name>Request` DTO, a `<Name>Response`
    /// DTO and the method, guarded by `#[requires("<module>.<name>")]`; to the
    /// application, the method as a stub that answers, and a unit test of it;
    /// to the interface, the controller's delegation. `create`, `get` and `list`
    /// are routed specially and are refused.
    Operation {
        /// The module that gets the operation.
        #[arg(add = ArgValueCandidates::new(complete::modules))]
        module: String,
        /// The operation name, snake_case (e.g. `archive`).
        name: String,
        /// Print the files it would edit, and write nothing.
        #[arg(long)]
        dry_run: bool,
    },
    /// The next migration, authored by the project's data-layer tool
    /// (= `seiva db dev <name>`; sqlx and SeaORM only author it, DORM also
    /// applies it).
    Migration {
        /// The migration name, e.g. `add_price`.
        name: String,
    },
}

#[derive(Subcommand)]
enum ServiceAction {
    /// Also deploy a module as its own microservice.
    ///
    /// Writes a standalone `apps/<name>-service` binary that mounts only this
    /// module, registers it in the workspace and sets `mode = "service"`. The
    /// service owns its database: the project schema gains `datasource <name>`,
    /// read from `<NAME>_DATABASE_URL`, which its `compose.yaml` sets (ADR 0055).
    /// The module also keeps serving inside the monolith.
    Add {
        /// A module of this project (TAB lists those without a service).
        #[arg(add = ArgValueCandidates::new(complete::splittable_modules))]
        name: String,
        /// The data layer of this service (ADR 0062): `sqlx`, `seaorm`, `dorm` or
        /// `external`; without it, the project's. The monolith keeps its own. For a module
        /// created with `--persist`, `seaorm` writes the service's repository, and `dorm`
        /// is refused for now.
        #[arg(long, add = ArgValueCandidates::new(complete::data_layers))]
        data: Option<String>,
        /// Print the files it would create and edit, and write nothing.
        #[arg(long)]
        dry_run: bool,
    },
    /// Remove a module's service, leaving the module in the monolith.
    ///
    /// Deletes `apps/<name>-service`, drops its workspace member and its
    /// `datasource <name>` from the project schema, and resets
    /// `mode = "library"`. The module's five crates are untouched. A service you
    /// changed since it was generated must be committed first, so git can bring it
    /// back; `--allow-dirty` deletes it anyway.
    Remove {
        /// A module of this project with a service (TAB lists them).
        #[arg(add = ArgValueCandidates::new(complete::split_modules))]
        name: String,
        /// Print the files it would delete and edit, and change nothing.
        #[arg(long)]
        dry_run: bool,
        /// Delete the service even if it holds work git could not bring back.
        #[arg(long)]
        allow_dirty: bool,
    },
}

#[derive(Subcommand)]
enum ModuleAction {
    /// Scaffold a new five-layer module that owns its data.
    New {
        /// The module name (also its `modules/<name>` directory and namespace).
        name: String,
        /// The data layer this module binds to (ADR 0030): `sqlx`, `seaorm`,
        /// `dorm` (experimental) or `external` (you own persistence). Without it
        /// the module inherits the project's `[data] layer` from seiva.toml. An
        /// explicit choice is recorded there and steers which native tool
        /// `seiva db` delegates to; the pure layers stay ORM-free either way.
        #[arg(long, add = ArgValueCandidates::new(complete::data_layers))]
        data: Option<String>,
        /// Register the module with the admin console (ADR 0009): the generated
        /// interface declares an `AdminResource`, so the optional
        /// `console-admin` extension surfaces it (gated by the module's
        /// permissions). Without this flag the module stays private to the console.
        #[arg(long)]
        admin: bool,
        /// The module's layout (ADR 0058): `layered` (default — five crates, one per
        /// layer, the dependency rule enforced by the crate graph) or `lite` (one
        /// crate, the five layers as modules, the rule checked by `seiva lint`). A
        /// lighter start for a small module, with a weaker guarantee.
        #[arg(long, value_parser = ["layered", "lite"])]
        shape: Option<String>,
        /// A field of the record, as `name:type` (repeatable), in place of the sample
        /// `title`. Types: string, bool, i32, i64, u32, u64; add
        /// `:optional` when it may be absent (`note:string:optional`).
        #[arg(long = "field", value_name = "NAME:TYPE")]
        fields: Vec<String>,
        /// Keep the records in PostgreSQL (ADR 0060): also writes the migration, the
        /// sqlx repository and its wiring. The service then needs `DATABASE_URL`.
        #[arg(long)]
        persist: bool,
        /// Print the files it would create and edit, and write nothing.
        #[arg(long)]
        dry_run: bool,
    },
    /// Convert a module between its two shapes (ADR 0058): `layered` (five crates)
    /// and `lite` (one crate, the layers as modules). Rewrites the module's paths
    /// and manifests and every workspace member that depends on it, computed whole
    /// before anything is written; refuses what it cannot carry over.
    Reshape {
        /// The module to convert.
        name: String,
        /// The shape to convert to.
        #[arg(long, value_parser = ["layered", "lite"])]
        to: String,
        /// Print the files it would write and remove, and change nothing.
        #[arg(long)]
        dry_run: bool,
        /// Convert even when git reports uncommitted changes in the files it touches.
        #[arg(long)]
        allow_dirty: bool,
    },
    /// Deprecated: use `seiva service add` (ADR 0056 D4).
    ///
    /// "Split" names a division that does not happen — the module keeps running
    /// in the monolith and what appears is `apps/<name>-service`. The behaviour
    /// is identical to `seiva service add`; this spelling keeps working for one
    /// minor version and prints a notice.
    Split {
        /// A module of this project (TAB lists those not yet split).
        #[arg(add = ArgValueCandidates::new(complete::splittable_modules))]
        name: String,
        /// Print the files it would create and edit, and write nothing.
        #[arg(long)]
        dry_run: bool,
    },
    /// Deprecated: use `seiva service remove` (ADR 0056 D4).
    ///
    /// "Merge" names a reunion of code that never parted. The behaviour is
    /// identical to `seiva service remove`; this spelling keeps working for one
    /// minor version and prints a notice.
    Merge {
        /// A split module of this project (TAB lists those with a service).
        #[arg(add = ArgValueCandidates::new(complete::split_modules))]
        name: String,
        /// Print the files it would delete and edit, and change nothing.
        #[arg(long)]
        dry_run: bool,
        /// Delete the service even if it holds work git could not bring back.
        #[arg(long)]
        allow_dirty: bool,
    },
}

#[derive(Subcommand)]
enum ExtAction {
    /// Wire an optional extension into the composition root.
    ///
    /// Integrates the extension (ADR 0010): adds the dependency and inserts the
    /// mount at the managed composition point, then you recompile. Explicit and
    /// idempotent — running it twice changes nothing — and it executes no install
    /// script. For a project without the managed anchors, it prints the exact
    /// patch to apply by hand and reports integration as pending.
    Add {
        /// The extension crate (TAB lists the known ones).
        #[arg(add = ArgValueCandidates::new(complete::extensions))]
        name: String,
    },
}

#[derive(Subcommand)]
enum ClientAction {
    /// Write a typed TypeScript client generated from the OpenAPI document.
    ///
    /// Builds and runs the composition root with `SEIVA_EMIT=openapi` (as
    /// `seiva openapi` does) and renders one dependency-free `.ts` file over
    /// the platform `fetch`: a type per named schema, a request and a response
    /// type per operation (named from its operation id), and a `Client` class
    /// with one method per operation. A non-2xx answer throws an `ApiError`
    /// carrying the RFC 9457 problem. 64-bit and 128-bit integers are typed
    /// `number`, exact only up to 2^53 once `JSON.parse` reads them.
    Generate {
        /// The client language; only `typescript` today.
        #[arg(long, default_value = "typescript", value_parser = ["typescript"])]
        lang: String,
        /// Where to write the client (`-` for standard output; default
        /// `client/api.ts` in the project).
        #[arg(long, short = 'o')]
        out: Option<PathBuf>,
        /// Generate the client of a split module's service
        /// (`apps/<module>-service`) instead of the monolith's.
        #[arg(long, value_name = "MODULE")]
        service: Option<String>,
    },
}

#[derive(Subcommand)]
enum SchemaAction {
    /// Take a change of structure to the other side, and write its migration.
    ///
    /// Change a column in `schema/<project>.schema`, or a field of a `*Row` struct in a
    /// module's `model.rs`, and run this. It compares both with `schema/<project>.lock`,
    /// where they last agreed, brings each up to date with the other, and writes the SQL
    /// migration, up and down. When both changed the same column in different ways it says
    /// so and writes nothing. It never touches a database: `seiva db migrate` does.
    Sync {
        /// Print what it would do, and write nothing.
        #[arg(long)]
        dry_run: bool,
        /// Accept a migration that drops a column or a table, and its data.
        #[arg(long)]
        allow_drop: bool,
        /// A column that only changed name, so its data stays:
        /// `<module>.<Model>.<old>=<new>`. Repeat it for each one.
        #[arg(long = "rename", value_name = "COLUMN=NEW")]
        renames: Vec<String>,
        /// The name of the migration (default `schema`).
        #[arg(long)]
        name: Option<String>,
        /// Write `model.rs` again although it was changed outside its structs.
        #[arg(long)]
        overwrite_rust: bool,
    },
    /// Fail when the schema, the Rust rows and the migrations do not agree.
    ///
    /// For CI: it writes nothing and exits 1 when `seiva schema sync` has something to do.
    /// `seiva check` runs it too.
    Check,
}

#[derive(Subcommand)]
enum DbAction {
    /// Set up the project's data layer (once per project).
    ///
    /// Follows seiva.toml's `[data] layer`: sqlx creates the database named by
    /// `DATABASE_URL` (`sqlx database create`); SeaORM scaffolds its migration
    /// crate (`sea-orm-cli migrate init`); DORM scaffolds a DORM project under
    /// `data/` (`dorm init`).
    Init {
        /// DORM only: the directory to create the DORM project in (default `data`).
        #[arg(long)]
        dir: Option<String>,
        /// DORM only: the database backend, `postgres` (default), `mysql` or
        /// `sqlite`. Sets the DORM feature and the schema's `provider`.
        #[arg(long, default_value = "postgres", add = ArgValueCandidates::new(complete::backends))]
        backend: String,
    },
    /// Author the next migration.
    ///
    /// The dev loop. sqlx writes a reversible pair of empty SQL files to fill in
    /// (`sqlx migrate add -r <name>`), then `seiva db migrate` applies them;
    /// SeaORM generates a migration file (`sea-orm-cli migrate generate`); DORM
    /// authors the migration from the schema AND applies it (`dorm migrate dev`,
    /// like `prisma migrate dev`).
    ///
    /// With `--from-schema`, on sqlx, the pair is written from what changed in
    /// `schema/<project>.schema` since the last time, for you to read and commit. It
    /// reaches no database. A module that takes the feature `orm` of `seiva` also gets
    /// the structs, in `models.rs`.
    Dev {
        /// A short name for the migration (e.g. `add_price`).
        #[arg(default_value = "migration")]
        name: String,
        /// sqlx: write the SQL from the changes to the project's schema.
        #[arg(long)]
        from_schema: bool,
        /// A table or a column with a new name, so that it keeps its data. Repeatable.
        #[arg(long, value_name = "TABLE[.COLUMN]=NEW", requires = "from_schema")]
        rename: Vec<String>,
        /// Take the schema as what the database already has: record it, and write no SQL.
        #[arg(long, requires = "from_schema", conflicts_with = "rename")]
        baseline: bool,
    },
    /// Apply the recorded migration chain (deploy time).
    ///
    /// The `prisma migrate deploy` equivalent: `sqlx migrate run`,
    /// `sea-orm-cli migrate up`, or `dorm migrate` in the DORM project.
    Migrate,
    /// Show which migrations the database has applied.
    ///
    /// `sqlx migrate info`, `sea-orm-cli migrate status` or `dorm migrate status`.
    Status,
    /// Undo applied migrations.
    ///
    /// Without `--to`, sqlx and SeaORM undo the last one (`sqlx migrate revert`,
    /// `sea-orm-cli migrate down`). `--to <version>` reverts down to (and keeping)
    /// that version: sqlx `--target-version`, DORM `dorm migrate down <version>`.
    /// DORM requires `--to`, as it refuses to guess; SeaORM counts steps, not
    /// versions, so it does not take `--to`.
    Rollback {
        /// Revert down to, and keeping, this migration version (`0` undoes all).
        #[arg(long)]
        to: Option<String>,
    },
    /// Drop the database's schema and re-apply every migration.
    ///
    /// Destroys all data, so it needs `--yes`, prints the database it is about to
    /// drop, and refuses to run when `APP_ENV` (in the environment or `.env`) means
    /// production. A database that is not on this machine also needs
    /// `--confirm-target` with its address. sqlx: `sqlx database reset -y`; SeaORM:
    /// `sea-orm-cli migrate fresh`; DORM: `dorm migrate down 0`, then deploy.
    Reset {
        /// Confirm that every table and row is to be dropped.
        #[arg(long)]
        yes: bool,
        /// The address of the database to drop, as the refusal prints it; required
        /// when it is not on this machine.
        #[arg(long, value_name = "HOST/DATABASE")]
        confirm_target: Option<String>,
    },
    /// Introspect an existing database into a schema file (brownfield).
    ///
    /// Delegates to the DORM CLI (`dorm db pull`): it reads the live PostgreSQL
    /// `public` schema and writes approximate `model` blocks you fold into your
    /// modules' `namespace`s. The DSN comes from `--dsn`, else the variable the
    /// project schema's `datasource db` names (`DATABASE_URL`), else
    /// `DELONIX_ORM_DSN`. Needs the `dorm` CLI on PATH (or `SEIVA_DORM_BIN`).
    Pull {
        /// Where to write the pulled schema (default `schema/<project>.pulled.schema`).
        #[arg(long)]
        out: Option<String>,
        /// The database DSN to introspect (else the schema's `datasource db`). A
        /// password here stays in your shell history: prefer the variable.
        #[arg(long)]
        dsn: Option<String>,
    },
    /// Browse and edit the database in your browser.
    ///
    /// The data admin, Django/Prisma Studio style. Delegates to `dorm studio`
    /// (native: reads the live schema, no project build). Read-only unless
    /// `--write`. Binds 127.0.0.1 only.
    Studio {
        /// TCP port to serve on (default 5555).
        #[arg(long)]
        port: Option<u16>,
        /// Allow writes — create, edit and delete rows (off by default).
        #[arg(long)]
        write: bool,
        /// The database DSN (else the schema's `datasource db`). A password here
        /// stays in your shell history: prefer the variable.
        #[arg(long)]
        dsn: Option<String>,
    },
    /// Load each module's seed data (ADR 0022).
    ///
    /// Builds and runs the composition root with `SEIVA_SEED=1`: each module
    /// loads its `seed/` CSV through an idempotent upsert, then the binary exits
    /// before serving. The data persists only as far as the module's adapter does
    /// (the default in-memory adapter makes this a smoke test; a DORM-backed
    /// adapter persists it).
    Seed {
        /// Also load each module's `demo/` data (through the facade), as a dev boot
        /// would. Off by default so `db seed` applies reference data only.
        #[arg(long)]
        demo: bool,
    },
}

/// Writes generated files under `root`, refusing to overwrite any that exist.
/// Formats the generated and edited Rust files with `rustfmt`, so a fresh project
/// passes `cargo fmt --check` (and `seiva check`) whatever the names: import order
/// and line breaks depend on them, so no template is canonical for every name.
/// Best effort: without `rustfmt` the code still compiles, and a hint says so.
fn format_rust(root: &Path, paths: impl IntoIterator<Item = String>) {
    let files: Vec<PathBuf> = paths
        .into_iter()
        .filter(|p| p.ends_with(".rs"))
        .map(|p| root.join(p))
        .filter(|p| p.is_file())
        .collect();
    if files.is_empty() {
        return;
    }
    match std::process::Command::new("rustfmt")
        .args(["--edition", "2021"])
        .args(&files)
        .traced()
        .status()
    {
        Ok(status) if status.success() => {}
        _ => eprintln!(
            "seiva: could not run `rustfmt` on the generated code — run `cargo fmt` before \
             `seiva check` (install it with `rustup component add rustfmt`)."
        ),
    }
}

/// What a `--dry-run` prints: the files a generator would create, then the
/// files it would edit. Nothing is written.
fn print_dry_run(created: &[String], edited: &[String]) {
    println!("Dry run — nothing written.");
    for path in created {
        println!("  create  {path}");
    }
    for path in edited {
        println!("  edit    {path}");
    }
}

fn write_files(root: &Path, files: &[GeneratedFile]) -> std::io::Result<()> {
    for file in files {
        let full = root.join(&file.path);
        if full.exists() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::AlreadyExists,
                format!("{} already exists", full.display()),
            ));
        }
        if let Some(parent) = full.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&full, &file.contents)?;
    }
    Ok(())
}

/// Where a generated project takes the framework crates from.
#[derive(Debug, Clone, PartialEq, Eq)]
enum FrameworkSource {
    /// crates.io: no `[patch.crates-io]` is written.
    Registry,
    /// A checkout somebody works in, by absolute path.
    Checkout(String),
    /// A revision of the framework's repository.
    Git(String),
}

impl FrameworkSource {
    /// The source for a checkout at `root`: its revision when `root` is cargo's
    /// own cache, its path otherwise.
    fn of_checkout(root: String) -> Self {
        match cargo_git_revision(Path::new(&root)) {
            Some(rev) => Self::Git(rev),
            None => Self::Checkout(root),
        }
    }

    /// The patch section this source needs, if any.
    fn patch_section(&self) -> Option<String> {
        match self {
            Self::Registry => None,
            Self::Checkout(root) => Some(scaffold::workspace_patch_section(root)),
            Self::Git(rev) => Some(scaffold::workspace_git_patch_section(rev)),
        }
    }
}

/// The source this binary gives a project. See [`framework_checkout`].
fn framework_source() -> FrameworkSource {
    framework_checkout().map_or(FrameworkSource::Registry, FrameworkSource::of_checkout)
}

/// The revision, when `root` is a checkout cargo made for `cargo install --git`:
/// `<CARGO_HOME>/git/checkouts/<repo>-<hash>/<short revision>`.
///
/// Such a directory passes [`is_framework_checkout`], and its path must not reach
/// a generated manifest: it is under one person's home and cargo may delete it, so
/// the project would build for whoever generated it and for nobody else.
fn cargo_git_revision(root: &Path) -> Option<String> {
    let rev = root.file_name()?.to_str()?;
    let checkouts = root.parent()?.parent()?;
    let is_cache = checkouts.ends_with("git/checkouts");
    let is_rev = rev.len() >= 7 && rev.chars().all(|c| c.is_ascii_hexdigit());
    (is_cache && is_rev).then(|| rev.to_owned())
}

/// A local framework checkout to point a generated project's `[patch.crates-io]`
/// at (see [`scaffold::workspace_patch_section`]): `SEIVA_FRAMEWORK_DIR` if set,
/// else the checkout this `seiva` binary was built from — the CLI crate's
/// manifest dir (`<root>/crates/seiva-cli`) is two levels below the workspace
/// root — **when that really is a checkout**. Canonicalized, so the generated
/// manifest carries an absolute path.
///
/// `None` means "resolve the framework from crates.io" (no patch written), which
/// is the path of everyone who installed the CLI with `cargo install seiva-cli`:
/// there `CARGO_MANIFEST_DIR` points inside the cargo registry, whose layout
/// holds no `crates/seiva`, so a patch would name a directory that does not
/// exist and `cargo build` would fail on the generated project before compiling
/// a line (the framework crates are published, so no patch is needed).
fn framework_checkout() -> Option<String> {
    if let Ok(dir) = std::env::var("SEIVA_FRAMEWORK_DIR") {
        return Some(dir);
    }
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let root = manifest.parent().and_then(Path::parent)?;
    let root = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    is_framework_checkout(&root).then(|| root.to_string_lossy().into_owned())
}

/// Whether `root` is a Seiva framework checkout: it carries the framework crates
/// a generated project's patch redirects to. Pure, so the decision that separates
/// a framework developer (`cargo run -p seiva-cli`) from an installed binary is
/// tested without touching the environment or the filesystem layout of either.
fn is_framework_checkout(root: &Path) -> bool {
    root.join("crates")
        .join("seiva")
        .join("Cargo.toml")
        .is_file()
}

fn project_new(name: &str, kind: Option<&str>, data: Option<&str>, dry_run: bool) -> ExitCode {
    // Parse the kind up front (ADR 0024). Without `--kind` we default to `api`
    // AND advise, so a developer learns the options without a failed command.
    let kind = match scaffold::ProjectKind::parse(kind.unwrap_or("api")) {
        Ok(kind) => kind,
        Err(message) => {
            eprintln!("seiva: {message}");
            return ExitCode::FAILURE;
        }
    };
    let data = match scaffold::DataLayer::parse(data.unwrap_or("")) {
        Ok(layer) => layer,
        Err(message) => {
            eprintln!("seiva: {message}");
            return ExitCode::from(64);
        }
    };
    let files = match scaffold::project_files_with_data(name, kind, data) {
        Ok(files) => files,
        Err(err) => {
            eprintln!("seiva: {err}");
            return ExitCode::FAILURE;
        }
    };
    let root = PathBuf::from(name);
    if root.exists() {
        eprintln!("seiva: `{name}` already exists");
        return ExitCode::FAILURE;
    }
    // Resolved before anything is written so the dry run announces exactly the
    // edits the real run performs.
    let patch = framework_source().patch_section();
    if dry_run {
        let created: Vec<String> = files.iter().map(|f| format!("{name}/{}", f.path)).collect();
        let edited: Vec<String> = patch
            .iter()
            .map(|_| format!("{name}/Cargo.toml ([patch.crates-io])"))
            .collect();
        print_dry_run(&created, &edited);
        return ExitCode::SUCCESS;
    }
    if let Err(err) = write_files(&root, &files) {
        eprintln!("seiva: {err}");
        return ExitCode::FAILURE;
    }
    // A framework developer builds the project against the working tree, and a CLI
    // installed from git against its own revision. One installed from crates.io
    // writes no patch: its version is published.
    if let Some(section) = &patch {
        let manifest = root.join("Cargo.toml");
        if let Err(err) = append_patch_section(&manifest, section) {
            eprintln!("seiva: writing {}: {err}", manifest.display());
            return ExitCode::FAILURE;
        }
    }
    format_rust(&root, files.iter().map(|f| f.path.clone()));
    print_project_created(name, kind);
    ExitCode::SUCCESS
}

/// Prints the created-project summary and the kind-appropriate next step. When the
/// kind was defaulted (`api`), it also advises the other kinds so the developer is
/// guided toward the shape that fits the project's nature, without a prompt.
fn print_project_created(name: &str, kind: scaffold::ProjectKind) {
    use scaffold::ProjectKind;
    let next = match kind {
        ProjectKind::Api => {
            format!("cd {name} && seiva module new <name>   # add a module, then `seiva start`")
        }
        ProjectKind::Worker => format!(
            "cd {name} && seiva start   # edit the worker pass in apps/{name}-api/src/main.rs"
        ),
        ProjectKind::Gateway => format!(
            "cd {name} && seiva start   # add upstream routes in apps/{name}-api/src/main.rs"
        ),
        ProjectKind::Event => format!(
            "cd {name} && seiva start   # register subscribers in apps/{name}-api/src/main.rs"
        ),
    };
    println!("Created `{name}` (kind: {}). Next: {next}", kind.as_str());
    if matches!(kind, ProjectKind::Api) {
        println!(
            "\nTip: choose the shape that fits your service with `--kind` (ADR 0024):\n\
             \x20 api      an HTTP+gRPC server that hosts your modules (the default)\n\
             \x20 worker   a background service for jobs/schedules (no HTTP surface)\n\
             \x20 gateway  an HTTP edge/BFF that aggregates upstream services\n\
             \x20 event    an event-processor that drains the event bus and reacts"
        );
    }
}

/// Appends the framework `[patch.crates-io]` section to the generated workspace
/// manifest at `manifest`.
fn append_patch_section(manifest: &Path, section: &str) -> std::io::Result<()> {
    let mut cargo = std::fs::read_to_string(manifest)?;
    cargo.push_str(section);
    std::fs::write(manifest, cargo)
}

/// Why `seiva module new` must refuse this project, if it must, as the message
/// to print. `None` means go ahead.
///
/// Only the `api` kind hosts business modules (ADR 0024), which is also why only
/// it gets `schema/<project>.schema` and `modules/`. Without this check the
/// command wrote the five module crates and only THEN failed, trying to read a
/// project schema that the kind never has:
///
/// ```text
/// seiva: module files written, but registration failed:
///        reading ./schema/app.schema: No such file or directory (os error 2)
/// ```
///
/// That left the project half-modified and blamed a missing file for what is a
/// shape decision. Pure, so the refusal is tested over every kind without a
/// project on disk or a change of working directory.
fn module_refusal(manifest: &str) -> Option<String> {
    let kind = scaffold::project_kind(manifest);
    if kind.hosts_modules() {
        return None;
    }
    let kind = kind.as_str();
    Some(format!(
        "seiva: a `{kind}` project does not host business modules — only `api` does \
         (ADR 0024).\n\
         \x20 to add one, create an api project: seiva project new <name> --kind api\n\
         \x20 a `{kind}` project is extended in apps/<project>-api/src/main.rs"
    ))
}

/// Why a module named `name` cannot be added to a project whose `seiva.toml` is
/// `manifest`, or `None` when it can. Two reasons, both fatal and both knowable
/// before a single file is written:
///
/// - the project already registers a module with that exact name, and `module new`
///   would overwrite its five crates without a word;
/// - the name's route prefix is already taken by another module. The segment is the
///   facade name lowercased and pluralised, so **distinct** names collide:
///   `account` and `accounts` both mount on `/v1/accounts`. The scaffold accepted
///   both, `seiva check` passed all four steps, and the app then panicked at boot
///   inside `Router::merge` with axum's own "Overlapping method route".
///
/// Pure, and it asks [`scaffold::module_resource_segment`] — the same rule the
/// runtime applies — rather than a second guess at pluralisation.
fn collision_refusal(manifest: &str, name: &str) -> Option<String> {
    let modules = scaffold::registered_modules(manifest);
    if modules.iter().any(|module| module == name) {
        return Some(format!(
            "seiva: this project already has a module named `{name}`.\n\
             \x20 to change it, edit modules/{name}/ — `module new` would overwrite its crates\n\
             \x20 to give its facade its own service, use: seiva service add {name}"
        ));
    }
    let segment = scaffold::module_resource_segment(name);
    let other = modules
        .into_iter()
        .find(|module| scaffold::module_resource_segment(module) == segment)?;
    Some(format!(
        "seiva: `{name}` and the existing module `{other}` would both mount on \
         `/<version>/{segment}`, and two facades on one route prefix make the \
         composition root panic as it mounts them.\n\
         \x20 the segment is the facade name lowercased and pluralised, so distinct \
         names collide\n\
         \x20 pick another name, or rename `{other}` first"
    ))
}

/// What `seiva module new` was asked for.
struct NewModule<'a> {
    name: &'a str,
    data: &'a str,
    /// `--data` was passed, rather than inherited from the project.
    data_explicit: bool,
    admin: bool,
    shape: &'a str,
    fields: &'a [String],
    persist: bool,
}

fn module_new(new: &NewModule<'_>, dry_run: bool) -> ExitCode {
    let NewModule {
        name,
        data,
        data_explicit,
        admin,
        shape,
        fields,
        persist,
    } = *new;
    if let Err(err) = scaffold::validate_new_module_name(name) {
        eprintln!("seiva: {err}");
        return ExitCode::FAILURE;
    }
    let fields = match scaffold::parse_fields(fields) {
        Ok(fields) => fields,
        Err(err) => {
            eprintln!("seiva: {err}");
            return ExitCode::from(64);
        }
    };
    let shape = match scaffold::ModuleShape::parse(shape) {
        Ok(shape) => shape,
        Err(err) => {
            eprintln!("seiva: {err}");
            return ExitCode::from(64);
        }
    };
    let root = Path::new(".");
    if !root.join("seiva.toml").is_file() {
        eprintln!(
            "seiva: no seiva.toml here — run this inside a project (see `seiva project new`)."
        );
        return ExitCode::FAILURE;
    }
    // Refuse HERE, before a single file is written: see `module_refusal`.
    let manifest = std::fs::read_to_string(root.join("seiva.toml")).unwrap_or_default();
    if let Some(refusal) = module_refusal(&manifest) {
        eprintln!("{refusal}");
        return ExitCode::FAILURE;
    }
    // And refuse a name already taken, or one that would land on a route prefix
    // the project already mounts: both before any write (see `collision_refusal`).
    if let Some(refusal) = collision_refusal(&manifest, name) {
        eprintln!("{refusal}");
        return ExitCode::FAILURE;
    }
    // Without `--data` the module inherits the project's layer; an explicit one
    // is parsed (and, below, becomes the project's: a project uses one adapter).
    let data = if data_explicit {
        match scaffold::DataLayer::parse(data) {
            Ok(layer) => layer,
            Err(err) => {
                eprintln!("seiva: {err}");
                return ExitCode::from(64);
            }
        }
    } else {
        project_layer()
    };

    // An explicit `--data dorm` also paves the typed DORM repository behind the
    // module's `dorm` feature; the default stays on the in-memory adapter alone.
    let dorm_adapter = data_explicit && data == scaffold::DataLayer::Dorm;
    if dorm_adapter && !fields.is_empty() {
        eprintln!(
            "seiva: `--field` does not reach the typed DORM repository of `--data dorm` yet. \
             Leave one of the two out."
        );
        return ExitCode::from(64);
    }
    if persist {
        let refusal = if data == scaffold::DataLayer::Sqlx {
            scaffold::check_columns(&fields).err()
        } else {
            Some(format!(
                "`--persist` writes a sqlx repository, and this module's data layer is {}. \
                 Pass `--data sqlx`, or write the adapter by hand.",
                data.as_str()
            ))
        };
        if let Some(refusal) = refusal {
            eprintln!("seiva: {refusal}");
            return ExitCode::from(64);
        }
    }
    let generated = match (shape, dorm_adapter) {
        (scaffold::ModuleShape::Lite, true) => {
            scaffold::lite_module_files_with_dorm_adapter(name, admin)
        }
        (scaffold::ModuleShape::Lite, false) => scaffold::lite_module_files(name, admin),
        (scaffold::ModuleShape::Layered, true) => {
            scaffold::module_files_with_dorm_adapter(name, admin)
        }
        (scaffold::ModuleShape::Layered, false) => scaffold::module_files(name, admin),
    };
    let generated = generated
        .and_then(|files| scaffold::with_fields(files, &fields))
        .and_then(|files| {
            if !persist {
                return Ok(files);
            }
            let mut files = scaffold::persist_module(files, name, &fields)?;
            let (version, outbox_exists) = next_migration(root);
            files.extend(scaffold::persistence_migrations(
                name,
                &fields,
                version,
                outbox_exists,
            ));
            Ok(files)
        });
    let files = match generated {
        Ok(files) => files,
        Err(err) => {
            eprintln!("seiva: {err}");
            return ExitCode::FAILURE;
        }
    };
    // Every file and every registration edit is computed before one is written, so a
    // project that cannot take the module is left as it was (see `staged`).
    let mut changes = staged::Staged::default();
    if let Err(err) = changes
        .create(root, &files)
        .and_then(|()| register_module(&mut changes, root, name, data, shape, &fields))
        .and_then(|()| {
            if persist {
                persist_in_root(&mut changes, root, name, shape)?;
                schema_sync::start_tracking(&mut changes, root, name)
            } else {
                Ok(())
            }
        })
    {
        eprintln!("seiva: {err}\n\x20 nothing was changed");
        return ExitCode::FAILURE;
    }
    if dry_run {
        let project = std::fs::read_to_string(root.join("seiva.toml"))
            .ok()
            .and_then(|m| scaffold::project_name(&m))
            .unwrap_or_else(|| "<project>".to_owned());
        let created: Vec<String> = files.iter().map(|f| f.path.clone()).collect();
        print_dry_run(
            &created,
            &[
                "Cargo.toml (workspace members)".to_owned(),
                "seiva.toml (module registration)".to_owned(),
                format!("schema/{project}.schema"),
                format!("apps/{project}-api/Cargo.toml"),
                format!("apps/{project}-api/src/main.rs (router wiring)"),
            ],
        );
        return ExitCode::SUCCESS;
    }
    if let Err(err) = changes.commit() {
        eprintln!("seiva: {err}");
        return ExitCode::FAILURE;
    }
    // The module's files, and the composition root `register_module` wired it into.
    let project = std::fs::read_to_string(root.join("seiva.toml"))
        .ok()
        .and_then(|m| scaffold::project_name(&m));
    format_rust(
        root,
        files
            .iter()
            .filter(|f| f.path.ends_with(".rs"))
            .map(|f| f.path.clone())
            .chain(project.map(|p| format!("apps/{p}-api/src/main.rs"))),
    );
    let admin_note = if admin {
        " Registered an admin resource (`seiva ext add console-admin` surfaces it)."
    } else {
        ""
    };
    // Non-DORM adapters need no `data/` DORM project; point at the native tool.
    let data_note = match data {
        scaffold::DataLayer::Dorm if dorm_adapter => {
            // Where the adapter lives depends on the shape: the `infrastructure`
            // crate's feature, or the lite crate's (ADR 0058).
            let (feature_of, path) = match shape {
                scaffold::ModuleShape::Layered => (
                    format!("`{name}-infrastructure`"),
                    "dorm_adapter::DormRecordRepository".to_owned(),
                ),
                scaffold::ModuleShape::Lite => (
                    format!("the `{name}` crate"),
                    format!("{name}::infrastructure::dorm_adapter::DormRecordRepository"),
                ),
            };
            format!(
                " Data layer: DORM (run `seiva db init` to scaffold migrations). Paved a typed \
                 DORM repository behind the `dorm` feature of {feature_of}: enable it and swap \
                 `InMemoryRecordRepository` for `{path}` in the composition root."
            )
        }
        scaffold::DataLayer::Dorm => {
            " Data layer: DORM, experimental (run `seiva db init` to scaffold migrations)."
                .to_owned()
        }
        scaffold::DataLayer::External => {
            " Data layer: external — the project owns persistence; `seiva db` ships no \
             migration tooling for it."
                .to_owned()
        }
        scaffold::DataLayer::Sqlx if persist => {
            " It keeps its records in PostgreSQL: set `DATABASE_URL`, then `seiva db init` \
             (creates the database), `seiva db migrate` and `seiva start`."
                .to_owned()
        }
        other => format!(
            " Data layer: {} — `seiva db init`, `db dev <name>` and `db migrate` drive its \
             native tool.",
            other.as_str()
        ),
    };
    let layout = match shape {
        scaffold::ModuleShape::Layered => "5 layer crates",
        scaffold::ModuleShape::Lite => {
            "lite: 1 crate, 5 layer modules — `seiva lint` checks the layer rule"
        }
    };
    println!("Created module `{name}` (facade v1, {layout}). Registered in the workspace, seiva.toml and schema, and wired into the composition root.{admin_note}{data_note}");
    ExitCode::SUCCESS
}

/// The number of the next migration, and whether one already creates the framework's
/// outbox. The number is the UTC time, as `sqlx migrate add` writes it, unless a
/// migration already has a later one: `sqlx` refuses to run them out of order.
fn next_migration(root: &Path) -> (u64, bool) {
    let (mut last, mut outbox_exists) = (0, false);
    for entry in std::fs::read_dir(root.join("migrations"))
        .into_iter()
        .flatten()
        .flatten()
    {
        let name = entry.file_name().to_string_lossy().into_owned();
        let digits: String = name.chars().take_while(char::is_ascii_digit).collect();
        last = last.max(digits.parse().unwrap_or(0));
        outbox_exists |= !name.ends_with(".down.sql")
            && std::fs::read_to_string(entry.path()).is_ok_and(|sql| sql.contains("seiva_outbox"));
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_secs());
    (utc_stamp(now).max(last + 1), outbox_exists)
}

/// Seconds since 1970 as the number `YYYYMMDDHHMMSS`, in UTC.
fn utc_stamp(seconds: u64) -> u64 {
    let (mut days, time) = (seconds / 86_400, seconds % 86_400);
    let leap = |y: u64| (y.is_multiple_of(4) && !y.is_multiple_of(100)) || y.is_multiple_of(400);
    let mut year = 1970;
    while days >= 365 + u64::from(leap(year)) {
        days -= 365 + u64::from(leap(year));
        year += 1;
    }
    let february = 28 + u64::from(leap(year));
    let mut month = 1;
    for length in [31, february, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31] {
        if days < length {
            break;
        }
        days -= length;
        month += 1;
    }
    let date = (year * 100 + month) * 100 + days + 1;
    ((date * 100 + time / 3600) * 100 + time / 60 % 60) * 100 + time % 60
}

/// Puts a module `register_module` has just wired on the project's database.
fn persist_in_root(
    changes: &mut staged::Staged,
    root: &Path,
    name: &str,
    shape: scaffold::ModuleShape,
) -> Result<(), String> {
    let project = scaffold::project_name(&changes.read(&root.join("seiva.toml"))?)
        .ok_or("could not read [project] name from seiva.toml")?;
    changes.edit(root.join(format!("schema/{project}.schema")), |s| {
        scaffold::persist_in_schema(s, name)
    })?;
    let app = root.join(format!("apps/{project}-api"));
    changes.edit(app.join("Cargo.toml"), scaffold::persist_in_app_manifest)?;
    changes.edit(app.join("src/main.rs"), |s| {
        scaffold::persist_in_main(s, name, shape, scaffold::PROJECT_DATABASE_ENV)
    })
}

/// Whether `name` was generated with `--persist`.
fn module_persists(root: &Path, name: &str) -> bool {
    let module = root.join("modules").join(name);
    ["infrastructure/src/lib.rs", "src/infrastructure.rs"]
        .iter()
        .filter_map(|file| std::fs::read_to_string(module.join(file)).ok())
        .any(|source| scaffold::is_persisted(&source))
}

/// The files of `name`'s own service, on the database when the module is. `data` is the
/// layer asked for with `--data`; without it the service is on the project's.
fn service_files(
    root: &Path,
    name: &str,
    port: u16,
    shape: scaffold::ModuleShape,
    data: Option<scaffold::DataLayer>,
) -> Result<Vec<scaffold::GeneratedFile>, String> {
    use scaffold::DataLayer::{Dorm, External, SeaOrm, Sqlx};
    let generate = |layer| {
        scaffold::service_files_for_shape(name, port, layer, shape).map_err(|err| err.to_string())
    };
    if !service_persists(root, name, data) {
        return generate(data.unwrap_or_else(project_layer));
    }
    // A module that persists does it on sqlx; the other layers start from that service.
    let files = generate(Sqlx)?;
    let on_sqlx = |files| -> Result<_, String> {
        let mut files =
            scaffold::persist_service(files, name, shape).map_err(|err| err.to_string())?;
        // It carries its module's migrations, and no other's (ADR 0064).
        files.extend(schema_sync::service_migrations(root, name)?);
        Ok(files)
    };
    match data {
        None | Some(Sqlx | External) => on_sqlx(files),
        Some(Dorm) => Err(format!(
            "`{name}` keeps its records in PostgreSQL, and `--data dorm` does not write a \
             DORM repository for that yet. Use `--data sqlx` or `--data seaorm`."
        )),
        Some(SeaOrm) => {
            let read = |path: PathBuf| {
                std::fs::read_to_string(&path)
                    .map_err(|err| format!("reading {}: {err}", path.display()))
            };
            let source = scaffold::AdapterSource::of_project(&read(root.join("Cargo.toml"))?)
                .ok_or_else(|| {
                    format!(
                        "the SeaORM layer, `seiva-persistence`, is not on crates.io, and this \
                         project takes `seiva` from there. Install the CLI from git and move \
                         the project to the same revision:\n\
                         \x20 cargo install --git {} seiva-cli\n\
                         \x20 seiva upgrade",
                        scaffold::FRAMEWORK_REPOSITORY
                    )
                })?;
            let domain = root.join("modules").join(name).join(match shape {
                scaffold::ModuleShape::Layered => "domain/src/lib.rs",
                scaffold::ModuleShape::Lite => "src/domain.rs",
            });
            let fields = scaffold::record_fields(&read(domain)?)
                .map_err(|err| format!("cannot write a SeaORM repository for `{name}`: {err}"))?;
            schema_sync::record_fits_table(root, name, &fields)
                .map_err(|err| format!("cannot write a SeaORM repository for `{name}`: {err}"))?;
            scaffold::seaorm_service(on_sqlx(files)?, name, &fields, shape, &source)
                .map_err(|err| err.to_string())
        }
    }
}

/// Whether the service of `name` keeps its records in the database it owns. With
/// `external` the persistence is the project's to write.
fn service_persists(root: &Path, name: &str, data: Option<scaffold::DataLayer>) -> bool {
    data != Some(scaffold::DataLayer::External) && module_persists(root, name)
}

/// `seiva module reshape <m> --to lite|layered` (ADR 0058): see `reshape`.
fn module_reshape(name: &str, to: &str, dry_run: bool, allow_dirty: bool) -> ExitCode {
    let root = Path::new(".");
    if !root.join("seiva.toml").is_file() {
        eprintln!(
            "seiva: no seiva.toml here — run this inside a project (see `seiva project new`)."
        );
        return ExitCode::FAILURE;
    }
    if let Err(err) = scaffold::validate_name(name) {
        eprintln!("seiva: {err}");
        return ExitCode::from(64);
    }
    let shape = match scaffold::ModuleShape::parse(to) {
        Ok(shape) => shape,
        Err(err) => {
            eprintln!("seiva: {err}");
            return ExitCode::from(64);
        }
    };
    // A module generated before the names were checked, or fine as five crates, may
    // not compile in the other shape.
    if let Err(err) = scaffold::validate_new_module_name(name) {
        eprintln!("seiva: cannot reshape `{name}`: {err}");
        return ExitCode::from(64);
    }
    let plan = match reshape::plan(root, name, shape) {
        Ok(plan) => plan,
        Err(err) => {
            eprintln!("seiva: cannot reshape `{name}`: {err}");
            return ExitCode::from(64);
        }
    };
    let touched: Vec<String> = plan
        .writes
        .iter()
        .map(|(p, _)| p)
        .chain(plan.removes.iter())
        .map(|p| p.display().to_string())
        .collect();
    if dry_run {
        println!("Dry run — nothing written.");
        for (path, _) in &plan.writes {
            println!("  write   {}", path.display());
        }
        for path in &plan.removes {
            if !plan.writes.iter().any(|(p, _)| p == path) {
                println!("  remove  {}", path.display());
            }
        }
        for note in &plan.notes {
            println!("note: {note}");
        }
        return ExitCode::SUCCESS;
    }
    // A reshape rewrites many files at once: insist they are committed, so `git`
    // can undo it. Outside a git repository there is nothing to ask.
    if !allow_dirty {
        let existing: Vec<&String> = touched.iter().filter(|p| root.join(p).exists()).collect();
        let status = std::process::Command::new("git")
            .args(["status", "--porcelain", "--"])
            .args(&existing)
            .current_dir(root)
            .output();
        if let Ok(out) = status {
            if out.status.success() && !out.stdout.is_empty() {
                eprintln!(
                    "seiva: these files have uncommitted changes, and a reshape rewrites them                      all — commit or stash first, so it can be undone with git (or pass                      --allow-dirty):\n{}",
                    String::from_utf8_lossy(&out.stdout)
                );
                return ExitCode::from(64);
            }
        }
    }
    if let Err(err) = reshape::apply(root, &plan) {
        eprintln!("seiva: {err}");
        return ExitCode::FAILURE;
    }
    format_rust(
        root,
        plan.writes.iter().map(|(p, _)| p.display().to_string()),
    );
    for (path, _) in &plan.writes {
        println!("  write   {}", path.display());
    }
    for path in &plan.removes {
        if !plan.writes.iter().any(|(p, _)| p == path) {
            println!("  remove  {}", path.display());
        }
    }
    for note in &plan.notes {
        println!("note: {note}");
    }
    println!(
        "\nReshaped `{name}` to {}. Next: `cargo check` and `seiva lint`.",
        shape.as_str()
    );
    ExitCode::SUCCESS
}

/// Applies the registration edits for a new module, recording its data layer
/// (ADR 0030) both on the module's `[modules.<name>]` section and, so `seiva db`
/// follows it, on the project-level `[data] layer`.
fn register_module(
    changes: &mut staged::Staged,
    root: &Path,
    name: &str,
    data: scaffold::DataLayer,
    shape: scaffold::ModuleShape,
    fields: &[scaffold::Field],
) -> Result<(), String> {
    changes.edit(root.join("Cargo.toml"), |s| {
        scaffold::add_module_to_workspace(s, name, shape)
    })?;
    changes.edit(root.join("seiva.toml"), |s| {
        let s = scaffold::register_module_in_seiva_toml(s, name, data)?;
        // Keep the project-level data layer in step so `seiva db` picks the right
        // native tool (last module's choice wins — a project uses one adapter).
        Ok(scaffold::set_project_data_layer(&s, data))
    })?;

    // The schema file is named after the project; read its name from seiva.toml.
    let project = scaffold::project_name(&changes.read(&root.join("seiva.toml"))?)
        .ok_or("could not read [project] name from seiva.toml")?;
    // A project without its schema (real sqlx projects never had one) gets it
    // first, describing the modules already registered (ADR 0055).
    if let Some((path, schema)) = missing_project_schema(root, Some(name)) {
        changes.write(path, schema);
    }
    changes.edit(root.join(format!("schema/{project}.schema")), |s| {
        let s = scaffold::append_namespace_block(s, name)?;
        scaffold::schema_with_fields(&s, name, fields)
    })?;

    // Auto-wire the module into the composition root: add its interface/
    // infrastructure deps to the app crate, and merge its router in `main.rs`.
    // This is what makes `seiva openapi` document the module (its facade only
    // registers once the binary links it), and saves the hand-wiring step.
    let app_dir = root.join(format!("apps/{project}-api"));
    changes.edit(app_dir.join("Cargo.toml"), |s| {
        scaffold::add_shaped_module_to_app_manifest(s, name, shape)
    })?;
    changes.edit(app_dir.join("src/main.rs"), |s| {
        scaffold::wire_shaped_module_in_main(s, name, shape)
    })
}

/// The modules the project schema describes, and the split ones among them:
/// seiva.toml's `[modules.*]` plus every module whose `module.toml` says
/// `mode = "service"` (ADR 0055). Both sorted.
fn schema_inventory(root: &Path, manifest: &str) -> (Vec<String>, Vec<String>) {
    let mut split: Vec<String> = std::fs::read_dir(root.join("modules"))
        .map(|entries| {
            entries
                .filter_map(Result::ok)
                .filter(|e| {
                    std::fs::read_to_string(e.path().join("module.toml"))
                        .is_ok_and(|toml| scaffold::module_is_split(&toml))
                })
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    split.sort();
    let mut modules = scaffold::registered_modules(manifest);
    modules.extend(split.iter().cloned());
    modules.sort();
    modules.dedup();
    (modules, split)
}

/// Writes `schema/<project>.schema` when a module-hosting project lacks it
/// (ADR 0055): the template, a namespace per module and a datasource per split
/// module ([`scaffold::repair_project_schema`]). `exclude` leaves out the module
/// being registered right now, whose namespace its registration adds. A project
/// that has the file, or hosts no modules, is left alone. Returns the path
/// written, if any.
fn ensure_project_schema(root: &Path, exclude: Option<&str>) -> Result<Option<PathBuf>, String> {
    let Some((path, schema)) = missing_project_schema(root, exclude) else {
        return Ok(None);
    };
    std::fs::create_dir_all(root.join("schema"))
        .and_then(|()| std::fs::write(&path, schema))
        .map_err(|e| format!("writing {}: {e}", path.display()))?;
    eprintln!(
        "seiva: wrote {}, which was missing: the project's databases and module \
         namespaces, whatever the data layer (ADR 0055).",
        path.strip_prefix(root).unwrap_or(&path).display()
    );
    Ok(Some(path))
}

/// What [`ensure_project_schema`] would write, and where, without writing it.
fn missing_project_schema(root: &Path, exclude: Option<&str>) -> Option<(PathBuf, String)> {
    let manifest = std::fs::read_to_string(root.join("seiva.toml")).ok()?;
    let project = scaffold::project_name(&manifest)?;
    let path = root.join(format!("schema/{project}.schema"));
    if !scaffold::project_kind(&manifest).hosts_modules() || path.exists() {
        return None;
    }
    let (mut modules, mut split) = schema_inventory(root, &manifest);
    if let Some(name) = exclude {
        modules.retain(|m| m != name);
        split.retain(|m| m != name);
    }
    let layer = scaffold::project_data_layer(&manifest);
    let (schema, _) = scaffold::repair_project_schema(None, layer, &modules, &split);
    Some((path, schema))
}

/// Records a split module's own database in the project schema (creating the
/// schema if it is missing): `datasource <name>`, read from
/// `<NAME>_DATABASE_URL`. Idempotent. Returns the schema's path for the report.
fn record_service_datasource(
    changes: &mut staged::Staged,
    root: &Path,
    name: &str,
) -> Result<String, String> {
    if let Some((path, schema)) = missing_project_schema(root, None) {
        changes.write(path, schema);
    }
    let project = scaffold::project_name(&changes.read(&root.join("seiva.toml"))?)
        .ok_or("could not read [project] name from seiva.toml")?;
    let relative = format!("schema/{project}.schema");
    changes.edit(root.join(&relative), |s| {
        scaffold::add_service_datasource(s, name)
    })?;
    Ok(relative)
}

/// `seiva service add <name>`: give a module its own microservice by
/// scaffolding a standalone `apps/<name>-service` composition root that mounts
/// only that module, registering it as a workspace member and recording
/// `mode = "service"` in the module's `module.toml`. The module keeps running
/// inside the monolith too — this adds a second deployment shape, it moves no
/// code. Idempotent-friendly: refuses to clobber an existing service binary.
/// What to tell someone who asked to split a module that is not there.
///
/// The advice used to be «Create it with `seiva module new <name>`» whatever the
/// project was. In a `worker`, `gateway` or `event` project that is a command
/// `seiva module new` refuses itself (ADR 0024: only `api` hosts business
/// modules), so the refusal walked the reader straight into a second refusal — a
/// wall this CLI had built. Measured on a generated `worker`: both
/// `seiva service add notes` and `seiva generate service notes` gave the advice,
/// and `seiva module new notes` then turned it down. Pure.
fn missing_module_refusal(manifest: &str, name: &str) -> String {
    let kind = scaffold::project_kind(manifest);
    if kind.hosts_modules() {
        return format!(
            "seiva: no module `{name}` here (looked for modules/{name}/interface). \
             Create it with `seiva module new {name}`."
        );
    }
    let kind = kind.as_str();
    format!(
        "seiva: a `{kind}` project hosts no business modules (ADR 0024), so it has no \
         `{name}` to split — only an `api` project does.\n\
         \x20 to split a module, work in an api project: seiva project new <name> --kind api\n\
         \x20 a `{kind}` project is already its own deployable service: run it with `seiva start`"
    )
}

/// Tell the user an old spelling still works and what replaced it.
///
/// On **stderr**, so a script that pipes the command's output into a file or
/// another process keeps reading exactly what it read before: a deprecation
/// notice that broke such a pipeline would be a breaking change wearing the word
/// "deprecated".
fn deprecated_verb(old: &str, new: &str) {
    eprintln!(
        "warning: `seiva {old}` is deprecated; use `seiva {new}` (ADR 0056 D4). \
         The old spelling keeps working for one minor version."
    );
}

fn module_split(name: &str, data: Option<&str>, dry_run: bool) -> ExitCode {
    let data = match data.map(scaffold::DataLayer::parse).transpose() {
        Ok(data) => data,
        Err(err) => {
            eprintln!("seiva: {err}");
            return ExitCode::from(64);
        }
    };
    if let Err(err) = scaffold::validate_name(name) {
        eprintln!("seiva: {err}");
        return ExitCode::FAILURE;
    }
    let root = Path::new(".");
    if !root.join("seiva.toml").is_file() {
        eprintln!(
            "seiva: no seiva.toml here — run this inside a project (see `seiva project new`)."
        );
        return ExitCode::FAILURE;
    }
    let module_dir = root.join(format!("modules/{name}"));
    let shape = std::fs::read_to_string(module_dir.join("module.toml"))
        .map(|toml| scaffold::module_shape(&toml))
        .unwrap_or_default();
    let has_interface = match shape {
        scaffold::ModuleShape::Layered => module_dir.join("interface").is_dir(),
        scaffold::ModuleShape::Lite => module_dir.join("src/interface.rs").is_file(),
    };
    if !has_interface {
        // The advice depends on the project: see `missing_module_refusal`.
        let manifest = std::fs::read_to_string(root.join("seiva.toml")).unwrap_or_default();
        eprintln!("{}", missing_module_refusal(&manifest, name));
        return ExitCode::FAILURE;
    }
    if root.join(scaffold::service_member_path(name)).exists() {
        eprintln!("seiva: `{name}` is already split (apps/{name}-service exists).");
        return ExitCode::from(64);
    }
    if name == "db" {
        eprintln!("seiva: a module named `db` cannot be split: `datasource db` is the monolith's database in the project schema (ADR 0055).");
        return ExitCode::from(64);
    }

    let port = match scaffold::next_service_port(
        std::fs::read_to_string(root.join("seiva.toml"))
            .map(|m| scaffold::project_port(&m))
            .unwrap_or(scaffold::DEFAULT_HTTP_PORT),
        &split_service_ports(root),
    ) {
        Some(port) => port,
        None => {
            eprintln!("seiva: no free port left above the monolith's for `{name}`.");
            return ExitCode::FAILURE;
        }
    };
    let layer = data.unwrap_or_else(project_layer);
    let files = match service_files(root, name, port, shape, data) {
        Ok(files) => files,
        Err(err) => {
            eprintln!("seiva: {err}");
            return ExitCode::from(64);
        }
    };
    let member = scaffold::service_member_path(name);
    let mut changes = staged::Staged::default();
    let staged = changes.create(root, &files).and_then(|()| {
        changes.edit(root.join("Cargo.toml"), |s| {
            scaffold::add_app_member(s, &member)
        })?;
        changes.edit(module_dir.join("module.toml"), |s| {
            scaffold::set_module_mode(s, "service")
                .and_then(|s| scaffold::set_module_port(&s, Some(port)))
                .and_then(|s| match data {
                    Some(_) => scaffold::set_service_data_layer(&s, data),
                    None => Ok(s),
                })
        })?;
        // The project schema records the service's own database (ADR 0055).
        record_service_datasource(&mut changes, root, name)
    });
    let schema = match staged {
        Ok(schema) => schema,
        Err(err) => {
            eprintln!("seiva: {err}\n\x20 nothing was changed");
            return ExitCode::FAILURE;
        }
    };
    if dry_run {
        let created: Vec<String> = files.iter().map(|f| f.path.clone()).collect();
        let project = std::fs::read_to_string(root.join("seiva.toml"))
            .ok()
            .and_then(|m| scaffold::project_name(&m))
            .unwrap_or_else(|| "<project>".to_owned());
        print_dry_run(
            &created,
            &[
                "Cargo.toml (workspace members)".to_owned(),
                format!("modules/{name}/module.toml (mode = \"service\", port = {port})"),
                format!(
                    "schema/{project}.schema (datasource {name}, read from {})",
                    scaffold::module_database_env(name)
                ),
            ],
        );
        return ExitCode::SUCCESS;
    }
    if let Err(err) = changes.commit() {
        eprintln!("seiva: {err}");
        return ExitCode::FAILURE;
    }
    format_rust(root, files.iter().map(|f| f.path.clone()));

    let env = scaffold::module_database_env(name);
    println!("Split module `{name}` into a service. Created apps/{name}-service (mounts only `{name}`), registered it in the workspace and set mode = \"service\" and port = {port} in modules/{name}/module.toml.");
    println!(
        "It OWNS its data: `apps/{name}-service/compose.yaml` brings it up with its own `{name}-db`, read from {env} — recorded as `datasource {name}` in {schema} (microservices decentralized data). {}",
        if service_persists(root, name, data) {
            scaffold::persisted_service_note(name)
        } else {
            scaffold::service_data_note(name, layer)
        }
    );
    println!("Run the microservice: `seiva start --service {name}` (http://127.0.0.1:{port}). The monolith still serves `{name}` too; `seiva service remove {name}` undoes this.");
    ExitCode::SUCCESS
}

/// Every `Cargo.toml` of a generated project: the workspace root, the apps and
/// the module crates.
fn project_manifests(root: &Path) -> Vec<PathBuf> {
    let mut out = vec![root.join("Cargo.toml")];
    let children = |dir: PathBuf| -> Vec<PathBuf> {
        std::fs::read_dir(dir)
            .map(|e| e.filter_map(Result::ok).map(|e| e.path()).collect())
            .unwrap_or_default()
    };
    for app in children(root.join("apps")) {
        out.push(app.join("Cargo.toml"));
    }
    out.push(root.join("shared/kernel/Cargo.toml"));
    for module in children(root.join("modules")) {
        // A lite module is one crate (ADR 0058); a layered one has a crate per layer.
        out.push(module.join("Cargo.toml"));
        for layer in children(module) {
            out.push(layer.join("Cargo.toml"));
        }
    }
    out.retain(|p| p.is_file());
    out.sort();
    out
}

/// The framework root a workspace manifest's managed `[patch.crates-io]` names,
/// when that root is **not** a framework checkout — a dead patch, which fails
/// `cargo build` on the whole project. `None` when there is no managed section,
/// or when it points at a real checkout (see [`is_framework_checkout`]).
fn dead_framework_patch(manifest: &str) -> Option<String> {
    let root = scaffold::framework_patch_root(manifest)?;
    (!is_framework_checkout(Path::new(&root))).then_some(root)
}

/// The workspace manifest with its managed `[patch.crates-io]` brought in line
/// with `source`, and the line that reports the change. `None` when it is right.
///
/// `upgrade` moves the requirements to this binary's version, so the patch has to
/// move with them: a CLI installed from git may ask for a version crates.io does
/// not have. A patch to a checkout somebody works in is always kept, and so is one
/// the user wrote.
fn repair_framework_patch(manifest: &str, source: &FrameworkSource) -> Option<(String, String)> {
    let dead = dead_framework_patch(manifest);
    let path = scaffold::framework_patch_root(manifest);
    let rev = scaffold::framework_patch_rev(manifest);
    let in_cache = path
        .as_deref()
        .is_some_and(|p| cargo_git_revision(Path::new(p)).is_some());

    // A live checkout, or a framework developer's binary: only a dead path goes.
    let keeps_live = matches!(source, FrameworkSource::Checkout(_)) || !in_cache;
    if let (Some(checkout), None, true) = (&path, &dead, keeps_live) {
        // The checkout moved on to the four crates and the section did not.
        let moved_on = Path::new(checkout).join("crates/seiva-core/Cargo.toml");
        if !scaffold::framework_patch_is_former(manifest) || !moved_on.is_file() {
            return None;
        }
        return Some((
            scaffold::strip_framework_patch(manifest)?
                + &scaffold::workspace_patch_section(checkout),
            format!("Cargo.toml: `[patch.crates-io]` names the crates `{checkout}` has now"),
        ));
    }
    if rev.is_some() && matches!(source, FrameworkSource::Checkout(_)) {
        return None;
    }

    let had_patch = path.is_some() || rev.is_some();
    let base = if had_patch {
        scaffold::strip_framework_patch(manifest)?
    } else {
        manifest.to_owned()
    };
    let why = match (&dead, &path) {
        (Some(dead), _) => format!(
            "it pointed at `{dead}`, which is not a framework checkout, and no project \
             carrying it can build"
        ),
        (None, Some(path)) => format!("it pointed at `{path}`, which only this machine has"),
        (None, None) => "the framework now comes from crates.io".to_owned(),
    };
    match source {
        FrameworkSource::Git(wanted) => {
            // A `[patch.crates-io]` of the user's own: a second table is invalid TOML.
            if rev.as_ref() == Some(wanted) || (!had_patch && has_crates_io_patch(manifest)) {
                return None;
            }
            Some((
                base + &scaffold::workspace_git_patch_section(wanted),
                format!("Cargo.toml: `[patch.crates-io]` takes the framework from git, revision {wanted}"),
            ))
        }
        FrameworkSource::Registry | FrameworkSource::Checkout(_) if had_patch => Some((
            base,
            format!("Cargo.toml: `[patch.crates-io]` removed — {why}"),
        )),
        FrameworkSource::Registry | FrameworkSource::Checkout(_) => None,
    }
}

/// Whether a manifest already has a `[patch.crates-io]` table, whoever wrote it.
fn has_crates_io_patch(manifest: &str) -> bool {
    manifest
        .lines()
        .any(|line| line.trim_start().starts_with("[patch.crates-io"))
}

/// The Rust files of the crate at `dir`: what cargo compiles, not `target` nor a crate
/// nested in it.
fn crate_sources(dir: &Path) -> Vec<PathBuf> {
    let mut out = vec![dir.join("build.rs")];
    let mut dirs: Vec<PathBuf> = ["src", "tests", "benches", "examples"]
        .map(|d| dir.join(d))
        .into();
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if entry.file_type().is_ok_and(|t| t.is_dir()) {
                if !path.join("Cargo.toml").is_file() {
                    dirs.push(path);
                }
            } else if path.extension().is_some_and(|e| e == "rs") {
                out.push(path);
            }
        }
    }
    out.retain(|p| p.is_file());
    out.sort();
    out
}

/// Whether `file` is the `facade` or the `application` of a lite module, which are
/// modules of one crate there: `modules/<m>/src/facade.rs`, or a file under it.
fn is_pure_file(root: &Path, file: &Path) -> bool {
    let Ok(inside) = file.strip_prefix(root.join("modules")) else {
        return false;
    };
    let mut parts = inside.iter().skip(1).filter_map(|part| part.to_str());
    parts.next() == Some("src")
        && parts
            .next()
            .is_some_and(|layer| matches!(layer.trim_end_matches(".rs"), "facade" | "application"))
}

/// `seiva upgrade [--dry-run]`.
fn upgrade(dry_run: bool) -> ExitCode {
    let root = Path::new(".");
    let Ok(manifest) = std::fs::read_to_string(root.join("seiva.toml")) else {
        eprintln!(
            "seiva: no seiva.toml here — run this inside a project (see `seiva project new`)."
        );
        return ExitCode::FAILURE;
    };
    // (path, new contents) to write, and one line per change to report.
    let mut writes: Vec<(PathBuf, String)> = Vec::new();
    let mut changes: Vec<String> = Vec::new();

    let (new_manifest, manifest_changes) = scaffold::upgrade_seiva_toml(&manifest);
    if !manifest_changes.is_empty() {
        writes.push((root.join("seiva.toml"), new_manifest.clone()));
        changes.extend(manifest_changes);
    }

    let mut requirements = 0;
    let mut leftovers: Vec<String> = Vec::new();
    let workspace_manifest = root.join("Cargo.toml");
    let source = framework_source();
    let mut adapter = None;
    for path in project_manifests(root) {
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let shown = path
            .strip_prefix(root)
            .unwrap_or(&path)
            .display()
            .to_string();
        // The crates that became modules (ADR 0061): the paths, then the dependencies,
        // which depend on what the sources name.
        let layer = path.parent().and_then(Path::file_name);
        let pure = path.starts_with(root.join("modules"))
            && layer.is_some_and(|l| l == "facade" || l == "application");
        let mut sources = Vec::new();
        let mut rewritten = 0;
        for file in crate_sources(path.parent().unwrap_or(root)) {
            let Ok(old) = std::fs::read_to_string(&file) else {
                continue;
            };
            let mut moved = migrate::source(&old, pure || is_pure_file(root, &file));
            for (line, krate) in migrate::leftovers(&moved, "//", true) {
                let file = file.strip_prefix(root).unwrap_or(&file).display();
                leftovers.push(format!("{file}:{line}: `{}`", krate.replace('-', "_")));
            }
            if moved != old {
                // The imports sort differently now. Format only what was formatted.
                if rustfmt_text(&old) == old {
                    moved = rustfmt_text(&moved);
                }
                rewritten += 1;
                writes.push((file, moved.clone()));
            }
            sources.push(moved);
        }
        if rewritten > 0 {
            let dir = path.parent().unwrap_or(root);
            changes.push(format!(
                "{}: {rewritten} source file(s) moved to the paths of `seiva` and `seiva-core`",
                dir.strip_prefix(root).unwrap_or(dir).display()
            ));
        }
        let (text, replaced) = migrate::manifest(&text, migrate::Uses::of(&sources, pure));
        if !replaced.is_empty() {
            changes.push(format!(
                "{shown}: {} replaced by `seiva` and `seiva-core`, with the features they need",
                replaced.join(", ")
            ));
        }
        requirements += replaced.len();
        let (mut new, n) = scaffold::upgrade_framework_requirements(&text);
        if n > 0 {
            requirements += n;
            changes.push(format!(
                "{shown}: {n} framework requirement(s) set to \"{}\"",
                scaffold::FRAMEWORK_VERSION
            ));
        }
        // A project generated before 0.3.0 by a CLI installed from crates.io
        // carries a `[patch.crates-io]` pointing INTO the registry, where there
        // is no framework checkout: `cargo build` refuses the project before it
        // compiles a line (`patch location … does not contain packages matching
        // 'seiva'`). This is the one place that can still save such a project,
        // so the dead section goes here; one that really does name a checkout
        // stays, because a framework developer depends on it.
        // The same goes for a patch into cargo's git cache, and for a project that
        // needs one now (see `repair_framework_patch`).
        let mut patched = false;
        if path == workspace_manifest {
            if let Some((repaired, change)) = repair_framework_patch(&new, &source) {
                new = repaired;
                changes.push(change);
                patched = true;
            } else if matches!(source, FrameworkSource::Git(_))
                && has_crates_io_patch(&new)
                && scaffold::framework_patch_rev(&new).is_none()
                && scaffold::framework_patch_root(&new).is_none()
            {
                eprintln!(
                    "seiva: Cargo.toml has a `[patch.crates-io]` of your own, left alone. This \
                     `seiva` was installed from git: if \"{}\" is not on crates.io, add to it:\n{}",
                    scaffold::FRAMEWORK_VERSION,
                    source
                        .patch_section()
                        .unwrap_or_default()
                        .lines()
                        .filter(|line| line.starts_with("seiva"))
                        .collect::<Vec<_>>()
                        .join("\n")
                );
            }
        }
        // The workspace manifest comes first, so its patch is settled by now.
        if path == workspace_manifest {
            adapter = scaffold::AdapterSource::of_project(&new);
        } else if let Some(moved) = adapter
            .as_ref()
            .and_then(|source| scaffold::retarget_adapter(&new, source))
        {
            new = moved;
            patched = true;
            changes.push(format!(
                "{shown}: `seiva-persistence` comes from where the project takes `seiva`"
            ));
        }
        for (line, krate) in migrate::leftovers(&new, "#", false) {
            leftovers.push(format!("{shown}:{line}: `{krate}`"));
        }
        if n > 0 || patched || !replaced.is_empty() {
            writes.push((path, new));
        }
    }

    // Services split before ports existed all listened on the monolith's port.
    let project_port = scaffold::project_port(&new_manifest);
    let mut taken = split_service_ports(root);
    let mut modules: Vec<String> = std::fs::read_dir(root.join("modules"))
        .map(|e| {
            e.filter_map(Result::ok)
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    modules.sort();
    for module in modules {
        let service = root.join(scaffold::service_member_path(&module));
        let toml_path = root.join(format!("modules/{module}/module.toml"));
        let Ok(module_toml) = std::fs::read_to_string(&toml_path) else {
            continue;
        };
        if !service.is_dir() || scaffold::module_port(&module_toml).is_some() {
            continue;
        }
        let Some(port) = scaffold::next_service_port(project_port, &taken) else {
            eprintln!("seiva: no free port left for `{module}`.");
            return ExitCode::FAILURE;
        };
        taken.push(port);
        match scaffold::set_module_port(&module_toml, Some(port)) {
            Ok(text) => writes.push((toml_path, text)),
            Err(err) => {
                eprintln!("seiva: modules/{module}/module.toml: {err}");
                return ExitCode::FAILURE;
            }
        }
        for file in ["compose.yaml", "Delonixfile"] {
            let path = service.join(file);
            if let Ok(text) = std::fs::read_to_string(&path) {
                let moved =
                    scaffold::retarget_service_port(&text, scaffold::DEFAULT_HTTP_PORT, port);
                if moved != text {
                    writes.push((path, moved));
                }
            }
        }
        changes.push(format!(
            "{module}-service: port {port} (module.toml, compose.yaml, Delonixfile)"
        ));
    }

    // The project schema (ADR 0055): Seiva's descriptor of the project's
    // databases and module namespaces, for every data layer. Recreated when it
    // is missing, made explicit when it predates the `url`, completed with the
    // namespaces and split datasources the manifests say exist.
    if scaffold::project_kind(&new_manifest).hosts_modules() {
        if let Some(project) = scaffold::project_name(&new_manifest) {
            let relative = format!("schema/{project}.schema");
            let path = root.join(&relative);
            let existing = match std::fs::read_to_string(&path) {
                Ok(text) => Some(Some(text)),
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => Some(None),
                Err(err) => {
                    eprintln!("seiva: reading {relative}: {err} (left alone)");
                    None
                }
            };
            if let Some(existing) = existing {
                let (modules, split) = schema_inventory(root, &new_manifest);
                let layer = scaffold::project_data_layer(&new_manifest);
                let (schema, schema_changes) =
                    scaffold::repair_project_schema(existing.as_deref(), layer, &modules, &split);
                if !schema_changes.is_empty() {
                    changes.extend(schema_changes.iter().map(|c| format!("{relative}: {c}")));
                    writes.push((path, schema));
                }
            }
        }
    }

    if !leftovers.is_empty() {
        eprintln!(
            "seiva: these still name crates that are modules of `seiva` or `seiva-core` now, \
             and are left for you (ADR 0061, and the table in the CHANGELOG):"
        );
        for leftover in &leftovers {
            eprintln!("  {leftover}");
        }
    }
    if changes.is_empty() {
        println!("seiva upgrade: the project is already up to date.");
        return ExitCode::SUCCESS;
    }
    if dry_run {
        println!("Dry run — nothing written. `seiva upgrade` would:");
        for change in &changes {
            println!("  {change}");
        }
        return ExitCode::SUCCESS;
    }
    for (path, text) in &writes {
        if let Some(dir) = path.parent() {
            if let Err(err) = std::fs::create_dir_all(dir) {
                eprintln!("seiva: creating {}: {err}", dir.display());
                return ExitCode::FAILURE;
            }
        }
        if let Err(err) = std::fs::write(path, text) {
            eprintln!("seiva: writing {}: {err}", path.display());
            return ExitCode::FAILURE;
        }
    }
    println!("seiva upgrade: done.");
    for change in &changes {
        println!("  {change}");
    }
    if requirements > 0 {
        println!("Run `cargo update` to refresh Cargo.lock, then `seiva check`.");
    }
    ExitCode::SUCCESS
}

/// The ports the project's split services already hold (`port` in each
/// `modules/*/module.toml`), so a new split never reuses one.
fn split_service_ports(root: &Path) -> Vec<u16> {
    let Ok(entries) = std::fs::read_dir(root.join("modules")) else {
        return Vec::new();
    };
    entries
        .filter_map(Result::ok)
        .filter_map(|e| std::fs::read_to_string(e.path().join("module.toml")).ok())
        .filter_map(|toml| scaffold::module_port(&toml))
        .collect()
}

/// The files under `dir`, relative to `root`, sorted.
fn files_under(root: &Path, dir: &Path) -> std::io::Result<Vec<String>> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(dir)? {
            let entry = entry?;
            // `file_type` does not follow a link: a linked directory is one entry.
            if entry.file_type()?.is_dir() {
                stack.push(entry.path());
            } else {
                let path = entry.path();
                let path = path.strip_prefix(root).unwrap_or(&path);
                out.push(path.to_string_lossy().into_owned());
            }
        }
    }
    out.sort();
    Ok(out)
}

/// `source` as `rustfmt` prints it, or as given when it cannot run.
fn rustfmt_text(source: &str) -> String {
    use std::io::Write;
    use std::process::Stdio;
    let formatted = || -> Option<String> {
        let mut child = std::process::Command::new("rustfmt")
            .args(["--edition", "2021"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        child.stdin.take()?.write_all(source.as_bytes()).ok()?;
        let out = child.wait_with_output().ok()?;
        out.status
            .success()
            .then(|| String::from_utf8(out.stdout).ok())
            .flatten()
    };
    formatted().unwrap_or_else(|| source.to_owned())
}

/// Whether the service on disk is still exactly what `seiva service add` generates:
/// deleting it then loses nothing, as the same command brings it back.
fn service_is_as_generated(root: &Path, name: &str, on_disk: &[String]) -> bool {
    let Ok(module_toml) = std::fs::read_to_string(root.join(format!("modules/{name}/module.toml")))
    else {
        return false;
    };
    let Some(port) = scaffold::module_port(&module_toml) else {
        return false;
    };
    let shape = scaffold::module_shape(&module_toml);
    let Ok(generated) = service_files(
        root,
        name,
        port,
        shape,
        scaffold::service_data_layer(&module_toml),
    ) else {
        return false;
    };
    on_disk.iter().all(|path| {
        let Some(file) = generated.iter().find(|f| f.path == *path) else {
            return false;
        };
        std::fs::read_to_string(root.join(path)).is_ok_and(|text| {
            text == file.contents || (path.ends_with(".rs") && text == rustfmt_text(&file.contents))
        })
    })
}

/// Why deleting `dir` would lose work for good, or `None` when git has all of it.
/// An ignored file counts: git cannot bring that back either.
fn unsaved_work(root: &Path, dir: &str) -> Option<String> {
    let status = std::process::Command::new("git")
        .args([
            "status",
            "--porcelain",
            "--ignored",
            "--untracked-files=all",
            "--",
            dir,
        ])
        .current_dir(root)
        .output();
    match status {
        Ok(out) if out.status.success() => {
            let changed = String::from_utf8_lossy(&out.stdout).trim_end().to_owned();
            (!changed.is_empty()).then(|| format!("it has changes git does not hold:\n{changed}"))
        }
        _ => Some("the project is not in a git repository, so nothing could bring it back".into()),
    }
}

/// `seiva service remove <name>`: fold a module's service back into the
/// monolith — remove `apps/<name>-service`, drop its workspace member and reset
/// `mode = "library"`. The module itself (its five crates) is untouched and keeps
/// serving inside the monolith. A no-op reports so rather than failing. A service
/// the developer changed is only deleted when git holds it, or with `allow_dirty`.
fn module_merge(name: &str, dry_run: bool, allow_dirty: bool) -> ExitCode {
    if let Err(err) = scaffold::validate_name(name) {
        eprintln!("seiva: {err}");
        return ExitCode::FAILURE;
    }
    let root = Path::new(".");
    if !root.join("seiva.toml").is_file() {
        eprintln!(
            "seiva: no seiva.toml here — run this inside a project (see `seiva project new`)."
        );
        return ExitCode::FAILURE;
    }
    let member = scaffold::service_member_path(name);
    let service_dir = root.join(&member);
    if !service_dir.exists() {
        eprintln!("seiva: `{name}` is not split (no apps/{name}-service). Nothing to merge.");
        return ExitCode::from(64);
    }
    let files = match files_under(root, &service_dir) {
        Ok(files) => files,
        Err(err) => {
            eprintln!("seiva: reading {}: {err}", service_dir.display());
            return ExitCode::FAILURE;
        }
    };

    // The edits first, all of them: a manifest that cannot be edited must stop this
    // before the service is gone.
    let mut changes = staged::Staged::default();
    let mut edited = vec!["Cargo.toml (workspace members)".to_owned()];
    if let Err(err) = changes.edit(root.join("Cargo.toml"), |s| {
        Ok(scaffold::remove_app_member(s, &member))
    }) {
        eprintln!("seiva: {err}\n\x20 nothing was changed");
        return ExitCode::FAILURE;
    }
    // Best-effort: the module may predate the mode key.
    let module_toml = root.join(format!("modules/{name}/module.toml"));
    if changes
        .edit(module_toml, |s| {
            scaffold::set_module_mode(s, "library")
                .and_then(|s| scaffold::set_module_port(&s, None))
                .and_then(|s| scaffold::set_service_data_layer(&s, None))
        })
        .is_ok()
    {
        edited.push(format!("modules/{name}/module.toml (mode = \"library\")"));
    }
    // Its own database leaves the project schema with it (ADR 0055).
    let project = std::fs::read_to_string(root.join("seiva.toml"))
        .ok()
        .and_then(|m| scaffold::project_name(&m));
    if let Some(project) = project {
        let schema = format!("schema/{project}.schema");
        if changes
            .edit(root.join(&schema), |s| {
                Ok(scaffold::remove_service_datasource(s, name))
            })
            .is_ok()
        {
            edited.push(format!("{schema} (datasource {name})"));
        }
    }

    let at_risk = if service_is_as_generated(root, name, &files) {
        None
    } else {
        unsaved_work(root, &member)
    };
    if dry_run {
        println!("Dry run — nothing written.");
        for path in &files {
            println!("  remove  {path}");
        }
        for path in &edited {
            println!("  edit    {path}");
        }
        if let Some(why) = at_risk {
            println!("note: this would need --allow-dirty — {why}");
        }
        return ExitCode::SUCCESS;
    }
    if let (Some(why), false) = (at_risk, allow_dirty) {
        eprintln!(
            "seiva: {member} was changed since it was generated, and {why}\n\
             \x20 commit it first, or delete it anyway with --allow-dirty"
        );
        return ExitCode::from(64);
    }
    if let Err(err) = changes.commit() {
        eprintln!("seiva: {err}");
        return ExitCode::FAILURE;
    }
    if let Err(err) = std::fs::remove_dir_all(&service_dir) {
        eprintln!(
            "seiva: the project no longer uses {member}, but removing it failed: {err}\n\
             \x20 delete the directory by hand"
        );
        return ExitCode::FAILURE;
    }

    println!("Merged `{name}` back into the monolith: removed apps/{name}-service and its `datasource {name}` from the project schema, reset mode = \"library\" and freed its port. The module still serves inside apps/<project>-api.");
    ExitCode::SUCCESS
}

/// `seiva ext add <name>`: integrate an optional extension into the composition
/// root (ADR 0010). Explicit and idempotent; executes no install script. On a
/// project without the managed anchors it prints the exact patch and reports the
/// integration as pending instead of guessing.
fn ext_add(name: &str) -> ExitCode {
    let root = Path::new(".");
    if !root.join("seiva.toml").is_file() {
        eprintln!(
            "seiva: no seiva.toml here — run this inside a project (see `seiva project new`)."
        );
        return ExitCode::FAILURE;
    }
    let ext = match scaffold::extension_manifest(name) {
        Some(ext) => ext,
        None => {
            eprintln!(
                "seiva: unknown extension `{name}`. Known: console-admin.\n       \
                 A third-party extension ships a `seiva-extension.toml`; wire it with the\n       \
                 independent `dx` tool, or add the dependency and its mount by hand."
            );
            return ExitCode::from(64);
        }
    };

    let seiva = match std::fs::read_to_string(root.join("seiva.toml")) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("seiva: reading seiva.toml: {e}");
            return ExitCode::FAILURE;
        }
    };
    let Some(project) = scaffold::project_name(&seiva) else {
        eprintln!("seiva: could not read [project] name from seiva.toml");
        return ExitCode::FAILURE;
    };
    let app_dir = root.join(format!("apps/{project}-api"));
    let cargo_path = app_dir.join("Cargo.toml");
    let main_path = app_dir.join("src/main.rs");

    let (Ok(cargo), Ok(main)) = (
        std::fs::read_to_string(&cargo_path),
        std::fs::read_to_string(&main_path),
    ) else {
        return ext_add_manual(&ext, "the composition root was not found where expected");
    };

    // Compute BOTH edits before writing either: a missing anchor must leave the
    // project untouched and fall back to a manual patch, never half-applied.
    let new_cargo = scaffold::add_extension_to_app_manifest(&cargo, &ext);
    let new_main = scaffold::mount_extension_in_main(&main, &ext);
    let (Ok(new_cargo), Ok(new_main)) = (new_cargo, new_main) else {
        return ext_add_manual(&ext, "this project has no managed extension anchors");
    };

    let unchanged = new_cargo == cargo && new_main == main;
    let mut changes = staged::Staged::default();
    changes.write(cargo_path, new_cargo);
    changes.write(main_path, new_main);
    if let Err(err) = changes.commit() {
        eprintln!("seiva: {err}");
        return ExitCode::FAILURE;
    }

    if unchanged {
        println!("`{name}` is already integrated — nothing to do.");
    } else {
        println!(
            "Added `{name}` to `{project}-api` ({}). Recompile to serve it: `cargo build` (or `seiva start`).",
            ext.summary
        );
    }
    ExitCode::SUCCESS
}

/// Prints the exact manual patch for an extension and reports integration as
/// pending — the fallback for a project the CLI does not recognise as a managed
/// composition root. Returns a distinct exit code so scripts can detect it.
fn ext_add_manual(ext: &scaffold::ExtensionManifest, why: &str) -> ExitCode {
    eprintln!(
        "seiva: {why}; integration is PENDING.\n\n\
         Apply this by hand:\n\n\
         1. In the composition root's Cargo.toml, add this to the features of `seiva`:\n\
         \x20      \"{feature}\"\n\n\
         2. In its `main.rs`, before `let app = router_with_modules(...);`:\n\
         \x20      {mount}\n\n\
         3. Recompile (`cargo build`). The feature alone does not mount\n\
         \x20   routes — the mount statement is what wires it, explicitly.",
        feature = ext.feature,
        mount = ext.mount_stmt,
    );
    ExitCode::from(65)
}

fn lint() -> ExitCode {
    // Silence is not success: outside a project this used to report "nothing to
    // check" and exit 0, so a CI job in the wrong directory was green for ever.
    if !Path::new("seiva.toml").is_file() {
        eprintln!(
            "seiva: no seiva.toml here — run this inside a project (see `seiva project new`)."
        );
        return ExitCode::FAILURE;
    }
    if run_lint() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

/// The architecture lint, printed as `seiva lint` prints it; `true` when clean.
fn run_lint() -> bool {
    // CLI stays thin: scan the project and let the library decide. Run from the
    // project root; module manifests live at `modules/<name>/module.toml`.
    let root = std::path::Path::new(".");
    match seiva_cli::lint::lint_project(root) {
        Ok(report) if report.modules_checked == 0 && report.is_clean() => {
            println!("seiva lint: no modules found under ./modules (nothing to check).");
            true
        }
        Ok(report) if report.is_clean() => {
            println!(
                "seiva lint: contract check passed for {} module(s).",
                report.modules_checked
            );
            true
        }
        Ok(report) => {
            eprintln!(
                "seiva lint: {} contract violation(s) across {} module(s):",
                report.violations.len(),
                report.modules_checked
            );
            for violation in &report.violations {
                eprintln!(
                    "  [{}] {}: {}",
                    violation.rule, violation.module, violation.message
                );
            }
            false
        }
        Err(err) => {
            eprintln!("seiva lint: {err}");
            false
        }
    }
}

/// One step of `seiva check`.
#[derive(Debug, PartialEq, Eq)]
enum CheckStep {
    /// `cargo <args>`.
    Cargo(&'static str, Vec<&'static str>),
    /// The architecture lint (`seiva lint`).
    Lint,
    /// The schema against the Rust rows and the migrations (`seiva schema check`).
    Schema,
    /// The committed `openapi.json` against what the binary emits now.
    OpenapiDrift,
}

/// The steps `seiva check` runs, in order. Pure, so the plan is tested.
fn check_plan(
    no_test: bool,
    fix: bool,
    has_openapi_snapshot: bool,
    has_structure: bool,
) -> Vec<CheckStep> {
    let mut steps = vec![
        if fix {
            CheckStep::Cargo("fmt", vec!["fmt", "--all"])
        } else {
            CheckStep::Cargo("fmt", vec!["fmt", "--all", "--check"])
        },
        CheckStep::Cargo(
            "clippy",
            vec![
                "clippy",
                "--workspace",
                "--all-targets",
                "--",
                "-D",
                "warnings",
            ],
        ),
        CheckStep::Lint,
    ];
    if has_structure {
        steps.push(CheckStep::Schema);
    }
    if has_openapi_snapshot {
        steps.push(CheckStep::OpenapiDrift);
    }
    if !no_test {
        steps.push(CheckStep::Cargo("test", vec!["test", "--workspace"]));
    }
    steps
}

/// Whether the committed `openapi.json` matches the document `app` emits now
/// (compared as JSON, so formatting does not count).
fn openapi_is_current(app: &str) -> bool {
    let committed = std::fs::read_to_string("openapi.json")
        .ok()
        .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok());
    let Some(committed) = committed else {
        eprintln!("seiva check: openapi.json is not valid JSON.");
        return false;
    };
    let Ok(current) = project_openapi_json(app) else {
        return false;
    };
    match serde_json::from_str::<serde_json::Value>(current.trim()) {
        Ok(current) if current == committed => true,
        Ok(_) => {
            eprintln!(
                "seiva check: openapi.json is stale — the facades changed. Regenerate it with \
                 `seiva openapi > openapi.json` and review the diff."
            );
            false
        }
        Err(err) => {
            eprintln!("seiva check: `{app}` did not print an OpenAPI document: {err}");
            false
        }
    }
}

/// `seiva check [--no-test] [--fix]`.
fn check(no_test: bool, fix: bool) -> ExitCode {
    let manifest = match std::fs::read_to_string("seiva.toml") {
        Ok(manifest) => manifest,
        Err(_) => {
            eprintln!(
                "seiva: no seiva.toml here — run this inside a project (see `seiva project new`)."
            );
            return ExitCode::FAILURE;
        }
    };
    let app = scaffold::project_name(&manifest).map(|n| format!("{n}-api"));
    let steps = check_plan(
        no_test,
        fix,
        Path::new("openapi.json").is_file(),
        schema_sync::is_tracked(Path::new("."), &manifest),
    );
    let mut results: Vec<(String, bool)> = Vec::new();
    for step in &steps {
        let (label, ok) = match step {
            CheckStep::Cargo(label, args) => {
                note!("seiva check: cargo {} ...", args.join(" "));
                let ok = std::process::Command::new("cargo")
                    .args(args)
                    .traced()
                    .status()
                    .is_ok_and(|s| s.success());
                ((*label).to_owned(), ok)
            }
            CheckStep::Lint => ("lint".to_owned(), run_lint()),
            CheckStep::Schema => ("schema".to_owned(), schema_sync::check()),
            CheckStep::OpenapiDrift => (
                "openapi".to_owned(),
                app.as_deref().is_some_and(openapi_is_current),
            ),
        };
        results.push((label, ok));
    }
    let failed = results.iter().filter(|(_, ok)| !ok).count();
    println!();
    for (label, ok) in &results {
        println!("  {:<8} {}", label, if *ok { "ok" } else { "FAILED" });
    }
    if failed == 0 {
        println!("seiva check: all {} steps passed.", results.len());
        ExitCode::SUCCESS
    } else {
        println!("seiva check: {failed} of {} steps failed.", results.len());
        ExitCode::FAILURE
    }
}

/// Builds the OpenAPI 3.1 document for the built-in demonstration facade as a
/// JSON string.
///
/// `compact` chooses the single-line form; otherwise the JSON is pretty-printed.
/// The document's `info.version` is the framework version, so the served
/// contract tracks the installed `seiva`.
#[cfg(feature = "demo")]
fn builtin_openapi_json(compact: bool) -> String {
    use seiva::openapi::{openapi_document, ApiInfo};
    let info = ApiInfo {
        title: "Seiva API (built-in demonstration facade)".to_string(),
        version: seiva::VERSION.to_string(),
    };
    let document = openapi_document(info, &cli_facades());
    if compact {
        serde_json::to_string(&document).expect("a serde_json::Value always serialises")
    } else {
        serde_json::to_string_pretty(&document).expect("a serde_json::Value always serialises")
    }
}

/// Reads a single line from STDIN, stripping the trailing newline (CR/LF).
#[cfg(feature = "demo")]
fn read_password_line() -> std::io::Result<String> {
    let mut line = String::new();
    std::io::stdin().read_line(&mut line)?;
    Ok(line.trim_end_matches(['\r', '\n']).to_string())
}

/// `seiva openapi`: prints the OpenAPI 3.1 document. Inside a project (a
/// `seiva.toml` is present) it documents **that project's** facades by building
/// and running the composition root with `SEIVA_EMIT=openapi` — which emits the
/// document from the modules linked into the binary, then exits. Outside a
/// project it falls back to the built-in demonstration facade (only in a build
/// with the `demo` feature; a published binary has no demonstration facade).
fn openapi(compact: bool) -> ExitCode {
    match std::fs::read_to_string("seiva.toml") {
        Ok(manifest) => match scaffold::project_name(&manifest) {
            Some(name) => emit_project_openapi(&name, compact),
            None => {
                eprintln!("seiva: seiva.toml has no `[project] name`.");
                ExitCode::FAILURE
            }
        },
        Err(_) => {
            #[cfg(feature = "demo")]
            {
                eprintln!(
                    "seiva: no project here — documenting the built-in demonstration facade. \
                     Run inside a project (see `seiva project new`) to document your own."
                );
                println!("{}", builtin_openapi_json(compact));
                ExitCode::SUCCESS
            }
            #[cfg(not(feature = "demo"))]
            {
                let _ = compact;
                eprintln!(
                    "seiva: no project here. Run `seiva openapi` inside a project to document \
                     its facades (see `seiva project new`). This build has no demonstration \
                     facade; build with `--features demo` for one."
                );
                ExitCode::FAILURE
            }
        }
    }
}

/// Applies the project's seed data (ADR 0022) by building and running the
/// composition root with `SEIVA_SEED=1`, so every module loads its `seed/` CSV
/// through an idempotent upsert; with `--demo`, also each module's `demo/` data
/// through the facade. The binary exits before serving. Mirrors `emit_project_openapi`
/// (which runs the same binary with `SEIVA_EMIT`), reusing the one boot wiring.
fn db_seed(demo: bool) -> ExitCode {
    let manifest = match std::fs::read_to_string("seiva.toml") {
        Ok(contents) => contents,
        Err(_) => {
            eprintln!(
                "seiva: no seiva.toml here — run this inside a project (see `seiva project new`)."
            );
            return ExitCode::FAILURE;
        }
    };
    let name = match scaffold::project_name(&manifest) {
        Some(name) => name,
        None => {
            eprintln!("seiva: seiva.toml has no `[project] name`.");
            return ExitCode::FAILURE;
        }
    };
    let app = format!("{name}-api");
    eprintln!(
        "seiva: building `{app}` to apply seed{} ...",
        if demo { " + demo" } else { "" }
    );
    let mut command = std::process::Command::new("cargo");
    command
        .args(["run", "--quiet", "--bin", &app])
        .env("SEIVA_SEED", "1");
    if demo {
        // Force demo even outside dev, as the flag promises.
        command.env("SEIVA_LOAD_DEMO", "1");
    }
    match command.traced().status() {
        Ok(status) if status.success() => ExitCode::SUCCESS,
        Ok(status) => ExitCode::from(u8::try_from(status.code().unwrap_or(1)).unwrap_or(1)),
        Err(error) => {
            eprintln!("seiva: failed to run `{app}`: {error}");
            ExitCode::FAILURE
        }
    }
}

/// Builds and runs `apps/<name>-api` with `SEIVA_EMIT=openapi` to print the
/// project's own OpenAPI document (from its linked modules). Build output goes to
/// stderr (inherited); only the document reaches stdout, so it is pipeable.
fn emit_project_openapi(name: &str, compact: bool) -> ExitCode {
    let json = match project_openapi_json(&format!("{name}-api")) {
        Ok(json) => json,
        Err(code) => return code,
    };
    if compact {
        // Re-serialise compactly; fall back to the raw pretty output on any error.
        match serde_json::from_str::<serde_json::Value>(json.trim()) {
            Ok(value) => println!(
                "{}",
                serde_json::to_string(&value).unwrap_or_else(|_| json.to_string())
            ),
            Err(_) => print!("{json}"),
        }
    } else {
        print!("{json}");
    }
    ExitCode::SUCCESS
}

/// Why running `app` with `SEIVA_EMIT` would not print a contract document, if
/// it would not. Pure: the caller reads the manifest and the app's `main.rs`.
///
/// Only the `api` composition root implements the `SEIVA_EMIT` branch — the
/// `worker`, `gateway` and `event` templates do not (measured: 3 mentions in
/// `app_main_rs`, 0 in the other three). Their binaries run until SIGTERM, so
/// `seiva routes` and `seiva openapi` used to **hang for ever** on three of the
/// four kinds, after printing only «building `wk-api` to read this project's
/// facades ...». Measured on a `worker` project from the published 0.3.0 CLI:
/// killed at 120 s with no output, the app process still looping.
///
/// A split service emits: it is a module of an `api` project and its template
/// carries the branch.
/// Prints why `app` cannot emit a contract and answers `true`, or answers
/// `false` when it can. The disk half of [`emit_refusal`]: every command that
/// runs a composition root with `SEIVA_EMIT` (`openapi`, `routes`, `check`,
/// `proto`) asks this first, so none of them can hang on a binary that never
/// returns.
fn refuse_if_cannot_emit(app: &str) -> bool {
    let manifest = std::fs::read_to_string("seiva.toml").unwrap_or_default();
    let main_rs = std::fs::read_to_string(format!("apps/{app}/src/main.rs")).ok();
    match emit_refusal(
        scaffold::project_kind(&manifest),
        app.ends_with("-service"),
        app,
        main_rs.as_deref(),
    ) {
        Some(reason) => {
            eprintln!("seiva: {reason}");
            true
        }
        None => false,
    }
}

fn emit_refusal(
    kind: scaffold::ProjectKind,
    split_service: bool,
    app: &str,
    main_rs: Option<&str>,
) -> Option<String> {
    if !split_service && !kind.hosts_modules() {
        return Some(format!(
            "a `{}` project emits no contract — only an `api` project hosts facades \
             (ADR 0024), and this one's binary runs until SIGTERM, so reading it would \
             hang instead of printing anything.",
            kind.as_str()
        ));
    }
    // An `api` project generated before the branch existed would hang the same way.
    match main_rs {
        Some(source) if !source.contains("SEIVA_EMIT") => Some(format!(
            "apps/{app}/src/main.rs does not read `SEIVA_EMIT`, so running it would hang \
             instead of printing the contract. Copy the `SEIVA_EMIT` branch from a project \
             created by this version (`seiva project new`)."
        )),
        _ => None,
    }
}

/// Builds and runs `app` with `SEIVA_EMIT=openapi` and returns the document it
/// prints. Cargo's and the app's stderr pass through, so a build error shows.
fn project_openapi_json(app: &str) -> Result<String, ExitCode> {
    // Ask BEFORE building: the binary of a kind that does not emit never
    // returns, and `cargo run` would wait for it until the user gives up.
    if refuse_if_cannot_emit(app) {
        return Err(ExitCode::FAILURE);
    }
    note!("seiva: building `{app}` to read this project's facades ...");
    let output = match std::process::Command::new("cargo")
        .args(["run", "--quiet", "--bin", app])
        .env("SEIVA_EMIT", "openapi")
        .stderr(std::process::Stdio::inherit())
        .traced()
        .output()
    {
        Ok(output) => output,
        Err(error) => {
            eprintln!("seiva: failed to run `{app}`: {error}");
            return Err(ExitCode::FAILURE);
        }
    };
    if !output.status.success() {
        eprintln!("seiva: `{app}` exited with {}", output.status);
        return Err(ExitCode::from(1));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// One row of `seiva routes`.
#[derive(Debug, PartialEq, Eq)]
struct RouteRow {
    method: String,
    path: String,
    /// The facade operation (`operationId`), or what a framework route is for.
    operation: String,
    /// The permission the route requires, or `public`.
    access: String,
    /// `module` (a facade operation) or `framework` (health, contract, docs).
    source: &'static str,
}

/// The routes the framework mounts on every HTTP service, next to the modules'.
/// The contract and docs pages answer `404` when `expose_docs` is off.
const FRAMEWORK_ROUTES: &[(&str, &str)] = &[
    ("/health/live", "liveness probe"),
    ("/health/ready", "readiness probe"),
    ("/openapi.json", "OpenAPI document"),
    ("/docs", "Swagger UI"),
    ("/redoc", "ReDoc"),
    ("/scalar", "Scalar"),
];

/// The rows `seiva routes` prints, from an OpenAPI document: every operation
/// (sorted by path, then method), then the framework's routes. Pure.
fn route_rows(doc: &serde_json::Value) -> Vec<RouteRow> {
    const METHODS: &[&str] = &["get", "post", "put", "patch", "delete", "head", "options"];
    let mut rows = Vec::new();
    if let Some(paths) = doc.get("paths").and_then(serde_json::Value::as_object) {
        for (path, item) in paths {
            for method in METHODS {
                let Some(op) = item.get(*method) else {
                    continue;
                };
                rows.push(RouteRow {
                    method: method.to_uppercase(),
                    path: path.clone(),
                    operation: op
                        .get("operationId")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or("")
                        .to_owned(),
                    access: op
                        .get("x-seiva-requires")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or("public")
                        .to_owned(),
                    source: "module",
                });
            }
        }
    }
    rows.sort_by(|a, b| (&a.path, &a.method).cmp(&(&b.path, &b.method)));
    rows.extend(FRAMEWORK_ROUTES.iter().map(|(path, what)| RouteRow {
        method: "GET".to_owned(),
        path: (*path).to_owned(),
        operation: (*what).to_owned(),
        access: "public".to_owned(),
        source: "framework",
    }));
    rows
}

/// The rows as the JSON array `seiva routes --json` prints. Pure.
fn route_json(rows: &[RouteRow]) -> serde_json::Value {
    rows.iter()
        .map(|r| {
            serde_json::json!({
                "method": r.method,
                "path": r.path,
                "operation": r.operation,
                "access": r.access,
                "source": r.source,
            })
        })
        .collect()
}

/// Renders the rows as an aligned table with a header. Pure.
fn route_table(rows: &[RouteRow]) -> String {
    let width = |f: fn(&RouteRow) -> &str, head: &str| {
        rows.iter()
            .map(|r| f(r).len())
            .chain([head.len()])
            .max()
            .unwrap_or(0)
    };
    let (wm, wp, wa) = (
        width(|r| &r.method, "METHOD"),
        width(|r| &r.path, "PATH"),
        width(|r| &r.access, "ACCESS"),
    );
    let mut out = format!(
        "{:wm$}  {:wp$}  {:wa$}  OPERATION\n",
        "METHOD", "PATH", "ACCESS"
    );
    for r in rows {
        out.push_str(&format!(
            "{:wm$}  {:wp$}  {:wa$}  {}\n",
            r.method, r.path, r.access, r.operation
        ));
    }
    out
}

/// The OpenAPI document of the project here, or of a split module's service:
/// the monolith (`<name>-api`) or `apps/<module>-service`, built and run with
/// `SEIVA_EMIT=openapi`.
fn project_openapi_doc(service: Option<&str>) -> Result<serde_json::Value, ExitCode> {
    let manifest = match std::fs::read_to_string("seiva.toml") {
        Ok(manifest) => manifest,
        Err(_) => {
            eprintln!(
                "seiva: no seiva.toml here — run this inside a project (see `seiva project new`)."
            );
            return Err(ExitCode::FAILURE);
        }
    };
    let app = match service {
        Some(module) => {
            if let Err(err) = scaffold::validate_name(module) {
                eprintln!("seiva: {err}");
                return Err(ExitCode::FAILURE);
            }
            if !Path::new(&scaffold::service_member_path(module)).is_dir() {
                eprintln!("seiva: `{module}` is not split (no apps/{module}-service).");
                return Err(ExitCode::FAILURE);
            }
            format!("{module}-service")
        }
        None => match scaffold::project_name(&manifest) {
            Some(name) => format!("{name}-api"),
            None => {
                eprintln!("seiva: seiva.toml has no `[project] name`.");
                return Err(ExitCode::FAILURE);
            }
        },
    };
    let text = project_openapi_json(&app)?;
    let doc: serde_json::Value = match serde_json::from_str(text.trim()) {
        Ok(doc) => doc,
        Err(err) => {
            eprintln!("seiva: `{app}` did not print an OpenAPI document: {err}");
            return Err(ExitCode::FAILURE);
        }
    };
    Ok(doc)
}

/// `seiva routes [--json] [--service <module>]`.
fn routes(json: bool, service: Option<&str>) -> ExitCode {
    let doc = match project_openapi_doc(service) {
        Ok(doc) => doc,
        Err(code) => return code,
    };
    let rows = route_rows(&doc);
    if json {
        match serde_json::to_string_pretty(&route_json(&rows)) {
            Ok(out) => println!("{out}"),
            Err(err) => {
                eprintln!("seiva: {err}");
                return ExitCode::FAILURE;
            }
        }
    } else {
        print!("{}", route_table(&rows));
    }
    ExitCode::SUCCESS
}

/// `seiva client generate [--lang typescript] [--out <path>] [--service <module>]`.
fn client_generate(out: &Path, service: Option<&str>) -> ExitCode {
    let doc = match project_openapi_doc(service) {
        Ok(doc) => doc,
        Err(code) => return code,
    };
    let source = client_ts::typescript_client(&doc);
    if out == Path::new("-") {
        print!("{source}");
        return ExitCode::SUCCESS;
    }
    if let Some(dir) = out.parent().filter(|d| !d.as_os_str().is_empty()) {
        if let Err(err) = std::fs::create_dir_all(dir) {
            eprintln!("seiva: cannot create {}: {err}", dir.display());
            return ExitCode::FAILURE;
        }
    }
    if let Err(err) = std::fs::write(out, &source) {
        eprintln!("seiva: cannot write {}: {err}", out.display());
        return ExitCode::FAILURE;
    }
    let operations = source.matches("    return this.#request<").count();
    note!(
        "seiva: wrote {} ({operations} operation{}).",
        out.display(),
        if operations == 1 { "" } else { "s" }
    );
    ExitCode::SUCCESS
}

/// `seiva generate operation <module> <name> [--dry-run]`.
fn generate_operation(module: &str, op: &str, dry_run: bool) -> ExitCode {
    if !Path::new("seiva.toml").is_file() {
        eprintln!(
            "seiva: no seiva.toml here — run this inside a project (see `seiva project new`)."
        );
        return ExitCode::FAILURE;
    }
    if scaffold::operation::ROUTED_NAMES.contains(&op) {
        eprintln!(
            "seiva: `{op}` is routed by the controller itself (`create`, `get`, `list`); \
             an operation needs another name (e.g. `archive`)."
        );
        return ExitCode::from(64);
    }
    let shape = std::fs::read_to_string(format!("modules/{module}/module.toml"))
        .map(|toml| scaffold::module_shape(&toml))
        .unwrap_or_default();
    // Both shapes (ADR 0058): the same edit, in the three layer crates or in a
    // lite module's three layer files.
    let paths = scaffold::operation_paths_for_shape(module, shape);
    let mut texts = Vec::with_capacity(3);
    for path in &paths {
        match std::fs::read_to_string(path) {
            Ok(text) => texts.push(text),
            Err(err) => {
                eprintln!("seiva: reading {path}: {err} (is `{module}` a module of this project?)");
                return ExitCode::from(64);
            }
        }
    }
    let files = scaffold::OperationFiles {
        facade: texts.remove(0),
        application: texts.remove(0),
        interface: texts.remove(0),
    };
    let out = match scaffold::add_operation_for_shape(module, op, &files, shape) {
        Ok(out) => out,
        Err(err) => {
            eprintln!("seiva: {err}");
            return ExitCode::from(64);
        }
    };
    if dry_run {
        print_dry_run(&[], &paths);
        return ExitCode::SUCCESS;
    }
    let mut changes = staged::Staged::default();
    for (path, text) in paths
        .iter()
        .zip([out.facade, out.application, out.interface])
    {
        changes.write(PathBuf::from(path), text);
    }
    if let Err(err) = changes.commit() {
        eprintln!("seiva: {err}");
        return ExitCode::FAILURE;
    }
    for path in &paths {
        println!("  edit    {path}");
    }
    format_rust(Path::new("."), paths.iter().cloned());
    let trait_name = scaffold::facade_trait_name(module);
    println!(
        "\nAdded `{op}` to the `{trait_name}` facade: `POST` on its resource, guarded by \
         `{module}.{op}`.\nNext: give `{}Request` its fields, implement the use case in \
         the application, and grant `{module}.{op}` to the callers that need it.",
        scaffold::facade_trait_name(op)
    );
    ExitCode::SUCCESS
}

/// `seiva start`: runs the project's `apps/<name>-api` server in development,
/// with hot-reload when `cargo watch` is available.
///
/// Resolves the project name from `seiva.toml` (so the app crate is
/// `<name>-api`), sets `APP_ENV=development`, and execs cargo. With `cargo watch`
/// installed it rebuilds-and-restarts on change (the FastAPI `--reload`
/// equivalent); without it, a plain `cargo run` plus a hint to install it.
/// The line `seiva start` prints about where the app can be reached.
///
/// A `worker` or an `event` project has **no HTTP surface** (ADR 0024) — the
/// generated composition root says so in its first comment, and
/// `ProjectKind::serves_http` has always known it (the Delonixfile and the
/// compose mapping read it). `seiva start` did not ask: it printed
/// «serving on http://127.0.0.1:8080» for a worker too, and measured on a
/// project generated by the published 0.3.0 CLI, `/health/live`, `/openapi.json`
/// and `/` all answered `000` — connection refused, because nothing listens.
/// Someone following the CLI's own «Next: cd wk && seiva start» reads a URL that
/// cannot answer.
///
/// A split service always serves: it is a module of an `api` project. Pure.
fn start_banner(kind: scaffold::ProjectKind, split_service: bool, addr: Option<&str>) -> String {
    if !split_service && !kind.serves_http() {
        return format!(
            "seiva: a `{}` project has no HTTP surface (ADR 0024) — the work loop \
             runs until SIGTERM.",
            kind.as_str()
        );
    }
    match addr {
        Some(addr) => format!("seiva: serving on http://{addr}"),
        None => "seiva: the address comes from SEIVA_HTTP_ADDR/PORT in your environment".to_owned(),
    }
}

/// Why `seiva start` will not try `addr`, or `None` when it is free.
///
/// Without this the CLI printed «serving on http://127.0.0.1:8080», then spent a
/// whole `cargo build` — minutes, on a first build — and died with the server's
/// own `{"level":"ERROR", ... "failed to bind the HTTP listener: Address already
/// in use (os error 98)"}`. The address is knowable before anything is compiled,
/// and a busy port is the single most ordinary way a first run fails. Pure:
/// `in_use` is measured by [`addr_in_use`].
fn busy_addr_refusal(addr: &str, in_use: bool) -> Option<String> {
    if !in_use {
        return None;
    }
    let port = addr.rsplit(':').next().unwrap_or(addr);
    Some(format!(
        "seiva: {addr} is already in use — something else is listening there, so the app would \
         compile and then fail to bind.\n\
         \x20 see what holds it: ss -ltnp 'sport = :{port}'\n\
         \x20 or serve somewhere else: seiva start --port <n>"
    ))
}

/// Whether `addr` is taken, measured by binding it and dropping the listener at
/// once. Only "address in use" counts: a permission error, or an address this
/// machine cannot bind at all, is the server's to report with its own context.
fn addr_in_use(addr: &str) -> bool {
    matches!(
        std::net::TcpListener::bind(addr),
        Err(error) if error.kind() == std::io::ErrorKind::AddrInUse
    )
}

fn start(watch: bool, no_watch: bool, port: Option<u16>, service: Option<&str>) -> ExitCode {
    let manifest = match std::fs::read_to_string("seiva.toml") {
        Ok(contents) => contents,
        Err(_) => {
            eprintln!(
                "seiva: no seiva.toml here — run this inside a project (see `seiva project new`)."
            );
            return ExitCode::FAILURE;
        }
    };
    let name = match scaffold::project_name(&manifest) {
        Some(name) => name,
        None => {
            eprintln!("seiva: seiva.toml has no `[project] name`.");
            return ExitCode::FAILURE;
        }
    };
    let (app, configured_port) = match service {
        None => (format!("{name}-api"), scaffold::project_port(&manifest)),
        Some(module) => {
            if let Err(err) = scaffold::validate_name(module) {
                eprintln!("seiva: {err}");
                return ExitCode::FAILURE;
            }
            if !Path::new(&scaffold::service_member_path(module)).is_dir() {
                eprintln!(
                    "seiva: `{module}` is not split (no apps/{module}-service). \
                     Give it a service first with `seiva service add {module}`."
                );
                return ExitCode::FAILURE;
            }
            let module_toml = std::fs::read_to_string(format!("modules/{module}/module.toml"))
                .unwrap_or_default();
            match scaffold::module_port(&module_toml) {
                Some(port) => (format!("{module}-service"), port),
                None => {
                    // Split before ports existed: say so rather than clash with
                    // the monolith on its port.
                    eprintln!(
                        "seiva: modules/{module}/module.toml has no `port` (split by an older \
                         seiva). Add `port = <n>` under [module], or pass `--port`."
                    );
                    if port.is_none() {
                        return ExitCode::FAILURE;
                    }
                    (format!("{module}-service"), 0)
                }
            }
        }
    };
    let addr = start_addr(
        port,
        std::env::var_os(HTTP_ADDR_ENV).is_some(),
        std::env::var_os("PORT").is_some(),
        configured_port,
    );

    let kind = scaffold::project_kind(&manifest);
    let serves_http = service.is_some() || kind.serves_http();
    // Measure the address BEFORE the build: `cargo run` compiles the whole
    // project and only then binds, so a busy port used to cost a full build and
    // surface as a raw JSON error line, under a URL this command had already
    // promised. See `busy_addr_refusal`.
    if serves_http {
        if let Some(addr) = addr.as_deref() {
            if let Some(refusal) = busy_addr_refusal(addr, addr_in_use(addr)) {
                eprintln!("{refusal}");
                return ExitCode::FAILURE;
            }
        }
    }

    let hot_reload = match resolve_reload(watch, no_watch, has_cargo_watch()) {
        Ok(reload) => reload,
        Err(message) => {
            eprintln!("seiva: {message}");
            return ExitCode::FAILURE;
        }
    };
    if !hot_reload && !no_watch {
        eprintln!(
            "seiva: `cargo watch` not found — running without hot-reload \
             (install it with `cargo install cargo-watch`, or pass `--no-watch`)."
        );
    }
    let (program, args) = start_plan(&app, hot_reload);
    say!(
        "seiva: starting `{app}` in development{} ...",
        if hot_reload { " with hot-reload" } else { "" }
    );

    let mut command = std::process::Command::new(&program);
    command.args(&args).env("APP_ENV", "development");
    say!("{}", start_banner(kind, service.is_some(), addr.as_deref()));
    if serves_http {
        if let Some(addr) = &addr {
            command.env(HTTP_ADDR_ENV, addr);
        }
        if !dev_token::provider_is_configured(std::env::vars_os().map(|(name, _)| name)) {
            let root = std::env::current_dir().unwrap_or_default();
            match dev_token::server_env(&root) {
                Ok(vars) => {
                    command.envs(vars);
                    say!(
                        "seiva: guarded routes accept: \
                         -H \"Authorization: Bearer $(seiva token)\""
                    );
                }
                Err(err) => eprintln!("seiva: `seiva token` will not work: {err}"),
            }
        }
    } else if port.is_some() {
        note!(
            "seiva: `--port` has no effect on a `{}` project — it serves nothing.",
            kind.as_str()
        );
    }
    match hand_over(command.traced()) {
        Ok(code) => code,
        Err(error) => {
            eprintln!("seiva: failed to launch `{program}`: {error}");
            ExitCode::FAILURE
        }
    }
}

/// `seiva token [--permission <p>]... [--subject <s>] [--tenant <t>] [--service <m>]`.
fn token(
    mut permissions: Vec<String>,
    subject: &str,
    tenant: Option<&str>,
    service: Option<&str>,
) -> ExitCode {
    if !Path::new("seiva.toml").is_file() {
        eprintln!(
            "seiva: no seiva.toml here — run this inside a project (see `seiva project new`)."
        );
        return ExitCode::FAILURE;
    }
    if dev_token::provider_is_configured(std::env::vars_os().map(|(name, _)| name)) {
        eprintln!(
            "seiva: SEIVA_OIDC_* is set, so `seiva start` trusts your identity provider and \
             not this project's development key. Get a token from the provider, or unset them."
        );
        return ExitCode::from(64);
    }
    if permissions.is_empty() {
        let doc = match project_openapi_doc(service) {
            Ok(doc) => doc,
            Err(code) => return code,
        };
        permissions = route_rows(&doc)
            .into_iter()
            .map(|row| row.access)
            .filter(|access| access != "public")
            .collect();
        permissions.sort();
        permissions.dedup();
    }
    let root = std::env::current_dir().unwrap_or_default();
    match dev_token::mint(&root, subject, tenant, &permissions) {
        Ok(token) => {
            println!("{token}");
            note!(
                "seiva: for `{subject}`, {} hours, on a server run by `seiva start`: {}.",
                dev_token::LIFETIME.as_secs() / 3600,
                if permissions.is_empty() {
                    "no permission (no route requires one)".to_owned()
                } else {
                    permissions.join(", ")
                }
            );
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("seiva: {err}");
            ExitCode::FAILURE
        }
    }
}

/// The variable the Seiva server reads its bind address from first.
const HTTP_ADDR_ENV: &str = "SEIVA_HTTP_ADDR";

/// The `SEIVA_HTTP_ADDR` that `seiva start` sets, or `None` to leave the
/// environment alone. `--port` always wins; otherwise an address the developer
/// already exported (`SEIVA_HTTP_ADDR` or `PORT`) is respected; otherwise the
/// configured port. Loopback only: `start` is for local development, and the
/// container images bind 0.0.0.0 themselves. Pure, so the policy is tested.
fn start_addr(
    flag: Option<u16>,
    env_has_addr: bool,
    env_has_port: bool,
    configured: u16,
) -> Option<String> {
    match flag {
        Some(port) => Some(format!("127.0.0.1:{port}")),
        None if env_has_addr || env_has_port => None,
        None => Some(format!("127.0.0.1:{configured}")),
    }
}

/// Quotes `arg` for `sh` with single quotes, so a task's appended arguments
/// arrive as written. Pure.
fn sh_quote(arg: &str) -> String {
    if !arg.is_empty()
        && arg
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_./=:,@%+".contains(c))
    {
        return arg.to_owned();
    }
    format!("'{}'", arg.replace('\'', r"'\''"))
}

/// `seiva task [NAME] [-- ARGS]`.
fn task(name: Option<&str>, args: &[String]) -> ExitCode {
    let Ok(manifest) = std::fs::read_to_string("seiva.toml") else {
        eprintln!(
            "seiva: no seiva.toml here — run this inside a project (see `seiva project new`)."
        );
        return ExitCode::FAILURE;
    };
    let tasks = scaffold::project_tasks(&manifest);
    let Some(name) = name else {
        if tasks.is_empty() {
            println!("No tasks: add them under [tasks] in seiva.toml, e.g. seed = \"cargo run -- seed\".");
        } else {
            let width = tasks.iter().map(|(n, _)| n.len()).max().unwrap_or(0);
            for (task, command) in &tasks {
                println!("  {task:<width$}  {command}");
            }
        }
        return ExitCode::SUCCESS;
    };
    let Some((_, command)) = tasks.iter().find(|(n, _)| n == name) else {
        let known: Vec<&str> = tasks.iter().map(|(n, _)| n.as_str()).collect();
        eprintln!(
            "seiva: no task `{name}` in seiva.toml [tasks]{}.",
            if known.is_empty() {
                String::new()
            } else {
                format!(" (known: {})", known.join(", "))
            }
        );
        return ExitCode::from(64);
    };
    let mut line = command.clone();
    for arg in args {
        line.push(' ');
        line.push_str(&sh_quote(arg));
    }
    eprintln!("seiva task {name}: {}", dsn::redact(&line));
    match hand_over(
        std::process::Command::new("sh")
            .arg("-c")
            .arg(task_script(&line, on_path))
            .traced(),
    ) {
        Ok(code) => code,
        Err(err) => {
            eprintln!("seiva: failed to run `sh`: {err}");
            ExitCode::FAILURE
        }
    }
}

/// What `sh -c` is given for a task. A line that is one program is run with `exec`, so
/// that the program, and not a shell above it, gets the signal that stops the task: some
/// shells do that by themselves, and `sh` on Ubuntu does not. Any other line is left alone,
/// because there `exec` would drop the rest of it or fail.
fn task_script(line: &str, is_program: impl Fn(&str) -> bool) -> String {
    /// Built into the shell, where they may differ from the program of the same name.
    const BUILTINS: &[&str] = &[
        "[", "cd", "command", "echo", "exec", "false", "kill", "printf", "pwd", "test", "time",
        "true", "umask", "wait",
    ];
    let program = line.split_whitespace().next().unwrap_or_default();
    let one_command = !line.contains([';', '&', '|', '(', ')', '`', '\n']);
    if one_command && !BUILTINS.contains(&program) && is_program(program) {
        format!("exec {line}")
    } else {
        line.to_owned()
    }
}

/// Whether `program` is a file the shell would find: a path, or a name on `PATH`.
fn on_path(program: &str) -> bool {
    if program.contains('/') {
        return Path::new(program).is_file();
    }
    !program.is_empty()
        && std::env::var_os("PATH")
            .is_some_and(|path| std::env::split_paths(&path).any(|dir| dir.join(program).is_file()))
}

/// `seiva expand [ARGS]`: runs `cargo expand ARGS`, so a developer sees the code
/// the Seiva macros generate. A missing `cargo-expand` is named with its install
/// command instead of failing inside cargo.
/// Whether a root `Cargo.toml` is a virtual workspace manifest: it declares a
/// `[workspace]` and no `[package]` of its own, so no code lives at that path.
/// Pure. `[workspace.package]` and `[package.metadata]` are not those sections.
fn manifest_is_virtual(contents: &str) -> bool {
    let declares = |section: &str| {
        contents
            .lines()
            .any(|line| line.trim_start().starts_with(section))
    };
    declares("[workspace]") && !declares("[package]")
}

/// Whether `args` already point `cargo expand` at something. `-p x`, `-pfoo`,
/// `--package x`, `--package=x` and an explicit `--manifest-path` all count; so
/// does `--bin`/`--lib`/`--example`/`--test`, which cargo resolves to a package.
fn expand_is_targeted(args: &[String]) -> bool {
    args.iter().any(|arg| {
        matches!(
            arg.as_str(),
            "-p" | "--package" | "--manifest-path" | "--bin" | "--lib" | "--example" | "--test"
        ) || arg.starts_with("--package=")
            || arg.starts_with("--manifest-path=")
            || (arg.starts_with("-p") && arg.len() > 2)
    })
}

/// Why `seiva expand` will not hand the job to `cargo expand`, or `None` when it
/// can.
///
/// A Seiva project's root `Cargo.toml` is **always** a virtual workspace
/// manifest, so a bare `seiva expand` could only ever answer with cargo's own
/// `error: manifest path \`…/Cargo.toml\` is a virtual manifest, but this command
/// requires running against an actual package in this workspace` — measured rc 1
/// in every generated project, of every kind. «Virtual manifest» says nothing to
/// someone who typed the command to see what the macros do, and the way out is
/// never mentioned. The command's own `--help` only ever shows `-p` forms.
///
/// Pure. `project` is `None` outside a Seiva project, where this says nothing:
/// another workspace's layout is not ours to explain.
fn expand_refusal(
    virtual_root: bool,
    targeted: bool,
    project: Option<&str>,
    modules: &[String],
) -> Option<String> {
    let project = project?;
    if targeted || !virtual_root {
        return None;
    }
    let where_the_macros_are = match modules.first() {
        Some(module) => format!(
            "\n\x20 what `#[seiva::facade]` writes:  seiva expand -p {module}-facade\
             \n\x20 what `#[seiva::controller]` writes:  seiva expand -p {module}-interface"
        ),
        None => "\n\x20 this project has no module yet: seiva module new <name>".to_owned(),
    };
    Some(format!(
        "seiva: `cargo expand` needs a package, and this project's root Cargo.toml is a virtual \
         workspace manifest — it carries no code of its own, so there is nothing there to \
         expand.{where_the_macros_are}\n\
         \x20 the composition root:  seiva expand -p {project}-api"
    ))
}

fn expand(args: &[String]) -> ExitCode {
    if !has_cargo_subcommand("expand") {
        eprintln!(
            "seiva: `cargo expand` not found — install it with `cargo install cargo-expand`."
        );
        return ExitCode::FAILURE;
    }
    // Ask before delegating: the root manifest of a Seiva project carries no
    // package, so cargo could only answer «virtual manifest». See
    // `expand_refusal`.
    let seiva_toml = std::fs::read_to_string("seiva.toml").unwrap_or_default();
    if let Some(refusal) = expand_refusal(
        manifest_is_virtual(&std::fs::read_to_string("Cargo.toml").unwrap_or_default()),
        expand_is_targeted(args),
        scaffold::project_name(&seiva_toml).as_deref(),
        &scaffold::registered_modules(&seiva_toml),
    ) {
        eprintln!("{refusal}");
        return ExitCode::from(64);
    }
    match std::process::Command::new("cargo")
        .arg("expand")
        .args(args)
        .traced()
        .status()
    {
        Ok(status) if status.success() => ExitCode::SUCCESS,
        Ok(status) => ExitCode::from(u8::try_from(status.code().unwrap_or(1)).unwrap_or(1)),
        Err(error) => {
            eprintln!("seiva: failed to launch `cargo expand`: {error}");
            ExitCode::FAILURE
        }
    }
}

/// Decides whether `start` runs with hot-reload, given the `--watch`/`--no-watch`
/// flags and whether `cargo watch` is available. Pure, so the policy is
/// unit-tested: `--no-watch` wins (plain run); `--watch` requires `cargo watch`
/// (an error names how to install it); with neither, reload is auto-detected.
fn resolve_reload(
    watch: bool,
    no_watch: bool,
    cargo_watch_available: bool,
) -> Result<bool, String> {
    if no_watch {
        return Ok(false);
    }
    if watch && !cargo_watch_available {
        return Err(
            "`--watch` needs `cargo watch` — install it with `cargo install cargo-watch`, \
             or run without `--watch`."
                .to_owned(),
        );
    }
    Ok(watch || cargo_watch_available)
}

/// The command and arguments `start` runs, split out as a pure function so both
/// branches (hot-reload and plain) are unit-tested without spawning a process.
fn start_plan(app: &str, has_cargo_watch: bool) -> (String, Vec<String>) {
    if has_cargo_watch {
        (
            "cargo".to_owned(),
            vec![
                "watch".to_owned(),
                "-x".to_owned(),
                format!("run --bin {app}"),
            ],
        )
    } else {
        (
            "cargo".to_owned(),
            vec!["run".to_owned(), "--bin".to_owned(), app.to_owned()],
        )
    }
}

/// Whether `cargo watch` is available (so `start` can offer hot-reload).
fn has_cargo_watch() -> bool {
    has_cargo_subcommand("watch")
}

/// Whether `cargo <name>` is installed (it answers `--version`).
fn has_cargo_subcommand(name: &str) -> bool {
    std::process::Command::new("cargo")
        .args([name, "--version"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .traced()
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

/// The DORM CLI binary `seiva db` delegates to. `SEIVA_DORM_BIN` overrides it
/// (so a locally built `dorm` can be used without installing); otherwise `dorm`
/// is resolved from `PATH`.
fn dorm_bin() -> String {
    std::env::var("SEIVA_DORM_BIN").unwrap_or_else(|_| "dorm".to_owned())
}

/// The command and arguments `seiva db pull` runs. Pure, so the delegation is
/// unit-tested without spawning a process: a global `--dsn` (when given) precedes
/// the `db pull --out <path>` subcommand, matching the DORM CLI's argument shape.
fn db_pull_plan(dorm: &str, out: &str) -> (String, Vec<String>) {
    let args = ["db", "pull", "--out", out].map(str::to_owned).to_vec();
    (dorm.to_owned(), args)
}

/// `seiva db pull`: introspect an existing database into a schema file, by
/// delegating to the DORM CLI (`dorm db pull`). DORM is a separate product with
/// its own CLI, so Seiva orchestrates rather than linking it. Run inside a
/// project; the default output is `schema/<project>.pulled.schema` (a separate
/// file, so the managed `schema/<project>.schema` is never clobbered).
fn db_pull(out: Option<String>, dsn: Option<String>) -> ExitCode {
    let manifest = match std::fs::read_to_string("seiva.toml") {
        Ok(contents) => contents,
        Err(_) => {
            eprintln!(
                "seiva: no seiva.toml here — run this inside a project (see `seiva project new`)."
            );
            return ExitCode::FAILURE;
        }
    };
    let Some(name) = scaffold::project_name(&manifest) else {
        eprintln!("seiva: seiva.toml has no `[project] name`.");
        return ExitCode::FAILURE;
    };
    let out = out.unwrap_or_else(|| format!("schema/{name}.pulled.schema"));
    if let Err(err) = ensure_project_schema(Path::new("."), None) {
        eprintln!("seiva: warning — {err}");
    }

    // Non-DORM adapters introspect with their own tool (or not at all), never dorm.
    let layer = project_layer();
    if layer != scaffold::DataLayer::Dorm {
        if let Some(dsn) = &dsn {
            std::env::set_var("DATABASE_URL", dsn);
        }
        return run_db_plan(pull_plan(layer, &out), "pull");
    }

    let dorm = dorm_bin();
    let (program, args) = db_pull_plan(&dorm, &out);
    note!("seiva: introspecting via `{dorm} db pull` → {out} ...");
    match dorm_command_for(&program, dsn.as_deref())
        .args(&args)
        .traced()
        .status()
    {
        Ok(status) if status.success() => {
            println!(
                "Pulled the schema into `{out}`. Review it and fold each `model` into \
                 the owning module's `namespace` in schema/{name}.schema."
            );
            ExitCode::SUCCESS
        }
        Ok(status) => ExitCode::from(u8::try_from(status.code().unwrap_or(1)).unwrap_or(1)),
        Err(error) => {
            eprintln!(
                "seiva: could not run `{program}`: {error}\n\
                 seiva db pull needs the DORM CLI — install it (`cargo install dorm-cli`) \
                 or set SEIVA_DORM_BIN to its path."
            );
            ExitCode::FAILURE
        }
    }
}

/// The DORM CLI arguments for `seiva db studio`. Pure, so it is unit-tested: a
/// global `--dsn` (when given) precedes `studio`, then the optional `--port` and
/// the `--write` flag.
fn dorm_studio_args(port: Option<u16>, write: bool) -> Vec<String> {
    let mut args = vec!["studio".to_owned()];
    if let Some(port) = port {
        args.push("--port".to_owned());
        args.push(port.to_string());
    }
    if write {
        args.push("--write".to_owned());
    }
    args
}

/// `seiva db studio`: serve the data admin — browse (and, with `--write`, edit)
/// the database in a browser — by delegating to `dorm studio`. Native: it reads
/// the live schema and needs no project build, so it runs anywhere with a DSN
/// (`--dsn`, the schema's `datasource db`, or `DELONIX_ORM_DSN`). Serves on
/// 127.0.0.1 until interrupted.
fn db_studio(port: Option<u16>, write: bool, dsn: Option<String>) -> ExitCode {
    let layer = project_layer();
    if layer != scaffold::DataLayer::Dorm {
        return run_db_plan(studio_plan(layer), "studio");
    }
    let dorm = dorm_bin();
    let args = dorm_studio_args(port, write);
    eprintln!(
        "seiva: opening the data admin via `{dorm} studio`{} (Ctrl-C to stop) ...",
        if write {
            " (writes enabled)"
        } else {
            " (read-only)"
        }
    );
    match hand_over(dorm_command_for(&dorm, dsn.as_deref()).args(&args).traced()) {
        Ok(code) => code,
        Err(error) => {
            eprintln!(
                "seiva: could not run `{dorm}`: {error}\n\
                 seiva db studio needs the DORM CLI (set SEIVA_DORM_BIN or install dorm-cli)."
            );
            ExitCode::FAILURE
        }
    }
}

/// The directory the project's DORM data layer lives in (the DORM project
/// `seiva db dev`/`migrate` drive). Fixed as `data/` for this first cut.
const DORM_PROJECT_DIR: &str = "data";

/// A local DORM checkout to point the generated DORM project's interim
/// `[patch.crates-io]` at, until DORM publishes: `SEIVA_DORM_DIR` if set, else the
/// sibling `../DORM` beside the framework checkout, when it exists. `None` means
/// "assume DORM is published" (no patch written) — the real-user path.
fn dorm_checkout() -> Option<String> {
    if let Ok(dir) = std::env::var("SEIVA_DORM_DIR") {
        return Some(dir);
    }
    let sibling = Path::new(&framework_checkout()?).parent()?.join("DORM");
    sibling
        .is_dir()
        .then(|| sibling.to_string_lossy().into_owned())
}

/// Reads the `[project] name` from `seiva.toml`, or prints an error and returns
/// `None` when not in a project — the common guard for the `db` subcommands.
fn require_project() -> Option<String> {
    match std::fs::read_to_string("seiva.toml") {
        Ok(manifest) => match scaffold::project_name(&manifest) {
            Some(name) => {
                // Every `seiva db` command finds the project schema in place
                // (ADR 0055): a project that lacks it gets it written.
                if let Err(err) = ensure_project_schema(Path::new("."), None) {
                    eprintln!("seiva: warning — {err}");
                }
                Some(name)
            }
            None => {
                eprintln!("seiva: seiva.toml has no `[project] name`.");
                None
            }
        },
        Err(_) => {
            eprintln!(
                "seiva: no seiva.toml here — run this inside a project (see `seiva project new`)."
            );
            None
        }
    }
}

/// `seiva db init`: scaffold the project's DORM data layer under `data/` by
/// delegating to `dorm init`, then (until DORM publishes) point its
/// `[patch.crates-io]` at a local DORM checkout so it builds. Idempotent-ish:
/// refuses if the directory already exists (DORM's `init` does).
fn db_init(dir: Option<String>, backend: String) -> ExitCode {
    let Some(project) = require_project() else {
        return ExitCode::FAILURE;
    };
    let layer = project_layer();
    if layer != scaffold::DataLayer::Dorm {
        if dir.is_some() || backend != "postgres" {
            eprintln!(
                "seiva: --dir and --backend configure a DORM project; this project's data \
                 layer is `{}` (seiva.toml), so they are ignored.",
                layer.as_str()
            );
        }
        return run_db_plan(init_plan(layer), "init");
    }
    // Map the backend to the DORM feature to enable and the datasource provider.
    let (feature, provider): (Option<&str>, &str) = match backend.as_str() {
        "postgres" | "postgresql" => (None, "postgresql"),
        "mysql" | "mariadb" => (Some("mysql"), "mysql"),
        "sqlite" => (Some("sqlite"), "sqlite"),
        other => {
            eprintln!("seiva: unknown --backend `{other}` (expected postgres, mysql or sqlite).");
            return ExitCode::FAILURE;
        }
    };
    let dir = dir.unwrap_or_else(|| DORM_PROJECT_DIR.to_owned());
    if Path::new(&dir).exists() {
        eprintln!("seiva: `{dir}` already exists — the DORM data layer looks set up already.");
        return ExitCode::FAILURE;
    }
    let dorm = dorm_bin();
    note!("seiva: scaffolding the DORM data layer in `{dir}/` via `{dorm} init` ...");
    match std::process::Command::new(&dorm)
        .args(["init", &dir])
        .traced()
        .status()
    {
        Ok(status) if status.success() => {}
        Ok(status) => return ExitCode::from(u8::try_from(status.code().unwrap_or(1)).unwrap_or(1)),
        Err(error) => {
            eprintln!(
                "seiva: could not run `{dorm}`: {error}\n\
                 seiva db needs the DORM CLI — install it (`cargo install dorm-cli`) \
                 or set SEIVA_DORM_BIN."
            );
            return ExitCode::FAILURE;
        }
    }
    // The DORM project is its own cargo workspace, not a member of the Seiva
    // project's workspace (it has its own deps and, interim, its own patch). An
    // empty `[workspace]` table makes it a standalone root so the parent workspace
    // ignores it; otherwise cargo refuses the nested package.
    let checkout = dorm_checkout();
    if checkout.is_none() {
        eprintln!(
            "seiva: note — no local DORM checkout found (set SEIVA_DORM_DIR); \
             `{dir}` will resolve DORM from crates.io."
        );
    }
    let manifest = Path::new(&dir).join("Cargo.toml");
    if let Err(error) = finalize_dorm_manifest(&manifest, checkout.as_deref()) {
        eprintln!("seiva: warning — could not finalize `{dir}/Cargo.toml`: {error}");
    }
    // Enable the chosen backend's DORM feature on the data layer's `dorm-core`.
    if let Some(feature) = feature {
        if let Err(error) = enable_dorm_feature(&manifest, feature) {
            eprintln!("seiva: warning — could not enable the `{feature}` feature: {error}");
        }
    }
    // Make the DORM data layer track THIS project's schema from the start: write
    // `data/dorm.schema` from `schema/<project>.schema` (so the module namespaces
    // drive it, not DORM's default template), retarget the provider, regenerate.
    if let Err(error) = sync_dorm_schema(&project, &dir, provider) {
        eprintln!("seiva: warning — could not sync the project schema into `{dir}`: {error}");
    } else if let Err(code) = run_dorm_in(&dir, &["generate".to_owned()]) {
        return code;
    }
    let env = std::fs::read_to_string(format!("schema/{project}.schema"))
        .ok()
        .and_then(|s| scaffold::schema_datasource_env(&s, "db"))
        .unwrap_or_else(|| scaffold::DORM_DSN_ENV.to_owned());
    println!(
        "Set up the DORM data layer in `{dir}/` ({backend}) from schema/{project}.schema. \
         Add models with `seiva module new`, then `seiva db dev <name>` to \
         author+apply a migration (needs {env} for your {backend} database: the \
         variable `datasource db` names)."
    );
    ExitCode::SUCCESS
}

/// Enables a DORM feature (`mysql`/`sqlite`) on the data layer's `dorm-core`
/// dependency: rewrites `dorm-core = "x"` into `dorm-core = { version = "x",
/// features = ["<feature>"] }`. Idempotent-ish (no-op if a features list already
/// mentions it).
fn enable_dorm_feature(manifest: &Path, feature: &str) -> std::io::Result<()> {
    let cargo = std::fs::read_to_string(manifest)?;
    if cargo.contains(&format!("\"{feature}\"")) {
        return Ok(());
    }
    let re_target = "dorm-core = \"";
    let next = if let Some(start) = cargo.find(re_target) {
        let rest = &cargo[start + re_target.len()..];
        if let Some(end) = rest.find('"') {
            let version = &rest[..end];
            let replaced =
                format!("dorm-core = {{ version = \"{version}\", features = [\"{feature}\"] }}");
            cargo.replacen(&format!("dorm-core = \"{version}\""), &replaced, 1)
        } else {
            cargo
        }
    } else {
        cargo
    };
    std::fs::write(manifest, next)
}

/// Finalizes the generated DORM project's manifest so it builds nested inside a
/// Seiva project: appends an empty `[workspace]` table (making it a standalone
/// workspace root the parent ignores) and, when a local `checkout` is given, an
/// interim `[patch.crates-io]` redirecting every `dorm-* = "x"` dependency it
/// declares to `<checkout>/crates`.
fn finalize_dorm_manifest(manifest: &Path, checkout: Option<&str>) -> std::io::Result<()> {
    let mut out = std::fs::read_to_string(manifest)?;
    out.push_str(
        "\n# A standalone workspace root, so the parent Seiva workspace ignores this\n\
         # DORM data layer (it has its own deps and migrate binaries).\n\
         [workspace]\n",
    );
    if let Some(checkout) = checkout {
        out.push_str(
            "\n# INTERIM (seiva db init) — remove once DORM is published to crates.io.\n\
             [patch.crates-io]\n",
        );
        for line in out.clone().lines() {
            if let Some(name) = line.split('=').next().map(str::trim) {
                if name.starts_with("dorm-") && line.contains("= \"") {
                    out.push_str(&format!(
                        "{name} = {{ path = \"{checkout}/crates/{name}\" }}\n"
                    ));
                }
            }
        }
    }
    std::fs::write(manifest, out)
}

/// Writes the DORM data layer's `<dir>/dorm.schema` from the project's
/// `schema/<project>.schema`, adapted by [`scaffold::dorm_schema_from_project`]
/// (the module `namespace`s drive the data layer; the datasource URL, `@version`
/// and the `provider` are adjusted). Run before a migrate so new modules are
/// picked up.
fn sync_dorm_schema(project: &str, dir: &str, provider: &str) -> std::io::Result<()> {
    let src = std::fs::read_to_string(format!("schema/{project}.schema"))?;
    let dorm_schema = scaffold::dorm_schema_from_project(&src, provider);
    std::fs::write(Path::new(dir).join("dorm.schema"), dorm_schema)
}

/// The datasource `provider` recorded in an existing `<dir>/dorm.schema`, so a
/// re-sync (on `seiva db dev`) keeps the backend chosen at `seiva db init`.
/// Defaults to `postgresql` when absent.
fn dorm_provider_of(dir: &str) -> String {
    std::fs::read_to_string(Path::new(dir).join("dorm.schema"))
        .ok()
        .and_then(|s| {
            s.lines().find_map(|l| {
                l.trim()
                    .strip_prefix("provider = ")
                    .map(|v| v.trim().trim_matches('"').to_owned())
            })
        })
        .unwrap_or_else(|| "postgresql".to_owned())
}

/// Runs the DORM CLI with `args` inside the data-layer directory `dir`. Maps a
/// spawn failure or a non-zero exit to an `ExitCode` for the caller to return.
fn run_dorm_in(dir: &str, args: &[String]) -> Result<(), ExitCode> {
    let dorm = dorm_bin();
    match dorm_command(&dorm)
        .args(args)
        .current_dir(dir)
        .traced()
        .status()
    {
        Ok(status) if status.success() => Ok(()),
        Ok(status) => Err(ExitCode::from(
            u8::try_from(status.code().unwrap_or(1)).unwrap_or(1),
        )),
        Err(error) => {
            eprintln!(
                "seiva: could not run `{dorm}` in `{dir}`: {error}\n\
                 seiva db needs the DORM CLI (set SEIVA_DORM_BIN or install dorm-cli)."
            );
            Err(ExitCode::FAILURE)
        }
    }
}

/// A `Command` for a DORM tool, handed the project's database (ADR 0055). DORM
/// reads its DSN only from `DELONIX_ORM_DSN`; when the project schema's
/// `datasource db` names another variable (`DATABASE_URL` for a new project)
/// and it is set, its value is exported under DORM's name — the schema, not the
/// ORM, says where the project's database is. See [`scaffold::dorm_dsn_bridge`].
fn dorm_command(program: &str) -> std::process::Command {
    let mut command = std::process::Command::new(program);
    if let Some(dsn) = dorm_dsn() {
        command.env(scaffold::DORM_DSN_ENV, dsn);
    }
    command
}

/// The database a DORM tool reaches for this project: the one the schema's
/// `datasource db` names, else `DELONIX_ORM_DSN`.
fn dorm_dsn() -> Option<String> {
    let schema = std::fs::read_to_string("seiva.toml")
        .ok()
        .and_then(|m| scaffold::project_name(&m))
        .and_then(|p| std::fs::read_to_string(format!("schema/{p}.schema")).ok());
    scaffold::dorm_dsn_bridge(schema.as_deref(), |v| std::env::var(v).ok())
        .or_else(|| std::env::var(scaffold::DORM_DSN_ENV).ok())
}

/// [`dorm_command`] for the database `--dsn` names, when it was given. It travels in
/// the environment (DORM's own `--dsn` does no more than set this variable): an
/// argument would show its password to every user of the machine, through `ps`.
fn dorm_command_for(program: &str, dsn: Option<&str>) -> std::process::Command {
    let mut command = dorm_command(program);
    if let Some(dsn) = dsn {
        command.env(scaffold::DORM_DSN_ENV, dsn);
    }
    command
}

/// The DORM migrate arguments for a Seiva `db` action. Pure, so the mapping is
/// unit-tested: `dev` authors+applies the next migration (`migrate dev <name>`);
/// `deploy` applies the recorded chain (`migrate`, whose default is deploy).
fn dorm_migrate_args(action: &str, name: Option<&str>) -> Vec<String> {
    let mut args = vec!["migrate".to_owned()];
    if action == "dev" {
        args.push("dev".to_owned());
        args.push(name.unwrap_or("migration").to_owned());
    }
    args
}

/// The data layer the current project binds to (ADR 0030), read from
/// `seiva.toml`'s `[data] layer`. Outside a project (or on an unreadable manifest)
/// it falls back to DORM, so the DORM code path — which then reports "not in a
/// project" itself — stays the fallback.
fn project_layer() -> scaffold::DataLayer {
    std::fs::read_to_string("seiva.toml")
        .map(|manifest| scaffold::project_data_layer(&manifest))
        .unwrap_or(scaffold::DataLayer::Dorm)
}

/// `seiva db status`: which migrations the database has applied.
fn db_status() -> ExitCode {
    let layer = project_layer();
    if layer != scaffold::DataLayer::Dorm {
        if require_project().is_none() {
            return ExitCode::FAILURE;
        }
        return run_db_plan(status_plan(layer), "status");
    }
    let (_project, dir) = match require_data_layer() {
        Ok(ok) => ok,
        Err(code) => return code,
    };
    match run_dorm_in(&dir, &["migrate".to_owned(), "status".to_owned()]) {
        Ok(()) => ExitCode::SUCCESS,
        Err(code) => code,
    }
}

/// `seiva db rollback [--to V]`: undo applied migrations.
fn db_rollback(to: Option<&str>) -> ExitCode {
    let layer = project_layer();
    if layer != scaffold::DataLayer::Dorm {
        if require_project().is_none() {
            return ExitCode::FAILURE;
        }
        return run_db_plan(rollback_plan(layer, to), "rollback");
    }
    let Some(to) = to else {
        eprintln!(
            "seiva: DORM rolls back to a named version — pass `--to <version>` \
             (`seiva db status` lists them; `--to 0` undoes everything)."
        );
        return ExitCode::from(64);
    };
    let (_project, dir) = match require_data_layer() {
        Ok(ok) => ok,
        Err(code) => return code,
    };
    match run_dorm_in(&dir, &dorm_down_args(to)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(code) => code,
    }
}

/// `seiva db reset --yes`: drop the schema and re-apply every migration. Guarded
/// by [`reset_guard`] (`--yes`, never in production) and [`reset_target_refusal`]
/// (another machine's database must be named), and it always says what it drops.
fn db_reset(yes: bool, confirm_target: Option<&str>) -> ExitCode {
    let app_envs = [std::env::var("APP_ENV").ok(), dotenv_lookup("APP_ENV")];
    if let Err(message) = reset_guard(yes, app_envs.iter().flatten().map(String::as_str)) {
        eprintln!("seiva: {message}");
        return ExitCode::from(64);
    }
    let layer = project_layer();
    // No address is not refused here: the tool has nothing to reach either, and the
    // step below says so in its own words.
    let address = match layer {
        scaffold::DataLayer::External => None,
        scaffold::DataLayer::Dorm => dorm_dsn(),
        _ => std::env::var("DATABASE_URL")
            .ok()
            .or_else(|| dotenv_lookup("DATABASE_URL")),
    };
    if let Some(address) = address {
        let target = dsn::target(&address, std::env::var("PGHOST").ok().as_deref());
        if let Some(refusal) = reset_target_refusal(&target, confirm_target) {
            eprintln!("seiva: {refusal}");
            return ExitCode::from(64);
        }
        if let Ok(target) = target {
            eprintln!("seiva: dropping every table in {} ...", target.label);
        }
        if layer != scaffold::DataLayer::Dorm {
            // The tool must drop the database just checked, not one it finds itself.
            std::env::set_var("DATABASE_URL", address);
        }
    }
    if layer != scaffold::DataLayer::Dorm {
        if require_project().is_none() {
            return ExitCode::FAILURE;
        }
        return run_db_plan(reset_plan(layer), "reset");
    }
    let (_project, dir) = match require_data_layer() {
        Ok(ok) => ok,
        Err(code) => return code,
    };
    if let Err(code) = run_dorm_in(&dir, &dorm_down_args("0")) {
        return code;
    }
    match run_dorm_in(&dir, &dorm_migrate_args("deploy", None)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(code) => code,
    }
}

/// Whether `seiva db reset` may run: `--yes` given and no `APP_ENV` in `app_envs`
/// meaning production, by the server's own rule ([`seiva::config::AppEnv`]), which also
/// reads `prod`, `prd` and `live`. A value that rule does not know is refused too: the
/// server would not boot with it, and nobody can say it is not production. Pure.
fn reset_guard<'a>(yes: bool, app_envs: impl Iterator<Item = &'a str>) -> Result<(), String> {
    for raw in app_envs.filter(|raw| !raw.trim().is_empty()) {
        match raw.parse::<seiva::config::AppEnv>() {
            Ok(seiva::config::AppEnv::Production) => {
                return Err(format!("refusing to reset a database with APP_ENV={raw}."));
            }
            Ok(_) => {}
            Err(_) => {
                return Err(format!(
                    "refusing to reset a database with APP_ENV={raw}: it is none of \
                     development, staging or production."
                ));
            }
        }
    }
    if !yes {
        return Err(
            "`db reset` drops every table and row, then re-applies the migrations; pass \
             `--yes` to confirm."
                .to_owned(),
        );
    }
    Ok(())
}

/// Why `seiva db reset` will not drop `target`: it is on another machine (or cannot be
/// read) and `--confirm-target` does not name it. Pure.
fn reset_target_refusal(
    target: &Result<dsn::Target, String>,
    confirmed: Option<&str>,
) -> Option<String> {
    let target = match target {
        Ok(target) => target,
        Err(why) => return Some(format!("refusing to reset: {why}.")),
    };
    match confirmed {
        Some(name) if name == target.label => None,
        None if target.local => None,
        Some(name) => Some(format!(
            "refusing to reset: --confirm-target says `{name}`, but the database is `{}`.",
            target.label
        )),
        None => Some(format!(
            "refusing to reset `{0}`: it is not on this machine.\n\
             \x20 if it is really the one to drop: seiva db reset --yes --confirm-target {1}",
            target.label,
            sh_quote(&target.label)
        )),
    }
}

/// The DORM arguments to revert down to (and keeping) `to`.
fn dorm_down_args(to: &str) -> Vec<String> {
    vec!["migrate".to_owned(), "down".to_owned(), to.to_owned()]
}

fn spawn(program: &str, args: &[&str]) -> DbPlan {
    DbPlan::Spawn {
        program: program.to_owned(),
        args: args.iter().map(|a| (*a).to_owned()).collect(),
    }
}

fn external_advice(action: &str) -> DbPlan {
    DbPlan::Advise(format!(
        "the project owns persistence (`--data external`) — `seiva db {action}` ships no \
         tooling for it; use your own."
    ))
}

/// `seiva db init` for a non-DORM adapter.
fn init_plan(layer: scaffold::DataLayer) -> DbPlan {
    use scaffold::DataLayer::{Dorm, External, SeaOrm, Sqlx};
    match layer {
        Sqlx => spawn("sqlx", &["database", "create"]),
        SeaOrm => spawn("sea-orm-cli", &["migrate", "init"]),
        External => external_advice("init"),
        Dorm => DbPlan::Advise("DORM setup runs through `seiva db` directly.".to_owned()),
    }
}

/// `seiva db dev <name>` for a non-DORM adapter: author the next migration.
fn dev_plan(layer: scaffold::DataLayer, name: &str) -> DbPlan {
    use scaffold::DataLayer::{Dorm, External, SeaOrm, Sqlx};
    match layer {
        Sqlx => spawn("sqlx", &["migrate", "add", "-r", name]),
        SeaOrm => spawn("sea-orm-cli", &["migrate", "generate", name]),
        External => external_advice("dev"),
        Dorm => DbPlan::Advise("DORM migrations run through `seiva db` directly.".to_owned()),
    }
}

/// `seiva db status` for a non-DORM adapter.
fn status_plan(layer: scaffold::DataLayer) -> DbPlan {
    use scaffold::DataLayer::{Dorm, External, SeaOrm, Sqlx};
    match layer {
        Sqlx => spawn("sqlx", &["migrate", "info"]),
        SeaOrm => spawn("sea-orm-cli", &["migrate", "status"]),
        External => external_advice("status"),
        Dorm => DbPlan::Advise("DORM status runs through `seiva db` directly.".to_owned()),
    }
}

/// `seiva db rollback [--to V]` for a non-DORM adapter.
fn rollback_plan(layer: scaffold::DataLayer, to: Option<&str>) -> DbPlan {
    use scaffold::DataLayer::{Dorm, External, SeaOrm, Sqlx};
    match (layer, to) {
        (Sqlx, None) => spawn("sqlx", &["migrate", "revert"]),
        (Sqlx, Some(to)) => spawn("sqlx", &["migrate", "revert", "--target-version", to]),
        (SeaOrm, None) => spawn("sea-orm-cli", &["migrate", "down"]),
        (SeaOrm, Some(_)) => DbPlan::Advise(
            "sea-orm-cli rolls back by steps, not to a version — run `seiva db rollback` once \
             per migration, or `sea-orm-cli migrate down -n <steps>`."
                .to_owned(),
        ),
        (External, _) => external_advice("rollback"),
        (Dorm, _) => DbPlan::Advise("DORM rollback runs through `seiva db` directly.".to_owned()),
    }
}

/// `seiva db reset` for a non-DORM adapter (the guard has already passed).
fn reset_plan(layer: scaffold::DataLayer) -> DbPlan {
    use scaffold::DataLayer::{Dorm, External, SeaOrm, Sqlx};
    match layer {
        Sqlx => spawn("sqlx", &["database", "reset", "-y"]),
        SeaOrm => spawn("sea-orm-cli", &["migrate", "fresh"]),
        External => external_advice("reset"),
        Dorm => DbPlan::Advise("DORM reset runs through `seiva db` directly.".to_owned()),
    }
}

/// What `seiva db <action>` does for a non-DORM adapter: spawn the adapter's
/// native tool, or advise when it has no equivalent. Pure, so the mapping is
/// unit-tested — and so the DORM binary is provably never shelled out to for a
/// sqlx/SeaORM/external project (ADR 0030).
#[derive(Debug, PartialEq, Eq)]
enum DbPlan {
    /// Run `program args...` in the project root (the native migration/ORM tool).
    Spawn { program: String, args: Vec<String> },
    /// No native equivalent — print this guidance and take no action.
    Advise(String),
}

/// `seiva db migrate` for a non-DORM adapter: `sqlx migrate run` / `sea-orm-cli
/// migrate up`; `external` has no managed migration. (The `Dorm` arm is handled by
/// the caller's existing DORM path and never planned here.)
fn migrate_plan(layer: scaffold::DataLayer) -> DbPlan {
    use scaffold::DataLayer::{Dorm, External, SeaOrm, Sqlx};
    match layer {
        Sqlx => DbPlan::Spawn {
            program: "sqlx".to_owned(),
            args: vec!["migrate".to_owned(), "run".to_owned()],
        },
        SeaOrm => DbPlan::Spawn {
            program: "sea-orm-cli".to_owned(),
            args: vec!["migrate".to_owned(), "up".to_owned()],
        },
        External => DbPlan::Advise(
            "the project owns persistence (`--data external`) — run your own migration tool; \
             `seiva db migrate` ships none for it."
                .to_owned(),
        ),
        Dorm => DbPlan::Advise("DORM migrations run through `seiva db` directly.".to_owned()),
    }
}

/// `seiva db pull` for a non-DORM adapter: SeaORM reverse-engineers entities with
/// `sea-orm-cli generate entity`; sqlx has no introspection, so advise the native
/// database tooling instead of pretending.
fn pull_plan(layer: scaffold::DataLayer, out: &str) -> DbPlan {
    use scaffold::DataLayer::{Dorm, External, SeaOrm, Sqlx};
    match layer {
        // The database travels in `DATABASE_URL`, never as `-u`: an argument shows
        // its password in the terminal and in `ps`.
        SeaOrm => spawn("sea-orm-cli", &["generate", "entity", "-o", out]),
        Sqlx => DbPlan::Advise(
            "sqlx has no schema introspection — pull your schema with your database tooling \
             (e.g. `pg_dump --schema-only`); `sqlx migrate` manages migrations, not reverse \
             engineering."
                .to_owned(),
        ),
        External => DbPlan::Advise(
            "introspection is the job of your own data tooling for an `external` data layer."
                .to_owned(),
        ),
        Dorm => DbPlan::Advise("DORM introspection runs through `seiva db` directly.".to_owned()),
    }
}

/// `seiva db studio` for a non-DORM adapter: a data studio is a DORM battery;
/// neither sqlx nor SeaORM ships one, so advise the user's own DB client.
fn studio_plan(layer: scaffold::DataLayer) -> DbPlan {
    use scaffold::DataLayer::Dorm;
    if layer == Dorm {
        return DbPlan::Advise("DORM studio runs through `seiva db` directly.".to_owned());
    }
    DbPlan::Advise(
        "a data studio is a DORM feature; sqlx and SeaORM ship none — browse your database \
         with its own client (psql, TablePlus, DBeaver, …)."
            .to_owned(),
    )
}

/// Executes a [`DbPlan`]: spawns the native tool in the project root, or prints the
/// advice. A spawn failure or non-zero exit maps to a matching `ExitCode`; advice
/// returns `64` (nothing done — the user must act), never the DORM path.
/// Whether `seiva db <action>` reaches the database itself, and so needs a URL.
///
/// Deliberately a list of the actions that do, not of the ones that do not: a new
/// action is unguarded until someone says otherwise, which is the safe default.
/// `dev` is the one that looks like it belongs here and does not — `sqlx migrate
/// add` only writes a file, and `seiva db dev <name>` really does work with no
/// database in sight (measured: rc 0, `Creating migrations/<ts>_<name>.up.sql`).
fn db_action_needs_database_url(action: &str) -> bool {
    matches!(action, "init" | "status" | "migrate" | "rollback" | "reset")
}

/// Why `seiva db <action>` will not reach the adapter's native tool, or `None`
/// when it can. Pure; `project` only names the example URL.
///
/// Both refusals used to arrive as the tool's own words, about a project it knows
/// nothing about. `seiva db init` answered `error: \`--database-url\` or
/// \`DATABASE_URL\` must be set` — advertising a flag that `seiva db init` itself
/// rejects with `unexpected argument '--database-url'` and rc 2 — while a
/// generated project mentions `DATABASE_URL` in no file at all: not the README,
/// not `seiva.toml`, not `compose.yaml`, and there is no `.env`. With the URL in
/// place, `seiva db status` then answered `error: while resolving migrations:
/// error canonicalizing path migrations`, where the honest answer is that the
/// project has no migration yet.
fn db_prerequisite_refusal(
    action: &str,
    project: &str,
    url_set: bool,
    migrations_missing: bool,
) -> Option<String> {
    if db_action_needs_database_url(action) && !url_set {
        let url = format!("postgres://seiva:seiva@127.0.0.1:5432/{project}");
        return Some(format!(
            "seiva: no database URL — the adapter's tool reads `DATABASE_URL`, nothing here sets \
             it, and `seiva db {action}` takes no flag for it.\n\
             \x20 for this shell:  export DATABASE_URL={url}\n\
             \x20 or once, for good:  echo 'DATABASE_URL={url}' >> .env\n\
             \x20 no server yet:  docker run --rm -d -p 5432:5432 -e POSTGRES_USER=seiva \
             -e POSTGRES_PASSWORD=seiva -e POSTGRES_DB={project} postgres:17\n\
             \x20 none of this is needed to run the project: a scaffolded module keeps its \
             repository in memory until you wire a database"
        ));
    }
    if migrations_missing {
        return Some(format!(
            "seiva: no `migrations/` here — `seiva db {action}` has no migration chain to read \
             yet.\n\
             \x20 author the first one:  seiva db dev <name>"
        ));
    }
    None
}

/// Whether `.env` contents assign `DATABASE_URL`. Pure: a commented-out line does
/// not count, `export ` in front does, and a name that merely contains it
/// (`SHADOW_DATABASE_URL`, `DATABASE_URL_REPLICA`) does not.
#[cfg(test)]
fn dotenv_assigns_database_url(contents: &str) -> bool {
    dsn::dotenv_value(contents, "DATABASE_URL").is_some()
}

/// Whether a database URL will actually reach the adapter's tool: either the
/// environment, or a `.env` that assigns it — the file `sqlx` and `sea-orm-cli`
/// load themselves, searched from the working directory upwards the way `dotenvy`
/// searches it, so a project whose `.env` sits at the workspace root is not
/// refused.
fn database_url_is_set() -> bool {
    std::env::var_os("DATABASE_URL").is_some() || dotenv_lookup("DATABASE_URL").is_some()
}

/// What the nearest `.env` that assigns `var` gives it, from the working directory
/// upwards.
fn dotenv_lookup(var: &str) -> Option<String> {
    let here = std::env::current_dir().ok()?;
    here.ancestors().find_map(|dir| {
        let contents = std::fs::read_to_string(dir.join(".env")).ok()?;
        dsn::dotenv_value(&contents, var)
    })
}

/// Makes the project's `migration/` crate buildable where it stands, reporting each
/// edit ([`seaorm::wire_migration_crate`]).
fn wire_seaorm_migration() -> Result<(), ExitCode> {
    match seaorm::wire_migration_crate(Path::new(".")) {
        Ok(changes) => {
            for change in changes {
                eprintln!("seiva: {change}.");
            }
            Ok(())
        }
        Err(error) => {
            eprintln!("seiva: could not wire the `migration` crate into the project — {error}.");
            Err(ExitCode::FAILURE)
        }
    }
}

fn run_db_plan(plan: DbPlan, action: &str) -> ExitCode {
    match plan {
        DbPlan::Spawn { program, args } => {
            // Ask what the tool is about to need, BEFORE handing it the job: its
            // own complaint names flags this CLI does not take, and a project
            // this CLI has not told it about. See `db_prerequisite_refusal`.
            let project = std::fs::read_to_string("seiva.toml")
                .ok()
                .and_then(|manifest| scaffold::project_name(&manifest))
                .unwrap_or_else(|| "app".to_owned());
            // The migration chain is only checked where its location is known:
            // `sqlx` reads `./migrations`, and `seiva db dev` is what fills it.
            let migrations_missing = program == "sqlx"
                && matches!(action, "status" | "migrate" | "rollback")
                && !Path::new("migrations").is_dir();
            if let Some(refusal) =
                db_prerequisite_refusal(action, &project, database_url_is_set(), migrations_missing)
            {
                eprintln!("{refusal}");
                return ExitCode::from(64);
            }
            // Before the tool runs, for a project set up by an earlier CLI; after
            // `init`, for the crate it has just written.
            let seaorm = program == "sea-orm-cli";
            if seaorm && action != "init" {
                if let Err(code) = wire_seaorm_migration() {
                    return code;
                }
            }
            note!(
                "seiva: {action} via `{program} {}` ...",
                dsn::redact(&args.join(" "))
            );
            match std::process::Command::new(&program)
                .args(&args)
                .traced()
                .status()
            {
                Ok(status) if status.success() => {
                    if seaorm && action == "init" {
                        if let Err(code) = wire_seaorm_migration() {
                            return code;
                        }
                        eprintln!(
                            "seiva: the sample migration in migration/src is a stub that \
                             panics (`todo!()`); write it before `seiva db migrate`."
                        );
                    }
                    ExitCode::SUCCESS
                }
                Ok(status) => ExitCode::from(u8::try_from(status.code().unwrap_or(1)).unwrap_or(1)),
                Err(error) => {
                    eprintln!(
                        "seiva: could not run `{program}`: {error}\n\
                         seiva db {action} needs `{program}` on PATH for this adapter \
                         (install the adapter's native tool)."
                    );
                    ExitCode::FAILURE
                }
            }
        }
        DbPlan::Advise(message) => {
            eprintln!("seiva: {message}");
            ExitCode::from(64)
        }
    }
}

/// Guards that the project's DORM data layer exists, returning the project name
/// and the data dir, or an error `ExitCode` (with a `seiva db init` hint).
fn require_data_layer() -> Result<(String, String), ExitCode> {
    let project = require_project().ok_or(ExitCode::FAILURE)?;
    let dir = DORM_PROJECT_DIR.to_owned();
    if !Path::new(&dir).join("dorm.schema").is_file() {
        eprintln!(
            "seiva: no DORM data layer here — run `seiva db init` first (scaffolds `{dir}/`)."
        );
        return Err(ExitCode::FAILURE);
    }
    Ok((project, dir))
}

/// `seiva db dev`: sync the project schema into the data layer, regenerate the
/// models, then author+apply the next migration — the dev loop. The DSN comes
/// from the variable the schema's `datasource db` names, handed to DORM as
/// `DELONIX_ORM_DSN` ([`dorm_command`]).
fn db_dev(name: &str) -> ExitCode {
    let layer = project_layer();
    if layer != scaffold::DataLayer::Dorm {
        if require_project().is_none() {
            return ExitCode::FAILURE;
        }
        let code = run_db_plan(dev_plan(layer, name), "dev");
        if code == ExitCode::SUCCESS {
            eprintln!("seiva: fill in the new migration, then apply it with `seiva db migrate`.");
        }
        return code;
    }
    let (project, dir) = match require_data_layer() {
        Ok(ok) => ok,
        Err(code) => return code,
    };
    // Preserve the backend chosen at `seiva db init` (its provider).
    let provider = dorm_provider_of(&dir);
    if let Err(error) = sync_dorm_schema(&project, &dir, &provider) {
        eprintln!("seiva: could not sync schema/{project}.schema into `{dir}`: {error}");
        return ExitCode::FAILURE;
    }
    if let Err(code) = run_dorm_in(&dir, &["generate".to_owned()]) {
        return code;
    }
    match run_dorm_in(&dir, &dorm_migrate_args("dev", Some(name))) {
        Ok(()) => ExitCode::SUCCESS,
        Err(code) => code,
    }
}

/// `seiva db migrate`: apply the recorded migration chain (deploy). No schema
/// sync — it runs exactly the migrations already authored.
fn db_migrate() -> ExitCode {
    let layer = project_layer();
    if layer != scaffold::DataLayer::Dorm {
        return run_db_plan(migrate_plan(layer), "migrate");
    }
    let (_project, dir) = match require_data_layer() {
        Ok(ok) => ok,
        Err(code) => return code,
    };
    match run_dorm_in(&dir, &dorm_migrate_args("deploy", None)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(code) => code,
    }
}

/// `seiva proto`: prints or writes the proto3 service documents. Inside a project it
/// documents THAT project's facades by building and running the composition root
/// with `SEIVA_EMIT=proto` (from the modules linked into the binary). Outside a
/// project there is nothing to document: the proto renderer (`seiva::grpc`) is not
/// linked into the standalone CLI, so it points the user at a project. Mirrors
/// [`openapi`].
fn proto(out: Option<&Path>, facade: Option<&str>) -> ExitCode {
    match std::fs::read_to_string("seiva.toml") {
        Ok(manifest) => match scaffold::project_name(&manifest) {
            Some(name) => emit_project_proto(&name, out, facade),
            None => {
                eprintln!("seiva: seiva.toml has no `[project] name`.");
                ExitCode::FAILURE
            }
        },
        Err(_) => {
            eprintln!(
                "seiva: no project here. Run `seiva proto` inside a project to document its \
                 facades (see `seiva project new`)."
            );
            ExitCode::FAILURE
        }
    }
}

/// Builds and runs `apps/<name>-api` with `SEIVA_EMIT=proto` and hands each facade's
/// proto3 document over as a file of its own (see [`proto`](mod@proto)). Build output
/// goes to stderr (inherited); only a document reaches stdout.
fn emit_project_proto(name: &str, out: Option<&Path>, facade: Option<&str>) -> ExitCode {
    let app = format!("{name}-api");
    // The same question as `seiva openapi`: `seiva proto` ran this binary with
    // `SEIVA_EMIT=proto` and hung for ever on a worker too (measured: killed at
    // 45 s on a project generated by the published 0.3.0 CLI).
    if refuse_if_cannot_emit(&app) {
        return ExitCode::FAILURE;
    }
    note!("seiva: building `{app}` to document this project's facades ...");
    let output = match std::process::Command::new("cargo")
        .args(["run", "--quiet", "--bin", &app])
        .env("SEIVA_EMIT", "proto")
        .stderr(std::process::Stdio::inherit())
        .traced()
        .output()
    {
        Ok(output) => output,
        Err(error) => {
            eprintln!("seiva: failed to run `{app}`: {error}");
            return ExitCode::FAILURE;
        }
    };
    if !output.status.success() {
        eprintln!("seiva: `{app}` exited with {}", output.status);
        return ExitCode::from(1);
    }
    let files = match proto::split(&String::from_utf8_lossy(&output.stdout)) {
        Ok(files) => files,
        Err(error) => {
            eprintln!("seiva: `{app}` printed an unexpected document: {error}");
            return ExitCode::FAILURE;
        }
    };
    let Some(dir) = out else {
        return match proto::select(&files, facade) {
            Ok(file) => {
                print!("{}", file.text);
                ExitCode::SUCCESS
            }
            Err(error) => {
                eprintln!("seiva: {error}");
                ExitCode::from(64)
            }
        };
    };
    let chosen: Vec<&proto::ProtoFile> = if facade.is_some() || files.is_empty() {
        match proto::select(&files, facade) {
            Ok(file) => vec![file],
            Err(error) => {
                eprintln!("seiva: {error}");
                return ExitCode::from(64);
            }
        }
    } else {
        files.iter().collect()
    };
    match proto::write(dir, chosen) {
        Ok(paths) => {
            for path in paths {
                eprintln!("seiva: wrote {}", path.display());
            }
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("seiva: {error}");
            ExitCode::FAILURE
        }
    }
}

/// `seiva user create`: reads a stdin password and creates a user through the
/// built-in demonstration (same domain rules + Argon2id as the `accounts`
/// module), printing the created user as JSON. Demonstration-only, so it is
/// present only in a build with the `demo` feature.
#[cfg(feature = "demo")]
fn user_create(username: &str) -> ExitCode {
    let password = match read_password_line() {
        Ok(password) => password,
        Err(err) => {
            eprintln!("seiva: failed to read password from stdin: {err}");
            return ExitCode::FAILURE;
        }
    };
    match demo::create_user(username, &password) {
        Ok(json) => {
            eprintln!(
                "seiva: note — a built-in demonstration (Argon2id + the accounts domain rules); \
                 nothing is persisted. Generate a project (`seiva project new`) for the real \
                 accounts module over a repository."
            );
            println!(
                "{}",
                serde_json::to_string_pretty(&json).expect("the user JSON always serialises")
            );
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("seiva: {err}");
            ExitCode::FAILURE
        }
    }
}

/// Without the `demo` feature the standalone CLI ships no demonstration
/// accounts module, so `seiva user create` points the user at a real project.
#[cfg(not(feature = "demo"))]
fn user_create(username: &str) -> ExitCode {
    let _ = username;
    eprintln!(
        "seiva: `user create` is a built-in demonstration and is not in this build. \
         Create users through your project's accounts module and HTTP transport \
         (see `seiva project new`), or build the CLI with `--features demo` to try it."
    );
    ExitCode::FAILURE
}

/// The Rust version the framework declares (`rust-version` in the workspace
/// `Cargo.toml`); a test keeps the two equal.
const MSRV: &str = "1.88";

/// How a doctor check came out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Health {
    Ok,
    /// Optional, or works with a caveat.
    Warn,
    /// Required and missing or too old: `doctor` exits 1.
    Fail,
}

/// One line of `seiva doctor`.
#[derive(Debug)]
struct Finding {
    group: &'static str,
    name: String,
    health: Health,
    detail: String,
}

/// The first line `program args` prints, if it runs and succeeds.
fn tool_version(program: &str, args: &[&str]) -> Option<String> {
    let out = std::process::Command::new(program)
        .args(args)
        .traced()
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .next()
        .map(|l| l.trim().to_owned())
}

/// `(major, minor)` of the first `N.N` in `text`, e.g. `rustc 1.94.1 (…)`.
fn major_minor(text: &str) -> Option<(u32, u32)> {
    text.split(|c: char| !(c.is_ascii_digit() || c == '.'))
        .find_map(|word| {
            let mut parts = word.split('.');
            let major = parts.next()?.parse().ok()?;
            let minor = parts.next()?.parse().ok()?;
            Some((major, minor))
        })
}

/// The CLI the project's data layer is driven by, with its install hint.
fn data_layer_tool(
    layer: scaffold::DataLayer,
) -> Option<(&'static str, Vec<&'static str>, &'static str)> {
    use scaffold::DataLayer::{Dorm, External, SeaOrm, Sqlx};
    match layer {
        Sqlx => Some((
            "sqlx",
            vec!["--version"],
            "cargo install sqlx-cli --no-default-features --features rustls,postgres",
        )),
        SeaOrm => Some((
            "sea-orm-cli",
            vec!["--version"],
            "cargo install sea-orm-cli",
        )),
        Dorm => Some((
            "dorm",
            vec!["--version"],
            "see docs/dorm (or set SEIVA_DORM_BIN)",
        )),
        External => None,
    }
}

/// Every check `seiva doctor` makes, in report order.
fn doctor_findings() -> Vec<Finding> {
    let mut out = Vec::new();
    let mut add = |group, name: &str, health, detail: String| {
        out.push(Finding {
            group,
            name: name.to_owned(),
            health,
            detail,
        });
    };

    // --- Toolchain ---
    match tool_version("rustc", &["--version"]) {
        Some(v) => {
            let need = major_minor(MSRV).unwrap_or((1, 0));
            let ok = major_minor(&v).is_some_and(|have| have >= need);
            let detail = if ok {
                v
            } else {
                format!("{v} — Seiva needs {MSRV} or newer (rustup update)")
            };
            add(
                "toolchain",
                "rustc",
                if ok { Health::Ok } else { Health::Fail },
                detail,
            );
        }
        None => add(
            "toolchain",
            "rustc",
            Health::Fail,
            "not found — install Rust with rustup".to_owned(),
        ),
    }
    for (name, args, hint) in [
        (
            "rustfmt",
            ["fmt", "--version"],
            "rustup component add rustfmt",
        ),
        (
            "clippy",
            ["clippy", "--version"],
            "rustup component add clippy",
        ),
    ] {
        match tool_version("cargo", &args) {
            Some(v) => add("toolchain", name, Health::Ok, v),
            None => add(
                "toolchain",
                name,
                Health::Fail,
                format!("not found — {hint} (seiva check needs it)"),
            ),
        }
    }

    // --- Project ---
    let manifest = std::fs::read_to_string("seiva.toml").ok();
    let problem = manifest
        .as_deref()
        .and_then(|m| scaffold::check_manifest(m).err());
    let layer = manifest
        .as_deref()
        .filter(|_| problem.is_none())
        .map(scaffold::project_data_layer);
    match manifest.as_deref() {
        // Nothing read from a broken manifest is worth an `ok`.
        Some(_) if problem.is_some() => add(
            "project",
            "seiva.toml",
            Health::Fail,
            problem.clone().unwrap_or_default(),
        ),
        None => add(
            "project",
            "seiva.toml",
            Health::Warn,
            "none here — not inside a Seiva project".to_owned(),
        ),
        Some(m) => {
            let name = scaffold::project_name(m).unwrap_or_else(|| "?".to_owned());
            add("project", "name", Health::Ok, name);
            let layer = layer.unwrap_or_default();
            add(
                "project",
                "data layer",
                Health::Ok,
                layer.as_str().to_owned(),
            );
            add(
                "project",
                "port",
                Health::Ok,
                scaffold::project_port(m).to_string(),
            );
            let root = Path::new(".");
            let mut modules = Vec::new();
            let mut services = Vec::new();
            if let Ok(entries) = std::fs::read_dir(root.join("modules")) {
                for entry in entries.filter_map(Result::ok) {
                    let module = entry.file_name().to_string_lossy().into_owned();
                    if let Ok(toml) = std::fs::read_to_string(entry.path().join("module.toml")) {
                        if root.join(scaffold::service_member_path(&module)).is_dir() {
                            services.push(match scaffold::module_port(&toml) {
                                Some(port) => format!("{module}:{port}"),
                                None => format!("{module}:no port (split by an older seiva)"),
                            });
                        }
                        modules.push(module);
                    }
                }
            }
            modules.sort();
            services.sort();
            add(
                "project",
                "modules",
                Health::Ok,
                if modules.is_empty() {
                    "none yet".to_owned()
                } else {
                    modules.join(", ")
                },
            );
            add(
                "project",
                "services",
                Health::Ok,
                if services.is_empty() {
                    "none split".to_owned()
                } else {
                    services.join(", ")
                },
            );
        }
    }

    // --- Tools ---
    if let Some(layer) = layer {
        if let Some((program, args, hint)) = data_layer_tool(layer) {
            let program = if program == "dorm" {
                dorm_bin()
            } else {
                program.to_owned()
            };
            match tool_version(&program, &args) {
                Some(v) => add("tools", &program, Health::Ok, v),
                None => add(
                    "tools",
                    &program,
                    Health::Fail,
                    format!(
                        "not found — the `{}` layer needs it for `seiva db`: {hint}",
                        layer.as_str()
                    ),
                ),
            }
        }
    }
    for (name, args, why) in [
        (
            "cargo-watch",
            ["watch", "--version"],
            "hot-reload in `seiva start`: cargo install cargo-watch",
        ),
        (
            "cargo-expand",
            ["expand", "--version"],
            "`seiva expand`: cargo install cargo-expand",
        ),
    ] {
        match tool_version("cargo", &args) {
            Some(v) => add("tools", name, Health::Ok, v),
            None => add(
                "tools",
                name,
                Health::Warn,
                format!("not found (optional) — {why}"),
            ),
        }
    }
    let runtime = ["delonix", "docker", "podman"]
        .into_iter()
        .find_map(|r| tool_version(r, &["--version"]).map(|v| (r, v)));
    match runtime {
        Some((r, v)) => add("tools", "containers", Health::Ok, format!("{r}: {v}")),
        None => add(
            "tools",
            "containers",
            Health::Warn,
            "no delonix, docker or podman (optional) — needed to run compose.yaml".to_owned(),
        ),
    }

    // --- Environment: names only, values can be secrets ---
    for var in [
        "APP_ENV",
        "SEIVA_HTTP_ADDR",
        "PORT",
        "DATABASE_URL",
        "DELONIX_ORM_DSN",
    ] {
        let set = std::env::var_os(var).is_some();
        add(
            "environment",
            var,
            Health::Ok,
            if set {
                "set".to_owned()
            } else {
                "unset".to_owned()
            },
        );
    }

    // --- This binary ---
    add("binary", "version", Health::Ok, seiva::VERSION.to_owned());
    // The flag, not a link. Saying "linked" here contradicted the `data layer`
    // row above it for every sqlx project, and claimed a gateway that no binary
    // carries: `seiva-persistence` is workspace-excluded, unpublished, and reached
    // by a project directly (ADR 0001, decision 5).
    add(
        "binary",
        "dorm feature",
        Health::Ok,
        if seiva::DORM_ENABLED {
            "on (marks the boundary; no gateway linked)"
        } else {
            "off"
        }
        .to_owned(),
    );
    add(
        "binary",
        "demo commands",
        Health::Ok,
        if cfg!(feature = "demo") {
            "on"
        } else {
            "off (feature `demo`)"
        }
        .to_owned(),
    );
    out
}

/// `seiva doctor [--json]`.
fn doctor(json: bool) -> ExitCode {
    let findings = doctor_findings();
    let failed = findings.iter().filter(|f| f.health == Health::Fail).count();
    if json {
        let rows: Vec<serde_json::Value> = findings
            .iter()
            .map(|f| {
                serde_json::json!({
                    "group": f.group,
                    "name": f.name,
                    "status": match f.health { Health::Ok => "ok", Health::Warn => "warn", Health::Fail => "fail" },
                    "detail": f.detail,
                })
            })
            .collect();
        println!(
            "{}",
            serde_json::to_string_pretty(&rows).unwrap_or_default()
        );
    } else {
        let width = findings.iter().map(|f| f.name.len()).max().unwrap_or(0);
        let mut group = "";
        for f in &findings {
            if f.group != group {
                group = f.group;
                println!("{group}");
            }
            let mark = match f.health {
                Health::Ok => "ok  ",
                Health::Warn => "warn",
                Health::Fail => "FAIL",
            };
            println!("  {mark}  {:<width$}  {}", f.name, f.detail);
        }
        if failed > 0 {
            println!("\nseiva doctor: {failed} required check(s) failed.");
        }
    }
    if failed > 0 {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

/// `seiva version --json`: the same build identity as the card, as fields.
fn version_json() -> serde_json::Value {
    let (commits_since, tag) = match env!("SEIVA_GIT_SINCE").split_once('|') {
        Some((n, tag)) => (n.parse::<u64>().ok(), Some(tag)),
        None => (None, None),
    };
    serde_json::json!({
        "version": env!("CARGO_PKG_VERSION"),
        "commit": env!("SEIVA_GIT_HASH"),
        "commits_since_tag": commits_since,
        "tag": tag,
        "modified": !env!("SEIVA_GIT_DIRTY").is_empty(),
        "built": env!("SEIVA_BUILD_DATE"),
        "rustc": env!("SEIVA_RUSTC_VERSION"),
        "msrv": MSRV,
        "dorm_linked": seiva::DORM_ENABLED,
        "demo": cfg!(feature = "demo"),
        "scaffold_framework_version": scaffold::FRAMEWORK_VERSION,
    })
}

/// The `--version` card (`-V` keeps the short, stable `seiva <version>` line for
/// scripts): build identity, what this binary links, how a Seiva project is
/// shaped, and what to run first. clap prints `seiva <long_version>`, so the text
/// does not repeat the name.
fn long_version_text() -> String {
    let since = match env!("SEIVA_GIT_SINCE").split_once('|') {
        Some((n, tag)) => {
            let noun = if n == "1" { "commit" } else { "commits" };
            format!(" (+{n} {noun} since {tag})")
        }
        None => String::new(),
    };
    let dirty = if env!("SEIVA_GIT_DIRTY").is_empty() {
        ""
    } else {
        ", modified"
    };
    // The `dorm` feature, named for what it is. It used to be labelled `data
    // layer` and read "DORM linked", which told every user their data layer was
    // DORM: wrong twice over, because the default scaffold is sqlx and because
    // nothing DORM is linked by this crate on either setting (ADR 0001,
    // decision 5). The off branch was wrong too — "external only" skipped sqlx
    // and SeaORM, which work with the feature off.
    let dorm_feature = if seiva::DORM_ENABLED {
        "on (boundary only; no gateway linked)"
    } else {
        "off"
    };
    let demo = if cfg!(feature = "demo") {
        "on (built-in openapi facade + user create)"
    } else {
        "off (feature `demo`)"
    };
    format!(
        "{version}\n\
         Delonix Seiva — a Rust backend framework for robust, high-criticality systems\n\
         commit: {hash}{since}{dirty} · built: {date} · rustc {rustc} · MIT OR Apache-2.0\n\
         \n\
         this build:\n\
         \x20 dorm feature    {dorm_feature}\n\
         \x20 demo commands   {demo}\n\
         \x20 scaffolds       new projects on seiva = \"{framework}\", data layer sqlx\n\
         \n\
         how a Seiva project is shaped:\n\
         \x20 modules that own their data, each five crates: facade (the versioned\n\
         \x20 contract) · domain · application · infrastructure · interface. One facade\n\
         \x20 drives the HTTP routes, OpenAPI 3.1 and the gRPC proto at compile time;\n\
         \x20 the same modules run as a modular monolith or as microservices.\n\
         \n\
         get started:\n\
         \x20 seiva project new shop          # an API project (or --kind worker|gateway|event)\n\
         \x20 seiva module new orders         # a five-layer module that owns its data\n\
         \x20 seiva db init && seiva db dev   # the data layer and its first migration\n\
         \x20 seiva start                     # run it locally, with hot-reload\n\
         \x20 seiva lint                      # check the architecture rules\n\
         \n\
         docs: https://ngolacloud.github.io/seiva/ · seiva <command> --help · seiva completion --help",
        version = env!("CARGO_PKG_VERSION"),
        hash = env!("SEIVA_GIT_HASH"),
        date = env!("SEIVA_BUILD_DATE"),
        rustc = env!("SEIVA_RUSTC_VERSION"),
        framework = scaffold::FRAMEWORK_VERSION,
    )
}

/// The fully-dressed command tree: the derive, the rich `--version`, and the
/// manual (`EXAMPLES:`/`SEE ALSO:`/`WORKFLOW:`). Parsing, help rendering and
/// shell completion all use this one tree, so they cannot drift apart.
fn cli_command() -> clap::Command {
    let cmd = <Cli as clap::CommandFactory>::command().long_version(long_version_text());
    manual::apply(cmd)
}

/// Moves to the root of the project the command was started in, from any directory of
/// it, and checks its `seiva.toml` once, so no command acts on a guess (see
/// [`scaffold::check_manifest`]). Returns the directory the caller was in when that is
/// not the root: a path the caller typed is relative to it ([`from_caller`]).
///
/// Outside a project nothing happens: each command says what it needs. `new`,
/// `completion`, `version` and `user` need no project; `expand` works on the package in
/// the current directory, as cargo does.
fn enter_project(command: &Command) -> Result<Option<PathBuf>, ExitCode> {
    match command {
        Command::New { .. }
        | Command::Project { .. }
        | Command::Completion { .. }
        | Command::Version { .. }
        | Command::User { .. }
        | Command::Expand { .. } => return Ok(None),
        _ => {}
    }
    let Ok(here) = std::env::current_dir() else {
        return Ok(None);
    };
    let Some(root) = scaffold::find_project_root(&here) else {
        return Ok(None);
    };
    let moved = root != here;
    if moved {
        if let Err(err) = std::env::set_current_dir(&root) {
            eprintln!("seiva: cannot enter {}: {err}", root.display());
            return Err(ExitCode::FAILURE);
        }
    }
    // `doctor` reports a broken manifest as one of its findings.
    if !matches!(command, Command::Doctor { .. }) {
        let problem = std::fs::read_to_string("seiva.toml")
            .map_err(|e| e.to_string())
            .and_then(|m| scaffold::check_manifest(&m));
        if let Err(problem) = problem {
            eprintln!(
                "seiva: {}: {problem}\n\x20 nothing was done",
                root.join("seiva.toml").display()
            );
            return Err(ExitCode::from(64));
        }
    }
    Ok(moved.then_some(here))
}

/// `path` as the caller meant it, after [`enter_project`] moved to the root.
fn from_caller(caller: Option<&Path>, path: PathBuf) -> PathBuf {
    match caller {
        Some(dir) if path != Path::new("-") => dir.join(path),
        _ => path,
    }
}

fn main() -> ExitCode {
    // Dynamic completion: when the shell asks for candidates (`COMPLETE` set by
    // the script `seiva completion <shell>` prints), answer and exit.
    clap_complete::CompleteEnv::with_factory(cli_command).complete();

    let argv: Vec<String> = std::env::args().collect();
    let mut command = cli_command();
    if help::wants_top_help(&argv) {
        print!("{}", help::render(command));
        return ExitCode::SUCCESS;
    }
    let matches = match command.try_get_matches_from_mut(&argv) {
        Ok(m) => m,
        Err(e) => {
            if e.kind() == clap::error::ErrorKind::DisplayHelp {
                if let Some(path) = help::group_help_path(&argv, &command) {
                    print!("{}", help::render_group(&e.render().to_string(), &path));
                    return ExitCode::SUCCESS;
                }
            }
            e.exit();
        }
    };
    let cli = Cli::from_arg_matches(&matches).unwrap_or_else(|e| e.exit());
    QUIET.store(cli.quiet, Ordering::Relaxed);
    VERBOSE.store(cli.verbose, Ordering::Relaxed);
    if let Some(dir) = &cli.directory {
        if let Err(err) = std::env::set_current_dir(dir) {
            eprintln!("seiva: cannot enter {}: {err}", dir.display());
            return ExitCode::from(64);
        }
    }
    let caller = match enter_project(&cli.command) {
        Ok(caller) => caller,
        Err(code) => return code,
    };
    match cli.command {
        Command::Completion { shell } => match complete::print_registration(shell) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("seiva: writing the completion script: {e}");
                ExitCode::FAILURE
            }
        },
        Command::Version { short, json } => {
            if json {
                println!("{}", version_json());
            } else if short {
                println!("seiva {}", env!("CARGO_PKG_VERSION"));
            } else {
                println!("seiva {}", long_version_text());
            }
            ExitCode::SUCCESS
        }
        Command::Doctor { json } => doctor(json),
        Command::Project { action } => match action {
            ProjectAction::New {
                name,
                kind,
                data,
                dry_run,
            } => project_new(&name, kind.as_deref(), data.as_deref(), dry_run),
        },
        Command::Module { action } => match action {
            ModuleAction::New {
                name,
                data,
                admin,
                shape,
                fields,
                persist,
                dry_run,
            } => module_new(
                &NewModule {
                    name: &name,
                    data: data.as_deref().unwrap_or(""),
                    data_explicit: data.is_some(),
                    admin,
                    shape: shape.as_deref().unwrap_or("layered"),
                    fields: &fields,
                    persist,
                },
                dry_run,
            ),
            ModuleAction::Reshape {
                name,
                to,
                dry_run,
                allow_dirty,
            } => module_reshape(&name, &to, dry_run, allow_dirty),
            ModuleAction::Split { name, dry_run } => {
                deprecated_verb("module split", "service add");
                module_split(&name, None, dry_run)
            }
            ModuleAction::Merge {
                name,
                dry_run,
                allow_dirty,
            } => {
                deprecated_verb("module merge", "service remove");
                module_merge(&name, dry_run, allow_dirty)
            }
        },
        Command::Service { action } => match action {
            ServiceAction::Add {
                name,
                data,
                dry_run,
            } => module_split(&name, data.as_deref(), dry_run),
            ServiceAction::Remove {
                name,
                dry_run,
                allow_dirty,
            } => module_merge(&name, dry_run, allow_dirty),
        },
        Command::New {
            name,
            kind,
            data,
            dry_run,
        } => project_new(&name, kind.as_deref(), data.as_deref(), dry_run),
        Command::Generate { what } => match what {
            GenerateWhat::Module {
                name,
                data,
                admin,
                shape,
                fields,
                persist,
                dry_run,
            } => module_new(
                &NewModule {
                    name: &name,
                    data: data.as_deref().unwrap_or(""),
                    data_explicit: data.is_some(),
                    admin,
                    shape: shape.as_deref().unwrap_or("layered"),
                    fields: &fields,
                    persist,
                },
                dry_run,
            ),
            GenerateWhat::Service {
                name,
                data,
                dry_run,
            } => module_split(&name, data.as_deref(), dry_run),
            GenerateWhat::Migration { name } => db_dev(&name),
            GenerateWhat::Operation {
                module,
                name,
                dry_run,
            } => generate_operation(&module, &name, dry_run),
        },
        Command::Upgrade { dry_run } => upgrade(dry_run),
        Command::Ext { action } => match action {
            ExtAction::Add { name } => ext_add(&name),
        },
        Command::Token {
            permissions,
            subject,
            tenant,
            service,
        } => token(permissions, &subject, tenant.as_deref(), service.as_deref()),
        Command::Task { name, args } => task(name.as_deref(), &args),
        Command::Schema { action } => match action {
            SchemaAction::Sync {
                dry_run,
                allow_drop,
                renames,
                name,
                overwrite_rust,
            } => schema_sync::sync(&schema_sync::Options {
                dry_run,
                allow_drop,
                overwrite_rust,
                renames,
                name,
            }),
            SchemaAction::Check => {
                if schema_sync::check() {
                    ExitCode::SUCCESS
                } else {
                    ExitCode::FAILURE
                }
            }
        },
        Command::Db { action } => match action {
            DbAction::Init { dir, backend } => db_init(dir, backend),
            DbAction::Dev {
                name,
                from_schema: true,
                rename,
                baseline,
            } => db_schema::dev(&name, &rename, baseline),
            DbAction::Dev { name, .. } => db_dev(&name),
            DbAction::Migrate => db_migrate(),
            DbAction::Status => db_status(),
            DbAction::Rollback { to } => db_rollback(to.as_deref()),
            DbAction::Reset {
                yes,
                confirm_target,
            } => db_reset(yes, confirm_target.as_deref()),
            DbAction::Pull { out, dsn } => {
                let out = out.map(|out| {
                    from_caller(caller.as_deref(), PathBuf::from(out))
                        .to_string_lossy()
                        .into_owned()
                });
                db_pull(out, dsn)
            }
            DbAction::Studio { port, write, dsn } => db_studio(port, write, dsn),
            DbAction::Seed { demo } => db_seed(demo),
        },
        Command::Lint => lint(),
        Command::Check { no_test, fix } => check(no_test, fix),
        Command::Expand { args } => expand(&args),
        Command::Start {
            watch,
            no_watch,
            port,
            service,
        } => start(watch, no_watch, port, service.as_deref()),
        Command::Openapi { compact, .. } => openapi(compact),
        Command::Routes { json, service } => routes(json, service.as_deref()),
        Command::Client {
            action: ClientAction::Generate { out, service, .. },
        } => {
            let out = out.map_or_else(
                || PathBuf::from("client/api.ts"),
                |out| from_caller(caller.as_deref(), out),
            );
            client_generate(&out, service.as_deref())
        }
        Command::Proto { out, facade } => {
            let out = out.map(|out| from_caller(caller.as_deref(), out));
            proto(out.as_deref(), facade.as_deref())
        }
        Command::User { action } => match action {
            UserAction::Create { username } => user_create(&username),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verbose_echoes_the_command_shell_quoted() {
        let mut command = std::process::Command::new("cargo");
        command.args(["run", "--bin", "shop api", "it's"]);
        assert_eq!(
            trace_line(&command),
            r"cargo run --bin 'shop api' 'it'\''s'"
        );
    }

    #[test]
    fn version_json_carries_the_build_identity() {
        let v = version_json();
        assert_eq!(v["version"], env!("CARGO_PKG_VERSION"));
        assert_eq!(v["msrv"], MSRV);
        assert_eq!(v["scaffold_framework_version"], scaffold::FRAMEWORK_VERSION);
        for field in ["commit", "built", "rustc"] {
            assert!(
                v[field].as_str().is_some_and(|s| !s.is_empty()),
                "{field}: {v}"
            );
        }
        assert!(v["modified"].is_boolean() && v["dorm_linked"].is_boolean());
    }

    #[test]
    fn quiet_and_verbose_are_global_and_exclusive() {
        let parse = |args: &[&str]| crate::cli_command().try_get_matches_from(args);
        assert!(parse(&["seiva", "routes", "-q"]).is_ok());
        assert!(parse(&["seiva", "-v", "routes"]).is_ok());
        assert!(parse(&["seiva", "-q", "-v", "routes"]).is_err());
    }

    #[cfg(feature = "demo")]
    #[test]
    fn openapi_json_is_valid_and_documents_the_demo_facade() {
        let json = builtin_openapi_json(false);
        let doc: serde_json::Value =
            serde_json::from_str(&json).expect("openapi must be valid JSON");
        assert_eq!(doc["openapi"], "3.1.0");
        assert_eq!(doc["info"]["version"], seiva::VERSION);
        // The built-in demonstration facade's `create` operation is present.
        assert!(
            doc["paths"]["/v1/notes"]["post"].is_object(),
            "notes create operation must be documented"
        );
        assert_eq!(
            doc["paths"]["/v1/notes"]["post"]["operationId"],
            "notes_create"
        );
    }

    #[cfg(feature = "demo")]
    #[test]
    fn openapi_compact_and_pretty_carry_the_same_document() {
        let compact = builtin_openapi_json(true);
        let pretty = builtin_openapi_json(false);
        assert!(!compact.contains('\n'), "compact JSON must be single-line");
        assert!(pretty.contains('\n'), "pretty JSON must be multi-line");
        let a: serde_json::Value = serde_json::from_str(&compact).unwrap();
        let b: serde_json::Value = serde_json::from_str(&pretty).unwrap();
        assert_eq!(a, b, "the two styles must encode the same document");
    }

    #[test]
    fn a_freshly_generated_module_passes_the_architecture_lint() {
        // `seiva check` on a new project must be green: the scaffold may not
        // emit code its own fitness functions refuse (the `Scope::Global` of the
        // create use case once did).
        let root = std::env::temp_dir().join(format!("seiva-lint-fresh-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for layer in [false, true] {
            let files = if layer {
                scaffold::module_files_with_dorm_adapter("orders", true)
            } else {
                scaffold::module_files("billing", false)
            }
            .unwrap();
            write_files(&root, &files).unwrap();
        }
        let report = seiva_cli::lint::lint_project(&root).unwrap();
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(report.modules_checked, 2);
        assert!(report.is_clean(), "{:?}", report.violations);
    }

    #[test]
    fn doctor_msrv_matches_the_workspace_and_versions_parse() {
        let workspace =
            std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../Cargo.toml"))
                .unwrap();
        assert!(
            workspace.contains(&format!("rust-version = \"{MSRV}\"")),
            "doctor's MSRV ({MSRV}) must be the workspace rust-version"
        );
        assert_eq!(
            major_minor("rustc 1.94.1 (e408947bf 2026-01-22)"),
            Some((1, 94))
        );
        assert_eq!(major_minor("sqlx-cli 0.8.6"), Some((0, 8)));
        assert_eq!(major_minor("no digits"), None);
        assert!(major_minor("rustc 1.87.0").unwrap() < major_minor(MSRV).unwrap());
        assert!(data_layer_tool(scaffold::DataLayer::External).is_none());
        assert_eq!(
            data_layer_tool(scaffold::DataLayer::Sqlx).unwrap().0,
            "sqlx"
        );
        assert_eq!(
            data_layer_tool(scaffold::DataLayer::SeaOrm).unwrap().0,
            "sea-orm-cli"
        );
    }

    #[test]
    fn task_arguments_are_quoted_for_sh() {
        assert_eq!(sh_quote("--release"), "--release");
        assert_eq!(sh_quote("a b"), "'a b'");
        assert_eq!(sh_quote("it's"), r"'it'\''s'");
        assert_eq!(sh_quote(""), "''");
        assert_eq!(sh_quote("$(rm -rf /)"), "'$(rm -rf /)'");
    }

    #[test]
    fn check_runs_fmt_clippy_lint_then_drift_and_tests_as_asked() {
        let labels = |steps: Vec<CheckStep>| -> Vec<String> {
            steps
                .into_iter()
                .map(|s| match s {
                    CheckStep::Cargo(label, args) => format!("{label}:{}", args.join(" ")),
                    CheckStep::Lint => "lint".to_owned(),
                    CheckStep::Schema => "schema".to_owned(),
                    CheckStep::OpenapiDrift => "openapi".to_owned(),
                })
                .collect()
        };
        assert_eq!(
            labels(check_plan(false, false, false, false)),
            [
                "fmt:fmt --all --check",
                "clippy:clippy --workspace --all-targets -- -D warnings",
                "lint",
                "test:test --workspace",
            ]
        );
        assert_eq!(
            labels(check_plan(true, true, true, true)),
            [
                "fmt:fmt --all",
                "clippy:clippy --workspace --all-targets -- -D warnings",
                "lint",
                "schema",
                "openapi",
            ]
        );
    }

    #[test]
    fn routes_list_each_operation_with_its_permission_then_the_framework() {
        let doc = serde_json::json!({
            "paths": {
                "/v1/notes": {
                    "post": { "operationId": "notes.create", "x-seiva-requires": "notes.create" },
                    "get": { "operationId": "notes.list" }
                },
                "/v1/notes/{id}": { "get": { "operationId": "notes.get", "x-seiva-requires": "notes.read" } }
            }
        });
        let rows = route_rows(&doc);
        let modules: Vec<(&str, &str, &str, &str)> = rows
            .iter()
            .filter(|r| r.source == "module")
            .map(|r| {
                (
                    r.method.as_str(),
                    r.path.as_str(),
                    r.access.as_str(),
                    r.operation.as_str(),
                )
            })
            .collect();
        assert_eq!(
            modules,
            [
                ("GET", "/v1/notes", "public", "notes.list"),
                ("POST", "/v1/notes", "notes.create", "notes.create"),
                ("GET", "/v1/notes/{id}", "notes.read", "notes.get"),
            ]
        );
        let framework: Vec<&str> = rows
            .iter()
            .filter(|r| r.source == "framework")
            .map(|r| r.path.as_str())
            .collect();
        assert_eq!(
            framework,
            [
                "/health/live",
                "/health/ready",
                "/openapi.json",
                "/docs",
                "/redoc",
                "/scalar"
            ]
        );
        assert_eq!(rows.len(), 9);

        let table = route_table(&rows);
        let lines: Vec<&str> = table.lines().collect();
        assert!(lines[0].starts_with("METHOD  PATH"), "{table}");
        // Columns align: every row's ACCESS starts at the header's offset.
        let at = lines[0].find("ACCESS").unwrap();
        assert_eq!(
            &lines[2][at..at + "notes.create".len()],
            "notes.create",
            "{table}"
        );

        let json = route_json(&rows);
        assert_eq!(json[1]["access"], "notes.create");
        assert_eq!(json[1]["source"], "module");
    }

    #[test]
    fn start_binds_loopback_on_the_flag_then_the_environment_then_the_config() {
        // `--port` always wins, even over an exported address.
        assert_eq!(
            start_addr(Some(3000), true, true, 8080).as_deref(),
            Some("127.0.0.1:3000")
        );
        // An address the developer exported is left alone.
        assert_eq!(start_addr(None, true, false, 8080), None);
        assert_eq!(start_addr(None, false, true, 8080), None);
        // Otherwise the configured port (seiva.toml, or the service's module.toml).
        assert_eq!(
            start_addr(None, false, false, 8081).as_deref(),
            Some("127.0.0.1:8081")
        );
    }

    #[test]
    fn start_plan_uses_cargo_watch_when_available_else_plain_run() {
        // Hot-reload: `cargo watch -x "run --bin shop-api"`.
        let (program, args) = start_plan("shop-api", true);
        assert_eq!(program, "cargo");
        assert_eq!(args, vec!["watch", "-x", "run --bin shop-api"]);

        // No cargo-watch: a plain `cargo run --bin shop-api`.
        let (program, args) = start_plan("shop-api", false);
        assert_eq!(program, "cargo");
        assert_eq!(args, vec!["run", "--bin", "shop-api"]);
    }

    #[test]
    fn db_pull_plan_delegates_to_the_dorm_cli() {
        // No DSN: just `db pull --out <path>`.
        let (program, args) = db_pull_plan("dorm", "schema/shop.pulled.schema");
        assert_eq!(program, "dorm");
        assert_eq!(
            args,
            vec!["db", "pull", "--out", "schema/shop.pulled.schema"]
        );
    }

    #[test]
    fn dorm_studio_args_build_the_delegation() {
        // Defaults: just `studio` (read-only, DORM's default port).
        assert_eq!(dorm_studio_args(None, false), vec!["studio"]);
        assert_eq!(
            dorm_studio_args(Some(5599), true),
            vec!["studio", "--port", "5599", "--write"]
        );
    }

    #[test]
    fn dorm_migrate_args_map_dev_and_deploy() {
        // dev → author + apply the next migration by name.
        assert_eq!(
            dorm_migrate_args("dev", Some("add_price")),
            vec!["migrate", "dev", "add_price"]
        );
        // deploy → apply the chain (DORM's default `migrate` subcommand).
        assert_eq!(dorm_migrate_args("deploy", None), vec!["migrate"]);
    }

    /// Asserts a `DbPlan` either spawns a program that is NOT `dorm`, or advises —
    /// the core ADR 0030 guarantee for a non-DORM adapter.
    fn assert_not_dorm(plan: &DbPlan) {
        if let DbPlan::Spawn { program, args } = plan {
            assert_ne!(
                program, "dorm",
                "a non-DORM adapter must not shell out to dorm"
            );
            assert!(
                !args.iter().any(|a| a == "dorm"),
                "no dorm in args: {args:?}"
            );
        }
    }

    #[test]
    fn new_db_plans_point_at_each_native_tool_never_dorm() {
        use scaffold::DataLayer::{External, SeaOrm, Sqlx};
        let args = |plan: DbPlan| match plan {
            DbPlan::Spawn { program, args } => format!("{program} {}", args.join(" ")),
            DbPlan::Advise(_) => "advise".to_owned(),
        };
        assert_eq!(args(init_plan(Sqlx)), "sqlx database create");
        assert_eq!(args(init_plan(SeaOrm)), "sea-orm-cli migrate init");
        assert_eq!(
            args(dev_plan(Sqlx, "add_price")),
            "sqlx migrate add -r add_price"
        );
        assert_eq!(
            args(dev_plan(SeaOrm, "add_price")),
            "sea-orm-cli migrate generate add_price"
        );
        assert_eq!(args(status_plan(Sqlx)), "sqlx migrate info");
        assert_eq!(args(status_plan(SeaOrm)), "sea-orm-cli migrate status");
        assert_eq!(args(rollback_plan(Sqlx, None)), "sqlx migrate revert");
        assert_eq!(
            args(rollback_plan(Sqlx, Some("20261208120000"))),
            "sqlx migrate revert --target-version 20261208120000"
        );
        assert_eq!(
            args(rollback_plan(SeaOrm, None)),
            "sea-orm-cli migrate down"
        );
        // SeaORM counts steps: a version target is advised, never guessed.
        assert_eq!(args(rollback_plan(SeaOrm, Some("3"))), "advise");
        assert_eq!(args(reset_plan(Sqlx)), "sqlx database reset -y");
        assert_eq!(args(reset_plan(SeaOrm)), "sea-orm-cli migrate fresh");
        for layer in [Sqlx, SeaOrm, External] {
            for plan in [
                init_plan(layer),
                dev_plan(layer, "m"),
                status_plan(layer),
                rollback_plan(layer, None),
                reset_plan(layer),
            ] {
                assert_not_dorm(&plan);
            }
        }
        assert_eq!(args(init_plan(External)), "advise");
        assert_eq!(args(reset_plan(External)), "advise");
    }

    #[test]
    fn reset_needs_yes_and_never_runs_in_production() {
        let guard = |yes, envs: &[&str]| reset_guard(yes, envs.iter().copied());
        assert!(guard(false, &[]).is_err());
        assert!(guard(false, &["development"]).is_err());
        // Every spelling the server boots as production, wherever it was set.
        for env in ["production", "PRODUCTION", "prod", "prd", "live", " Prod "] {
            assert!(guard(true, &[env]).is_err(), "{env}");
            assert!(guard(true, &["development", env]).is_err(), "{env} in .env");
        }
        assert!(guard(true, &["prodution"]).is_err(), "unknown is not safe");
        assert!(guard(true, &[]).is_ok());
        assert!(guard(true, &["development"]).is_ok());
        assert_eq!(dorm_down_args("0"), ["migrate", "down", "0"]);
    }

    #[test]
    fn reset_drops_another_machines_database_only_when_it_is_named() {
        let refusal =
            |dsn: &str, named: Option<&str>| reset_target_refusal(&dsn::target(dsn, None), named);
        assert!(refusal("postgres://u:p@localhost/shop", None).is_none());
        let remote = "postgres://u:S3cret@db.prod:5432/shop";
        let message = refusal(remote, None).expect("another machine");
        assert!(
            message.contains("--confirm-target db.prod:5432/shop"),
            "{message}"
        );
        assert!(!message.contains("S3cret"), "{message}");
        assert!(refusal(remote, Some("db.prod:5432/shop")).is_none());
        assert!(refusal(remote, Some("db.staging:5432/shop")).is_some());
        assert!(refusal("${DB}", None).is_some(), "unreadable is not safe");
    }

    #[test]
    fn a_migration_is_numbered_by_the_utc_time() {
        assert_eq!(utc_stamp(0), 19_700_101_000_000);
        assert_eq!(utc_stamp(951_782_399), 20_000_228_235_959);
        assert_eq!(utc_stamp(951_782_400), 20_000_229_000_000);
        assert_eq!(utc_stamp(1_798_761_599), 20_261_231_235_959);
    }

    #[test]
    fn migrate_plan_points_at_the_native_tool_never_dorm() {
        use scaffold::DataLayer::{External, SeaOrm, Sqlx};
        assert_eq!(
            migrate_plan(Sqlx),
            DbPlan::Spawn {
                program: "sqlx".to_owned(),
                args: vec!["migrate".to_owned(), "run".to_owned()],
            }
        );
        assert_eq!(
            migrate_plan(SeaOrm),
            DbPlan::Spawn {
                program: "sea-orm-cli".to_owned(),
                args: vec!["migrate".to_owned(), "up".to_owned()],
            }
        );
        assert!(matches!(migrate_plan(External), DbPlan::Advise(_)));
        for layer in [Sqlx, SeaOrm, External] {
            assert_not_dorm(&migrate_plan(layer));
        }
    }

    #[test]
    fn pull_plan_uses_sea_orm_cli_and_advises_for_sqlx() {
        use scaffold::DataLayer::{External, SeaOrm, Sqlx};
        // SeaORM reverse-engineers entities to the out dir; no DSN in the arguments.
        assert_eq!(
            pull_plan(SeaOrm, "src/entity"),
            DbPlan::Spawn {
                program: "sea-orm-cli".to_owned(),
                args: vec![
                    "generate".to_owned(),
                    "entity".to_owned(),
                    "-o".to_owned(),
                    "src/entity".to_owned(),
                ],
            }
        );
        // sqlx has no introspection; external is the user's own tooling.
        assert!(matches!(pull_plan(Sqlx, "x"), DbPlan::Advise(_)));
        assert!(matches!(pull_plan(External, "x"), DbPlan::Advise(_)));
        for layer in [Sqlx, SeaOrm, External] {
            assert_not_dorm(&pull_plan(layer, "out"));
        }
    }

    #[test]
    fn studio_plan_advises_for_non_dorm_adapters() {
        use scaffold::DataLayer::{External, SeaOrm, Sqlx};
        for layer in [Sqlx, SeaOrm, External] {
            let plan = studio_plan(layer);
            assert!(matches!(plan, DbPlan::Advise(_)));
            assert_not_dorm(&plan);
        }
    }

    #[test]
    fn resolve_reload_honours_the_flags_and_availability() {
        // Auto-detect with neither flag: follows availability.
        assert_eq!(resolve_reload(false, false, true), Ok(true));
        assert_eq!(resolve_reload(false, false, false), Ok(false));
        // `--no-watch` always disables, even when cargo-watch is present.
        assert_eq!(resolve_reload(false, true, true), Ok(false));
        // `--watch` forces reload when available.
        assert_eq!(resolve_reload(true, false, true), Ok(true));
        // `--watch` without cargo-watch is an actionable error.
        assert!(resolve_reload(true, false, false).is_err());
    }

    /// An installed CLI must write **no** `[patch.crates-io]`: with
    /// `cargo install seiva-cli` the CLI crate's manifest dir is
    /// `<CARGO_HOME>/registry/src/<index>/seiva-cli-<v>`, two levels above which
    /// is `<CARGO_HOME>/registry/src` — a directory that exists but holds no
    /// `crates/seiva`. Writing a patch there named a path that never existed and
    /// made `cargo build` fail on every freshly generated project. This asserts
    /// the decision over that exact layout, so the regression cannot return.
    #[test]
    fn the_cargo_registry_is_not_a_framework_checkout() {
        let work = std::env::temp_dir().join(format!("seiva-checkout-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&work);
        let registry_src = work.join("registry").join("src");
        let installed = registry_src
            .join("index.crates.io-abc123")
            .join("seiva-cli-0.2.6");
        std::fs::create_dir_all(&installed).expect("create the registry layout");

        // What `framework_checkout` derives from CARGO_MANIFEST_DIR: two levels up.
        let derived = installed
            .parent()
            .and_then(Path::parent)
            .expect("two levels up");
        assert_eq!(derived, registry_src);
        assert!(
            !is_framework_checkout(derived),
            "the cargo registry must not pass as a framework checkout"
        );

        // A real checkout does: the framework crates are there to point at.
        let checkout = work.join("seiva");
        std::fs::create_dir_all(checkout.join("crates").join("seiva")).expect("create checkout");
        std::fs::write(
            checkout.join("crates").join("seiva").join("Cargo.toml"),
            "[package]\n",
        )
        .expect("write the framework manifest");
        assert!(is_framework_checkout(&checkout));

        let _ = std::fs::remove_dir_all(&work);
    }

    /// `cargo install --git` builds the CLI in cargo's cache, which holds a whole
    /// checkout. Measured with 0.5.0: the generated manifest named a path under the
    /// installer's home, so the project built there and failed for everybody else.
    #[test]
    fn a_cli_installed_from_git_names_a_revision_and_never_its_cache() {
        let cache = "/home/x/.cargo/git/checkouts/seiva-291a3900b6193f75/319688a";
        let source = FrameworkSource::of_checkout(cache.to_owned());
        assert_eq!(source, FrameworkSource::Git("319688a".to_owned()));
        let section = source.patch_section().expect("a patch is needed");
        assert!(
            section.contains("rev = \"319688a\"") && !section.contains("/home/x"),
            "{section}"
        );

        // A directory somebody works in keeps its path, whatever it is called.
        for work in [
            "/home/x/seiva",
            "/home/x/git/checkouts/seiva",
            "/w/seiva-1/319688a",
        ] {
            assert_eq!(
                FrameworkSource::of_checkout(work.to_owned()),
                FrameworkSource::Checkout(work.to_owned())
            );
        }
        assert_eq!(FrameworkSource::Registry.patch_section(), None);
    }

    /// `seiva upgrade` sets the requirements to this binary's version; the patch has
    /// to follow, or the project asks for a version nothing provides.
    #[test]
    fn upgrade_moves_the_patch_with_the_requirements() {
        let base = "[workspace]\nresolver = \"2\"\n";
        let git = |rev: &str| format!("{base}{}", scaffold::workspace_git_patch_section(rev));
        let cached = format!(
            "{base}{}",
            scaffold::workspace_patch_section("/home/x/.cargo/git/checkouts/seiva-29/319688a")
        );
        let from_git = FrameworkSource::Git("abcdef1".to_owned());
        let repaired = |manifest: &str, source: &FrameworkSource| {
            repair_framework_patch(manifest, source).map(|(text, _)| text)
        };

        // No patch, somebody's cache, an older revision: all end on this revision.
        for before in [base.to_owned(), cached.clone(), git("319688a")] {
            assert_eq!(
                repaired(&before, &from_git),
                Some(git("abcdef1")),
                "{before}"
            );
        }
        assert_eq!(repaired(&git("abcdef1"), &from_git), None, "already right");

        // From crates.io the published version is enough.
        let registry = FrameworkSource::Registry;
        assert_eq!(repaired(&git("319688a"), &registry).as_deref(), Some(base));
        assert_eq!(repaired(&cached, &registry).as_deref(), Some(base));
        assert_eq!(repaired(base, &registry), None);

        // The same on the machine that ran the install, where the cache still
        // exists: the project builds there, so only the path gives it away.
        let work = std::env::temp_dir().join(format!("seiva-cache-{}", std::process::id()));
        let live_cache = work.join("git/checkouts/seiva-29/319688a");
        std::fs::create_dir_all(live_cache.join("crates/seiva")).expect("create the cache");
        std::fs::write(live_cache.join("crates/seiva/Cargo.toml"), "[package]\n")
            .expect("write the framework manifest");
        let live = format!(
            "{base}{}",
            scaffold::workspace_patch_section(&live_cache.to_string_lossy())
        );
        assert_eq!(dead_framework_patch(&live), None, "the cache is there");
        assert_eq!(repaired(&live, &from_git), Some(git("abcdef1")));
        assert_eq!(repaired(&live, &registry).as_deref(), Some(base));
        let _ = std::fs::remove_dir_all(&work);

        // A framework developer's binary does not touch a git patch.
        let dev = FrameworkSource::Checkout("/home/x/seiva".to_owned());
        assert_eq!(repaired(&git("319688a"), &dev), None);

        // The user's own patch is never doubled or replaced.
        let mine = format!("{base}\n[patch.crates-io]\nserde = {{ path = \"/s\" }}\n");
        assert_eq!(repaired(&mine, &from_git), None);

        // Neither is a patch to a checkout that exists.
        let here = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let here = std::fs::canonicalize(here).expect("the framework checkout");
        if cargo_git_revision(&here).is_none() {
            let live = format!(
                "{base}{}",
                scaffold::workspace_patch_section(&here.to_string_lossy())
            );
            assert_eq!(repaired(&live, &from_git), None);
            assert_eq!(repaired(&live, &registry), None);
        }
    }

    /// `seiva routes` and `seiva openapi` must refuse a project they cannot read,
    /// instead of hanging on its binary.
    ///
    /// Measured with the published 0.3.0 CLI on a `worker` project: both printed
    /// «building `wk-api` to read this project's facades ...» and never came
    /// back — killed at 120 s, with the app still looping. Only `app_main_rs`
    /// implements the `SEIVA_EMIT` branch (3 mentions; `worker_main_rs`,
    /// `gateway_main_rs` and `event_main_rs` have 0), so this bites three of the
    /// four kinds.
    #[test]
    fn a_project_that_cannot_emit_its_contract_is_refused_before_it_is_run() {
        use scaffold::ProjectKind::{Api, Event, Gateway, Worker};
        let emits = "if let Ok(kind) = std::env::var(\"SEIVA_EMIT\") {";

        for kind in [Worker, Gateway, Event] {
            let reason = emit_refusal(kind, false, "wk-api", Some("fn main() {}"))
                .expect("a kind whose template never emits must be refused");
            assert!(
                reason.contains(kind.as_str()) && reason.contains("hang"),
                "{kind:?}: {reason}"
            );
            // Even with the branch somehow present, the kind decides: it hosts no
            // facades, so there is no contract to ask for.
            assert!(emit_refusal(kind, false, "wk-api", Some(emits)).is_some());
            // A split service always emits: it is a module of an api project.
            assert_eq!(emit_refusal(kind, true, "notes-service", Some(emits)), None);
        }

        assert_eq!(emit_refusal(Api, false, "demo-api", Some(emits)), None);
        // An api project generated before the branch existed hangs the same way.
        let old = emit_refusal(Api, false, "demo-api", Some("fn main() {}"))
            .expect("a main that ignores SEIVA_EMIT must be refused");
        assert!(
            old.contains("apps/demo-api/src/main.rs") && old.contains("SEIVA_EMIT"),
            "{old}"
        );
        // No main.rs to read: let cargo say what is wrong, not this guard.
        assert_eq!(emit_refusal(Api, false, "demo-api", None), None);

        // And the question is asked before anything is built or run.
        let body = {
            let source = include_str!("main.rs");
            let start = source
                .find("\nfn project_openapi_json(")
                .expect("the helper is here");
            let rest = &source[start + 1..];
            &rest[..rest.find("\nfn ").unwrap_or(rest.len())]
        };
        let asks_at = body
            .find("refuse_if_cannot_emit(")
            .expect("the helper asks");
        let runs_at = body
            .find("Command::new(\"cargo\")")
            .expect("the helper runs cargo");
        assert!(
            asks_at < runs_at,
            "the refusal must come before the build: ask at {asks_at}, run at {runs_at}"
        );

        // `seiva proto` runs the same binary with `SEIVA_EMIT=proto` through a
        // path of its own, and hung on a worker exactly the same way. Every
        // caller that spawns a composition root must ask first.
        let source = include_str!("main.rs");
        for function in ["\nfn project_openapi_json(", "\nfn emit_project_proto("] {
            let start = source.find(function).expect("the function is here");
            let rest = &source[start + 1..];
            let body = &rest[..rest.find("\nfn ").unwrap_or(rest.len())];
            let asks = body
                .find("refuse_if_cannot_emit(")
                .unwrap_or_else(|| panic!("{function} must ask before it spawns"));
            let spawns = body
                .find("Command::new(\"cargo\")")
                .unwrap_or_else(|| panic!("{function} spawns cargo"));
            assert!(
                asks < spawns,
                "{function}: ask at {asks}, spawn at {spawns}"
            );
        }
    }

    /// `seiva db` must not hand the job to the adapter's tool and let the tool
    /// speak for Seiva. Measured on a generated `api` project with the sqlx
    /// default: `seiva db init`, `status`, `migrate` and `rollback` all answered
    /// `error: \`--database-url\` or \`DATABASE_URL\` must be set` — a flag
    /// `seiva db init --database-url …` rejects with rc 2 — while the generated
    /// project names `DATABASE_URL` in no file at all. With a `.env` in place,
    /// `status` answered `error: while resolving migrations: error canonicalizing
    /// path migrations`, meaning only that no migration had been authored yet.
    #[test]
    fn db_asks_for_what_the_adapter_will_need_before_handing_over_the_job() {
        // `dev` is the regression guard: it needs NO database (sqlx migrate add
        // only writes a file) and was measured working without one.
        assert!(!db_action_needs_database_url("dev"));
        assert_eq!(db_prerequisite_refusal("dev", "loja", false, false), None);
        for action in ["init", "status", "migrate", "rollback", "reset"] {
            assert!(
                db_action_needs_database_url(action),
                "`seiva db {action}` reaches the database"
            );
            let refusal = db_prerequisite_refusal(action, "loja", false, false)
                .unwrap_or_else(|| panic!("`{action}` without a URL must refuse"));
            assert!(
                refusal.contains("DATABASE_URL=postgres://seiva:seiva@127.0.0.1:5432/loja"),
                "the refusal shows a URL naming this project: {refusal}"
            );
            assert!(
                refusal.contains("takes no flag for it"),
                "and says the flag the tool advertises is not ours: {refusal}"
            );
            assert!(
                refusal.contains("in memory"),
                "and that a project runs without a database at all: {refusal}"
            );
        }

        // With a URL, the missing chain is its own answer — and it points at the
        // command that fills it, not at `canonicalizing path`.
        let refusal = db_prerequisite_refusal("status", "loja", true, true)
            .expect("no migrations is a refusal of its own");
        assert!(
            refusal.contains("no `migrations/` here") && refusal.contains("seiva db dev <name>"),
            "the refusal names the gap and the command that fills it: {refusal}"
        );
        assert!(
            !refusal.contains("canonicalizing"),
            "the tool's own wording must not be what the user reads: {refusal}"
        );
        // Everything in place: nothing is refused.
        assert_eq!(db_prerequisite_refusal("status", "loja", true, false), None);

        // The `.env` reading, which is what keeps a configured project working:
        // sqlx loads that file itself, so finding the assignment there counts.
        assert!(dotenv_assigns_database_url("DATABASE_URL=postgres://x\n"));
        assert!(dotenv_assigns_database_url(
            "  export DATABASE_URL = postgres://x\n"
        ));
        assert!(dotenv_assigns_database_url(
            "APP_ENV=dev\nDATABASE_URL=postgres://x\n"
        ));
        assert!(!dotenv_assigns_database_url(
            "# DATABASE_URL=postgres://x\n"
        ));
        assert!(!dotenv_assigns_database_url(
            "SHADOW_DATABASE_URL=postgres://x\n"
        ));
        assert!(!dotenv_assigns_database_url(
            "DATABASE_URL_REPLICA=postgres://x\n"
        ));
        assert!(!dotenv_assigns_database_url("APP_ENV=dev\n"));

        // The ORDER: ask before spawning the tool, not after it has spoken.
        let source = include_str!("main.rs");
        let body = source
            .split_once("\nfn run_db_plan(")
            .expect("run_db_plan is in this file")
            .1;
        let body = body.split_once("\n/// ").expect("the next item").0;
        let asks = body
            .find("db_prerequisite_refusal(")
            .expect("run_db_plan asks");
        let spawns = body
            .find("Command::new(")
            .expect("run_db_plan spawns the tool");
        assert!(
            asks < spawns,
            "run_db_plan must ask before it spawns: ask at {asks}, spawn at {spawns}"
        );
    }

    /// `seiva start` must not spend a whole build to discover the port is taken.
    ///
    /// Measured on a generated `api` project with another process holding
    /// `127.0.0.1:8094`: the command printed «seiva: serving on
    /// http://127.0.0.1:8094», compiled, and then emitted the server's raw JSON
    /// line — `failed to bind the HTTP listener: Address already in use (os error
    /// 98)` — before exiting 1. The address was knowable before a single crate
    /// was compiled, and a busy port is the most ordinary way a first run fails.
    #[test]
    fn start_measures_the_address_before_it_spends_a_build() {
        use std::net::TcpListener;

        // The decision is pure.
        assert_eq!(busy_addr_refusal("127.0.0.1:8080", false), None);
        let refusal = busy_addr_refusal("127.0.0.1:8080", true).expect("a taken address refuses");
        assert!(
            refusal.contains("127.0.0.1:8080") && refusal.contains("sport = :8080"),
            "the refusal names the address and how to see what holds it: {refusal}"
        );
        assert!(refusal.contains("--port"), "and the way out: {refusal}");

        // The measurement is real: a live listener makes its own address busy,
        // and releasing it frees the address again.
        //
        // The second half is a claim about the whole machine, not about this
        // test: between the drop and the question, any other process may take
        // the ephemeral port back, and on this machine one once did (the test
        // failed a single time in a full parallel suite and passed 5/5 alone).
        // So each attempt proves its own window — after asking, it takes the
        // address back, and an attempt that cannot is evidence of nothing and
        // is retried on a fresh port. A real regression, `addr_in_use` calling
        // a free address busy, has no window to blame: it fails every attempt.
        let mut answered_free = false;
        for _ in 0..8 {
            let held = TcpListener::bind("127.0.0.1:0").expect("the test can take a port");
            let addr = held
                .local_addr()
                .expect("the listener has an address")
                .to_string();
            assert!(addr_in_use(&addr), "{addr} is held by this test");
            drop(held);
            let answer = addr_in_use(&addr);
            // Taking the address back is what makes the answer above admissible:
            // it says nobody else was holding it when we asked.
            if let Ok(back) = TcpListener::bind(&addr) {
                drop(back);
                if !answer {
                    answered_free = true;
                    break;
                }
            }
        }
        assert!(
            answered_free,
            "addr_in_use must answer false for an address this test just released, \
             and in eight attempts on free ports it never did"
        );

        // The ORDER, which is the defect: ask before spawning cargo, and before
        // the banner that promises the URL.
        let source = include_str!("main.rs");
        let body = source
            .split_once("\nfn start(watch:")
            .expect("start is in this file")
            .1;
        let body = body.split_once("\n/// ").expect("the next item").0;
        let asks = body
            .find("addr_in_use(")
            .expect("start measures the address");
        for later in ["start_banner(", "hand_over("] {
            let at = body
                .find(later)
                .unwrap_or_else(|| panic!("start reaches `{later}`"));
            assert!(
                asks < at,
                "start must measure before `{later}`: ask at {asks}, it at {at}"
            );
        }
    }

    #[test]
    fn only_a_task_that_is_one_program_replaces_the_shell() {
        let known = |program: &str| ["cargo", "echo", "seiva"].contains(&program);
        for (line, expected) in [
            ("cargo run", "exec cargo run"),
            (
                "seiva openapi > openapi.json",
                "exec seiva openapi > openapi.json",
            ),
            ("cargo build && cargo run", "cargo build && cargo run"),
            ("cargo run | tee log", "cargo run | tee log"),
            ("PORT=1 cargo run", "PORT=1 cargo run"),
            ("cd apps", "cd apps"),
            ("echo hi", "echo hi"),
            ("", ""),
        ] {
            assert_eq!(task_script(line, known), expected);
        }
    }

    /// `seiva start` must not promise an HTTP address a project does not serve.
    ///
    /// Measured on a `worker` project generated by the published 0.3.0 CLI: the
    /// command printed «serving on http://127.0.0.1:8080», the worker loop ran
    /// (two passes, graceful stop), and `curl` on `/health/live`,
    /// `/openapi.json` and `/` answered `000` — connection refused. Nothing ever
    /// listened. `ProjectKind::serves_http` already knew; `start` did not ask.
    #[test]
    fn start_only_promises_an_address_where_something_listens() {
        use scaffold::ProjectKind::{Api, Event, Gateway, Worker};

        for kind in [Api, Gateway] {
            let line = start_banner(kind, false, Some("127.0.0.1:8080"));
            assert_eq!(line, "seiva: serving on http://127.0.0.1:8080", "{kind:?}");
        }
        for kind in [Worker, Event] {
            let line = start_banner(kind, false, Some("127.0.0.1:8080"));
            assert!(
                !line.contains("http://") && line.contains("no HTTP surface"),
                "a {kind:?} project serves nothing, and the banner must say so: {line}"
            );
            assert!(line.contains(kind.as_str()), "{line}");
            // A split service of an api project always serves, whatever is asked.
            assert_eq!(
                start_banner(kind, true, Some("127.0.0.1:8081")),
                "seiva: serving on http://127.0.0.1:8081"
            );
        }

        // No address resolved: the environment decides, and only for a kind that
        // serves at all.
        assert!(start_banner(Api, false, None).contains("SEIVA_HTTP_ADDR"));
        assert!(start_banner(Worker, false, None).contains("no HTTP surface"));

        // And `start` asks before it exports the address: a worker gets no
        // SEIVA_HTTP_ADDR, because nothing of it reads one.
        let body = {
            let source = include_str!("main.rs");
            let start = source.find("\nfn start(watch:").expect("start is here");
            let rest = &source[start + 1..];
            &rest[..rest.find("\nfn ").unwrap_or(rest.len())]
        };
        let asks_at = body
            .find("kind.serves_http()")
            .expect("start asks the kind");
        let exports_at = body
            .find("command.env(HTTP_ADDR_ENV, addr)")
            .expect("start exports the address");
        assert!(
            asks_at < exports_at,
            "start must ask before it exports: ask at {asks_at}, export at {exports_at}"
        );
    }

    /// Every project generated before 0.3.0 by a CLI installed from crates.io
    /// carries a dead `[patch.crates-io]`, and `seiva upgrade` is the only thing
    /// that can still save it.
    ///
    /// Measured with the published CLIs: a project generated by 0.2.6 fails
    /// `cargo build` with «patch location … does not contain packages matching
    /// `seiva`», and `seiva upgrade` from 0.3.0 reported three changes, none of
    /// them this one, so the project stayed dead after following the documented
    /// upgrade path. The decision is asserted here over the two layouts that
    /// matter: the registry (dead) and a real checkout (kept — a framework
    /// developer builds through it).
    #[test]
    fn upgrade_removes_a_patch_that_points_where_no_checkout_is() {
        let work = std::env::temp_dir().join(format!("seiva-deadpatch-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&work);
        let registry_src = work.join("registry").join("src");
        std::fs::create_dir_all(&registry_src).expect("create the registry layout");

        let manifest = format!(
            "[workspace]\nresolver = \"2\"\n{}",
            scaffold::workspace_patch_section(&registry_src.to_string_lossy())
        );
        assert_eq!(
            dead_framework_patch(&manifest).as_deref(),
            Some(registry_src.to_string_lossy().as_ref()),
            "a patch into the registry is dead: no `crates/seiva` under it"
        );

        // A real checkout is not dead, and must survive the upgrade.
        let checkout = work.join("seiva");
        std::fs::create_dir_all(checkout.join("crates").join("seiva")).expect("create checkout");
        std::fs::write(
            checkout.join("crates").join("seiva").join("Cargo.toml"),
            "[package]\n",
        )
        .expect("write the framework manifest");
        let alive = format!(
            "[workspace]\nresolver = \"2\"\n{}",
            scaffold::workspace_patch_section(&checkout.to_string_lossy())
        );
        assert!(
            dead_framework_patch(&alive).is_none(),
            "a patch that really does name a checkout is kept"
        );

        // And the removal is wired into `upgrade`, ahead of writing the file.
        let body = {
            let source = include_str!("main.rs");
            let start = source.find("\nfn upgrade(").expect("upgrade is here");
            let rest = &source[start + 1..];
            &rest[..rest.find("\nfn ").unwrap_or(rest.len())]
        };
        let decides_at = body
            .find("repair_framework_patch(&new")
            .expect("upgrade repairs the patch");
        let writes_at = body
            .find("writes.push((path, new))")
            .expect("upgrade writes");
        assert!(
            decides_at < writes_at,
            "upgrade must decide before it writes: decision at {decides_at}, write at {writes_at}"
        );

        let _ = std::fs::remove_dir_all(&work);
    }

    /// `seiva module new` in a worker, gateway or event project must refuse
    /// BEFORE it writes anything. It used to write the five module crates and
    /// only then fail with «module files written, but registration failed:
    /// reading ./schema/app.schema: No such file or directory», leaving the
    /// project half-modified and blaming a missing file for a shape decision
    /// (ADR 0024: only `api` hosts business modules). Measured with the
    /// published 0.3.0 CLI on all three kinds.
    #[test]
    fn module_new_refuses_a_kind_that_hosts_no_modules_before_writing() {
        let manifest = |kind: &str| format!("[project]\nname = \"app\"\nkind = \"{kind}\"\n");

        // The decision, over every kind the CLI accepts.
        assert!(module_refusal(&manifest("api")).is_none());
        for kind in ["worker", "gateway", "event"] {
            let refusal = module_refusal(&manifest(kind))
                .unwrap_or_else(|| panic!("a `{kind}` project must be refused"));
            assert!(
                refusal.contains(kind) && refusal.contains("--kind api"),
                "the refusal must name the kind and the way out: {refusal}"
            );
            assert!(
                !refusal.contains("No such file"),
                "a shape decision must not be reported as a missing file: {refusal}"
            );
        }
        // A manifest that names no kind defaults to `api`, so it is allowed —
        // an old project written before the key existed keeps working.
        assert!(module_refusal("[project]\nname = \"app\"\n").is_none());

        // The ORDER, which is the actual defect: the refusal has to come before
        // the first write. Asserted on position in `module_new`'s own source,
        // because a guard moved below the write would still pass every check
        // above while leaving exactly the same half-written project.
        let source = include_str!("main.rs");
        let body = source
            .split_once("\nfn module_new(")
            .expect("module_new is in this file")
            .1;
        let body = body.split_once("\nfn ").expect("the next item").0;
        let refusal_at = body
            .find("module_refusal(")
            .expect("module_new calls the guard");
        let writes_at = body.find(".commit()").expect("module_new writes the files");
        assert!(
            refusal_at < writes_at,
            "module_new must refuse before it writes: guard at {refusal_at}, write at {writes_at}"
        );
    }

    /// A second module whose route prefix is already taken must be refused BEFORE
    /// anything is written. `account` and `accounts` both pluralise to `accounts`:
    /// the scaffold accepted both, `seiva check` reported «all 4 steps passed», and
    /// `seiva start` then died with rc 101 inside `Router::merge` —
    /// «Overlapping method route. Handler for `GET /v1/accounts` already exists»,
    /// which names neither module. Measured on a generated `api` project.
    #[test]
    fn module_new_refuses_a_name_whose_route_prefix_is_already_taken() {
        let api = "[project]\nname = \"shop\"\nkind = \"api\"\n";
        let with_account = format!("{api}\n[modules.account]\ndata = \"sqlx\"\n");

        // An empty project takes any valid name.
        assert!(collision_refusal(api, "account").is_none());
        assert!(collision_refusal(api, "accounts").is_none());
        // A module that mounts somewhere else is fine next to `account`.
        assert!(collision_refusal(&with_account, "notes").is_none());

        // The collision itself: distinct names, one prefix.
        let refusal = collision_refusal(&with_account, "accounts")
            .expect("`accounts` collides with the existing `account`");
        assert!(
            refusal.contains("accounts") && refusal.contains("`account`"),
            "the refusal names both modules: {refusal}"
        );
        assert!(
            refusal.contains("/<version>/accounts"),
            "and the prefix they would share: {refusal}"
        );
        assert!(
            !refusal.contains("Overlapping method route"),
            "the point is to never reach axum's message: {refusal}"
        );

        // The exact name again is a different refusal: it would overwrite.
        let taken = collision_refusal(&with_account, "account")
            .expect("a module that already exists is refused");
        assert!(
            taken.contains("already has a module named `account`")
                && taken.contains("seiva service add"),
            "the refusal says what to do instead of overwriting, in the living \
             spelling (ADR 0056 D4): {taken}"
        );

        // The rule is the runtime's own, not a second guess: `y` -> `ies`.
        assert_eq!(scaffold::module_resource_segment("category"), "categories");
        assert_eq!(
            scaffold::module_resource_segment("order_items"),
            "orderitems"
        );
        let with_category = format!("{api}\n[modules.category]\ndata = \"sqlx\"\n");
        assert!(
            collision_refusal(&with_category, "categories").is_some(),
            "`category` and `categories` share `/v1/categories`"
        );

        // The ORDER, which is the defect: the guard has to come before the first
        // write, and before the dry-run report that promises one.
        let source = include_str!("main.rs");
        let body = source
            .split_once("\nfn module_new(")
            .expect("module_new is in this file")
            .1;
        let body = body.split_once("\nfn ").expect("the next item").0;
        let guard_at = body
            .find("collision_refusal(")
            .expect("module_new calls the guard");
        for later in [".commit()", "print_dry_run("] {
            let at = body
                .find(later)
                .unwrap_or_else(|| panic!("module_new reaches `{later}`"));
            assert!(
                guard_at < at,
                "the guard must precede `{later}`: guard at {guard_at}, it at {at}"
            );
        }
    }

    /// A refusal must not advise a command this same CLI refuses. In a `worker`,
    /// `gateway` or `event` project, `seiva module split <name>` (and its alias
    /// `seiva generate service <name>`) answered «no module `notes` here … Create
    /// it with `seiva module new notes`» — and `seiva module new notes` there
    /// answers «a `worker` project does not host business modules» (ADR 0024).
    /// Measured on a generated `worker`: both commands gave the advice, rc 1.
    #[test]
    fn a_refusal_never_advises_a_command_this_cli_refuses() {
        let manifest = |kind: &str| format!("[project]\nname = \"app\"\nkind = \"{kind}\"\n");

        // In an `api` project the advice is the right one and stays.
        let api = missing_module_refusal(&manifest("api"), "notes");
        assert!(
            api.contains("seiva module new notes"),
            "an api project really can create it: {api}"
        );
        // And a manifest written before the key existed defaults to `api`.
        assert!(
            missing_module_refusal("[project]\nname = \"app\"\n", "notes")
                .contains("seiva module new notes")
        );

        for kind in ["worker", "gateway", "event"] {
            let refusal = missing_module_refusal(&manifest(kind), "notes");
            assert!(
                !refusal.contains("seiva module new"),
                "a `{kind}` project must not be told to run a command it refuses: {refusal}"
            );
            assert!(
                refusal.contains(kind) && refusal.contains("ADR 0024"),
                "the refusal names the kind and the rule: {refusal}"
            );
            assert!(
                refusal.contains("--kind api"),
                "and where splitting does apply: {refusal}"
            );
            assert!(
                refusal.contains("seiva start"),
                "and that this project is already a service of its own: {refusal}"
            );
        }

        // The two refusals agree: what `module split` sends you to, `module new`
        // accepts. Neither points at a wall the other has built.
        for kind in ["api", "worker", "gateway", "event"] {
            let advises_new =
                missing_module_refusal(&manifest(kind), "notes").contains("seiva module new");
            let new_refuses = module_refusal(&manifest(kind)).is_some();
            assert!(
                !(advises_new && new_refuses),
                "`{kind}`: split advises `module new` while `module new` refuses it"
            );
        }
    }

    /// `seiva expand` must not hand a virtual workspace to `cargo expand` and let
    /// cargo explain Seiva's own layout. Measured in every generated project, of
    /// every kind: `seiva expand` answered `error: manifest path
    /// \`…/Cargo.toml\` is a virtual manifest, but this command requires running
    /// against an actual package in this workspace`, rc 1 — while the documented
    /// form, `seiva expand -p <module>-facade`, works (rc 0).
    #[test]
    fn expand_refuses_a_virtual_workspace_instead_of_letting_cargo_explain_it() {
        let modules = vec!["pedidos".to_owned(), "clientes".to_owned()];

        // The bare form inside a project: refused, with the three ways in.
        let refusal = expand_refusal(true, false, Some("loja"), &modules)
            .expect("a bare expand in a virtual workspace is refused");
        assert!(
            refusal.contains("seiva expand -p pedidos-facade")
                && refusal.contains("seiva expand -p pedidos-interface")
                && refusal.contains("seiva expand -p loja-api"),
            "the refusal shows what to expand, named for this project: {refusal}"
        );
        assert!(
            !refusal.contains("virtual manifest,"),
            "cargo's own wording is not what the user should read: {refusal}"
        );

        // A project with no module yet says so rather than inventing a crate.
        let empty =
            expand_refusal(true, false, Some("loja"), &[]).expect("still refused without modules");
        assert!(
            empty.contains("seiva module new <name>") && !empty.contains("-facade"),
            "no module means no facade to name: {empty}"
        );

        // Nothing is refused once the arguments point somewhere, when the root
        // really does carry a package, or outside a Seiva project.
        assert_eq!(expand_refusal(true, true, Some("loja"), &modules), None);
        assert_eq!(expand_refusal(false, false, Some("loja"), &modules), None);
        assert_eq!(expand_refusal(true, false, None, &modules), None);

        // What counts as pointing somewhere.
        for args in [
            vec!["-p", "pedidos-facade"],
            vec!["-ppedidos-facade"],
            vec!["--package", "pedidos-facade"],
            vec!["--package=pedidos-facade"],
            vec!["--manifest-path", "modules/pedidos/facade/Cargo.toml"],
            vec!["--lib"],
            vec!["--bin", "loja-api"],
        ] {
            let args: Vec<String> = args.into_iter().map(str::to_owned).collect();
            assert!(
                expand_is_targeted(&args),
                "`{args:?}` names a target for cargo"
            );
        }
        for args in [vec![], vec!["--color=always"], vec!["--ugly"]] {
            let args: Vec<String> = args.into_iter().map(str::to_owned).collect();
            assert!(!expand_is_targeted(&args), "`{args:?}` names nothing");
        }

        // The virtual-manifest reading, which is the whole premise.
        assert!(manifest_is_virtual(
            "[workspace]\nmembers = [\"apps/loja-api\"]\n\n[workspace.package]\nversion = \"0.1.0\"\n"
        ));
        assert!(!manifest_is_virtual(
            "[package]\nname = \"thing\"\n\n[dependencies]\n"
        ));
        assert!(
            !manifest_is_virtual("[workspace]\n\n[package]\nname = \"root\"\n"),
            "a root that is both a workspace and a package carries code"
        );
        assert!(
            manifest_is_virtual("[workspace]\n\n[package.metadata.docs]\nx = 1\n"),
            "`[package.metadata.…]` is not a `[package]`"
        );

        // The ORDER: ask before spawning cargo.
        let source = include_str!("main.rs");
        let body = source
            .split_once("\nfn expand(args:")
            .expect("expand is in this file")
            .1;
        let body = body.split_once("\n/// ").expect("the next item").0;
        let asks = body.find("expand_refusal(").expect("expand asks");
        let spawns = body.find("Command::new(").expect("expand spawns cargo");
        assert!(
            asks < spawns,
            "expand must ask before it spawns: ask at {asks}, spawn at {spawns}"
        );
    }

    /// `seiva doctor` must not tell a project that a DORM gateway is linked.
    /// It said `dorm gateway: linked (feature `dorm`)` on every default build,
    /// directly under `data layer: sqlx`, which contradicted it — and claimed a
    /// gateway that no binary carries, because the `dorm` feature of the `seiva`
    /// crate pulls in nothing at all. Both halves are pinned here: the feature
    /// really is empty, and the report does not promise a link.
    #[test]
    fn the_dorm_feature_links_nothing_and_doctor_does_not_claim_it_does() {
        // Half one, the root fact: the feature list is empty. If a later change
        // makes it pull the gateway in, this fails and the wording below has to
        // be revisited with it, instead of quietly going stale again.
        let manifest =
            std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../seiva/Cargo.toml"))
                .expect("read the seiva manifest");
        assert!(
            manifest.contains("\ndorm = []"),
            "the `dorm` feature of the `seiva` crate must link nothing; \
             if it now pulls the gateway in, fix `seiva doctor`'s wording too"
        );

        // Half two: the reported line. Whatever the feature is set to, no row
        // may read as "a DORM gateway is linked into this binary".
        let findings = doctor_findings();
        let dorm = findings
            .iter()
            .find(|f| f.group == "binary" && f.name == "dorm feature")
            .expect("doctor reports the dorm feature under `binary`");
        assert!(
            !dorm.detail.starts_with("linked"),
            "doctor claimed a linked gateway: {}",
            dorm.detail
        );
        if seiva::DORM_ENABLED {
            assert!(
                dorm.detail.contains("no gateway linked"),
                "with the feature on, doctor must say no gateway is linked: {}",
                dorm.detail
            );
        } else {
            assert_eq!(dorm.detail, "off");
        }

        // Half three: the `--version` card, which said it louder. Its row was
        // labelled `data layer` and read "DORM linked", so every user was told
        // their data layer was DORM while the default scaffold is sqlx.
        let card = long_version_text();
        assert!(
            !card.contains("DORM linked"),
            "the --version card claimed a linked DORM data layer:\n{card}"
        );
        assert!(
            !card.contains("data layer      "),
            "the --version card must not label the dorm feature as the data layer:\n{card}"
        );
        assert!(
            card.contains("dorm feature"),
            "the --version card must name the feature it reports:\n{card}"
        );
    }

    // `user create` behaviour is covered by the `demo` module's own tests
    // (`src/demo.rs`), compiled only when the `demo` feature is on.
}
