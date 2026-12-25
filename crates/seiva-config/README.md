# seiva-config

> **This crate is retired.** `0.4.1` is its last release, with the same code as `0.4.0`.
> It is now the module `seiva::config` of
> [`seiva`](https://crates.io/crates/seiva):
>
> ```toml
> seiva = "0.6"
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

Typed, 12-factor (environment-variable) configuration for the Delonix Seiva framework, validated at startup, with a production-safety guard against development shortcuts. Data-layer-free, std-only.
