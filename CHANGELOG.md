# Changelog

All notable changes to this project are documented here.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).
While the project is pre-1.0, the public API may change in a minor release.

## [Unreleased]

### Upgrading

- **Add `route: None` and `headers: &[]` to a `MethodDescriptor` built by hand, and `path: None` and
  `unknown_fields: UnknownFields::Refuse` to a `FacadeDescriptor`.**
  They have new public fields. Code that uses `#[facade]` does not change.
- **A transaction on SeaORM that kept nothing is now an error,** as on sqlx since 0.8. If the failure of a
  statement is expected, run it in a savepoint, as `docs/topics/data-layer/transactions.md` shows.
- **Implement `Validate` on the body DTO of every method under `#[seiva::tools]`.** The build fails without
  it, as it does under `#[seiva::controller]`; a service that has both does not change. A `String`, a
  number, a `bool`, or an `Option` or `Vec` of them needs nothing. A DTO with no rule returns `Ok(())`.

- **Add `retry_window` to a `RefreshPolicy` written in full, and `retried: false` to an `IssuedPair` built by
  hand.** `Duration::ZERO` keeps the behaviour of 0.8. `seiva::orm::Error` has a new `CommitUnknown`.
- **`seiva lint` can report a project that passed.** It now reads modules and crates that it skipped; see Fixed.

- **Add the feature `jwt` if you use `seiva` without its defaults and name `JwtAuthenticator`, `JwksCache` or
  `AccessTokenIssuer`.** `server`, on by default, brings it.

- **A stream still open 20 s after the drain delay is closed.** Set `SEIVA_SHUTDOWN_GRACE_SECS` if your requests take
  longer, and `terminationGracePeriodSeconds` with it.
- **Turn on `sqlx-tls` in a service whose database is remote**, and use `sslmode=verify-full`. See Added.

