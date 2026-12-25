# seiva-events

> **This crate is retired.** `0.4.1` is its last release, with the same code as `0.4.0`.
> It is now the module `seiva::events` of
> [`seiva`](https://crates.io/crates/seiva):
>
> ```toml
> seiva = { version = "0.6", features = ["events"] }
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

In-process event bus for Delonix Seiva: a subscriber registry and an inbox-deduplicating dispatcher, the in-process twin of the broker drain (ADR 0021). DORM-free.
