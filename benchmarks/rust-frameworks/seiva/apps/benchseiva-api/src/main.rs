//! Composition root for `benchseiva`: the service's `main`. `seiva module new`
//! wires each module's router in at the managed anchor below; keep business
//! logic out.

use axum::Router;
use seiva::http::{router_with_modules, Health};
use seiva::server::{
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
    // is authenticated: guarded routes answer 403, public routes still serve.
    // Chain `.with_api_key(..)` (see `seiva::identity`) to admit API keys too.
    let auth = match auth_from_config(&config) {
        Ok(auth) => auth,
        Err(error) => {
            tracing::error!(%error, "invalid authentication configuration");
            return ExitCode::FAILURE;
        }
    };
    // Module routers are merged here, BEFORE the framework layers wrap them —
    // `router_with_modules` merges then layers, so authn, security headers
    // and the rate limit apply to module routes too. `seiva module new`
    // inserts each module's merge at the anchor below.
    let modules = Router::new();
    // Seed + demo data (ADR 0022): each module loads its `seed/` data on
    // every boot (idempotent upsert); `demo/` loads only when this gate is
    // set — dev, or an explicit SEIVA_LOAD_DEMO.
    let load_demo = config.env.is_development() || std::env::var("SEIVA_LOAD_DEMO").is_ok();
    // `notes`: build the repo, load its seed (idempotent, always), then
    // build the controller over it; load demo through the facade in dev.
    let notes_repo = notes_infrastructure::InMemoryRecordRepository::new();
    let _ = notes_infrastructure::load_seed(&notes_repo).await;
    let notes_controller = notes_interface::NotesController::new(
        notes_repo.clone(),
        notes_infrastructure::CounterIdGenerator::default(),
        notes_infrastructure::DirectUnitOfWork,
        notes_infrastructure::LoggingEventPublisher,
    );
    if load_demo {
        let _ = notes_interface::load_demo(&notes_controller).await;
    }
    let modules = modules.merge(notes_interface::notes_router(notes_controller));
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

    tracing::info!(env = %config.env, http = %config.http_addr, "benchseiva-api starting");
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
            let doc = seiva::openapi::openapi_document(
                seiva::openapi::ApiInfo {
                    title: "benchseiva API".to_string(),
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
                println!("{}", seiva::grpc::proto_document(facade));
            }
            ExitCode::SUCCESS
        }
        other => {
            eprintln!("seiva: unknown SEIVA_EMIT value `{other}` (expected `openapi` or `proto`)");
            ExitCode::FAILURE
        }
    }
}
