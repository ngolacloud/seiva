//! The key set a JWT is verified against, and how it is kept current (ADR 0040).
//!
//! [`JwtAuthenticator`](crate::identity::JwtAuthenticator) built from a fixed
//! [`JwkSet`] trusts exactly the keys it was handed at
//! boot. That is correct and it is not enough: an identity provider **rotates its
//! signing keys**, and when it does, every token signed with the new key carries a
//! `kid` the fixed set has never heard of. Verification then fails for every
//! caller until an operator copies the JWKS again and restarts the service — which
//! is the gap ADR 0040 names, measured in this repository rather than assumed.
//!
//! This module is the half of the fix that needs no network: a
//! [`JwksSource`] port, a [`JwksCache`] that holds the current set behind a
//! read-mostly lock, and the **policy** that decides when asking the source again
//! is reasonable. The HTTP implementation of the port — the discovery document,
//! the `jwks_uri` fetch — is a later slice of the same ADR and lives where an HTTP
//! client is allowed; this module stays dependency-light and transport-free.
//!
//! # Why a refetch is rate-limited rather than immediate
//!
//! An unknown `kid` is attacker-controlled: anybody can post a bearer token whose
//! header names a key that does not exist. If each one provoked a fetch, a public
//! endpoint would become an amplifier pointed at the identity provider — the
//! service would do the attacking, with its own credentials and from its own
//! address. So an unknown `kid` is a **nudge**, not a trigger:
//! [`JwksCache::note_unknown_kid`] records that one was seen, and
//! [`JwksCache::refresh_if_due`] asks the source at most once per
//! [`JwksPolicy::min_refresh_interval`], whoever asked and however often.
//!
//! Nothing per-`kid` is remembered, deliberately: a set keyed on an
//! attacker-supplied string is unbounded memory with extra steps. One flag and one
//! instant carry everything the policy needs.
//!
//! # Why verification does not block on a fetch
//!
//! [`Authenticator::authenticate`](crate::identity::Authenticator::authenticate) is
//! synchronous and runs on a request path. A fetch there would hold a request open
//! on an external service's latency — and under an unknown-`kid` flood, hold all
//! of them. A token whose key is not yet known is therefore **refused**, the nudge
//! is recorded, and the next refresh picks the key up; the client's retry then
//! succeeds. Fail closed first, recover second.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::RwLock;
use std::time::{Duration, SystemTime};

use jsonwebtoken::jwk::JwkSet;

/// Why a key set could not be obtained.
#[derive(Debug)]
#[non_exhaustive]
pub enum JwksError {
    /// The source could not be reached, or answered with something that was not a
    /// key set. The boxed error is the source's own.
    Fetch(Box<dyn std::error::Error + Send + Sync>),
    /// The document fetched is not a JWKS.
    Parse(serde_json::Error),
}

impl std::fmt::Display for JwksError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Fetch(error) => write!(f, "could not fetch the key set: {error}"),
            Self::Parse(error) => write!(f, "the fetched document is not a JWKS: {error}"),
        }
    }
}

impl std::error::Error for JwksError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Fetch(error) => Some(error.as_ref()),
            Self::Parse(error) => Some(error),
        }
    }
}

/// Where a current key set comes from.
///
/// Synchronous on purpose. The two callers a framework actually has — a
/// background task that refreshes on a timer, and an operator-triggered reload —
/// are both allowed to block; making the port `async` would pull an executor into
/// a crate that deliberately links none, and would still not let
/// [`authenticate`](crate::identity::Authenticator::authenticate) await it. An HTTP
/// implementation runs its request on a blocking thread (`spawn_blocking`, or the
/// refresh task's own thread) and returns the body here.
///
/// The implementation is also where ADR 0045's egress guard belongs: a `jwks_uri`
/// read from a discovery document is an address the service was *told* to dial.
pub trait JwksSource: Send + Sync {
    /// The current key set, as the JSON body of a `jwks_uri`.
    ///
    /// # Errors
    ///
    /// [`JwksError::Fetch`] if the source could not be read.
    fn fetch(&self) -> Result<String, JwksError>;
}

