//! The `seiva` manual: one entry per command — its semantic group, worked
//! examples and cross-references — applied to the clap tree as the long-help
//! tail (`EXAMPLES:` / `SEE ALSO:`), plus the root's `WORKFLOW:` tail.
//!
//! One central table instead of an `after_long_help` on every derive, for the
//! same reasons as the `delonix` binary's manual: the content is reviewable in
//! one place, and the tests below prove that every command has an entry, that
//! every example invokes the command it documents, and that every cross-
//! reference resolves. The group taxonomy here is also what
//! [`help`](crate::help) sections the command listings by — a single source of
//! truth for "where does this command belong".
//!
//! `-h` stays short (clap's `about`); `--help` carries the manual.

/// One command's manual entry.
pub struct Entry {
    /// The command path below `seiva`, space-separated (`"db dev"`).
    pub path: &'static str,
    /// The section the command is listed under in its parent's help.
    pub group: &'static str,
    /// `(what it shows, the command line)` — each line MUST invoke `seiva <path>`.
    pub examples: &'static [(&'static str, &'static str)],
    /// Related command paths (each must exist).
    pub see_also: &'static [&'static str],
}

/// Section order in a listing. Root sections first (the developer's workflow:
/// shape the project, develop it, publish its contract, check it, tool up), then
/// the sections the sub-groups use.
pub const GROUP_ORDER: &[&str] = &[
    // root
    "Project",
    "Development",
    "Contract",
    "Quality",
    "Tooling",
    // sub-groups
    "Scaffold",
    "Topology",
    "Setup",
    "Migration",
    "Data",
    "Integration",
    "Security",
];

