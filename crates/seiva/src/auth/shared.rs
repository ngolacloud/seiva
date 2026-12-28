//! A login limit that every replica of a service shares.

use std::sync::{Arc, LazyLock};
use std::time::Duration;

use seiva_core::ports::{BoxError, RateLimitDecision, RateLimitStore};
use sha2::{Digest, Sha256};
use tokio::sync::Semaphore;

use super::{AuthError, Authenticated, PasswordHashers};

/// How many passwords this process hashes at once: one for each CPU. More would finish no
/// sooner, and each Argon2 hash holds 19 MiB, on a pool of up to 512 threads.
pub(super) static HASHES: LazyLock<Arc<Semaphore>> = LazyLock::new(|| {
    let cpus = std::thread::available_parallelism().map_or(1, std::num::NonZero::get);
    Arc::new(Semaphore::new(cpus))
});

/// Runs `hash` on a blocking thread of `runtime`, after waiting for one of `turns`. The hash
/// keeps its turn until it ends, also when the caller stops waiting for it.
pub(super) async fn hash_in_turn<T: Send + 'static>(
    turns: Arc<Semaphore>,
    runtime: &tokio::runtime::Handle,
    hash: impl FnOnce() -> T + Send + 'static,
) -> Result<T, tokio::task::JoinError> {
    let turn = turns.acquire_owned().await;
    let work = move || {
        let _turn = turn;
        hash()
    };
    runtime.spawn_blocking(work).await
}

/// Why [`SharedLoginThrottle::authenticate`] refused.
///
/// `#[non_exhaustive]`: match with a `_` arm.
#[derive(Debug)]
#[non_exhaustive]
pub enum SharedLoginError {
    /// The key spent its attempts; the [`Duration`] is the time until it may try again.
    /// Answer `429` with a `Retry-After`.
    LockedOut(Duration),
    /// Wrong password, or no such account. The two are one variant on purpose: answer
    /// both alike.
    BadCredentials,
    /// The stored hash could not be used: a data error, not a wrong guess.
    Auth(AuthError),
    /// The store did not answer, or the server is stopping, so the password was not checked.
    /// Answer `503`.
    Store(BoxError),
}

impl std::fmt::Display for SharedLoginError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::LockedOut(d) => write!(f, "too many login attempts; retry in {}s", d.as_secs()),
            Self::BadCredentials => f.write_str("invalid credentials"),
            Self::Auth(e) => write!(f, "{e}"),
            Self::Store(e) => write!(f, "the login limit is unavailable: {e}"),
        }
    }
}

impl std::error::Error for SharedLoginError {}

/// The login limit for a service with more than one replica.
///
/// [`LoginThrottle`](super::LoginThrottle) counts in the memory of one process, so behind a
/// load balancer an attacker gets its budget once per replica. This one counts in a
/// [`RateLimitStore`], such as `RedisRateLimitStore` (feature `ratelimit-redis`).
///
/// It differs in two ways:
///
/// - It counts **attempts, not failures**: the store cannot give one back, so a login that
///   succeeds costs one too. The default, 10 in 15 minutes, leaves room for that.
/// - A store that does not answer **refuses** the login, because an unlimited guess is worse
///   than a login that has to be retried.
///
/// ```
/// use std::sync::Arc;
/// use seiva::auth::{PasswordHashers, SharedLoginError, SharedLoginThrottle};
/// use seiva_core::ports::RateLimitStore;
///
/// async fn login(
///     store: Arc<dyn RateLimitStore>,
///     username: &str,
///     password: &str,
///     stored: Option<&str>, // `None` when no account has that username
/// ) -> Result<(), SharedLoginError> {
///     let throttle = SharedLoginThrottle::new(store, "acme");
///     throttle
///         .authenticate(&PasswordHashers::default(), username, password, stored)
///         .await?;
///     Ok(())
/// }
/// ```
#[derive(Clone)]
pub struct SharedLoginThrottle {
    store: Arc<dyn RateLimitStore>,
    namespace: String,
    attempts: u32,
    window: Duration,
}

