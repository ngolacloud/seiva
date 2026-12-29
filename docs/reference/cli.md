# The `seiva` CLI

`seiva` is the installable command-line tool (binary `seiva`, crate
`seiva-cli`): it scaffolds projects and modules, runs the dev loop, drives the
data layer, lints the architecture, and prints the generated contracts. It is
Seiva's single CLI for the whole project lifecycle.

This page is a **tour in lifecycle order** — read top to bottom and you walk a
project from nothing to a module deployed as its own service. Each step shows the shell. For
the data-layer deep dive see [the data layer](../topics/data-layer/index.md); for
settings see [Settings and environment](settings.md).

## Install

The CLI is a global tool — install it with Cargo, from crates.io:

```console
$ cargo install seiva-cli                    # from a checkout: cargo install --path crates/seiva-cli
$ seiva --help
```

> **This page follows `main`.** What is not on crates.io yet is under
> **Unreleased** in the [CHANGELOG](https://github.com/ngolacloud/seiva/blob/main/CHANGELOG.md); to
> use it today, install from a checkout. The [cheatsheet](cheatsheet.md) lists what changed since 0.4.0.

> **`dx` users:** to pin `seiva` as a project-local, offline tool instead, use
> `dx tool install --path crates/seiva-cli` and run it via `dx tool run seiva …`.
> `dx` otherwise manages your project's build and dependencies (`dx build`,
> `dx run`, `dx add`), Cargo-compatibly.

## The commands at a glance

```
Project Commands:
  project     Create a new Seiva project
  new         Create a new Seiva project (short for `seiva project new`)
  generate    Generate code into the project: a module, an operation, a service, a migration [alias: g]
  service     Add and remove a module's standalone service (ADR 0056 D4)
  module      Add the project's modules. `split`/`merge` are deprecated (ADR 0056 D4)
  upgrade     Bring an existing project up to this seiva's conventions
  ext         Add optional extensions (e.g. the admin console)

Development Commands:
  start       Run the project locally, with hot-reload [alias: run]
  token       Print a token to call the routes of a server run by `seiva start`
  task        Run one of the project's own tasks (`[tasks]` in seiva.toml), or list them
  db          The data layer: setup, migrations, seed data
  user        Manage user credential records

Contract Commands:
  openapi     Print the OpenAPI 3.1 document
  routes      List every route the project serves, with the permission it requires
  client      Generate a typed client for this project's API
  proto       Print or write the proto3 service documents
  expand      Show what the Seiva macros expand to, through `cargo expand`

Quality Commands:
  lint        Check the architecture rules (the fitness functions)
  check       Run every gate a pull request should pass, and report them all
  doctor      Check the environment: toolchain, the tools the project needs, the project

Tooling Commands:
  completion  Print the shell completion script (bash, zsh, fish, elvish, powershell)
  version     Print the version, build and how to start (= `--version`)
```

`seiva --help` lists the commands by section, with the usual workflow at the end.
Each group is sectioned the same way (`seiva db --help`: Setup / Migration /
Data). `-h` is the one-line summary; `--help` adds **EXAMPLES** and **SEE ALSO**
for that command — for example `seiva module new --help`.

## Conventions every command keeps

- `-C <dir>` runs any command as if started in `<dir>` (as `git -C` does):
  `seiva -C services/shop check`.
- A command finds its project from any directory inside it, as cargo does, and runs at
  the project's root. A path you type (`--out`) stays relative to where you are.
- `seiva.toml` is checked before anything runs. A value seiva does not know (`layer =
  "sqlxx"`) is an error with exit status 64, never a guess, and nothing is written.
- A generator changes everything or nothing: if one file cannot be edited, the project
  stays as it was.
- `--json` prints machine-readable output where a table would be printed
  (`seiva routes --json`, `doctor --json`, `version --json`); `--dry-run` lists
  what a generator would write (`seiva new`, `generate`, `module new`,
  `module reshape`, `service add`), and what `service remove` would delete.
- `-q` silences seiva's own progress notes ("building …", "starting …"), but
  errors and the command's output still print. `-v` echoes every external
  command, shell-quoted, before it runs: `+ cargo run --quiet --bin shop-api`.
  The two flags cannot be combined.
- Colour is off when `NO_COLOR` is set, when the output is not a terminal, or
  with `TERM=dumb`.
