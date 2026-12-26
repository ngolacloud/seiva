# Seiva at a glance

Seiva lets you write a backend as a **compiled Rust binary**: fast request
handling with one source of truth and generated docs, plus the *batteries* you
expect — a data layer, an auth system, security by default, and a project
scaffolder.

## The one big idea

**A module owns its data and exposes a single, machine-readable contract. Every
transport is derived from that contract — never hand-written.**

You write a *facade* — a versioned trait annotated with `#[seiva_core::facade]`:

```rust
#[facade(version = "v1")]
pub trait Notes {
    #[requires("notes.create")]
    async fn create(&self, cmd: CreateNote) -> Result<NoteDto, NotesError>;
}
```

From that one declaration Seiva derives:

- the **HTTP route** (`POST /v1/notes`) via `#[seiva::controller]`;
- the **OpenAPI 3.1 document** — with the *real* request/response shapes, because
  the DTOs derive [`WireSchema`](../reference/wire-schema.md) (no `cmd` envelope,
  no opaque placeholders);
- the **permission check** (`notes.create`), enforced before the handler runs;
- a **proto3** service document (`seiva proto`).

No reflection: it is all known at compile time, and every macro has a documented
hand-written equivalent ("no hidden magic").

## A module is five layers

By default each layer is a crate, so the compiler enforces the architecture — you
cannot violate the dependency rule and still build (see
[Architecture](../architecture.md)):

```
interface ─▶ application ─▶ domain
   │             │
   └─▶ facade ◀──┘        infrastructure ─▶ application
```

- **facade** — the versioned contract + wire DTOs (`serde`, `Validate`, `WireSchema`).
- **domain** — entities and rules; depends on nothing but the shared kernel.
- **application** — the use case over trait-only *ports*; transport- and
  data-layer-free, so it unit-tests with no server or database.
- **infrastructure** — adapters (a new module starts in memory; `seiva::persistence::sqlx` for Postgres).
- **interface** — the `#[seiva::controller]` and the OpenAPI generation.

A small module can keep the five layers in **one** crate (`seiva module new <name>
--shape lite`); `seiva lint` then checks the same rule.

## What you get

- **Language / runtime** — Rust, no GC, a single compiled binary.
- **Auto OpenAPI + docs UI** — faithful, generated from the contract.
- **Type-driven validation** — `serde` + `Validate`, RFC 9457 problems.
- **Data layer** — sqlx by default, with a transactional outbox; SeaORM, DORM
  (experimental) or your own source by choice. `seiva db` drives the migrations.
- **Project scaffolding** — `seiva project new` / `seiva module new`.
- **Built-in auth** — verified JWT/OIDC, API keys and rotating sessions via
  `seiva::identity`, deny-by-default.
- **Work outside the request** — events, workers, durable jobs, mail, notifications.
- **Files and live updates** — object storage (local or S3), WebSocket and SSE.
- **Cloud-native build** — distroless, non-root, `/health/live` and `/health/ready`.
- **Admin console** — an opt-in extension, `seiva ext add console-admin`.

Seiva's bet: **an ergonomic, batteries-included developer experience, without a
GC, deployed as one distroless binary.** For an honest, measured scorecard
against other stacks, see the [competitive landscape](../competitive-landscape.md).

## What exists today

Everything listed above is built and tested. Seiva is **pre-1.0**, so a minor
release may still change the API ([stability](../stability.md)). Decided and only
partly built: a native ORM, `seiva-orm`, and a crate graph drawn around a
`seiva-core` with no I/O ([ADR 0056](../adr/0056-cloud-native-platform-framework.md)).
The [engineering log](../progress.md) and the [ADRs](../internals/adrs.md) keep the
record.

---

*Part of the [Seiva documentation](../index.md). Next:
[Quick install](quick-install.md).*
