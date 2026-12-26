# ADR 0061 — Four published crates: `seiva` is the framework, its capabilities are features, and the crate split stops being public

- Status: Accepted (2026-12-23; built — see "Implementation status")
- Date: 2026-12-23
- Deciders: NgolaCloud
- Amends: ADR 0056 (D1's `seiva-orm*` family and D5's git adapter become modules and features, not published crates)
- Amended by: [ADR 0062](0062-one-persistence-contract.md) (2026-12-26; decision 4: the names and the folder of the unpublished crates)
- Follows: ADR 0003 (the layer rule), ADR 0056 (`seiva-core` and the no-I/O rule), ADR 0058 (the layer rule read from the source)

## Context

Seiva is one framework. On crates.io it looks like thirty-five products. Measured on
2026-12-23:

| what was measured | number |
| --- | --- |
| crates under `crates/` | 57 |
| of those, already on crates.io (`0.4.0`) | 35 |
| of those, publishable but never published | 16 |
| versions those crates move on | 1, all together |
| lines of `seiva` that are the CLI's scaffold | about 7 800 of 10 500 |

Splitting a library into published crates buys independent versions. Seiva does not use
that: every crate is released at the same number on the same day. What is left is the
cost. A newcomer has to learn which of thirty-five names to add, a release is an ordered
sequence of irreversible uploads, and every internal boundary is a public API that
SemVer then protects.

Other Rust frameworks answer this in a consistent way. The table counts the crates of the
same family reached from the main crate, optional ones included and CLIs left out, read
from the crates.io index on 2026-12-23:

| framework | crates in the family |
| --- | --- |
| poem, loco | 2 |
| axum, rocket | 3 |
| cot | 4 |
| sqlx | 7 |
| actix-web | 11 |
| salvo | 23 |
| dioxus | 33 |
| bevy | 69 |

The number varies; the entry point does not. Each of them asks the user to depend on
**one** crate and choose features. Seiva asks for `seiva`, `seiva-http`, `seiva-server`,
`seiva-openapi`, `seiva-ports`, `seiva-contract` and more in one generated project.

Two facts of the toolchain set the floor. A procedural macro must live in a crate of its
own. And `cargo publish` refuses a dependency that is not in the registry, so a published
crate cannot hide an unpublished one: a boundary that should not be public has to be a
module.

## Decision

**Seiva publishes four crates: `seiva`, `seiva-core`, `seiva-macros` and `seiva-cli`.
Every capability is a module of `seiva` behind a cargo feature. No other crate name is
published.**

1. **What each crate is.**

    | crate | holds | who names it |
    | --- | --- | --- |
    | `seiva` | the framework: transport, server, data, events, auth, mail, AI | the composition root, `interface`, `infrastructure` |
    | `seiva-core` | the ports, the wire contract, the facade and event descriptors, the git port, and the in-memory doubles behind `testing` | `facade`, `application`, and any other layer |
    | `seiva-macros` | the procedural macros | nobody: re-exported |
    | `seiva-cli` | the `seiva` binary, `cargo seiva lint`, the scaffold | the developer's machine |

    `seiva` re-exports `seiva-core`. `seiva-core` is ADR 0056's D2, with its no-I/O rule
    and its gate unchanged.

2. **Where the fifty-seven go.**

    | destination | crates |
    | --- | --- |
    | `seiva-core` (4) | `seiva-ports`, `seiva-contract`, `seiva-testing`, `seiva-git` |
    | `seiva-macros` (1) | itself |
    | `seiva-cli` (2) | itself, `cargo-seiva`; and the scaffold that lives in `seiva` today |
    | `seiva` (1 + 41) | itself, and the 41 grouped below |
    | not published (8) | see decision 4 |

    The LLM double of `seiva-testing` goes to `seiva`, beside the LLM port it implements.

