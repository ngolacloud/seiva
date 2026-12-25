# Quick install guide

## Prerequisites

A recent stable Rust toolchain. You can manage it with `rustup` and Cargo, or
with [**`dx`**](https://ngolacloud.github.io/dx/) — Delonix's UV-style Rust
package manager, fully Cargo-compatible (it drives `cargo`/`rustc` under the
hood). This guide shows both; pick one. A database is optional — a scaffolded
project runs in memory until you connect one.

## Install the CLI

The `seiva` CLI is a global tool, so install it with Cargo — it is published on
crates.io, and a checkout installs the same binary:

```console
$ cargo install seiva-cli                     # from a checkout: cargo install --path crates/seiva-cli
$ seiva --version
```

> **Using `dx`?** `dx` is the *project* package manager (it drives your build and
> dependencies — see below). To pin `seiva` as a project-local, offline tool
> instead of a global install, use `dx tool install --path crates/seiva-cli` and
> run it with `dx tool run seiva …`.

!!! note "This site follows `main`"
    crates.io has the latest release. What these pages describe and it does not have yet is
    under **Unreleased** in the [CHANGELOG](https://github.com/ngolacloud/seiva/blob/main/CHANGELOG.md);
    to use it today, install the CLI from a checkout.

## Create and run a project

```console
$ seiva project new demo
$ cd demo
$ seiva module new notes       # a module, auto-wired into the composition root
$ seiva start                  # run it (hot-reloads when cargo-watch is installed)
```

The service serves `/health/live`, `/health/ready`, `/openapi.json`, the interactive docs
(`/docs` = Swagger UI, `/redoc` = ReDoc, `/scalar` = Scalar) and the module's
`POST /v1/notes`. (`/admin` is an optional extension — see
[API documents](../topics/api-documents.md); the base returns `404` for it.)
`seiva doctor` checks the toolchain, the project's data layer and the tools it needs.

## Verify

```console
$ seiva openapi | grep '/v1/notes'      # the project's own contract
```

Then open <http://localhost:8080/docs> for the Swagger UI, where you can try the
`POST /v1/notes` call against the running service.

## Next

Follow the [tutorial](shop/part-1-the-modular-monolith.md), or if you come from
a dynamic framework start with [your first day](../first-day.md). The fuller
walk-through is the [quickstart](../quickstart.md).

---

*Part of the [Seiva documentation](../index.md).*
