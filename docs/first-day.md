# Your first day with Delonix Seiva

This page is for someone coming from a dynamic backend framework — FastAPI,
Django, Rails, Express, Laravel — who wants to get their bearings in Seiva in one
working day. It maps each familiar habit to its Seiva equivalent, says what works
today, and is honest about what is still missing.

> **State: measured against 0.3.0 on 2026-12-15**, with the CLI installed from
> crates.io into a clean `CARGO_HOME` (`cargo install seiva-cli --locked`). Every
> ✅ below was run and its exit status read; a ⏳ is designed and not wired end to
> end.

## The mental model

| A habit you have | In Seiva | Why the difference |
| --- | --- | --- |
| A route decorator on a function (`@post("/notes")`) | A method on a *facade* (`#[seiva::facade]`); the route is generated from the descriptor | The contract is the source of truth; the transport is derived, not hand-written |
| A typed body model | `Valid<T>` + `impl Validate` | Strict validation at the edge; a refusal is a `422` RFC 9457 problem |
| `Depends(get_db)` per route | Ports (`UnitOfWork`, `IdGenerator`, `EventPublisher`, `Clock`) injected into the constructor of the `application` service | Static injection, checked at compile time, swappable for test doubles (`seiva-testing`) |
| Automatic `/docs` (Swagger UI) and `/redoc` | `GET /docs` (Swagger UI), `/redoc` (ReDoc) and `/scalar` (Scalar) over the service's `/openapi.json` | ✅ today |
| An automatic `/openapi.json` | `GET /openapi.json`, generated from **every** mounted facade (discovered at link time) | ✅ today |
| `HTTPException` | `Problem` (RFC 9457 `application/problem+json`) | One standard shape, carrying the correlating `request_id` |
| A reload flag on the dev server (`--reload`) | `seiva start`, which rebuilds and restarts on change when `cargo watch` is installed | ✅ today |

## The first ten minutes

```bash
cargo install seiva-cli --locked   # ✅ 61 s into a clean CARGO_HOME
seiva project new demo             # ✅ workspace: seiva.toml, apps/demo-api, shared/kernel, modules/
cd demo
seiva module new notes             # ✅ the five layers: facade, domain, application, infrastructure, interface
cargo build                        # ✅ 69 s, straight from crates.io — no patch, no git
cargo test                         # ✅ 9 s
seiva lint                         # ✅ the fitness function: refuses forbidden dependencies between layers
seiva openapi                      # ✅ prints the OpenAPI 3.1 of the linked facades
seiva start                        # ✅ serves on 127.0.0.1:8080 (hot-reload when `cargo watch` is there)
```

With the server up, `GET /health/live` answers `200`, `GET /openapi.json` answers
`200`, and `http://localhost:8080/docs` is the interactive reference. The
timings above were measured on 2026-12-14, cold cache, one machine: treat them as
an order of magnitude, not a benchmark.

A *module* is a **business** module, and only an `api` project hosts one
([ADR 0024](adr/0024-project-kinds.md)). A project created with
`--kind worker`, `--kind gateway` or `--kind event` is extended in
`apps/<project>-api/src/main.rs` instead.

## What you already have, in production shape

- **RFC 9457 errors** (`problem+json`) with `X-Request-Id` end to end.
- **A deny-by-default authentication middleware** ([ADR 0006](adr/0006-identity-and-authentication.md)):
  `Authorization: Bearer`, an opaque `X-API-Key`, and — with the `mtls` feature —
  a verified client certificate. The authenticator is the only authority on
  identity; no header or body field ever sets the subject, tenant or permissions.
- **A permission guard that denies by default** (`permission_guard`): a guarded
  route with no principal answers `403`, never admits.
- **Per-tenant ownership** (`Principal::require_owns`) for object-level
  authorization (BOLA).
- **Security headers** by default (CSP, HSTS, `nosniff`, `X-Frame-Options`) and
  **CORS** by explicit allowlist.
- **Rate limiting** per client, with `Retry-After`.
- **Login lockout** (`seiva_auth::LoginThrottle`) and **Argon2id** hashing.
- **Health** as `Starting / Ready / Draining`, mappable to Kubernetes
  `liveness`/`readiness`, with **graceful shutdown** (SIGTERM drains in-flight
  work).
- **12-factor configuration** validated at startup, with a guard against
  development shortcuts in production.
- **A generated app that is a real server**, not a stub: the composition root in
  `apps/<project>-api/src/main.rs` mounts the modules' facades and serves them.

## What is still missing

| Gap | State |
| --- | --- |
| A per-field error map in `Valid<T>` — today a refusal carries one message. `ValidationError` is `#[non_exhaustive]`, so the map can be added without a break | ⏳ designed |
| `seiva openapi` introspecting the facades of **your** project: the runtime discovers them at link time, so the standalone CLI only sees what it itself links | inherent limitation, documented |
| Per-crate maturity labels for the workspace | ⏳ not settled |

## Further reading

- [`quickstart.md`](quickstart.md) — the step-by-step start.
- [`architecture.md`](architecture.md) — the five layers, the ports and the fitness functions.
- [`progress.md`](progress.md) — the engineering log, phase by phase. It is kept
  in Portuguese.
