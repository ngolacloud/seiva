# Architecture

Delonix Seiva is a backend framework built on one idea: **a module owns its data
and exposes a single, machine-readable contract.** Everything else — the HTTP
routes, the gRPC service, the OpenAPI document, the permission checks — is
derived from that contract. This guide explains the layering, the contract, and
how the pieces fit.

## The dependency rule

A module is five layers. By default each is a crate, and the compiler enforces the
direction of dependencies — you cannot violate the architecture and still build. An arrow
`a ──► b` reads "`a` depends on `b`" (ADR 0003); `application` and
`infrastructure` also depend on the trait-only `seiva-core`:

```
            interface
             │      │
             ▼      ▼
      application ──► facade ──► seiva-core
        │      ▲
        ▼      │
      domain   │
        ▲      │
        └───infrastructure
```

- **`domain`** — entities and business rules, plus the module's **repository
  port** (a trait framed in a domain error, `RepositoryError`). Depends on nothing
  (not even the framework). Example: `notes_domain::Note`, `accounts_domain::User`
  with its username/credential rules.
- **`facade`** — the module's public, versioned contract: a trait annotated with
  `#[seiva_core::facade]` plus its DTOs. The DTOs carry no secrets and no persistence
  concerns. This is the *only* thing other modules and transports see.
- **`application`** — the use cases: a service that implements the facade trait
  over outbound **ports** (the repository port `domain` defines, which
  `application` re-exports, plus the framework's cross-cutting ports from
  `seiva-core`). Transport-free and data-layer-free — it names no `axum`, no SQL,
  no DORM.
- **`infrastructure`** — concrete adapters for those ports (the repository). A new
  module starts in memory; with sqlx, `seiva-data-sqlx` gives the unit of work, the
  outbox and the transaction your repository joins.
- **`interface`** — transport wiring (the `#[seiva::controller]` lives here).
  Depends on `application` and the `facade` — never on `infrastructure` or
  `domain` (ADR 0003): the controller is generic over the ports, and the app that
  runs the module (its composition root) injects the concrete adapters.

The `examples/notes` and `examples/accounts` modules are the canonical shape and
exactly what `seiva module new` scaffolds.

**The lite shape (ADR 0058).** `seiva module new <m> --shape lite` keeps the same
five layers and the same rule in **one** crate: `src/facade.rs` …
`src/interface.rs`, wired as `<m>::interface::…`. The compiler no longer refuses a
forbidden edge; `seiva lint` does, by reading which sibling layers and which
crates each layer's code names, so a lite project must run `seiva lint` in CI.
It is the lighter start for a small module; `examples/bookmarks` is the
reference. `seiva service add` splits a lite module the same way, and `seiva
module reshape <m> --to layered` moves it to five crates when it outgrows one.

## The facade contract

`#[seiva_core::facade(version = "v1")]` keeps your trait as written and generates a
zero-sized `<Trait>Facade` type whose `DESCRIPTOR` is known at compile time:

```rust
pub struct FacadeDescriptor {
    pub name: &'static str,        // "Accounts"
    pub version: &'static str,     // "v1"
    pub methods: &'static [MethodDescriptor],
}
pub struct MethodDescriptor {
    pub name: &'static str,        // "create_user"
    pub requires: &'static str,    // "accounts.create"  (from #[requires(..)])
    pub params: &'static [Param],  // [{ name: "cmd", ty: "CreateUser" }]
    pub output: &'static str,      // "Result<UserDto, AccountsError>"
}
```

There is no reflection and no runtime registry: a missing method or permission is
a compile-time fact. The hand-written equivalent of what the macro generates is
documented in `seiva::contract`.

## Transports generated from the descriptor

One contract, three transports — none hand-maintained:

- **HTTP** (`seiva::http` + `#[seiva::controller]`): the macro generates
  `<trait>_router(service) -> axum::Router`, one route per method. The path
  version and the required permission are read from the descriptor (never
  hard-coded); the guard rejects a caller without the permission with an RFC 9457
  `application/problem+json`. Request bodies are validated (`Valid<T>`).
- **gRPC** (`seiva::grpc`): `proto_document(&FacadeDescriptor) -> String` renders
  a proto3 service via a documented, auditable Rust-type → proto-type map;
  framework context parameters are not wire fields; `Result<T, E>` is unwrapped
  to `T`. The optional `grpc-tonic` feature maps a facade error to `tonic::Status` by
  its typed variant: `status_from_error` takes any `E: Into<Problem>` (the same
  conversion HTTP uses), and the problem's status picks the gRPC code, so a
  variant renders the same over both transports. An untyped `String` error falls
  back to a keyword scan of its message.
- **OpenAPI** (`seiva::openapi`): `openapi_document(ApiInfo, &[FacadeDescriptor])`
  builds a valid OpenAPI 3.1 document — operations under their versioned paths,
  `x-seiva-requires` and bearer security for guarded methods, honest placeholder
  schemas for opaque types. Served live at `/openapi.json`.

`seiva openapi`, `seiva routes`, `seiva proto` and `seiva client generate` build your
project and read its own facades, so what they print is what the service serves.

## The ports (`seiva_core::ports`)

The application layer depends only on this trait-only crate, so it is testable
with no server, broker or database (`seiva_core::testing` provides in-memory doubles):

- `Clock` — the time source.
- `IdGenerator` — stable 16-byte ids.
- `EventPublisher` — publish a domain event.
- `Scope` — the tenant a transaction runs for, or `Scope::Global`, which `seiva lint`
  refuses without a reviewed marker.