/// How often a key set may be refetched, and how long it is trusted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JwksPolicy {
    /// The shortest gap between two fetches, however many nudges arrive in
    /// between. This is the ceiling on the load a refresh can put on the identity
    /// provider, and therefore the ceiling on what an unknown-`kid` flood can
    /// provoke.
    pub min_refresh_interval: Duration,
    /// How old a set may get before it is refetched even with nothing asking.
    /// A rollover an operator never hears about is picked up within this.
    pub max_age: Duration,
}

impl Default for JwksPolicy {
    /// Five minutes between fetches, refetched every hour regardless.
    ///
    /// The interval is the figure OIDC deployments converge on for a key-rollover
    /// cache: short enough that a rollover costs one window of failed logins,
    /// long enough that a flood is twelve requests an hour rather than one per
    /// attacker packet.
    fn default() -> Self {
        Self {
            min_refresh_interval: Duration::from_secs(300),
            max_age: Duration::from_secs(3600),
        }
    }
}

/// The current key set, and when it was last fetched.
struct Fetched {
    keys: JwkSet,
    at: Option<SystemTime>,
}

/// A key set that can be replaced while a verifier reads it.
///
/// Hand this to [`JwtAuthenticator::with_jwks_cache`](crate::identity::JwtAuthenticator::with_jwks_cache)
/// and the verifier reads the current set per request instead of the set it was
/// built with.
///
/// ```
/// use std::time::{Duration, SystemTime};
/// use jsonwebtoken::jwk::JwkSet;
/// use seiva::identity::jwks::{JwksCache, JwksPolicy};
///
/// let empty: JwkSet = serde_json::from_str(r#"{"keys":[]}"#).unwrap();
/// let cache = JwksCache::new(empty, JwksPolicy::default());
/// let start = SystemTime::UNIX_EPOCH;
///
/// // A token naming a key nobody knows does not reach the identity provider.
/// assert!(cache.note_unknown_kid());
/// assert!(cache.refresh_wanted(start));
/// ```
pub struct JwksCache {
    fetched: RwLock<Fetched>,
    policy: JwksPolicy,
    /// Set when verification met a `kid` the current set does not hold. A flag
    /// and not a set of names: the names come from whoever is calling.
    nudged: AtomicBool,
}

impl std::fmt::Debug for JwksCache {
    /// Without the keys. They are public keys and not a secret, but a verifier
    /// dumped into a log line is noise that hides the two facts that matter.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let fetched = self.fetched.read().ok();
        f.debug_struct("JwksCache")
            .field("keys", &fetched.as_ref().map(|f| f.keys.keys.len()))
            .field("fetched_at", &fetched.as_ref().and_then(|f| f.at))
            .field("policy", &self.policy)
            .field("nudged", &self.nudged.load(Ordering::Relaxed))
            .finish()
    }
}

impl JwksCache {
    /// A cache holding the set a deployment booted with.
    ///
    /// The initial set counts as **never fetched**, so the first
    /// [`refresh_if_due`](Self::refresh_if_due) call always asks the source: a
    /// service that boots from a file an operator last updated months ago should
    /// not wait out `max_age` before finding that out.
    #[must_use]
    pub fn new(initial: JwkSet, policy: JwksPolicy) -> Self {
        Self {
            fetched: RwLock::new(Fetched {
                keys: initial,
                at: None,
            }),
            policy,
            nudged: AtomicBool::new(false),
        }
    }

    /// The policy this cache was built with.
    #[must_use]
    pub fn policy(&self) -> JwksPolicy {
        self.policy
    }

    /// Run `f` over the current key set.
    ///
    /// A closure rather than a clone: a `JwkSet` is a `Vec` of parsed keys, and a
    /// verifier that cloned it per request would allocate on the hot path to read
    /// one entry.
    pub fn with_keys<T>(&self, f: impl FnOnce(&JwkSet) -> T) -> T {
        match self.fetched.read() {
            Ok(fetched) => f(&fetched.keys),
            // A panic inside `with_keys` on another thread poisoned the lock. The
            // keys behind it were not being mutated, so reading them is sound;
            // refusing every request afterwards would turn one panic into an
            // outage.
            Err(poisoned) => f(&poisoned.into_inner().keys),
        }
    }

