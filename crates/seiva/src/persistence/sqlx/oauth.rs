//! The Postgres stores of the authorization server (ADR 0038): its clients, its codes, and the
//! grant of each session.

use std::collections::BTreeSet;
use std::time::SystemTime;

use async_trait::async_trait;
use seiva_core::ports::{Id, PortResult};
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};

use super::refresh_tokens::{id, instant, micros};
use crate::oauth::{
    AuthorizationCodeRecord, AuthorizationCodeStore, Client, ClientKind, ClientStore,
    PkceChallenge, RefreshGrant, RefreshGrantStore,
};

/// The DDL of the tables behind [`SqlxOAuthStore`]. `IF NOT EXISTS`, so running it twice is a
/// no-op. The sessions themselves are in the table of
/// [`refresh_token_migrations`](crate::persistence::sqlx::refresh_token_migrations).
#[must_use]
pub fn oauth_migrations() -> Vec<String> {
    [
        "CREATE TABLE IF NOT EXISTS seiva_oauth_client (\
           client_id text PRIMARY KEY, \
           name text NOT NULL, \
           secret_hash text, \
           redirect_uris text[] NOT NULL, \
           scopes text[] NOT NULL)",
        "CREATE TABLE IF NOT EXISTS seiva_oauth_code (\
           id bytea PRIMARY KEY, \
           code_hash text NOT NULL UNIQUE, \
           client_id text NOT NULL, \
           redirect_uri text NOT NULL, \
           challenge text NOT NULL, \
           subject text NOT NULL, \
           tenant text, \
           scopes text[] NOT NULL, \
           nonce text, \
           issued_at bigint NOT NULL, \
           expires_at bigint NOT NULL, \
           redeemed boolean NOT NULL DEFAULT false)",
        "CREATE TABLE IF NOT EXISTS seiva_oauth_grant (\
           family_id bytea PRIMARY KEY, \
           client_id text NOT NULL, \
           scopes text[] NOT NULL, \
           code_hash text NOT NULL UNIQUE, \
           expires_at bigint NOT NULL)",
    ]
    .map(str::to_owned)
    .to_vec()
}

/// The [`ClientStore`], [`AuthorizationCodeStore`] and [`RefreshGrantStore`] on PostgreSQL.
///
/// Like the refresh token store, it works on its own pooled connections and not in the ambient
/// transaction: a code stays spent when the request that spent it fails.
#[derive(Clone, Debug)]
pub struct SqlxOAuthStore {
    pool: PgPool,
}

