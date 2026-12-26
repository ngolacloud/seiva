# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

## What this is

**Delonix Seiva** is a Rust backend framework (the service/distribution/domain layer around a data source). A project is built from **modules that own their data**; the same module code runs as a modular monolith or as a microservice by composition alone. It is a cargo workspace of `seiva-*` crates plus `examples/` reference modules. The data layer is pluggable: **sqlx is the default** (`seiva::sqlx`, feature `sqlx`), SeaORM is a reference adapter, and [DORM](https://github.com/ngolacloud/dorm) — a separate public product (Apache-2.0; `dorm-core`/`dorm-outbox` on crates.io) — is experimental.

## The direction changed on 2026-12-16 — read this before the Architecture section

**ADR 0056 supersedes ADR 0030.** DORM becomes Seiva's native ORM, renamed `seiva-orm`;
the crate graph is redrawn around a no-I/O `seiva-core`; `seiva module split` becomes
`seiva service add`; git becomes a port; and `examples/ngolacloud-mini` becomes
the living proof. **It is built in part** (checked 2026-12-23): the publication gate (D3),
`seiva service add/remove` with `module split/merge` as deprecated aliases (D4), the
no-I/O rule and its gate (D2) on the `seiva-core` crate (ADR 0061), and the
git port with its in-memory double, `seiva_core::git` (D5). **Not built:** `seiva-orm` (D1),
a real git adapter, `examples/ngolacloud-mini`. "Architecture" below is
still literally true of the code today, and the rules there still hold for a change made
today — but do not "fix" the code towards ADR 0030, and do not describe the DORM boundary
as a permanent property. Order of work: `cargo test -p seiva-cli --test
adr_implementation_order -- --nocapture`.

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

**The DORM boundary is the central structural fact.** The framework core never depends on DORM. DORM enters only through the `seiva-persistence` gateway behind the **`dorm` cargo feature**; the dependency is one-way (Seiva → DORM, never the reverse). `seiva-persistence` holds the DORM and the SeaORM layers, one feature each (ADR 0062). It and the other unpublished crates live in `adapters/`; `crates/` holds only the four that are published. The DORM-coupled crates (`seiva-persistence`, `seiva-rag-worker`, `seiva-mcp`, `apps/dorm-e2e`, `apps/admin-data-e2e`) are **`exclude`d from the workspace** (see `Cargo.toml`) so the whole default build is DORM-free. They are built only by the dedicated `adapters` / `dorm-gateway` / `rag-worker` / `dorm-e2e` CI jobs, which need no secret: DORM is public, resolved from crates.io (and, for `seiva-rag-worker`/`seiva-mcp`, from a pinned public git revision). **Do not add these crates to the default workspace members and do not make core crates depend on them.**

**A module is five layers, by default one crate each** (`examples/notes`, `examples/accounts`, `examples/polls`, `examples/shop/<module>` are the canonical shapes — copy them). The dependency rule is enforced by the crate graph and checked by `seiva lint` (ADR 0003). The **lite** shape (ADR 0058, `examples/bookmarks`) keeps the same five layers as modules of one crate; there only `seiva lint` enforces the rule. The layers:

- `facade` — the versioned contract: a `#[seiva_core::facade(version="v1")]` trait whose methods carry `#[requires("perm")]`, plus the wire DTOs (`#[derive(WireSchema)]`). May depend only on the shared kernel, `seiva-core` (`Ctx`, `Problem`, the macros) — never on `seiva`.
- `domain` — entities and rules; constructed via `new()` so a rule is always enforced. Also defines the module's repository port (a trait framed in a domain `RepositoryError`). Depends on nothing but the shared kernel.
- `application` — the use-case service implementing the facade, generic over **ports** from `seiva-core` (`UnitOfWork`, `IdGenerator`, `EventPublisher`, `Clock`) plus the repository port that its `domain` defines and `application` re-exports (ADR 0003). It must **not** name `seiva` directly, must be transport- and database-free, and unit-tests against the in-memory doubles in `seiva_core::testing` (feature `testing`).
- `infrastructure` — adapters for the ports (in-memory in the scaffold; sqlx over `seiva::sqlx::with_current_tx`, generated by `module new --persist` (ADR 0060) or written by hand, see `docs/howto/persist-a-module.md`; DORM-backed behind the feature).
- `interface` — the transport shell; `#[seiva::controller]` generates the facade-driven `axum` router. Must not depend on `infrastructure` or `domain`.

**The contract is the single source of truth.** From one facade trait, a compile-time descriptor drives the HTTP routes + permission guard (`#[seiva::controller]`), the OpenAPI 3.1 document (`seiva::openapi`, served at `/openapi.json`), and the gRPC proto (`seiva::grpc`). No reflection — everything is known at compile time. Contract fidelity: DTO fields are published to OpenAPI via `WireSchema` (ADR 0007).

**Use cases are one transaction each, and modules cooperate through events, not calls.** A write use case runs its body inside `UnitOfWork::transaction(scope, …)` and publishes its domain event *inside* that transaction (with sqlx or DORM, into a transactional outbox, so data and event commit atomically; `SqlxOutboxRelay` delivers it on sqlx). Modules never import each other's crates: each shop module publishes its own event (`orders.placed.v1`, `inventory.reserved`, `payments.captured`/`payments.declined`, `notifications.sent`) and only the composition root routes an event to a reaction. Today `apps/shop-api` routes **one** hop — `orders.placed.v1` → the `InventorySubscriber` that lives in the root (`apps/shop-api/src/lib.rs`, ADR 0021 Fase 3); the other events are published but not yet routed to anyone, so don't describe the full `orders → inventory → payments → notifications` chain as live. This independence is what makes `seiva service add` a composition change, not a rewrite.

`seiva::server` is the runtime that boots a service (HTTP app + `/openapi.json` + `/health` + worker host + graceful shutdown, 12-factor config). `seiva-cli` scaffolds/lints/runs. The architecture decisions are recorded in `docs/adr/`; roadmap state in `docs/progress.md`.

## Conventions and gotchas

- **Adding a module/example = adding its crates (five, or one if lite) to the `members` list in the root `Cargo.toml`.** Copy the layering and macro usage from an existing `examples/` module.
- **Do not name a DTO `Send`** (or any std marker trait): the application ports bound futures `+ Send`, so a type called `Send` collides and fails to compile — use a qualified name (e.g. `SendNotification`).
- `WireSchema` supports primitives, `Vec<T>`, `Option<T>` and nested derived structs (`crates/seiva/src/schema.rs`).
- Commits follow **Conventional Commits** (Portuguese or English subject). Branch for feature work; `main` is the integration branch (trunk-based, merged via PR).
- The CI jobs `dorm-e2e` / `dorm-gateway` build the excluded DORM-coupled crates against the **published** `dorm-core`/`dorm-outbox` from crates.io (no local path patch — PR #20), so they are green on this repo like the rest. The gates that matter for a DORM-free change are still `check`, `audit`, `docs`; if you reintroduce a local `[patch.crates-io]` to an excluded `apps/*` crate, these jobs go red, because CI has no local DORM checkout.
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