    /// Record that verification met a `kid` the current set does not hold.
    ///
    /// Returns whether this was the first nudge since the last refresh, which is
    /// what a caller logs: the hundredth nudge of a flood is not news.
    ///
    /// Cheap and lock-free on purpose — this runs on a failing request path, and
    /// a failing request path is exactly where a flood lands.
    pub fn note_unknown_kid(&self) -> bool {
        !self.nudged.swap(true, Ordering::Relaxed)
    }

    /// Whether [`refresh_if_due`](Self::refresh_if_due) would ask the source now.
    ///
    /// A refresh is wanted when the set has never been fetched, when it is older
    /// than [`JwksPolicy::max_age`], or when something met an unknown `kid` — and
    /// in every case only once [`JwksPolicy::min_refresh_interval`] has passed
    /// since the last fetch.
    #[must_use]
    pub fn refresh_wanted(&self, now: SystemTime) -> bool {
        let Some(at) = self.fetched_at() else {
            // Never fetched: the boot set is whatever was on disk.
            return true;
        };
        let since = now.duration_since(at).unwrap_or(Duration::ZERO);
        if since < self.policy.min_refresh_interval {
            // The cooling-off window. This single comparison is what keeps an
            // unknown-`kid` flood from becoming load on the identity provider.
            return false;
        }
        self.nudged.load(Ordering::Relaxed) || since >= self.policy.max_age
    }

    /// When the set was last fetched, or `None` if it is still the boot set.
    #[must_use]
    pub fn fetched_at(&self) -> Option<SystemTime> {
        match self.fetched.read() {
            Ok(fetched) => fetched.at,
            Err(poisoned) => poisoned.into_inner().at,
        }
    }

    /// Ask `source` for a current set if the policy says it is time.
    ///
    /// Returns `Ok(true)` if a set was fetched and installed, `Ok(false)` if the
    /// policy said not yet. A caller runs this from a timer, or once when an
    /// operator asks for a reload.
    ///
    /// A failed fetch **keeps the current set**: an identity provider that is
    /// briefly unreachable must not log every caller out. It also **does not**
    /// count as a fetch, so the next call may try again — the cooling-off window
    /// exists to protect the provider from a flood, not to punish a service for a
    /// timeout. A caller that wants a backoff on top owns that decision.
    ///
    /// # Errors
    ///
    /// Whatever the source returned, or [`JwksError::Parse`] if what came back is
    /// not a JWKS.
    pub fn refresh_if_due(
        &self,
        source: &dyn JwksSource,
        now: SystemTime,
    ) -> Result<bool, JwksError> {
        if !self.refresh_wanted(now) {
            return Ok(false);
        }
        let body = source.fetch()?;
        let keys: JwkSet = serde_json::from_str(&body).map_err(JwksError::Parse)?;
        self.install(keys, now);
        Ok(true)
    }

