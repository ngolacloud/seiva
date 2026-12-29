# API documents: OpenAPI, the docs UIs, clients, admin and proto

Seiva is API-first: instead of rendering HTML templates, it **generates the
API's own documents** from the facade contracts — no hand-maintained spec, no
per-handler annotations. The `async fn` on the facade *is* the source: its
request DTO, its response DTO and its permission become the path, the schemas
and the security requirement. The result is interactive docs you never wrote —
delivered from a compiled contract.

## OpenAPI 3.1 (`/openapi.json`)

Outside production, a running service serves `GET /openapi.json`, generated from **every facade
linked into the binary** via the link-time inventory (no central list — OWASP
API9). It is *faithful*: a write body is the DTO directly (no `{cmd:…}` envelope),
and each DTO's real fields come from its `WireSchema` derive — not an opaque
placeholder (ADR 0007). Guarded operations carry `x-seiva-requires` and a bearer
security scheme.

Offline, the CLI prints the project's document:

```console
$ seiva openapi            # builds+runs the project, emits its OpenAPI; --compact for one line
```

Inside a project this documents *your* modules (via `SEIVA_EMIT=openapi` on the
composition root). Outside a project it exits with an error. Commit the output as
`openapi.json` and `seiva check` fails when the facades no longer match it.

## A typed client (`seiva client generate`)

```console
$ seiva client generate            # client/api.ts, from the same document
```

One TypeScript file with no dependencies: a type per schema and a method per
operation. `--lang rust` writes the same in Rust. See [the CLI](../reference/cli.md).

## The interactive docs UIs (`/docs`, `/redoc`, `/scalar`)

Outside production, a running service has three interactive reference pages over its own
`/openapi.json` — Swagger UI and ReDoc, plus a bonus
renderer:

| Route      | Renderer     | Notes    |
| ---------- | ------------ | -------- |
| `/docs`    | Swagger UI   |          |
| `/redoc`   | ReDoc        |          |
| `/scalar`  | Scalar       | bonus    |

Reach Swagger UI at `/docs` for the full *Try it out* panel — and you wrote no
spec, no annotations, no page. The viewer bundles load from a CDN; each page sets
its own scoped Content-Security-Policy so the strict `default-src 'none'` of the
data plane does not blank it out, while every API/JSON response keeps that strict
default.

These pages and `/openapi.json` ask for no credential. In development and staging they
are on. In production they answer `404` until you set `SEIVA_EXPOSE_DOCS=true`; `false`
turns them off anywhere. Your routes are not affected.
This is what `config.security` carries: an `HttpSecurity` you build yourself has them on.

## The admin console (`/admin`) — an optional extension

The admin console is **not** part of the base framework (ADR 0008). A plain
Seiva backend answers `404` for `/admin` and carries none of its assets. The
console is a module of `seiva` behind a feature, `console-admin`, that a composition root
opts into explicitly:

```rust
// in your apps/<name>-api composition root, merge into `modules` BEFORE the
// framework layers wrap them (so /admin gets authn, headers and the rate limit):
let modules = seiva::console_admin::mount(modules);
let app = seiva::http::router_with_modules(health, &security, auth, modules);
```

`seiva ext add console-admin` turns on the feature and inserts that line at the
managed anchor for you (ADR 0010).

Once mounted, `GET /admin` is a self-contained console (no CDN, strict
hash-based CSP) that renders each **registered, authorized** resource with its
operations and a try-form per write operation built from the DTO's schema, with
a bearer-token field.

A resource appears only when a module **registers** it with
`seiva::register_admin!` *and* the caller holds its `view` permission —
being in `/openapi.json` is never enough (ADR 0009). The console reads a
server-filtered `GET /admin/registry.json`, so an unauthorized caller sees
neither the resource nor its existence, and takes the contract from
`GET /admin/openapi.json`, which is empty for that caller. So it works in production too; write forms are hidden unless the caller
holds the create/change permission (and the server guard enforces it regardless).
A module that registers nothing stays private to the console.

```rust
// in the module's interface layer (e.g. examples/accounts/interface):
use seiva::admin::{AdminPermissions, AdminResource};
use seiva::register_admin;

register_admin!(AdminResource {
    namespace: "accounts", resource: "accounts", label: "Accounts",
    facade: "Accounts", version: "v1",
    list_fields: &["id", "username"], search_fields: &["username"],
    filters: &[], ordering: &["username"], page_size: 25,
    permissions: AdminPermissions {
        view: "accounts.read", create: "accounts.create", change: "", delete: "",
    },
});
```

It drives the contract's *operations*; to browse or edit data rows, use
your database client. See [Authentication](authentication.md) for how a caller is
identified.

## proto3 (`seiva proto`)

```console
$ seiva proto --out proto       # proto/seiva/notes/v1/notes.proto, one file per facade
$ seiva proto --facade Notes    # one document, to standard output
```

Mirrors `seiva openapi`: inside a project it emits the project's facades as proto
services (`SEIVA_EMIT=proto`). A `.proto` file holds one package and each facade
has its own, so `seiva proto` with no option prints only when the project has a
single facade; with several it exits 64 and names them. Seiva
generates the document, not a gRPC server: build one with `tonic` from the `.proto`,
and map your errors with `seiva::grpc::status` (feature `grpc-tonic`).

## Why it never drifts

Every document here derives from the *same* facade descriptors and `WireSchema` the
server enforces at runtime. There is no second source of truth to keep in sync —
the documents are the contract, generated.

## Related

- [Facades](transport/facades.md) · [Validation](validation.md)
- [Wire schema](../reference/wire-schema.md) · [ADR 0007](../adr/0007-wire-schema-contract-fidelity.md)

---

*Part of the [Seiva documentation](../index.md).*
