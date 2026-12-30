//! A Redis-backed [`RateLimitStore`] — the distributed rate-limit backend
//! (Seiva ADR 0015).
//!
//! The budget lives in Redis, so a client's limit holds across every replica in
//! a cluster (the in-process limiter enforces it only per instance). The check is
//! a single atomic Lua script — `INCR` the client's key, set its expiry on the
//! first hit of a window, read the remaining TTL — so concurrent replicas cannot
//! race past the limit. Redis is single-threaded and runs the script atomically.
//!
//! The feature `ratelimit-redis` is off by default: a composition root turns it on, and
//! wires the store in, only when it runs multiple replicas:
//!
//! ```no_run
//! # async fn f() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
//! use std::sync::Arc;
//! use std::time::Duration;
//! use seiva_core::ports::RateLimitStore;
//! use seiva::ratelimit::RedisRateLimitStore;
//!
//! let store = Arc::new(RedisRateLimitStore::connect("redis://127.0.0.1:6379").await?);
//! // `store` satisfies `seiva_core::ports::RateLimitStore`; hand it to
//! // `seiva::http::DistributedRateLimit::new(store, limit)` and mount
//! // `seiva::http::rate_limit_with_store`. Used directly:
//! let _ = store.check("client-1.2.3.4", 300, Duration::from_secs(60)).await?;
//! # Ok(()) }
//! ```

use std::time::Duration;

use async_trait::async_trait;
use redis::aio::ConnectionManager;
use seiva_core::ports::{BoxError, PortResult, RateLimitDecision, RateLimitStore};

/// A fixed-window rate-limit store backed by Redis. Cloning shares the pooled,
/// multiplexed connection manager.
#[derive(Clone)]
pub struct RedisRateLimitStore {
    conn: ConnectionManager,
    prefix: String,
}

/// `INCR` the key; on the first hit of the window set its expiry; return the
/// current count and the remaining TTL (ms). One atomic round trip, so N
/// concurrent replicas see a single, correct counter.
const SCRIPT: &str = r"
local n = redis.call('INCR', KEYS[1])
if n == 1 then
  redis.call('PEXPIRE', KEYS[1], ARGV[1])
end
local ttl = redis.call('PTTL', KEYS[1])
return {n, ttl}
";

impl RedisRateLimitStore {
    /// Connects to Redis at `url` (e.g. `redis://127.0.0.1:6379`) with the default
    /// key prefix `seiva:rl:`.
    ///
    /// # Errors
    ///
    /// Returns the Redis error if the URL is invalid or the initial connection
    /// cannot be established.
    pub async fn connect(url: &str) -> PortResult<Self> {
        let client = redis::Client::open(url).map_err(box_err)?;
        let conn = ConnectionManager::new(client).await.map_err(box_err)?;
        Ok(Self {
            conn,
            prefix: "seiva:rl:".to_owned(),
        })
    }

    /// Overrides the key prefix (default `seiva:rl:`).
    #[must_use]
    pub fn with_prefix(mut self, prefix: impl Into<String>) -> Self {
        self.prefix = prefix.into();
        self
    }
}

fn box_err(e: redis::RedisError) -> BoxError {
    Box::new(e) as BoxError
}

#[async_trait]
impl RateLimitStore for RedisRateLimitStore {
    async fn check(
        &self,
        key: &str,
        limit: u32,
        window: Duration,
    ) -> PortResult<RateLimitDecision> {
        let redis_key = format!("{}{key}", self.prefix);
        let window_ms = u64::try_from(window.as_millis()).unwrap_or(u64::MAX);
        let mut conn = self.conn.clone();
        let (count, ttl_ms): (i64, i64) = redis::Script::new(SCRIPT)
            .key(redis_key)
            .arg(window_ms)
            .invoke_async(&mut conn)
            .await
            .map_err(box_err)?;

        if count <= i64::from(limit) {
            Ok(RateLimitDecision::Permitted)
        } else {
            // PTTL is -1 (no expiry) / -2 (missing) in edge cases; fall back to
            // the full window so a client is never told to retry "immediately".
            let retry = if ttl_ms > 0 {
                Duration::from_millis(ttl_ms as u64)
            } else {
                window
            };
            Ok(RateLimitDecision::Limited { retry_after: retry })
        }
    }

