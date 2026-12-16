# ADR 0056 — Seiva is a cloud-native platform framework: the ORM becomes native (`seiva-orm`), the crate boundary is redrawn, and git is a first-class component

- Status: Accepted (2026-12-16; nothing built — see "Implementation status")
- Date: 2026-12-16
- Deciders: NgolaCloud
- Supersedes: ADR 0030 (the pluggable data layer)
- Follows: ADR 0004 (the DORM data-layer gateway), ADR 0055 (the project schema, independent of the ORM)

## Context

Seiva is the base NgolaCloud is built on. That makes it a **platform** framework, not
only a service framework: what it hands a team has to be enough to run resilient,
idempotent, secure and fast systems, and it has to be enough on the first day.

ADR 0030 promised a pluggable data layer with three first-class adapters. Measured on
2026-12-16, the promise and the artefact disagree, and the disagreement falls on the
user:

| what was measured | number |
| --- | --- |
| Seiva crates / lines | 44 / 67 899 |
| DORM crates / lines / tests | 16 / 33 951 / 426 |
| the two codebases, merged | 60 crates / 101 850 lines |
| lines in the zone where both do the same work | ~24 000 |
| DORM lines with no Seiva counterpart at all | 22 187 |
| adapters ADR 0030 calls first-class that a stranger can install | 1 of 3 |

Three facts decide this ADR, and each is a measurement, not an opinion.

**The first ten minutes are broken for every layer, not just one.** `seiva db` — all
nine subcommands, step 3 of the workflow the CLI itself prints — delegates to an
external binary chosen by the layer: `sqlx` for the current default, `sea-orm-cli`, or
`dorm`. On a clean machine step 3 therefore fails whatever the team picked, each with
its own install hint. ADR 0030's amendment of 2026-12-08 moved the scaffold default to
**sqlx** and marked DORM **experimental**, so this is not a DORM problem that a default
change already solved — it is the shape of the command. And the DORM adapter
(`seiva-data-dorm`) is `publish = false` on top of that, so the batteries-included path
cannot be installed at all.

**Two of Seiva's crates are a border, not a feature.** `seiva-mcp` exists to wrap
`dorm_mcp::handle_message` in HTTP and auth; `seiva db` exists to invoke `dorm`. Delete
the repository boundary and both shrink to nothing.

**The schema already belongs to Seiva.** ADR 0055 settled on 2026-12-14 that
`schema/<project>.schema` is Seiva's descriptor and the ORM merely consumes it. The ORM
is the last piece still outside the house whose key is already inside it.

## Decision

**DORM becomes Seiva's native ORM, renamed `seiva-orm`. Seiva's crate graph is redrawn
around a no-I/O `seiva-core`, a published satellite ring, and a non-crate rim of
binaries and fixtures. The monolith-first / service-by-composition philosophy is kept
and its command is renamed to say what it does. Git becomes a first-class port,
`seiva-git`. No feature counts as delivered until one living project uses it.**

### D1 — The ORM becomes native: the `seiva-orm` family

Every DORM crate lands in one of three places. Nothing is dropped without a line saying
so.

| DORM crate | becomes | why |
| --- | --- | --- |
| `dorm-core` | `seiva-orm` | the ORM itself; 11 695 lines, 111 tests |
| `dorm-derive` | `seiva-orm-derive` | `#[derive(Model)]` |
| `dorm-schema` | `seiva-orm-schema` | the `.schema` parser and generator ADR 0055 already owns |
| `dorm-migrations` | `seiva-orm-migrations` | migration generation and the versioned migrator |
| `dorm-sqlite` | `seiva-orm-sqlite` | the SQLite executor |
| `dorm-eventstore` | `seiva-eventstore` | event sourcing; Seiva has none today |
| `dorm-outbox` | `seiva-orm-outbox` | the outbox **store**; `seiva-outbox-relay` stays the relay |
| `dorm-jobs` | `seiva-jobs` | it **is** ADR 0034, built: SKIP LOCKED, expiring leases, backoff, dead-letter |
| `dorm-rag` | folds into `seiva-rag` | both index pgvector; DORM's chunker and embedder win |
| `dorm-mcp` | folds into `seiva-mcp-server` | the wrapper disappears with the border |
| `dorm-messaging` | folds into `seiva-messaging` | one CloudEvents envelope, not two |
| `dorm-cli` | folds into `seiva-cli` | one binary; `seiva db` stops shelling out |
| `dorm-studio` | folds into `seiva-console-admin` | one browser view of the data |
| `dorm-models` | `examples/` fixtures | example models, never a published crate |
| `dorm-shell` | `apps/seiva-shell` | a REPL binary, not a library |
| `dorm-example` | deleted | superseded by D6's living project |

`DELONIX_ORM_DSN` is read by the published `dorm-core`, so it stays accepted for one
minor version and `SEIVA_ORM_DSN` becomes the name the documentation teaches.

### D2 — What `seiva-core` is, and the rule that keeps it honest

