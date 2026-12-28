# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

## What this is

**Delonix Seiva** is a Rust backend framework (the service/distribution/domain layer around a data source). A project is built from **modules that own their data**; the same module code runs as a modular monolith or as a microservice by composition alone. It is a cargo workspace of `seiva-*` crates plus `examples/` reference modules. The data layer is pluggable: **sqlx is the default** (`seiva::persistence::sqlx`, feature `sqlx`), DORM is the native ORM over it (`seiva::orm`, feature `orm`, experimental), and SeaORM is a reference adapter.

## The direction changed on 2026-12-16 — read this before the Architecture section

**ADR 0056 supersedes ADR 0030.** DORM becomes Seiva's native ORM; the crate graph is
redrawn around a no-I/O `seiva-core`; `seiva module split` becomes `seiva service add`; git
becomes a port; and `examples/ngolacloud-mini` becomes the living proof. **It is built in
part** (checked 2026-12-26): the native ORM (D1), which ADR 0063 made the module
`seiva::orm` over sqlx and not a crate `seiva-orm`; the publication gate (D3), `seiva
service add/remove` with `module split/merge` as deprecated aliases (D4), the no-I/O rule
and its gate (D2) on the `seiva-core` crate (ADR 0061), and the git port with its in-memory
double, `seiva_core::git` (D5). **Not built:** a real git adapter,
`examples/ngolacloud-mini`. Do not "fix" the code towards ADR 0030. Order of work: `cargo
test -p seiva-cli --test adr_implementation_order -- --nocapture`.

## Commands

The CI gate (`.github/workflows/ci.yml` → `check`) is the source of truth — run these before considering work done:

```sh
cargo fmt --all --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test --workspace
cargo run -q -p seiva-cli --bin seiva -- doctor   # CLI smoke test
```

- **Single test:** `cargo test -p <crate> <substring>` (e.g. `cargo test -p shop-orders-application place`). Test a single crate: `cargo test -p seiva http::`.
- **Supply-chain gate** (`audit` job): `cargo deny check` and `cargo deny --all-features check` (config in `deny.toml`).
- **Docs gate** (`docs` job, intra-doc links are errors): `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --workspace --document-private-items`, then the same with `-p seiva-cli --bin seiva` in place of `--workspace` (that binary is `doc = false`: it shares its output directory with the library `seiva`).
- **`seiva` CLI** (dev without installing): `cargo run -p seiva-cli --bin seiva -- <cmd>` — key commands: `project new <name>`, `module new <name>`, `module new <name> --shape lite`, `module reshape <name> --to layered|lite`, `service add <module>` (monolith→microservice), `start`, `openapi`, `proto`, `lint` (architecture fitness functions), `db init`/`db dev`/`db migrate`, `client generate`, `check`, `user create`.

### The documentation site (`docs/`, MkDocs)

Bilingual **EN + pt_AO**, served at <https://ngolacloud.github.io/seiva/> (CI `pages.yml` deploys on push to `main`).

```sh
pip install mkdocs-material pymdown-extensions mkdocs-static-i18n
mkdocs build     # EN at site/, pt at site/pt/   (mkdocs serve to preview)
```

- English is the base; a `foo.pt.md` sibling translates `foo.md` (mkdocs-static-i18n, `suffix` structure), untranslated pages fall back to EN.
- **pt_AO uses PRE-AO90 orthography** (`acção`, `directo`, `facto`, `óptimo`, `projecto`…) — owner requirement. Keep code, identifiers, commands and relative link targets byte-identical when translating; do not add `.pt` to link targets.
- Nav section titles live in `mkdocs.yml` and are translated there via the `i18n` plugin's `nav_translations`.

## Architecture — the parts that span files

**The data-layer boundary is the central structural fact.** `seiva-core` names no data layer, and of a module's five layers only `infrastructure` may name one; `seiva lint` checks it. sqlx and `seiva::orm` are features of `seiva`, both off by default, so the default build links no database. `seiva::orm` has no engine of its own: it runs in the transaction, the outbox and the relay of `seiva::persistence::sqlx` (ADR 0063).

