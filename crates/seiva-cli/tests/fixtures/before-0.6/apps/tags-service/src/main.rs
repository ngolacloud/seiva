//! Standalone service for the `tags` module — its own composition root
//! and `main`. Produced by `seiva module split tags`. It mounts only the
//! `tags` module; the same module still runs inside the monolith
//! (`apps/<project>-api`). Keep business logic out of here.

use axum::Router;
use seiva_http::{router_with_modules, Health};
use seiva_server::{
    auth_from_config, observability, serve_router_with_drain, shutdown_signal, ServerConfig,
};
use std::process::ExitCode;

#[tokio::main(flavor = "multi_thread")]
async fn main() -> ExitCode {
    // `seiva openapi` / `seiva proto` run this binary with SEIVA_EMIT set to
    // print this service's contract (just the `tags` facade) and exit.
    if let Ok(kind) = std::env::var("SEIVA_EMIT") {
        return emit_contract(&kind);
    }

    observability::init();

    let config = match ServerConfig::from_process_env() {
        Ok(config) => config,
        Err(error) => {
            tracing::error!(%error, "invalid configuration");
            return ExitCode::FAILURE;
        }
    };

    let health = Health::starting();
    // Transport security (CORS, trusted proxy, docs, rate limit) from SEIVA_*,
    // and bearer JWTs from SEIVA_OIDC_* when set (a bad JWKS file fails the boot).
    let security = config.security.clone();
    let auth = match auth_from_config(&config) {
        Ok(auth) => auth,
        Err(error) => {
            tracing::error!(%error, "invalid authentication configuration");
            return ExitCode::FAILURE;
        }
    };
    // Seed + demo (ADR 0022): load `tags`'s seed (idempotent upsert)
    // on every boot, and its demo through the facade only in dev.
    let load_demo = config.env.is_development() || std::env::var("SEIVA_LOAD_DEMO").is_ok();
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
    // This service mounts ONLY the `tags` module (in-memory adapters).
    let modules = Router::new().merge(tags::interface::tags_router(tags_controller));
    if std::env::var("SEIVA_SEED").is_ok() {
        tracing::info!(
            sources = seiva::seed::registered_seeds().len(),
            "seed/demo applied"
        );
        return ExitCode::SUCCESS;
    }
    let app = router_with_modules(health.clone(), &security, auth, modules);

    tracing::info!(env = %config.env, http = %config.http_addr, "tags-service starting");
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

/// Emits this service's contract from the `tags` facade, then exits.
fn emit_contract(kind: &str) -> ExitCode {
    let facades = seiva::contract::registered_facades();
    match kind {
        "openapi" => {
            let doc = seiva_openapi::openapi_document(
                seiva_openapi::ApiInfo {
                    title: "tags service API".to_string(),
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
            eprintln!("seiva: unknown SEIVA_EMIT kind `{other}`");
            ExitCode::FAILURE
        }
    }
}
