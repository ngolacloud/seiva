# ADR 0003 — Module layering and where the facade is implemented

- Status: Accepted
- Date: 2026-11-03
- Deciders: NgolaCloud
- Follows: ADR 0001, ADR 0002

## Context

A module has five layers, one per crate, with the dependency rule enforced by
the crate graph (brief, Parte A). The brief fixes what each layer may depend on
but leaves one detail to "the core ADR": the facade trait is the module's
**inbound** contract (`#[seiva::facade]`), yet it must be implemented somewhere,
and that implementation has to map a use case's result (a domain entity) to the
facade's DTO. Which layer owns that implementation decides the whole wiring.

The constraint that forces the answer: `interface` must not depend on `domain`
(brief's table), so `interface` cannot map a domain entity to a DTO. And
`facade` may depend only on `shared/kernel` and the Seiva macros, so it cannot
implement itself. The brief's table, however, explicitly allows `application` to
depend on **"DTOs da própria facade"** — its own facade crate.

## Decision

1. **The facade trait is implemented in `application`.** The application service
   (e.g. `NotesService`) implements the module's `#[seiva::facade]` trait,
   running the use case and mapping the domain result to the facade DTO. This is
   the hexagonal "inbound port implemented by the application service". It is
   allowed because `application` may depend on its own `facade` crate for the
   DTOs and the trait.

2. **The layer rule is about *direct* dependencies.** `application` depends
   directly on its `facade` crate, which in turn depends on `delonix-seiva` (the
   facade macro). That transitive link does not violate "application must not
   depend on `delonix-seiva`": the rule forbids *direct* coupling to the
   framework runtime, and `application` names no `delonix_seiva::` item. The
   `seiva lint` layer rule (a later fitness function) checks direct dependencies.

3. **`interface` depends on `application` + `facade` only.** It holds a value of
   the facade trait (`S: Notes`) and exposes it over transport (HTTP/gRPC, a
   later phase). It never sees `domain`.

4. **The repository port (`NoteRepository`) lives in `domain`** (classic DDD —
   Evans: the repository interface is part of the domain's ubiquitous language),
   framed in a **domain** error (`RepositoryError`), not the framework's. It is
   implemented in `infrastructure`; the **application adapts** `RepositoryError` to
   the framework's `PortResult` at the use-case boundary. The *framework's*
   cross-cutting ports (`UnitOfWork`, `EventPublisher`, `Clock`, `IdGenerator`,
   from `seiva-ports`) are technical, not domain concepts, so they stay in
   `application`. (Updated — this reverses the original "port in application" from
   finding F4: the repository is a domain abstraction; the technical ports are
   application abstractions.) The `application` **re-exports** `domain`'s repository
   port, so `interface` imports it from `application` and still never names
   `domain` — the layer rule (§3) holds unchanged, and the domain stays
   framework-free (`seiva lint` still passes with no rule change).

## Consequences

- The dependency graph of a module is: `facade → delonix-seiva, seiva-contract`;
  `domain →` (nothing / `shared/kernel`); `application → domain, facade,
  seiva-ports`; `infrastructure → application, domain, seiva-ports`; `interface →
  application, facade`.
- **The facade is transport-neutral (F1, closed).** The write DTO's
  `Validate`/`ValidationError` AND the RFC 9457 `Problem` the error maps to live in
  `seiva-contract` (no axum; `Problem` carries an `http::StatusCode`, the
  protocol-level status type HTTP and gRPC share). So the facade declares its whole
  contract — DTOs, validation, error — **without naming any transport crate**. The
  HTTP transport wraps a `Problem` in `seiva_http::ProblemResponse` (the axum
  `IntoResponse` edge) to render `application/problem+json`; another transport maps
  the same `Problem` its own way. The `#[controller]` macro requires the facade
  error to be `Into<seiva_contract::Problem>`.
- **The request context is transport-neutral too (amended 2026-12-22).** When a use
  case takes the request context (`&Ctx`: principal, tenant, idempotency key), the
  facade names `seiva_contract::Ctx`. `Ctx`, the `Principal` it carries and the
  validated `IdempotencyKey` are plain data and live in `seiva-contract`;
  `seiva-identity` and `seiva-http` re-export them at their old paths, so
  `seiva_http::Ctx` is the same type. What reads a request stays in `seiva-http`:
  the `RequestCtx` axum extractor, a newtype because the orphan rule forbids
  implementing axum's `FromRequestParts` for a type in another crate, and
  `seiva-contract` may not depend on axum even optionally (`core_layer_stays_pure`).
  `#[seiva::controller]` extracts through it; a hand-written handler takes
  `RequestCtx(ctx): RequestCtx`. `seiva lint` now refuses a transport crate
  (`seiva-http`, `seiva-grpc`, `seiva-server`, `seiva-mcp-server`, `axum`, `hyper`,
  `tonic`, `tower`) in a `facade`, and the `examples/` facades depend on
  `seiva-contract` alone, so their dependency tree no longer reaches axum or hyper.
  *Previously* (2026-11-03 to 2026-12-22) this bullet read: "The one transport type
  a facade may still name is `seiva_http::Ctx` … (Moving `Ctx`'s data to a neutral
  crate is a possible later refinement.)" That refinement is this amendment.
- A use case is tested by constructing the application service with the
  `seiva-testing` doubles plus a fake repository — no server, broker or
  database (ADR 0002), proven by `examples/notes`.
- The error boundary: inside the application, ports return `PortResult`
  (`BoxError`); at the facade trait the error is mapped to the contract's error
  type, so internal detail does not leak across the module boundary.

## Alternatives considered

- **Facade implemented in `interface`.** Rejected: `interface` would need to map
  a domain entity to a DTO, which requires depending on `domain` — forbidden.
- **A dedicated adapter crate for the facade impl.** Rejected as unnecessary: it
  adds a sixth crate for what is naturally the application service's job.
- **Use case returns the DTO directly (no domain entity).** Rejected: the use
  case works in the domain's language; mapping to the DTO is a boundary concern
  owned by the application service, not a reason to leak DTOs into the core.
