//! A Postgres-backed [`CredentialStore`] — the registered passkeys of ADR 0037
//! (feature `postgres`).
//!
//! [`RedisChallengeStore`](crate::redis_challenges::RedisChallengeStore) shares
//! the *ceremonies*; this shares the *credentials*, and only the two together are
//! a multi-replica deployment. With the in-memory directory a passkey registered
//! on one pod does not exist on the next one the load balancer picks, so the
//! sign-in is refused as [`NoCredentials`](crate::PasskeyError::NoCredentials) —
//! and a restart loses every passkey anybody ever enrolled, which for an account
//! with no other factor is a lockout.
//!
//! Postgres and not Redis: a credential is the account's durable identity, not
//! cached state. An eviction under memory pressure, or a cache flush, would read
//! as "this person never enrolled".
//!
//! It lives in this crate, not in one of its own, for the reason the `redis`
//! feature does — only more so: [`StoredCredential`] carries `webauthn_rs`'s
//! `Passkey`, so a separate crate would have to depend on this one and link
//! `webauthn-rs` (MPL-2.0, Rust 1.89) anyway. ADR 0034's Decision names a DORM
//! store; this is `sqlx`, as `seiva::persistence::sqlx::jobs` and `seiva::persistence::sqlx::pgvector` are, and
//! ADR 0037's implementation status says why.
//!
//! # The counter cannot be walked backwards
//!
//! Clone detection is a comparison: `webauthn-rs` refuses an assertion whose
//! signature counter did not move past the one the ceremony began with. That
//! comparison is only worth as much as the kept counter, and a plain
//! last-writer-wins `UPDATE` can lower it. Two ceremonies for the same passkey
//! begin together at counter 5; the authenticator signs 6 for one and 7 for the
//! other; both verify; the writes race, and 6 can land after 7. A later replay of
//! the counter-7 assertion then meets a ceremony begun at 6, moves past it, and
//! is accepted.
//!
//! So [`update`](CredentialStore::update) is fenced on the **kept row's own**
//! counter:
//!
//! ```sql
//! UPDATE … SET passkey = $3 WHERE id = $1 AND subject = $2
//!   AND COALESCE((passkey->'cred'->>'counter')::BIGINT, -1) <= $4
//! ```
//!
//! The comparison reads the row, not a value carried in from a CTE or from this
//! process. That is what makes it hold under a real race: when two transactions
//! update the same row, the second blocks on the row lock and Postgres then
//! re-checks its `WHERE` against the **new** version of the row, so the loser's
//! fence sees the winner's counter and refuses. A fence written as
//! `WITH kept AS (SELECT counter …) UPDATE … WHERE (SELECT counter FROM kept) <= $4`
//! reads correctly and holds nothing: the sub-select is evaluated once, before
//! the lock, and is not re-checked.
//!
//! A refused move is **not** an error. The caller offered state no newer than
//! what is kept, which is what the loser of a legitimate race offers; failing it
//! would turn a race into a failed sign-in. `update` returns `Ok(())` and leaves
//! the row alone, and the port documents it.
//!
//! ```no_run
//! # async fn f() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
//! use std::sync::Arc;
//! use seiva_passkeys::pg_credentials::{PgCredentialStore, PgCredentialsConfig};
//! use seiva_passkeys::{redis_challenges::RedisChallengeStore, Passkeys, RelyingParty};
//!
//! // The two halves of a multi-replica deployment: shared ceremonies, shared
//! // credentials.
//! let credentials =
//!     PgCredentialStore::connect("postgres://localhost/app", PgCredentialsConfig::new()).await?;
//! credentials.migrate().await?;
//! let challenges = RedisChallengeStore::connect("redis://127.0.0.1:6379").await?;
//!
//! let rp = RelyingParty {
//!     id: "app.example".into(),
//!     name: "App".into(),
//!     origin: "https://app.example".parse()?,
//! };
//! let passkeys = Passkeys::new(&rp, Arc::new(credentials), Arc::new(challenges))?;
//! # let _ = passkeys;
//! # Ok(())
//! # }
//! ```