**In this repository, "DORM" means `seiva::orm`.** The CLI and the docs keep the name (`--data dorm`, `docs/dorm/`). The published DORM (`dorm-core`/`dorm-outbox`, the repository `ngolacloud/dorm`) was retired on 2026-12-26: there is no cargo feature `dorm`, and a project with `data/dorm.schema` is refused and sent to `docs/howto/switch-to-dorm.md`. **Do not bring those crates back.** Older ADRs still describe them.

**`crates/` holds the four published crates; the unpublished ones live in `adapters/`** (ADR 0062), where `seiva-persistence` is the SeaORM layer, behind its feature `seaorm`. `adapters/`, `examples/books` and four of the `apps/` are **`exclude`d from the workspace**: each brings what the default build must not (an ORM, reqwest, a C++ library, or a Rust newer than the MSRV), and the root `Cargo.toml` says which and why. Each has its own lockfile and CI job, so `cargo test --workspace` does not touch them. **Do not add them to the workspace members and do not make the published crates depend on them.**

**A module is five layers, by default one crate each** (`examples/notes`, `examples/accounts`, `examples/polls`, `examples/shop/<module>` are the canonical shapes — copy them). The dependency rule is enforced by the crate graph and checked by `seiva lint` (ADR 0003). The **lite** shape (ADR 0058, `examples/bookmarks`; `examples/vms` for a facade under a parent with the five verbs, ADR 0065) keeps the same five layers as modules of one crate; there only `seiva lint` enforces the rule. The layers:

- `facade` — the versioned contract: a `#[seiva_core::facade(version="v1")]` trait whose methods carry `#[requires("perm")]`, plus the wire DTOs (`#[derive(WireSchema)]`). May depend only on the shared kernel, `seiva-core` (`Ctx`, `Problem`, the macros) — never on `seiva`.
- `domain` — entities and rules; constructed via `new()` so a rule is always enforced. Also defines the module's repository port (a trait framed in a domain `RepositoryError`). Depends on nothing but the shared kernel.
- `application` — the use-case service implementing the facade, generic over **ports** from `seiva-core` (`UnitOfWork`, `IdGenerator`, `EventPublisher`, `Clock`) plus the repository port that its `domain` defines and `application` re-exports (ADR 0003). It must **not** name `seiva` directly, must be transport- and database-free, and unit-tests against the in-memory doubles in `seiva_core::testing` (feature `testing`).
- `infrastructure` — adapters for the ports (in-memory in the scaffold; sqlx over `seiva::persistence::sqlx::with_current_tx`, generated by `module new --persist` (ADR 0060) or written by hand, see `docs/howto/persist-a-module.md`; `seiva::orm` with `--data dorm`, whose reference module is `examples/books`).
- `interface` — the transport shell; `#[seiva::controller]` generates the facade-driven `axum` router. Must not depend on `infrastructure` or `domain`.

**The contract is the single source of truth.** From one facade trait, a compile-time descriptor drives the HTTP routes + permission guard (`#[seiva::controller]`), the OpenAPI 3.1 document (`seiva::openapi`, served at `/openapi.json`), and the gRPC proto (`seiva::grpc`). No reflection — everything is known at compile time. Contract fidelity: DTO fields are published to OpenAPI via `WireSchema` (ADR 0007).

**Use cases are one transaction each, and modules cooperate through events, not calls.** A write use case runs its body inside `UnitOfWork::transaction(scope, …)` and publishes its domain event *inside* that transaction (on sqlx, `seiva::orm` and SeaORM, into a transactional outbox, so data and event commit atomically; `SqlxOutboxRelay` delivers it on all three). Modules never import each other's crates: each shop module publishes its own event (`orders.placed.v1`, `inventory.reserved`, `payments.captured`/`payments.declined`, `notifications.sent`) and only the composition root routes an event to a reaction. Today `apps/shop-api` routes **one** hop — `orders.placed.v1` → the `InventorySubscriber` that lives in the root (`apps/shop-api/src/lib.rs`, ADR 0021 Fase 3); the other events are published but not yet routed to anyone, so don't describe the full `orders → inventory → payments → notifications` chain as live. This independence is what makes `seiva service add` a composition change, not a rewrite.