- **A job enqueued inside a `SqlxUnitOfWork` of the queue's pool is now part of its transaction.** It is lost with a
  rollback, on purpose. To keep a job whatever happens, enqueue it after the unit of work. Inside the closure of a
  `with_current_tx` it is an error: move it after the closure. Under row-level security, the role of the unit of work
  needs the grant and the policy of `docs/topics/durable-jobs.md` (#316).

### Added

- **`#[facade(unknown_fields = "ignore")]`** lets an API that was published ignoring unknown body fields go on doing so.
  Each one is logged. The default is still a `422` (#319, ADR 0068).
- **A generated `create` sends `Location`** with its `201`, when the facade has the matching `get`, and the OpenAPI
  document describes it (#318, ADR 0065).
- **`PgJobsConfig::fair_by_scope`** shares the job queue between tenants, so that the backlog of one does not make the
  others wait (#317; see `docs/topics/durable-jobs.md`).
- **`ToolSet::check` and `agent::Tool::check`** say whether a tool call has valid arguments, without running
  it. An agent of your own can call the first before it asks a person to approve a write.
- **`seiva_core::contract::resolve_route`** and `FacadeDescriptor::route` give the verb, the path, the
  success status and the source of each argument of a facade method. The generated controller, the
  OpenAPI document and the CLI now read this one rule (ADR 0065, step 1). No URL changed.
- **`seiva_core::wire::Change<T>`, a field that an update can clear.** It tells a field left out from a
  `null`, which an `Option<T>` cannot. The OpenAPI document and the TypeScript client show `null` as a
  value of that field (ADR 0065, step 2; see `docs/topics/validation.md`).
- **`#[route(VERB, "path")]` on a facade method declares its HTTP verb and path**, such as
  `#[route(DELETE, "{id}")]`. The path may hold several parameters. The permission guard and the OpenAPI
  document follow it, and a route that returns `Result<(), _>` answers `204`. A method that declares
  nothing keeps its route (ADR 0065, step 3; see `docs/topics/transport/controllers-and-routing.md`).
- **`#[facade(path = "projects/{project}/vms")]` puts a facade under a parent resource**, in place of the
  plural of its name. Each method takes the parent as a parameter (ADR 0065, step 4).
- **`seiva generate operation <module> <name> --route "PATCH {id}"`** writes a method with its own verb and
  path. In a facade with a `path`, the operation also takes the parameters of that path (ADR 0065, step 5).
- **An agent tool may take several parameters**, one argument for each, as a facade under a parent needs.
- **`seiva client generate --lang rust` writes a Rust client.** One file over `serde` and `serde_json`, from
  the same operations as the TypeScript one. The application brings the HTTP client, behind a small trait (#306).
- **The generated TypeScript client sends the headers that the document declares**, as an argument of the
  method. `ApiError` has the headers of the answer, and `withResponse` gives those of a call that went well (#299).
- **`examples/vms`, a module under a parent with the five verbs.** It checks that the project belongs to the
  caller's tenant, and answers another tenant with the `404` of what does not exist (ADR 0065, step 6).

- **`connect_with` and `PoolLimits` for PostgreSQL**: how long to wait for a connection, and for how long the
  network may be silent before a connection is closed. A slow statement is not cut. A commit that got no answer
  is a `CommitOutcomeUnknown`, apart from a refused one (#300; see `docs/topics/data-layer/transactions.md`).
- **`RefreshPolicy::retry_window`** accepts, for a few seconds, the retry of a client that never got its new
  refresh token. It is off by default (#303, ADR 0035).
- **`KeyRing::open_kms1_with_aad`** opens a `kms1` blob that was sealed with associated data (#280).
- **`RateLimitStore::peek`** asks about a budget without counting. A store of your own keeps working without it.

- **`ScopedAuthorizer`** checks a permission in the organization that the path names, for a facade under a
  parent (#287, ADR 0066).
- **`ErrorFormat`** answers errors in a format the product already published, and describes it in the OpenAPI
  document (#288, ADR 0067).

- **`#[header("If-Match", required)]` declares a header that a facade method reads**, with `ctx.header(..)`. It is in
  the OpenAPI document, and a request without a required one is a `400` (#299, ADR 0065).
- **`seiva::oauth::OAuthServer`**, with the feature `oauth-server`, serves OAuth 2.1 over HTTP: sign-in with
  consent, refresh, token exchange for a CI job, and revocation. `SqlxOAuthStore` keeps its state
  (#302, ADR 0038; see `docs/topics/authentication.md`).
- **`MtlsFiles::reload` and `keep_fresh`** give a running server a new certificate, key, client CA and CRL (#310).
- **The feature `sqlx-tls`** encrypts the connection to PostgreSQL. `connect` now warns when it is in clear text to
  a remote server and nobody asked for it, and `seiva module new --persist` turns the feature on (#311).

### Changed

- **An enum in an answer accepts a value that the generated TypeScript client does not know.** After you
  regenerate it, a `switch` over one needs a `default` (#305).
- **The check at boot compares routes, not only resources.** It now finds two methods on one verb and path
  inside a facade, and two names for one position, which axum answered with a panic. Two facades may share a
  path while their routes differ. `route_collisions` returns `GET /v1/accounts`, no longer `v1/accounts`.
- **A value in the path or the query that does not fit its type is a problem document.** The generated
  controllers answered it in plain text, with the same `400`. The OpenAPI document now lists it.
- **The route label of a `get` uses the parameter's name from the facade.** In metrics and traces,
  `/v1/buckets/{id}` becomes `/v1/buckets/{name}` when the facade calls it `name`, as the OpenAPI
  document already did. Dashboards that filter by that label need the new one.
- **The admin console reads the verb and the path of each operation.** It edits with `PATCH` or `PUT`, deletes
  with `DELETE`, asks for the parent of a nested facade, and can clear a `Change<T>`. It finds the operations by
  the `facade` and `version` of the registration. The console at `/admin/dx` does not do this yet.
- **The admin console leaves an empty optional field out of an edit.** It sent an empty text, which a number
  refused.

- **Replicas share the count of refused credentials**, in the store of `router_with_modules_distributed`. Each
  one had its own, so an attacker had as many attempts as there were replicas (#284).

- **`http` no longer compiles `jsonwebtoken` and AWS-LC.** The JWT types are in the feature `jwt` (#283).

### Fixed

- **An agent tool holds its body to the rules HTTP has.** A tool call skipped the DTO's `Validate` and dropped
  unknown fields in silence, over MCP and in-process. Both are now the tool's error, the method does not
  run, and a person is not asked to approve such a write.
- **A context written with its path, such as `&seiva::http::Ctx`, is no longer published as a request
  body** in the OpenAPI document. The controller never read it from the body.
- **The `422` for an unknown field names the path the client sent.** Inside an `Option` it said
  `address.?.owner`; it now says `address.owner`.
- **`seiva upgrade` moves every crate of the workspace.** It read a list of folders, so a crate the
  project had added elsewhere, such as `shared/platform`, stayed on the old version and the build got
  two copies of the framework. It now follows the workspace members and the path dependencies inside
  the project, and names a member pattern it cannot read.
- **`SeaOrmUnitOfWork` no longer reports a lost write as a success.** After a failed statement whose
  error was ignored, PostgreSQL rolled everything back and `transaction` returned `Ok`. It now asks
  the server first, which costs one round trip in every transaction that ends in `Ok`.
- **The pool drops a connection to a server that stopped accepting writes**, as an old primary does after a
  switchover. It kept handing it out, and every write failed (#300).
- **`SharedLoginThrottle` hashes the password on a blocking thread.** A burst of logins held the threads that
  serve every other request. At most one password for each CPU is hashed at a time (#282).
- **The job queue takes every instant from the clock of the database.** A replica with a wrong clock ran jobs
  early or late, or took one that another was still running (#307).
- **A native OAuth client may use any port on the loopback address**, as RFC 8252 asks: a registered
  `http://127.0.0.1/callback` accepts the port the system gave the application (#298).
- **`seiva lint` reads every module of `seiva.toml`, and follows the crates of the project.** It skipped a module
  without a `module.toml` (#277), let `domain` and `application` name a transport (#278), and did not see a
  forbidden crate reached through a crate of the project (#279).
- **The admin console no longer turns a text such as `123` into a number**, nor cuts a value at a quote when it
  opens the editor.
- **The generated TypeScript client sends an object in the query as its fields.** It sent `[object Object]`, so
  the filters of a `list` never arrived. A path parameter called `body` or `class` no longer breaks the file.
- **An agent tool no longer requires a parameter that is an `Option`.**
- **A call to `seiva::orm` inside a `with_current_tx` closure no longer hangs.** It waited for the connection
  the closure holds, for ever, with the transaction open. It is now an `Error::Config` that says what to do.
  The same goes for the outbox publisher and for a second `with_current_tx`, on sqlx and on SeaORM.
- **The generated TypeScript client keeps the status of an error that is not JSON**, such as the HTML page of a
  proxy. It threw a `SyntaxError` (#304).
- **A map in the generated TypeScript client keeps the type of its values** (#305), and the file passes
  `tsc --strict` when an operation has a query.
- **A stream of events no longer holds the shutdown for ever** (#309).

## [0.8.0] - 2026-12-27

A lost write on sqlx is an error and no longer a success, and a subscriber that panics no longer
stops the outbox. A write body has to be declared as JSON, which closes a way into services that
keep a credential in a cookie. The former path `seiva::sqlx` is gone.

### Upgrading

- **Run `seiva upgrade`, then `cargo update` and `seiva check`.** It moves the version to `0.8` and
  `seiva::sqlx` to `seiva::persistence::sqlx`. Inside a `use seiva::{…}` group, change `sqlx` to
  `persistence::sqlx` by hand.
- **Send `Content-Type: application/json` on every write with a body.** A client that left it out, or sent
  another type, now gets a `415`. The generated TypeScript client already sends it;
  a `seiva::client::ServiceRequest` starts with no headers, so add it there.
- **A transaction on sqlx that kept nothing is now an error.** Code that ignored the error of a failed
  statement used to get `Ok` with its data gone. See Fixed. If the failure is expected, run the
  statement in a savepoint, as `docs/topics/data-layer/transactions.md` shows.

### Removed

- **`seiva::sqlx`**, deprecated in 0.7. It is `seiva::persistence::sqlx` (ADR 0062); the feature is
  still `sqlx`.

### Fixed

- **`SqlxUnitOfWork` no longer reports a lost write as a success.** After a failed statement whose
  error was ignored, PostgreSQL answers the `COMMIT` by rolling back, with no error, and `transaction`
  returned `Ok`. It now asks the server first, which costs one round trip in a transaction that
  used `with_current_tx`. `seiva::orm` already refused this for its own statements.
- **A subscriber that panics no longer stops the outbox.** The panic ended the relay's task without
  using up an attempt, so no later event was delivered and a restart met the same event. It now
  counts as a failure: it is retried, then set aside with the message of the panic.
- **`run_worker` outlives a pass that panics.** It is logged and counted as an error.
- **An event that failed keeps the real reason.** When a subscriber failed on a statement,
  `last_error` said only that the transaction was aborted.
- **`seiva upgrade`, `seiva db` and `seiva module new` no longer bring back a missing schema in a
  project with `layer = "external"`** ([#281](https://github.com/ngolacloud/seiva/issues/281)). It named
  a PostgreSQL database the project may not have. A schema that is there is still completed.

### Security

- **A write body has to be declared as JSON.** `Valid<T>`, which every generated controller uses,
  read any body as JSON, `text/plain` included. A browser sends those from another site without a
  CORS preflight, so a service that keeps its credential in a cookie was open to CSRF. Anything but
  `application/json` or `application/*+json` is now a `415` problem,
  `urn:seiva:unsupported-media-type`, and the OpenAPI document lists it. Services that take only
  bearer tokens were not exposed. A write with no body is not covered: a cookie still needs
  `SameSite`.

## [0.7.0] - 2026-12-26

A native ORM, one contract for every data layer, and one command that keeps the schema, the Rust
code and the migrations equal. The published DORM is gone.

### Upgrading

- **Run `seiva upgrade`, then `cargo update` and `seiva check`.** It moves the version to `0.7` and
  `seiva::sqlx` to `seiva::persistence::sqlx`.
- **A project with `data/dorm.schema` stays on 0.6 until it moves.** The steps are in
  `docs/howto/switch-to-dorm.md`.
- **Delete the feature `dorm`** of `seiva` or `seiva-cli` from your manifest, if it is there. Cargo
  refuses a feature that does not exist.
- **To keep traces across the outbox**, add two columns to `seiva_outbox`, as
  `docs/topics/data-layer/migrations.md` says. Without them events are delivered as before.
- **Refused credentials now count towards a limit per address.** Behind a proxy, turn on
  `trusting_forwarded_for`, or every client shares one count. See Security below.
- **Set `APP_ENV` everywhere.** Without it a service now runs as `production`: it loads no demo data,
  drains for 5 s when it stops, and does not start with `SEIVA_EXPOSE_ERROR_DETAILS=true`. For a plain
  `cargo run`, set `APP_ENV=development`; `seiva start` does it for you.
- **To publish the API documents in production, set `SEIVA_EXPOSE_DOCS=true`.** `/docs`, `/redoc`,
  `/scalar` and `/openapi.json` now answer `404` there.
- **The admin console reads `/admin/openapi.json`**, and no longer `/openapi.json`. Add it if your proxy
  lists the paths of the console.

### Added

- **A native ORM, `seiva::orm`, behind the feature `orm`** (ADR 0063). It is DORM's typed,
  Django-like query API, over sqlx and PostgreSQL. It runs in the transaction of
  `SqlxUnitOfWork`, with the same outbox, and filters by the tenant of the scope. For concurrent
  writers it has `F`, `#[field(version)]`, `select_for_update` and `serializable`. A column with a
  SQL default is an `Option` when a row is created.
- **`seiva module new <name> --data dorm`** (ADR 0063) writes a module on `seiva::orm`: the table, the
  model, the repository and the wiring. It works in a project on sqlx too, and both kinds of module
  share the database, the outbox and the migrations. `examples/books` is a complete one.
- **One suite of tests for every data layer** (ADR 0062): `seiva_core::testing::persistence`
  holds what `UnitOfWork`, `EventPublisher`, `IdempotencyStore`, `AuditSink` and `AuditLog`
  promise, as functions an adapter runs against its database. sqlx and SeaORM pass it.
- **`seiva service add <module> --data <layer>`** (ADR 0062) puts a service on a data layer of
  its own. For a module created with `--persist`, `seaorm` writes the service a SeaORM
  repository and `dorm` one on `seiva::orm`, and the module and the monolith stay on sqlx. With
  `seaorm` the project has to take the framework from git, because `seiva-persistence` is not on
  crates.io.
- **`SqlxDeliveryLedger`** (ADR 0033), in `seiva::persistence::sqlx` with the feature
  `webhook-delivery`, keeps the webhook deliveries in PostgreSQL, for any number of replicas. It uses
  the table `seiva_webhook_deliveries`, as the ledger of the published DORM did.
- **A trace crosses the outbox** (ADR 0027). With the feature `tracing-otlp`, a subscriber runs in the
  trace of the request that published the event, over sqlx, `seiva::orm` and SeaORM. A new project has
  the two columns this needs. On an existing one, run `outbox_migrations()` again; until then events
  are delivered as before, without the trace.
- **An index that follows the outbox** (ADR 0062): `seiva::rag::IndexSubscriber`, with the
  features `rag` and `events`, refreshes a document when an event says it changed, over sqlx
  or SeaORM. A module implements `DocumentSource`. `Ingestor::refresh` embeds only text
  the index does not have, and `Ingestor::pin_upstream` refuses the vectors of another model.
- The SeaORM layer delivers its events: `outbox_relay` is the relay of the sqlx layer over the
  SeaORM connection, and `pg_pool` gives that pool to the job queue and the vector index. Run
  `outbox_migrations()` again: it adds the columns the relay needs.
- **`seiva schema sync` and `seiva schema check`** (ADR 0063 and 0064), on sqlx and on
  `seiva::orm`. A change in
  `schema/<project>.schema` writes the next migration of the module, up and down, and its Rust
  side: the rows of a module created with `--persist`, or the structs of `seiva::orm` for one with
  that feature. A change to a field of a row reaches the schema the same way. `--rename` keeps the
  data of what has a new name, `--allow-drop` accepts a loss, and `--baseline` starts from a
  database that already has the tables. An unknown attribute in the schema is an error.
  `schema/<project>.lock` is new: commit it. `seiva check` runs `schema check`.
- **A service made by `seiva service add` has `k8s/` and a `Makefile`,** besides its
  `compose.yaml`. One whose module persists carries its own migrations, and
  `<module>-service migrate` applies them; compose runs it before the service starts.

### Changed

- **An unset `APP_ENV` means `production`**, not `development`: `AppEnv::default()`,
  `AppEnv::from_process_env` and `ServerConfig`. A deployment that forgot it loaded the demo data
  and accepted `SEIVA_EXPOSE_ERROR_DETAILS`. `seiva start` still sets `development`; for a plain
  `cargo run`, set it yourself.
- **`/docs`, `/redoc`, `/scalar` and `/openapi.json` answer `404` in production.** Set
  `SEIVA_EXPOSE_DOCS=true` to publish them. Development and staging still serve them, and so does
  an `HttpSecurity` built by hand.
- **The admin console reads its contract from `/admin/openapi.json`**, so it works in production.
  Only a caller who may view a registered resource gets the document. A proxy that lists the
  console's paths needs the new one.
- **`--data dorm` no longer means the published DORM** (ADR 0063). `seiva db init` creates the
  database, and lost `--dir` and `--backend`; a new service does not get `DELONIX_ORM_DSN`.
- **The sample model of a new module is `<Module>Record`**, on the table `<module>_records`. It was
  `Record` in every module, so two modules clashed.
- **The unpublished crates have role names and a folder of their own, `adapters/`** (ADR 0062).
  They were never on crates.io, so this concerns only a project that takes them from git or
  from a path. The lint knows the new name.

  | Before | Now |
  | --- | --- |
  | `seiva-data-seaorm` | `seiva-persistence`, feature `seaorm`: `seiva_persistence::seaorm` |
  | `seiva-duckdb` | `seiva-analytics` |
  | `seiva-auth-webauthn` | `seiva-passkeys` |

- A module created with `--persist` keeps its columns in `model.rs`, as `<Module>RecordRow`, and
  the repository converts it to the domain's `Record`. Its `namespace` has no `version` column,
  because the table never had one.
- The database in a service's `compose.yaml` has a volume and a health check.

### Deprecated

- **`seiva::sqlx` is `seiva::persistence::sqlx`** (ADR 0062). The old path still compiles, with a
  warning, and goes in the release after 0.7. `seiva upgrade` rewrites it, except inside a
  `use seiva::{…}` group. The feature is still `sqlx`.

### Removed

- **The published DORM** (ADR 0063). Its native successor is `seiva::orm`. A project with
  `data/dorm.schema` is refused by `seiva db` and `seiva schema`, and the steps to move it are in
  `docs/howto/switch-to-dorm.md`. What went:
  - `seiva-data-dorm` and `seiva-outbox-relay`, which were never on crates.io;
  - the feature `dorm` of `seiva` and of `seiva-cli`, and `seiva::DORM_ENABLED`. The feature compiled
    nothing: delete it from your manifest;
  - `seiva db studio`, and `seiva db pull` on that layer;
  - `SEIVA_DORM_BIN`, `DELONIX_ORM_DSN`, and `dorm_linked` in `seiva version --json`.
- **`seiva-rag-worker` and `seiva-mcp`** (ADR 0062). They were never on crates.io and served
  DORM only. Index with `seiva::rag::IndexSubscriber`, and serve MCP with `seiva::mcp_server`,
  whose tools are your facades. The DORM tools for database models have no successor.

### Fixed

- `seiva db dev`, right after several `seiva module new --persist`, could give the new migration a
  number that was taken, and `seiva db migrate` then failed.
- `InMemoryIdempotencyStore::purge_expired` removes the keys whose ttl has passed. It removed
  none, and a key never expired in a test.

### Security

- **A login no longer says which accounts exist.** `seiva::auth::authenticate_account` takes the
  stored hash as an `Option`, and without an account it does the same work and gives the same
  answer. `authenticate_password` is unchanged, so a login endpoint has to move to the new one.
- **A login limit shared by the replicas**: `seiva::auth::SharedLoginThrottle` counts the attempts
  in a `RateLimitStore`, such as the Redis one. `LoginThrottle` counts in one process.
- **A policy for new passwords**, `seiva_core::password::PasswordPolicy`, from NIST SP 800-63B: 15
  characters or more, and none of the common, repeated or sequential ones. `examples/accounts` and
  `seiva user create` apply it.
- **Guessing a credential is limited.** A refused bearer token or API key never reached the rate
  limiter, so an address could try without end. The refusals are now counted per address, with
  the numbers of the rate limit; past them the answer is `429` and nothing is verified until the
  window ends. The MCP server and the AI gateway do the same, with 300 a minute:
  `McpServerBuilder::auth_failures` and `ServerState::with_auth_failures` change it. Serve them
  with the peer address, as `seiva::server` does, and behind a proxy turn on
  `trusting_forwarded_for`, or every client shares one count.
- **`seiva::egress` refuses more addresses**: an IPv4 address inside an IPv6 one is judged as
  IPv4 (NAT64 `64:ff9b::/96`, 6to4), so `64:ff9b::a9fe:a9fe` no longer reaches the metadata
  service. Multicast, reserved, benchmarking, site-local, Teredo and the other special-purpose
  ranges are blocked. `permit_blocked_cidr` still opens a range you need.
- **A document title cannot leave `<untrusted_data>`** in the prompt of `seiva::rag`, and a
  closing tag is escaped in any case or spacing, in documents and in tool results.
- **A refused credential is logged**: a `WARN` on the target `seiva::auth` with the address, the
  path and the request id, never the credential. `seiva_http_requests_rejected_total` counts
  `401` too.

## [0.6.0] - 2026-12-25

One framework, four crates: `seiva`, `seiva-core`, `seiva-macros` and `seiva-cli` (ADR 0061).
The other `seiva-*` crates are modules of `seiva` behind a feature, and `seiva upgrade` moves a
project to them. Coming from 0.4.0, read the 0.5.0 section too: 0.5 was never on crates.io.

### Upgrading

- **Run `seiva upgrade`, then `cargo update` and `seiva check`.** It replaces the crates that
  became modules of `seiva` and `seiva-core`, turns on the features they need, and moves the
  paths in the sources, as the tables below say. It lists what it does not change: an
  optional or renamed dependency, one with a `path` or a `git`, and a `[features]` entry that
  names an old crate. `--dry-run` writes nothing.

- **`seiva-ports`, `seiva-contract`, `seiva-testing` and `seiva-git` are now one crate,
  `seiva-core`** (ADR 0061). In each manifest, replace the four names with `seiva-core`, and
  where `seiva-testing` was, add `features = ["testing"]`. In the source:

  | before | after |
  | --- | --- |
  | `seiva_ports::X` | `seiva_core::ports::X` |
  | `seiva_contract::X` | `seiva_core::wire::X` |
  | `seiva_testing::X` | `seiva_core::testing::X` |
  | `seiva_testing::llm::X` (feature `llm`) | `seiva::llm::testing::X` (features `llm` and `testing` of `seiva`) |
  | `seiva_git::X` | `seiva_core::git::X` |

- **A crate that uses `#[facade]` or `#[derive(WireSchema)]` must depend on `seiva-core`.**
  The code they generate names it. `seiva::facade` and `seiva::WireSchema` still resolve, and
  a facade no longer needs `seiva` at all.
- **The HTTP and server crates are modules of `seiva`** (ADR 0061). In each manifest, replace
  them with one line. A composition root writes `seiva = "0.6"`: its default features are the
  server. A module's `interface` writes
  `seiva = { version = "0.6", default-features = false, features = ["http"] }`.

  | before | after | feature of `seiva` |
  | --- | --- | --- |
  | `seiva_http::X` | `seiva::http::X` | `http` |
  | `seiva_server::X` | `seiva::server::X` | `server`, on by default |
  | `seiva_worker::X` | `seiva::worker::X` | `worker` |
  | `seiva_openapi::X` | `seiva::openapi::X` | none |
  | `seiva_config::X` | `seiva::config::X` | none |
  | `seiva_observability::X` | `seiva::observability::X` | `metrics`, `tracing-otlp` |
  | `seiva_resilience::X` | `seiva::resilience::X` | `resilience` |
  | `seiva_client::X` | `seiva::client::X` | `client` |
  | `seiva_cqrs::X` | `seiva_core::cqrs::X` | in `seiva-core` |

  Features: `trace-context` of `seiva-http` and `tracing` of `seiva-observability` are now
  `tracing-otlp`; `mtls`, `http2` and `metrics` keep their names.
- **The authentication crates are modules of `seiva`** (ADR 0061). Replace each one with its
  feature, on the same `seiva` line:

  | before | after | feature of `seiva` |
  | --- | --- | --- |
  | `seiva_identity::X` | `seiva::identity::X` | `identity`, on with `http` |
  | `seiva_auth::X` | `seiva::auth::X` | `auth` |
  | `seiva_auth_mfa::X` | `seiva::mfa::X` | `mfa` |
  | `seiva_oauth::X` | `seiva::oauth::X` | `oauth` |
  | `seiva_scim::X` | `seiva::scim::X` | `scim`; the endpoints also need `http` |
  | `seiva_kms::X` | `seiva::kms::X` | `kms`, and `kms-vault`, `kms-gcp`, `kms-azure`, `kms-aws` |
  | `seiva_egress::X` | `seiva::egress::X` | `egress`, `egress-resolve`, `egress-client` |

  The in-memory doubles of all of them are behind `testing`. Values sealed by `seiva-kms`
  open as before.
- **An `application` that hashes a password takes a hasher as a port.** It may not name
  `seiva`, so `PasswordHasher` is now in `seiva_core::ports`; the composition passes
  `seiva::auth::Argon2idHasher`, and a test passes `seiva_core::testing::FakePasswordHasher`.
  `examples/accounts` shows it.
- **The crates for events, jobs, webhooks and real time are modules of `seiva`** (ADR 0061).
  Replace each one with its feature, on the same `seiva` line:

  | before | after | feature of `seiva` |
  | --- | --- | --- |
  | `seiva_events::X` | `seiva::events::X` | `events` |
  | `seiva_messaging::X` | `seiva::messaging::X` | `messaging`; `nats`, `amqp` and `kafka` are now `messaging-nats`, `messaging-amqp` and `messaging-kafka` |
  | `seiva_jobs::X` | `seiva::jobs::X` | `jobs` |
  | `seiva_webhooks::X` | `seiva::webhooks::X` | `webhooks`; `webhook-delivery` for `delivery` |
  | `seiva_webhook_delivery::X` | `seiva::webhooks::delivery::X` | `webhook-delivery` |
  | `seiva_realtime::X` | `seiva::realtime::X` | `realtime`; `ws` and `redis-bridge` are now `realtime-ws` and `realtime-redis` |

  `InMemoryOutbox`, `InMemoryOutboxPublisher` and `InMemorySubscriptions` were on by default.
  They now need `testing`.
- **The mail and notification crates are modules of `seiva`** (ADR 0061). Replace each one
  with its feature, on the same `seiva` line:

  | before | after | feature of `seiva` |
  | --- | --- | --- |
  | `seiva_mail::X` | `seiva::mail::X` | `mail` |
  | `seiva_mail_smtp::X` | `seiva::mail::smtp::X` | `mail-smtp` |
  | `seiva_mail_dns::X` | `seiva::mail::dns::X` | `mail-dns` |
  | `seiva_mail_templates::X` | `seiva::mail::templates::X` | `mail-templates` |
  | `seiva_notifications::X` | `seiva::notifications::X` | `notifications`; its `email` is now `mail` |

  Mails and notifications already in the queue are delivered as before.
- **The AI crates are modules of `seiva`** (ADR 0061). Replace each one with its feature, on
  the same `seiva` line:

  | before | after | feature of `seiva` |
  | --- | --- | --- |
  | `seiva_llm::X` | `seiva::llm::X` | `llm`, which has every provider codec |
  | `seiva_llm_reqwest::X` | `seiva::llm::client::X` | `llm-client` |
  | `seiva_ai_gateway::X` | `seiva::ai_gateway::X` | `ai-gateway`; its `server` is now `ai-gateway-server` |
  | `seiva_mcp_server::X` | `seiva::mcp_server::X` | `mcp-server` |
  | `seiva_agent::X` | `seiva::agent::X` | `agent`; `agent::facades` needs `mcp-server` too |
  | `seiva_rag::X` | `seiva::rag::X` | `rag`; `SearchTool` needs `agent` too |

  A crate that uses `#[seiva::tools]` turns on `mcp-server`. The features `anthropic`,
  `openai-compatible` and `gemini` are gone.
- **gRPC, storage, the admin console and the Redis rate limit are modules of `seiva`**
  (ADR 0061). Replace each crate with its feature, on the same `seiva` line:

  | before | after | feature of `seiva` |
  | --- | --- | --- |
  | `seiva_grpc::X` | `seiva::grpc::X` | none; `grpc::status` needs `grpc-tonic` |
  | `seiva_storage::X` | `seiva::storage::X` | `storage`; `s3` is `storage-s3` and `http` is `storage-http` |
  | `seiva_console_admin::X` | `seiva::console_admin::X` | `console-admin` |
  | `seiva_ratelimit_redis::X` | `seiva::ratelimit::X` | `ratelimit-redis` |

  Every project made by `seiva project new` names `seiva-grpc`: remove that line, and write
  `seiva::grpc::proto_document` in `main.rs`.
- **`seiva ext add console-admin` turns on a feature of `seiva`** instead of adding a crate. It
  still takes the old name, `seiva-console-admin`.
- **The PostgreSQL data layer is a module of `seiva`** (ADR 0061). Replace each crate with its
  feature, on the same `seiva` line:

  | before | after | feature of `seiva` |
  | --- | --- | --- |
  | `seiva_data_sqlx::X` | `seiva::sqlx::X` | `sqlx`; the inbox also needs `notifications` |
  | `seiva_jobs_sqlx::X` | `seiva::sqlx::jobs::X` | `sqlx` and `jobs` |
  | `seiva_rag_pgvector::X` | `seiva::sqlx::pgvector::X` | `sqlx` and `rag` |
  | `seiva_sql_ambient_tx::X` | `seiva::ambient_tx::X` | `ambient-tx`, on with `sqlx` |

  `sqlx` turns on `events`. The tables, the rows and the locks are the same, so an older
  replica and a new one can run side by side. `seiva_jobs_sqlx::sqlx` and
  `seiva_rag_pgvector::sqlx` are gone: the pool is `seiva::sqlx::PgPool`, and for the rest
  depend on `sqlx` 0.9.
- **The default features of `seiva` changed** from `dorm` and `worker` to `server`. Code
  behind `cfg(feature = "dorm")` of `seiva` has to ask for `dorm`.
- **`seiva lint` refuses a `facade` that depends on `seiva`.** Everything it needs is in
  `seiva-core`. It also reads the source of an `interface`, and refuses one that names a data
  module of `seiva`.
- **`cargo seiva lint` comes with `seiva-cli`.** The `cargo-seiva` crate is gone: replace
  `cargo install cargo-seiva` with `cargo install seiva-cli`, which installs both binaries.
- **`seiva::scaffold` and `seiva::manifest` left the framework.** They are internals of the
  CLI, so an application no longer compiles the generators.

### Fixed

- **`seiva upgrade` skipped a lite module.** It read the manifests of the layers and not the
  one at `modules/<name>/Cargo.toml`, so its framework requirements stayed at the old version.

### Changed

- **Twelve crates that were never on crates.io are marked `publish = false`** (ADR 0061).
  Nothing changes for a project: they were not installable from the registry before.

## [0.5.1] - 2026-12-23

For a CLI installed from git. Like 0.5.0, it is not on crates.io.

### Fixed

- **A project made by a CLI installed with `cargo install --git` builds on every machine.**
  Its `[patch.crates-io]` named a path in the cargo cache of whoever ran the CLI, so it
  failed for a colleague, in CI and in the container image. It now names the git revision.
  Run `seiva upgrade` on a project made with the 0.5.0 CLI to replace the path.
- **`seiva upgrade` from such a CLI no longer leaves a project asking for a version that is
  not on crates.io.** It writes the same patch when it raises the requirements.
- **`seiva ext add seiva-console-admin` resolves the console from the same source as the
  rest of the framework.** The patch left it out.

## [0.5.0] - 2026-12-23

### Upgrading

- **The CLI refuses what it used to guess.** A `seiva.toml` with an unknown `kind` or
  `layer`, an impossible `port` or broken TOML now stops every command with exit status
  64. `seiva lint` and `cargo seiva lint` outside a project now fail instead of passing,
  and both report a module that `seiva.toml` does not register (`unregistered-module`).
- **`seiva db reset` asks for more.** A database on another machine needs
  `--confirm-target <host/database>`, and every spelling of production is refused.
- **`seiva service remove` keeps uncommitted work.** A service you changed must be
  committed first, or removed with `--allow-dirty`. A script that removes one needs the flag.
- **A facade whose name ends in `ch`, `sh`, `x` or `z` is served at a new address.** The
  plural takes `es`: `Search` answers at `/v1/searches`, not `/v1/searchs`. Clients of
  such a facade must change; every other address stays.
- **`seiva_realtime::Authenticated` gains `expires_at`.** Build it with
  `Authenticated::new(..)`, and add `.until(time)` so a live connection ends when its
  session does. Code that wrote the struct out in full must add the field.
- **`RagError::Embedding` carries the `LlmError`, not its text.** A refusal by the AI
  gateway (a budget spent, a secret in the question) keeps its own status.
- **A generated `Delonixfile` must be fixed by hand in existing projects.** Change
  `FROM rust:1-slim AS builder` to `FROM rust:1-slim-bookworm AS builder`; see Fixed.
- **The request timeout is configurable.** `SEIVA_REQUEST_TIMEOUT_SECS`, or
  `HttpSecurity::request_timeout`, replaces the fixed 30 seconds, which cut off uploads
  over slow links. Code that builds `HttpSecurity` without `..Default::default()` adds
  the field.
- **`seiva_http::Ctx` is no longer an axum extractor; take `RequestCtx` instead.**
  `Ctx` moved to the transport-neutral `seiva-contract`, and the orphan rule only
  lets `seiva-http` give a foreign type a `FromRequestParts` through a newtype. A
  hand-written handler that took `ctx: Ctx` now takes `RequestCtx(ctx): RequestCtx`
  (`RequestCtx` also derefs to `Ctx`). Code generated by `#[seiva::controller]`
  needs no change, and every path to the types still resolves: `seiva_http::Ctx`,
  `seiva_identity::Principal` and `seiva_http::IdempotencyKey` are re-exports of
  the same types. This is a breaking change to `seiva-http`.
- **`JobQueue` gains `renew(job, lease) -> bool`.** A queue of your own must extend the
  lease of a job that still holds its claim, and answer `false` when it does not. This is
  a breaking change to `seiva-jobs`.
- **`seiva lint` now refuses a transport crate in a `facade`** (`seiva-http`,
  `seiva-grpc`, `seiva-server`, `seiva-mcp-server`, `axum`, `hyper`, `tonic`,
  `tower`). A facade that named `seiva-http` only for `Ctx`, `Problem` or `Validate`
  switches that dependency to `seiva-contract`.
- **`RefreshTokenStore::mark_rotated` is replaced by `rotate(id, &successor) -> bool`.**
  A store of your own must spend the token and insert its successor in one atomic
  step, and answer `false` when the token was already spent or revoked. This is a
  breaking change to `seiva-ports`.
- **`seiva::worker` is now behind the `worker` feature of `seiva`** (on by
  default). A crate that declares `seiva` with `default-features = false` and uses
  `seiva::worker` — every project generated as `--kind worker` or `--kind event`
  does — adds `features = ["worker"]`; new projects are generated with it. Without
  the feature, `seiva` no longer links `seiva-worker` and with it tokio. This is a
  breaking change to `seiva`.
- **A guarded route called with no credential answers `401`, not `403`.** The
  OpenAPI document already said so. The response carries `WWW-Authenticate` and the
  new type `urn:seiva:authentication-required`; an authenticated caller without the
  permission still gets `403`. Applies to `permission_guard`, `require_permission`,
  the `Authorize` bus behavior and the SCIM routes. A test or client that expected
  `403` from an anonymous call must change (ADR 0006, amended 2026-12-22).
- **A service with `SEIVA_TLS_*` set that nothing reads refuses to boot.** It used to
  serve plain HTTP without a word. Serve with `serve_router_mtls_with_drain`, or
  unset the variables if a proxy terminates TLS. `ServeError::Tls` now exists
  without the `mtls` feature.
- **`seiva proto` prints only a single facade.** With several, pass `--out <DIR>` or
  `--facade <NAME>`; without either it exits 64.

### Added

- **`seiva module new <name> --persist` keeps the module's records in PostgreSQL.** It
  writes the migration, the sqlx repository and the wiring, with the outbox and its relay
  (ADR 0060). `seiva service add` gives such a module's service its own database.
- **`seiva module new <name> --field price:u64` generates your fields.** They take the
  place of the sample `title` in the DTOs, the domain, the event, the tests, the seed data
  and the project schema. `note:string:optional` is a field that may be absent.
- **`seiva token` calls a guarded route on the first day (ADR 0059).** A new project
  answered `401` to everything until it had an identity provider. A server run by `seiva
  start` now accepts `curl -H "Authorization: Bearer $(seiva token)" ...`; no other server
  does, and a configured provider takes its place.
- **A time limit for request headers.** `SEIVA_HTTP_HEADER_TIMEOUT_SECS` (default 75)
  closes a connection that does not finish its request head, or stays idle. Keep it above
  the idle timeout of your load balancer.
- **The notification inbox in Postgres (ADR 0042).** `SqlxNotificationStore` and
  `SqlxNotificationPreferences` in `seiva-data-sqlx`, behind the `notifications` feature.
  The inbox can now also be read page by page (`InboxQuery::before`), one notice at a
  time (`NotificationStore::get`), and marked as read at once (`mark_all_read`).
- **`JwtAuthenticator::authenticate_until`** returns when the token expires, for what
  outlives a request.
- **`SqlxOutboxRelay` in `seiva-data-sqlx` delivers the events of `seiva_outbox`.**
  Several replicas can run it, an effect a subscriber writes through the ambient
  transaction happens exactly once, and an event out of attempts is kept with its error
  and can be replayed. Run `outbox_migrations()` again: it adds the columns the relay
  needs.
- **A job may take longer than its lease (ADR 0034).** `job_pass` renews the lease while
  the handler runs and stops a handler whose job another worker took. A short lease now
  only decides how soon the jobs of a worker that died are taken up again.
- **A module can be one crate: `seiva module new <m> --shape lite` (ADR 0058).**
  The same five layers, as Rust modules of one crate (`src/facade.rs` …
  `src/interface.rs`), generated from the same layer templates. `seiva lint` reads
  each layer's source and holds it to the unchanged layer rule — the compiler no
  longer does, so run `seiva lint` in CI — and reports any source outside the five
  layers (`lite-unlayered-source`). `seiva service add` splits a lite module like a
  layered one, `seiva generate operation` edits its three layer files, and
  `--data dorm` paves the typed DORM adapter behind the lite crate's own `dorm`
  feature. `seiva module reshape <m> --to layered|lite` converts a module
  between the two shapes, with every crate that depends on it. It refuses what it
  cannot carry over, and uncommitted changes in the files it touches. Reference: `examples/bookmarks`. The five-crate shape stays
  the default.
- **`seiva-storage`: S3, and reading part of an object (ADR 0032).** `S3ObjectStore`
  (feature `s3`) works with AWS S3 and with services that speak its API, streaming an
  upload in parts so it never sits whole in memory. `ObjectStore::get_range` reads a
  byte range, and `serve_object` (feature `http`) answers a `Range` request with `206`
  or `416`, which is what a browser needs to seek in a video.
- **`seiva-grpc`: facade errors map to gRPC by their typed variant.** With the
  `tonic` feature, `status::status_from_error` takes any `E: Into<Problem>` — the
  same `From<E> for Problem` the HTTP transport uses — and `status_from_problem` /
  `code_from_problem` pick the `Code` from the problem's HTTP status through one
  fixed table (`401` → `Unauthenticated`, `403` → `PermissionDenied`, `404` →
  `NotFound`, `409` → `AlreadyExists`, `429` → `ResourceExhausted`, …). No message
  is inspected, so a variant renders the same over HTTP and gRPC. The problem's
  `type` URI travels in the `seiva-problem-type` metadata entry. The keyword-based
  `facade_error_code` / `status_from_facade_error` remain, as the fallback for an
  untyped `String` error.
- **Durable login sessions (ADR 0035).** `SqlxRefreshTokenStore` in `seiva-data-sqlx`
  keeps refresh tokens in Postgres, and `AccessTokenIssuer` in `seiva-identity` signs
  the access token that goes with each one and publishes its JWKS.

### Changed

- **A module's facade pulls no async runtime.** With `worker` off (the workspace
  and scaffold declare `seiva` with `default-features = false`), the `examples/`
  facades' dependency tree reaches neither tokio nor axum/hyper.
- **A facade can name the request context without a transport.** `Ctx`,
  `Principal` and `IdempotencyKey` (with `IDEMPOTENCY_HEADER` and `MAX_KEY_LEN`)
  now live in `seiva-contract`, the core crate that already held `Problem` and
  `Validate`, so a facade taking `&Ctx` no longer pulls axum and hyper into its
  dependency tree. The `examples/` facades depend on `seiva-contract` alone
  (ADR 0003, amended 2026-12-22).

### Fixed

- **`ensure_role` could leave a connection unable to `SET ROLE` to the role it had just
  been granted.** When several connections made the first call at once and the login
  owned the database, one of them could go on answering `permission denied to set role`
  for as long as it lived, with the grant already written. The call now runs in one
  transaction behind an advisory lock. Two databases of one server that make their first
  call at the same instant are still not covered: the lock belongs to the database.
- **Stopping `seiva start` stops the server.** A SIGTERM ended only the CLI, and the server
  kept running and holding its port. `seiva task` and `seiva db studio` are fixed too.
- **A generated module sends its ids as strings (ADR 0018).** `RecordDto.id` was a `u128`,
  a JSON number that a browser rounds above 2^53. Modules you already have do not change:
  use `WireId` in the DTO and `.into()` where it is built.
- **`seiva ... | head` no longer panics.** A reader that leaves early is ignored, and the
  exit status is the command's own.
- **A typo in `seiva.toml` no longer changes the project's data layer.** `layer = "sqlxx"`
  was read as `dorm`, and the next `seiva module new` wrote that back to the file.
- **A module or operation name that cannot compile is refused.** `result`, `self`, `type`
  or a lite module called `tokio` generated a project that did not build, and `seiva lint`
  passed it.
- **A generator that fails changes nothing.** A missing anchor used to leave half a module
  behind, which the next run refused as already existing.
- **Commands work from any directory of the project,** and every valid spelling of
  `[project] name` is read, a trailing comment included.
- **A database password is never printed or put in a tool's arguments.** `-v` showed it, and
  `seiva db pull` on SeaORM showed it without `-v`.
- **A project name in `seiva.toml` can no longer lead a write out of the project.**
- **The image of a new project starts.** The generated `Delonixfile` compiled on Debian 13
  and ran on Debian 12, so the container ended at once with ``GLIBC_2.39' not found``.
  Both stages are now Debian 12.
- **Half a request no longer holds a connection for ever.** The request timeout starts when
  the headers are complete, so a client that never completed them was never cut off.
- **Static files and streamed answers no longer wait 40 ms.** `seiva-server` now sets
  `TCP_NODELAY`. Measured in a container with 50 connections: a small page went from
  1,226 to 13,630 requests a second.
- **A live connection ends when its session expires (ADR 0031).** A WebSocket closes with
  code 1008 and an SSE stream ends; until now both outlived the token they opened with.
- **The Redis bridge subscribes again after losing Redis (ADR 0031).** `RedisBridge::run`
  used to return, and that replica stopped receiving messages without a word.
- **A job that fails says so (ADR 0034).** `job_pass` logs a warning for each retry and an
  error when it gives up, with the kind, the attempt and the reason, never the payload.
- **Smaller models cite their sources (ADR 0048).** The instruction showed `[n]`, which
  some models copied as it was, so good answers were reported as unsupported.
- **`seiva-data-sqlx`: events were written to the outbox and nothing delivered them.** The
  only relay read DORM's table, so on sqlx, the default data layer, no subscriber ever
  ran. See `SqlxOutboxRelay` above. `seiva-data-seaorm` still has no relay.
- **`seiva-storage`: a local multipart upload started after a restart could inherit the
  parts of an unfinished one.** Upload ids were a per-process counter; they are now
  random, and an id the store did not mint is refused.
- **`seiva db` works on a SeaORM project.** After `seiva db init`, `status`,
  `migrate`, `rollback` and `reset` all failed: the `migration/` crate was neither a
  workspace member nor excluded, and its database driver was commented out. `init`
  now wires both, and the other commands repair a project set up before this.
- **`seiva-identity`: one refresh token presented twice at the same moment could yield
  two sessions, without the theft being detected.** Spending a token is now atomic, and
  the request that loses the race ends the session, as any reuse does.
- **`seiva proto` produces valid `.proto` files for a project with several modules.**
  It printed every facade's document in one stream, which `protoc` refuses
  («Multiple package definitions»). `--out` writes one file per facade.
- **The permission-claim setting works as documented.** The documentation named
  `SEIVA_OIDC_PERMISSIONS_CLAIM` and the code read `SEIVA_OIDC_PERMISSION_CLAIM`, so
  the setting was ignored. The documentation now has the right name, and the old
  spelling is accepted; setting both to different values fails the boot.
- **`seiva-grpc`: an authorization failure is no longer reported as `NotFound`.**
  `status::facade_error_code` checked the `missing`/`not found` keywords before
  `permission`, so a facade error such as "missing permission notes.create" became
  `Code::NotFound` instead of `Code::PermissionDenied`. Authorization keywords are now
  classified first.

## [0.4.0] - 2026-12-15

### Upgrading

- **This release raises the minor because of the `seiva-identity` change below, not
  because the framework grew.** Pre-1.0 a break moves `0.3 → 0.4`
  ([publishing](docs/publishing.md)): shipped as `0.3.1`, cargo would have upgraded
  every downstream `seiva-identity = "0.3"` automatically into an API that needs a
  different `jsonwebtoken`. Everything else here is a fix; a project that does not
  build a `JwkSet` itself can move to `0.4` without touching a line.

- **`seiva-identity` now builds on `jsonwebtoken` 10.4, not 9.** The API this crate
  uses is unchanged, but `JwtAuthenticator::new(jwks, …)` takes a
  `jsonwebtoken::jwk::JwkSet`, so a caller that parses its JWKS with `jsonwebtoken`
  9 and passes the result no longer compiles: move that dependency to
  `jsonwebtoken = "10.4"` as well. `JwtAuthenticator::from_jwks_json` takes a
  string and is unaffected. `cargo-semver-checks` does not report this — the type's
  path is the same and only its origin moved — so it is recorded here instead.
  Note that from 10.x the crypto backend is a required feature choice; Seiva picks
  `aws_lc_rs` (see Security).

### Fixed

- **A route-prefix collision now fails the boot with the names of the facades that
  collide, instead of panicking inside axum.** Two facades whose names pluralise to
  the same `(version, resource)` — `Account` and `Accounts` both give `accounts` —
  made the composition root's `Router::merge` panic with axum's own "Overlapping
  method route" message, which names neither module nor cause. The guard that
  existed for this lived in `serve_router_with_drain`, which only ever receives the
  already-built router, so it could never run first. New
  `seiva::contract::route_collision_report` (and `seiva_http::route_collision_report`
  over the link-time inventory) renders the collision as one actionable message, and
  the generated composition root calls it **before** the merges. Generated projects
  get the guard from `seiva project new`; an existing project adds the four lines
  above its first `modules.merge(`.
- **`seiva upgrade` left behind a `[patch.crates-io]` pointing at a framework
  checkout that is no longer there**, so every project upgraded away from a local
  checkout reported `done.` and then failed to build.
- **`seiva routes`, `seiva openapi` and `seiva proto` hung for ever in three of the
  four project kinds.** Only an `api` composition root answers `SEIVA_EMIT`; in a
  `worker`, `gateway` or `event` project the commands built the binary, ran it, and
  waited on a work loop that never returns (killed at 120 s). They now refuse,
  saying the kind emits no contract and why.
- **`seiva module new` accepted a name whose route prefix was already taken, and
  silently overwrote an existing module.** `account` and `accounts` both mount on
  `/v1/accounts`: the scaffold wrote five crates, `seiva check` passed all four
  steps, and the app then panicked at boot. Re-running `seiva module new <existing>`
  overwrote that module's crates without a word. Both are refused before any write.
- **`seiva start` spent a whole build to discover the address was taken.** It
  announced `serving on http://127.0.0.1:8080`, compiled the project, and only then
  failed to bind. It now measures the address first and names what holds it.
- **`seiva db` let the adapter's own tool speak for Seiva.** `db init`, `status`,
  `migrate` and `rollback` answered `error: --database-url or DATABASE_URL must be
  set` — a flag `seiva db init` itself rejects — while a generated project names
  `DATABASE_URL` in no file at all; with the URL set, `db status` answered `error:
  while resolving migrations: error canonicalizing path migrations`, meaning only
  that no migration had been authored. Both now say what to set, to what, and that
  a scaffolded module needs no database at all. `seiva db dev`, which needs none, is
  untouched.
- **A refusal advised a command this CLI refuses.** In a `worker`, `gateway` or
  `event` project, `seiva module split <name>` (and `seiva generate service <name>`)
  said «Create it with `seiva module new <name>`», which ADR 0024 turns down there.
- **`seiva expand` handed a virtual workspace to `cargo expand`.** A Seiva project's
  root `Cargo.toml` carries no package, so the bare command could only ever answer
  cargo's `is a virtual manifest` error. It now names what to expand: the module's
  facade, its interface, or the composition root.
- **`seiva start` printed an address for project kinds that serve no HTTP.** A
  `worker` or `event` project announced `http://127.0.0.1:8080` and nothing ever
  listened there; it now says so and explains that `--port` has no effect.
- **`seiva module new` scaffolded five crates in a project kind that hosts no
  modules before failing (ADR 0024).** It refuses up front, naming the kind and the
  command that does apply.
- **`seiva doctor` and `seiva --version` claimed a linked DORM gateway that was not
  linked.**

### Security

- **`seiva-identity`: the JWT library is pinned at or above the release that fixed a
  potential authorization bypass.** `jsonwebtoken` 9.3.1 carries
  [GHSA-h395-gr6q-cpjc](https://github.com/advisories/GHSA-h395-gr6q-cpjc) — a type
  confusion that can bypass authorization — fixed in 10.3.0, and the crate that
  validates every Bearer depended on it. `cargo deny` does not see the advisory:
  RustSec has no entry, and it surfaced through the GitHub advisory database once
  private vulnerability reporting and Dependabot were enabled on the repository.
  The dependency moves to 10.4 with the **`aws_lc_rs`** backend — from 10.x the
  crate no longer bundles `ring` and the backend is a required choice; without one
  it compiles and panics at the first verification. `rust_crypto`, the pure-Rust
  alternative, pulls `rsa 0.9.10` with RUSTSEC-2023-0071 (Marvin: key recovery
  through a timing side-channel) and RUSTSEC-2026-0387, against exactly the RSA
  path the allowlist uses; AWS-LC adds nothing new to the locked graph. A unit test
  now fails if the requirement drops below 10.3 or names no backend.

## [0.3.0] - 2026-12-14

### Upgrading

- **The project schema describes the project's databases for every data layer (ADR
  0055).** Run `seiva upgrade --dry-run`, then `seiva upgrade`. It writes
  `schema/<project>.schema` when an `api` project lacks it (sqlx projects never had
  one), with a `namespace` for each module in `[modules.*]` and a `datasource <m>` for
  each split module (`mode = "service"`). An old `datasource db` with no `url` is made
  explicit: `url = env("DELONIX_ORM_DSN")` on DORM, which is what it meant, and
  `url = env("DATABASE_URL")` on any other layer. The environment variables are now:
  `DATABASE_URL` for the monolith's database in a new project, whatever the layer;
  `<MODULE>_DATABASE_URL` (`ORDERS_DATABASE_URL`) for a split module's own database,
  which `seiva module split` writes into the schema and the service's `compose.yaml`;
  and `DELONIX_ORM_DSN`, which DORM still reads. `seiva db` exports the variable the
  schema's `datasource db` names as `DELONIX_ORM_DSN` for the DORM tools it runs, so a
  DORM project can move to `DATABASE_URL` by editing that `url`. A split service of a
  non-DORM project no longer gets `DELONIX_ORM_DSN`. Services split before this release
  keep their `compose.yaml`; set `<MODULE>_DATABASE_URL` wherever you run them from the
  project root.

- **New projects default to sqlx; DORM is experimental.** `seiva project new` writes
  `[data] layer = "sqlx"` unless you pass `--data seaorm | dorm | external`. Nothing
  changes for an existing project: a `seiva.toml` that names its layer keeps it, and one
  without the key still reads as DORM. To move a project, edit `[data] layer`. The
  generated code is the same for every layer; only `seiva db` and `seiva module new`
  read the key (ADR 0030, amended).
- **`seiva_webhooks::delivery::DeliveryLedger::record` takes the claim's token:**
  `record(&id, update)` becomes `record(&id, claim, update)`, where `claim` is the
  `ClaimToken` that `claim_due` returned in the new field `Delivery::claim` (ADR 0050).
  A custom `DeliveryLedger` must bump a per-row token on every claim and write only
  if the row is still `InFlight` under the token it is given, returning the new
  `LedgerError::Fenced` otherwise. A `Delivery` built with a struct literal needs `claim`
  (`ClaimToken::UNCLAIMED` for a row never claimed), and an exhaustive `match` on
  `LedgerError` needs the `Fenced` arm. `TickReport` gains `fenced`, which affects
  struct literals only. Callers of `DeliveryEngine::tick` change nothing.
- **`seiva-data-dorm`: run `delivery_migrations()` again before deploying.** It now
  ends with `ALTER TABLE seiva_webhook_deliveries ADD COLUMN IF NOT EXISTS claim_token
  BIGINT NOT NULL DEFAULT 0`, which the fenced ledger reads and writes (`apps/seiva-jobs`
  applies it at start-up). Rows that already exist start at token 0. Workers from before this release do not fence their writes, so
  replace them all.
- **The MSRV is 1.88, not 1.75.** This corrects the declaration rather than raising the
  requirement: 1.75 was never tested, and the dependencies locked in this repository
  already needed 1.88 (`time` 0.3 via `jsonwebtoken`, `icu_*` via `url`/`idna`).
  `rust-version`, the README badge and CONTRIBUTING now say 1.88, and
  a new `msrv` CI job runs `cargo check --workspace --locked` on the version the root
  `Cargo.toml` declares. Above it: the `aws` feature of `seiva-kms` and the crate's tests
  (AWS SDK, 1.94.1), and `seiva-data-sqlx` / `seiva-rag-pgvector` (sqlx, 1.94), which now
  declare `rust-version = "1.94"`.

### Added

- **`seiva generate operation <module> <name>`** adds one facade method and carries it
  through the three layers that see it.
  - It adds a validated request DTO and a response DTO, with the method guarded by
    `#[requires("<module>.<name>")]` and served as `POST /v1/<resource>/<name>`.
  - In the application the method is a stub that answers, with a unit test.
  - In the interface it adds the controller's delegation.
  - The edits are located by brace matching that skips comments and literals.
  - A test applies the generator to the files `module new` writes, so a template
    change cannot silently break it.
- **Global `-q` and `-v`, and `seiva version --json`.**
  - `-q` silences seiva's progress notes; errors and the command's output still print.
  - `-v` echoes every external command before it runs, as `+ cargo run …`.
  - `version --json` gives the build identity as fields: version, commit, build date,
    rustc, MSRV, linked features and the framework version new projects pin.
- **`seiva client generate [--out <path>] [--service <module>]`** writes a typed
  TypeScript client from the project's OpenAPI document.
  - It is one dependency-free file over `fetch`, with a type per named schema and a
    request and response type per operation.
  - A `Client` class has one method per operation, and its doc comment names the
    required permission.
  - A non-2xx answer throws an `ApiError` carrying the RFC 9457 problem.
  - 64- and 128-bit integers are typed `number`, and a comment warns that they are
    exact only up to 2^53.
  - `--out -` prints the client to standard output.
- **`seiva task [name] [-- args]`** runs the project's own commands from `[tasks]` in
  `seiva.toml` (through `sh -c`, from the project root), or lists them. Arguments
  after `--` are appended quoted, the task's exit code is seiva's, and an unknown task
  exits 64. New projects ship `check-all` and `openapi`.
- **The project schema, independent of the ORM (ADR 0055).** `seiva project new` names
  the monolith's database in `schema/<project>.schema`
  (`datasource db { url = env("DATABASE_URL") }`) for every data layer. `seiva module
  split <m>` adds `datasource <m>` (read from `<M>_DATABASE_URL`) and `--dry-run` lists
  that edit; `seiva module merge <m>` removes it. The service's `compose.yaml`, message
  and README follow the project's layer, and only a DORM project is told about the
  `dorm` feature. `seiva module new`, `module split` and the `seiva db` commands write
  a missing schema instead of failing. `seiva upgrade` repairs an old one. New pure
  functions in `seiva::scaffold`: `repair_project_schema`, `add_service_datasource`,
  `remove_service_datasource`, `schema_datasource_env`, `dorm_dsn_bridge`,
  `service_files_for_layer`, `service_data_note`, `module_database_env`,
  `registered_modules`, `module_is_split`, `project_kind`, and the constants
  `PROJECT_DATABASE_ENV` and `DORM_DSN_ENV`.

- **Passkeys (ADR 0037, now Accepted, amended).** New crate `seiva-auth-webauthn`
  over `webauthn-rs` 0.6: the registration and authentication ceremonies behind two
  ports, `ChallengeStore` (one-time ceremony state with a TTL) and `CredentialStore`,
  with in-memory doubles behind the `testing` feature. User verification is required,
  a counter that does not advance is refused as `PasskeyError::PossibleClone`, and a
  ceremony finishes once, before its TTL, for the subject it began for. Twelve tests
  drive both ceremonies against a simulated P-256 authenticator. The crate is outside
  the workspace (`webauthn-rs` asks Rust 1.89 and is MPL-2.0, allowed in `deny.toml`
  for the five WebAuthn crates only) and is checked by the new `auth-webauthn` CI job.
- **Outbox workers safe at N replicas (ADR 0028, now Accepted, amended).**
  `seiva-outbox-relay` gains `exclusive_pass`: a pass holds its consumer's cursor row
  (`FOR UPDATE SKIP LOCKED`) for its length, so a second replica of the same
  `(consumer, topic)` skips its pass instead of reading the same batch. `forward`,
  `run_relay_worker` and `drain` run every pass through it, and the new
  `drain_in_process_exclusive` and `run_in_process_dispatch_worker_exclusive` do the
  same for the in-process path over `DormOutboxReader`. No migration and no lease: a
  replica that dies mid-pass loses its connection and PostgreSQL frees the row. CI now
  runs the relay's live tests against the `dorm-e2e` database.
- **Observability (ADR 0027, now Accepted).** `seiva-http`'s new `trace-context`
  feature opens one `http.request` span per request, continues an inbound W3C
  `traceparent`/`tracestate` and echoes the context on the response; `seiva-server`'s
  `tracing-otlp` turns it on. The HTTP stack counts the refusals of its controls in
  `seiva_http_requests_rejected_total` (exact status `403`, `429`, `503`, `504`), and
  `run_worker` publishes `seiva_worker_passes_total`, `seiva_worker_processed_total`
  and `seiva_worker_errors_total` by worker name. The default build opens no span and
  its allocation budget is unchanged (16).
- **A tamper-evident, hash-chained audit log (ADR 0043, accepted).** `seiva-ports`
  gains the chained entry (`ChainedAuditEntry`), its canonical bytes
  (`audit_canonical`, format `seiva.audit.v1`), the `AuditChain` verifier and the
  read port `AuditChainLog`, with `verify_chain` reporting the first entry that does
  not follow (`missing`, `relinked` or `edited`); SHA-256 is passed in, so the crate
  keeps its single dependency. `seiva-data-sqlx` gains `chained_audit_migrations()`
  (a new table, `seiva_audit_chain`, next to `seiva_audit`), `SqlxChainedAuditSink`
  and `SqlxAuditChain`. The database keeps the chain in a trigger, under a lock per
  tenant, and refuses `UPDATE`, `DELETE` and `TRUNCATE` to every role. Opt in by
  running the migrations and wiring the chained sink; the best-effort `seiva_audit`
  is unchanged. Needs PostgreSQL 14 or later. Proved live: the SQL and Rust hashes
  agree, a change made with the triggers off is found at the entry it touched, and
  eight concurrent writers leave one chain.
- **RFC 9457 extension members on `Problem`.** `Problem::with_extension(name, value)`
  adds a member beside the standard ones (§3.2), `extension(name)` reads it back, and
  `PROBLEM_MEMBERS` lists the names an extension may not take: `with_extension`
  ignores them, and a debug build panics. `to_json` writes the extensions after the
  standard members, so a problem without them renders byte for byte as before. The
  field `extensions` is new on a `#[non_exhaustive]` struct, so no caller breaks.
- **Native PostgreSQL row-level security in `seiva-data-sqlx` (ADR 0044).** The new,
  opt-in `rls` module adds a second line of tenant isolation under the `Scope`
  predicate, so a query that forgets its `WHERE tenant_id` returns no row instead of
  another tenant's. `RlsUnitOfWork` binds the scope to a transaction-local setting
  and, when configured, to a `NOSUPERUSER NOBYPASSRLS` role (a scope kind it does
  not know fails closed); `tenant_policy_sql` writes `ENABLE` + `FORCE` and the
  `USING`/`WITH CHECK` policy; `unprotected_tables` and `verify_tables` report a
  tenant table left without one; `bypass` is the one audited way across tenants
  (a reason and an `AuditSink`, recorded before the transaction opens);
  `refuse_rls_bypassing_login` and `ensure_role` are the start-up checks. Proved
  against PostgreSQL 17 as an owner and as a superuser (`tests/live_rls.rs`).
- **`seiva upgrade [--dry-run]`** brings a project from an older seiva to this one's
  conventions without changing what it does: `[data] layer = "dorm"` made explicit
  where the key was missing (what it meant), `[server] port = 8080` added, a port for
  every service split before ports existed (its `module.toml`, `compose.yaml` and
  `Delonixfile` move to it), and the framework crates' version requirements set to
  this CLI's. It is idempotent.
- **CLI conventions (clig.dev).** A global `-C <dir>` runs any command as if started
  there. `seiva --help` ends with the exit statuses every command keeps to (0, 1, 2,
  64, 65), also tabled in `docs/reference/cli.md`, and its workflow now reads
  `seiva new` → `g module` → `db` → `start` → `check` → `g service`. Colour honours
  `NO_COLOR`.
- **`seiva check`** runs every gate a pull request should pass, in one report:
  `cargo fmt --check`, `cargo clippy -D warnings`, the architecture lint, the OpenAPI
  drift check (when the project commits an `openapi.json`) and `cargo test`. Every step
  runs even after one fails; `--no-test` skips the tests, `--fix` formats first.
- **`seiva new`, `seiva generate` (`seiva g`) and `--dry-run`.** `seiva new <name>` is
  `seiva project new <name>`; `seiva g module|service|migration` reach the same
  generators as `module new`, `module split` and `db dev`. `--dry-run` on the project,
  module and service generators lists the files they would create and edit and writes
  nothing.
- **`seiva routes`** lists every route a project serves, with the permission it requires
  (`public` for a `#[public]` method), then the framework's own routes. `--json` prints
  the rows for scripts, and `--service <module>` lists a split service. It reads the
  OpenAPI document the binary emits, as `seiva openapi` does.
- **A default port for `seiva start`, and one port per split service.** New projects
  carry `[server] port = 8080` in `seiva.toml`; `seiva start` (now also `seiva run`)
  binds it on 127.0.0.1, `--port` overrides it, and an exported `SEIVA_HTTP_ADDR` or
  `PORT` is left alone. `seiva module split` gives each service the first free port
  above the monolith's (8081, 8082, …), writes it to the module's `module.toml` and
  uses it in the service's `Delonixfile` and `compose.yaml`, which mapped every service
  to 8080 before. `seiva start --service <module>` runs a split service on that port,
  and `seiva module merge` frees it. A project or module from before keeps working:
  a missing `[server] port` means 8080, and `--service` on a module split without a
  port asks for one.
- **`seiva db` works for every data layer, with three new verbs.** `init` and `dev`
  ran DORM whatever the project's layer; they now run `sqlx database create` /
  `sqlx migrate add -r`, or `sea-orm-cli migrate init` / `migrate generate`. New:
  `seiva db status`, `seiva db rollback [--to V]` and `seiva db reset --yes`, mapped to
  each layer's own tool (table in `docs/reference/cli.md`). `reset` does nothing without
  `--yes` and always refuses under `APP_ENV=production`. `seiva project new --data`
  picks the layer at creation.
- **`seiva_contract::Problem::conflict`**, a `409 Conflict` constructor next to
  `not_found`, `forbidden` and `unprocessable_entity`, for a request that clashes with
  the current state (a unique name already taken).
- **A benchmark against real Rust frameworks.** `benchmarks/rust-frameworks/` runs a
  scaffolded Seiva service next to bare axum, actix-web, Poem, Rocket and Loco.rs on one
  contract: pinned CPUs, equal worker threads, five rounds with a rotating order, median
  and spread, a fixed-rate latency pass, memory, and clean-build cost. Results in
  `docs/benchmarks.md`: about 60% of bare axum's throughput, at Rocket's level and above
  Loco, p99 about 0.4 ms at equal load. A CI job (`bench-seiva-app`) keeps the Seiva app
  building against the framework.

### Changed

- **`seiva-outbox-relay`: a pass is one transaction.** `forward`, `drain` and the
  relay worker now run each pass inside the transaction that holds the consumer's
  cursor row, so the cursor advances (and, in `drain`, the handlers' writes) commit
  when the pass ends rather than one by one, and a pass holds one connection for its
  length. A pass that finds another replica on the same `(consumer, topic)` returns
  `0`.
- **`seiva doctor` checks what a project needs.** It printed the CLI's version and the
  data layer the *binary* links, which read as the project's ("DORM" in a sqlx
  project). It now reports the toolchain against the MSRV, rustfmt and clippy, the
  CLI the project's data layer needs (missing = exit 1), the optional tools, the
  project (layer, port, modules, split services and their ports) and which server
  variables are set, never their values. `--json` prints the checks for CI.
- **The framework stack costs 16 heap allocations per request over bare axum, down
  from 61.** The always-on layers (metrics, request id, security headers) are now
  hand-written tower layers (`MetricsLayer`, `RequestIdLayer`, `SecurityHeadersLayer`,
  exported) instead of `from_fn`, and they are mounted with the timeout and body limit
  in a single `Router::layer` call. In process, the stack went from 3.2–3.8 µs to
  2.0 µs per request (`benchmarks/hot-path`, new `stack` group). Responses, headers,
  metrics series and layer order are unchanged, and the `request_id`,
  `security_headers` and `track_metrics` functions remain. A new test,
  `alloc_budget`, fails CI if the count rises.
- **The scaffold's event publisher logs at `debug`, and the event payload is typed.**
  `LoggingEventPublisher` wrote one `info` line per created record; the benchmark
  measured it at 10% of the create route's throughput. The generated `create` use case
  serialises a `RecordCreated` struct instead of building a `serde_json::json!` value
  (the application crate gains `serde` with `derive`). Existing projects keep their
  generated code; copy the two changes to get the same effect.
- **`seiva expand` works.** It ran no code and answered "not implemented yet"; it now
  runs `cargo expand` with the arguments given (`seiva expand -p notes-facade`) and
  names `cargo install cargo-expand` when that is missing.
- **A SemVer gate on every pull request.** `.github/workflows/semver.yml` runs
  `cargo semver-checks` against the PR's base: an addition passes, a breaking change
  to a published crate fails unless the PR carries the `semver-breaking` label, and
  then the migration goes under "Upgrading". The release that ships a break bumps the
  minor version. Measured on 2026-12-08 against 0.2.6: 32 of 33 published crates have
  no break; `seiva-webhooks` has the claim-token break listed above, so **the next
  release is 0.3.0**.
- **The DORM CI jobs need no secret any more.** DORM is public
  ([ngolacloud/dorm](https://github.com/ngolacloud/dorm), Apache-2.0), so
  `dorm-gateway`, `rag-worker` and `dorm-e2e` no longer check for a `DORM_TOKEN`
  secret nor rewrite git URLs with it: they always run, and the pinned DORM git
  revision is fetched anonymously. The README, the architecture guide, the
  quickstart and the code comments no longer describe DORM as private.

### Removed

- **The FastAPI/Django benchmark and `benchmarks/notesbench`.** The scaffold asked for
  `seiva = "0.1"`, a version that never existed, so it no longer built; the comparison
  that matters for a Rust framework is `benchmarks/rust-frameworks/` (under Added).

### Fixed

- **A project generated by an installed CLI compiles.** `seiva project new` always
  appended a `[patch.crates-io]` pointing at the checkout the binary was built from.
  For a CLI installed with `cargo install seiva-cli`, that path is derived from
  `CARGO_MANIFEST_DIR` inside the cargo registry — `<CARGO_HOME>/registry/src`, which
  exists but holds no `crates/seiva` — so the generated manifest asked for
  `seiva = { path = ".../registry/src/crates/seiva" }` and the first `cargo build` of
  every new project failed with «patch location ... does not contain packages matching
  `seiva`», before compiling a line. The patch is now written only when there is a real
  checkout to point at (`SEIVA_FRAMEWORK_DIR`, or a directory that carries
  `crates/seiva/Cargo.toml`); an installed CLI writes none and the generated project
  resolves the framework from crates.io. Nothing changes for framework development
  (`cargo run -p seiva-cli` still patches to the working tree). No CI gate could see
  this, because every job builds the working tree, where the patch is valid: the new
  `adoption-canary` workflow installs the published CLI with no checkout at all,
  scaffolds a project, refuses a patch in its manifest and builds it.

- **`seiva module new` no longer fails on a project without `schema/`** (dxmentor,
  dxexclusive and delonix-360 have none). **`data/dorm.schema` carries one
  datasource**, `db`: DORM's parser keeps only the last one, so a split module's
  datasource would have replaced the monolith's (ADR 0055).

- **A freshly generated project failed its own gates.** `cargo fmt --check` refused the
  generated code (import order and line breaks depend on the names), and `seiva lint`
  refused the literal `Scope::Global` the scaffold wrote in every module's create use
  case (ADR 0029). The generators now run `rustfmt` on what they write and edit, and the
  scaffold marks its single-tenant `Scope::Global` with the reviewed
  `seiva:allow-global` comment and says how to scope by tenant. A test runs the lint
  over freshly generated modules. Existing projects: run `cargo fmt`, and mark or
  replace the `Scope::Global` the lint names.
- **Generated modules no longer send infrastructure errors to the client.** The
  scaffold's facade error was a `RecordError(String)` that always rendered `422`, and
  the generated application filled it with `err.to_string()`, so a repository or
  transaction failure reached the client as a `422` carrying its internal message
  (OWASP API8). `RecordError` is now an enum: `Invalid(String)` for a broken domain
  rule (`422`) and `Internal` for anything else (`500`, generic detail). The
  generated application maps errors by type and logs the cause with `tracing`.
  Modules generated before this release keep the old shape until you edit them: map
  errors by type the same way.
- **`examples/accounts` answers with the right status.** `UserError` was a
  `String` wrapper rendered as `422` for every failure, an unknown user and a
  username already taken included, and it carried internal error text to the client.
  It is now an enum, `Invalid` (`422`), `NotFound` (`404`), `UsernameTaken` (`409`),
  `NoTenant` (`403`) and `Internal` (`500`, generic detail), and the typed
  `AccountsApi` returns it instead of a `String`.
- **`seiva-webhooks`: a slow ledger write can no longer overwrite a row another replica
  has claimed since.** A tick writes each outcome, and releases the rows it did not
  send, after its POSTs. Those writes had no owner check. If one took longer than the
  last quarter of the lease, another replica claimed the row, and the late write then
  overwrote it. A late release put a row the other replica was sending back to
  `Pending`, so a third claim sent the webhook again. A late retry turned a row the other
  replica had delivered back into a due retry. Every claim now gives the row a new
  `ClaimToken`, and a write lands only while the row is still in flight under that token.
  Otherwise the ledger refuses it (`LedgerError::Fenced`) and leaves the row as it is.
  The engine logs a refused write at `warn` and counts it in `TickReport::fenced`, never
  as the outcome it would have recorded. A write that arrives after the lease lapsed
  still lands if no other claim took the row. The in-memory ledger and the DORM ledger
  (`claim_token` column, a conditional `UPDATE`) both implement the fence.

## [0.2.6] - 2026-12-04

A reliability release. Every framework crate moves to 0.2.6. The fixes come from the same
review as 0.2.5 (the findings that lose events, drop webhooks, mis-charge an AI budget or
refuse traffic during a rollout); each has a regression test that fails without it.
Projects with `"0.2"` requirements pick it up with `cargo update`. A few shapes change, all
listed under **Upgrading**; none of the known projects built on Seiva uses them.

### Upgrading

- **Rollouts:** `serve_router` keeps its zero-drain behaviour. A composition root that
  calls it (every project generated before 0.2.6) must switch to
  `serve_router_with_drain(.., config.shutdown_drain, ..)` (or
  `serve_router_mtls_with_drain`) to get the drain period (RT-4).
- `ServerConfig` gains the public field `shutdown_drain`, so a `ServerConfig` built with a
  struct literal needs it; `ServerConfig::from_process_env()` sets it.
- `seiva_webhooks::delivery::DeliveryConfig::retry` is now a `RetrySchedule`; a
  `RetryPolicy` converts with `.into()`. `HttpResponse` (webhooks) gains `retry_after` and
  `TickReport` gains `released`, which affects struct literals only.
- `seiva-ai-gateway`: on a stream, every guardrail now holds the answer back until it
  passes (the default of the new `Guardrail::stream_check()`), so a custom guardrail,
  input-only ones included, delays the first token unless it opts into
  `StreamCheck::Prefix`. A blocked or failed stream now ends with `LlmError::Status` (the
  error `complete()` returns) instead of `LlmError::Decode`.
- `seiva-messaging`: publishing over AMQP to a routing key no queue is bound to is now an
  error instead of a silent success; declare the queues the outbox relay feeds as
  durable. `NatsPublisher::connect` is unchanged (and now documented as at-most-once);
  use `connect_jetstream` for at-least-once.

### Fixed

- **Server: a drain period on shutdown, so rollouts no longer refuse connections (RT-4).**
  On `SIGTERM`/Ctrl-C, `/health/ready` used to turn `503` at the same instant the
  listener closed; Kubernetes removes endpoints asynchronously, so requests still routed
  to the pod were refused or reset during every rollout. Now readiness turns `503` first
  (liveness stays `200`), the service keeps serving for `SEIVA_SHUTDOWN_DRAIN_SECS` (new
  `ServerConfig::shutdown_drain`; default 5 s in staging and production, 0 in
  development, `0` disables it), and only then stops accepting and drains in-flight
  requests. `serve`/`Server::serve` and newly generated composition roots apply it through
  the new `serve_router_with_drain` (and `serve_router_mtls_with_drain`). The Helm chart
  gains `shutdownDrainSeconds: 5` and refuses to render unless it is below
  `terminationGracePeriodSeconds`.
- **`seiva-ai-gateway`: output guardrails now guard `Gateway::stream`, not only
  `complete`** (AI-1). By default a guardrail holds the streamed answer back until the
  whole answer passes (`StreamCheck::WholeAnswer`), so existing guardrails keep their
  meaning. A guardrail that can judge part of an answer opts into `StreamCheck::Prefix`
  and judges the text received so far before any new text is released; `SizeLimit` does.
  A blocked stream ends before the refused text leaves, with the same error `complete`
  returns (`GatewayError::into_llm_error`). In `Prefix` mode, tool-call fragments still
  stream as they arrive and are judged only in the whole answer.
- **`seiva-ai-gateway`: a chat or embedding call that fails or times out after it went out
  is charged its budget hold instead of 0** (AI-2), so provoking errors no longer bypasses
  a budget.
- **`seiva-ai-gateway`: an answer without usage, or with only part of it, is charged the
  hold for the missing part instead of 0** (AI-3). `CallReport::charged` and the audit's
  `charged` detail record what was counted.
- **`seiva-ai-gateway`: a call the caller abandons is settled and audited (outcome
  `cancelled`) exactly once** (AI-7): a dropped stream, or a `complete`/`embed` whose
  client goes away, even while an input guardrail is still running. It is charged nothing
  if it had not gone out yet, and the hold if it had, instead of holding its reservation
  until the window ends. Settlement runs as its own tokio task so the drop cannot cut it
  short.
- **`seiva-messaging`: the AMQP publisher counts only a broker `ack` of a routed message
  as delivered** (DATA-5). The confirm was awaited but its value ignored, so a `nack`
  counted as success, and messages were not `mandatory`, so one no queue received was
  dropped and still acked; the outbox relay then advanced past an event the broker never
  took. A `nack`, a returned (unroutable) message or a channel without confirms is now an
  error, so the relay retries and then dead-letters. Messages are published `mandatory`
  and persistent (`delivery_mode = 2`).
- **`seiva-messaging`: at-least-once over NATS is real, through JetStream (opt-in)**
  (DATA-6). `NatsPublisher::connect` publishes on core NATS, which stores nothing, yet it
  was documented as the at-least-once outbox path; the docs now say what it does. The new
  `NatsPublisher::connect_jetstream` returns only after the stream's `PubAck` (a stream
  covering the topic must exist). `NatsDelivery` and `NatsPublisher::delivery()` report
  which guarantee a publisher gives.
- **`seiva-outbox-relay`: a malformed outbox row no longer stalls the in-process drain**
  (DATA-7). `DormOutboxReader::read_batch` failed the whole read on a row that was not a
  CloudEvent, so every pass failed on the same row forever. That row is now moved to
  `dorm_outbox_dead` with its decode error (the table `dorm_outbox::relay` dead-letters
  into), logged, and the cursor moves past it; a bad row behind undispatched events ends
  the batch first, so no event is skipped.
- **`seiva-webhooks`: failed deliveries are retried for hours, not milliseconds**
  (HTTP-3). The engine retried on `RetryPolicy::default()` (5 attempts, 50 ms base), so a
  receiver answering `503` for two seconds during a deploy had every pending webhook
  dead-lettered after ~1.5 s. The new `RetrySchedule` defaults to the Standard Webhooks
  schedule (immediately, then 5 s, 5 min, 30 min, 2 h, 5 h, 10 h, 10 h: eight attempts over
  ~27 h, ±20 % jitter) and drives the row's `next_attempt_at`. `5xx` and `429` now count
  against the endpoint's circuit breaker, and a `Retry-After` on `429`/`503`
  (`HttpResponse::with_retry_after`, read by the `seiva-jobs` sender) postpones the next
  attempt, capped at the schedule's longest delay.
- **`seiva-webhooks`: deliveries are signed when sent and never sent past their lease**
  (HTTP-4, DATA-8). A tick signed every row with the time it claimed the batch and sent
  the batch serially, so a slow endpoint let other tenants' signatures go stale and let a
  second replica reclaim, and POST again, rows whose 30 s lease ran out mid-batch. Each
  row is now signed at send time; a POST starts only if it can finish within three
  quarters of the lease, and the rows left over are released untouched for the next tick
  (`TickReport::released`). `post_timeout` is capped at 3/8 of the lease, and different
  endpoints are sent concurrently, so a slow receiver delays only its own rows.

### Changed

- **`seiva-grpc`, `seiva-sql-ambient-tx` and `seiva-data-sqlx` are publishable.** They
  were `publish = false`, so a project using the sqlx adapter or generating its proto
  had to pin every seiva crate by git tag: mixing crates.io with a git `seiva-data-sqlx`
  does not compile, because the git crate brings its own `seiva-ports`. The manifests
  gain package metadata and a `version` on every internal `path` dependency;
  `seiva-data-sqlx` stays outside the workspace (ADR 0030) and is published with
  `--manifest-path`. See `docs/publishing.md`.
- `pin-project-lite` was yanked up to 0.2.18; every lockfile moves to 0.2.19, so the
  `cargo deny` advisories gate passes again. `sha2` 0.11.2 was yanked too; the
  `seiva-rag-pgvector` lockfile moves to 0.11.3.

## [0.2.5] - 2026-12-01

A security release, which also carries 0.2.4 to crates.io (0.2.4 was not published on its
own). Every framework crate moves to 0.2.5 (the same 32 as 0.2.4). The fixes
come from a review of 0.2.4 and of the projects built on it; each has a regression test
that fails without it. The public API only grows (`auth_from_config`, `Hub::tenant_scoped`,
`Hub::publish_to`, `Hub::scoped_topic`); some inputs that were accepted are now refused,
listed under **Security**. Projects with `"0.2"` requirements pick it up with
`cargo update`; a project generated by this `seiva` needs `seiva-server` 0.2.5.

### Security

- **`seiva-kms`: a ring entry wrapped by another KEK is refused** (KMS-1). The keeper only
  checked the current entry, so a previous entry naming another key reached that key's
  `unwrap`. The Vault, AWS and GCP wrappers also refuse to unwrap for a KEK other than the
  configured one.
- **`seiva-kms`: the Vault address and the AWS endpoint must be `https`** (KMS-3); plain
  `http` only to `localhost` or a loopback IP, and no userinfo in the URL.
- **`seiva-identity`: a JWT without `iss`, `aud` or `sub` is rejected** (HTTP-6). An absent
  claim used to skip its check.
- **`seiva-storage`: a tenant id cannot leave its prefix** (DATA-1). A tenant named `..`,
  `.`, empty, or containing `/`, `\` or a control byte is refused, so one tenant can no
  longer read another's objects.
- **`seiva-webhooks`: the egress guard parses URLs as reqwest does** (HTTP-1, DATA-4). The
  host is read with the WHATWG parser (`url`), so `https://2130706433/`,
  `https://0x7f.0.0.1/`, `https://127.1/` and `https://127.0.0.1\@example.com/` are blocked
  as the loopback addresses they are. The `seiva-jobs` sender no longer follows redirects,
  which walked around the guard.
- **`seiva-auth`: concurrent guesses cannot outrun the login lockout** (HTTP-2). An attempt
  is reserved before the password is compared; 40 concurrent guesses against a limit of 3
  used to compare 40 passwords, now 3.
- **Generated `main`s honour the security and OIDC config** (RT-2). The api, gateway and
  split-service `main`s used `HttpSecurity::default()` and `AuthConfig::none()`, ignoring
  `SEIVA_CORS_ALLOWED_ORIGINS`, the rate limit, `SEIVA_EXPOSE_DOCS` and `SEIVA_OIDC_*`: with
  OIDC configured, nobody was authenticated. They now use `config.security` and the new
  `seiva_server::auth_from_config`; a missing or malformed JWKS file fails the boot.
  Existing projects: replace those two lines the same way.
- **`seiva-realtime`: tenant-scoped topics, opt-in** (DATA-2). Topics are shared across
  tenants, so a connection that names another tenant's topic receives its frames.
  `Hub::tenant_scoped` files each topic under the subscribing connection's tenant, whatever
  name it asks for; `Hub::publish_to` publishes to one tenant and the bridge carries the
  tenant to the other pods. The existing constructors keep shared topics: with them, check
  the topics a caller asks for before subscribing it. Tenant scoping becomes the default in
  0.3.

### Fixed

- **`seiva-server` exits when serving fails at startup** (RT-1). A bind error (port in use)
  or a bad JWKS file left the process running with no listener until SIGTERM, because the
  workers waited only for the signal; it now exits with status 1 at once.
- **`seiva-resilience`: a cancelled half-open probe gives its slot back** (RT-3). A probe
  dropped mid-flight (an outer timeout, `select!`, a client that went away) kept its slot,
  and with the probe budget spent the breaker rejected every call forever.

## [0.2.4] - 2026-12-01

Tagged `v0.2.4` but not published on crates.io on its own: these changes reach crates.io
with 0.2.5. Every framework crate at 0.2.4 (the same 32 as 0.2.3; no crate is new on
crates.io). Additions only: the public types that grew (`GatewayError`,
`LlmError`, `Embeddings`) were already `#[non_exhaustive]`, `Route` has private fields, and
the new `Guardrail::check_embedding_input` has a default. Projects with `"0.2"`
requirements pick it up with `cargo update`. The new `aws` feature of `seiva-kms` needs the
AWS SDK's MSRV, newer than the workspace's 1.75; the other features do not.

### Added

- **Cloud KMSs for `seiva-kms`** (ADR 0049, V2): three opt-in adapters behind the same
  `KeyWrapper` port, ported from dxstorage. `GcpKms` (feature `gcp`): Cloud KMS
  encrypt/decrypt with associated data; token file, service-account key or the metadata
  server. `AzureKms` (feature `azure`): Key Vault / Managed HSM wrap/unwrap with the newest
  key version; token file, workload identity (`AzureAuth::workload_identity_from_env`),
  client secret or managed identity. `AwsKms` (feature `aws`): `GenerateDataKey`/`Decrypt`
  over the official SDK and its credential chain (rustls + ring), bound to an encryption
  context; `AwsKms::from_client` for a caller-built client, and `seiva_kms::aws_sdk_kms` /
  `aws_config` re-exported. Wrapped forms are dxstorage's, so its rings open as they are with
  its associated data or context. A new primary/key version re-wraps the ring at the next
  load (GCP, Azure); `rewrap` leaves an entry wrapped by another key alone, and the Azure
  token is sent only to the configured key URL. Endpoints must be `https` (plain `http`
  only on loopback, or for the metadata server/IMDS), redirects are not followed, and a 401
  on a cached token gets one new token and one retry. Tested against in-process fakes of
  each API (the AWS one through the real SDK); the `kms-vault` CI job now runs
  `--all-features`. The `aws` feature inherits the AWS SDK's MSRV.

- **Embeddings through the gateway and RAG on Postgres** (ADR 0048, phase G7). Routes
  have a kind (`seiva_llm::RouteKind`: chat by default, embedding, or both only when
  declared); `RouterBuilder::embedder` registers an embedding provider and
  `Router::embed` serves an embedding route with the same residency rule, retry and
  fallback — the router is itself an `Embedder` whose model is the route.
  `seiva-ai-gateway` adds `Gateway::embed` and `Gateway::embedder(caller)` (an `Embedder`
  for `seiva-rag`): Identify → Authorize (permission, route kind, residency) → Budget →
  Mask → Guard (in) → model → Settle → Audit, failing closed. Masking follows the chat
  rule, so vectors are of the masked text; the budget settles the provider's input tokens;
  the `llm.embed` audit record has counts, upstream and dimension, never content.
  `Guardrail::check_embedding_input` (defaulting to `check_input`). The server serves
  `POST /v1/embeddings` (OpenAI shape, float or base64), and `GET /v1/models` lists each
  route's `capabilities`. `apps/ai-gateway` reads `kind` on a route and registers the
  OpenAI-compatible providers as embedders. The new, excluded `seiva-rag-pgvector` crate
  implements `VectorIndex` on Postgres + pgvector with sqlx: the access filter in the SQL
  `WHERE` before `ORDER BY embedding <=> $q LIMIT k` (iterative HNSW/IVFFlat scans so a
  selective filter still fills `k`), transactional `replace_document`, provenance columns,
  dimension checks, `migrate` (extension, table, HNSW or IVFFlat index), and the same
  cosine scores as `InMemoryIndex`; its own CI job runs against `pgvector/pgvector:pg16`.

- **The DORM RAG worker through the gateway, and searchable through `seiva-rag`** (ADR
  0048, phase G8). The excluded `seiva-rag-worker` crate adds `LlmEmbedder` — DORM's
  `Embedder` over one route of a `seiva-llm` embedder (`Gateway::embedder(caller)`
  in-process, or the OpenAI-compatible embedder pointed at the gateway), so a
  `#[derive(Rag)]` model is indexed with masked, budgeted, audited embeddings. The route
  is the embedder id DORM records per chunk (another route re-embeds; each route finds
  its own chunks); counts, dimensions, finiteness and an optional pinned upstream are
  checked before DORM sees the vectors; `seiva-llm` errors map to DORM's `Config`
  (unfixable by retry) or `Db`. `DormRagIndex` implements `seiva_rag::VectorIndex` over a
  model's shadow table through DORM's `db` layer: the reader's tenant (fail-closed),
  soft delete and a permission (none, per model, or a row field) are DORM's own
  pre-filter compiled through `dorm_core::scope`, read from the model's rows (DORM's
  shadow copies go stale on metadata-only changes), inside the `WHERE` before the
  nearest-neighbour `ORDER BY … LIMIT k` with iterative HNSW scans; provenance is
  `dorm://<Model>/<pk>` with a fixed or per-row writer; scores are `seiva_rag::cosine`.
  `replace_document` is refused — DORM's outbox worker owns the writes. A new token-gated
  CI job (`rag-worker`) runs the live tests against `pgvector/pgvector:pg16`.

### Changed

- The excluded DORM-coupled crates pin one DORM revision, `eb7fcfb` (was `f43d873`):
  `seiva-rag-worker` (`dorm-rag`, `dorm-core`, `dorm-derive`, `dorm-migrations`) and
  `seiva-mcp` (`dorm-mcp`). It carries the fix for dorm#50 — DORM's own semantic search
  now compiles its primary-key pre-filter through the scope seam, so it has the ambient
  tenant and soft delete — and DORM's dependency bumps (`dorm-core` 0.6.1). `DormRagIndex`
  is unchanged: it still compiles its own pre-filter and reads access from the model's
  rows, because DORM's shadow copies go stale on metadata-only changes.
- The supply-chain gate records a dated exception for RUSTSEC-2026-0620
  (`curve25519-dalek` 4.1.3, AVX-512 backend only), reached only through the optional
  `nats` backend of `seiva-messaging` (`async-nats` → `nkeys` → `ed25519-dalek` 2). In 4.x
  that backend is selected only on a nightly compiler and Seiva builds on stable; the fix,
  5.1.0, is not reachable from `ed25519-dalek` 2. A project building the `nats` feature on
  nightly is the one case the exception does not cover.
- `seiva-kms`'s crates.io description names the cloud KMSs.
- `seiva_llm::Embeddings` carries the `upstream` that answered (stamped by the router).
  `seiva_ai_gateway::GatewayError` gains `WrongRouteKind` and `http_status()`;
  `seiva_llm::LlmError` gains `WrongRouteKind`.

## [0.2.3] - 2026-11-28

Published on crates.io — every framework crate at 0.2.3. New crates on crates.io
for the first time: `seiva-kms` (envelope encryption), `seiva-agent` and
`seiva-rag`. Projects with `"0.2"` requirements pick it up with `cargo update`.

### Added

- **Envelope encryption** (ADR 0049): the new `seiva-kms` crate, extracted from
  dxstorage. A `KeyWrapper` port for the guardian of the key-encryption key, with two
  adapters: `LocalKek` (feature `local`, on by default; one base64 key per line, the first
  wraps) and `VaultTransit` (feature `vault`; token, token file, AppRole or Kubernetes
  auth, an extra CA, `wait_ready`). A pure `KeyRing` seals `sv1:<id>:<base64>` with
  XChaCha20-Poly1305 bound to `Aad` (`org|purpose|record`) and opens dxstorage's `kms1:`
  only through `open_kms1`. Also `RingStore` (compare-and-swap) and `Reseal` ports,
  `MemoryRingStore`, and `RingKeeper` (load/boot with a deadline, re-wrap after a KEK
  rotation, rotate, retire). The new `kms-vault` CI job runs the live tests against a
  real Vault.

- **Retrieval with permissions** (ADR 0048, phase G6): the new `seiva-rag` crate — a
  `VectorIndex` port whose only search takes an `AccessFilter` built from the caller's
  principal (tenant and permissions, applied in the query, so `k` counts visible chunks),
  an `Ingestor` that refuses a document without a source and a writer and keeps both on
  every chunk, a `Retriever`, and `answer`, which asks through the gateway with the chunks
  numbered and labelled as untrusted and checks the reply's `[n]` citations (`uncited`,
  `unknown_markers`). `InMemoryIndex` ships; `SearchTool` (feature `agent`) is a
  `search_documents` tool for `seiva-agent`.

- **Agent harness** (ADR 0048, phase G5): the new `seiva-agent` crate — a bounded loop
  (steps, tokens, wall time, per-tool timeout, `Cancel`) whose every model call goes
  through the AI gateway; tools from functions (`FnTool`), module facades in-process
  (`facades::tools`, the person's `#[requires]` checked) and allowlisted MCP servers
  (`mcp::tools`: JSON or SSE responses, sessions, each tool's description and schema
  pinned by hash — a new or changed tool is withheld until approved); writes only through
  an `Approver` (`DenyWrites` by default); `Hook`s before and after each call; `Memory`
  kept per principal. `seiva-mcp-server`'s `ToolSet` gains `invoke` for in-process calls.

### Changed

- `seiva_llm::HttpResponse` carries the response headers (`headers`, `header(..)`,
  `with_header(..)`) and is `#[non_exhaustive]`: build it with `new`/`from_bytes`. The
  reqwest transport fills them in. A custom `HttpTransport` written against 0.2.2 that
  built `HttpResponse { status, body }` by struct literal must switch to the constructors.

## [0.2.2] - 2026-11-27

Published on crates.io — every framework crate at 0.2.2, including the CLI and
the umbrella crate `seiva` (the successor of `delonix-seiva`) for the first time.
Install the CLI with `cargo install seiva-cli`; generated projects resolve their
`"0.2"` requirements from crates.io.
`seiva-mcp-server` 0.2.2 is published from the follow-up commit that shortens one
of its crates.io keywords (`model-context-protocol` is over the 20-character
limit) — metadata only, the same code as the `v0.2.2` tag.

### Added

- CLI: dynamic shell completion — `seiva completion <bash|zsh|fish|elvish|powershell>`
  prints a script that calls back into `seiva` on every TAB, completing commands,
  flags and values: `--kind`, `--data`, `--backend`, the known extensions, and
  the current project's modules (`module split` offers the modules not yet split,
  `module merge` the split ones).
- CLI: `seiva --version` (and the new `seiva version`) is a build card — commit
  and distance from the last release tag, build date, rustc, the linked data
  layer and demo commands, the framework version new projects are scaffolded on,
  how a project is shaped, and a get-started list. `-V` / `version --short` keep
  the one-line `seiva <version>` for scripts.
- **Language models** (ADR 0048, phase G1): the new `seiva-llm` crate — a
  provider-neutral model port (`ChatProvider`, `ChatModel`, `Embedder`; messages,
  tool use, streaming, normalised usage), routes with data residency that are
  checked when the router is built (an `in_country` route cannot reach an
  `abroad` upstream; a route needs `.requires(..)` or `.public()`), retry,
  per-attempt timeouts and fallback, a `CredentialSource` whose `Secret` never
  prints, and the Anthropic and OpenAI-compatible codecs (OpenAI, Azure, vLLM,
  Ollama, Gemini's compatible endpoint). The codecs talk through an
  `HttpTransport` port and link no HTTP client; the reqwest/rustls transport is
  the new `seiva-llm-reqwest` crate (excluded from the workspace, own CI job).
  `seiva-testing` gains `llm::ScriptedModel` and `llm::HashEmbedder` behind the
  `llm` feature.
- **AI gateway** (ADR 0048, phase G2): the new `seiva-ai-gateway` crate runs every model
  call through the same stages, in a fixed order, each failing closed — identity, the
  route's permission and residency per area, the tools offered checked against the
  caller's permissions, a token budget per principal, tenant and area (a store outage
  stops the call), masking of personal data into typed placeholders (built-in detectors
  for the Angolan identity card and NIF, IBANs, payment cards, e-mail, phones), refusal of
  credentials, tool output labelled as untrusted, input and output guardrails (`JsonOutput`,
  `SizeLimit`, and built-in credential and tool-policy checks), unmasking by a reveal
  policy, and one audit record per call — refusals included — that never carries a value.
  `stream(..)` holds text back so a credential is caught before it is released.
- **AI gateway server** (ADR 0048, phase G3): `seiva-ai-gateway`'s `server` feature serves
  OpenAI-compatible `POST /v1/chat/completions`, Anthropic-compatible `POST /v1/messages`
  and `/v1/messages/count_tokens`, and `GET /v1/models` (the routes the caller may use),
  whole or streamed, authenticated by gateway keys stored only as SHA-256; errors in each
  client's own shape. The gateway gains `any_tool(permission)` for coding agents whose
  tools run on the client. The new `apps/ai-gateway` app is the runnable binary
  (`seiva-ai-gateway serve | check | hash-key`): one TOML file, `seiva-server` with health
  probes, a JSON-lines audit record, model calls over `seiva-llm-reqwest`.
- **Agent tools over MCP** (ADR 0048, phase G4): `#[tool(effect = "read" | "write")]` on a
  facade method opts it in as an agent tool (the effect and a description are required,
  and a write tool cannot be `#[public]` — compile errors otherwise); `Facade::TOOLS`
  lists them; `#[seiva::tools]` on the impl generates the dispatcher, like
  `#[seiva::controller]`. The new `seiva-mcp-server` crate serves them over MCP's
  Streamable HTTP: the caller is the person whose token is presented, each tool's
  `#[requires]` is enforced and the method runs with their `Ctx`; a write waits for that
  person's approval (`/mcp/approvals/{id}`) and runs once; every call is audited, a write
  before it runs; `Origin` is checked and a 401 points to the RFC 9728 metadata.

### Changed

- CLI help is grouped and semantic, the same mechanism as the `delonix` CLI:
  `seiva --help` lists Project / Development / Contract / Quality / Tooling
  sections and ends with the usual workflow; groups are sectioned too (`seiva db
  --help`: Setup / Migration / Data). One-line summaries on `-h`; `--help` adds
  EXAMPLES and SEE ALSO for every command, from one tested table.
- `seiva::scaffold` exposes `FRAMEWORK_VERSION` and the `EXTENSIONS` list.

### Fixed

- `seiva-http` (`mtls`): the listener advertised ALPN `h2` but `axum::serve` was
  built without HTTP/2, so a client that negotiated `h2` — reqwest does by
  default — completed the TLS handshake and was then dropped with no response.
  The `mtls` feature now turns on `axum/http2`; both advertised protocols are
  served, and a test drives a request over a negotiated `h2` connection. A
  service that worked around it by enabling axum's `http2` itself can drop that.

## [0.2.1] - 2026-11-26

Tagged and released on GitHub; the crates are not republished on crates.io. A
project that pins the framework by git tag moves from `tag = "v0.2.0"` to
`tag = "v0.2.1"`; the `"0.2"` version requirements are unchanged. Install the
CLI from the tag:
`cargo install --git https://github.com/ngolacloud/seiva --tag v0.2.1 seiva-cli`.

### Added

- **Mutual TLS** (ADR 0047), opt-in behind the `mtls` feature of `seiva-http`
  and `seiva-server`. `MtlsListener` terminates TLS 1.3 and verifies client
  certificates against the deployment's CA, with optional CRLs, a handshake
  timeout and a cap on pending handshakes. `AuthConfig::with_client_certificates`
  maps the verified certificate to a `Principal` through the existing `authn`
  middleware: it is checked first, and a certificate sent together with a header
  credential gets `401`. `serve_router_mtls` and `MtlsFiles` (`SEIVA_TLS_*`)
  wire it into the runtime. The default build is unchanged.

## [0.2.0] - 2026-11-26

Tagged and released on GitHub; the crates are not yet republished on crates.io
(the 0.1.0 library crates there are unchanged). Install the CLI from the tag:
`cargo install --git https://github.com/ngolacloud/seiva --tag v0.2.0 seiva-cli`.

### Breaking

- The umbrella crate is renamed **`delonix-seiva` → `seiva`**. Generated projects
  now depend on `seiva = "0.2"` (and the other framework crates on `"0.2"`).
- The worker runtime moved to the new **`seiva-worker`** crate and the
  architecture lint to the new **`cargo-seiva`** crate (`cargo seiva lint`).
- A module's repository port lives in its `domain` crate (classic DDD), re-exported
  by `application` (F4).
- Tenant scope is mandatory: `Scope` is required by construction on the unit of
  work, and `Ctx::scope` fails closed (SG1, ADR 0029).

### Added

- Pluggable data layer: sqlx and SeaORM reference adapters alongside the default
  DORM adapter, selected at the composition root, with a shared ambient-transaction
  seam (`seiva-sql-ambient-tx`) and a facade-neutrality fitness function
  (ADR 0030).
- Events: the `seiva-events` crate — `EventSubscriber`, `SubscriberRegistry`,
  inbox-deduplicated dispatch, an in-process driver and background worker with
  retry/back-off and dead-lettering, and a typed, versioned domain-event contract
  with a link-time catalogue (ADR 0021, ADR 0046). `apps/shop-api` routes
  `orders.placed` → `inventory.reserved` live.
- CQRS pipeline behaviours: `Validate`, `Transactional`, `Authorize`,
  `Idempotent`, with `orders.place` dispatched through the command bus (ADR 0020).
- Admin: the opt-in dxjs console at `/admin/dx` (re-vendored from dxjs 1.2.0: the
  transport port, structured `SeivaError`, `@dxjs/ui` v2), `GET /admin/audit` over
  a new `AuditLog` port, and fail-closed `ListQuery` allow-list validation.
- HTTP: per-route load control (timeout → 504, backpressure → 503), Swagger UI
  and ReDoc next to Scalar, app-level API-key config, opaque `X-API-Key`
  authenticator next to bearer JWT.
- New crates: `seiva-contract` (transport-free wire contract), `seiva-resilience`
  (retry policy, plus a Helm chart and runbooks), `seiva-observability` (opt-in
  Prometheus `/metrics`), `seiva-webhook-delivery` and the `seiva-jobs` delivery
  composition root (ADR 0034), `WireId` for wire ids as strings (ADR 0018).
- Auth: pluggable password hashers and a reference credential flow (ADR 0017).
- CLI/scaffold: `module split` / `merge` (monolith ↔ microservice), project kinds,
  seed/demo CSV, use cases with transaction + event, a `list` method across the
  vertical, and a typed DORM adapter on `--data dorm`.
- Examples: the `polls` module and Django-polls tutorial, the five-module `shop`
  with `apps/shop-api`, and a dxjs storefront.
- Docs: bilingual site (EN + pt_AO), ADRs 0016–0046, architecture diagrams.
- `keywords` and `categories` metadata on the core crates for crates.io
  discoverability.
- Community files: `CONTRIBUTING.md`, `CODE_OF_CONDUCT.md`, this changelog, and
  issue/PR templates.
- README install section (crates.io library crates + the git-installed CLI),
  badges, and a Rust-to-Rust comparison (axum/actix/Poem/Loco).

## [0.1.0] - 2026-11-05

Initial public release. The library crates are published on crates.io under a
dual MIT/Apache licence.

### Added

- Facade/controller/CQRS core: one `#[seiva::facade]` contract drives the HTTP
  controller, the gRPC proto, and the OpenAPI 3.1 document — no reflection.
- `seiva-server` runtime: facade-driven HTTP app, worker host, 12-factor config,
  graceful shutdown, `/health/live` + `/health/ready`.
- `seiva` CLI: project/module scaffolding, dev loop (`start --watch`),
  architecture fitness lint, `db init/dev/migrate/studio/pull`, `user create`.
- Security by default: verified JWT/OIDC + API-key auth, Argon2id password
  hashing, object-level authorization (`Scoped<T>`), secure headers, CORS,
  rate limiting (in-process + Redis).
- Observability: Prometheus `/metrics`, OpenTelemetry tracing, structured JSON
  logs (ADR 0027).
- Consistency primitives: transactional `UnitOfWork`, outbox relay, idempotency
  store, in-process event choreography.
- Two reference five-layer modules (`notes`, `accounts`) and a shop tutorial.

[Unreleased]: https://github.com/ngolacloud/seiva/compare/v0.8.0...HEAD
[0.8.0]: https://github.com/ngolacloud/seiva/compare/v0.7.0...v0.8.0
[0.7.0]: https://github.com/ngolacloud/seiva/compare/v0.6.0...v0.7.0
[0.6.0]: https://github.com/ngolacloud/seiva/compare/v0.5.1...v0.6.0
[0.5.1]: https://github.com/ngolacloud/seiva/compare/v0.5.0...v0.5.1
[0.5.0]: https://github.com/ngolacloud/seiva/compare/v0.4.0...v0.5.0
[0.4.0]: https://github.com/ngolacloud/seiva/compare/v0.3.0...v0.4.0
[0.3.0]: https://github.com/ngolacloud/seiva/compare/v0.2.6...v0.3.0
[0.2.6]: https://github.com/ngolacloud/seiva/compare/v0.2.5...v0.2.6
[0.2.5]: https://github.com/ngolacloud/seiva/compare/v0.2.4...v0.2.5
[0.2.4]: https://github.com/ngolacloud/seiva/compare/v0.2.3...v0.2.4
[0.2.3]: https://github.com/ngolacloud/seiva/compare/v0.2.2...v0.2.3
[0.2.2]: https://github.com/ngolacloud/seiva/compare/v0.2.1...v0.2.2
[0.2.1]: https://github.com/ngolacloud/seiva/compare/v0.2.0...v0.2.1
[0.2.0]: https://github.com/ngolacloud/seiva/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/ngolacloud/seiva/releases/tag/v0.1.0