use async_trait::async_trait;
use seiva_core::ports::BoxError;
use sqlx::{AssertSqlSafe, Row};
use uuid::Uuid;

use crate::{counter_of, CredentialStore, StoredCredential};

/// Which table the passkeys live in.
#[derive(Debug, Clone)]
pub struct PgCredentialsConfig {
    table: String,
}

impl Default for PgCredentialsConfig {
    fn default() -> Self {
        Self {
            table: "seiva_passkeys".to_owned(),
        }
    }
}

impl PgCredentialsConfig {
    /// The default configuration: the `seiva_passkeys` table.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Reads and writes `table` instead.
    ///
    /// The name is interpolated into every statement — sqlx cannot bind an
    /// identifier — so it is checked once, here, and never again.
    ///
    /// # Errors
    ///
    /// [`InvalidTable`](ConfigError::InvalidTable) when the name is empty or
    /// carries anything but ASCII letters, digits and underscores, or begins with
    /// a digit.
    pub fn with_table(mut self, table: impl Into<String>) -> Result<Self, ConfigError> {
        let table = table.into();
        let valid = !table.is_empty()
            && !table.starts_with(|c: char| c.is_ascii_digit())
            && table.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        if !valid {
            return Err(ConfigError::InvalidTable(table));
        }
        self.table = table;
        Ok(self)
    }

    /// The table in force.
    #[must_use]
    pub fn table(&self) -> &str {
        &self.table
    }
}

/// What a configuration can get wrong.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ConfigError {
    /// A table name that is not a bare SQL identifier.
    InvalidTable(String),
}

impl std::fmt::Display for ConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidTable(table) => write!(
                f,
                "table {table:?} is not a bare identifier (letters, digits and underscores, \
                 not starting with a digit)"
            ),
        }
    }
}

impl std::error::Error for ConfigError {}

/// The registered passkeys, in one Postgres table.
#[derive(Debug, Clone)]
pub struct PgCredentialStore {
    pool: sqlx::PgPool,
    config: PgCredentialsConfig,
}

impl PgCredentialStore {
    /// A store over a pool the composition root already holds.
    #[must_use]
    pub fn new(pool: sqlx::PgPool, config: PgCredentialsConfig) -> Self {
        Self { pool, config }
    }

    /// A store over a pool of its own, connected to `url`.
    ///
    /// # Errors
    ///
    /// The connection error, when the URL is invalid or the server refuses.
    pub async fn connect(url: &str, config: PgCredentialsConfig) -> Result<Self, BoxError> {
        let pool = sqlx::PgPool::connect(url).await?;
        Ok(Self::new(pool, config))
    }

    /// The pool, for a product that wants to share it.
    #[must_use]
    pub fn pool(&self) -> &sqlx::PgPool {
        &self.pool
    }

    /// The table in force.
    #[must_use]
    pub fn table(&self) -> &str {
        self.config.table()
    }

    /// Creates the table and its index if they are absent.
    ///
    /// Idempotent, so a composition root may call it on every boot.
    ///
    /// The index is on `subject`, which is the only column anything reads by:
    /// every `begin_authentication` lists the subject's passkeys to build
    /// `allowCredentials`, so without it each sign-in scans every passkey the
    /// installation ever registered.
    ///
    /// # Errors
    ///
    /// The database error, when the DDL fails.
    pub async fn migrate(&self) -> Result<(), BoxError> {
        let table = self.table();
        let ddl = format!(
            "CREATE TABLE IF NOT EXISTS {table} (
                 id            TEXT PRIMARY KEY,
                 subject       UUID NOT NULL,
                 passkey       JSONB NOT NULL,
                 registered_at TIMESTAMPTZ NOT NULL DEFAULT now(),
                 updated_at    TIMESTAMPTZ NOT NULL DEFAULT now()
             )"
        );
        sqlx::query(AssertSqlSafe(ddl)).execute(&self.pool).await?;
        let index = format!("CREATE INDEX IF NOT EXISTS {table}_subject_idx ON {table} (subject)");
        sqlx::query(AssertSqlSafe(index))
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// The passkey as a JSON document and the counter inside it.
    fn encode(credential: &StoredCredential) -> Result<(String, i64), BoxError> {
        let passkey = serde_json::to_string(&credential.passkey)?;
        let counter = counter_of(&credential.passkey)?;
        Ok((passkey, counter))
    }
}