3. **The features of `seiva`** are capabilities a reader recognises, not the old crate
    names. The groups below fix where the code goes; the final feature names are settled
    in the slice that moves each group.

    | group | crates that become modules |
    | --- | --- |
    | http and server (9) | `seiva-http`, `seiva-openapi`, `seiva-cqrs`, `seiva-server`, `seiva-config`, `seiva-worker`, `seiva-observability`, `seiva-client`, `seiva-resilience` |
    | data (4) | `seiva-data-sqlx`, `seiva-sql-ambient-tx`, `seiva-jobs-sqlx`, `seiva-rag-pgvector` |
    | events (7) | `seiva-events`, `seiva-messaging`, `seiva-webhooks`, `seiva-webhook-delivery`, `seiva-jobs`, `seiva-realtime`, `seiva-notifications` |
    | auth (7) | `seiva-identity`, `seiva-auth`, `seiva-auth-mfa`, `seiva-oauth`, `seiva-scim`, `seiva-kms`, `seiva-egress` |
    | mail (4) | `seiva-mail`, `seiva-mail-smtp`, `seiva-mail-dns`, `seiva-mail-templates` |
    | AI (6) | `seiva-llm`, `seiva-llm-reqwest`, `seiva-ai-gateway`, `seiva-agent`, `seiva-rag`, `seiva-mcp-server` |
    | other (4) | `seiva-grpc`, `seiva-storage`, `seiva-console-admin`, `seiva-ratelimit-redis` |

    The default features serve HTTP and nothing else. They link no database client, no
    outbound HTTP client and no broker. A project writes one line:

    ```toml
    seiva = { version = "0.6", features = ["sqlx", "auth", "mail"] }
    ```

4. **What stays in the repository and is not published.** `seiva-data-dorm`,
    `seiva-outbox-relay`, `seiva-mcp` and `seiva-rag-worker`, because they are the DORM
    boundary. `seiva-data-seaorm`, as today. `seiva-duckdb`, because one feature would put
    a C++ build of about 24 minutes into every `--all-features` run. `seiva-auth-webauthn`,
    because it needs Rust 1.89 and brings an MPL-2.0 dependency. `seiva-controller-test`
    becomes a test of `seiva`. Publishing any of them needs an amendment to this ADR.

5. **The layer rule keeps its meaning and changes its reading.** Today the lint judges
    crate names, so `seiva-http` in a `facade` is a violation. With one framework crate the
    name says nothing: `seiva::http` and `seiva::sqlx` are the same dependency. So:
    - `facade` and `application` depend on `seiva-core` and may not name `seiva`. The crate
      graph still enforces this in a layered module.
    - `domain` may name neither, as today.
    - `infrastructure` and `interface` depend on `seiva`, and the lint judges the **module
      path** in their source, with the scanner ADR 0058 built for the lite shape.

6. **No new name reaches crates.io from now on.** A new capability is a module and a
    feature. A gate fails when a crate outside the four is publishable, so a fifth name is
    a decision in a diff.

7. **The consolidated tree ships as `0.6.0`, and `0.5.0` does not go to crates.io.** `0.5.0`
    was tagged on GitHub on 2026-12-23 and, measured the same day, no crate of it was in the
    registry. Publishing it means 51 crates, 16 of them for the first time. Restricting it to
    the 35 existing names does not work: `seiva-webhooks` and `seiva-data-sqlx` pull
    `seiva-egress`, `seiva-jobs`, `seiva-mail` and `seiva-notifications` with them. The tag
    stays where it is, so the consolidation takes the next number. A fix that cannot wait goes
    to crates.io as a `0.4.x` patch.

8. **The published crates are retired, not removed.** `0.4.0` stays installable and is not
    yanked, because generated projects depend on it. After `0.6.0`, each retired crate gets
    one last patch whose description and README point to `seiva`. Deleting one is a separate,
    later choice; crates.io allows it only while a crate has one owner, few downloads and no
    dependent crate.

## Alternatives considered

- **Publish `seiva` alone.** The literal goal, and not possible: the macros need their own
  crate. The CLI could be a binary of `seiva`, but its dependencies would then be optional
  dependencies of every service.
