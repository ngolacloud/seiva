//! A short-lived cache in front of a [`HostResolver`] (ADR 0045).
//!
//! The Decision asks for "a short DNS-resolution cache \[that\] avoids
//! re-resolving on the hot path without widening the rebinding window beyond its
//! TTL". Three things follow from that sentence, and each one is a line of code
//! here rather than a remark:
//!
//! **The TTL is the rebinding window.** `tokio::net::lookup_host` — and the
//! libc `getaddrinfo` under it — **throws the record's own TTL away**: the answer
//! is addresses and nothing else. So this cache cannot honour the publisher's
//! TTL; it can only impose one of its own. An attacker who controls a name's DNS
//! answers it one address for the lookup and another a moment later, and the
//! length of the window in which the first answer is still dialled is exactly
//! the TTL configured here. That is why there is no default: a caller who wants
//! a cache writes the number, and so chooses the window on purpose.
//!
//! **What is cached is the addresses, not the verdict.** The policy runs again
//! on every dial, over the cached addresses — a handful of range comparisons,
//! which is what the Consequences section budgets for. Caching the verdict would
//! be faster and wrong in a way nobody would see for a TTL: a range added to a
//! denylist, or an allowlist narrowed, would keep being dialled until the entry
//! aged out. The owner's decision (2026-12-20).
//!
//! **A failure is never cached.** A lookup that did not answer is an
//! [`EgressError::Unresolvable`](crate::egress::EgressError::Unresolvable) for that
//! attempt and nothing more. Negative caching would save lookups against a dead
//! endpoint and turn a one-second DNS hiccup into a full-TTL outage for a
//! destination that is actually healthy; the trade is refused, and the retry it
//! costs is one `getaddrinfo` against a resolver that is normally local.
//!
//! The cache is a **decorator**: it takes an `Arc<dyn HostResolver>` and is one,
//! so nothing downstream knows it exists. The guarded client, the bare
//! [`check_url_resolved`](crate::egress::resolve::check_url_resolved) and a mail path
//! looking up an exchanger all get it the same way — by being handed one — and a
//! deployment that does not build one links no map and takes no lock.
//!
//! Composed into the guarded client, the cache goes **inside** the guard, which
//! is the order that makes the paragraph above true: the client's own resolver
//! wraps this one, so the policy runs over the cached addresses on every dial.
//!
//! ```
//! # #[cfg(feature = "egress-client")] {
//! use std::sync::Arc;
//! use std::time::Duration;
//! use seiva::egress::cache::CachingResolver;
//! use seiva::egress::client::GuardedClient;
//! use seiva::egress::resolve::SystemResolver;
//! use seiva::egress::EgressPolicy;
//!
//! let lookup = Arc::new(CachingResolver::new(
//!     Arc::new(SystemResolver),
//!     // The rebinding window, chosen on purpose.
//!     Duration::from_secs(5),
//! ));
//! let client = GuardedClient::builder(EgressPolicy::https_only(), lookup)
//!     .build()
//!     .expect("a client builds");
//! # let _ = client;
//! # }
//! ```

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::resilience::time::{SystemTimeSource, TimeSource};
use async_trait::async_trait;

use crate::egress::resolve::{HostResolver, ResolveError};

/// How many distinct names one cache will hold. See
/// [`CachingResolver::max_names`].
pub const DEFAULT_MAX_NAMES: usize = 1024;

/// One name's answer and when it was taken.
#[derive(Debug, Clone)]
struct Entry {
    addresses: Vec<IpAddr>,
    taken_at_millis: u64,
}

/// A [`HostResolver`] that remembers each answer for a fixed time.
///
/// Build it with [`CachingResolver::new`], which demands the TTL. See the
/// [module documentation](self) for why there is no default one, why the
/// addresses are cached rather than the verdict, and why a failure is not cached
/// at all.
pub struct CachingResolver {
    inner: Arc<dyn HostResolver>,
    ttl_millis: u64,
    max_names: usize,
    clock: Arc<dyn TimeSource>,
    /// A `std::sync::Mutex` and not an async one: every critical section here is
    /// a hash lookup and a compare, with no `await` inside it. The lookup that
    /// *does* await happens with the lock released, which is also what keeps two
    /// concurrent misses on the same name from deadlocking — they both resolve,
    /// and the second one's insert wins.
    entries: Mutex<HashMap<String, Entry>>,
}