#[async_trait]
impl CredentialStore for PgCredentialStore {
    async fn of_subject(&self, subject: Uuid) -> Result<Vec<StoredCredential>, BoxError> {
        let table = self.table();
        // `COLLATE "C"` so the order is the byte order of the credential id —
        // which is what the in-memory double sorts by, so one behaviour suite can
        // hold both. A database initialised in a locale collation would otherwise
        // fold case and ignore `-` and `_`, and base64url ids are made of exactly
        // those.
        let sql = format!(
            "SELECT id, subject, passkey::TEXT AS passkey FROM {table} \
             WHERE subject = $1 ORDER BY id COLLATE \"C\""
        );
        let rows = sqlx::query(AssertSqlSafe(sql))
            .bind(subject)
            .fetch_all(&self.pool)
            .await?;
        rows.into_iter()
            .map(|row| {
                let passkey: String = row.try_get("passkey")?;
                Ok(StoredCredential {
                    id: row.try_get("id")?,
                    subject: row.try_get("subject")?,
                    passkey: serde_json::from_str(&passkey)?,
                })
            })
            .collect()
    }

    async fn insert(&self, credential: &StoredCredential) -> Result<(), BoxError> {
        let (passkey, _) = Self::encode(credential)?;
        let table = self.table();
        // `DO NOTHING` and not an unhandled unique violation: the port promises a
        // kept id is an error, and the message is the double's own, so a product
        // that matched on one does not have to learn another.
        let sql = format!(
            "INSERT INTO {table} (id, subject, passkey) VALUES ($1, $2, $3::JSONB) \
             ON CONFLICT (id) DO NOTHING"
        );
        let done = sqlx::query(AssertSqlSafe(sql))
            .bind(&credential.id)
            .bind(credential.subject)
            .bind(&passkey)
            .execute(&self.pool)
            .await?;
        if done.rows_affected() == 0 {
            return Err("this passkey is already registered".into());
        }
        Ok(())
    }

    async fn update(&self, credential: &StoredCredential) -> Result<(), BoxError> {
        let (passkey, counter) = Self::encode(credential)?;
        let table = self.table();
        // One round trip, two answers: whether the subject has this passkey at
        // all (absent is an error, as in the double), and whether the counter
        // moved (it not moving is not). The fence reads the row's own counter —
        // see the module documentation for why nothing else holds under a race.
        let sql = format!(
            "WITH moved AS (
                 UPDATE {table} SET passkey = $3::JSONB, updated_at = now()
                 WHERE id = $1 AND subject = $2
                   AND COALESCE((passkey->'cred'->>'counter')::BIGINT, -1) <= $4
                 RETURNING 1
             )
             SELECT EXISTS (SELECT 1 FROM {table} WHERE id = $1 AND subject = $2) AS found,
                    (SELECT count(*) FROM moved) AS moved"
        );
        let row = sqlx::query(AssertSqlSafe(sql))
            .bind(&credential.id)
            .bind(credential.subject)
            .bind(&passkey)
            .bind(counter)
            .fetch_one(&self.pool)
            .await?;
        let found: bool = row.try_get("found")?;
        if !found {
            return Err("no such passkey to update".into());
        }
        Ok(())
    }

    async fn remove(&self, subject: Uuid, id: &str) -> Result<bool, BoxError> {
        let table = self.table();
        let sql = format!("DELETE FROM {table} WHERE id = $1 AND subject = $2");
        let done = sqlx::query(AssertSqlSafe(sql))
            .bind(id)
            .bind(subject)
            .execute(&self.pool)
            .await?;
        Ok(done.rows_affected() == 1)
    }
}
