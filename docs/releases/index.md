# Release notes

What changed, when. The running engineering log lives in
[progress.md](../progress.md); this page records the per-release summaries.

## 0.8.0 — no lost write reported as a success (2026-12-27)

The four crates are on [crates.io](https://crates.io/crates/seiva) at `0.8.0`.

```toml
seiva = { version = "0.8", features = ["sqlx", "auth"] }
```

- **A lost write on sqlx is an error.** When code ignored the error of a failed statement,
  `SqlxUnitOfWork` answered `Ok` although PostgreSQL had kept nothing.
- **A subscriber that panics no longer stops the outbox.** Its event is retried, then set aside, and the
  next ones are delivered.
- **Only JSON is read as JSON.** A write with a body and another `Content-Type`, or none, gets a `415`.

To move a project from 0.7, run this at its root:

```console
$ cargo install seiva-cli --locked
$ seiva upgrade && cargo update && seiva check
```

`seiva upgrade` does not do these for you:

- **Send `Content-Type: application/json`** from every client that writes. The generated TypeScript client
  already does.
- **Put a statement that may fail in a savepoint**, as
  [transactions](../topics/data-layer/transactions.md) shows, or the whole transaction is an error.
- **`seiva::sqlx` is gone.** Inside a `use seiva::{…}` group, change `sqlx` to `persistence::sqlx`.

The [CHANGELOG](https://github.com/ngolacloud/seiva/blob/main/CHANGELOG.md) has the details.

## 0.7.0 — a native ORM, and production by default (2026-12-26)

The four crates are on [crates.io](https://crates.io/crates/seiva) at `0.7.0`.

```toml
seiva = { version = "0.7", features = ["orm", "auth"] }
```

- **[`seiva::orm`](../dorm/index.md)** is DORM as a module of Seiva, over sqlx and in its
  transactions. It is experimental. The published DORM is gone.
- **One command for the schema.** `seiva schema sync` keeps the schema, the Rust code and the
  migrations equal.
- **A trace crosses the outbox**, from the request to the subscriber of its event.
- **Safer by default.** Refused credentials are limited and logged, and a login no longer says which
  accounts exist.

To move a project from 0.6, run this at its root:

```console
$ cargo install seiva-cli --locked
$ seiva upgrade && cargo update && seiva check
```

Two defaults changed, and `seiva upgrade` does not set them for you:

- **Without `APP_ENV` a service runs as `production`.** For a plain `cargo run`, set
  `APP_ENV=development`; `seiva start` does it for you.
- **`/docs`, `/redoc`, `/scalar` and `/openapi.json` answer `404` in production.** Set
  `SEIVA_EXPOSE_DOCS=true` to publish them.

A project with `data/dorm.schema` has [steps of its own](../howto/switch-to-dorm.md#from-the-published-dorm).
The [CHANGELOG](https://github.com/ngolacloud/seiva/blob/main/CHANGELOG.md) has the details.

## 0.6.0 — one framework, four crates (2026-12-25)

[crates.io](https://crates.io/crates/seiva) has four Seiva crates at `0.6.0`: `seiva`,
`seiva-core`, `seiva-macros` and `seiva-cli`. The other `seiva-*` crates are now modules of
`seiva`, and you turn on what you need with a feature
([ADR 0061](../adr/0061-four-published-crates.md)).

```toml
seiva = { version = "0.6", features = ["sqlx", "auth"] }
```

To move a project from 0.4 or 0.5, run this at its root:

```console
$ cargo install seiva-cli --locked
$ seiva upgrade && cargo update && seiva check
```

`seiva upgrade` replaces the old crates, moves the paths in the code and lists what it did
not change. The old crates stay on crates.io, with `0.4.1` as their last release, so a project that does not
upgrade still builds.

`0.5.0` and `0.5.1` were released on GitHub only, so from 0.4 this release brings their
changes too. The [cheatsheet](../reference/cheatsheet.md) lists them, and the
[CHANGELOG](https://github.com/ngolacloud/seiva/blob/main/CHANGELOG.md) has the details.

## 0.4.0 — the framework installs from the registry (2026-12-15)

Thirty-five crates on [crates.io](https://crates.io/crates/seiva) at `0.4.0`,
`seiva-cli` among them: the CLI now installs from the registry instead of from git.

```toml
seiva = "0.4"
```

```console
$ cargo install seiva-cli --locked
```

**The umbrella crate is `seiva`.** It was published for `0.1.0` as
`delonix-seiva`; that name was renamed (commit `fbad8d5`) and its single version
is **yanked**, so the old dependency line no longer resolves. crates.io does not
redirect, so a reader who lands on the old name sees only that it was yanked.

### Why the minor moved

Pre-1.0 a break moves `0.3 → 0.4` ([stability](../stability.md)), and this release
has one: `seiva-identity` now builds on `jsonwebtoken` 10.4 instead of 9, so
`JwtAuthenticator::new` takes that crate's `JwkSet`. A caller that parses its JWKS
with `jsonwebtoken` 9 and passes the result no longer compiles; move that
dependency to `10.4` as well. `JwtAuthenticator::from_jwks_json` takes a string and
is unaffected, and a project that never builds a `JwkSet` itself moves to `0.4`
without touching a line.

`cargo-semver-checks` does **not** report this break: the type's path is unchanged
and only its origin moved. That is why the CHANGELOG, not the tool, is the record
of record for it.

### Security

`jsonwebtoken` 9.3.1 carries
[GHSA-h395-gr6q-cpjc](https://github.com/advisories/GHSA-h395-gr6q-cpjc), a type
confusion that can bypass authorization, fixed in 10.3.0 — and the crate that
validates every Bearer depended on it. `cargo deny` never saw it: RustSec has no
entry, and it surfaced through the GitHub advisory database. From 10.x the crypto
backend is a required choice and the crate no longer bundles `ring`; Seiva picks
**`aws_lc_rs`**. The pure-Rust alternative, `rust_crypto`, pulls `rsa 0.9.10` with
RUSTSEC-2023-0071 (Marvin, key recovery through a timing side-channel) against
exactly the RSA path a JWT verifier uses.

That backend is also the release's main build cost. Measured on a clean checkout
with a warm registry, `aws-lc-sys` is **63.8 s of a generated project's 86.6 s
build** — 74 % of it.

### Fixed — the first hour of a new project

Most of this release is the CLI and the scaffold telling the truth:

- A **route-prefix collision** now fails the boot naming the facades that collide
  (`Account` and `Accounts` both give `accounts`), instead of panicking inside
  axum with a message that names neither module nor cause. The guard that existed
  for this could never run: it lived where the router arrives already built.
- `seiva upgrade` left a `[patch.crates-io]` pointing at a framework checkout that
  was gone, so a project upgraded away from a local checkout reported `done.` and
  then failed to build.
- `seiva routes`, `seiva openapi` and `seiva proto` **hung for ever in three of the
  four project kinds**: only an `api` composition root answers `SEIVA_EMIT`, so in
  a `worker`, `gateway` or `event` project they built the binary and waited on a
  loop that never returns. They now refuse and say why.
- `seiva module new` accepted a name whose route prefix was taken and **silently
  overwrote an existing module**. Both are refused before any write.
- `seiva start` spent a whole build to discover the address was taken; it now
  measures the address first and names what holds it.
- `seiva db` let the adapter's own tool speak for Seiva, advising a flag that
  `seiva db init` itself rejects.

### Measured walkthrough

[The first day](../first-day.md) was re-measured against this release on a clean
`CARGO_HOME`, with the CLI installed from crates.io: install 66 s, `cargo build`
251 s cold, `cargo test` 18 s, and the server ready 4 s after `seiva start`, with
`/v1/notes` answering `403 application/problem+json` to an unauthenticated call.

### Links

- Crate: <https://crates.io/crates/seiva>
- Full changelog: [CHANGELOG](https://github.com/ngolacloud/seiva/blob/main/CHANGELOG.md)
- Source: <https://github.com/ngolacloud/seiva>

> The `0.2.x` and `0.3.0` lines have no summary on this page. The
> [CHANGELOG](https://github.com/ngolacloud/seiva/blob/main/CHANGELOG.md) is their
> record: it carries every release from `0.2.1` on.

## 0.1.0 — first public release (2026-11-05)

> Historical entry, kept as the record of that release. The crate it names,
> `delonix-seiva`, was later renamed `seiva` and its `0.1.0` is **yanked**, so the
> dependency line below no longer resolves — see 0.4.0 above.

The first published cut of the `0.1` line. The framework is wired end to end and
green on CI, and the publishable crates are on
[crates.io](https://crates.io/crates/delonix-seiva) at `0.1.0`, so a generated
project compiles standalone against versioned dependencies.

### Highlights

- **One contract per module.** `#[seiva::facade]` captures a module's method
  signatures into a `FacadeDescriptor`; the HTTP controller (`#[seiva::controller]`
  → axum), the OpenAPI 3.1 document and the gRPC `.proto` are all *generated* from
  it — no reflection, everything known at compile time.
- **Clean Architecture enforced by the crate graph.** Five crates per module
  (`domain`, `application`, `facade`, `infrastructure`, `interface`); the
  dependency rule is imposed by the compiler, not by convention. The application
  layer codes only against the SemVer-stable trait boundary `seiva-ports`.
- **A production- and cluster-ready server.** `seiva-server::serve()` composes the
  router, `/openapi.json`, `/health` (`Starting → Ready → Draining`), graceful
  shutdown (ctrl-c + SIGTERM), a worker host and 12-factor config.
- **Batteries.** Argon2id identity (`seiva-auth`), typed 12-factor config
  (`seiva-config`), Standard Webhooks HMAC (`seiva-webhooks`), CQRS dispatch
  (`seiva-cqrs`), CloudEvents + brokers (`seiva-messaging`), durable idempotency,
  distributed rate limiting (Redis), and an admin console served from the module
  contracts.
- **DORM as the default, optional data layer** behind a gateway, kept out of the
  public workspace so the framework crates build with no private credentials.
- **Scaffold.** `seiva project new` / `seiva module new` emit transport-wired
  modules that compile and answer `POST → 201` out of the box.

### Published crates (crates.io, `0.1.0`)

Thirteen framework crates: `delonix-seiva` (the entrypoint), `seiva-ports`,
`seiva-macros`, `seiva-config`, `seiva-auth`, `seiva-webhooks`, `seiva-cqrs`,
`seiva-openapi`, `seiva-http`, `seiva-server`, `seiva-messaging`,
`seiva-identity` and `seiva-testing`. Add the framework to a project with:

```toml
delonix-seiva = "0.1"
```

The DORM-coupled crates (`seiva-data-dorm`, `seiva-outbox-relay`,
`seiva-rag-worker`, `seiva-mcp`) and the demo-coupled `seiva-cli` / `seiva-grpc`
are `publish = false` by intent; see [publishing](../publishing.md) for the
rationale. `seiva-cli` installs with
`cargo install --git https://github.com/ngolacloud/seiva seiva-cli`.

### Performance

On a 20-core i9-13900H over loopback (measured 2026-11-05, caveats in
[benchmarks](../benchmarks.md)), the Rust server served roughly **3.4× the
throughput of an interpreted Python framework** and **16× that of a Python WSGI
stack** on `GET /health`, and **~4.8× / ~15×** respectively on a validating JSON
`POST`, with a p99 below **0.8 ms** on both endpoints. Re-measure on your own
hardware before quoting a ratio.

### Links

- Crate: <https://crates.io/crates/delonix-seiva>
- API reference (rustdoc): <https://ngolacloud.github.io/seiva/>
- Source: <https://github.com/ngolacloud/seiva>

## Related

- [Engineering log](../progress.md) · [Publishing status](../publishing.md) ·
  [The release process](../internals/release-process.md)

---

*Part of the [Seiva documentation](../index.md), organised by the four Diátaxis
modes (tutorials · topic guides · reference · how-to).*