impl SharedLoginThrottle {
    /// A limit of 10 attempts in 15 minutes for each key, counted under `namespace`: the
    /// tenant, so that one tenant's attacker cannot lock out another tenant's user.
    #[must_use]
    pub fn new(store: Arc<dyn RateLimitStore>, namespace: impl Into<String>) -> Self {
        Self {
            store,
            namespace: namespace.into(),
            attempts: 10,
            window: Duration::from_secs(15 * 60),
        }
    }

    /// Changes the limit. With 0 `attempts` nobody can log in.
    #[must_use]
    pub fn with_limit(mut self, attempts: u32, window: Duration) -> Self {
        self.attempts = attempts;
        self.window = window;
        self
    }

    /// The key of the store: a digest, so that a name of any size costs the same memory and
    /// no username is left in the store. The length keeps `a:b` + `c` and `a` + `b:c` apart.
    pub(super) fn store_key(&self, key: &str) -> String {
        let mut digest = Sha256::new();
        digest.update((self.namespace.len() as u64).to_be_bytes());
        digest.update(&self.namespace);
        digest.update(key);
        let hex: String = digest
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        format!("login:{hex}")
    }

    /// Spends one attempt of `key`, then checks `password` against `stored_phc`: the
    /// [`authenticate_account`](super::authenticate_account) of a service with replicas.
    ///
    /// The key is what the caller chooses, usually the username. Write it the same way every
    /// time (one case, no spaces around), or each spelling has its own budget.
    ///
    /// The password hash is computed on tokio's blocking threads, so other tasks go on
    /// meanwhile, and at most one for each CPU at a time: in a burst, a login waits its turn. Outside a tokio runtime it is computed on the calling thread.
    ///
    /// With the username alone, anybody who knows it can spend its attempts and keep its owner
    /// out. The username with the address of the client, in one key, avoids that; then keep a
    /// second and wider throttle on the username alone, against guesses from many addresses.
    ///
    /// # Errors
    ///
    /// See [`SharedLoginError`].
    pub async fn authenticate(
        &self,
        hashers: &PasswordHashers,
        key: &str,
        password: &str,
        stored_phc: Option<&str>,
    ) -> Result<Authenticated, SharedLoginError> {
        let store_key = self.store_key(key);
        match self
            .store
            .check(&store_key, self.attempts, self.window)
            .await
            .map_err(SharedLoginError::Store)?
        {
            RateLimitDecision::Permitted => {}
            RateLimitDecision::Limited { retry_after } => {
                return Err(SharedLoginError::LockedOut(retry_after))
            }
            // A decision this build does not know is not a permission.
            _ => return Err(SharedLoginError::LockedOut(self.window)),
        }
        let verified = match tokio::runtime::Handle::try_current() {
            Err(_) => hashers.verify_account(password, stored_phc),
            Ok(runtime) => {
                let hashers = hashers.clone();
                let (password, stored) = (password.to_owned(), stored_phc.map(str::to_owned));
                let verify = move || hashers.verify_account(&password, stored.as_deref());
                match hash_in_turn(HASHES.clone(), &runtime, verify).await {
                    Ok(verified) => verified,
                    Err(e) => match e.try_into_panic() {
                        Ok(panic) => std::panic::resume_unwind(panic),
                        // The runtime is shutting down, and the password was not checked.
                        Err(e) => return Err(SharedLoginError::Store(e.into())),
                    },
                }
            }
        };
        match verified {
            Ok(Some(authenticated)) => Ok(authenticated),
            Ok(None) => Err(SharedLoginError::BadCredentials),
            Err(e) => Err(SharedLoginError::Auth(e)),
        }
    }
}

impl std::fmt::Debug for SharedLoginThrottle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SharedLoginThrottle")
            .field("namespace", &self.namespace)
            .field("attempts", &self.attempts)
            .field("window", &self.window)
            .finish_non_exhaustive()
    }
}
