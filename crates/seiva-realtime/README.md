# seiva-realtime

> **This crate is retired.** `0.4.1` is its last release, with the same code as `0.4.0`.
> It is now the module `seiva::realtime` of
> [`seiva`](https://crates.io/crates/seiva):
>
> ```toml
> seiva = { version = "0.6", features = ["realtime"] }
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

Delonix Seiva — a first-class, protocol-neutral WebSocket + SSE hub (ADR 0031): sharded topic fan-out, authenticate-before-upgrade with an Origin allowlist, per-connection backpressure, and a multi-pod broadcast bridge. DORM-free; no runtime linked unless a transport feature is enabled.