- **Three crates, with the core inside `seiva`.** One name fewer. The price is the
  strongest guarantee the framework has: an `application` crate that lists `seiva` can reach
  axum and sqlx, and cargo unifies features across a workspace, so turning them off in one
  manifest does not turn them off in the build. axum keeps `axum-core` for a similar reason.
- **Keep the crates and add a facade over them,** as bevy and dioxus do. The user gets one
  line, at almost no cost in code. The registry keeps every name, the release keeps its
  ordered uploads and every internal boundary stays public. It suits a project whose parts
  are used on their own; nothing measured says Seiva's are.
- **Merge everything, exceptions included.** Uniform, and it makes DuckDB's build and
  WebAuthn's compiler version a cost of every contributor's `--all-features`.
- **Publish 0.5.0 to crates.io as tagged, and consolidate in 0.6.0.** The fixes reach users sooner.
  It adds 16 names to retire a release later, and asks users to migrate twice.

## Consequences

**Easier.** One dependency and one version to learn. A release is four uploads. Moving code
between two capabilities stops being a breaking change. Heavy clients are chosen by feature
instead of by finding the right crate.

**Harder.**

- **`0.5.0` exists on GitHub and not on crates.io.** A project generated by a CLI built from
  that tag asks for `"0.5"`, which only a `[patch.crates-io]` provides. The one that CLI writes
  names a path on the installer's machine; it has to name the git revision. Going back to
  `"0.4"` is not an option: a `--persist` module needs a feature `0.4.0` does not have.
- **Every user changes imports.** `seiva_http::Ctx` becomes a path under `seiva` or
  `seiva_core`. The CHANGELOG carries the full table of old and new names, and the paths the
  macros emit (`::seiva_http`, `::seiva_mcp_server`) change with it.
- **One guarantee moves from the compiler to the lint.** In `interface`, the crate graph no
  longer stops a use of the data layer. `seiva lint` has to, so the new rule is proved by a
  fixture that breaks it.
- **Features have to be tested apart.** `--all-features` proves the union and hides a module
  that forgot to declare one. A monolith hides it too, because cargo unifies features across
  modules, and it appears when `seiva service add` builds the module on its own. CI checks
  each feature alone, and builds each generated service with `-p`.
- **The minimum Rust version depends on the features.** The default stays at 1.88; sqlx asks
  for 1.94. The documentation of each feature says so.
- **A breaking change in one capability is a breaking change in `seiva`.** This is already
  true in practice, since all crates share a version.
- **Build times are not measured.** A larger crate rebuilds as a unit when the framework
  itself changes. The first merge (slice 3) measures it before the rest follow.

**ADR 0056.** Its D1 planned a published family of `seiva-orm*` crates. Under this ADR the
ORM is a module of `seiva` behind a feature, and its derive lives in `seiva-macros`. D5's git
library adapter serves the CLI, so it is a feature of `seiva-cli`. The rest of ADR 0056 stands.

**Order of work.** Each slice leaves `main` green and publishes nothing.

1. The gate of decision 6, with a list of today's names that may only shrink.
2. `seiva-core`; the scaffold and the lint move to `seiva-cli`.
3. http and server, with the build time measured before and after, and the lint of decision 5.
4. data, events, auth, mail, AI and the rest, one group for each pull request.
5. The scaffold, the examples, the documentation and the adoption canary; then `0.6.0`.

## Implementation status (2026-12-25)

**Built.** The figures in Context were measured on 2026-12-23, over the tree at
`7af1ce7`, the crates.io API and its index.

### Built

- **Slice 1, the gate of decision 6.** `crates/cargo-seiva/tests/published_names.rs` reads
  every package under `crates/`, `apps/` and `examples/`, the ones outside the workspace
  included, and fails when one outside the four and a list of 36 retiring names can be
  published. An entry whose crate is no longer publishable fails too, so the list shrinks
  and does not grow back.