`seiva-core` is the nucleus a module's **domain** may name: the ports, the wire-contract
types, and the cross-cutting values (ids, tenant, principal, clock, error). Nothing else.

**The rule, stated so a fitness function can check it:** a crate belongs to `seiva-core`
only if its dependency tree reaches no runtime, no transport and no driver — no `tokio`,
`axum`, `hyper`, `reqwest`, `sqlx` or database client — and it performs no I/O. `seiva
lint` fails a core crate whose tree reaches one, the same way ADR 0030's gate failed a
pure layer that named an ORM. The gate survives this ADR; only its subject changes.

Everything that touches the world is a **satellite**: transport (`seiva-http`,
`seiva-grpc`, `seiva-realtime`), data (`seiva-orm*`), trust (`seiva-identity`,
`seiva-auth*`, `seiva-kms`), and the rest. A satellite may depend on the core; the core
may depend on no satellite.

### D3 — What is a crate, and what is deliberately not

A crate is anything an application can depend on at compile time. A binary, a fixture
and an example are not crates, and keeping them out of `crates/` is what stops the
accident this ADR is correcting.

**Two publication rules, both gateable:** a published crate may not depend on a path
that is `publish = false`, and may not depend on a git revision. `seiva-data-dorm` broke
neither and was still marked unpublishable by hand — which is exactly why the rule has
to be a gate and not a habit.

### D4 — The verb: `seiva service add`, not `seiva module split`

`seiva module split` names a division that does not happen, and the command's own help
has to spend a sentence undoing the word: *"this adds a deployment shape, it moves no
code"*. The module still runs in the monolith; what appears is `apps/<name>-service` and
a datasource. The tree already contains the better name — `seiva generate service` is
today an alias of `split`.

So the canonical pair becomes **`seiva service add <module>`** and **`seiva service
remove <module>`**: a noun for the thing created and verbs that match what happens on
disk. `module split` and `module merge` keep working as deprecated aliases for one minor
version, and `generate service` stays the natural shorthand. The philosophy does not
move an inch — modular monolith first, services by composition — only the word stops
lying about it.

### D5 — `seiva-git`: git as a port, not as a shell-out

A platform framework writes repositories: a scaffold wants its first commit, GitOps
wants rendered manifests committed, a migration wants provenance, and NgolaCloud will
want a repository per application. Doing that by spawning `git` makes every one of those
paths untestable.

`seiva-git` is therefore a **port** in `seiva-core` — `init`, `commit`, `branch`, `tag`,
`diff`, `push` over a repository handle — with a library adapter satellite
(`seiva-git-gix`) and an in-memory double in `seiva-testing`, like every other port
since ADR 0002. The CLI consumes the port instead of a subprocess, so scaffolding and
GitOps become unit-testable.

### D6 — The live proof: one project that uses everything

A feature is not delivered when its crate compiles; it is delivered when a running
project uses it. This ADR creates **`examples/ngolacloud-mini`**: one Seiva project that
exercises every capability the framework claims — modules, the ORM and a migration, the
outbox and the relay, jobs, events, webhooks, realtime, identity and authorization, the
KMS, RAG, MCP, observability, and one module served on its own through D4's command.

```
seiva new ngolacloud-mini
seiva service add orders        # D4: the monolith keeps running
```

CI builds it and runs it, and the rule that gives it teeth is this: **a new capability
must appear in `examples/ngolacloud-mini` in the same pull request that adds it.** It is
the adoption canary's sibling — the canary proves the first ten minutes from crates.io,
this proves the whole surface from the tree.

## Consequences

The project doubles in size: 60 crates and ~102 000 lines under one version, one CI and
one release. That is the price of the first ten minutes working, and it is paid once.

ADR 0030 is superseded, not amended: its promise of ORM-agnosticism as a *product
property* is withdrawn, and with it the 2026-12-08 amendment that had just made sqlx the
scaffold default and DORM experimental — eight days old, and reversed here deliberately
rather than by omission. The ports remain and the sqlx adapter remains published, so a
team that brings its own query layer is still served — but Seiva now ships an ORM, says
so, and stops presenting a default that cannot be installed.

ADR 0034 is superseded by `dorm-jobs` arriving as `seiva-jobs`; ADR 0004's gateway
becomes an internal seam rather than a repository border. Both need their own status
entry, not a silent redefinition.

DORM's own 62 ADRs do not travel. Their decisions that still bind become ADRs here, by
number, and the rest are archived with the repository.

## Implementation status (measured 2026-12-16)

**Nothing in this Decision is built.** The measurement behind the Context is real and
reproducible; the Decision is not started. `crates/seiva-orm` does not exist, `seiva db`
still shells out to `dorm`, `seiva module split` is still the only spelling, there is no
`seiva-git` and no `examples/ngolacloud-mini`.

What already points this way, and is built: ADR 0055's project schema (the ORM consumes
it), the `seiva lint` fitness functions D2 reuses, and the adoption canary D6 extends.