pub static ENTRIES: &[Entry] = &[
    // --- Project -------------------------------------------------------------
    Entry {
        path: "project",
        group: "Project",
        examples: &[
            (
                "an HTTP+gRPC API project that hosts modules (the default kind)",
                "seiva project new shop",
            ),
            (
                "a background-jobs project over the worker host",
                "seiva project new jobs --kind worker",
            ),
        ],
        see_also: &["module new", "start", "doctor"],
    },
    Entry {
        path: "new",
        group: "Project",
        examples: &[
            ("the same as `seiva project new shop`", "seiva new shop"),
            (
                "list the files it would create, writing nothing",
                "seiva new shop --dry-run",
            ),
        ],
        see_also: &["project new", "generate"],
    },
    Entry {
        path: "generate",
        group: "Project",
        examples: &[
            (
                "a module (`g` is short for `generate`)",
                "seiva generate module orders",
            ),
            ("the next migration", "seiva generate migration add_price"),
        ],
        see_also: &[
            "generate module",
            "generate operation",
            "generate service",
            "generate migration",
        ],
    },
    Entry {
        path: "generate module",
        group: "Scaffold",
        examples: &[
            (
                "the same as `seiva module new orders`",
                "seiva generate module orders",
            ),
            (
                "what it would write, without writing",
                "seiva generate module orders --dry-run",
            ),
        ],
        see_also: &["module new", "generate service"],
    },
    Entry {
        path: "generate operation",
        group: "Scaffold",
        examples: &[
            (
                "`POST /v1/orders/cancel`, guarded by `orders.cancel`, through every layer",
                "seiva generate operation orders cancel",
            ),
            (
                "the files it would edit, without writing",
                "seiva generate operation orders cancel --dry-run",
            ),
        ],
        see_also: &["generate module", "routes", "client generate"],
    },
    Entry {
        path: "generate service",
        group: "Topology",
        examples: &[
            (
                "the same as `seiva service add orders`",
                "seiva generate service orders",
            ),
            (
                "the files and the port it would take, without writing",
                "seiva generate service orders --dry-run",
            ),
        ],
        see_also: &["service add", "start"],
    },
    Entry {
        path: "generate migration",
        group: "Migration",
        examples: &[(
            "author the next migration with the project's data-layer tool",
            "seiva generate migration add_price",
        )],
        see_also: &["db dev", "db migrate"],
    },
    Entry {
        path: "project new",
        group: "Scaffold",
        examples: &[
            (
                "an HTTP+gRPC API project that hosts modules (the default kind)",
                "seiva project new shop",
            ),
            (
                "a background-jobs project over the worker host",
                "seiva project new jobs --kind worker",
            ),
            (
                "an HTTP edge/BFF that aggregates upstreams and hosts no modules",
                "seiva project new edge --kind gateway",
            ),
            (
                "an event processor that drains the event bus and reacts",
                "seiva project new reactions --kind event",
            ),
        ],
        see_also: &["module new", "start", "ext add"],
    },
    Entry {
        path: "module",
        group: "Project",
        examples: &[(
            "a five-layer module on the project's data layer (sqlx by default)",
            "seiva module new orders",
        )],
        see_also: &["project new", "service add", "db init", "lint"],
    },
    Entry {
        path: "service",
        group: "Project",
        examples: &[
            (
                "also deploy `orders` as its own microservice, without moving a line of it",
                "seiva service add orders",
            ),
            (
                "fold that service back into the monolith",
                "seiva service remove orders",
            ),
        ],
        see_also: &["module new", "start", "project new"],
    },
    Entry {
        path: "module new",
        group: "Scaffold",
        examples: &[
            (
                "stored in PostgreSQL: the migration, the repository and the wiring (ADR 0060)",
                "seiva module new products --persist --field name:string",
            ),
            (
                "with your own fields instead of the sample `title`",
                "seiva module new products --field name:string --field price:u64",
            ),
            (
                "a five-layer module on the project's data layer (sqlx by default)",
                "seiva module new orders",
            ),
            (
                "on the SeaORM reference adapter (migrate with sea-orm-cli)",
                "seiva module new catalog --data seaorm",
            ),
            (
                "list the files it would create and edit, writing nothing",
                "seiva module new orders --dry-run",
            ),
            (
                "listed in the admin console, gated by the module's permissions",
                "seiva module new products --admin",
            ),
            (
                "you own persistence; the framework ships no migration tooling for it",
                "seiva module new billing --data external",
            ),
            (
                "one crate whose five layers are modules; `seiva lint` checks the layer \
                 rule (ADR 0058)",
                "seiva module new tags --shape lite",
            ),
        ],
        see_also: &[
            "module reshape",
            "service add",
            "db init",
            "lint",
            "ext add",
        ],
    },
    Entry {
        path: "module reshape",
        group: "Scaffold",
        examples: &[
            (
                "move a lite module to five crates once it outgrows one, so the compiler \
                 enforces the layer rule again (ADR 0058)",
                "seiva module reshape tags --to layered",
            ),
            (
                "list every file it would write and remove, changing nothing",
                "seiva module reshape tags --to layered --dry-run",
            ),
            (
                "fold a small layered module back into one crate",
                "seiva module reshape notes --to lite",
            ),
        ],
        see_also: &["module new", "lint"],
    },
    Entry {
        path: "module split",
        group: "Topology",
        examples: &[(
            "the deprecated spelling of `seiva service add` (ADR 0056 D4): it does the \
             same work and prints a notice on stderr",
            "seiva module split orders",
        )],
        see_also: &["service add", "service remove"],
    },
    Entry {
        path: "module merge",
        group: "Topology",
        examples: &[(
            "the deprecated spelling of `seiva service remove` (ADR 0056 D4): it does the \
             same work and prints a notice on stderr",
            "seiva module merge orders",
        )],
        see_also: &["service remove", "service add"],
    },
    Entry {
        path: "service add",
        group: "Topology",
        examples: &[
            (
                "add an apps/orders-service binary that mounts only `orders`, on the next \
                 free port above the monolith's (8081, 8082, …), recorded in its module.toml; \
                 its own database becomes `datasource orders` (ORDERS_DATABASE_URL) in the \
                 project schema",
                "seiva service add orders",
            ),
            (
                "the same service on SeaORM, while the monolith stays on the project's layer",
                "seiva service add orders --data seaorm",
            ),
        ],
        see_also: &["service remove", "module new", "start"],
    },
    Entry {
        path: "service remove",
        group: "Topology",
        examples: &[
            (
                "fold apps/orders-service back into the monolith and drop its `datasource \
                 orders` from the project schema (the module is untouched)",
                "seiva service remove orders",
            ),
            (
                "what it would delete and edit, without changing anything",
                "seiva service remove orders --dry-run",
            ),
        ],
        see_also: &["service add"],
    },
    Entry {
        path: "upgrade",
        group: "Project",
        examples: &[
            (
                "what upgrading this project to this seiva would change, without writing",
                "seiva upgrade --dry-run",
            ),
            (
                "replace the crates that became modules of `seiva` (0.6), make the old manifest \
                 explicit, give split services their ports, and \
                 write or complete the project schema (its databases and namespaces)",
                "seiva upgrade",
            ),
        ],
        see_also: &["check", "doctor"],
    },
    Entry {
        path: "ext",
        group: "Project",
        examples: &[(
            "mount the admin console at /admin, behind the framework's auth layers",
            "seiva ext add console-admin",
        )],
        see_also: &["module new", "start"],
    },
    Entry {
        path: "ext add",
        group: "Integration",
        examples: &[(
            "mount the admin console at /admin, behind the framework's auth layers",
            "seiva ext add console-admin",
        )],
        see_also: &["module new", "start"],
    },
    // --- Development ---------------------------------------------------------
    Entry {
        path: "start",
        group: "Development",
        examples: &[
            (
                "run the project, hot-reloading when `cargo watch` is installed",
                "seiva start",
            ),
            (
                "require hot-reload (errors if `cargo watch` is missing)",
                "seiva start --watch",
            ),
            ("a plain `cargo run`, no reload", "seiva start --no-watch"),
            (
                "serve on another port than seiva.toml's `[server] port`",
                "seiva start --port 3000",
            ),
            (
                "run the split `orders` service on the port its split gave it",
                "seiva start --service orders",
            ),
        ],
        see_also: &["service add", "db seed", "openapi", "doctor"],
    },
    Entry {
        path: "token",
        group: "Development",
        examples: &[
            (
                "call a guarded route of the server `seiva start` runs",
                "curl -H \"Authorization: Bearer $(seiva token)\" http://127.0.0.1:8080/v1/orders",
            ),
            (
                "a caller who may only read, to see the 403",
                "seiva token --permission orders.read",
            ),
            (
                "a caller of one tenant",
                "seiva token --tenant acme --subject ana",
            ),
        ],
        see_also: &["start", "routes"],
    },
    Entry {
        path: "task",
        group: "Development",
        examples: &[
            (
                "list the project's tasks ([tasks] in seiva.toml)",
                "seiva task",
            ),
            ("run one", "seiva task openapi"),
            (
                "run one with extra arguments, appended quoted",
                "seiva task seed -- --count 100",
            ),
        ],
        see_also: &["start", "check"],
    },
    Entry {
        path: "task",
        group: "Development",
        examples: &[
            (
                "list the project's tasks ([tasks] in seiva.toml)",
                "seiva task",
            ),
            ("run one", "seiva task openapi"),
            (
                "run one with extra arguments, appended quoted",
                "seiva task seed -- --count 100",
            ),
        ],
        see_also: &["start", "check"],
    },
    Entry {
        path: "schema",
        group: "Development",
        examples: &[(
            "after changing a column in the schema, or a field of a row in Rust",
            "seiva schema sync",
        )],
        see_also: &["schema sync", "schema check", "db"],
    },
    Entry {
        path: "schema sync",
        group: "Migration",
        examples: &[
            (
                "see what a change leads to before writing it",
                "seiva schema sync --dry-run",
            ),
            (
                "write it, with a name for the migration",
                "seiva schema sync --name add_color",
            ),
            (
                "a column that changed name keeps its data",
                "seiva schema sync --rename orders.Record.title=name",
            ),
        ],
        see_also: &["schema check", "db migrate", "module new"],
    },
    Entry {
        path: "schema check",
        group: "Migration",
        examples: &[(
            "in CI: fail when a change was not taken to the other side",
            "seiva schema check",
        )],
        see_also: &["schema sync", "check"],
    },
    Entry {
        path: "db",
        group: "Development",
        examples: &[
            ("set up the data layer once per project", "seiva db init"),
            (
                "author the next migration (sqlx: a reversible pair of SQL files)",
                "seiva db dev add_price",
            ),
            ("see which migrations are applied", "seiva db status"),
            (
                "browse the data in the browser (read-only)",
                "seiva db studio",
            ),
        ],
        see_also: &["module new", "start"],
    },
    Entry {
        path: "db init",
        group: "Setup",
        examples: &[
            (
                "create the database DATABASE_URL names (sqlx, the default layer)",
                "seiva db init",
            ),
            (
                "DORM layer: its project under data/, on SQLite for local work",
                "seiva db init --backend sqlite",
            ),
            (
                "DORM layer: the project in another directory",
                "seiva db init --dir database",
            ),
        ],
        see_also: &["db dev", "db migrate", "module new"],
    },
    Entry {
        path: "db dev",
        group: "Migration",
        examples: &[
            (
                "author the next migration (DORM also applies it)",
                "seiva db dev",
            ),
            (
                "the same, with a name for the migration",
                "seiva db dev add_price",
            ),
            (
                "sqlx: write the SQL from what changed in the schema",
                "seiva db dev add_price --from-schema",
            ),
            (
                "the same, for a column that has a new name",
                "seiva db dev call_it_total --from-schema --rename orders.amount=total",
            ),
        ],
        see_also: &["db migrate", "db status", "db init"],
    },
    Entry {
        path: "db migrate",
        group: "Migration",
        examples: &[(
            "apply the recorded migration chain (deploy time)",
            "seiva db migrate",
        )],
        see_also: &["db dev", "db status", "db rollback"],
    },
    Entry {
        path: "db status",
        group: "Migration",
        examples: &[(
            "list the migrations the database has applied",
            "seiva db status",
        )],
        see_also: &["db migrate", "db rollback"],
    },
    Entry {
        path: "db rollback",
        group: "Migration",
        examples: &[
            (
                "undo the last migration (sqlx, SeaORM)",
                "seiva db rollback",
            ),
            (
                "revert down to, and keeping, a version (sqlx, DORM)",
                "seiva db rollback --to 20261208120000",
            ),
        ],
        see_also: &["db status", "db migrate"],
    },
    Entry {
        path: "db reset",
        group: "Migration",
        examples: &[
            (
                "drop everything and re-apply every migration (never in production)",
                "seiva db reset --yes",
            ),
            (
                "a database on another machine must be named",
                "seiva db reset --yes --confirm-target db.staging:5432/shop",
            ),
        ],
        see_also: &["db migrate", "db seed"],
    },
    Entry {
        path: "db pull",
        group: "Migration",
        examples: &[
            (
                "introspect an existing database into schema/<project>.pulled.schema",
                "seiva db pull --dsn postgres://app@localhost/legacy",
            ),
            (
                "choose where the pulled schema goes",
                "seiva db pull --out schema/legacy.schema",
            ),
        ],
        see_also: &["db dev", "db init"],
    },
    Entry {
        path: "db seed",
        group: "Data",
        examples: &[
            (
                "load each module's reference data (seed/ CSV, idempotent upsert)",
                "seiva db seed",
            ),
            (
                "also load the demo/ data, as a dev boot would",
                "seiva db seed --demo",
            ),
        ],
        see_also: &["db migrate", "start"],
    },
    Entry {
        path: "db studio",
        group: "Data",
        examples: &[
            (
                "browse the database on 127.0.0.1:5555, read-only",
                "seiva db studio",
            ),
            (
                "on another port, allowing edits",
                "seiva db studio --port 5600 --write",
            ),
        ],
        see_also: &["db dev", "db seed"],
    },
    Entry {
        path: "user",
        group: "Development",
        examples: &[(
            "a credential record with an Argon2id hash (password read from STDIN)",
            "printf 'secret\\n' | seiva user create --username alice",
        )],
        see_also: &["doctor"],
    },
    Entry {
        path: "user create",
        group: "Security",
        examples: &[(
            "a credential record with an Argon2id hash (password read from STDIN)",
            "printf 'secret\\n' | seiva user create --username alice",
        )],
        see_also: &["doctor"],
    },
    // --- Contract ------------------------------------------------------------
    Entry {
        path: "openapi",
        group: "Contract",
        examples: &[
            (
                "this project's OpenAPI 3.1 document, from the facades linked into it",
                "seiva openapi > openapi.json",
            ),
            ("single-line JSON, for piping", "seiva openapi --compact"),
        ],
        see_also: &["routes", "proto", "start"],
    },
    Entry {
        path: "routes",
        group: "Contract",
        examples: &[
            (
                "every route with the permission it requires (`public` when none)",
                "seiva routes",
            ),
            (
                "the same rows as JSON, e.g. to list the public routes",
                "seiva routes --json",
            ),
            (
                "the routes a split service serves",
                "seiva routes --service orders",
            ),
        ],
        see_also: &["openapi", "client generate", "service add"],
    },
    Entry {
        path: "client",
        group: "Contract",
        examples: &[(
            "a typed TypeScript client for this project's API, in client/api.ts",
            "seiva client generate",
        )],
        see_also: &["openapi", "routes"],
    },
    Entry {
        path: "client generate",
        group: "Integration",
        examples: &[
            (
                "a typed TypeScript client over fetch, in client/api.ts",
                "seiva client generate",
            ),
            (
                "into a front-end's source tree",
                "seiva client generate --out ../web/src/api.ts",
            ),
            (
                "the client of a split service, to standard output",
                "seiva client generate --service orders --out -",
            ),
        ],
        see_also: &["openapi", "routes", "module split"],
    },
    Entry {
        path: "proto",
        group: "Contract",
        examples: &[
            (
                "one proto3 file per facade, from the same contract",
                "seiva proto --out proto",
            ),
            (
                "one facade's document, to standard output",
                "seiva proto --facade Notes > notes.proto",
            ),
        ],
        see_also: &["openapi"],
    },
    Entry {
        path: "expand",
        group: "Contract",
        examples: &[
            (
                "the code `#[facade]` generates for a module's contract",
                "seiva expand -p notes-facade",
            ),
            (
                "the router `#[seiva::controller]` generates (needs cargo-expand)",
                "seiva expand -p notes-interface",
            ),
        ],
        see_also: &["lint", "openapi"],
    },
    // --- Quality -------------------------------------------------------------
    Entry {
        path: "check",
        group: "Quality",
        examples: &[
            (
                "fmt, clippy, the architecture lint, OpenAPI drift and the tests, in one pass",
                "seiva check",
            ),
            (
                "the same without the tests, for a quick loop",
                "seiva check --no-test",
            ),
            (
                "format the code first, then check the rest",
                "seiva check --fix",
            ),
        ],
        see_also: &["lint", "openapi", "doctor"],
    },
    Entry {
        path: "lint",
        group: "Quality",
        examples: &[
            (
                "check the five-layer dependency rule and the other fitness functions",
                "seiva lint",
            ),
            (
                "the same check as a cargo subcommand (the `cargo-seiva` binary)",
                "cargo seiva lint",
            ),
        ],
        see_also: &["module new", "doctor"],
    },
    Entry {
        path: "doctor",
        group: "Quality",
        examples: &[
            (
                "toolchain vs MSRV, the tools this project's data layer needs, the project",
                "seiva doctor",
            ),
            (
                "the same checks as JSON, e.g. for CI",
                "seiva doctor --json",
            ),
        ],
        see_also: &["check", "version", "completion"],
    },
    // --- Tooling -------------------------------------------------------------
    Entry {
        path: "completion",
        group: "Tooling",
        examples: &[
            (
                "bash: enable TAB completion for the current shell",
                "source <(seiva completion bash)",
            ),
            (
                "bash: enable it for every new shell",
                "echo 'source <(seiva completion bash)' >> ~/.bashrc",
            ),
            (
                "zsh: add to ~/.zshrc (after compinit)",
                "source <(seiva completion zsh)",
            ),
            (
                "fish",
                "seiva completion fish > ~/.config/fish/completions/seiva.fish",
            ),
        ],
        see_also: &["version", "doctor"],
    },
    Entry {
        path: "version",
        group: "Tooling",
        examples: &[
            (
                "the build card: commit, build, features, and how to start (= `seiva --version`)",
                "seiva version",
            ),
            (
                "just the version number, for scripts (= `seiva -V`)",
                "seiva version --short",
            ),
            (
                "the build identity as JSON, for scripts and agents",
                "seiva version --json",
            ),
        ],
        see_also: &["doctor", "completion"],
    },
];

