# The application and the composition root

The **composition root** is `apps/<name>-api` — the service's `main`. It is the
one place that picks concrete adapters and assembles the modules into a running
application. It holds no business logic.

## What `main` does

```rust
#[tokio::main(flavor = "multi_thread")]
async fn main() -> ExitCode {
    observability::init();                            // structured JSON logs
    let config = match ServerConfig::from_process_env() {
        Ok(config) => config,
        Err(error) => { tracing::error!(%error, "invalid configuration"); return ExitCode::FAILURE; }
    };
    let health = Health::starting();
    let security = config.security.clone();           // CORS, rate limit, docs, timeouts
    let auth = match auth_from_config(&config) {      // JWTs, when SEIVA_OIDC_* is set
        Ok(auth) => auth,
        Err(error) => { tracing::error!(%error, "invalid authentication"); return ExitCode::FAILURE; }
    };
    if let Some(report) = seiva::http::route_collision_report() {
        tracing::error!("seiva: {report}");           // two facades on one path
        return ExitCode::FAILURE;
    }
    let modules = Router::new();
    // seiva:module-merges (managed by the seiva CLI)
    // seiva:extensions (managed by the seiva CLI)
    let app = router_with_modules(health.clone(), &security, auth, modules);
    match serve_router_with_drain(
        config.http_addr, app, health, config.shutdown_drain, shutdown_signal(),
    ).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => { tracing::error!(%error, "serve failed"); ExitCode::FAILURE }
    }
}
```

The runtime pieces come from `seiva::server`: the serve loop, 12-factor
[configuration](../configuration.md), [observability](../observability.md), and a
graceful drain on `SIGTERM` (readiness turns `503`, the listener keeps serving for the
drain delay, then in-flight requests finish). The framework surface — `/health/live`,
`/health/ready`, `/openapi.json`, `/docs` — is
assembled by `router_with_modules`. The admin console (`/admin`) is **not** part
of this surface: it is an optional extension (`seiva::console_admin`, ADR 0008) a
composition root mounts explicitly with `seiva::console_admin::mount(modules)`, before
the framework layers.

## Merging modules (auto-wired)

Each module's generated router is merged into `modules` **before** the framework
layers wrap it (the rule in [middleware and layers](middleware-layers.md)). You do
not do this by hand: `seiva module new` inserts the merge (and the module's deps)
at the managed anchors, picking the in-memory adapters:

```rust
let notes_repo = notes_infrastructure::InMemoryRecordRepository::new();
let _ = notes_infrastructure::load_seed(&notes_repo).await;      // seed/, on every boot
let notes_controller = notes_interface::NotesController::new(
    notes_repo.clone(),
    notes_infrastructure::CounterIdGenerator::default(),
    notes_infrastructure::DirectUnitOfWork,
    notes_infrastructure::LoggingEventPublisher,
);
if load_demo {                                                   // demo/, in development
    let _ = notes_interface::load_demo(&notes_controller).await;
}
let modules = modules.merge(notes_interface::notes_router(notes_controller));
```

A lite module is one crate, so its paths are `notes::interface::…` and
`notes::infrastructure::…`; the rest is the same.

To persist, connect a pool and swap these four adapters for your sqlx repository, a real
id generator, `SqlxUnitOfWork` and `SqlxOutboxPublisher` (see
[the data layer](../data-layer/index.md)). Workers, such as the outbox relay, start here
too. The composition root is the only place that names a concrete adapter.

## Emitting contracts

The same binary can print its own contract instead of serving: `SEIVA_EMIT=openapi`
(or `proto`) makes it emit the document from its linked modules and exit — which is
how `seiva openapi`/`seiva proto` document *your* project (see
[API documents](../api-documents.md)).

## Related

- [Middleware and layers](middleware-layers.md) · [Configuration](../configuration.md)
- [Controllers and routing](controllers-and-routing.md) · [Observability](../observability.md)

---

*Part of the [Seiva documentation](../../index.md).*