- `UnitOfWork` — **scope-based**: `transaction(scope, || async { ... })` runs the
  body in one transaction. With `seiva-data-sqlx`, `EventPublisher` writes to the
  **transactional outbox** in the *same* transaction, so the business change and the
  event commit together; `SqlxOutboxRelay` delivers it to the subscribers afterwards.

The same crate defines the optional ports: `IdempotencyStore`, `AuditSink`,
`RateLimitStore`, `RefreshTokenStore` and `AnalyticalQueries`.

## Command/query dispatch (`seiva::cqrs`)

The internal application bus: `Command`/`Query` traits, their handlers, and a
statically-wired `Mediator<H>` (monomorphised — a missing handler is a compile
error, not a runtime panic). Typed middleware wraps dispatch: `Instrument`
(counts dispatches) and `CacheQueries` (memoises a query, passes commands
through). This is the seam the facade's `#[cached]`/`#[policy]` attributes map
onto.

## The server (`seiva::server`)

The runtime a module installs — the "main":

- `serve(config, shutdown)` binds a listener, builds the app from
  `seiva::http::router` (`/openapi.json`, `/docs`, `/health/live`, `/health/ready`), flips health
  `Starting → Ready` once bound and `→ Draining` on the shutdown signal, keeps
  serving for the drain delay (`SEIVA_SHUTDOWN_DRAIN_SECS`) so the orchestrator
  takes it out of rotation, and serves with
  `axum::serve(..).with_graceful_shutdown(..)`. A composition root calls
  `serve_router_with_drain(.., config.shutdown_drain, ..)`.
- Background passes — the outbox relay, a job queue — run beside it with
  `seiva::worker::run_worker`, which owns the interval, the shutdown check and the
  metrics.
- `ServerConfig` is read 12-factor (`seiva::config`): `SEIVA_HTTP_ADDR` > `PORT` >
  `127.0.0.1:8080`, plus `APP_ENV` and a guard that rejects dev shortcuts in
  production.

## Cross-cutting crates

Each is opt-in, and [the crates](reference/crates/index.md) lists them all:

- **Contract** — `seiva-core`: `Ctx`, `Principal`, `Problem` and `Validate` with no
  transport, so a facade depends on neither axum nor tokio.
- **Events and work** — `seiva::events`, `seiva::messaging` (NATS, AMQP, Kafka),
  `seiva::worker`, `seiva::jobs`.
- **Identity** — `seiva::identity`, `seiva::auth` (Argon2id), `seiva::mfa`,
  `seiva-auth-webauthn`, `seiva::oauth`, `seiva::scim`.
- **Reaching people** — `seiva::mail`, `seiva::notifications`, `seiva::realtime`.
- **Files and outbound calls** — `seiva::storage`, `seiva::egress`, `seiva::webhooks`,
  `seiva::webhooks::delivery`.
- **Operations** — `seiva::config`, `seiva::observability`, `seiva::resilience`,
  `seiva::ratelimit`, `seiva::kms`.
- **Artificial intelligence** — `seiva::llm`, `seiva::ai_gateway`, `seiva::agent`,
  `seiva::mcp_server`, `seiva::rag`.

## Fitness functions (`seiva lint`)

`seiva-cli`'s `lint_project` encodes the architecture as four checks, in the
order it runs them: the module `[[uses]]`/`[[allow]]` zero-trust contract, the
layer dependency rule, data-layer neutrality (no ORM or adapter crate named by a
pure layer, ADR 0030) and the tenant-scope policy (no unmarked literal
`Scope::Global` in a module's application or domain layer, ADR 0029). They run in
the CLI and are unit-tested in CI, so a drift from the rules fails the build
rather than shipping.

## Where it is going (ADR 0056)

Everything above describes the code today. [ADR 0056](adr/0056-cloud-native-platform-framework.md)
replaces ADR 0030 and is built in part. Built: `seiva service add`, the publication
gate, `seiva-core` with the rule that keeps it free of I/O, and the git port. Not built:
DORM brought in as the native ORM `seiva-orm`, and the
`ngolacloud-mini` example. So the DORM boundary below is true now, not for good.

## DORM: experimental, optional, and isolated

DORM is an experimental data layer (the scaffold defaults to sqlx) and enters through exactly one crate,
`seiva-data-dorm` (the Gateway pattern), behind the `dorm` feature. Switching the
data layer off is simply not compiling that crate. So that the default build
pulls no ORM at all, the gateway and its companions (`seiva-outbox-relay`,
`seiva-rag-worker`, `seiva-mcp`) are **excluded from the default workspace**.

DORM itself is public ([ngolacloud/dorm](https://github.com/ngolacloud/dorm),
Apache-2.0): the gateway depends on the published `dorm-core`/`dorm-outbox` from
crates.io, and `seiva-rag-worker`/`seiva-mcp` pin a public git revision. Dedicated
CI jobs (`dorm-gateway`, `rag-worker`, `dorm-e2e`) build and test those crates
with no secret. The `dorm` feature is still unwired in the default build: the lint
job runs `cargo clippy --all-features`, so wiring it would pull DORM into the
default build. That is no longer a credentials problem, only a decision about the
default build's weight.

## See also

- [Quickstart](quickstart.md) — scaffold, run, and call a service end to end.
- [`docs/adr/`](internals/adrs.md) — the design decisions (foundations, the ORM boundary, the
  tx-model resolution, …).
