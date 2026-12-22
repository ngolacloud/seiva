# Architecture

Delonix Seiva is a backend framework built on one idea: **a module owns its data
and exposes a single, machine-readable contract.** Everything else — the HTTP
routes, the gRPC service, the OpenAPI document, the permission checks — is
derived from that contract. This guide explains the layering, the contract, and
how the pieces fit.

## The dependency rule

A module is five crates, and the compiler enforces the direction of
dependencies — you cannot violate the architecture and still build. An arrow
`a ──► b` reads "`a` depends on `b`" (ADR 0003); `application` and
`infrastructure` also depend on the trait-only `seiva-ports`:

```
            interface
             │      │
             ▼      ▼
      application ──► facade ──► (seiva, seiva-contract)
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
  `#[seiva::facade]` plus its DTOs. The DTOs carry no secrets and no persistence
  concerns. This is the *only* thing other modules and transports see.
- **`application`** — the use cases: a service that implements the facade trait
  over outbound **ports** (the repository port `domain` defines, which
  `application` re-exports, plus the framework's cross-cutting ports from
  `seiva-ports`). Transport-free and data-layer-free — it names no `axum`, no SQL,
  no DORM.
- **`infrastructure`** — concrete adapters for those ports (the repository). The default is in-memory and DORM-free; a DORM-backed adapter
  comes from `seiva-data-dorm` behind the `dorm` feature.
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

`#[seiva::facade(version = "v1")]` keeps your trait as written and generates a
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
    pub output: &'static str,      // "Result<UserDto, String>"
}
```

There is no reflection and no runtime registry: a missing method or permission is
a compile-time fact. The hand-written equivalent of what the macro generates is
documented in `seiva::contract`.

## Transports generated from the descriptor

One contract, three transports — none hand-maintained:

- **HTTP** (`seiva-http` + `#[seiva::controller]`): the macro generates
  `<trait>_router(service) -> axum::Router`, one route per method. The path
  version and the required permission are read from the descriptor (never
  hard-coded); the guard rejects a caller without the permission with an RFC 9457
  `application/problem+json`. Request bodies are validated (`Valid<T>`).
- **gRPC** (`seiva-grpc`): `proto_document(&FacadeDescriptor) -> String` renders
  a proto3 service via a documented, auditable Rust-type → proto-type map;
  framework context parameters are not wire fields; `Result<T, E>` is unwrapped
  to `T`. The optional `tonic` feature maps a facade error to `tonic::Status` by
  its typed variant: `status_from_error` takes any `E: Into<Problem>` (the same
  conversion HTTP uses), and the problem's status picks the gRPC code, so a
  variant renders the same over both transports. An untyped `String` error falls
  back to a keyword scan of its message.
- **OpenAPI** (`seiva-openapi`): `openapi_document(ApiInfo, &[FacadeDescriptor])`
  builds a valid OpenAPI 3.1 document — operations under their versioned paths,
  `x-seiva-requires` and bearer security for guarded methods, honest placeholder
  schemas for opaque types. Served live at `/openapi.json`.

The `seiva openapi` and `seiva proto` CLI commands print these for the built-in
demonstration facade today; a generated module emits its own via its interface
layer.

## The ports (`seiva-ports`)

The application layer depends only on this trait-only crate, so it is testable
with no server, broker or database (`seiva-testing` provides in-memory doubles):

- `Clock` — the time source.
- `IdGenerator` — stable 16-byte ids.
- `EventPublisher` — publish a domain event.
- `UnitOfWork` — **scope-based**: `transaction(|| async { ... })` runs the body
  in one transaction. With the DORM gateway this maps onto `with_session` +
  `db::atomic`, and `EventPublisher` writes to the **transactional outbox** in
  the *same* transaction, so the business change and the event commit together.
  A relay worker forwards the event to the broker afterwards.

## Command/query dispatch (`seiva-cqrs`)

The internal application bus: `Command`/`Query` traits, their handlers, and a
statically-wired `Mediator<H>` (monomorphised — a missing handler is a compile
error, not a runtime panic). Typed middleware wraps dispatch: `Instrument`
(counts dispatches) and `CacheQueries` (memoises a query, passes commands
through). This is the seam the facade's `#[cached]`/`#[policy]` attributes map
onto.

## The server (`seiva-server`)

The runtime a module installs — the "main":

- `serve(config, shutdown)` binds a listener, builds the app from
  `seiva_http::router` (controllers + `/openapi.json` + `/health`), flips health
  `Starting → Ready` once bound and `→ Draining` on the shutdown signal, keeps
  serving for the drain delay (`SEIVA_SHUTDOWN_DRAIN_SECS`) so the orchestrator
  takes it out of rotation, and serves with
  `axum::serve(..).with_graceful_shutdown(..)`. A composition root calls
  `serve_router_with_drain(.., config.shutdown_drain, ..)`.
- `run_workers(shutdown)` drives background passes through the framework worker
  runtime; the DORM outbox relay pass is injected here behind the `dorm` feature.
- `ServerConfig` is read 12-factor (`seiva-config`): `SEIVA_HTTP_ADDR` > `PORT` >
  `127.0.0.1:8080`, plus `APP_ENV` and a guard that rejects dev shortcuts in
  production.

## Cross-cutting crates

- `seiva-messaging` — a CloudEvents envelope and `Publisher` backends (NATS, AMQP,
  RabbitMQ; Kafka), each behind a feature.
- `seiva-auth` — Argon2id password hashing in PHC format.
- `seiva-config` — typed 12-factor configuration with the `AppEnv` production
  guard.
- `seiva-webhooks` — Standard Webhooks signing/verification (HMAC-SHA256, a
  replay window, constant-time comparison).

## Fitness functions (`seiva lint`)

`cargo-seiva`'s `lint_project` encodes the architecture as four checks, in the
order it runs them: the module `[[uses]]`/`[[allow]]` zero-trust contract, the
layer dependency rule, data-layer neutrality (no ORM or adapter crate named by a
pure layer, ADR 0030) and the tenant-scope policy (no unmarked literal
`Scope::Global` in a module's application or domain layer, ADR 0029). They run in
the CLI and are unit-tested in CI, so a drift from the rules fails the build
rather than shipping.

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
- [`docs/adr/`](adr/) — the design decisions (foundations, the ORM boundary, the
  tx-model resolution, …).
