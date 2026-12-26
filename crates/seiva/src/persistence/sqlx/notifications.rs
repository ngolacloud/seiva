//! The Postgres inbox of `seiva::notifications` (ADR 0042) and the preferences that
//! decide which channels a notification goes out on.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::notifications::{
    Channel, InboxQuery, NewNotification, Notification, NotificationPreferences, NotificationStore,
};
use async_trait::async_trait;
use seiva_core::ports::{BoxError, Id, PortResult, Scope};
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};

/// The DDL for the inbox (`seiva_notification`) and the preferences
/// (`seiva_notification_preference`). `IF NOT EXISTS`, so running it twice is a no-op.
///
/// The tenant is `''` for [`Scope::Global`], which no tenant id can be. Instants are
/// microseconds since the Unix epoch.
#[must_use]
pub fn notification_migrations() -> Vec<String> {
    [
        "CREATE TABLE IF NOT EXISTS seiva_notification (\
           id bytea PRIMARY KEY DEFAULT uuid_send(gen_random_uuid()), \
           tenant text NOT NULL, \
           recipient text NOT NULL, \
           kind text NOT NULL, \
           actor text, \
           subject text NOT NULL, \
           data jsonb NOT NULL, \
           dedupe_key text, \
           created_at bigint NOT NULL, \
           read_at bigint, \
           UNIQUE (tenant, recipient, dedupe_key))",
        "CREATE INDEX IF NOT EXISTS seiva_notification_inbox \
           ON seiva_notification (tenant, recipient, created_at DESC, id DESC)",
        "CREATE INDEX IF NOT EXISTS seiva_notification_unread \
           ON seiva_notification (tenant, recipient, created_at DESC, id DESC) \
           WHERE read_at IS NULL",
        "CREATE INDEX IF NOT EXISTS seiva_notification_age ON seiva_notification (created_at)",
        "CREATE TABLE IF NOT EXISTS seiva_notification_preference (\
           tenant text NOT NULL, \
           recipient text NOT NULL, \
           kind text NOT NULL, \
           channel text NOT NULL, \
           enabled boolean NOT NULL, \
           PRIMARY KEY (tenant, recipient, kind, channel))",
    ]
    .map(str::to_owned)
    .to_vec()
}

/// The sqlx-backed [`NotificationStore`].
///
/// It works on its own pooled connections, not in the ambient
/// [`SqlxUnitOfWork`](crate::persistence::sqlx::SqlxUnitOfWork) transaction: a notification is normally
/// written by the subscriber of an event, after the change it tells about.
#[derive(Clone, Debug)]
pub struct SqlxNotificationStore {
    pool: PgPool,
}

const COLUMNS: &str = "id, recipient, kind, actor, subject, data, dedupe_key, created_at, read_at";

impl SqlxNotificationStore {
    /// Wraps a [`connect`](crate::persistence::sqlx::connect)-built pool.
    #[must_use]
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Deletes what was created before `at`, read or not. Run it from a scheduled job:
    /// nothing else ever removes a notification. A replay of an event older than that
    /// notifies again, because the key that recognised it is gone too.
    ///
    /// # Errors
    ///
    /// A database failure.
    pub async fn purge_before(&self, at: SystemTime) -> PortResult<u64> {
        let done = sqlx::query("DELETE FROM seiva_notification WHERE created_at < $1")
            .bind(micros(at)?)
            .execute(&self.pool)
            .await?;
        Ok(done.rows_affected())
    }
}

#[async_trait]
impl NotificationStore for SqlxNotificationStore {
    async fn store(&self, new: NewNotification) -> PortResult<Notification> {
        let scope = new.scope().clone();
        // The crate's own validation, and the one way to read what `new` holds.
        let draft = new.into_notification(Id([0; 16]), SystemTime::now())?;
        // The empty update makes the row of an earlier delivery come back, also when
        // that delivery is still committing on another connection.
        let sql = format!(
            "INSERT INTO seiva_notification \
             (tenant, recipient, kind, actor, subject, data, dedupe_key, created_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8) \
             ON CONFLICT (tenant, recipient, dedupe_key) \
             DO UPDATE SET dedupe_key = excluded.dedupe_key RETURNING {COLUMNS}"
        );
        // Only the literal column list is interpolated, here and below.
        let row = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(tenant(&scope)?)
            .bind(draft.recipient())
            .bind(draft.kind())
            .bind(draft.actor())
            .bind(draft.subject())
            .bind(draft.data())
            .bind(draft.dedupe_key())
            .bind(micros(draft.created_at())?)
            .fetch_one(&self.pool)
            .await?;
        notification(&scope, &row)
    }

