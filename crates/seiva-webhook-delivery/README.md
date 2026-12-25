# seiva-webhook-delivery

> **This crate is retired.** `0.4.1` is its last release, with the same code as `0.4.0`.
> It is now the module `seiva::webhooks::delivery` of
> [`seiva`](https://crates.io/crates/seiva):
>
> ```toml
> seiva = { version = "0.6", features = ["webhook-delivery"] }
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

Wire the ADR 0033 webhook delivery engine into the runtime: a seiva-events subscriber that enqueues one delivery per subscription, and the DeliveryEngine::tick job on the shared worker loop. DORM-free, http-client-free.
