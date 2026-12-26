//! The `webhook-delivery-service` binary: run the ADR 0033 webhook delivery
//! path as a service.
//!
//! It reads a [`DormConfig`](seiva_persistence::dorm::DormConfig) and
//! [`DeliverySettings`](webhook_delivery_service::DeliverySettings) from the environment,
//! installs a Ctrl-C + `SIGTERM` shutdown, composes the DORM ledger + the reqwest
//! sender + the configured signing secrets, and drains the delivery ledger on the
//! shared worker loop until a signal arrives.
//!
//! # Environment
//!
//! DORM (from [`webhook_delivery_service::dorm_config_from_env`]): `DORM_DSN` (required),
//! `DORM_CURSOR_KEY` (required), `DORM_REPLICAS`, `DORM_SCHEMA`, `DORM_POOL_MAX`.
//!
//! Worker (from [`webhook_delivery_service::delivery_settings_from_env`]):
//! `SEIVA_DELIVERY_INTERVAL_MS`, `SEIVA_DELIVERY_DRAIN_AT`.
//!
//! Secrets (from [`webhook_delivery_service::secrets_from_env`]): `SEIVA_WEBHOOK_SECRETS` as
//! `sub1=whsec_a,sub2=whsec_b`.

#![forbid(unsafe_code)]

use webhook_delivery_service::{
    delivery_settings_from_env, dorm_config_from_env, os_shutdown, run_service, secrets_from_env,
};

#[tokio::main(flavor = "multi_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing::info!(target: "webhook_delivery_service", "starting the webhook delivery worker");

    let dorm = dorm_config_from_env()?;
    let settings = delivery_settings_from_env()?;
    let secrets = secrets_from_env()?;
    if secrets.is_empty() {
        tracing::warn!(
            target: "webhook_delivery_service",
            "no signing secrets configured ({}); every delivery will fail as an unknown signer",
            webhook_delivery_service::DELIVERY_SECRETS_VAR,
        );
    }

    let report = run_service(dorm, settings, secrets, os_shutdown()).await?;

    tracing::info!(
        target: "webhook_delivery_service",
        passes = report.passes,
        processed = report.processed,
        errors = report.errors,
        "the delivery worker stopped; service shut down cleanly",
    );
    Ok(())
}