/// The root's `WORKFLOW:` tail — the order a new project is usually built in.
const WORKFLOW: &[(&str, &str)] = &[
    ("seiva new <name>", "scaffold the workspace"),
    (
        "seiva g module <name>",
        "a module that owns its data, in five layers",
    ),
    (
        "seiva db init && seiva db dev",
        "the data layer and its first migration",
    ),
    ("seiva start", "run it locally, with hot-reload"),
    (
        "seiva check",
        "fmt, clippy, the architecture rules and the tests",
    ),
    (
        "seiva g service <name>",
        "the same module, also as a microservice",
    ),
];

/// The exit statuses every command keeps to, printed under the root help so a
/// script can branch on them (clig.dev).
const EXIT_STATUS: &[(&str, &str)] = &[
    ("0", "success"),
    ("1", "the command failed (a build, a check, a write)"),
    ("2", "the command line itself is wrong (clap's usage error)"),
    (
        "64",
        "bad input, or nothing to do (e.g. merging a module that is not split)",
    ),
    (
        "65",
        "a manual step is pending; the exact patch was printed",
    ),
];

/// The entry for `path`, if any.
pub fn entry(path: &str) -> Option<&'static Entry> {
    ENTRIES.iter().find(|e| e.path == path)
}

/// The group a command path is listed under; `""` when it has no entry (it
/// then lands in a trailing catch-all `Commands:` section instead of vanishing).
pub fn group_of(path: &str) -> &'static str {
    entry(path).map_or("", |e| e.group)
}

