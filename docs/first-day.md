# Your first day with Delonix Seiva

This page is for someone coming from a dynamic backend framework — FastAPI,
Django, Rails, Express, Laravel — who wants to get their bearings in Seiva in one
working day. It maps each familiar habit to its Seiva equivalent, says what works
today, and is honest about what is still missing.

> **State: measured against 0.4.0 on 2026-12-15**, with the CLI installed from
> crates.io into a clean `CARGO_HOME` (`cargo install seiva-cli --locked`). Every
> ✅ below was run and its exit status read; a ⏳ is designed and not wired end to
> end.

## The mental model

| A habit you have | In Seiva | Why the difference |
| --- | --- | --- |
| A route decorator on a function (`@post("/notes")`) | A method on a *facade* (`#[seiva_core::facade]`); the route is generated from the descriptor | The contract is the source of truth; the transport is derived, not hand-written |
| A typed body model | `Valid<T>` + `impl Validate` | Strict validation at the edge; a refusal is a `422` RFC 9457 problem |
| `Depends(get_db)` per route | Ports (`UnitOfWork`, `IdGenerator`, `EventPublisher`, `Clock`) injected into the constructor of the `application` service | Static injection, checked at compile time, swappable for test doubles (`seiva-core`) |
| Automatic `/docs` (Swagger UI) and `/redoc` | `GET /docs` (Swagger UI), `/redoc` (ReDoc) and `/scalar` (Scalar) over the service's `/openapi.json` | ✅ today |
| An automatic `/openapi.json` | `GET /openapi.json`, generated from **every** mounted facade (discovered at link time) | ✅ today |
| `HTTPException` | `Problem` (RFC 9457 `application/problem+json`) | One standard shape, carrying the correlating `request_id` |
| A reload flag on the dev server (`--reload`) | `seiva start`, which rebuilds and restarts on change when `cargo watch` is installed | ✅ today |

## The first ten minutes

```bash
cargo install seiva-cli --locked   # ✅ 66 s into a clean CARGO_HOME
seiva project new demo             # ✅ workspace: seiva.toml, apps/demo-api, shared/kernel, modules/
cd demo
seiva module new notes             # ✅ the five layers: facade, domain, application, infrastructure, interface
cargo build                        # ✅ 251 s cold, straight from crates.io — no patch, no git
cargo test                         # ✅ 18 s
seiva lint                         # ✅ the fitness function: refuses forbidden dependencies between layers
seiva openapi                      # ✅ prints this project's OpenAPI 3.1, read from its own facades
seiva start                        # ✅ serves on 127.0.0.1:8080 (hot-reload when `cargo watch` is there)
```

With the server up, `GET /health/live` and `GET /health/ready` answer `200`,
`GET /openapi.json` answers `200` with `openapi: 3.1.0`, and `/docs`, `/redoc` and
`/scalar` are the interactive references. `GET /v1/notes` answers `401`
`problem+json`: the guard denies by default, and nothing has authenticated yet. Add
`-H "Authorization: Bearer $(seiva token)"` to the `curl` and it answers `200`: a server
run by `seiva start` trusts the token of this project
([ADR 0059](adr/0059-development-token.md)). The published 0.4.0 does not have it yet.

`seiva openapi`, `seiva routes` and `seiva proto` build the project and run its
composition root to read **its own** facades, so the first of them pays for a
build; after the `cargo build` above, each answers in about a second.

The timings were measured on 2026-12-15, on one machine: read them as an order of
magnitude, not a benchmark. Most of the first build's 251 s is fetching and
compiling the dependency tree — a rebuild with the registry already cached takes
87 s, and **64 of those 87 s are `aws-lc-sys`**, the C crypto library behind the
backend that `jsonwebtoken` 10 requires a project to choose and that Seiva pins
to `aws_lc_rs`. It is compiled once and then cached.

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
  route with no principal answers `401`, never admits.
- **Per-tenant ownership** (`Principal::require_owns`) for object-level
  authorization (BOLA).
- **Two shapes for a module**: five crates, or five layers in one crate
  (`--shape lite`, on `main` and not in 0.4.0).
- **Security headers** by default (CSP, HSTS, `nosniff`, `X-Frame-Options`) and
  **CORS** by explicit allowlist.
- **Rate limiting** per client, with `Retry-After`.
- **Login lockout** (`seiva::auth::LoginThrottle`) and **Argon2id** hashing.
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
| Per-crate maturity labels for the workspace | ⏳ not settled |

## Further reading

- [`quickstart.md`](quickstart.md) — the step-by-step start.
- [`architecture.md`](architecture.md) — the five layers, the ports and the fitness functions.
- [`cheatsheet`](reference/cheatsheet.md) — every command, and what changed since 0.4.0.
- [`progress.md`](progress.md) — the engineering log, phase by phase. It is kept
  in Portuguese.