    async fn list(
        &self,
        scope: &Scope,
        recipient: &str,
        query: InboxQuery,
    ) -> PortResult<Vec<Notification>> {
        // The starting row is looked up in this very inbox, so an id of somebody
        // else's gives the same empty page as one that never was.
        let sql = format!(
            "SELECT {COLUMNS} FROM seiva_notification \
             WHERE tenant = $1 AND recipient = $2 AND (NOT $3 OR read_at IS NULL) \
             AND ($4::bytea IS NULL OR (created_at, id) < \
               (SELECT created_at, id FROM seiva_notification \
                WHERE tenant = $1 AND recipient = $2 AND id = $4)) \
             ORDER BY created_at DESC, id DESC LIMIT $5"
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(tenant(scope)?)
            .bind(recipient)
            .bind(query.is_unread_only())
            .bind(query.starts_before().map(|id| id.0.to_vec()))
            .bind(i64::try_from(query.limit())?)
            .fetch_all(&self.pool)
            .await?;
        rows.iter().map(|row| notification(scope, row)).collect()
    }

    async fn get(
        &self,
        scope: &Scope,
        recipient: &str,
        id: Id,
    ) -> PortResult<Option<Notification>> {
        let sql = format!(
            "SELECT {COLUMNS} FROM seiva_notification \
             WHERE tenant = $1 AND recipient = $2 AND id = $3"
        );
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(tenant(scope)?)
            .bind(recipient)
            .bind(id.0.as_slice())
            .fetch_optional(&self.pool)
            .await?
            .map(|row| notification(scope, &row))
            .transpose()
    }

    async fn unread_count(&self, scope: &Scope, recipient: &str) -> PortResult<u64> {
        let count: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM seiva_notification \
             WHERE tenant = $1 AND recipient = $2 AND read_at IS NULL",
        )
        .bind(tenant(scope)?)
        .bind(recipient)
        .fetch_one(&self.pool)
        .await?;
        Ok(u64::try_from(count)?)
    }

    async fn mark_read(
        &self,
        scope: &Scope,
        recipient: &str,
        id: Id,
        now: SystemTime,
    ) -> PortResult<bool> {
        let done = sqlx::query(
            "UPDATE seiva_notification SET read_at = $4 \
             WHERE tenant = $1 AND recipient = $2 AND id = $3 AND read_at IS NULL",
        )
        .bind(tenant(scope)?)
        .bind(recipient)
        .bind(id.0.as_slice())
        .bind(micros(now)?)
        .execute(&self.pool)
        .await?;
        Ok(done.rows_affected() > 0)
    }

    async fn mark_all_read(
        &self,
        scope: &Scope,
        recipient: &str,
        now: SystemTime,
    ) -> PortResult<u64> {
        let done = sqlx::query(
            "UPDATE seiva_notification SET read_at = $3 \
             WHERE tenant = $1 AND recipient = $2 AND read_at IS NULL",
        )
        .bind(tenant(scope)?)
        .bind(recipient)
        .bind(micros(now)?)
        .execute(&self.pool)
        .await?;
        Ok(done.rows_affected())
    }
}

/// The sqlx-backed [`NotificationPreferences`]. It keeps only what a user changed;
/// what the absence of a row means stays with
/// [`resolve_channels`](seiva::notifications::resolve_channels).
#[derive(Clone, Debug)]
pub struct SqlxNotificationPreferences {
    pool: PgPool,
}

impl SqlxNotificationPreferences {
    /// Wraps a [`connect`](crate::persistence::sqlx::connect)-built pool.
    #[must_use]
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

#[async_trait]
impl NotificationPreferences for SqlxNotificationPreferences {
    async fn override_for(
        &self,
        scope: &Scope,
        recipient: &str,
        kind: &str,
        channel: Channel,
    ) -> PortResult<Option<bool>> {
        Ok(sqlx::query_scalar(
            "SELECT enabled FROM seiva_notification_preference \
             WHERE tenant = $1 AND recipient = $2 AND kind = $3 AND channel = $4",
        )
        .bind(tenant(scope)?)
        .bind(recipient)
        .bind(kind)
        .bind(channel.to_string())
        .fetch_optional(&self.pool)
        .await?)
    }

    async fn set_override(
        &self,
        scope: &Scope,
        recipient: &str,
        kind: &str,
        channel: Channel,
        enabled: Option<bool>,
    ) -> PortResult<()> {
        let sql = if enabled.is_some() {
            "INSERT INTO seiva_notification_preference \
             (tenant, recipient, kind, channel, enabled) VALUES ($1, $2, $3, $4, $5) \
             ON CONFLICT (tenant, recipient, kind, channel) DO UPDATE SET enabled = $5"
        } else {
            "DELETE FROM seiva_notification_preference \
             WHERE tenant = $1 AND recipient = $2 AND kind = $3 AND channel = $4 \
             AND $5::boolean IS NULL"
        };
        sqlx::query(sql)
            .bind(tenant(scope)?)
            .bind(recipient)
            .bind(kind)
            .bind(channel.to_string())
            .bind(enabled)
            .execute(&self.pool)
            .await?;
        Ok(())
    }
}

fn tenant(scope: &Scope) -> PortResult<&str> {
    match scope {
        Scope::Tenant(tenant) => Ok(tenant.as_str()),
        Scope::Global => Ok(""),
        // `Scope` may grow. A new kind must not be filed as the global one.
        other => Err(format!("an inbox cannot be kept under {other:?}").into()),
    }
}

fn notification(scope: &Scope, row: &PgRow) -> PortResult<Notification> {
    let id: Vec<u8> = row.try_get("id")?;
    let id = id
        .try_into()
        .map_err(|_| "a notification id is not 16 bytes")?;
    let recipient: String = row.try_get("recipient")?;
    let kind: String = row.try_get("kind")?;
    let mut new = NewNotification::new(scope.clone(), recipient, kind)
        .subject(row.try_get::<String, _>("subject")?)
        .data(row.try_get("data")?);
    if let Some(actor) = row.try_get::<Option<String>, _>("actor")? {
        new = new.actor(actor);
    }
    if let Some(key) = row.try_get::<Option<String>, _>("dedupe_key")? {
        new = new.dedupe_key(key);
    }
    let mut stored = new.into_notification(Id(id), instant(row.try_get("created_at")?)?)?;
    if let Some(at) = row.try_get("read_at")? {
        stored.mark_read(instant(at)?);
    }
    Ok(stored)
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