    async fn peek(
        &self,
        key: &str,
        limit: u32,
        window: Duration,
    ) -> PortResult<Option<RateLimitDecision>> {
        let redis_key = format!("{}{key}", self.prefix);
        let mut conn = self.conn.clone();
        let (count, ttl_ms): (Option<i64>, i64) = redis::pipe()
            .atomic()
            .get(&redis_key)
            .pttl(&redis_key)
            .query_async(&mut conn)
            .await
            .map_err(box_err)?;
        Ok(Some(if count.unwrap_or(0) < i64::from(limit) {
            RateLimitDecision::Permitted
        } else {
            let left = u64::try_from(ttl_ms).ok().filter(|ms| *ms > 0);
            RateLimitDecision::Limited {
                retry_after: left.map_or(window, Duration::from_millis),
            }
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    /// Live proof against a real Redis (ADR 0015): many concurrent callers share
    /// one budget, so exactly `limit` are permitted and the rest are limited —
    /// the guarantee a single-process limiter cannot give across replicas. Gated
    /// on `SEIVA_REDIS_TEST_URL`; skips cleanly when unset.
    ///
    /// It is **not** a proof that the one Lua script is atomic as a whole:
    /// replacing it with `INCR`, `PEXPIRE` and `PTTL` as three commands leaves
    /// this green, measured. `INCR` is atomic on its own, so the count is right
    /// either way; what the script buys is one round trip and a TTL read that
    /// belongs to the same operation as the increment. No deterministic test
    /// here distinguishes the two, and inventing a racy one would be worse than
    /// saying so.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn live_distributed_budget_is_shared_across_callers() {
        let Ok(url) = std::env::var("SEIVA_REDIS_TEST_URL") else {
            eprintln!("skipping: set SEIVA_REDIS_TEST_URL to run the live Redis proof");
            return;
        };
        let store = Arc::new(
            RedisRateLimitStore::connect(&url)
                .await
                .expect("connect to the test Redis")
                .with_prefix("seiva:rltest:"),
        );
        // A fresh key for this run.
        let key = "shared-client";
        {
            let mut conn = store.conn.clone();
            let _: () = redis::cmd("DEL")
                .arg(format!("seiva:rltest:{key}"))
                .query_async(&mut conn)
                .await
                .expect("clean the test key");
        }

        const N: usize = 50;
        const LIMIT: u32 = 10;
        let window = Duration::from_secs(60);

        let mut handles = Vec::new();
        for _ in 0..N {
            let store = Arc::clone(&store);
            handles.push(tokio::spawn(async move {
                store.check(key, LIMIT, window).await.expect("check")
            }));
        }
        let mut permitted = 0usize;
        for h in handles {
            if h.await.expect("task") == RateLimitDecision::Permitted {
                permitted += 1;
            }
        }
        assert_eq!(
            permitted, LIMIT as usize,
            "exactly the limit is permitted across {N} concurrent clients"
        );

        // A further check is limited, with a positive retry-after.
        match store.check(key, LIMIT, window).await.expect("check") {
            RateLimitDecision::Limited { retry_after } => {
                assert!(retry_after > Duration::ZERO, "retry-after must be positive");
            }
            other => panic!("over budget should be Limited, got {other:?}"),
        }

        // Cleanup.
        let mut conn = store.conn.clone();
        let _: () = redis::cmd("DEL")
            .arg(format!("seiva:rltest:{key}"))
            .query_async(&mut conn)
            .await
            .expect("cleanup");
    }
    /// Deletes `key` under `prefix`, so a rerun starts from an empty budget.
    async fn clear(store: &RedisRateLimitStore, key: &str) {
        let mut conn = store.conn.clone();
        let _: () = redis::cmd("DEL")
            .arg(format!("{}{key}", store.prefix))
            .query_async(&mut conn)
            .await
            .expect("clean the test key");
    }

    /// A store over its own prefix, or `None` with a reason printed.
    async fn live(prefix: &str) -> Option<RedisRateLimitStore> {
        let Ok(url) = std::env::var("SEIVA_REDIS_TEST_URL") else {
            eprintln!("skipping: set SEIVA_REDIS_TEST_URL to run the live Redis proof");
            return None;
        };
        Some(
            RedisRateLimitStore::connect(&url)
                .await
                .expect("connect to the test Redis")
                .with_prefix(format!("seiva:rltest:{prefix}:")),
        )
    }

    /// The budget comes back when the window has passed.
    ///
    /// This is the property a fixed window exists for, and nothing held it: with
    /// the `PEXPIRE` deleted from the script the key never expires, so a client
    /// that spends its budget once is limited **for ever** — and `PTTL` then
    /// answers -1, so the limiter cheerfully tells it to retry in one window and
    /// refuses it again at every try. Measured: that mutation left the only
    /// other live test green.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn live_the_window_reopens_once_it_has_passed() {
        let Some(store) = live("window").await else {
            return;
        };
        let key = "client";
        clear(&store, key).await;

        const LIMIT: u32 = 2;
        let window = Duration::from_millis(400);
        for expected in [true, true, false] {
            let decision = store.check(key, LIMIT, window).await.expect("check");
            assert_eq!(
                decision == RateLimitDecision::Permitted,
                expected,
                "the first {LIMIT} are permitted and the next is not: got {decision:?}"
            );
        }

        tokio::time::sleep(window + Duration::from_millis(300)).await;
        assert_eq!(
            store.check(key, LIMIT, window).await.expect("check"),
            RateLimitDecision::Permitted,
            "and once the window has passed the budget is whole again; a limiter \
             that never reopens is an outage with a retry-after on it"
        );
        clear(&store, key).await;
    }

    /// What a limited caller is told to wait.
    ///
    /// Two things, and the second is the one no test held: the wait is inside the
    /// window, and when the key has somehow lost its expiry — `PTTL` answers -1,
    /// which is exactly what a missing `PEXPIRE` or an operator's `PERSIST`
    /// leaves behind — the caller is told to wait one window rather than
    /// "immediately", which would turn a limited client into a hot loop.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn live_the_wait_is_inside_the_window_even_when_the_key_lost_its_expiry() {
        let Some(store) = live("retry_after").await else {
            return;
        };
        let key = "client";
        clear(&store, key).await;

        const LIMIT: u32 = 1;
        let window = Duration::from_secs(60);
        assert_eq!(
            store.check(key, LIMIT, window).await.expect("check"),
            RateLimitDecision::Permitted
        );
        match store.check(key, LIMIT, window).await.expect("check") {
            RateLimitDecision::Limited { retry_after } => {
                assert!(
                    retry_after > Duration::ZERO && retry_after <= window,
                    "a wait outside the window is a wait nobody can act on: {retry_after:?}"
                );
            }
            other => panic!("over budget should be Limited, got {other:?}"),
        }

        // Take the expiry away, the way a missing PEXPIRE would.
        let mut conn = store.conn.clone();
        let persisted: i64 = redis::cmd("PERSIST")
            .arg(format!("{}{key}", store.prefix))
            .query_async(&mut conn)
            .await
            .expect("PERSIST");
        assert_eq!(persisted, 1, "the key had an expiry to take away");

        match store.check(key, LIMIT, window).await.expect("check") {
            RateLimitDecision::Limited { retry_after } => {
                assert_eq!(
                    retry_after, window,
                    "with no TTL to read, the whole window is the only honest answer; \
                     zero would be an instruction to hammer"
                );
            }
            other => panic!("over budget should be Limited, got {other:?}"),
        }
        clear(&store, key).await;
    }

    /// One server, two deployments: the prefix is what keeps their budgets apart.
    ///
    /// Without it a staging smoke test spends production's budget for the same
    /// client key — and nothing held that either.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn live_two_prefixes_are_two_budgets() {
        let Some(staging) = live("ns_staging").await else {
            return;
        };
        let production = live("ns_production").await.expect("the URL is set");
        let key = "same-client";
        clear(&staging, key).await;
        clear(&production, key).await;

        const LIMIT: u32 = 1;
        let window = Duration::from_secs(60);
        assert_eq!(
            staging.check(key, LIMIT, window).await.expect("check"),
            RateLimitDecision::Permitted
        );
        assert!(
            matches!(
                staging.check(key, LIMIT, window).await.expect("check"),
                RateLimitDecision::Limited { .. }
            ),
            "staging has spent its own budget"
        );
        assert_eq!(
            production.check(key, LIMIT, window).await.expect("check"),
            RateLimitDecision::Permitted,
            "and the other deployment's is untouched"
        );
        clear(&staging, key).await;
        clear(&production, key).await;
    }
    /// Asking counts nothing, and answers what the next `check` would.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn live_peek_answers_like_check_and_spends_nothing() {
        let Some(store) = live("peek").await else {
            return;
        };
        let key = "client";
        clear(&store, key).await;
        const LIMIT: u32 = 2;
        let window = Duration::from_secs(60);
        for _ in 0..LIMIT {
            for _ in 0..3 {
                assert_eq!(
                    store.peek(key, LIMIT, window).await.expect("peek"),
                    Some(RateLimitDecision::Permitted)
                );
            }
            assert_eq!(
                store.check(key, LIMIT, window).await.expect("check"),
                RateLimitDecision::Permitted
            );
        }
        match store.peek(key, LIMIT, window).await.expect("peek") {
            Some(RateLimitDecision::Limited { retry_after }) => {
                assert!(retry_after > Duration::ZERO && retry_after <= window);
            }
            other => panic!("the budget is spent, got {other:?}"),
        }
        clear(&store, key).await;
    }

    /// The deadline is the window's, set once, and the wait reported is that
    /// deadline's remainder.
    ///
    /// Two mutations survived everything else and this one kills both. The first
    /// moves the `PEXPIRE` out of its `n == 1` guard, so every call pushes the
    /// deadline forward: a fixed window silently becomes a sliding one, and a
    /// client that keeps trying while limited never reaches the end of its window.
    /// The second returns the whole window as the wait instead of the remaining
    /// TTL, which tells a caller to sleep a minute when it had seconds left.
    ///
    /// Measured by the clock Redis keeps, not by the test's own: `PTTL` after a
    /// pause must have shrunk by that pause, and the reported wait must be
    /// shorter than the window by it too. No sleeping out a window, so nothing
    /// here depends on how loaded the machine is.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn live_the_deadline_is_set_once_and_the_wait_is_what_is_left_of_it() {
        let Some(store) = live("deadline").await else {
            return;
        };
        let key = "client";
        clear(&store, key).await;

        const LIMIT: u32 = 1;
        let window = Duration::from_secs(60);
        let pause = Duration::from_millis(500);
        // A margin well inside the pause, so a slow machine lengthens the pause
        // and makes the assertion easier, never harder.
        let margin = Duration::from_millis(200);

        assert_eq!(
            store.check(key, LIMIT, window).await.expect("check"),
            RateLimitDecision::Permitted,
            "the first call opens the window"
        );
        tokio::time::sleep(pause).await;

        let retry = match store.check(key, LIMIT, window).await.expect("check") {
            RateLimitDecision::Limited { retry_after } => retry_after,
            other => panic!("over budget should be Limited, got {other:?}"),
        };
        assert!(
            retry < window - margin,
            "the wait must be what is left of the window, not the whole window \
             again: {retry:?} after a {pause:?} pause"
        );

        let mut conn = store.conn.clone();
        let ttl_ms: i64 = redis::cmd("PTTL")
            .arg(format!("{}{key}", store.prefix))
            .query_async(&mut conn)
            .await
            .expect("PTTL");
        let ttl = Duration::from_millis(u64::try_from(ttl_ms).expect("a positive TTL"));
        assert!(
            ttl < window - margin,
            "and the deadline must not have moved when the limited call arrived; a \
             PEXPIRE on every call turns this fixed window into a sliding one and \
             a client that keeps trying is limited for ever: PTTL said {ttl:?}"
        );
        clear(&store, key).await;
    }
}
