#![cfg(all(feature = "egress-resolve", feature = "testing"))]
//! What the resolution cache of ADR 0045 saves, and what it refuses to save.
//!
//! Every test here drives a counting double, so "was the lookup made?" is a
//! number and not an inference, and the clock is a `ManualTimeSource`, so the
//! TTL is exercised without a single real sleep.

use std::net::IpAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use seiva::egress::cache::{CachingResolver, DEFAULT_MAX_NAMES};
use seiva::egress::resolve::{check_host_resolved, HostResolver, ResolveError};
use seiva::egress::{Cidr, EgressError, EgressPolicy};
use seiva::resilience::time::ManualTimeSource;

/// A resolver that counts the lookups it was asked for and answers from a
/// script. The script is a `Mutex<Vec<...>>` so a test can change the answer
/// between calls — which is how "a failure is not cached" is proved.
#[derive(Default)]
struct Counting {
    calls: AtomicUsize,
    answers: Mutex<Vec<Result<Vec<IpAddr>, ResolveError>>>,
    /// Used when the script runs out: the steady-state answer.
    fallback: Mutex<Option<Vec<IpAddr>>>,
}

impl Counting {
    fn always(addresses: &[&str]) -> Arc<Self> {
        let parsed: Vec<IpAddr> = addresses
            .iter()
            .map(|a| a.parse().expect("an ip"))
            .collect();
        Arc::new(Self {
            calls: AtomicUsize::new(0),
            answers: Mutex::new(Vec::new()),
            fallback: Mutex::new(Some(parsed)),
        })
    }

    fn scripted(answers: Vec<Result<Vec<IpAddr>, ResolveError>>) -> Arc<Self> {
        let mut reversed = answers;
        reversed.reverse();
        Arc::new(Self {
            calls: AtomicUsize::new(0),
            answers: Mutex::new(reversed),
            fallback: Mutex::new(None),
        })
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl HostResolver for Counting {
    async fn resolve(&self, host: &str) -> Result<Vec<IpAddr>, ResolveError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if let Some(answer) = self.answers.lock().expect("script").pop() {
            return answer;
        }
        match self.fallback.lock().expect("fallback").clone() {
            Some(addresses) => Ok(addresses),
            None => Err(ResolveError::NotFound(host.to_owned())),
        }
    }
}

fn ip(text: &str) -> IpAddr {
    text.parse().expect("an ip")
}

fn cidr(text: &str) -> Cidr {
    text.parse().expect("a range")
}

// ---------------------------------------------------------------------------
// What it saves.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_second_lookup_inside_the_ttl_does_not_reach_the_resolver() {
    let inner = Counting::always(&["93.184.216.34"]);
    let cache = CachingResolver::new(inner.clone(), Duration::from_secs(5));

    let first = cache.resolve("example.com").await.expect("resolves");
    let second = cache.resolve("example.com").await.expect("resolves");

    assert_eq!(first, vec![ip("93.184.216.34")]);
    assert_eq!(second, first, "the cached answer is the answer");
    assert_eq!(
        inner.calls(),
        1,
        "the second lookup was served from the cache"
    );
}

#[tokio::test]
async fn a_lookup_after_the_ttl_reaches_the_resolver_again() {
    let inner = Counting::always(&["93.184.216.34"]);
    let clock = Arc::new(ManualTimeSource::new());
    let cache = CachingResolver::new(inner.clone(), Duration::from_secs(5))
        .with_clock(Arc::clone(&clock) as Arc<dyn seiva::resilience::time::TimeSource>);

    cache.resolve("example.com").await.expect("resolves");
    clock.advance_millis(4_999);
    cache.resolve("example.com").await.expect("resolves");
    assert_eq!(
        inner.calls(),
        1,
        "one millisecond short of the TTL is fresh"
    );

    clock.advance_millis(1);
    cache.resolve("example.com").await.expect("resolves");
    assert_eq!(inner.calls(), 2, "at the TTL the entry is stale");
}

#[tokio::test]
async fn two_names_are_held_apart() {
    let inner = Counting::always(&["93.184.216.34"]);
    let cache = CachingResolver::new(inner.clone(), Duration::from_secs(5));

    cache.resolve("a.example.com").await.expect("resolves");
    cache.resolve("b.example.com").await.expect("resolves");
    cache.resolve("a.example.com").await.expect("resolves");

    assert_eq!(
        inner.calls(),
        2,
        "one lookup per name, and `a` was not asked twice"
    );
    assert_eq!(cache.held(), 2);
}

#[tokio::test]
async fn every_address_survives_the_cache() {
    // The "one bad address refuses the whole name" rule has to hold through the
    // cache too, which it only does if the cache stores the WHOLE answer. A
    // cache that kept the first address would hand back a clean half of a
    // hostile answer, and the second dial would be allowed.
    let inner = Counting::always(&["93.184.216.34", "127.0.0.1"]);
    let cache = CachingResolver::new(inner.clone(), Duration::from_secs(5));
    let policy = EgressPolicy::https_only();

    let first = check_host_resolved(&policy, "half.example.com", &cache).await;
    let second = check_host_resolved(&policy, "half.example.com", &cache).await;

    assert!(matches!(first, Err(EgressError::Blocked)));
    assert!(
        matches!(second, Err(EgressError::Blocked)),
        "the cached answer lost the blocked address, so the second dial was allowed"
    );
    assert_eq!(
        inner.calls(),
        1,
        "the refusal came from the cache, not a new lookup"
    );
}

