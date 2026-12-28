//! The Postgres [`RefreshTokenStore`] (ADR 0035): sessions that survive a restart and
//! are shared by every replica.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use seiva_core::ports::{BoxError, Id, PortResult, RefreshTokenRecord, RefreshTokenStore};
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Postgres, Row, Transaction};

/// The DDL for the sqlx refresh token table (`seiva_refresh_token`, ADR 0035).
/// `IF NOT EXISTS`, so running it twice is a no-op. Instants are microseconds since
/// the Unix epoch: the service's clock decides an expiry, never the database's.
#[must_use]
pub fn refresh_token_migrations() -> Vec<String> {
    [
        "CREATE TABLE IF NOT EXISTS seiva_refresh_token (\
           id bytea PRIMARY KEY, \
           family_id bytea NOT NULL, \
           token_hash text NOT NULL UNIQUE, \
           subject text NOT NULL, \
           tenant text, \
           device text, \
           issued_at bigint NOT NULL, \
           expires_at bigint NOT NULL, \
           family_expires_at bigint NOT NULL, \
           rotated_to bytea, \
           revoked boolean NOT NULL DEFAULT false)",
        "CREATE INDEX IF NOT EXISTS seiva_refresh_token_family \
           ON seiva_refresh_token (family_id)",
        "CREATE INDEX IF NOT EXISTS seiva_refresh_token_subject \
           ON seiva_refresh_token (subject)",
        "CREATE INDEX IF NOT EXISTS seiva_refresh_token_end \
           ON seiva_refresh_token (family_expires_at)",
    ]
    .map(str::to_owned)
    .to_vec()
}

/// The sqlx-backed [`RefreshTokenStore`].
///
/// It works on its own pooled connections, **not** in the ambient
/// [`SqlxUnitOfWork`](crate::persistence::sqlx::SqlxUnitOfWork) transaction: a detected reuse must
/// revoke the session even though the request that revealed it fails.
///
/// A rotation and a revocation of the same subject take the same advisory lock.
/// Without it a logout running beside a rotation would not see the successor being
/// inserted, and that token would outlive the logout.
#[derive(Clone, Debug)]
pub struct SqlxRefreshTokenStore {
    pool: PgPool,
}

const COLUMNS: &str = "id, family_id, token_hash, subject, tenant, device, issued_at, \
                       expires_at, family_expires_at, rotated_to, revoked";

impl SqlxRefreshTokenStore {
    /// Wraps a [`connect`](crate::persistence::sqlx::connect)-built pool.
    #[must_use]
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Deletes the sessions that ended before `now`. Run it from a scheduled job. A
    /// spent token is kept until its session ends, because it is what a reuse is
    /// recognised by.
    ///
    /// # Errors
    ///
    /// A database failure.
    pub async fn purge_ended(&self, now: SystemTime) -> PortResult<u64> {
        let done = sqlx::query("DELETE FROM seiva_refresh_token WHERE family_expires_at <= $1")
            .bind(micros(now)?)
            .execute(&self.pool)
            .await?;
        Ok(done.rows_affected())
    }

    /// A transaction holding the lock of `subject`. Each later statement takes its
    /// snapshot after the lock is granted, so it sees what the previous holder wrote.
    async fn locked(&self, subject: &str) -> PortResult<Transaction<'static, Postgres>> {
        let mut tx = self.pool.begin().await?;
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('seiva_refresh:' || $1, 0))")
            .bind(subject)
            .execute(&mut *tx)
            .await?;
        Ok(tx)
    }
}

async fn insert(
    connection: &mut sqlx::PgConnection,
    record: &RefreshTokenRecord,
) -> PortResult<()> {
    sqlx::query(
        "INSERT INTO seiva_refresh_token (id, family_id, token_hash, subject, tenant, device, \
         issued_at, expires_at, family_expires_at, rotated_to, revoked) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)",
    )
    .bind(record.id.0.as_slice())
    .bind(record.family_id.0.as_slice())
    .bind(&record.token_hash)
    .bind(&record.subject)
    .bind(&record.tenant)
    .bind(&record.device)
    .bind(micros(record.issued_at)?)
    .bind(micros(record.expires_at)?)
    .bind(micros(record.family_expires_at)?)
    .bind(record.rotated_to.map(|id| id.0.to_vec()))
    .bind(record.revoked)
    .execute(connection)
    .await?;
    Ok(())
}

#[async_trait]
impl RefreshTokenStore for SqlxRefreshTokenStore {
    async fn insert(&self, record: &RefreshTokenRecord) -> PortResult<()> {
        let mut connection = self.pool.acquire().await?;
        insert(&mut connection, record).await
    }

