# Contributing to Delonix Seiva

Thank you for considering a contribution. Seiva is a Rust backend framework for
robust, high-criticality systems; it is young, and thoughtful contributions —
from a typo fix to a new adapter — are genuinely welcome.

This guide is short on purpose. The CI gate is the source of truth for whether a
change is ready; everything below just helps you get there.

## Ground rules

- Be respectful. This project follows the [Code of Conduct](CODE_OF_CONDUCT.md).
- Open an issue before a large change. For a new architectural pattern, boundary
  or public contract, we write an [ADR](docs/adr/) first (see the
  `seiva-community-adr` discipline) — propose it in the issue.
- Keep the DORM boundary intact in a change made today: the framework core never
  depends on DORM, which enters only through the `seiva-persistence` gateway behind the
  `dorm` feature. [ADR 0056](docs/adr/0056-cloud-native-platform-framework.md) redraws
  this boundary, and that part is not built yet. See [CLAUDE.md](CLAUDE.md) and the
  architecture guide.

## Getting started

```sh
git clone https://github.com/ngolacloud/seiva
cd seiva
cargo build --workspace            # DORM-free; needs no database or credentials
cargo run -p seiva-cli --bin seiva -- doctor
```

Rust **1.88 or newer** (the MSRV, which the `msrv` CI job checks; the
`kms-aws` feature of `seiva` and its tests need 1.94.1). The default build is
DORM-free, so you need no PostgreSQL instance and no DORM to work on the core.

## The checks that must pass

Run these before opening a PR — they are exactly what CI (`.github/workflows/ci.yml`)
enforces:

```sh
cargo fmt --all --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test --workspace
cargo deny check                   # supply-chain / licence / advisories gate
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --workspace --document-private-items
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps -p seiva-cli --bin seiva --document-private-items
```

### SemVer

Every pull request also runs `cargo semver-checks` against the commit it targets
(`.github/workflows/semver.yml`). An addition passes; a breaking change to a
published crate's public API fails the check. Run it locally with:

```sh
cargo semver-checks --workspace --baseline-rev origin/main --release-type minor
```

When a break is deliberate, add the **`semver-breaking`** label to the PR (the
check then reports the break instead of failing) and describe the migration under
`### Upgrading` in the CHANGELOG. While the project is pre-1.0, the release that
ships a break bumps the minor version (`0.2.x` → `0.3.0`), never the patch.

If you change `seiva::http`, `seiva::openapi` or the CLI, also run the
developer-experience parity checklist; if you touch `seiva::http`, `seiva::auth`
or `seiva::webhooks`, run the OWASP security review. Both live as project skills
in `.claude/skills/`.

## Commits and pull requests

- **Conventional Commits** for subjects (`feat:`, `fix:`, `docs:`, `refactor:`,
  `test:`, `chore:`). Portuguese or English subjects are both fine.
- Branch for your work; `main` is the integration branch (trunk-based, merged via
  PR). Keep PRs focused — one concern per PR reviews faster.
- Describe *what* changed and *why*. Link the issue. If behaviour changed, say how
  you verified it (a test, a reproducible run).
- Add or update a `CHANGELOG.md` entry under `## [Unreleased]` for user-visible
  changes.

## Adding a module or example

A module has **five layers** (`domain`, `application`, `facade`,
`infrastructure`, `interface`). By default each one is a crate: copy the shape from
`examples/notes` or `examples/accounts`. A small module can keep the five as modules
of one crate, the *lite* shape: copy `examples/bookmarks`. Either way, add the crates
to the root `Cargo.toml` `members`, and run `seiva lint` (the architecture fitness
functions) before pushing.

## Reporting bugs and requesting features

Use the issue templates. A good bug report includes the Seiva version (or commit),
the Rust version (`rustc --version`), what you expected, what happened, and a
minimal reproduction.

## How the project is run

Who decides what, how a decision is recorded, and the maintainer count:
[GOVERNANCE.md](GOVERNANCE.md). What a version number promises:
[Stability and compatibility](docs/stability.md). A vulnerability goes to
[SECURITY.md](SECURITY.md), never to a public issue or pull request.

## Licence

By contributing, you agree that your contributions are licensed under the same
dual **MIT OR Apache-2.0** terms as the project.
