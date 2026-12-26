//! The PostgreSQL ledger of outgoing webhooks (ADR 0033).

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::webhooks::delivery::{
    ClaimToken, Delivery, DeliveryId, DeliveryLedger, DeliveryStatus, DeliveryUpdate, LedgerError,
    LedgerResult, NewDelivery,
};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use seiva_core::ports::Scope;
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};

use crate::persistence::sqlx::with_current_tx;

/// The DDL for the delivery table (`seiva_webhook_deliveries`) and the index that finds
/// what is due. Running it twice is a no-op, and it brings up to date a table that an
/// earlier version, or the retired `seiva_persistence::dorm`, created.
#[must_use]
pub fn delivery_migrations() -> Vec<String> {
    [
        "CREATE TABLE IF NOT EXISTS seiva_webhook_deliveries (\
           id text PRIMARY KEY, \
           subscription text NOT NULL, \
           event_id text NOT NULL, \
           endpoint text NOT NULL, \
           payload bytea NOT NULL, \
           tenant text, \
           status text NOT NULL, \
           attempt integer NOT NULL, \
           next_attempt_at timestamptz NOT NULL, \
           lease_until timestamptz NOT NULL, \
           last_http_status integer, \
           last_response_excerpt text, \
           claim_token bigint NOT NULL DEFAULT 0)",
        "CREATE INDEX IF NOT EXISTS seiva_webhook_deliveries_due \
           ON seiva_webhook_deliveries (status, next_attempt_at)",
        "ALTER TABLE seiva_webhook_deliveries \
           ADD COLUMN IF NOT EXISTS claim_token bigint NOT NULL DEFAULT 0",
    ]
    .map(str::to_owned)
    .to_vec()
}

/// The sqlx-backed [`DeliveryLedger`].
///
/// [`enqueue`](DeliveryLedger::enqueue) writes in the ambient
/// [`SqlxUnitOfWork`](crate::persistence::sqlx::SqlxUnitOfWork) transaction and fails outside
/// one: the delivery is owed if, and only if, the change it tells about commits. The other
/// operations belong to the worker and take their own connection. Any number of replicas may
/// drain one table; a row that one of them holds is skipped, never waited for.
///
/// The worker delivers for every tenant, so nothing here filters by the ambient scope: each
/// row carries its own.
#[derive(Clone, Debug)]
pub struct SqlxDeliveryLedger {
    pool: PgPool,
}

impl SqlxDeliveryLedger {
    /// Wraps a [`connect`](crate::persistence::sqlx::connect)-built pool.
    #[must_use]
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

fn backend(error: impl std::fmt::Display) -> LedgerError {
    LedgerError::Backend(error.to_string())
}

/// The `tenant` column: `NULL` is [`Scope::Global`]. A scope this version does not know is
/// refused rather than stored as global.
fn tenant_of(scope: &Scope) -> LedgerResult<Option<String>> {
    match scope {
        Scope::Tenant(tenant) => Ok(Some(tenant.as_str().to_owned())),
        Scope::Global => Ok(None),
        _ => Err(backend("a scope the delivery ledger does not know")),
    }
}

fn parse_status(token: &str) -> LedgerResult<DeliveryStatus> {
    Ok(match token {
        "pending" => DeliveryStatus::Pending,
        "in_flight" => DeliveryStatus::InFlight,
        "delivered" => DeliveryStatus::Delivered,
        "failed" => DeliveryStatus::Failed,
        "dead" => DeliveryStatus::Dead,
        other => return Err(backend(format!("unknown delivery status {other:?}"))),
    })
}

fn instant(at: SystemTime) -> DateTime<Utc> {
    at.into()
}

fn read(row: &PgRow) -> LedgerResult<Delivery> {
    let tenant: Option<String> = row.try_get("tenant").map_err(backend)?;
    let scope = match tenant {
        Some(tenant) => Scope::tenant(tenant).ok_or_else(|| backend("an empty tenant"))?,
        None => Scope::Global,
    };
    let status: String = row.try_get("status").map_err(backend)?;
    let attempt: i32 = row.try_get("attempt").map_err(backend)?;
    let next_attempt_at: DateTime<Utc> = row.try_get("next_attempt_at").map_err(backend)?;
    let http: Option<i32> = row.try_get("last_http_status").map_err(backend)?;
    let claim: i64 = row.try_get("claim_token").map_err(backend)?;
    Ok(Delivery {
        id: DeliveryId::new(row.try_get::<String, _>("id").map_err(backend)?),
        subscription: row.try_get("subscription").map_err(backend)?,
        event_id: row.try_get("event_id").map_err(backend)?,
        endpoint: row.try_get("endpoint").map_err(backend)?,
        payload: row.try_get("payload").map_err(backend)?,
        scope,
        status: parse_status(&status)?,
        attempt: u32::try_from(attempt).map_err(backend)?,
        next_attempt_at: next_attempt_at.into(),
        last_http_status: http.map(u16::try_from).transpose().map_err(backend)?,
        last_response_excerpt: row.try_get("last_response_excerpt").map_err(backend)?,
        claim: ClaimToken::new(u64::try_from(claim).map_err(backend)?),
    })
}

#[async_trait]
impl DeliveryLedger for SqlxDeliveryLedger {
    async fn enqueue(&self, new: NewDelivery) -> LedgerResult<()> {
        let tenant = tenant_of(&new.scope.ok_or(LedgerError::MissingScope)?)?;
        with_current_tx(move |tx| {
            Box::pin(async move {
                // Due from the epoch: due now, whatever this replica's clock says.
                sqlx::query(
                    "INSERT INTO seiva_webhook_deliveries \
                       (id, subscription, event_id, endpoint, payload, tenant, \
                        status, attempt, next_attempt_at, lease_until) \
                     VALUES ($1, $2, $3, $4, $5, $6, $7, 0, $8, $8) \
                     ON CONFLICT (id) DO NOTHING",
                )
                .bind(new.id.as_str())
                .bind(new.subscription)
                .bind(new.event_id)
                .bind(new.endpoint)
                .bind(new.payload)
                .bind(tenant)
                .bind(DeliveryStatus::Pending.as_str())
                .bind(instant(UNIX_EPOCH))
                .execute(&mut **tx)
                .await?;
                Ok(())
            })
        })
        .await
        .map_err(backend)
    }