`seiva::server` is the runtime that boots a service (HTTP app + `/openapi.json` + `/health` + worker host + graceful shutdown, 12-factor config). `seiva-cli` scaffolds/lints/runs. The architecture decisions are recorded in `docs/adr/`; roadmap state in `docs/progress.md`.

## Conventions and gotchas

- **Adding a module/example = adding its crates (five, or one if lite) to the `members` list in the root `Cargo.toml`.** Copy the layering and macro usage from an existing `examples/` module.
- **Do not name a DTO `Send`** (or any std marker trait): the application ports bound futures `+ Send`, so a type called `Send` collides and fails to compile — use a qualified name (e.g. `SendNotification`).
- `WireSchema` supports primitives, `Vec<T>`, `Option<T>` and nested derived structs (`crates/seiva-core/src/schema.rs`).
- Commits follow **Conventional Commits** (Portuguese or English subject). Branch for feature work; `main` is the integration branch (trunk-based, merged via PR).
- **A green `cargo test --workspace` says nothing about the data layer.** It does not build `sqlx` or `orm`, and without a DSN a live test prints `skipping: set SEIVA_…` and passes. When you change that code, run the commands of the CI jobs `adapter-sqlx`, `adapter-seaorm` and `orm-example` against a PostgreSQL with pgvector, and check that nothing was skipped. When you change something an excluded crate uses, run that crate's job too, with `--manifest-path`.
- Project-scoped skills live in `.claude/skills/` and are worth running when relevant: `seiva-pattern-fitness` (before adding a module/changing a layer), `seiva-security-review` (OWASP API Top 10 for `seiva::http`/`seiva::auth`/`seiva::webhooks`), `seiva-cloud-native-check` (distroless image proof), `seiva-dx-parity` (CLI/HTTP ergonomics), `seiva-community-adr` (write an ADR before a new pattern/boundary), `adr` (**implement** an ADR, or the next ready one — `/adr 0039` or `/adr`).

## Working rules — how not to waste an hour

These are not style preferences; each one is a failure this repository has actually
paid for.

- **One search is not a measurement.** Searching for the symbols a document names
  proves those *names* are absent, not that the *capability* is. ADR 0045's egress
  guard and ADR 0040's JWKS rotation were both recorded as "nothing built" while the
  code was there under other names. Measure by symbol **and** by capability, and when
  a measurement was wrong, correct it as a dated entry, not a silent edit.
- **A gate that has never failed has never been shown to work.** Break the thing on
  purpose, watch the gate name your file, restore it, watch it go green. Do this for
  every new test and record both runs.
- **Silence is not success.** `cmd | grep ...` hides `cmd`'s exit status, and an empty
  grep reads exactly like a pass. Check the status.
- **Measure the base before chasing red CI.** A check that is red on `main` is not
  your change's fault, and three hours can go into proving that the hard way.
- **Stop and report instead of retrying.** Three attempts at the same failure, fifteen
  minutes on one command, or ninety minutes with nothing committed — any of those means
  stop, commit what is provable, and say what is left and why. A partial result with a
  measured reason is worth more than an hour of silence.
- **Do the independent work first.** Something blocked rarely blocks the whole slice.
- **Restore a gate probe from a copy, not from `git checkout`.** Breaking a page to
  watch a gate fail, then running `git checkout -- docs/`, reverts *every* uncommitted
  change under that path — including the new section the slice is about. The gate then
  fails on what looks like a clean tree and the next twenty minutes go into a mystery.
  Copy the files aside first and restore from the copy, or commit before probing.
- **Grep in the language the page is written in.** The Portuguese pages are not a
  word-for-word translation; `yank` returns nothing on a page that says «retirada».
  Compare pairs by structure (the `docs_pairs_keep_their_structure` gate does), never
  by line count — Portuguese runs about a quarter longer.
