# seiva-observability

> **This crate is retired.** `0.4.1` is its last release, with the same code as `0.4.0`.
> It is now the module `seiva::observability` of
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

Delonix Seiva — native observability (ADR 0027): opt-in Prometheus /metrics exporter and OpenTelemetry OTLP tracing, wired at the composition root. DORM-free.