    async fn claim_due(
        &self,
        now: SystemTime,
        max: usize,
        lease: Duration,
    ) -> LedgerResult<Vec<Delivery>> {
        // One statement: what is due, and what a dead worker left behind, is locked, leased
        // and given a new token at once.
        let rows = sqlx::query(
            "UPDATE seiva_webhook_deliveries \
             SET status = 'in_flight', lease_until = $1, claim_token = claim_token + 1 \
             WHERE id IN (\
               SELECT id FROM seiva_webhook_deliveries \
               WHERE (status = 'pending' AND next_attempt_at <= $2) \
                  OR (status = 'in_flight' AND lease_until <= $2) \
               ORDER BY next_attempt_at, id \
               LIMIT $3 \
               FOR UPDATE SKIP LOCKED) \
             RETURNING *",
        )
        .bind(instant(now + lease))
        .bind(instant(now))
        .bind(i64::try_from(max).unwrap_or(i64::MAX))
        .fetch_all(&self.pool)
        .await
        .map_err(backend)?;
        rows.iter().map(read).collect()
    }

    async fn record(
        &self,
        id: &DeliveryId,
        claim: ClaimToken,
        update: DeliveryUpdate,
    ) -> LedgerResult<()> {
        // The fence is in the `WHERE`, so the check and the write are one step.
        let written = sqlx::query(
            "UPDATE seiva_webhook_deliveries \
             SET status = $1, attempt = $2, next_attempt_at = $3, lease_until = $3, \
                 last_http_status = $4, last_response_excerpt = $5 \
             WHERE id = $6 AND claim_token = $7 AND status = 'in_flight'",
        )
        .bind(update.status.as_str())
        .bind(i32::try_from(update.attempt).unwrap_or(i32::MAX))
        .bind(instant(update.next_attempt_at))
        .bind(update.last_http_status.map(i32::from))
        .bind(update.last_response_excerpt)
        .bind(id.as_str())
        // The column counts up from 0, so -1 matches no row.
        .bind(i64::try_from(claim.get()).unwrap_or(-1))
        .execute(&self.pool)
        .await
        .map_err(backend)?;
        if written.rows_affected() > 0 {
            return Ok(());
        }
        Err(match self.get(id).await? {
            Some(_) => LedgerError::Fenced,
            None => LedgerError::NotFound,
        })
    }

    async fn get(&self, id: &DeliveryId) -> LedgerResult<Option<Delivery>> {
        sqlx::query("SELECT * FROM seiva_webhook_deliveries WHERE id = $1")
            .bind(id.as_str())
            .fetch_optional(&self.pool)
            .await
            .map_err(backend)?
            .as_ref()
            .map(read)
            .transpose()
    }
}
