# Seiva documentation

<div class="seiva-hero" markdown>
# Delonix Seiva
A Rust backend framework for robust, high-criticality systems — **ergonomic
request handling** and **batteries included**, delivered as a single, compiled,
no-GC binary. Your handlers are plain `async fn`; a module owns its data and
exposes **one machine-readable contract**, and from it Seiva *derives* the HTTP
routes, the interactive API docs, the permission checks and the gRPC service —
so you write behaviour, not boilerplate.
</div>

> **New here?** Read [Seiva at a glance](getting-started/seiva-at-a-glance.md),
> then the [Quick install guide](getting-started/quick-install.md). Coming from
> a dynamic framework? Start with [your first day](first-day.md). Want to build something end
> to end? The [tutorial](getting-started/shop/part-1-the-modular-monolith.md)
> builds a five-module shop as a monolith and then gives a module its own microservice.

!!! note "This site follows `main`"
    Some of what it describes may be newer than the release on crates.io: it is under
    **Unreleased** in the [CHANGELOG](https://github.com/ngolacloud/seiva/blob/main/CHANGELOG.md). To
    use it today, install the CLI from a checkout ([quick install](getting-started/quick-install.md)).

## Why Seiva

<div class="grid cards" markdown>

-   :material-flash: **Async by default**

    Handlers are native `async fn` on a multi-threaded Tokio runtime — a
    familiar async mental model, with no GC and no event-loop surprises.

-   :material-file-document-check: **Docs you never write**

    Every service serves `/openapi.json` and interactive **Swagger UI** (`/docs`),
    **ReDoc** (`/redoc`) and **Scalar** (`/scalar`) out of the box, generated from
    the contract. No annotations, no spec to maintain.

-   :material-shield-lock: **Secure and typed end to end**

    Deny-by-default permissions per method, RFC 9457 problems, and DTOs whose real
    fields are published to OpenAPI — the compiler keeps the wire honest.

-   :material-arrange-send-backward: **Monolith *or* microservices**

    Start as one modular binary; promote any module to its own service with
    `seiva service add` when you need to — the same code, a deployment knob.

</div>

## How the documentation is organized

This documentation is organized in four modes — the
[Diátaxis](https://diataxis.fr) model — because it keeps *learning* separate from
*looking up*. (See [the structure map](STRUCTURE.md) for how the sections fit
together.)

<div class="grid cards" markdown>

-   :material-school: **[Tutorials](getting-started/index.md)**

    ---

    Learning-oriented, hand-held lessons that take you from an empty checkout to
    a running, authenticated, packaged service.

    [:octicons-arrow-right-24: Start the tutorial](getting-started/shop/part-1-the-modular-monolith.md)

-   :material-book-open-variant: **[Topic guides](topics/index.md)**

    ---

    Understanding-oriented discussions of each layer: the data layer, the
    transport, validation, identity, security, observability, events.

    [:octicons-arrow-right-24: Using Seiva](topics/index.md)

-   :material-file-document-multiple: **[Reference](reference/index.md)**

    ---

    Information-oriented, exhaustive descriptions of the CLI, the settings, the
    contract descriptor and the crates.

    [:octicons-arrow-right-24: Look it up](reference/index.md)

-   :material-wrench: **[How-to guides](howto/index.md)**

    ---

    Task-oriented recipes for specific problems: add a module, keep its data in
    Postgres, deploy distroless.

    [:octicons-arrow-right-24: Recipes](howto/index.md)

</div>

### Highlights

<div class="grid cards" markdown>

-   :material-sitemap: **[Architecture](architecture.md)**

    ---

    The layers, the facade contract, and the transports generated from it.

-   :material-speedometer: **[Benchmarks](benchmarks.md)**

    ---

    Measured throughput and latency on the production path, against interpreted
    stacks.

</div>

## Getting started

- [Seiva at a glance](getting-started/seiva-at-a-glance.md)
- [Quick install guide](getting-started/quick-install.md) · the fuller
  [quickstart](quickstart.md)
- The tutorial: [1 · A modular monolith](getting-started/shop/part-1-the-modular-monolith.md)
  → [2 · Contracts](getting-started/shop/part-2-modules-own-their-data.md)
  → [3 · Events](getting-started/shop/part-3-events-between-modules.md)
  → [4 · Data layer](getting-started/shop/part-4-the-data-layer.md)
  → [5 · Authorization](getting-started/shop/part-5-authorization.md)
  → [8 · Testing](getting-started/shop/part-8-testing.md)
  → [9 · Monolith to microservices](getting-started/shop/part-9-monolith-to-microservices.md)
  ([all eleven parts](getting-started/shop/index.md))
- [Coming from a dynamic framework](first-day.md)

## The layers (topic guides)

One guide per concern a backend has to solve:

| What you need | Guide |
| --- | --- |
| Store and query data | [The data layer](topics/data-layer/index.md) |
| Expose HTTP & gRPC | [The transport layer](topics/transport/index.md) |
| Validate incoming data | [Validation and DTOs](topics/validation.md) |
| Document the API | [API documents (OpenAPI / docs UI / proto)](topics/api-documents.md) |
| Authenticate & authorize | [Authentication](topics/authentication.md) · [Authorization](topics/authorization.md) |
| Harden by default | [Security](topics/security.md) |
| See what's happening | [Observability](topics/observability.md) |
| React to events & run work | [Messaging & events](topics/messaging-and-events.md) · [Background workers](topics/background-workers.md) · [Durable jobs](topics/durable-jobs.md) |
| Store files | [Object storage](topics/object-storage.md) |
| Push to browsers | [Real time](topics/real-time.md) |
| Tell a user something | [Notifications](topics/notifications.md) · [Sending email](topics/sending-email.md) |
| Call other services safely | [Outbound HTTP and webhooks](topics/outbound-http.md) |
| Use language models | [Language models](topics/language-models.md) · [Agents](topics/agents.md) · [Retrieval](topics/retrieval.md) |
| Separate reads from writes | [CQRS dispatch](topics/cqrs.md) |
| Test without a server or DB | [Testing](topics/testing.md) |
| Configure for production | [Configuration](topics/configuration.md) |
| Run fast & cloud-native | [Performance & cloud-native](topics/performance.md) |

## Reference

- [The `seiva` CLI](reference/cli.md) · [CLI cheatsheet](reference/cheatsheet.md)
- [Settings and environment](reference/settings.md)
- [The contract descriptor](reference/contract-descriptor.md) ·
  [Wire schema](reference/wire-schema.md)
- [The crates](reference/crates/index.md)

## The Seiva project

- [Architecture](architecture.md) and the [design internals](internals/index.md)
- [Architecture Decision Records](internals/adrs.md) (the [`adr/`](adr/0001-seiva-foundations.md) directory)
- [FAQ](faq/index.md) · [Glossary](glossary.md)
- [Competitive landscape](competitive-landscape.md) and the [roadmap](roadmap.md)
- [Release notes](releases/index.md) and the [engineering log](progress.md)
- [Publishing status](publishing.md) · [Contributing](internals/contributing.md)

---

*This documentation follows the [Diátaxis](https://diataxis.fr) model.
What is built and what is not is tracked in [progress.md](progress.md) and the ADRs.*
