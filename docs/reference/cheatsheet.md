# CLI cheatsheet

Every `seiva` command on one page, and what changed since 0.4.0. For the full
explanation of each command see [the `seiva` CLI](cli.md); `seiva <command> --help`
shows examples.

## From nothing to a running service

```console
$ seiva new shop                      # the project
$ cd shop
$ seiva module new orders             # a module that owns its data
$ seiva db init                       # the data layer, once per project
$ seiva db dev create_orders          # author a migration
$ seiva db migrate                    # apply it
$ seiva start                         # run, with hot-reload
$ seiva check                         # before a pull request
```

## Project and modules

| Command | What it does |
|---|---|
| `seiva new <name>` | Create a project (short for `seiva project new`) |
| `seiva new <name> --kind worker` | Another nature: `api` (default), `worker`, `gateway`, `event` |
| `seiva new <name> --data seaorm` | Another data layer: `sqlx` (default), `seaorm`, `dorm`, `external` |
| `seiva module new <name>` | Add a module, one crate per layer |
| `seiva module new <name> --shape lite` | The same five layers in one crate |
| `seiva module new <name> --field price:u64` | Your own fields; `name:type:optional` may be absent |
| `seiva module new <name> --persist` | Keep the records in PostgreSQL |
| `seiva module new <name> --admin` | Also list the module in the admin console |
| `seiva module reshape <name> --to layered` | Convert a module between `lite` and `layered` |
| `seiva generate operation <module> <name>` | Add an operation, through every layer |
| `seiva generate operation <module> <name> --route "PATCH {id}"` | The same, with its own verb and path |
| `seiva service add <module>` | Also deploy the module as its own microservice |
| `seiva service remove <module>` | Remove that service; the module stays in the monolith. Uncommitted changes need `--allow-dirty` |
| `seiva ext add console-admin` | Mount the admin console |
| `seiva upgrade` | Bring an older project up to this version's conventions |

`seiva g` is short for `seiva generate`, which also accepts `module`, `service` and
`migration`.

## Run and develop

| Command | What it does |
|---|---|
| `seiva start` | Run the project; reloads on change when `cargo watch` is installed |
| `seiva start --port 3000` | On another port |
| `seiva start --service <module>` | Run a module's own service instead of the monolith |
| `seiva task` | List the project's tasks (`[tasks]` in `seiva.toml`) |
| `seiva task <name> -- <args>` | Run one, with extra arguments |
| `seiva user create --username <name>` | Create a credential record; the password comes from standard input |

## Database

| Command | What it does |
|---|---|
| `seiva db init` | Set up the data layer, once per project |
| `seiva db dev <name>` | Author the next migration |
| `seiva schema sync --name <name>` | On sqlx and DORM, write it from what changed in the schema or in the rows |
| `seiva schema check` | Fail when a sync has something to do, for CI |
| `seiva db migrate` | Apply the migrations |
| `seiva db status` | Show which migrations are applied |
| `seiva db rollback` | Undo the last migration (sqlx, DORM, SeaORM) |
| `seiva db rollback --to <version>` | Undo down to a version, and keep it (sqlx, DORM) |
| `seiva db seed` | Load each module's reference data; `--demo` adds the demo data |
| `seiva db pull --dsn <dsn>` | Write the entities of an existing database (SeaORM) |
| `seiva db reset --yes` | Drop the schema and apply every migration again |
| `seiva db reset --yes --confirm-target <host/database>` | The same, for a database on another machine |

!!! danger "`seiva db reset` deletes every table and row"
    Never run it against a production database. It refuses when `APP_ENV` means
    production, but it cannot know what a database is for: read the address it prints.

## Contract

| Command | What it does |
|---|---|
| `seiva routes` | List the routes and the permission each one requires |
| `seiva openapi > openapi.json` | Write the OpenAPI 3.1 document |
| `seiva client generate --out <file>` | Write a typed TypeScript client; `--lang rust` for Rust |
| `seiva proto --out <dir>` | Write one `.proto` file per facade |
| `seiva proto --facade <name>` | Print the document of one facade |
| `seiva expand -p <crate>` | Show the code the macros generate (needs `cargo-expand`) |

## Quality and tooling

| Command | What it does |
|---|---|
| `seiva check` | Format, clippy, architecture, OpenAPI drift and tests, in one pass |
| `seiva check --no-test` | The same, without the tests |
| `seiva lint` | Only the architecture rules |
| `seiva doctor` | Check that the environment has what the project needs |
| `seiva completion zsh` | Print the shell completion script |
| `seiva version` | Print the version and how to start |

## Options and exit status

