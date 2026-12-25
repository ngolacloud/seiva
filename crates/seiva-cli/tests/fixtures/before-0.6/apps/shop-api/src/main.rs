//! Composition root for `shop`: the service's `main`. `seiva module new`
//! wires each module's router in at the managed anchor below; keep business
//! logic out.

use axum::Router;
use seiva_http::{router_with_modules, Health};
use seiva_server::{
    auth_from_config, observability, serve_router_with_drain, shutdown_signal, ServerConfig,
};
use std::process::ExitCode;

#[tokio::main(flavor = "multi_thread")]
async fn main() -> ExitCode {
    // `seiva openapi` / `seiva proto` run this binary with SEIVA_EMIT set to
    // print THIS project's generated contract — from the facades its modules
    // register at link time — and exit, instead of serving. Done before
    // logging so stdout carries only the document.
    if let Ok(kind) = std::env::var("SEIVA_EMIT") {
        return emit_contract(&kind);
    }

    // Structured JSON logs to stdout before anything else.
    observability::init();

    let config = match ServerConfig::from_process_env() {
        Ok(config) => config,
        Err(error) => {
            tracing::error!(%error, "invalid configuration");
            return ExitCode::FAILURE;
        }
    };

    let health = Health::starting();
    // Transport security posture from the environment: secure response
    // headers on, same-origin only (no CORS) until SEIVA_CORS_ALLOWED_ORIGINS
    // lists origins; rate limit, trusted proxy and docs from their SEIVA_* vars.
    let security = config.security.clone();
    // Bearer JWTs are verified when SEIVA_OIDC_JWKS_FILE / _ISSUER / _AUDIENCE
    // are set (a missing or malformed key set fails the boot). Unset, no caller
    // is authenticated: guarded routes answer 401, public routes still serve.
    // Chain `.with_api_key(..)` (see `seiva-identity`) to admit API keys too.
    let auth = match auth_from_config(&config) {
        Ok(auth) => auth,
        Err(error) => {
            tracing::error!(%error, "invalid authentication configuration");
            return ExitCode::FAILURE;
        }
    };
    // Two facades that mount on the same `(version, resource)` make the
    // `Router::merge` calls below panic as the modules go in — before any
    // serve function sees the router — so the check belongs HERE, ahead of
    // the merges, and it names the facades that collide.
    if let Some(report) = seiva_http::route_collision_report() {
        tracing::error!("seiva: {report}");
        return ExitCode::FAILURE;
    }
    // Module routers are merged here, BEFORE the framework layers wrap them —
    // `router_with_modules` merges then layers, so authn, security headers
    // and the rate limit apply to module routes too. `seiva module new`
    // inserts each module's merge at the anchor below.
    let modules = Router::new();
    // Seed + demo data (ADR 0022): each module loads its `seed/` data on
    // every boot (idempotent upsert); `demo/` loads only when this gate is
    // set — dev, or an explicit SEIVA_LOAD_DEMO.
    let load_demo = config.env.is_development() || std::env::var("SEIVA_LOAD_DEMO").is_ok();
    // `bills`: build the repo, load its seed (idempotent, always), then
    // build the controller over it; load demo through the facade in dev.
    // The database of the modules that persist (ADR 0060). `seiva db migrate` creates
    // its tables.
    let Ok(dsn) = std::env::var("DATABASE_URL") else {
        tracing::error!("DATABASE_URL is not set: it names the PostgreSQL database");
        return ExitCode::FAILURE;
    };
    tracing::info!("connecting to the database");
    let database = seiva_data_sqlx::SqlxConfig { dsn, pool_max: 10 };
    let pool = match seiva_data_sqlx::connect(&database).await {
        Ok(pool) => pool,
        Err(error) => {
            tracing::error!(%error, "cannot reach the database");
            return ExitCode::FAILURE;
        }
    };
    // Delivers the events the use cases leave in the outbox. Register here what reacts
    // to one; an event nobody reacts to is marked as delivered.
    let subscribers = seiva_events::SubscriberRegistry::new();
    let relay = seiva_data_sqlx::SqlxOutboxRelay::new(
        pool.clone(),
        env!("CARGO_PKG_NAME"),
        subscribers,
        seiva_events::RelayPolicy::default(),
    );
    let outbox = seiva::worker::WorkerConfig::new("outbox", std::time::Duration::from_millis(500))
        .drain_fast_at(1);
    tokio::spawn(seiva::worker::run_worker(
        outbox,
        seiva_server::shutdown_signal(),
        move || {
            let relay = relay.clone();
            async move { relay.pass().await }
        },
    ));
    let bills_repo = bills_infrastructure::SqlxRecordRepository::new(pool.clone());
    let bills_seeded = seiva_ports::UnitOfWork::transaction(
        &seiva_data_sqlx::SqlxUnitOfWork::new(pool.clone()),
        // seiva:allow-global — reference data, the same for every tenant
        seiva_ports::Scope::Global,
        || async { Ok(bills_infrastructure::load_seed(&bills_repo).await?) },
    )
    .await;
    let bills_seeded = match bills_seeded {
        Ok(seeded) => seeded,
        Err(error) => {
            tracing::error!(%error, "cannot seed `bills`; has `seiva db migrate` run?");
            return ExitCode::FAILURE;
        }
    };
    let bills_controller = bills_interface::BillsController::new(
        bills_repo.clone(),
        bills_infrastructure::UuidGenerator,
        seiva_data_sqlx::SqlxUnitOfWork::new(pool.clone()),
        seiva_data_sqlx::SqlxOutboxPublisher,
    );
    if load_demo && bills_repo.count().await == Ok(bills_seeded) {
        let _ = bills_interface::load_demo(&bills_controller).await;
    }
    let modules = modules.merge(bills_interface::bills_router(bills_controller));
    // `tags`: build the repo, load its seed (idempotent, always), then
    // build the controller over it; load demo through the facade in dev.
    let tags_repo = tags::infrastructure::InMemoryRecordRepository::new();
    let _ = tags::infrastructure::load_seed(&tags_repo).await;
    let tags_controller = tags::interface::TagsController::new(
        tags_repo.clone(),
        tags::infrastructure::CounterIdGenerator::default(),
        tags::infrastructure::DirectUnitOfWork,
        tags::infrastructure::LoggingEventPublisher,
    );
    if load_demo {
        let _ = tags::interface::load_demo(&tags_controller).await;
    }
    let modules = modules.merge(tags::interface::tags_router(tags_controller));
    // seiva:module-merges (managed by the seiva CLI)
    // Optional extensions merge into `modules` HERE — the managed
    // composition point — BEFORE `router_with_modules` wraps everything,
    // so an extension's routes (e.g. the admin console's /admin) get
    // authn (the `Principal` populated), the security headers and the
    // rate limit like any module route. `seiva ext add <name>` inserts
    // each extension's mount at the anchor below — explicit and
    // recompiled, never a silent hook. (Admin console: ADR 0008/0009/0010.)
    // seiva:extensions (managed by the seiva CLI)
    // `seiva db seed` runs this binary with SEIVA_SEED set: the modules above
    // have already applied their seed (and demo, in dev); report and exit
    // before serving, so seeding is a one-shot that never starts the server.
    if std::env::var("SEIVA_SEED").is_ok() {
        let sources = seiva::seed::registered_seeds();
        tracing::info!(sources = sources.len(), "seed/demo sources applied");
        return ExitCode::SUCCESS;
    }
    let app = router_with_modules(health.clone(), &security, auth, modules);

    tracing::info!(env = %config.env, http = %config.http_addr, "shop-api starting");
    // On SIGTERM `/health/ready` turns 503 at once, but the listener keeps
    // serving for SEIVA_SHUTDOWN_DRAIN_SECS (5s outside development) while the
    // orchestrator takes the pod out of rotation; then in-flight requests finish.
    let served = serve_router_with_drain(
        config.http_addr,
        app,
        health,
        config.shutdown_drain,
        shutdown_signal(),
    )
    .await;
    match served {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!(%error, "serve failed");
            ExitCode::FAILURE
        }
    }
}

/// Emits this project's generated contract from the facades linked into this
/// binary (the modules merged above), then exits. Driven by `seiva openapi`.
fn emit_contract(kind: &str) -> ExitCode {
    let facades = seiva::contract::registered_facades();
    match kind {
        "openapi" => {
            let doc = seiva_openapi::openapi_document(
                seiva_openapi::ApiInfo {
                    title: "shop API".to_string(),
                    version: "0.1.0".to_string(),
                },
                &facades,
            );
            match serde_json::to_string_pretty(&doc) {
                Ok(json) => {
                    println!("{json}");
                    ExitCode::SUCCESS
                }
                Err(error) => {
                    eprintln!("seiva: {error}");
                    ExitCode::FAILURE
                }
            }
        }
        "proto" => {
            for facade in &facades {
                println!("{}", seiva_grpc::proto_document(facade));
            }
            ExitCode::SUCCESS
        }
        other => {
            eprintln!("seiva: unknown SEIVA_EMIT value `{other}` (expected `openapi` or `proto`)");
            ExitCode::FAILURE
        }
    }
}