impl std::fmt::Debug for CachingResolver {
    /// Without the names. A cache dumped into a log line would print every
    /// destination the platform has dialled, which is tenant data.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let held = self.entries.lock().map(|e| e.len()).ok();
        f.debug_struct("CachingResolver")
            .field("ttl_millis", &self.ttl_millis)
            .field("max_names", &self.max_names)
            .field("held", &held)
            .finish_non_exhaustive()
    }
}

impl CachingResolver {
    /// Wrap `inner`, holding each answer for `ttl`.
    ///
    /// `ttl` is the rebinding window this cache opens, so pass the shortest one
    /// the hot path can live with. A zero `ttl` means every answer is already
    /// stale when it is stored, which makes this a pass-through rather than an
    /// error: it is the honest reading of "cache nothing", and a caller that
    /// wants no cache simply does not build one.
    #[must_use]
    pub fn new(inner: Arc<dyn HostResolver>, ttl: Duration) -> Self {
        Self {
            inner,
            ttl_millis: u64::try_from(ttl.as_millis()).unwrap_or(u64::MAX),
            max_names: DEFAULT_MAX_NAMES,
            clock: Arc::new(SystemTimeSource::new()),
            entries: Mutex::new(HashMap::new()),
        }
    }

    /// How many distinct names to hold. Default [`DEFAULT_MAX_NAMES`].
    ///
    /// The map is keyed by host name, and in a multi-tenant platform the set of
    /// host names is **chosen by whoever registers webhooks**. Full, the cache
    /// stops inserting rather than evicting: it keeps serving what it has until
    /// those entries age out, and resolves everything else. Refusing to grow is
    /// the one behaviour that cannot be driven from outside — an eviction policy
    /// can be, by a caller that knows what to ask for next.
    #[must_use]
    pub fn max_names(mut self, names: usize) -> Self {
        self.max_names = names;
        self
    }

    /// Swap the clock, so a test proves expiry without sleeping.
    #[cfg(feature = "testing")]
    #[must_use]
    pub fn with_clock(mut self, clock: Arc<dyn TimeSource>) -> Self {
        self.clock = clock;
        self
    }

    /// How many names are held right now. A poisoned lock reads as zero.
    #[must_use]
    pub fn held(&self) -> usize {
        self.entries.lock().map(|e| e.len()).unwrap_or(0)
    }

    /// The live answer for `host`, if one is still inside the TTL.
    fn fresh(&self, host: &str, now: u64) -> Option<Vec<IpAddr>> {
        let entries = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = entries.get(host)?;
        // `saturating_sub` because the clock is monotonic by contract but the
        // type is not: a source that ever went backwards would otherwise make an
        // entry immortal instead of stale.
        (now.saturating_sub(entry.taken_at_millis) < self.ttl_millis)
            .then(|| entry.addresses.clone())
    }

    fn remember(&self, host: &str, addresses: &[IpAddr], now: u64) {
        let mut entries = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // A name already held is refreshed even when the map is full: that is
        // not growth. Only a NEW name is refused, and only once the cap is hit.
        if entries.len() >= self.max_names && !entries.contains_key(host) {
            return;
        }
        entries.insert(
            host.to_owned(),
            Entry {
                addresses: addresses.to_vec(),
                taken_at_millis: now,
            },
        );
    }
}

#[async_trait]
impl HostResolver for CachingResolver {
    async fn resolve(&self, host: &str) -> Result<Vec<IpAddr>, ResolveError> {
        let now = self.clock.now_millis();
        if let Some(addresses) = self.fresh(host, now) {
            return Ok(addresses);
        }
        // Outside the lock, and the failure path ends here: nothing is written,
        // so the next attempt asks again.
        let addresses = self.inner.resolve(host).await?;
        self.remember(host, &addresses, now);
        Ok(addresses)
    }
}