impl SqlxOAuthStore {
    /// Wraps a [`connect`](crate::persistence::sqlx::connect)-built pool.
    #[must_use]
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Registers `client`, or replaces the one with its `client_id`.
    ///
    /// # Errors
    ///
    /// A database failure.
    pub async fn register(&self, client: &Client) -> PortResult<()> {
        let secret_hash = match &client.kind {
            ClientKind::Confidential { secret_hash } => Some(secret_hash),
            ClientKind::Public => None,
        };
        sqlx::query(
            "INSERT INTO seiva_oauth_client (client_id, name, secret_hash, redirect_uris, scopes) \
             VALUES ($1, $2, $3, $4, $5) ON CONFLICT (client_id) DO UPDATE SET \
             name = $2, secret_hash = $3, redirect_uris = $4, scopes = $5",
        )
        .bind(&client.client_id)
        .bind(&client.name)
        .bind(secret_hash)
        .bind(&client.redirect_uris)
        .bind(list(&client.scopes))
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Deletes the grants of sessions that ended before `now`, and the codes that expired a day
    /// before it. Run it from a scheduled job. A code is kept that long because its second use
    /// is a theft.
    ///
    /// # Errors
    ///
    /// A database failure.
    pub async fn purge_ended(&self, now: SystemTime) -> PortResult<u64> {
        let grants = sqlx::query("DELETE FROM seiva_oauth_grant WHERE expires_at <= $1")
            .bind(micros(now)?)
            .execute(&self.pool)
            .await?;
        let day = i64::from(24 * 60 * 60) * 1_000_000;
        let codes = sqlx::query("DELETE FROM seiva_oauth_code WHERE expires_at <= $1")
            .bind(micros(now)? - day)
            .execute(&self.pool)
            .await?;
        Ok(grants.rows_affected() + codes.rows_affected())
    }
}

fn list(scopes: &BTreeSet<String>) -> Vec<String> {
    scopes.iter().cloned().collect()
}

fn scopes(row: &PgRow) -> PortResult<BTreeSet<String>> {
    let scopes: Vec<String> = row.try_get("scopes")?;
    Ok(scopes.into_iter().collect())
}

#[async_trait]
impl ClientStore for SqlxOAuthStore {
    async fn find(&self, client_id: &str) -> PortResult<Option<Client>> {
        let row = sqlx::query("SELECT * FROM seiva_oauth_client WHERE client_id = $1")
            .bind(client_id)
            .fetch_optional(&self.pool)
            .await?;
        let Some(row) = row else { return Ok(None) };
        let secret_hash: Option<String> = row.try_get("secret_hash")?;
        Ok(Some(Client {
            client_id: row.try_get("client_id")?,
            name: row.try_get("name")?,
            kind: secret_hash.map_or(ClientKind::Public, |secret_hash| ClientKind::Confidential {
                secret_hash,
            }),
            redirect_uris: row.try_get("redirect_uris")?,
            scopes: scopes(&row)?,
        }))
    }
}

#[async_trait]
impl AuthorizationCodeStore for SqlxOAuthStore {
    async fn insert(&self, code: &AuthorizationCodeRecord) -> PortResult<()> {
        sqlx::query(
            "INSERT INTO seiva_oauth_code (id, code_hash, client_id, redirect_uri, challenge, \
             subject, tenant, scopes, nonce, issued_at, expires_at, redeemed) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)",
        )
        .bind(code.id.0.as_slice())
        .bind(&code.code_hash)
        .bind(&code.client_id)
        .bind(&code.redirect_uri)
        .bind(code.challenge.as_str())
        .bind(&code.subject)
        .bind(&code.tenant)
        .bind(list(&code.scopes))
        .bind(&code.nonce)
        .bind(micros(code.issued_at)?)
        .bind(micros(code.expires_at)?)
        .bind(code.redeemed)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn find_by_hash(&self, code_hash: &str) -> PortResult<Option<AuthorizationCodeRecord>> {
        let row = sqlx::query("SELECT * FROM seiva_oauth_code WHERE code_hash = $1")
            .bind(code_hash)
            .fetch_optional(&self.pool)
            .await?;
        let Some(row) = row else { return Ok(None) };
        let challenge: String = row.try_get("challenge")?;
        Ok(Some(AuthorizationCodeRecord {
            id: id(row.try_get("id")?)?,
            code_hash: row.try_get("code_hash")?,
            client_id: row.try_get("client_id")?,
            redirect_uri: row.try_get("redirect_uri")?,
            challenge: PkceChallenge::new(&challenge, Some("S256"))?,
            subject: row.try_get("subject")?,
            tenant: row.try_get("tenant")?,
            scopes: scopes(&row)?,
            nonce: row.try_get("nonce")?,
            issued_at: instant(row.try_get("issued_at")?)?,
            expires_at: instant(row.try_get("expires_at")?)?,
            redeemed: row.try_get("redeemed")?,
        }))
    }

    async fn mark_redeemed(&self, id: Id) -> PortResult<bool> {
        let sql = "UPDATE seiva_oauth_code SET redeemed = true WHERE id = $1 AND NOT redeemed";
        let spent = sqlx::query(sql).bind(id.0.as_slice());
        Ok(spent.execute(&self.pool).await?.rows_affected() == 1)
    }
}

#[async_trait]
impl RefreshGrantStore for SqlxOAuthStore {
    async fn insert(&self, grant: &RefreshGrant) -> PortResult<()> {
        sqlx::query(
            "INSERT INTO seiva_oauth_grant (family_id, client_id, scopes, code_hash, expires_at) \
             VALUES ($1, $2, $3, $4, $5)",
        )
        .bind(grant.family_id.0.as_slice())
        .bind(&grant.client_id)
        .bind(list(&grant.scopes))
        .bind(&grant.code_hash)
        .bind(micros(grant.expires_at)?)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn find(&self, family_id: Id) -> PortResult<Option<RefreshGrant>> {
        let row = sqlx::query("SELECT * FROM seiva_oauth_grant WHERE family_id = $1")
            .bind(family_id.0.as_slice())
            .fetch_optional(&self.pool)
            .await?;
        row.map(|row| grant(&row)).transpose()
    }

    async fn find_by_code(&self, code_hash: &str) -> PortResult<Option<RefreshGrant>> {
        let row = sqlx::query("SELECT * FROM seiva_oauth_grant WHERE code_hash = $1")
            .bind(code_hash)
            .fetch_optional(&self.pool)
            .await?;
        row.map(|row| grant(&row)).transpose()
    }
}

fn grant(row: &PgRow) -> PortResult<RefreshGrant> {
    Ok(RefreshGrant {
        family_id: id(row.try_get("family_id")?)?,
        client_id: row.try_get("client_id")?,
        scopes: scopes(row)?,
        code_hash: row.try_get("code_hash")?,
        expires_at: instant(row.try_get("expires_at")?)?,
    })
}