- **Twelve of the sixteen names never published carry `publish = false`,** so cargo itself
  refuses them. The other four are `seiva-egress`, `seiva-jobs`, `seiva-mail` and
  `seiva-notifications`. Published crates depend on them, and ADR 0056's publication rule
  refuses that on a `publish = false` crate; they wait for slices 3 and 4.

- **Slice 2: `seiva-core`.** It holds `ports`, `wire`, `git`, `testing` and the
  descriptors `contract`, `schema`, `event` and `id`, which left `seiva`. `seiva-ports`,
  `seiva-contract`, `seiva-testing` and `seiva-git` are gone, which took the tree
  from 57 crates to 54. The LLM double is `seiva_llm::testing`. The reference facades and
  the generated ones depend on `seiva-core` and not on `seiva`.
- **Slice 2: the scaffold and the lint in `seiva-cli`.** `cargo-seiva` is gone and its
  binary is the second one of `seiva-cli`. `seiva` no longer holds the generators. The tree
  has 53 crates and the retiring list 32.

- **Slice 3: http and server.** Eight of the nine crates are modules of `seiva`, behind the
  features `http`, `server`, `http2`, `mtls`, `metrics`, `tracing-otlp`, `worker`,
  `resilience` and `client`. The default is `server`. `seiva-controller-test` is a test of
  `seiva`. The tree has 43 crates and the retiring list 23.
- **`seiva-cqrs` went to `seiva-core`, not to `seiva`** (2026-12-24, a correction to the
  table of decision 2). An `application` dispatches commands through it, and decision 5 says
  an `application` may not name `seiva`.
- **The lint of decision 5.** A `facade` that depends on `seiva` is refused. In `interface` and
  `infrastructure` the lint reads the source, and refuses an `interface` that names a data
  module. The list of data modules is `sqlx` and `orm`; a test fails when `seiva` gains a
  module nobody has classified. Until slice 4 the data layer is still separate crates, so
  this rule guards names that do not exist yet.
- **Slice 4, the auth group.** The seven crates are the modules `identity`, `auth`, `mfa`,
  `oauth`, `scim`, `kms` and `egress`, each behind a feature of that name. The remote key
  guardians are `kms-vault`, `kms-gcp`, `kms-azure` and `kms-aws`; the resolver and the client of
  the egress guard are `egress-resolve` and `egress-client`. `testing` turns on the doubles.
  The tree has 36 crates and the retiring list 19.
- **Password hashing became a port of `seiva-core`** (2026-12-24). The `application` of
  `examples/accounts` called `seiva-auth`, which decision 5 no longer allows. It takes a
  `PasswordHasher`, and its `interface` binds Argon2id.
- **Slice 4, the events group.** Six crates are the modules `events`, `messaging`, `jobs`,
  `webhooks` and `realtime`: `seiva-webhook-delivery` joined the engine it wires, in
  `webhooks::delivery`. The brokers are `messaging-nats`, `messaging-amqp` and
  `messaging-kafka`; the hub's endpoints and its bridge are `realtime-ws` and
  `realtime-redis`. The tree has 30 crates and the retiring list 13.
- **Slice 4, the mail group.** The four mail crates are `mail`, `mail::smtp`, `mail::dns` and
  `mail::templates`, behind the features `mail`, `mail-smtp`, `mail-dns` and
  `mail-templates`. `seiva-notifications` is the module `notifications`; its email channel
  comes with `mail`, and its live push with `realtime`. The tree has 25 crates and the
  retiring list 11.
- **The SMTP client and the DNS resolver are now in the root lockfile** (2026-12-25). They were
  crates outside the workspace to keep them out of it (ADR 0041). As features of `seiva` they
  are off by default and no default build compiles them, but `--all-features` does, and the
  lockfile carries `rsa` 0.9 with RUSTSEC-2023-0071. `deny.toml` accepts it for DKIM, as
  before, and says why.