// ---------------------------------------------------------------------------
// What it refuses to save.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_failure_is_not_cached() {
    let inner = Counting::scripted(vec![
        Err(ResolveError::Unavailable("SERVFAIL".to_owned())),
        Ok(vec![ip("93.184.216.34")]),
    ]);
    let cache = CachingResolver::new(inner.clone(), Duration::from_secs(300));

    let first = cache.resolve("blip.example.com").await;
    assert!(first.is_err(), "the first lookup failed");
    assert_eq!(cache.held(), 0, "nothing was written for a failure");

    let second = cache.resolve("blip.example.com").await;
    assert_eq!(
        second.expect("the retry is allowed to succeed"),
        vec![ip("93.184.216.34")],
        "a one-off SERVFAIL pinned this destination for the whole TTL"
    );
    assert_eq!(inner.calls(), 2);
}

#[tokio::test]
async fn the_verdict_is_not_cached_only_the_addresses() {
    // The same cache, the same single lookup, two policies. If the cache held a
    // verdict instead of addresses, the second question could not get a
    // different answer — and a range added to a denylist would keep being
    // dialled until the entry aged out.
    let inner = Counting::always(&["93.184.216.34"]);
    let cache = CachingResolver::new(inner.clone(), Duration::from_secs(300));

    let permissive = EgressPolicy::https_only();
    let strict = EgressPolicy::https_only().deny_cidr(cidr("93.184.216.0/24"));

    check_host_resolved(&permissive, "example.com", &cache)
        .await
        .expect("a public address is allowed");
    let refused = check_host_resolved(&strict, "example.com", &cache).await;

    assert!(
        matches!(refused, Err(EgressError::Denied)),
        "the cache answered with a stored verdict instead of the addresses: {refused:?}"
    );
    assert_eq!(inner.calls(), 1, "and it did so without a second lookup");
}

#[tokio::test]
async fn a_full_cache_stops_inserting_and_keeps_serving() {
    let inner = Counting::always(&["93.184.216.34"]);
    let cache = CachingResolver::new(inner.clone(), Duration::from_secs(300)).max_names(2);

    cache.resolve("a.example.com").await.expect("resolves");
    cache.resolve("b.example.com").await.expect("resolves");
    assert_eq!(cache.held(), 2);

    // A third name resolves — it is answered, just not remembered.
    cache.resolve("c.example.com").await.expect("resolves");
    cache.resolve("c.example.com").await.expect("resolves");
    assert_eq!(cache.held(), 2, "the cap did not grow");
    assert_eq!(inner.calls(), 4, "`c` was looked up both times");

    // And the two it does hold are still served from the cache.
    cache.resolve("a.example.com").await.expect("resolves");
    cache.resolve("b.example.com").await.expect("resolves");
    assert_eq!(
        inner.calls(),
        4,
        "a full cache stopped serving the names it already had"
    );
}

#[tokio::test]
async fn a_name_already_held_is_refreshed_even_when_full() {
    // Refreshing an entry is not growth, so the cap must not block it —
    // otherwise a cache that filled up once would serve `a` until its TTL and
    // then look it up on every single dial forever after.
    let inner = Counting::always(&["93.184.216.34"]);
    let clock = Arc::new(ManualTimeSource::new());
    let cache = CachingResolver::new(inner.clone(), Duration::from_secs(5))
        .max_names(1)
        .with_clock(Arc::clone(&clock) as Arc<dyn seiva::resilience::time::TimeSource>);

    cache.resolve("a.example.com").await.expect("resolves");
    clock.advance_millis(5_000);
    cache.resolve("a.example.com").await.expect("resolves");
    assert_eq!(inner.calls(), 2, "the stale entry was re-resolved");

    cache.resolve("a.example.com").await.expect("resolves");
    assert_eq!(
        inner.calls(),
        2,
        "the refreshed entry was refused by the cap and the cache went cold"
    );
    assert_eq!(cache.held(), 1);
}

#[tokio::test]
async fn a_ttl_of_zero_caches_nothing() {
    let inner = Counting::always(&["93.184.216.34"]);
    let cache = CachingResolver::new(inner.clone(), Duration::ZERO);

    cache.resolve("example.com").await.expect("resolves");
    cache.resolve("example.com").await.expect("resolves");

    assert_eq!(
        inner.calls(),
        2,
        "a zero TTL is a pass-through, not a cache"
    );
}

// ---------------------------------------------------------------------------
// What it does not say out loud.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn debug_does_not_print_the_names() {
    let inner = Counting::always(&["93.184.216.34"]);
    let cache = CachingResolver::new(inner, Duration::from_secs(5));
    cache
        .resolve("secret-tenant-endpoint.example.com")
        .await
        .expect("resolves");

    let printed = format!("{cache:?}");
    assert!(
        !printed.contains("secret-tenant-endpoint"),
        "the cache printed a destination the platform dialled: {printed}"
    );
    assert!(printed.contains("held"), "it still says how many it holds");
}

#[test]
fn the_default_cap_is_the_documented_one() {
    assert_eq!(DEFAULT_MAX_NAMES, 1024);
}