/// Display rank of a group; unknown groups sort last.
pub fn group_rank(group: &str) -> usize {
    GROUP_ORDER
        .iter()
        .position(|g| *g == group)
        .unwrap_or(GROUP_ORDER.len())
}

fn tail(entry: &Entry) -> String {
    let mut out = String::from("EXAMPLES:");
    for (what, line) in entry.examples {
        out.push_str(&format!("\n  # {what}\n  {line}\n"));
    }
    if !entry.see_also.is_empty() {
        let refs: Vec<String> = entry
            .see_also
            .iter()
            .map(|p| format!("seiva {p}"))
            .collect();
        out.push_str(&format!("\nSEE ALSO:\n  {}", refs.join(" · ")));
    }
    out
}

fn root_tail() -> String {
    let width = WORKFLOW.iter().map(|(c, _)| c.len()).max().unwrap_or(0);
    let mut out = String::from("WORKFLOW:");
    for (i, (cmd, what)) in WORKFLOW.iter().enumerate() {
        out.push_str(&format!("\n  {}. {cmd:<width$}   {what}", i + 1));
    }
    out.push_str("\n\nEXIT STATUS:");
    for (code, what) in EXIT_STATUS {
        out.push_str(&format!("\n  {code:>2}  {what}"));
    }
    out.push_str(
        "\n  A command that runs a tool (`start`, `db`, `expand`) passes its exit code \
         through.\n\n\
         `seiva <command> --help` shows examples for each command. \
         TAB completion: `seiva completion --help`.\n\
         `-C <dir>` runs any command as if started in <dir>. Colour follows NO_COLOR.\n\
         Docs: https://ngolacloud.github.io/seiva/",
    );
    out
}