    /// Replace the set, whatever the policy says.
    ///
    /// This is the operator's override and the test's seam. It clears the nudge:
    /// whether the new set holds the `kid` that caused it is answered by the next
    /// request, not guessed here.
    pub fn install(&self, keys: JwkSet, now: SystemTime) {
        let fetched = Fetched {
            keys,
            at: Some(now),
        };
        match self.fetched.write() {
            Ok(mut slot) => *slot = fetched,
            Err(poisoned) => *poisoned.into_inner() = fetched,
        }
        self.nudged.store(false, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    const JWKS_JSON: &str = include_str!("../../tests/fixtures/identity/jwks.json");

    fn jwks() -> JwkSet {
        serde_json::from_str(JWKS_JSON).expect("the fixture is a JWKS")
    }

    fn empty() -> JwkSet {
        serde_json::from_str(r#"{"keys":[]}"#).expect("an empty JWKS")
    }

    /// A source that counts its calls and answers whatever it was told to.
    struct Counting {
        body: String,
        calls: AtomicUsize,
        fail: bool,
    }

    impl Counting {
        fn new(body: &str) -> Self {
            Self {
                body: body.to_owned(),
                calls: AtomicUsize::new(0),
                fail: false,
            }
        }

        fn failing() -> Self {
            Self {
                body: String::new(),
                calls: AtomicUsize::new(0),
                fail: true,
            }
        }

        fn calls(&self) -> usize {
            self.calls.load(Ordering::Relaxed)
        }
    }

    impl JwksSource for Counting {
        fn fetch(&self) -> Result<String, JwksError> {
            self.calls.fetch_add(1, Ordering::Relaxed);
            if self.fail {
                return Err(JwksError::Fetch("the provider is unreachable".into()));
            }
            Ok(self.body.clone())
        }
    }

    fn at(secs: u64) -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_secs(secs)
    }

    #[test]
    fn the_boot_set_counts_as_never_fetched() {
        let cache = JwksCache::new(jwks(), JwksPolicy::default());
        assert_eq!(cache.fetched_at(), None);
        assert!(
            cache.refresh_wanted(at(0)),
            "a set copied by hand is the one most likely to be stale"
        );
        let source = Counting::new(JWKS_JSON);
        assert!(
            cache.refresh_if_due(&source, at(0)).unwrap(),
            "it asked, and installed what came back"
        );
        assert_eq!(source.calls(), 1);
        assert_eq!(cache.fetched_at(), Some(at(0)));
    }

    #[test]
    fn a_fresh_set_is_not_refetched() {
        let cache = JwksCache::new(empty(), JwksPolicy::default());
        let source = Counting::new(JWKS_JSON);
        cache.refresh_if_due(&source, at(0)).unwrap();

        assert!(!cache.refresh_wanted(at(1)));
        assert!(
            !cache.refresh_if_due(&source, at(1)).unwrap(),
            "the policy said not yet, so nothing was installed"
        );
        assert_eq!(
            source.calls(),
            1,
            "the second call never reached the source"
        );
    }

    #[test]
    fn an_unknown_kid_does_not_reach_the_provider_inside_the_window() {
        let cache = JwksCache::new(empty(), JwksPolicy::default());
        let source = Counting::new(JWKS_JSON);
        cache.refresh_if_due(&source, at(0)).unwrap();

        // A flood: ten thousand tokens naming keys that do not exist.
        for _ in 0..10_000 {
            cache.note_unknown_kid();
        }
        assert!(!cache.refresh_wanted(at(299)));
        assert!(!cache.refresh_if_due(&source, at(299)).unwrap());
        assert_eq!(
            source.calls(),
            1,
            "an attacker must not be able to point this service at its own IdP"
        );

        // And once the window passes, exactly one fetch answers all of them.
        assert!(cache.refresh_if_due(&source, at(300)).unwrap());
        assert_eq!(source.calls(), 2);
    }

    #[test]
    fn the_first_nudge_is_the_one_worth_logging() {
        let cache = JwksCache::new(empty(), JwksPolicy::default());
        assert!(cache.note_unknown_kid(), "the first is news");
        assert!(!cache.note_unknown_kid(), "the hundredth is not");
        cache.install(jwks(), at(0));
        assert!(
            cache.note_unknown_kid(),
            "a refresh clears the flag, so the next unknown kid is news again"
        );
    }

    #[test]
    fn a_nudge_outside_the_window_is_served_at_once() {
        let cache = JwksCache::new(empty(), JwksPolicy::default());
        let source = Counting::new(JWKS_JSON);
        cache.refresh_if_due(&source, at(0)).unwrap();

        assert!(!cache.refresh_wanted(at(600)), "nothing asked");
        cache.note_unknown_kid();
        assert!(cache.refresh_wanted(at(600)), "and now something has");
    }

    #[test]
    fn an_idle_set_is_refetched_at_max_age() {
        let cache = JwksCache::new(empty(), JwksPolicy::default());
        let source = Counting::new(JWKS_JSON);
        cache.refresh_if_due(&source, at(0)).unwrap();

        assert!(
            !cache.refresh_wanted(at(3599)),
            "a quiet service still holds a usable set"
        );
        assert!(
            cache.refresh_wanted(at(3600)),
            "a rollover nobody told us about is picked up within max_age"
        );
    }

    #[test]
    fn a_failed_fetch_keeps_the_keys_and_does_not_start_the_window() {
        let cache = JwksCache::new(jwks(), JwksPolicy::default());
        let before = cache.with_keys(|keys| keys.keys.len());
        let source = Counting::failing();

        let error = cache
            .refresh_if_due(&source, at(0))
            .expect_err("the source failed");
        assert!(matches!(error, JwksError::Fetch(_)));
        assert!(
            error.to_string().contains("unreachable"),
            "an operator reads the provider's own words: {error}"
        );
        assert_eq!(
            cache.with_keys(|keys| keys.keys.len()),
            before,
            "a provider that is briefly down must not log everyone out"
        );
        assert_eq!(cache.fetched_at(), None, "a failure is not a fetch");
        assert!(
            cache.refresh_wanted(at(1)),
            "so the next attempt is not held back by the cooling-off window"
        );
    }

    #[test]
    fn a_document_that_is_not_a_jwks_is_refused_and_keeps_the_keys() {
        let cache = JwksCache::new(jwks(), JwksPolicy::default());
        let before = cache.with_keys(|keys| keys.keys.len());
        let source = Counting::new("<html>the provider served its login page</html>");

        let error = cache
            .refresh_if_due(&source, at(0))
            .expect_err("that is not a key set");
        assert!(matches!(error, JwksError::Parse(_)));
        assert_eq!(cache.with_keys(|keys| keys.keys.len()), before);
        assert_eq!(cache.fetched_at(), None);
    }

    #[test]
    fn a_rollover_replaces_the_keys_a_verifier_reads() {
        let cache = JwksCache::new(empty(), JwksPolicy::default());
        assert_eq!(cache.with_keys(|keys| keys.keys.len()), 0);

        let source = Counting::new(JWKS_JSON);
        cache.refresh_if_due(&source, at(0)).unwrap();
        assert!(
            cache.with_keys(|keys| keys.keys.len()) > 0,
            "the verifier now reads the fetched set, not the one it booted with"
        );
    }

    #[test]
    fn install_is_the_operators_override() {
        let cache = JwksCache::new(empty(), JwksPolicy::default());
        let source = Counting::new(JWKS_JSON);
        cache.refresh_if_due(&source, at(0)).unwrap();
        assert!(!cache.refresh_wanted(at(1)), "inside the window");

        cache.install(jwks(), at(1));
        assert_eq!(
            cache.fetched_at(),
            Some(at(1)),
            "an operator reloading does not wait out a window meant for a flood"
        );
        assert_eq!(source.calls(), 1);
    }

    #[test]
    fn a_clock_that_goes_backwards_does_not_open_the_window() {
        let cache = JwksCache::new(empty(), JwksPolicy::default());
        let source = Counting::new(JWKS_JSON);
        cache.refresh_if_due(&source, at(1000)).unwrap();
        cache.note_unknown_kid();

        // An NTP step, or two machines disagreeing: `now` is before the fetch.
        assert!(
            !cache.refresh_wanted(at(0)),
            "a time that runs backwards must not read as `the window has passed`"
        );
        assert_eq!(source.calls(), 1);
    }

    #[test]
    fn the_debug_line_carries_the_two_facts_and_not_the_keys() {
        let cache = JwksCache::new(jwks(), JwksPolicy::default());
        cache.note_unknown_kid();
        let rendered = format!("{cache:?}");
        assert!(rendered.contains("keys: Some(1)"), "{rendered}");
        assert!(rendered.contains("fetched_at: None"), "{rendered}");
        assert!(rendered.contains("nudged: true"), "{rendered}");
        // A public key is not a secret, but a key set rendered into a log line
        // buries the two facts an operator is reading the line for.
        assert!(
            !rendered.contains("yRz6wY6cjBRxlNGwm0-sYwat"),
            "the fixture's modulus is in the Debug output: {rendered}"
        );
        assert!(
            !rendered.contains("test-key-1"),
            "and so are the key ids: {rendered}"
        );
    }

    #[test]
    fn the_policy_is_readable_back() {
        let policy = JwksPolicy {
            min_refresh_interval: Duration::from_secs(30),
            max_age: Duration::from_secs(90),
        };
        let cache = JwksCache::new(empty(), policy);
        assert_eq!(cache.policy(), policy);

        let source = Counting::new(JWKS_JSON);
        cache.refresh_if_due(&source, at(0)).unwrap();
        cache.note_unknown_kid();
        assert!(
            !cache.refresh_wanted(at(29)),
            "its own window, not the default"
        );
        assert!(cache.refresh_wanted(at(30)));
    }
}
