# seiva-testing

> **This crate is retired.** `0.4.1` is its last release, with the same code as `0.4.0`.
> It is now the module `seiva_core::testing` of
> [`seiva-core`](https://crates.io/crates/seiva-core):
>
> ```toml
> seiva-core = { version = "0.6", features = ["testing"] }
> ```
>
> To move a whole project from `0.4`, run this at its root:
>
> ```sh
> cargo install seiva-cli --locked
> seiva upgrade --dry-run   # lists the changes and writes nothing
> seiva upgrade
> cargo update
> ```
>
> The [release notes](https://github.com/ngolacloud/seiva/releases/tag/v0.6.0) say what changed.

In-memory reference doubles for the Delonix Seiva core ports (Clock, IdGenerator, EventPublisher, UnitOfWork).
