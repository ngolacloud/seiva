//! A Redis-backed [`ChallengeStore`] — the shared ceremony state of ADR 0037
//! (feature `redis`).
//!
//! The in-memory double keeps a ceremony in one process's map. A browser begins
//! `navigator.credentials.create()` against whichever replica the load balancer
//! picked and finishes against whichever it picks next, so on a second pod the
//! finish finds nothing and the ceremony is refused — a sign-in that fails for
//! nobody's fault but the deployment's. This store puts the state where every
//! replica can reach it.
//!
//! # Spent once, and the "once" is Redis's
//!
//! [`take`](ChallengeStore::take) is a single **`GETDEL`**: read and delete in
//! one atomic command. Two finishes arriving together — a double-clicked button,
//! a replayed response — therefore resolve in the server: exactly one receives
//! the state and the other receives `None`. A `GET` followed by a `DEL` would let
//! both read the same ceremony before either deleted it, and the "a second call
//! returns `None`" the port promises would hold only when nobody raced.
//!
//! `GETDEL` arrived in Redis 6.2. [`connect`](RedisChallengeStore::connect)
//! checks for it against the live server and refuses there and then, because the
//! alternative is a deployment that looks healthy until its first passkey finish.
//!
//! # Nothing is stored without an expiry
//!
//! [`put`](ChallengeStore::put) is `SET … PX`, so the key carries its own
//! deadline and an abandoned ceremony disappears without anybody sweeping. A TTL
//! that rounds to zero milliseconds stores **nothing** rather than a key with no
//! expiry: a ceremony with no lifetime is already over, and the failure mode of
//! the other reading is in-flight authentication state kept for ever.
//!
//! ```no_run
//! # async fn f() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
//! use std::sync::Arc;
//! use seiva_auth_webauthn::redis_challenges::RedisChallengeStore;
//! use seiva_auth_webauthn::{memory::InMemoryCredentialStore, Passkeys, RelyingParty};
//!
//! let challenges = RedisChallengeStore::connect("redis://127.0.0.1:6379").await?;
//! let rp = RelyingParty {
//!     id: "app.example".into(),
//!     origin: "https://app.example".parse()?,
//!     name: "Example".into(),
//! };
//! // Every replica builds this the same way and they share the ceremonies.
//! let passkeys = Passkeys::new(&rp, Arc::new(InMemoryCredentialStore::new()), challenges)?;
//! # let _ = passkeys;
//! # Ok(()) }
//! ```

use std::time::Duration;

use async_trait::async_trait;
use redis::aio::ConnectionManager;
use redis::{Client, Cmd};
use seiva_core::ports::BoxError;

use crate::ChallengeStore;

/// The key prefix a store uses unless told otherwise.
pub const DEFAULT_PREFIX: &str = "seiva:passkey:ceremony:";

/// A [`ChallengeStore`] over Redis. Cloning shares the multiplexed connection.
#[derive(Clone)]
pub struct RedisChallengeStore {
    conn: ConnectionManager,
    prefix: String,
}

impl std::fmt::Debug for RedisChallengeStore {
    /// The prefix only. A ceremony's state is in-flight authentication material
    /// and a connection URL can carry a password, so neither belongs in a log
    /// line somebody pasted into an issue.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RedisChallengeStore")
            .field("prefix", &self.prefix)
            .finish_non_exhaustive()
    }
}

fn store_error(error: redis::RedisError) -> BoxError {
    Box::new(error) as BoxError
}

impl RedisChallengeStore {
    /// Connects to Redis at `url` (e.g. `redis://127.0.0.1:6379`) with the
    /// [`DEFAULT_PREFIX`].
    ///
    /// Asks the server for `GETDEL` before returning, so a Redis older than 6.2
    /// is refused here rather than at the first passkey finish.
    ///
    /// # Errors
    ///
    /// The Redis error when the URL is invalid or the connection cannot be
    /// established, and an error naming the version requirement when the server
    /// does not know `GETDEL`.
    pub async fn connect(url: &str) -> Result<Self, BoxError> {
        let client = Client::open(url).map_err(store_error)?;
        let conn = ConnectionManager::new(client).await.map_err(store_error)?;
        let store = Self {
            conn,
            prefix: DEFAULT_PREFIX.to_owned(),
        };
        store.check_getdel().await?;
        Ok(store)
    }

    /// Reads and writes keys under `prefix` instead of [`DEFAULT_PREFIX`].
    #[must_use]
    pub fn with_prefix(mut self, prefix: impl Into<String>) -> Self {
        self.prefix = prefix.into();
        self
    }

    /// The prefix in force.
    #[must_use]
    pub fn prefix(&self) -> &str {
        &self.prefix
    }

    /// The key a ceremony id lands on.
    ///
    /// Redis keys are binary-safe and are never parsed as a command, so a
    /// ceremony id cannot escape into one — unlike SQL, there is nothing here to
    /// quote. Two stores with different prefixes are two namespaces, which is how
    /// a test, a staging deployment and production share one server.
    fn key(&self, ceremony: &str) -> String {
        format!("{}{ceremony}", self.prefix)
    }

    /// Fails unless the server can `GETDEL`.
    async fn check_getdel(&self) -> Result<(), BoxError> {
        let mut conn = self.conn.clone();
        // On a key nobody wrote: a server that knows the command answers nil, and
        // one that does not answers an error. Deleting a key that is absent
        // deletes nothing, so the probe cannot disturb a live deployment.
        let probe: Result<Option<Vec<u8>>, redis::RedisError> = Cmd::new()
            .arg("GETDEL")
            .arg(self.key("__getdel_probe"))
            .query_async(&mut conn)
            .await;
        match probe {
            Ok(_) => Ok(()),
            Err(error) => Err(format!(
                "this Redis cannot GETDEL, which needs Redis 6.2 or newer: a passkey \
                 ceremony must be spent in ONE atomic command, and a GET followed by a \
                 DEL lets two concurrent finishes both read the same challenge ({error})"
            )
            .into()),
        }
    }
}

#[async_trait]
impl ChallengeStore for RedisChallengeStore {
    async fn put(&self, ceremony: &str, state: Vec<u8>, ttl: Duration) -> Result<(), BoxError> {
        let Ok(ttl_ms) = i64::try_from(ttl.as_millis()) else {
            // Refused, not clamped. Clamping would store the ceremony for longer
            // than any deployment will live, which is the one thing `put` must
            // never do: in-flight authentication state with no expiry.
            return Err(format!(
                "a ceremony TTL of {ttl:?} does not fit in a Redis expiry; refusing rather \
                 than storing authentication state that never expires"
            )
            .into());
        };
        if ttl_ms == 0 {
            // A lifetime that rounds to zero is a ceremony already over. Storing
            // nothing makes the next `take` answer `None`, which is what an
            // expired ceremony means; `SET … PX 0` is an error, and `SET` without
            // `PX` would keep it for ever.
            return Ok(());
        }
        let mut conn = self.conn.clone();
        Cmd::new()
            .arg("SET")
            .arg(self.key(ceremony))
            .arg(state)
            .arg("PX")
            .arg(ttl_ms)
            .query_async::<()>(&mut conn)
            .await
            .map_err(store_error)
    }

    async fn take(&self, ceremony: &str) -> Result<Option<Vec<u8>>, BoxError> {
        let mut conn = self.conn.clone();
        Cmd::new()
            .arg("GETDEL")
            .arg(self.key(ceremony))
            .query_async(&mut conn)
            .await
            .map_err(store_error)
    }
}