/// Attach the manual to the whole tree: the root gets the workflow, every
/// command with an entry gets its examples and cross-references.
pub fn apply(cmd: clap::Command) -> clap::Command {
    let names: Vec<String> = cmd
        .get_subcommands()
        .map(|s| s.get_name().to_string())
        .collect();
    let mut cmd = cmd.after_long_help(root_tail());
    for name in names {
        cmd = cmd.mut_subcommand(&name, |s| apply_at(s, name.clone()));
    }
    cmd
}

fn apply_at(mut cmd: clap::Command, path: String) -> clap::Command {
    if let Some(e) = entry(&path) {
        cmd = cmd.after_long_help(tail(e));
    }
    let names: Vec<String> = cmd
        .get_subcommands()
        .map(|s| s.get_name().to_string())
        .collect();
    for name in names {
        let child = format!("{path} {name}");
        cmd = cmd.mut_subcommand(&name, |s| apply_at(s, child));
    }
    cmd
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every command path in the live CLI tree (clap's generated `help`
    /// subcommands excluded).
    fn cli_paths() -> Vec<String> {
        fn walk(cmd: &clap::Command, prefix: &str, out: &mut Vec<String>) {
            for s in cmd.get_subcommands().filter(|s| s.get_name() != "help") {
                let path = if prefix.is_empty() {
                    s.get_name().to_string()
                } else {
                    format!("{prefix} {}", s.get_name())
                };
                out.push(path.clone());
                walk(s, &path, out);
            }
        }
        let mut out = Vec::new();
        walk(&crate::cli_command(), "", &mut out);
        out
    }

    #[test]
    fn every_command_has_an_entry_with_examples() {
        for path in cli_paths() {
            let e = entry(&path).unwrap_or_else(|| panic!("`seiva {path}` has no manual entry"));
            assert!(!e.examples.is_empty(), "`seiva {path}` has no examples");
            assert!(
                GROUP_ORDER.contains(&e.group),
                "`seiva {path}` is in unknown group `{}`",
                e.group
            );
        }
    }

    #[test]
    fn every_entry_documents_a_real_command() {
        let paths = cli_paths();
        for e in ENTRIES {
            assert!(
                paths.iter().any(|p| p == e.path),
                "entry `{}` is not a command",
                e.path
            );
        }
    }

    #[test]
    fn every_example_invokes_the_command_it_documents() {
        for e in ENTRIES {
            for (_, line) in e.examples {
                // `seiva lint` is also `cargo seiva lint` — both contain the path.
                assert!(
                    line.contains(&format!("seiva {}", e.path)),
                    "example `{line}` does not invoke `seiva {}`",
                    e.path
                );
            }
        }
    }

    #[test]
    fn every_see_also_resolves() {
        let paths = cli_paths();
        for e in ENTRIES {
            for r in e.see_also {
                assert!(
                    paths.iter().any(|p| p == r),
                    "`{}` refers to unknown `{r}`",
                    e.path
                );
                assert_ne!(*r, e.path, "`{}` refers to itself", e.path);
            }
        }
    }

    #[test]
    fn root_commands_use_root_groups_only() {
        // The root listing is sectioned by the first five groups; a root command
        // filed under a sub-group label would open a stray section at the top.
        let root_groups = &GROUP_ORDER[..5];
        for s in crate::cli_command()
            .get_subcommands()
            .filter(|s| s.get_name() != "help")
        {
            let g = group_of(s.get_name());
            assert!(
                root_groups.contains(&g),
                "root command `{}` is in `{g}`",
                s.get_name()
            );
        }
    }
}