    async fn find_by_hash(&self, token_hash: &str) -> PortResult<Option<RefreshTokenRecord>> {
        let sql = format!("SELECT {COLUMNS} FROM seiva_refresh_token WHERE token_hash = $1");
        // Only the literal column list is interpolated.
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(token_hash)
            .fetch_optional(&self.pool)
            .await?
            .map(|row| record(&row))
            .transpose()
    }

    async fn rotate(&self, id: Id, successor: &RefreshTokenRecord) -> PortResult<bool> {
        let mut tx = self.locked(&successor.subject).await?;
        let spent = sqlx::query(
            "UPDATE seiva_refresh_token SET rotated_to = $2 \
             WHERE id = $1 AND rotated_to IS NULL AND NOT revoked",
        )
        .bind(id.0.as_slice())
        .bind(successor.id.0.as_slice())
        .execute(&mut *tx)
        .await?;
        if spent.rows_affected() == 0 {
            return Ok(false);
        }
        insert(&mut tx, successor).await?;
        tx.commit().await?;
        Ok(true)
    }

    async fn replace_unused(
        &self,
        id: Id,
        replacement: &RefreshTokenRecord,
        not_before: SystemTime,
    ) -> PortResult<bool> {
        let mut tx = self.locked(&replacement.subject).await?;
        let issued_at: Option<i64> = sqlx::query_scalar(
            "UPDATE seiva_refresh_token AS unused SET revoked = true \
             FROM seiva_refresh_token AS spent \
             WHERE spent.id = $1 AND NOT spent.revoked AND unused.id = spent.rotated_to \
               AND unused.rotated_to IS NULL AND NOT unused.revoked AND unused.issued_at >= $2 \
             RETURNING unused.issued_at",
        )
        .bind(id.0.as_slice())
        .bind(micros(not_before)?)
        .fetch_optional(&mut *tx)
        .await?;
        let Some(issued_at) = issued_at else {
            return Ok(false);
        };
        sqlx::query("UPDATE seiva_refresh_token SET rotated_to = $2 WHERE id = $1")
            .bind(id.0.as_slice())
            .bind(replacement.id.0.as_slice())
            .execute(&mut *tx)
            .await?;
        let replacement = RefreshTokenRecord {
            issued_at: instant(issued_at)?,
            ..replacement.clone()
        };
        insert(&mut tx, &replacement).await?;
        tx.commit().await?;
        Ok(true)
    }

    async fn revoke_family(&self, family_id: Id) -> PortResult<u64> {
        // A family has one subject for life, so reading it before the lock is safe.
        let subject: Option<String> = sqlx::query_scalar(
            "SELECT subject FROM seiva_refresh_token WHERE family_id = $1 LIMIT 1",
        )
        .bind(family_id.0.as_slice())
        .fetch_optional(&self.pool)
        .await?;
        let Some(subject) = subject else {
            return Ok(0);
        };
        let mut tx = self.locked(&subject).await?;
        let done = sqlx::query(
            "UPDATE seiva_refresh_token SET revoked = true WHERE family_id = $1 AND NOT revoked",
        )
        .bind(family_id.0.as_slice())
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(done.rows_affected())
    }

    async fn revoke_all_for_subject(&self, subject: &str) -> PortResult<u64> {
        let mut tx = self.locked(subject).await?;
        let done = sqlx::query(
            "UPDATE seiva_refresh_token SET revoked = true WHERE subject = $1 AND NOT revoked",
        )
        .bind(subject)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(done.rows_affected())
    }
}

fn record(row: &PgRow) -> PortResult<RefreshTokenRecord> {
    let id = |bytes: Vec<u8>| -> PortResult<Id> {
        let bytes = bytes
            .try_into()
            .map_err(|_| "a refresh token id is not 16 bytes")?;
        Ok(Id(bytes))
    };
    Ok(RefreshTokenRecord {
        id: id(row.try_get("id")?)?,
        family_id: id(row.try_get("family_id")?)?,
        token_hash: row.try_get("token_hash")?,
        subject: row.try_get("subject")?,
        tenant: row.try_get("tenant")?,
        device: row.try_get("device")?,
        issued_at: instant(row.try_get("issued_at")?)?,
        expires_at: instant(row.try_get("expires_at")?)?,
        family_expires_at: instant(row.try_get("family_expires_at")?)?,
        rotated_to: row
            .try_get::<Option<Vec<u8>>, _>("rotated_to")?
            .map(id)
            .transpose()?,
        revoked: row.try_get("revoked")?,
    })
}

fn micros(at: SystemTime) -> PortResult<i64> {
    Ok(i64::try_from(at.duration_since(UNIX_EPOCH)?.as_micros())?)
}

fn instant(micros: i64) -> PortResult<SystemTime> {
    let since = Duration::from_micros(u64::try_from(micros)?);
    UNIX_EPOCH
        .checked_add(since)
        .ok_or_else(|| BoxError::from("an instant out of range"))
}
