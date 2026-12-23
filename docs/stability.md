# Stability and compatibility

What a Seiva version number promises, and what it does not. Adopting a framework
is a bet on its future, so this page states the terms of that bet rather than
leaving them to be inferred from the changelog.

## Where the project is

Seiva is **pre-1.0**. The public API may change in a minor release, and does.
That is the single most important fact on this page: a `0.x` line is not a
stability promise, and no amount of green CI makes it one.

What is promised pre-1.0 is narrower, and kept:

- **A break is never silent.** Every breaking change appears under
  **Upgrading** in the [CHANGELOG](https://github.com/ngolacloud/seiva/blob/main/CHANGELOG.md),
  with the migration, before it ships.
- **A break raises the minor version.** Under Cargo's rules a `0.x` crate breaks
  by going `0.3 → 0.4`, never `0.3.0 → 0.3.1`. Cargo takes patch upgrades within
  a minor automatically, so shipping a break as a patch would break builds with
  no action by their owners. The 0.4.0 release exists because `JwtAuthenticator::new`
  in `seiva-identity` takes a `jsonwebtoken::jwk::JwkSet` and the crate does not
  re-export `jsonwebtoken`, so moving that dependency to 10.4 changed the type a
  caller has to build. `cargo-semver-checks` reports nothing for a break of that
  shape — the type path is unchanged and only its origin moved — so the minor was
  raised by reading the signature. It was measured, not guessed.
- **The claim is checked wherever a tool can check it.** The `semver` CI job runs
  [`cargo-semver-checks`](https://github.com/obi1kenobi/cargo-semver-checks) on
  every pull request against the commit it targets, so a break in a crate's own
  API cannot land unnoticed. A deliberate break is allowed only by the
  `semver-breaking` label, which is the record that it was decided. What the tool
  does not see is the case above — a public dependency's major moving under an
  unchanged signature — so the CHANGELOG, not the tool, is the record of record.

When the 1.0 line opens, and on what criterion, is **not decided**. It is not
promised here by implication: until this page says otherwise, plan around the
`0.x` rules above.

## What each version number means

| Change | Pre-1.0 (today) | From 1.0 |
| --- | --- | --- |
| Breaking API change | minor (`0.3 → 0.4`) | major |
| New API, no break | patch or minor | minor |
| Fix with no API change | patch | patch |
| Raising the MSRV | minor | minor (see below) |

The crates version and release **together** on one line. A fix in one crate
bumps them all, so `seiva-http = "0.4"` and `seiva-server = "0.4"` are always a
matched set and never resolve to a pair that was not tested together.

## The surface that is held stable on purpose

`seiva-ports` — the trait-only boundary a module's `application` layer codes
against (`UnitOfWork`, `IdGenerator`, `EventPublisher`, `Clock`,
`IdempotencyStore`, `AuditSink`, `RateLimitStore`) — is kept SemVer-stable by
policy, more tightly than the rest. It is the crate your own use cases name, so
churn in it churns your whole codebase. Breaking it is a deliberate, documented
decision, not a side effect of a change somewhere else.

This is also what makes the data layer a choice rather than a coupling: your
adapter implements traits from `seiva-ports`, so it survives changes to the
transport, the CLI or the adapters shipped alongside it.

## Experimental surfaces

**DORM**, the optional data layer behind the `dorm` cargo feature, is
**experimental and not proven in production** ([ADR 0030](adr/0030-pluggable-data-layer.md), superseded by
[ADR 0056](adr/0056-cloud-native-platform-framework.md), which plans to bring it in as
the native `seiva-orm`; not built yet).
It is excluded from the default build; the framework core never depends on it.
Treat its API, its schema DSL and its migrations as subject to change without
the guarantees above.

`seiva project new` scaffolds **sqlx** unless you ask for something else, which
is the production-proven path.

**Thirteen of the fifty-seven crates in the tree have never been published** — the tree
measured 2026-12-23, the registry on 2026-12-15, when it held 35 of them at
`0.4.0`; nine more only wait for the next release — and they carry no compatibility promise at all. What keeps each one off is not the same
thing:

- `seiva-mcp` and `seiva-rag-worker` depend on DORM by **git revision**, which
  crates.io refuses outright.
- `seiva-data-dorm`, `seiva-outbox-relay`, `seiva-data-seaorm` and
  `seiva-controller-test` carry `publish = false`. The first two are the DORM
  boundary; the last is a proof crate for the `#[seiva::controller]` macro, not a
  product.
- `seiva-auth-webauthn`, `seiva-llm-reqwest`, `seiva-rag-pgvector`,
  `seiva-jobs-sqlx`, `seiva-mail-smtp`, `seiva-mail-dns` and `seiva-duckdb` could be published and simply have not
  been. They sit outside the default workspace (an MPL-2.0 dependency and Rust
  1.89 for the first, a heavy HTTP/TLS stack for the second, a Postgres client
  for the next two, `lettre` with its own TLS stack, `hickory-resolver`, and a C++
  build for the last), and each
  builds in a CI job of its own.

One consequence is worth spelling out. `seiva project new --data seaorm` works
and the project builds, because the scaffold only records the layer in
`seiva.toml` — but the reference SeaORM adapter, `seiva-data-seaorm`, cannot be
installed from crates.io, while its sqlx sibling `seiva-data-sqlx` can. Until
that changes, "first-class" in [ADR 0030](adr/0030-pluggable-data-layer.md) means
*in the tree and under CI*, not *on crates.io*.

Per-crate maturity labels for the rest of the workspace are not settled. Until
they are, read every published crate as pre-1.0 under the rules at the top of
this page.

## The minimum supported Rust version

The MSRV is **1.88**, and it is **measured, not chosen**: it is the highest
`rust-version` among the locked dependencies of the default build. The `msrv` CI
job proves it with `cargo +1.88 check --workspace --locked` on every pull
request, so the declared number cannot drift from the real one.

- A `cargo update` that raises the floor turns that job red. The floor then
  moves in a **minor** release, with the reason in the changelog.
- Raising it is never a patch release, and never silent.
- Known exceptions above the floor, because of their own dependencies:
  `seiva-kms`'s `aws` feature and its tests (1.94.1), `seiva-data-sqlx`,
  `seiva-jobs-sqlx` and `seiva-rag-pgvector` (1.94), `seiva-auth-webauthn` (1.89).

Seiva tracks stable Rust. There is no commitment to a fixed number of releases
behind the current stable, because the floor follows the ecosystem rather than a
calendar.

## Deprecation

Pre-1.0, an item that is going away is marked `#[deprecated]` with the
replacement named in the attribute, and kept for **at least one minor release**
before removal. Removal appears under **Upgrading**. Where a one-release window
is impossible — a security fix, or an API that cannot be made safe — the
changelog says so and says why.

## Supported versions

Security fixes go to the **latest minor line only**; today **0.4.x**. There are
no backports to earlier lines, and none are planned pre-1.0. Reporting a
vulnerability: [SECURITY.md](https://github.com/ngolacloud/seiva/blob/main/SECURITY.md).

## Platform support

CI builds and tests on Linux `x86_64`. Seiva is pure Rust over `tokio`, `axum`
and `tower` and is expected to build wherever those do, but macOS, Windows and
other architectures are **not proven by a gate**: a failure there is a valid bug
report, not a regression against a promise.

## Related

- [Release process](internals/release-process.md) · [Changelog](https://github.com/ngolacloud/seiva/blob/main/CHANGELOG.md)
- [Publishing status](publishing.md) · [Roadmap](roadmap.md)

---

*Part of the [Seiva documentation](index.md).*
