# Delonix Seiva

[![crates.io](https://img.shields.io/crates/v/seiva.svg)](https://crates.io/crates/seiva)
[![docs.rs](https://img.shields.io/docsrs/seiva)](https://docs.rs/seiva)
[![CI](https://github.com/ngolacloud/seiva/actions/workflows/ci.yml/badge.svg)](https://github.com/ngolacloud/seiva/actions/workflows/ci.yml)
[![License: MIT OR Apache-2.0](https://img.shields.io/crates/l/seiva.svg)](#license)
[![MSRV 1.88+](https://img.shields.io/badge/MSRV-1.88%2B-blue.svg)](#install)

A Rust backend framework for robust, high-criticality systems — backend only,
ergonomic and batteries-included, a production- and cluster-ready server, and a
**data layer you choose**: sqlx by default, or SeaORM, or the experimental
[DORM](https://github.com/ngolacloud/dorm). Seiva does not wed you to an ORM.

Seiva is part of the Delonix family: **Delonix Engine** (containers and
microVMs), **DORM** (the ORM), and **Delonix Seiva** (this framework).

## What makes Seiva different

- A project is made of **modules that own their data**. There is no business
  code outside a module.
- The **same code** runs as a modular monolith or as a microservice, by
  configuration alone — no rewrite.
- **Clean Architecture that is checked, not hoped for**: every module has five
  layers (`domain`, `application`, `facade`, `infrastructure`, `interface`). By
  default each layer is a crate and the compiler imposes the dependency rule; the
  *lite* shape keeps the five layers in one crate, and `seiva lint` checks the same
  rule. `seiva module reshape` converts between the two.
- One **machine-readable contract per module** (`#[seiva_core::facade]`): the HTTP
  controller, the gRPC `.proto` and the OpenAPI 3.1 document are all generated
  from it — no reflection, all known at compile time.
- Zero trust between modules, even in the same process: every facade method
  declares the permission a caller must hold, and the transport enforces it.
- **The data layer is pluggable, by contract, not by accident.** Your domain and
  application code target `seiva-core`, never an ORM. sqlx is the default adapter
  (the production-proven path), SeaORM is a first-class reference adapter, and DORM
  is an experimental option. Bring the data layer you already run.

## A taste

```rust
// A module's public contract — the single source of truth.
#[seiva_core::facade(version = "v1")]
pub trait Accounts {
    #[requires("accounts.create")]
    async fn create_user(&self, cmd: CreateUser) -> Result<UserDto, UserError>;
}

// Its failures are typed: the variant, not a message, picks the HTTP status.
#[derive(Debug, thiserror::Error)]
pub enum UserError {
    #[error("username already taken")]
    UsernameTaken,
    #[error("an internal error occurred")]
    Internal, // the cause is logged server-side, never sent (OWASP API8)
}

impl From<UserError> for Problem {
    fn from(error: UserError) -> Self {
        let detail = error.to_string();
        match error {
            UserError::UsernameTaken => Problem::conflict(detail), // 409
            UserError::Internal => Problem::internal(detail),      // 500
        }
    }
}
```

From that one trait, Seiva derives a descriptor that drives:

- an **HTTP controller** — `#[seiva::controller]` generates a facade-driven
  `axum` router (`POST /v1/accounts`), guarded by `accounts.create`, that renders
  each `UserError` as an RFC 9457 problem with its own status;
- a **gRPC service** — `seiva proto` renders the proto3 document;
- an **OpenAPI 3.1** document — `seiva openapi`, served live at `/openapi.json`.

```console
$ seiva project new shop && cd shop
$ seiva module new catalog        # scaffolds the five layers, transport-wired
$ seiva start                     # boots the HTTP app, with hot-reload
$ seiva service add catalog       # also deploy it as a microservice, same code
```

See the **[Quickstart](docs/quickstart.md)** to go end to end, and the
**[Architecture guide](docs/architecture.md)** for the layering and every crate's
role.

## Install

Seiva is one crate, **`seiva`**, on **crates.io** (dual MIT/Apache, MSRV 1.88, proven in
CI; the `kms-aws` feature needs 1.94.1 and `sqlx` 1.94). Its default features are the HTTP
server and the worker; everything else is a feature you turn on:

```sh
cargo add seiva                                  # the server
cargo add seiva --features sqlx,auth,jobs        # and what the service needs
cargo add seiva-core                             # the contract and the ports, for the inner layers
cargo add --dev seiva-core --features testing    # the in-memory doubles, for tests
```

This is the shape from 0.6. The release on crates.io today, 0.4.0, still has a crate per
part; `seiva upgrade` moves a project from one to the other.

The **`seiva` CLI** (scaffolds projects/modules, runs the dev loop, lints the
architecture) is on crates.io too:

```sh
cargo install seiva-cli
seiva project new shop && cd shop   # scaffold a project
echo 'source <(seiva completion bash)' >> ~/.bashrc   # TAB completion (zsh/fish: seiva completion --help)
```

Generated projects depend only on `seiva` and `seiva-core`, never on the
CLI. See [docs/publishing.md](docs/publishing.md) for the per-crate publish status.

## Bring your own data layer — sqlx by default, never a requirement

The whole data-layer surface is a set of traits in `seiva-core` (`UnitOfWork`,
`EventPublisher`, `IdGenerator`, `Clock`, `IdempotencyStore`, `AuditSink`,
`RateLimitStore`) plus the repository port each module declares in its own
`domain`. **No ORM type ever crosses that boundary** — so the adapter underneath
is a choice you make at the composition root, not a decision the framework makes
for you:

| Adapter | Feature | You get | You bring |
|---------|---------|---------|-----------|
| **sqlx** (default) | `sqlx` | the ports over `sqlx::Transaction`, a transactional outbox and its relay | your schema + `sqlx migrate` |
| **SeaORM** | `seaorm` | the ports over SeaORM's `transaction()`; a reference adapter, not on crates.io | your entities + `sea-orm-cli` |
| **DORM** (experimental) | `dorm` | migrations, transactional outbox, admin studio, per-module schema — batteries included | nothing; not yet proven in production |

`seiva project new` scaffolds sqlx unless you pass `--data seaorm|dorm|external`.

A scaffolded module starts on an in-memory adapter, so it runs with no database;
[Persist a module](docs/howto/persist-a-module.md) puts it on Postgres.

Already running sqlx or SeaORM in production? Adopting Seiva does not mean
rewriting persistence — implement the ports, keep your schema and queries.
`seiva-core` ships an in-memory adapter that proves the same contract.

[ADR 0056](docs/adr/0056-cloud-native-platform-framework.md) changes where this is
going: DORM is to become Seiva's native ORM, `seiva-orm`. That part is not built;
what you read here is what the code does today.

The framework **core never depends on DORM** — or on any ORM. DORM enters only
through the `seiva-data-dorm` gateway behind the `dorm` feature, and the
dependency is one-way (Seiva → DORM, never the reverse). Everything in this
workspace builds and tests **without** DORM; the DORM-coupled crates are a
separate build (see the architecture guide). DORM itself is public
([ngolacloud/dorm](https://github.com/ngolacloud/dorm), Apache-2.0) and
`dorm-core`/`dorm-outbox` are on crates.io, so that build needs no credentials.

## The workspace at a glance

| Area | Crates |
|------|--------|
| Contract and core | `seiva` (the framework: each capability is a module), `seiva-core` (what a facade and a use case are written against), `seiva-macros` |
| Transports | `seiva` (`http`, `openapi`, `grpc`, `client`, `realtime`) |
| Runtime | `seiva` (`server`, `config`, `worker`, `observability`, `resilience`, `ratelimit`) |
| Data | `seiva` (`sqlx`, `ambient_tx`, `storage`), `seiva-data-seaorm`, `seiva-duckdb` |
| Events and jobs | `seiva` (`events`, `messaging`, `jobs`, `sqlx::jobs`) |
| Identity and security | `seiva` (`identity`, `auth`, `mfa`, `oauth`, `scim`, `kms`, `egress`), `seiva-auth-webauthn` |
| Mail, notifications, webhooks | `seiva` (`mail`, `notifications`, `webhooks`) |
| AI | `seiva` (`llm`, `ai_gateway`, `mcp_server`, `agent`, `rag`, `sqlx::pgvector`) |
| Tooling | `seiva-cli` (the CLI, the scaffold and the lint), `seiva` (`console_admin`) |
| Reference modules | `examples/notes`, `accounts`, `polls`, `shop/*` (one crate per layer) and `bookmarks` (lite) |

[The crates](docs/reference/crates/index.md) describes each one.

The DORM-coupled crates (`seiva-data-dorm`, `seiva-outbox-relay`,
`seiva-rag-worker`, `seiva-mcp`) live in the tree but are excluded from the
default build; they compile against public DORM (crates.io, plus a pinned git
revision for the RAG/MCP companions) in dedicated CI jobs that need no secret.

## Seiva vs other Rust frameworks

Seiva is not another router — `seiva::http` builds *on* one (axum/tower). It sits
where a batteries-included, opinionated framework sits; its closest neighbour is
Loco.rs. An honest comparison (for the FastAPI/Django angle, see
[docs/competitive-landscape.md](docs/competitive-landscape.md)):

| Dimension | axum / actix-web / Poem | Loco.rs | **Seiva** |
| --- | --- | --- | --- |
| Shape | routing + extractors library | Rails-style MVC monolith | modules that own their data |
| Batteries (scaffold, auth, admin, migrations) | ✖ bring your own | ✅ generators, jobs, mailers | ✅ CLI scaffold, auth, admin, migrations |
| Data layer | your choice (unopinionated) | SeaORM (coupled) | **pluggable by contract** — sqlx default, SeaORM adapter, DORM experimental |
| Architecture enforcement | none | convention | **compiler-enforced** 5-layer crate graph, or one crate checked by the fitness lint |
| Monolith ↔ microservice | manual | monolith | **same code, by composition** (`seiva service add`) |
| One contract → HTTP + gRPC + OpenAPI | manual (Poem derives OpenAPI only) | partial | **one facade → all three**, no reflection |
| Throughput on a trivial request ([measured](docs/benchmarks.md), vs bare axum) | Poem 91–102%, actix-web 106–117% | 48–55% | 58–62%; p99 ≈ 0.4 ms at equal load |
| Maturity / ecosystem | ✅ large (axum, actix) | 🟡 growing | ✖ nascent |

**Reach for Seiva** when you want Django/Rails completeness in native Rust, with
Clean Architecture you cannot accidentally violate, module-level zero-trust, and
the freedom to run one binary or many from the same code — without being wedded
to a single ORM. **Reach for plain axum/actix** for a small service where a
router plus a handful of crates is enough. If five crates per module is more
ceremony than a module needs, give that module the lite shape. Seiva trades a steeper start for structure
that holds up in high-criticality systems.

## Status

The framework is wired end to end and green in CI: the facade/controller/CQRS
core, the three transports (HTTP, gRPC, OpenAPI) generated from one descriptor,
the `seiva::server` runtime, the scaffolder, and the reference modules in
`examples/`. Persistence through DORM is proven end to end in CI by the
excluded DORM-coupled crates and `apps/dorm-e2e`; wiring it into the framework's
`dorm` feature is still to come.

The framework is **published on crates.io** (v0.4.0) under a dual
MIT/Apache licence. This is an early release: the API may still change before
1.0, and the ecosystem is nascent — feedback and contributions are welcome (see
[CONTRIBUTING.md](CONTRIBUTING.md)).

This README follows `main`. What the [CHANGELOG](CHANGELOG.md) lists under
`[Unreleased]` — the four crates, the lite shape and `seiva service add` among it — is not in 0.4.0:
until the next release, install the CLI from a checkout with
`cargo install --path crates/seiva-cli`.

Before you bet on it, read what the version number does and does not promise:
**[Stability and compatibility](docs/stability.md)** (what SemVer covers, the
measured MSRV, which surfaces are experimental),
**[Governance](GOVERNANCE.md)** (who decides, and the maintainer count stated
plainly) and **[Security](SECURITY.md)** (how to report a vulnerability, and what
happens next).

See [`docs/adr/`](docs/adr/) for the design decisions and
[`docs/progress.md`](docs/progress.md) for the roadmap state.

## License

Dual-licensed under [MIT](LICENSE-MIT) or [Apache 2.0](LICENSE-APACHE), at your
option.