- Exit status, also under `seiva --help`:

| Code | Meaning |
|---|---|
| 0 | success |
| 1 | the command failed (a build, a check, a write) |
| 2 | the command line itself is wrong (clap's usage error) |
| 64 | bad input, or nothing to do (removing a service that does not exist) |
| 65 | a manual step is pending; the exact patch was printed (`ext add`) |

A command that runs a tool (`start`, `db`, `expand`, `check`'s steps) passes its
exit code through, or reports `1` for a failed step.

## Shell completion — `seiva completion <shell>`

Completion is dynamic: the script calls back into `seiva` on every TAB, so it
completes commands and flags **and values** — `--kind`, `--data`,
the known extensions, and the modules of the project in the current directory
(`seiva service add <TAB>` offers the modules without a service, `service remove
<TAB>` the ones that are). It stays correct when `seiva` is upgraded.

```console
$ echo 'source <(seiva completion bash)' >> ~/.bashrc                 # bash
$ echo 'source <(seiva completion zsh)' >> ~/.zshrc                   # zsh, after compinit
$ seiva completion fish > ~/.config/fish/completions/seiva.fish      # fish
```

`elvish` and `powershell` are supported too.

## Version and build — `seiva --version`

`seiva --version` (or `seiva version`) is the build card: the commit (and how
many commits past the last release tag it is), the build date and compiler, what
this binary links (data layer, demo commands), the framework version new projects
are scaffolded on, how a Seiva project is shaped, and what to run first. `seiva
-V` (or `seiva version --short`) prints just `seiva <version>`, for scripts.

```console
$ seiva --version
seiva 0.8.0
Delonix Seiva — a Rust backend framework for robust, high-criticality systems
commit: b2a4d2ce4 · built: 2026-12-27 · rustc 1.100.1 · MIT OR Apache-2.0
…
```

## 1. Create a project — `seiva project new <name>`

Scaffolds a Cargo workspace (a **modular monolith**): the composition root
(`apps/<name>-api`), the shared kernel, a `schema/<name>.schema`, and the
cloud-native packaging (`Delonixfile`, `compose.yaml`, `.dockerignore`). It
compiles standalone, on the framework crates from crates.io. A CLI built from a
checkout, or `SEIVA_FRAMEWORK_DIR`, points the project at that checkout instead. A CLI
installed with `cargo install --git` points it at the git revision it was built from, so
it also builds on another machine when that version is not on crates.io yet.

```console
$ seiva project new polls-site
Created project `polls-site`. Next: cd polls-site && seiva module new <name>
$ cd polls-site
```

The data layer is **sqlx** unless you pass `--data seaorm | dorm | external`; it
is written to `seiva.toml` as `[data] layer`, and every `seiva module new` and
`seiva db …` reads it from there.

Short forms, as in Rails and Nest: `seiva new <name>` is `seiva project new
<name>`, and `seiva generate` (or `seiva g`) reaches the generators:

```console
$ seiva g module orders            # = seiva module new orders
$ seiva g service orders           # = seiva service add orders
$ seiva g migration add_price      # = seiva db dev add_price
$ seiva g module orders --dry-run  # list the files it would create and edit; write nothing
```

`--dry-run` also works on `seiva new`, `project new`, `module new`,
`module reshape`, `service add` and `service remove`.

`--kind` picks another nature of project: `api` (the default), `worker`, `gateway` or
`event` (ADR 0024).

## 2. Check the environment — `seiva doctor`

Checks what a Seiva project needs, and exits 1 when something required is
missing:

- **toolchain**: `rustc` against the MSRV (1.88), `rustfmt` and `clippy` (which
  `seiva check` uses);
- **project**: name, data layer, port, modules, and services with their
  ports;
- **tools**: the CLI the data layer needs (`sqlx` or `sea-orm-cli`; a
  failure when missing), and the optional `cargo-watch`, `cargo-expand` and a
  container runtime (`delonix`, `docker` or `podman`);
- **environment**: whether `APP_ENV`, `SEIVA_HTTP_ADDR`, `PORT` and
  `DATABASE_URL` are set (never their values, which can be secrets);
- **binary**: this CLI's version and what it links.

```console
$ seiva doctor
toolchain
  ok    rustc            rustc 1.94.1 (…)
…
tools
  FAIL  sqlx             not found — the `sqlx` layer needs it for `seiva db`: cargo install sqlx-cli …
$ seiva doctor --json        # the same checks for CI: group, name, status, detail
```

## 3. Add a module — `seiva module new <name>`

Scaffolds a five-layer module (facade, domain, application, infrastructure,
interface), one crate per layer, wired to the real framework transports, and registers it in the
workspace, `seiva.toml` and the schema — and merges its router into the
composition root, so it is served immediately.

```console
$ seiva module new polls
Created module `polls` (facade v1, 5 layer crates). Registered in the workspace, seiva.toml and schema, and wired into the composition root. Data layer: sqlx — `seiva db init`, `db dev <name>` and `db migrate` drive its native tool.
```

`--admin` registers an admin resource (surfaced by the optional
`console-admin` extension); `--data external` leaves persistence to you, with no
migration tool.

The module runs at once on in-memory adapters, whatever the data layer. On sqlx,
`--persist` writes the PostgreSQL ones (below), and `--data dorm` writes them with the ORM; on another
layer you write the repository:
see [the data layer](../topics/data-layer/index.md).

A name the generated code could not compile with is refused, and nothing is written: a
Rust keyword (`type`), or a type or crate that code uses (`result`, `tokio`).

### One crate instead of five — `--shape lite`

```console
$ seiva module new tags --shape lite                # five layers as modules of one crate
$ seiva module reshape tags --to layered --dry-run  # list what a conversion would change
$ seiva module reshape tags --to layered            # convert it: one crate becomes five
```

A small module can keep its five layers in one crate: `modules/tags/src/facade.rs`,
`domain.rs` and so on. The rules between layers are the same. In five crates the compiler
enforces them; in one crate `seiva lint` does, so keep it in your CI. The contract, the
routes and the composition do not change (ADR 0058).

`reshape` converts in either direction and rewrites every crate that names the module.
It refuses files with uncommitted changes unless you pass `--allow-dirty`.

### One more operation — `seiva generate operation <module> <name>`

```console
$ seiva generate operation polls close
  edit    modules/polls/facade/src/lib.rs
  edit    modules/polls/application/src/lib.rs
  edit    modules/polls/interface/src/lib.rs
$ seiva routes | grep close
POST    /v1/polls/close   polls.close   polls_close
```

The unit of generation is one facade method. The command carries it through
the three layers that see it:

- **facade:** a validated `CloseRequest` DTO, a `CloseResponse` DTO, and the
  method guarded by `#[requires("polls.close")]`;
- **application:** the method as a stub that answers `{"accepted": true}`, with a
  unit test of it;
- **interface:** the controller's delegation.

The project builds, `seiva check` passes, and the route is served right away.
In a lite module the same three edits land in `facade.rs`, `application.rs` and
`interface.rs`. What is left is the real work: the request's fields, the use case, and granting
`polls.close` to the callers that need it. `create`, `get` and `list` are refused,
because the controller routes them itself. `--dry-run` lists the three files
without writing them.

`--route "VERB path"` declares another verb and path
([ADR 0065](../adr/0065-http-verbs-and-nested-paths.md)):

```console
$ seiva generate operation polls rename --route "PATCH {id}"
$ seiva generate operation polls delete --route "DELETE {id}"
```

Each `{name}` becomes a parameter, with the type another method gives it, or `String`. `GET`
and `DELETE` have no request DTO, and `DELETE` answers `204`. In a facade with a `path`, every
operation also takes the parameters of that path.

### Fields of your own — `--field name:type`

The generated record has one sample field, `title`. `--field`, repeated, puts yours in its
place in every layer, the tests, the seed data and the project schema:

```console
$ seiva module new products --field name:string --field price:u64 --field note:string:optional
```

The types are `string`, `bool`, `i32`, `i64`, `u32` and `u64`; `:optional` marks a field
that may be absent. A required `string` must not be empty. Any other type, and any other
rule, is yours to write in the generated code. The record is still called `Record`.

### Records in PostgreSQL — `--persist`

By default a new module keeps its records in memory. `--persist` also writes the sqlx
repository, the migrations and the wiring in the composition root (ADR 0060):

```console
$ seiva module new products --persist --field name:string --field price:u64
$ export DATABASE_URL=postgres://seiva:seiva@127.0.0.1:5432/shop
$ seiva db init
$ seiva db migrate
$ seiva start
```

The service then needs `DATABASE_URL`, and it does not start without the database and its
tables. Events go to an outbox in the same transaction, and a relay delivers them;
register what reacts to one in `apps/shop-api/src/main.rs`. `seiva service add products`
gives the service its own database, read from `PRODUCTS_DATABASE_URL`.

The code is yours to change. Before production, add the tenant filter if the service has
several tenants, and `sslmode=verify-full` to the DSN of a remote database: the generated
manifest has TLS on (`sqlx-tls`), but `prefer`, the default, accepts clear text. `--data dorm` writes the
same with a repository on [`seiva::orm`](../dorm/using-from-seiva.md). SeaORM has no such option.

## 4. Run it — `seiva start`

Runs the project's `apps/<name>-api` server in development — Seiva's dev-server
command (`seiva run` is the same command). It reloads on change when `cargo-watch` is
installed; `--watch` makes that a requirement and `--no-watch` turns it off.

```console
$ seiva start                 # or, directly: dx run -p polls-site-api / APP_ENV=development cargo run -p polls-site-api
seiva: serving on http://127.0.0.1:8080
$ seiva start --port 3000     # another port for this run
$ seiva start --service polls # a module's own service, on its own port (see §7)
```

The port is `[server] port` in `seiva.toml` (8080 in a new project), bound to
127.0.0.1. `--port` overrides it. A `SEIVA_HTTP_ADDR` or `PORT` you exported is
left alone unless you pass `--port`.

The service serves `/health/live`, `/health/ready`, `/openapi.json`, and the interactive docs:
`/docs` (Swagger UI), `/redoc` (ReDoc) and `/scalar` (Scalar) — all three
generated from your facades with no annotations. Open
<http://localhost:8080/docs> to try calls against the running service.

### The project's own tasks — `seiva task`

`[tasks]` in `seiva.toml` names the project's own commands, as `npm run` or
`just` do. A new project ships two:

```toml
[tasks]
check-all = "seiva check"
openapi = "seiva openapi > openapi.json"
```

```console
$ seiva task                         # list them
$ seiva task openapi                 # run one (sh -c, from the project root)
$ seiva task seed -- --count 100     # arguments after -- are appended, quoted
```

The task's exit code is seiva's; an unknown task exits 64 and lists the known ones.

### Call a guarded route — `seiva token`

A generated module guards every route, and a new project has no identity provider. A
server run by `seiva start` accepts the tokens `seiva token` prints, for 8 hours:

```console
$ curl -H "Authorization: Bearer $(seiva token)" http://127.0.0.1:8080/v1/orders
$ seiva token --permission orders.read        # a caller who may only read, to see the 403
$ seiva token --tenant acme --subject ana     # a caller of one tenant
```

The token is signed with a key in this project's `target/`, and no server started another
way trusts it ([ADR 0059](../adr/0059-development-token.md)). Once a `SEIVA_OIDC_*` variable
is set, `seiva start` uses [your provider](../howto/add-authentication.md) and `seiva token`
refuses.

## 5. Inspect the contract — `seiva openapi` / `seiva proto` / `seiva routes`

```console
$ seiva openapi               # the PROJECT's OpenAPI 3.1 (build+run, emit, exit); --compact for one line
$ seiva openapi | grep -o '"/v1/polls"'
"/v1/polls"
$ seiva proto --out proto     # one proto3 file per facade; --facade <NAME> prints one
$ seiva routes                # every route, with the permission it requires
METHOD  PATH           ACCESS          OPERATION
GET     /v1/polls      polls.read      polls_list
POST    /v1/polls      polls.create    polls_create
GET     /health/live   public          liveness probe
…
$ seiva routes --json         # the same rows as JSON; --service <module> for a module's own service
```

`seiva routes` reads the same document: each operation's method, path and
`x-seiva-requires` (`public` when the method is `#[public]`), then the framework's
own routes. It answers "what does this service expose, and to whom" without
reading the facades.

Inside a project these document **your** modules via link-time facade discovery
(no central list — OWASP API9); outside a project they exit with an error. With
several facades, `seiva proto` needs `--out` or `--facade`, since a `.proto` file holds
one package. The bodies are *faithful* —
the DTO directly, with its real fields (see
[API documents](../topics/api-documents.md)).

### A typed client — `seiva client generate`

```console
$ seiva client generate                       # client/api.ts, from the project's OpenAPI document
seiva: wrote client/api.ts (4 operations).
$ seiva client generate --out ../web/src/api.ts
$ seiva client generate --service orders --out -   # a module's own service, to stdout
$ seiva client generate --lang rust           # client/api.rs
```

```ts
import { Client, ApiError } from "./client/api.ts";

const api = new Client({ baseUrl: "http://127.0.0.1:8080", token: () => session.token });
const poll = await api.pollsCreate({ title: "Lunch?" });    // typed request and response
try {
  await api.pollsList();
} catch (e) {
  if (e instanceof ApiError) console.log(e.status, e.problem?.title);  // the RFC 9457 body
}
```

One dependency-free TypeScript file over the platform `fetch`, rendered from the
same document `seiva openapi` prints:

- a type for each named schema;
- a request type and a response type for each operation, named from its operation id
  (`polls_create` → `PollsCreateRequest` / `PollsCreateResponse`);
- a `Client` with one method per operation (`pollsCreate`), whose doc comment
  names the permission the route requires.

A non-2xx answer throws an `ApiError` with its `status`, its `headers` (such as `Retry-After`)
and the problem detail, which is `undefined` when the answer came from a proxy and not from the
service. A header that the document declares is an argument of the method. To read the headers of
an answer that went well:

```ts
const { data, headers } = await api.withResponse((api) => api.pollsCreate({ title: "Lunch?" }));
```

An enum in an answer also accepts a value the client does not know, so a `switch` needs a
`default`. The ids
of a generated module are `WireId`, so they arrive as `string` with every digit. A
64- or 128-bit integer you add is typed `number`, and its comment says that
`JSON.parse` keeps it exact only up to 2^53. Regenerate the file
when the facades change; it is not meant to be edited.

`--lang rust` writes one Rust file from the same operations, over `serde` and `serde_json`. The
HTTP client is yours: implement `Transport` with it, and choose there its TLS and its retries.

```rust
let api = Client::new(MyTransport::new(), "http://127.0.0.1:8080").with_token(token);
let answer = api.polls_create(&types::PollsCreateRequest { title: "Lunch?".into() }).await?;
println!("{} {:?}", answer.status, answer.data);
```

A value of an enum that the client does not know is kept in `Unknown`, and a field that accepts
`null` is an `Option<Option<T>>`: left out, cleared, or set. A union of several types is a
`serde_json::Value`.

## 6. The data layer — `seiva db …`

`seiva db` reads `[data] layer` from `seiva.toml` and runs that layer's own tool.
The verbs are the same whatever the layer:

| `seiva db …` | sqlx (default) and DORM | SeaORM |
|---|---|---|
| `init` | `sqlx database create` | `sea-orm-cli migrate init` |
| `dev <name>` | `sqlx migrate add -r <name>` | `sea-orm-cli migrate generate <name>` |
| `migrate` | `sqlx migrate run` | `sea-orm-cli migrate up` |
| `status` | `sqlx migrate info` | `sea-orm-cli migrate status` |
| `rollback [--to V]` | `sqlx migrate revert [--target-version V]` | `sea-orm-cli migrate down` (no `--to`) |
| `reset --yes` | `sqlx database reset -y` | `sea-orm-cli migrate fresh` |
| `pull` | advice: no introspection | `sea-orm-cli generate entity` |
| `seed [--demo]` | runs the project to load each module's `seed/` data | the same |

With SeaORM, `init` also makes the `migration/` crate usable where it stands: it
excludes it from the workspace and enables the Postgres driver the template leaves
commented out. A choice you already made (a member, another driver) is kept.

```console
$ export DATABASE_URL=postgres://me@localhost/polls
$ seiva db init                       # create the database
$ seiva db dev initial                # author the next migration
$ seiva db migrate                    # apply pending migrations
$ seiva db status                     # applied vs pending
$ seiva db rollback                   # undo the last migration
$ seiva db reset --yes                # drop, recreate, migrate (never in production; see below)
```

`reset` without `--yes` does nothing, and it always refuses when `APP_ENV` means
production (`production`, `prod`, `prd` or `live`), in the environment or in `.env`.
Unset does not count here as it does for a server: this command runs on a workstation, so
what protects you then is `--yes` and the name of the database.
It prints the database it is about to drop. One that is not on this machine must be
named as the refusal prints it: `--confirm-target db.staging:5432/polls`.

`db pull` hands `--dsn` to the tool in its environment, and no output
shows a password. The flag itself stays in your shell history, so prefer the variable.

With `--data external` the project owns persistence, so every verb only
prints advice. In a project whose layer is `dorm`, `dev <name>`
is `seiva schema sync --name <name>`. If it also has `data/dorm.schema`, it is on the
[published DORM](../dorm/index.md#the-published-dorm), and every verb but `seed` refuses.
See [Migrations](../topics/data-layer/migrations.md) and
[Making queries](../topics/data-layer/queries.md).

### The structure of the tables — `seiva schema`

For modules on sqlx (ADR 0063 and 0064). It writes the SQL of a migration from what changed in
`schema/<project>.schema`, and never touches a database. In a module created with `--persist`,
the `*Row` structs of its `model.rs` say the same thing as the schema: change either one, and
`sync` takes the change to the other. In a module with the feature `orm` of `seiva`, `sync`
writes the structs of the ORM to `models.rs`, which follow the schema.

```console
$ seiva schema sync --dry-run                          # what a change leads to
$ seiva schema sync --name add_color                   # write it
$ seiva schema sync --rename orders_records.title=name # the same column, with its data
$ seiva schema sync --rename orders=purchases          # the same table, with its data
$ seiva schema sync --allow-drop                       # accept that a column goes, with its data
$ seiva schema sync --module orders                    # create the tables of a module in memory
$ seiva schema sync --baseline                         # the tables are there: only record them
$ seiva schema sync --overwrite-rust                   # write again a generated file that was edited
$ seiva schema check                                   # exit 1 when a sync has something to do
```

| in a `model` | what it says |
| --- | --- |
| `String` `Boolean` `Int` `BigInt` `Float` `Uuid` `Bytes` | a type; add `?` when it may be absent |
| `DateTime` `Decimal` `Json`, an `enum` | the same. A `*Row` leaves them out, so there they need `?` or a `@default` |
| `@ignore` | the database has the column and Rust does not |
| everything else | [Models and schema](../topics/data-layer/models.md#on-sqlx-from-the-schema) |

`schema/<project>.lock` is what both sides last agreed on. Commit it, and do not edit it. When
two branches conflict in it, resolve the schema and `model.rs`, keep the lock of the target
branch and run `sync` again.

## 7. Give a module its own service — `seiva service add` / `remove`

Give a module its own service without changing its code: `add` writes a
standalone `apps/<name>-service` binary that mounts only that module, registers
it in the workspace, and sets `mode = "service"` and a `port` in the module's
`module.toml`.
The module keeps running inside the monolith too.

`seiva module split` and `seiva module merge` are deprecated spellings of this
pair (ADR 0056 D4). They keep working for one minor version and print a notice on
stderr: "split" named a division that does not happen, since the module never
leaves the monolith.

```console
$ seiva service add polls
Split module `polls` into a service. Created apps/polls-service (mounts only `polls`), registered it in the workspace and set mode = "service" and port = 8081 in modules/polls/module.toml.
$ seiva start --service polls         # serves ONLY polls, on http://127.0.0.1:8081
$ seiva start                         # the monolith, still on 8080, at the same time
$ seiva service remove polls          # fold it back: removes the service, resets mode = "library", frees the port (--dry-run lists it)
```

The service owns its database, and the project schema records it whatever the
data layer (ADR 0055): `add` writes `datasource polls`, read from
`POLLS_DATABASE_URL`, and the service's `compose.yaml` sets that variable to its own
`polls-db`. `remove` deletes
the block. The generated service starts on the in-memory adapters, as a new module
does, or on its own database when the module was created with `--persist`. `--dry-run` lists the schema edit with the files.

`--data <layer>` puts the service on a data layer other than the project's, and records it as
`service_data` in `module.toml`. With `--data seaorm`, the service of a module created with
`--persist` gets a SeaORM repository of its own; see
[a data layer per service](../topics/data-layer/multiple-databases.md#a-data-layer-per-service).

The service's directory has what it needs to run and be deployed alone (ADR 0064): the
`Delonixfile`, the `compose.yaml`, the Kubernetes manifests in `k8s/` and a `Makefile` over them.
Run `make` there to list the targets:

```console
$ make up                                                  # the service and its database, in containers
$ POLLS_DATABASE_URL=postgres://... make secret            # once for each cluster
$ make push deploy IMAGE=registry.example.com/polls TAG=1.2.0
```

A service whose module persists carries that module's migrations, and `polls-service migrate`
applies them; compose and Kubernetes run it before the service starts.

Each service gets its own port: the first free one above the monolith's
(8081, 8082, …; a port freed by `remove` is reused). It is written to the module's
`module.toml` as `port`, and the service's `Delonixfile` and `compose.yaml` use
it, so the monolith and every service run side by side without a clash.

`remove` deletes the service's directory. If you changed it since it was generated,
commit it first: seiva refuses to delete work that git could not bring back, unless you
pass `--allow-dirty`.

See the tutorial's
[monolith → microservice](../getting-started/shop/part-9-monolith-to-microservices.md).

## 8. Add an optional extension — `seiva ext add <name>`

Integrates an optional extension into the composition root (ADR 0010): turns on
its feature of `seiva` and inserts the mount at the managed anchor — explicit, idempotent,
and it executes no install script.

```console
$ seiva ext add console-admin         # mount the admin console at /admin
```

## 9. Keep the architecture honest — `seiva check` / `seiva lint` / `seiva expand`

```console
$ seiva check                 # fmt, clippy, lint, OpenAPI drift and tests — every gate, one report
$ seiva check --no-test       # the same without the tests
$ seiva lint                  # the dependency rule + the anti-pattern catalogue
$ seiva expand                # show what #[facade]/#[controller]/#[derive(WireSchema)] expand to
```

`check` runs every step even after one fails and exits non-zero if any did. The
OpenAPI step runs when the project commits an `openapi.json`: it fails when the
facades no longer match it. A project fresh from `seiva new` passes all of it —
the generators run `rustfmt` on what they write.

`lint` is the fitness-function pass (see [Testing](../topics/testing.md)). It follows the
project's own crates, so a layer cannot reach through one what it may not name, and it reports
a module of `seiva.toml` that has no `module.toml`;
`expand` is the "no hidden magic" inspector.

## Upgrade an existing project — `seiva upgrade`

Brings a project generated by an older seiva up to this one's conventions,
without changing what it does:

```console
$ seiva upgrade --dry-run
Dry run — nothing written. `seiva upgrade` would:
  seiva.toml: `[data] layer = "dorm"` made explicit (what it already meant)
  seiva.toml: `[server] port = 8080` added
  orders-service: port 8081 (module.toml, compose.yaml, Delonixfile)
$ seiva upgrade && cargo update && seiva check
```

A project from before 0.6 names crates that are modules of `seiva` and `seiva-core` now
(ADR 0061). `upgrade` replaces those dependencies with the features they became, moves the
paths in the sources, and formats the files that were formatted. It leaves an optional or
renamed dependency, one with a `path` or a `git`, and a `[features]` entry as they are, and
lists each one with its line.

It also sets every framework crate's version requirement to this CLI's
(`"0.8"`), in every member of the workspace and every path dependency inside the project, and repairs the project schema (ADR 0055). A CLI installed from git also writes
the `[patch.crates-io]` that takes those versions from its own revision, and one from
crates.io removes it. A patch you wrote is left alone. For the schema, it writes
`schema/<project>.schema` when the project lacks it, with a namespace per module and
a datasource per module with its own service. It gives an old `datasource db` its `url`,
`DATABASE_URL`. Run
twice, the second run reports the project is up to date.

## 10. Users — `seiva user create --username <NAME>`

```console
$ seiva user create --username alice  # an Argon2id credential record; the password (15 characters or more) is read from STDIN
```

## Related

- [Getting started](../getting-started/index.md) · [Quickstart](../quickstart.md)
- [Settings and environment](settings.md)
- [The crates](crates/index.md)

---

*Part of the [Seiva documentation](../index.md).*