- **Slice 4, the AI group.** Six crates are the modules `llm`, `ai_gateway`, `mcp_server`,
  `agent` and `rag`, behind the features `llm`, `ai-gateway`, `mcp-server`, `agent` and `rag`:
  `seiva-llm-reqwest` is `llm::client`, behind `llm-client`, and the gateway's endpoints are
  `ai-gateway-server`. The provider codecs have no dependency of their own, so `llm` brings
  them all. The tree has 19 crates and the retiring list 6.
- **Slice 4, the other four crates.** They are the modules `grpc`, `storage`, `console_admin`
  and `ratelimit`. The proto documents of `grpc` need no feature, and the gRPC `Status` is
  `grpc-tonic`. The rest are `storage`, `storage-http`, `storage-s3`, `console-admin` and
  `ratelimit-redis`. The tree has 15 crates and the retiring list 2.
- **An extension of Seiva is a feature** (2026-12-25, an amendment to ADR 0010). `seiva ext
  add console-admin` turns on the feature of `seiva` and inserts the mount; before, it added a
  crate. The console no longer ships a `seiva-extension.toml`, because it is no longer a
  crate that a tool could add. An extension by somebody else still ships one.
- **Slice 4, the data group.** `seiva-data-sqlx` is the module `sqlx`, behind the feature of
  that name. The queue is `sqlx::jobs`, with `jobs`; the vector index is `sqlx::pgvector`,
  with `rag`. `seiva-sql-ambient-tx` is `ambient_tx`, behind `ambient-tx`, because the SeaORM
  adapter uses it and must not link sqlx. The tree has 11 crates, the four and the seven of
  decision 4. The retiring list is empty and gone from the gate, which now also fails when
  one of the four cannot be published.
- **sqlx is now in the root lockfile** (2026-12-25), off by default like the SMTP client.
  `sqlx` needs Rust 1.94, and `cargo check --workspace` still passes on 1.88.
- **`infrastructure` names `seiva::sqlx`,** so the lint of decision 5 now guards a module that
  exists. `ambient_tx` joined its list of data modules.
- **Slice 5: `seiva upgrade` moves a project over** (2026-12-25). It replaces the old
  crates by features, in each section of each manifest, and moves the paths in the sources. The table is
  `scaffold::FORMER_CRATES`, and a test looks up every module and feature of it in the
  framework. What it cannot place, it leaves and lists. The proof is a project of the 0.5.1
  CLI kept in the tests, which must build, lint and pass its tests after the upgrade.
- **The adoption canary asks for the two names** (2026-12-25). It adds a module of each shape
  and a service, and fails if a manifest names a crate of the framework other than `seiva` and
  `seiva-core`. It starts with the first CLI from 0.6 on crates.io.
- **Decision 7: `0.6.0` is on crates.io** (2026-12-25), the four crates and nothing else. The
  adoption canary installed it, and its new step ran for the first time:
  [run 51810024241](https://github.com/ngolacloud/seiva/actions/runs/51810024241).
- **Decision 8: the 32 retired crates have their last patch** (2026-12-25), `0.4.1`, from the
  branch `0.4.x` ([#264](https://github.com/ngolacloud/seiva/pull/264)). The code is the code of `0.4.0`: the description and the README
  now name the module each one became, and how to move a project. A project of the `0.4.0` CLI
  builds on them, and still builds after `seiva upgrade` takes it to `0.6.0`.
- **CI checks each feature alone,** and builds a generated module and its service with `-p`.
- **Build time, before and after,** on `apps/shop-api`, 18 cores, debug, median of three cold
  builds and of five edits, the two trees alternated on 2026-12-24:

    | build | before | after |
    | --- | --- | --- |
    | cold | 17.2 s | 15.4 s |
    | after an edit in the HTTP code | 1.20 s | 1.47 s |
    | after an edit in the worker loop | 1.36 s | 1.33 s |
    | after an edit in an application's module | 1.11 s | 1.07 s |

    Cold builds varied by up to 4 s, so that difference is noise. The cost is a quarter of a
    second when the framework's own HTTP code changes, and nothing when a project's does.