| Option | What it does |
|---|---|
| `-C <dir>` | Run as if started in that directory |
| `-q` | No progress notes; errors still print |
| `-v` | Show every external command before it runs |
| `--dry-run` | List the files a generator would write, and write nothing |

`--dry-run` belongs to the commands that generate code: `new`, `module new`,
`module reshape`, `generate operation`, `service add` and `upgrade`. On
`service remove` it lists what would be deleted.

| Exit status | Meaning |
|---|---|
| `0` | Success |
| `1` | The command failed |
| `2` | The command line is wrong |
| `64` | Bad input, or nothing to do |
| `65` | A manual step is pending; the patch was printed |

## What changed since 0.4.0

In 0.6.0, the first release on crates.io after 0.4.0. The
[CHANGELOG](https://github.com/ngolacloud/seiva/blob/main/CHANGELOG.md) has the details.

### New

| Area | What you can do now |
|---|---|
| Modules | Keep the five layers in one crate (`--shape lite`), and convert either way |
| Events | Deliver outbox events on sqlx, with `SqlxOutboxRelay` |
| Jobs | Run a job for longer than its lease, which renews itself |
| Storage | Use S3, and read part of an object |
| Sessions | Keep login sessions in Postgres |
| Notifications | Keep the inbox in Postgres, page through it, mark everything as read |
| Server | Set the time limits of a request and of its headers |
| Identity | Know when a token expires, with `authenticate_until` |
| gRPC | Map errors by their type, not by the text of the message |
| Facades | Depend on them without axum, hyper or tokio |

### Fixed

| Area | What was wrong |
|---|---|
| Image | The image of a new project did not start |
| Server | Half a request held its connection for ever |
| Server | Static files waited 40 ms |
| Events | On sqlx, events were stored and never delivered |
| Sessions | One token used twice at the same moment could give two sessions |
| Real time | A connection outlived the session that opened it |
| Real time | The Redis bridge stopped receiving after losing Redis |
| Jobs | Failures did not appear in the logs |
| Storage | A new upload could inherit parts of an unfinished one |
| AI | Smaller models did not cite their sources |
| CLI | A typo in `seiva.toml` could change the project's data layer |
| CLI | A generator that failed left half a module behind |
| CLI | Some module names generated code that did not compile |
| CLI | A database password could appear in the output |
| CLI | Stopping `seiva start` left the server running and holding its port |
| CLI | A generated module sent its ids as numbers, which a browser rounds |
| CLI | A command whose output was cut short, as by `head`, ended with a panic |
| CLI | `seiva db` failed on SeaORM projects |
| CLI | `seiva proto` wrote invalid files with several modules |
| Configuration | The documented name of the permissions claim setting was ignored |
| gRPC | A missing permission was reported as "not found" |

### When you upgrade

| If you have | Do this |
|---|---|
| An existing project | Run `seiva upgrade`, `cargo update` and `seiva check`: the old `seiva-*` crates become features of `seiva` |
| A generated `Delonixfile` | Change `FROM rust:1-slim AS builder` to `FROM rust:1-slim-bookworm AS builder` |
| Clients or tests that expect `403` with no credential | Expect `401` |
| A facade whose name ends in `ch`, `sh`, `x` or `z` | Move its clients to the new address, such as `/v1/searches` |
| `SEIVA_TLS_*` set, and a proxy that terminates TLS | Unset the variables, or the service refuses to start |
| Several facades, and a script that runs `seiva proto` | Add `--out` or `--facade` |
| An unknown value in `seiva.toml` | Correct it: every command stops with exit status `64` |
| A script that runs `seiva lint` outside a project | Run it inside one, or it fails |
| A module directory that `seiva.toml` does not register | Register it or delete it, or `seiva lint` fails |
| A script that resets a database on another machine | Add `--confirm-target <host/database>` |
| A script that removes a service with uncommitted changes | Commit them first, or add `--allow-dirty` |
| A module generated before this, with a `u128` id in its DTO | Use `WireId` in the DTO, and `.into()` where it is built; its clients then receive a string |
| A facade that depends on `seiva::http` | Depend on `seiva-core` |
| Hand-written handlers that take `Ctx` | Take `RequestCtx(ctx): RequestCtx` |
| Code that uses `seiva::worker` with `default-features = false` | Add `features = ["worker"]` |
| Your own `JobQueue` | Implement `renew` |
| Your own `RefreshTokenStore` | Replace `mark_rotated` with `rotate` |
| Code that builds `HttpSecurity` or `Authenticated` field by field | Add `request_timeout` or `expires_at` |
| Code that reads `RagError::Embedding` | Expect an `LlmError`, not text |

---

*Part of the [Seiva documentation](../index.md).*
